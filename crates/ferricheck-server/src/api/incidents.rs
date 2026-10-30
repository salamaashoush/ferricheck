use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{Role, Severity};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::api::checks::check_project;
use crate::api::types::{Cursor, Page, non_empty, required};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::notify::alerts;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_incident, update))
    .routes(routes!(acknowledge))
    .routes(routes!(resolve))
    .routes(routes!(comment))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Incident {
  pub id: Uuid,
  /// Absent for an incident opened by hand without a check.
  pub check_id: Option<Uuid>,
  pub check_name: Option<String>,
  pub check_kind: Option<String>,
  pub project_id: Option<Uuid>,
  pub status: String,
  #[schema(value_type = Severity)]
  pub severity: String,
  pub title: String,
  pub cause: Option<String>,
  /// Opened by a person rather than by a failing check, and resolved only
  /// by a person.
  pub manual: bool,
  pub assignee_id: Option<Uuid>,
  pub assignee: Option<String>,
  pub opened_at: DateTime<Utc>,
  pub acknowledged_at: Option<DateTime<Utc>>,
  pub acknowledged_by: Option<String>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub first_run_id: Option<Uuid>,
  pub last_run_id: Option<Uuid>,
  pub failing_locations: Vec<Uuid>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct IncidentFilter {
  /// `open` (open or acknowledged), `resolved`, or omitted for all.
  pub status: Option<String>,
  pub check: Option<Uuid>,
  pub severity: Option<Severity>,
  /// The assignee's user id.
  pub assignee: Option<Uuid>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/incidents", tag = "incidents",
  params(("org" = String, Path), Cursor, IncidentFilter), responses((status = 200, body = Page<Incident>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<IncidentFilter>,
) -> ApiResult<Json<Page<Incident>>> {
  let limit = cursor.limit();
  let open = filter.status.as_deref().map(|status| status != "resolved");
  let rows = sqlx::query_as!(
    Incident,
    r#"SELECT i.id AS "id!", i.check_id, c.name AS "check_name?", c.kind AS "check_kind?", c.project_id AS "project_id?",
              i.status AS "status!", i.severity AS "severity!", i.title AS "title!", i.cause, i.manual AS "manual!",
              i.assignee_id, assignee.name AS "assignee?", i.opened_at AS "opened_at!", i.acknowledged_at,
              ack.name AS "acknowledged_by?", i.resolved_at, i.first_run_id, i.last_run_id,
              i.failing_locations AS "failing_locations!"
       FROM incidents i
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN users ack ON ack.id = i.acknowledged_by
       LEFT JOIN users assignee ON assignee.id = i.assignee_id
       WHERE i.org_id = $1 AND i.id < $2
         AND ($3::bool IS NULL OR (i.status <> 'resolved') = $3)
         AND ($4::uuid IS NULL OR i.check_id = $4)
         AND ($5::text IS NULL OR i.severity = $5)
         AND ($6::uuid IS NULL OR i.assignee_id = $6)
         AND ($8::uuid[] IS NULL OR c.project_id = ANY($8) OR (i.check_id IS NULL AND $9))
       ORDER BY i.id DESC LIMIT $7"#,
    access.org_id,
    cursor.before(),
    open,
    filter.check,
    filter.severity.map(Severity::as_str),
    filter.assignee,
    limit + 1,
    access.visible(),
    access.org_wide(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentEvent {
  pub id: Uuid,
  /// `opened`, `location_failing`, `escalated`, `reminded`, `acknowledged`,
  /// `assigned` (body: the assignee's name, empty when unassigned),
  /// `severity` (body: the new severity), `renamed`, `comment`, `resolved`.
  pub kind: String,
  pub body: String,
  pub author: Option<String>,
  pub run_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentDetail {
  #[serde(flatten)]
  pub incident: Incident,
  pub events: Vec<IncidentEvent>,
}

/// Whether the caller may respond to the incident: in its check's project,
/// or, for one that names no check, as a member of the organization.
async fn allowed(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<()> {
  let row = sqlx::query!(
    r#"SELECT c.project_id AS "project_id?" FROM incidents i LEFT JOIN checks c ON c.id = i.check_id
       WHERE i.id = $1 AND i.org_id = $2"#,
    id,
    access.org_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  match row.project_id {
    Some(project) => access.allow(project, ProjectAction::IncidentsRespond, "incident"),
    // An incident no check raised belongs to no project, so a guest does
    // not reach it.
    None if access.role == Role::Guest => Err(ApiError::NotFound("incident")),
    None => access.require(OrgAction::IncidentsOpen),
  }
}

/// An incident the caller can see, with its timeline.
async fn load(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<IncidentDetail> {
  let incident = sqlx::query_as!(
    Incident,
    // Pinned non-null: with enough users the planner turns the outer joins
    // round, and sqlx then reads the incident's own columns as nullable.
    r#"SELECT i.id AS "id!", i.check_id, c.name AS "check_name?", c.kind AS "check_kind?", c.project_id AS "project_id?",
              i.status AS "status!", i.severity AS "severity!", i.title AS "title!", i.cause, i.manual AS "manual!",
              i.assignee_id, assignee.name AS "assignee?", i.opened_at AS "opened_at!", i.acknowledged_at,
              ack.name AS "acknowledged_by?", i.resolved_at, i.first_run_id, i.last_run_id,
              i.failing_locations AS "failing_locations!"
       FROM incidents i
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN users ack ON ack.id = i.acknowledged_by
       LEFT JOIN users assignee ON assignee.id = i.assignee_id
       WHERE i.id = $1 AND i.org_id = $2
         AND ($3::uuid[] IS NULL OR c.project_id = ANY($3) OR (i.check_id IS NULL AND $4))"#,
    id,
    access.org_id,
    access.visible(),
    access.org_wide(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  let events = sqlx::query_as!(
    IncidentEvent,
    r#"SELECT e.id, e.kind, e.body, u.name AS "author?", e.run_id, e.created_at
       FROM incident_events e LEFT JOIN users u ON u.id = e.author_id
       WHERE e.incident_id = $1 ORDER BY e.id"#,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(IncidentDetail { incident, events })
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/incidents/{id}", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = IncidentDetail)))]
async fn get_incident(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  Ok(Json(load(&state, &access, id).await?))
}

/// The assignee's name, once they are known to belong to the organization.
async fn member_name(tx: &mut Transaction<'_, Postgres>, org: Uuid, user: Uuid) -> ApiResult<String> {
  sqlx::query_scalar!(
    "SELECT u.name FROM memberships m JOIN users u ON u.id = m.user_id WHERE m.org_id = $1 AND m.user_id = $2",
    org,
    user,
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ApiError::invalid("assigneeId", "not a member of this organization"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentInput {
  pub title: String,
  /// The check it concerns; failures of that check join this incident.
  pub check_id: Option<Uuid>,
  /// Defaults to the check's severity, or major without a check.
  pub severity: Option<Severity>,
  pub assignee_id: Option<Uuid>,
  /// What is known so far, the first entry on the timeline.
  pub note: Option<String>,
}

/// Opens an incident by hand, for a problem no check caught or one a check
/// is about to. It alerts like any other and stays open until resolved.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/incidents", tag = "incidents", params(("org" = String, Path)),
  request_body = IncidentInput, responses((status = 201, body = IncidentDetail)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<IncidentInput>,
) -> ApiResult<(StatusCode, Json<IncidentDetail>)> {
  match input.check_id {
    Some(check) => {
      check_project(&state, &access, check, ProjectAction::IncidentsRespond)
        .await
        .map_err(|error| match error {
          ApiError::NotFound(_) => ApiError::invalid("checkId", "unknown check"),
          other => other,
        })?;
    },
    None => access.require(OrgAction::IncidentsOpen)?,
  }
  let title = required("title", &input.title, 200)?;
  let note = input.note.as_deref().map(str::trim).unwrap_or_default();
  if note.chars().count() > 5000 {
    return Err(ApiError::invalid("note", "at most 5000 characters"));
  }
  let mut tx = state.db.begin().await?;
  let check_severity = match input.check_id {
    Some(check) => Some(
      sqlx::query_scalar!(
        "SELECT severity FROM checks WHERE id = $1 AND org_id = $2",
        check,
        access.org_id
      )
      .fetch_optional(&mut *tx)
      .await?
      .ok_or_else(|| ApiError::invalid("checkId", "unknown check"))?,
    ),
    None => None,
  };
  let severity = input.severity.map_or_else(
    || check_severity.unwrap_or_else(|| Severity::default().as_str().to_owned()),
    |severity| severity.as_str().to_owned(),
  );
  let assignee = match input.assignee_id {
    Some(user) => Some(member_name(&mut tx, access.org_id, user).await?),
    None => None,
  };
  let id = sqlx::query_scalar!(
    r#"INSERT INTO incidents (org_id, check_id, status, title, manual, severity, assignee_id)
       VALUES ($1, $2, 'open', $3, true, $4, $5)
       ON CONFLICT (check_id) WHERE status <> 'resolved' DO NOTHING
       RETURNING id"#,
    access.org_id,
    input.check_id,
    title,
    severity,
    input.assignee_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the check already has an open incident".to_owned()))?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'opened', $2, $3)",
    id,
    note,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  if let Some(name) = assignee {
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'assigned', $2, $3)",
      id,
      name,
      access.actor.user_id(),
    )
    .execute(&mut *tx)
    .await?;
  }
  alerts::enqueue(&mut tx, id, "opened").await?;
  audit::record(
    &mut *tx,
    &access,
    "incident.created",
    id,
    json!({ "title": title, "checkId": input.check_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.opened",
    json!({ "incidentId": id, "checkId": input.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(load(&state, &access, id).await?)))
}

/// An assignee in a patch: absent keeps it, `null` unassigns.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AssigneePatch {
  #[default]
  Keep,
  Clear,
  Set(Uuid),
}

impl<'de> Deserialize<'de> for AssigneePatch {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Option::<Uuid>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentUpdate {
  pub title: Option<String>,
  pub severity: Option<Severity>,
  /// Omit to keep the assignee; `null` unassigns.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub assignee_id: AssigneePatch,
}

/// Changes the title, severity or assignee; each change lands on the timeline.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/incidents/{id}", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = IncidentUpdate,
  responses((status = 200, body = IncidentDetail)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(change): Json<IncidentUpdate>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  allowed(&state, &access, id).await?;
  let title = change
    .title
    .as_deref()
    .map(|title| required("title", title, 200))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  let current = sqlx::query!(
    "SELECT title, severity, assignee_id, check_id FROM incidents WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  let mut events: Vec<(&str, String)> = Vec::new();
  if let Some(title) = title.as_ref().filter(|title| **title != current.title) {
    events.push(("renamed", title.clone()));
  }
  let severity = change.severity.map(Severity::as_str);
  if let Some(severity) = severity.filter(|severity| *severity != current.severity) {
    events.push(("severity", severity.to_owned()));
  }
  let assignee = match change.assignee_id {
    AssigneePatch::Keep => current.assignee_id,
    AssigneePatch::Clear => None,
    AssigneePatch::Set(user) => Some(user),
  };
  if assignee != current.assignee_id {
    let name = match assignee {
      Some(user) => member_name(&mut tx, access.org_id, user).await?,
      None => String::new(),
    };
    events.push(("assigned", name));
  }
  if events.is_empty() {
    tx.rollback().await?;
    return Ok(Json(load(&state, &access, id).await?));
  }
  sqlx::query!(
    "UPDATE incidents SET title = coalesce($2, title), severity = coalesce($3, severity), assignee_id = $4 WHERE id = $1",
    id,
    title,
    severity,
    assignee,
  )
  .execute(&mut *tx)
  .await?;
  for (kind, body) in &events {
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, $2, $3, $4)",
      id,
      kind,
      body,
      access.actor.user_id(),
    )
    .execute(&mut *tx)
    .await?;
  }
  let changed: Vec<&str> = events.iter().map(|(kind, _)| *kind).collect();
  audit::record(&mut *tx, &access, "incident.updated", id, json!({ "changed": changed })).await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.updated",
    json!({ "incidentId": id, "checkId": current.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Tells everyone (and `PagerDuty`) that someone is on it, and stops the
/// escalation and reminders.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/incidents/{id}/acknowledge", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = IncidentDetail)))]
async fn acknowledge(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  allowed(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let check = sqlx::query_scalar!(
    r#"UPDATE incidents SET status = 'acknowledged', acknowledged_at = now(), acknowledged_by = $3
       WHERE id = $1 AND org_id = $2 AND status = 'open'
       RETURNING check_id"#,
    id,
    access.org_id,
    access.actor.user_id(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("only an open incident can be acknowledged".to_owned()))?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, author_id) VALUES ($1, 'acknowledged', $2)",
    id,
    access.actor.user_id()
  )
  .execute(&mut *tx)
  .await?;
  alerts::enqueue(&mut tx, id, "acknowledged").await?;
  alerts::stop(&mut tx, id, false).await?;
  audit::record(&mut *tx, &access, "incident.acknowledged", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.updated",
    json!({ "incidentId": id, "checkId": check }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct ResolveRequest {
  /// What fixed it, recorded on the timeline.
  pub note: Option<String>,
}

/// Closes the incident by hand. If the check is still failing, its next
/// failure opens a new one.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/incidents/{id}/resolve", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ResolveRequest,
  responses((status = 200, body = IncidentDetail)))]
async fn resolve(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  body: Option<Json<ResolveRequest>>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  allowed(&state, &access, id).await?;
  let note = body
    .and_then(|Json(body)| body.note)
    .map(|note| note.trim().to_owned())
    .unwrap_or_default();
  if note.chars().count() > 5000 {
    return Err(ApiError::invalid("note", "at most 5000 characters"));
  }
  let mut tx = state.db.begin().await?;
  let check = sqlx::query_scalar!(
    r#"UPDATE incidents SET status = 'resolved', resolved_at = now(), failing_locations = '{}'
       WHERE id = $1 AND org_id = $2 AND status <> 'resolved'
       RETURNING check_id"#,
    id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the incident is already resolved".to_owned()))?;
  // Start counting from zero, so the still-failing check reopens only after
  // it crosses its threshold again.
  sqlx::query!(
    "UPDATE check_state SET consecutive_failures = 0 WHERE check_id = $1",
    check
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'resolved', $2, $3)",
    id,
    if note.is_empty() {
      "Resolved by hand".to_owned()
    } else {
      note
    },
    access.actor.user_id()
  )
  .execute(&mut *tx)
  .await?;
  alerts::enqueue(&mut tx, id, "resolved").await?;
  alerts::stop(&mut tx, id, true).await?;
  audit::record(&mut *tx, &access, "incident.resolved", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.resolved",
    json!({ "incidentId": id, "checkId": check }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CommentRequest {
  pub body: String,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/incidents/{id}/comments", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = CommentRequest,
  responses((status = 201, body = IncidentEvent)))]
async fn comment(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<CommentRequest>,
) -> ApiResult<(StatusCode, Json<IncidentEvent>)> {
  let (_, id) = path;
  allowed(&state, &access, id).await?;
  let text = non_empty("comment", &body.body, 5000)?;
  let mut tx = state.db.begin().await?;
  let exists = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND org_id = $2) AS "e!""#,
    id,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if !exists {
    return Err(ApiError::NotFound("incident"));
  }
  let event = sqlx::query_as!(
    IncidentEvent,
    r#"WITH inserted AS (
         INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'comment', $2, $3)
         RETURNING id, kind, body, author_id, run_id, created_at
       )
       SELECT i.id AS "id!", i.kind AS "kind!", i.body AS "body!", u.name AS "author?", i.run_id, i.created_at AS "created_at!"
       FROM inserted i LEFT JOIN users u ON u.id = i.author_id"#,
    id,
    text,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  publish(&mut *tx, access.org_id, "incident.updated", json!({ "incidentId": id })).await?;
  audit::record(
    &mut *tx,
    &access,
    "incident.commented",
    id,
    json!({ "eventId": event.id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(event)))
}
