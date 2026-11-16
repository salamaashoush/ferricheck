use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Severity;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::locations::Patch;
use crate::api::types::{Cursor, Page, non_empty, required};
use crate::api::{audit, status};
use crate::auth::{OrgAccess, ProjectAccess, reached_projects};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::notify::alerts;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(inbox))
    .routes(routes!(list, create))
    .routes(routes!(get_incident, update))
    .routes(routes!(acknowledge_incident))
    .routes(routes!(resolve_incident))
    .routes(routes!(comment))
}

/// Where an incident stands: open until someone acknowledges it, then
/// resolved by a recovering check or by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncidentStatus {
  Open,
  Acknowledged,
  Resolved,
}

impl IncidentStatus {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Open => "open",
      Self::Acknowledged => "acknowledged",
      Self::Resolved => "resolved",
    }
  }
}

/// How a resolved incident ended. A false alarm (`not_an_incident`) is
/// left out of incident counts and times.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
  #[default]
  Fixed,
  NotAnIncident,
}

impl Resolution {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Fixed => "fixed",
      Self::NotAnIncident => "not_an_incident",
    }
  }
}

/// What the caller may do with an incident now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncidentAction {
  Acknowledge,
  Resolve,
  /// Rename it, change its severity and assignee.
  Edit,
  Comment,
  /// Write a status report about it, or post an update to one.
  Publish,
  /// Attach it to another incident, or detach it.
  Attach,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Incident {
  pub id: Uuid,
  /// Its number in the organization, shown as INC-42.
  pub number: i32,
  /// Absent for an incident opened by hand without a check.
  pub check_id: Option<Uuid>,
  pub check_name: Option<String>,
  pub check_kind: Option<String>,
  pub project_id: Uuid,
  pub project_slug: String,
  #[schema(value_type = IncidentStatus)]
  pub status: String,
  #[schema(value_type = Option<Resolution>)]
  pub resolution: Option<String>,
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
  /// `none` until someone starts one.
  #[schema(value_type = crate::api::postmortems::PostmortemState)]
  pub postmortem: String,
  /// The incident it is attached to: worked, told and written up there.
  pub parent_id: Option<Uuid>,
  pub parent_number: Option<i32>,
  /// How many incidents are attached to it.
  pub child_count: i64,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct IncidentFilter {
  /// Only incidents in these states; repeat it for more than one.
  #[serde(default)]
  pub status: Vec<IncidentStatus>,
  pub check: Option<Uuid>,
  /// Only these severities; repeat it for more than one.
  #[serde(default)]
  pub severity: Vec<Severity>,
  /// The assignee's user id.
  pub assignee: Option<Uuid>,
  /// Words in the title, the check's name or the cause, or a number such
  /// as INC-42.
  pub q: Option<String>,
  /// Only the incidents attached to this one.
  pub parent: Option<Uuid>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct InboxFilter {
  /// Only these projects', each by slug or id; repeat it for more than one.
  #[serde(default)]
  pub project: Vec<String>,
}

/// List incidents across projects.
///
/// The incidents of every project the caller reaches, for whoever is on
/// call across them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/incidents", tag = "incidents",
  params(("org" = String, Path), Cursor, IncidentFilter, InboxFilter), responses((status = 200, body = Page<Incident>)))]
async fn inbox(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(filter): crate::extract::Query<IncidentFilter>,
  crate::extract::Query(inbox): crate::extract::Query<InboxFilter>,
) -> ApiResult<Json<Page<Incident>>> {
  let projects = reached_projects(&state, &access, &inbox.project).await?;
  let reach = projects.as_deref().or_else(|| access.reachable());
  Ok(Json(page(&state, access.org_id, None, reach, &cursor, &filter).await?))
}

/// List incidents.
///
/// The project's incidents, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/incidents", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), Cursor, IncidentFilter),
  responses((status = 200, body = Page<Incident>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(filter): crate::extract::Query<IncidentFilter>,
) -> ApiResult<Json<Page<Incident>>> {
  Ok(Json(
    page(&state, access.org_id, Some(access.project_id), None, &cursor, &filter).await?,
  ))
}

async fn page(
  state: &AppState,
  org: Uuid,
  project: Option<Uuid>,
  reachable: Option<&[Uuid]>,
  cursor: &Cursor,
  filter: &IncidentFilter,
) -> ApiResult<Page<Incident>> {
  let limit = cursor.limit();
  let statuses: Option<Vec<String>> =
    (!filter.status.is_empty()).then(|| filter.status.iter().map(|s| s.as_str().to_owned()).collect());
  let severities: Option<Vec<String>> =
    (!filter.severity.is_empty()).then(|| filter.severity.iter().map(|s| s.as_str().to_owned()).collect());
  let (words, number) = search(filter.q.as_deref());
  let rows = sqlx::query_as!(
    Incident,
    r#"SELECT i.id AS "id!", i.number AS "number!", i.check_id, c.name AS "check_name?", c.kind AS "check_kind?",
              i.project_id AS "project_id!", p.slug AS "project_slug!",
              i.status AS "status!", i.resolution, i.severity AS "severity!", i.title AS "title!", i.cause,
              i.manual AS "manual!", i.assignee_id, assignee.name AS "assignee?", i.opened_at AS "opened_at!",
              i.acknowledged_at, ack.name AS "acknowledged_by?", i.resolved_at, i.first_run_id, i.last_run_id,
              i.failing_locations AS "failing_locations!",
              coalesce((SELECT pm.state FROM incident_postmortems pm WHERE pm.incident_id = i.id), 'none')
                AS "postmortem!",
              i.parent_id, (SELECT parent.number FROM incidents parent WHERE parent.id = i.parent_id) AS parent_number,
              (SELECT count(*) FROM incidents child WHERE child.parent_id = i.id) AS "child_count!"
       FROM incidents i
       JOIN projects p ON p.id = i.project_id
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN users ack ON ack.id = i.acknowledged_by
       LEFT JOIN users assignee ON assignee.id = i.assignee_id
       WHERE i.org_id = $1 AND i.id < $2
         AND ($3::text[] IS NULL OR i.status = ANY($3))
         AND ($4::uuid IS NULL OR i.check_id = $4)
         AND ($5::text[] IS NULL OR i.severity = ANY($5))
         AND ($6::uuid IS NULL OR i.assignee_id = $6)
         AND ($8::uuid IS NULL OR i.project_id = $8)
         AND ($9::uuid[] IS NULL OR i.project_id = ANY($9))
         AND ($10::text IS NULL OR i.title ILIKE $10 OR c.name ILIKE $10 OR i.cause ILIKE $10 OR i.number = $11)
         AND ($12::uuid IS NULL OR i.parent_id = $12)
       ORDER BY i.id DESC LIMIT $7"#,
    org,
    cursor.before(),
    statuses.as_deref(),
    filter.check,
    severities.as_deref(),
    filter.assignee,
    limit + 1,
    project,
    reachable,
    words,
    number,
    filter.parent,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Page::from_overfetch(rows, limit, |row| row.id))
}

/// `q` as an `ILIKE` pattern, and as an incident number when it is one
/// (`42`, `#42`, `INC-42`).
fn search(q: Option<&str>) -> (Option<String>, Option<i32>) {
  let Some(q) = q.map(str::trim).filter(|q| !q.is_empty()) else {
    return (None, None);
  };
  let escaped = q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
  let digits = q.trim_start_matches('#');
  let digits = digits
    .get(..4)
    .filter(|prefix| prefix.eq_ignore_ascii_case("inc-"))
    .map_or(digits, |_| &digits[4..]);
  (Some(format!("%{escaped}%")), digits.parse().ok())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentEvent {
  pub id: Uuid,
  /// `opened`, `location_failing`, `location_recovered`, `escalated`, `reminded`, `acknowledged`,
  /// `unacknowledged` (still open past the policy's acknowledgement timeout),
  /// `paged` (body: whom the first step paged), `page_failed` (body: which
  /// channel did not take which message, and why),
  /// `assigned` (body: the assignee's name, empty when unassigned),
  /// `severity` (body: the new severity), `renamed`, `comment`,
  /// `status_update` (body: the status page's title), `postmortem` (body:
  /// its new state, or `published`), `attached` (body: the parent),
  /// `child_attached` and `child_detached` (body: the child), `detached`,
  /// `resolved`.
  pub kind: String,
  pub body: String,
  pub author: Option<String>,
  pub run_id: Option<Uuid>,
  /// Marked as key, for the postmortem.
  pub key: bool,
  pub created_at: DateTime<Utc>,
  /// The agent run that wrote it, when the agent did.
  pub agent_run_id: Option<Uuid>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentDetail {
  #[serde(flatten)]
  pub incident: Incident,
  pub events: Vec<IncidentEvent>,
  /// The status reports telling its story, on any page of the organization.
  pub reports: Vec<crate::api::status::reports::IncidentReport>,
  /// The incidents attached to it, in projects the caller reaches.
  pub attached: Vec<RelatedIncident>,
  /// The one it is attached to, when the caller reaches its project.
  pub parent: Option<RelatedIncident>,
  pub can: Vec<IncidentAction>,
}

/// An incident of the caller's project, with its timeline.
async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<IncidentDetail> {
  let incident = sqlx::query_as!(
    Incident,
    // Pinned non-null: with enough users the planner turns the outer joins
    // round, and sqlx then reads the incident's own columns as nullable.
    r#"SELECT i.id AS "id!", i.number AS "number!", i.check_id, c.name AS "check_name?", c.kind AS "check_kind?",
              i.project_id AS "project_id!", p.slug AS "project_slug!",
              i.status AS "status!", i.resolution, i.severity AS "severity!", i.title AS "title!", i.cause,
              i.manual AS "manual!", i.assignee_id, assignee.name AS "assignee?", i.opened_at AS "opened_at!",
              i.acknowledged_at, ack.name AS "acknowledged_by?", i.resolved_at, i.first_run_id, i.last_run_id,
              i.failing_locations AS "failing_locations!",
              coalesce((SELECT pm.state FROM incident_postmortems pm WHERE pm.incident_id = i.id), 'none')
                AS "postmortem!",
              i.parent_id, (SELECT parent.number FROM incidents parent WHERE parent.id = i.parent_id) AS parent_number,
              (SELECT count(*) FROM incidents child WHERE child.parent_id = i.id) AS "child_count!"
       FROM incidents i
       JOIN projects p ON p.id = i.project_id
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN users ack ON ack.id = i.acknowledged_by
       LEFT JOIN users assignee ON assignee.id = i.assignee_id
       WHERE i.id = $1 AND i.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  let events = sqlx::query_as!(
    IncidentEvent,
    r#"SELECT e.id, e.kind, e.body,
              coalesce(u.name, CASE WHEN e.agent_run_id IS NOT NULL THEN 'ferricheck agent' END) AS "author?",
              e.run_id, e.key, e.created_at, e.agent_run_id
       FROM incident_events e LEFT JOIN users u ON u.id = e.author_id
       WHERE e.incident_id = $1 ORDER BY e.id"#,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  let can = actions(access, &incident);
  let reports = crate::api::status::reports::of_incident(state, id).await?;
  let related = sqlx::query_as!(
    RelatedIncident,
    r#"SELECT i.id, i.number, i.title, i.status, p.slug AS project_slug, i.check_id,
              (i.parent_id IS NOT DISTINCT FROM $1) AS "child!"
       FROM incidents i JOIN projects p ON p.id = i.project_id
       WHERE (i.parent_id = $1 OR i.id = $2) AND p.deleted_at IS NULL
         AND ($3::uuid[] IS NULL OR i.project_id = ANY($3))
       ORDER BY i.number"#,
    id,
    incident.parent_id,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  let (attached, parent): (Vec<RelatedIncident>, Vec<RelatedIncident>) = related.into_iter().partition(|r| r.child);
  Ok(IncidentDetail {
    incident,
    events,
    reports,
    attached,
    parent: parent.into_iter().next(),
    can,
  })
}

/// An incident attached to another, or the one it is attached to.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RelatedIncident {
  pub id: Uuid,
  pub number: i32,
  pub title: String,
  #[schema(value_type = IncidentStatus)]
  pub status: String,
  pub project_slug: String,
  pub check_id: Option<Uuid>,
  #[serde(skip)]
  pub child: bool,
}

/// What the caller may do with `incident` now.
fn actions(access: &ProjectAccess, incident: &Incident) -> Vec<IncidentAction> {
  if access.allow(ProjectAction::IncidentsRespond).is_err() {
    return Vec::new();
  }
  let mut can = Vec::new();
  if incident.status == "open" {
    can.push(IncidentAction::Acknowledge);
  }
  if incident.status != "resolved" {
    can.push(IncidentAction::Resolve);
  }
  can.extend([IncidentAction::Edit, IncidentAction::Comment]);
  if access.require(OrgAction::StatusReportsPost).is_ok() {
    can.push(IncidentAction::Publish);
  }
  if incident.parent_id.is_some() || (incident.status != "resolved" && incident.child_count == 0) {
    can.push(IncidentAction::Attach);
  }
  can
}

/// Get an incident.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = IncidentDetail)))]
async fn get_incident(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, _, id) = path;
  Ok(Json(load(&state, &access, id).await?))
}

/// Locks one of the project's incidents for a change; another project's is
/// not found.
async fn lock(tx: &mut Transaction<'_, Postgres>, project: Uuid, id: Uuid) -> ApiResult<()> {
  sqlx::query_scalar!(
    "SELECT id FROM incidents WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    project
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  Ok(())
}

/// The assignee's name, once they are known to reach the incident's
/// project: someone who cannot open the incident cannot own it.
async fn assignee_name(state: &AppState, org: Uuid, project: Uuid, user: Uuid) -> ApiResult<String> {
  crate::api::projects::people_reaching(state, org, project)
    .await?
    .into_iter()
    .find(|person| person.user_id == user)
    .map(|person| person.name)
    .ok_or_else(|| ApiError::invalid("assigneeId", "they do not reach this project"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentInput {
  pub title: String,
  /// The project's check it concerns; failures of that check join this
  /// incident.
  pub check_id: Option<Uuid>,
  /// Defaults to the check's severity, or major without a check.
  pub severity: Option<Severity>,
  pub assignee_id: Option<Uuid>,
  /// What is known so far, the first entry on the timeline.
  pub note: Option<String>,
}

/// Open an incident.
///
/// Opens an incident by hand, for a problem no check caught or one a check
/// is about to. It alerts like any other and stays open until resolved.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents", tag = "incidents", params(("org" = String, Path), ("project" = String, Path)),
  request_body = IncidentInput, responses((status = 201, body = IncidentDetail)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<IncidentInput>,
) -> ApiResult<(StatusCode, Json<IncidentDetail>)> {
  access.allow(ProjectAction::IncidentsRespond)?;
  let title = required("title", &input.title, 200)?;
  let note = input.note.as_deref().map(str::trim).unwrap_or_default();
  if note.chars().count() > 5000 {
    return Err(ApiError::invalid("note", "at most 5000 characters"));
  }
  let mut tx = state.db.begin().await?;
  let check_severity = match input.check_id {
    Some(check) => Some(
      sqlx::query_scalar!(
        "SELECT severity FROM checks WHERE id = $1 AND project_id = $2",
        check,
        access.project_id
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
    Some(user) => Some(assignee_name(&state, access.org_id, access.project_id, user).await?),
    None => None,
  };
  let id = sqlx::query_scalar!(
    r#"INSERT INTO incidents (org_id, project_id, check_id, status, title, manual, severity, assignee_id)
       VALUES ($1, $6, $2, 'open', $3, true, $4, $5)
       ON CONFLICT (check_id) WHERE status <> 'resolved' DO NOTHING
       RETURNING id"#,
    access.org_id,
    input.check_id,
    title,
    severity,
    input.assignee_id,
    access.project_id,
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
  alerts::incident_opened(&mut tx, id).await?;
  status::automation::incident_opened(&mut tx, id).await?;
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
    Some(access.project_id),
    EventKind::IncidentOpened,
    json!({ "incidentId": id, "checkId": input.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(load(&state, &access, id).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentUpdate {
  pub title: Option<String>,
  pub severity: Option<Severity>,
  /// Omit to keep the assignee; `null` unassigns.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub assignee_id: Patch<Uuid>,
  /// The open incident to attach it to, in any project the caller responds
  /// in. An attached incident stops paging and is told and written up as
  /// part of its parent, but still resolves on its own. Omit to keep it;
  /// `null` detaches.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub parent_id: Patch<Uuid>,
}

/// Update an incident.
///
/// Changes the title, severity, assignee or parent; each change lands on the
/// timeline.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = IncidentUpdate,
  responses((status = 200, body = IncidentDetail)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(change): Json<IncidentUpdate>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let title = change
    .title
    .as_deref()
    .map(|title| required("title", title, 200))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  let current = sqlx::query!(
    "SELECT title, severity, assignee_id, check_id FROM incidents WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    access.project_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("incident"))?;
  let (parent_given, parent) = change.parent_id.split();
  let mut told = Vec::new();
  if parent_given {
    told = set_parent(&mut tx, &access, id, parent).await?;
  }
  let mut events: Vec<(&str, String)> = Vec::new();
  if let Some(title) = title.as_ref().filter(|title| **title != current.title) {
    events.push(("renamed", title.clone()));
  }
  let severity = change.severity.map(Severity::as_str);
  if let Some(severity) = severity.filter(|severity| *severity != current.severity) {
    events.push(("severity", severity.to_owned()));
  }
  let assignee = match change.assignee_id {
    Patch::Keep => current.assignee_id,
    Patch::Clear => None,
    Patch::Set(user) => Some(user),
  };
  if assignee != current.assignee_id {
    let name = match assignee {
      Some(user) => assignee_name(&state, access.org_id, access.project_id, user).await?,
      None => String::new(),
    };
    events.push(("assigned", name));
  }
  if events.is_empty() && told.is_empty() {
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
      "INSERT INTO incident_events (incident_id, kind, body, author_id, agent_run_id) VALUES ($1, $2, $3, $4, $5)",
      id,
      kind,
      body,
      access.actor.user_id(),
      access.actor.agent_run(),
    )
    .execute(&mut *tx)
    .await?;
  }
  let mut changed: Vec<&str> = events.iter().map(|(kind, _)| *kind).collect();
  if !told.is_empty() {
    changed.push("parent");
  }
  audit::record(&mut *tx, &access, "incident.updated", id, json!({ "changed": changed })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id, "checkId": current.check_id }),
  )
  .await?;
  for (incident, project) in told {
    publish(
      &mut *tx,
      access.org_id,
      Some(project),
      EventKind::IncidentUpdated,
      json!({ "incidentId": incident }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// The incident's organization and project, locked for the change.
async fn lock_any(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> ApiResult<(Uuid, Uuid)> {
  let row = sqlx::query!("SELECT org_id, project_id FROM incidents WHERE id = $1 FOR UPDATE", id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiError::NotFound("incident"))?;
  Ok((row.org_id, row.project_id))
}

/// Acknowledges an open incident as `actor`: tells everyone paged, stops
/// the escalation, and records it on the timeline and in the audit log.
/// Whoever calls it has decided `actor` may.
pub(crate) async fn acknowledge(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  actor: &audit::Actor<'_>,
) -> ApiResult<()> {
  let (org, project) = lock_any(tx, incident).await?;
  let check = sqlx::query_scalar!(
    r#"UPDATE incidents SET status = 'acknowledged', acknowledged_at = now(), acknowledged_by = $2
       WHERE id = $1 AND status = 'open'
       RETURNING check_id"#,
    incident,
    actor.user,
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("only an open incident can be acknowledged".to_owned()))?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, author_id) VALUES ($1, 'acknowledged', $2)",
    incident,
    actor.user
  )
  .execute(&mut **tx)
  .await?;
  alerts::incident_acknowledged(tx, incident).await?;
  audit::write(
    &mut **tx,
    audit::Scope::Project { org, project },
    *actor,
    "incident.acknowledged",
    incident,
    json!({}),
  )
  .await?;
  publish(
    &mut **tx,
    org,
    Some(project),
    EventKind::IncidentUpdated,
    json!({ "incidentId": incident, "checkId": check }),
  )
  .await?;
  Ok(())
}

/// Resolves an incident as `actor`, with what fixed it when there is a
/// note. If the check is still failing, its next failure opens a new one.
pub(crate) async fn resolve(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  actor: &audit::Actor<'_>,
  note: &str,
  resolution: Resolution,
) -> ApiResult<()> {
  let (org, project) = lock_any(tx, incident).await?;
  let check = sqlx::query_scalar!(
    r#"UPDATE incidents SET status = 'resolved', resolution = $2, resolved_at = now(), failing_locations = '{}'
       WHERE id = $1 AND status <> 'resolved'
       RETURNING check_id"#,
    incident,
    resolution.as_str(),
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the incident is already resolved".to_owned()))?;
  // Start counting from zero, so the still-failing check reopens only after
  // it crosses its threshold again.
  sqlx::query!(
    "UPDATE check_state SET consecutive_failures = 0 WHERE check_id = $1",
    check
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'resolved', $2, $3)",
    incident,
    match (note.is_empty(), resolution) {
      (false, _) => note,
      (true, Resolution::Fixed) => "Resolved by hand",
      (true, Resolution::NotAnIncident) => "Not an incident",
    },
    actor.user
  )
  .execute(&mut **tx)
  .await?;
  alerts::incident_resolved(tx, incident).await?;
  status::automation::incident_resolved(tx, incident).await?;
  audit::write(
    &mut **tx,
    audit::Scope::Project { org, project },
    *actor,
    "incident.resolved",
    incident,
    json!({ "resolution": resolution.as_str() }),
  )
  .await?;
  publish(
    &mut **tx,
    org,
    Some(project),
    EventKind::IncidentResolved,
    json!({ "incidentId": incident, "checkId": check }),
  )
  .await?;
  Ok(())
}

/// Acknowledge an incident.
///
/// Tells everyone (and `PagerDuty`) that someone is on it, and stops the
/// escalation and reminders.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", tag = "incidents",
  operation_id = "acknowledge",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = IncidentDetail)))]
async fn acknowledge_incident(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.project_id, id).await?;
  acknowledge(&mut tx, id, &audit::Actor::from(&access.org)).await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct ResolveRequest {
  /// What fixed it, recorded on the timeline.
  pub note: Option<String>,
  /// `fixed` unless said otherwise.
  #[serde(default)]
  pub resolution: Resolution,
}

/// Resolve an incident.
///
/// Closes the incident by hand. If the check is still failing, its next
/// failure opens a new one.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", tag = "incidents",
  operation_id = "resolve",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = ResolveRequest,
  responses((status = 200, body = IncidentDetail)))]
async fn resolve_incident(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  body: Option<Json<ResolveRequest>>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let Json(body) = body.unwrap_or_default();
  let note = resolve_note(body.note)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.project_id, id).await?;
  resolve(&mut tx, id, &audit::Actor::from(&access.org), &note, body.resolution).await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// What fixed it, trimmed, within the 5000 characters a note may have.
pub(crate) fn resolve_note(note: Option<String>) -> ApiResult<String> {
  let note = note.map(|note| note.trim().to_owned()).unwrap_or_default();
  if note.chars().count() > 5000 {
    return Err(ApiError::invalid("note", "at most 5000 characters"));
  }
  Ok(note)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CommentRequest {
  pub body: String,
}

/// Comment on an incident.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = CommentRequest,
  responses((status = 201, body = IncidentEvent)))]
async fn comment(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(body): Json<CommentRequest>,
) -> ApiResult<(StatusCode, Json<IncidentEvent>)> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let text = non_empty("comment", &body.body, 5000)?;
  let mut tx = state.db.begin().await?;
  let exists = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if !exists {
    return Err(ApiError::NotFound("incident"));
  }
  let event = sqlx::query_as!(
    IncidentEvent,
    r#"WITH inserted AS (
         INSERT INTO incident_events (incident_id, kind, body, author_id, agent_run_id)
         VALUES ($1, 'comment', $2, $3, $4)
         RETURNING id, kind, body, author_id, run_id, key, created_at, agent_run_id
       )
       SELECT i.id AS "id!", i.kind AS "kind!", i.body AS "body!",
              coalesce(u.name, CASE WHEN i.agent_run_id IS NOT NULL THEN 'ferricheck agent' END) AS "author?",
              i.run_id, i.key AS "key!", i.created_at AS "created_at!", i.agent_run_id
       FROM inserted i LEFT JOIN users u ON u.id = i.author_id"#,
    id,
    text,
    access.actor.user_id(),
    access.actor.agent_run(),
  )
  .fetch_one(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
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

/// Attaches incident `id` to `parent`, or detaches it with `None`, answering
/// the other incidents whose timelines changed, with their projects.
async fn set_parent(
  tx: &mut Transaction<'_, Postgres>,
  access: &ProjectAccess,
  id: Uuid,
  parent: Option<Uuid>,
) -> ApiResult<Vec<(Uuid, Uuid)>> {
  let current = sqlx::query_as!(
    Child,
    r#"SELECT i.parent_id, i.number, i.title, i.status,
              EXISTS (SELECT 1 FROM incidents child WHERE child.parent_id = i.id) AS "has_children!"
       FROM incidents i WHERE i.id = $1"#,
    id
  )
  .fetch_one(&mut **tx)
  .await?;
  if current.parent_id == parent {
    return Ok(Vec::new());
  }
  let actor = access.actor.user_id();
  let mut told = Vec::new();
  if let Some(old) = current.parent_id {
    let project = sqlx::query_scalar!("SELECT project_id FROM incidents WHERE id = $1", old)
      .fetch_one(&mut **tx)
      .await?;
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'child_detached', $2, $3)",
      old,
      format!("INC-{} {}", current.number, current.title),
      actor,
    )
    .execute(&mut **tx)
    .await?;
    told.push((old, project));
  }
  if let Some(parent) = parent {
    let project = attach(tx, access, id, &current, parent).await?;
    told.push((parent, project));
  } else {
    sqlx::query!("UPDATE incidents SET parent_id = NULL WHERE id = $1", id)
      .execute(&mut **tx)
      .await?;
    alerts::incident_detached(tx, id).await?;
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'detached', '', $2)",
      id,
      actor,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(told)
}

struct Child {
  parent_id: Option<Uuid>,
  number: i32,
  title: String,
  status: String,
  has_children: bool,
}

/// Attaches incident `id` to `parent`, answering the parent's project.
async fn attach(
  tx: &mut Transaction<'_, Postgres>,
  access: &ProjectAccess,
  id: Uuid,
  child: &Child,
  parent: Uuid,
) -> ApiResult<Uuid> {
  let actor = access.actor.user_id();
  if parent == id {
    return Err(ApiError::invalid(
      "parentId",
      "an incident cannot be attached to itself",
    ));
  }
  if child.status == "resolved" {
    return Err(ApiError::Conflict("a resolved incident cannot be attached".to_owned()));
  }
  if child.has_children {
    return Err(ApiError::Conflict(
      "incidents are attached to this one; detach them before attaching it elsewhere".to_owned(),
    ));
  }
  let target = sqlx::query!(
    "SELECT project_id, number, title, status, parent_id FROM incidents WHERE id = $1 AND org_id = $2 FOR UPDATE",
    parent,
    access.org_id,
  )
  .fetch_optional(&mut **tx)
  .await?
  .filter(|target| {
    access
      .reachable()
      .is_none_or(|reach| reach.contains(&target.project_id))
  })
  .ok_or_else(|| ApiError::invalid("parentId", "no such incident"))?;
  if !access.may(target.project_id, ProjectAction::IncidentsRespond) {
    return Err(ApiError::Forbidden("you do not respond to incidents in that project"));
  }
  if target.status == "resolved" {
    return Err(ApiError::Conflict(
      "attach it to an incident that is still open".to_owned(),
    ));
  }
  if target.parent_id.is_some() {
    return Err(ApiError::Conflict(format!(
      "INC-{} is itself attached to another incident; attach this one there",
      target.number
    )));
  }
  sqlx::query!("UPDATE incidents SET parent_id = $2 WHERE id = $1", id, parent)
    .execute(&mut **tx)
    .await?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'attached', $2, $3)",
    id,
    format!("INC-{} {}", target.number, target.title),
    actor,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'child_attached', $2, $3)",
    parent,
    format!("INC-{} {}", child.number, child.title),
    actor,
  )
  .execute(&mut **tx)
  .await?;
  // The parent pages for the outage now; the child's own escalation
  // and reminders would page the same people again.
  alerts::incident_attached(tx, id, parent).await?;
  Ok(target.project_id)
}
