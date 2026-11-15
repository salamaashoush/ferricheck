//! What the team learned from an incident and will change: its postmortem,
//! the key events on its timeline, its follow-ups, and the public
//! postmortem its status reports show.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::api::locations::Patch;
use crate::api::types::{Cursor, Page, required};
use crate::auth::{OrgAccess, ProjectAccess, reached_projects};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_postmortem, save_postmortem))
    .routes(routes!(publish_postmortem))
    .routes(routes!(mark_key))
    .routes(routes!(list_incident_follow_ups, add_follow_up))
    .routes(routes!(change_follow_up, delete_follow_up))
    .routes(routes!(org_follow_ups))
    .routes(routes!(project_follow_ups))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PostmortemState {
  /// Nobody has started one.
  None,
  Draft,
  InReview,
  Completed,
}

impl PostmortemState {
  const fn as_str(self) -> &'static str {
    match self {
      Self::None => "none",
      Self::Draft => "draft",
      Self::InReview => "in_review",
      Self::Completed => "completed",
    }
  }

  pub(crate) fn of(text: Option<&str>) -> Self {
    match text {
      Some("draft") => Self::Draft,
      Some("in_review") => Self::InReview,
      Some("completed") => Self::Completed,
      _ => Self::None,
    }
  }
}

/// What a new postmortem starts from: the sections most teams write.
const TEMPLATE: &str = "## Summary\n\nWhat happened, in two or three sentences.\n\n\
## Impact\n\nWho noticed, what they could not do, and for how long.\n\n\
## Root cause\n\nWhy it happened, as far down as you can go.\n\n\
## Resolution\n\nWhat stopped it.\n\n\
## What went well\n\n\n## What we change\n\nEach change is a follow-up below, with an owner and a date.\n";

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyEvent {
  pub id: Uuid,
  pub kind: String,
  pub body: String,
  pub author: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpState {
  Open,
  Done,
  WontDo,
}

impl FollowUpState {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Open => "open",
      Self::Done => "done",
      Self::WontDo => "wont_do",
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FollowUp {
  pub id: Uuid,
  pub incident_id: Uuid,
  pub incident_number: i32,
  pub incident_title: String,
  pub project_slug: String,
  pub title: String,
  pub owner_id: Option<Uuid>,
  pub owner: Option<String>,
  pub due_on: Option<NaiveDate>,
  #[schema(value_type = FollowUpState)]
  pub state: String,
  pub link: Option<String>,
  pub created_at: DateTime<Utc>,
  pub closed_at: Option<DateTime<Utc>>,
}

/// Where the public postmortem went.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublishedOn {
  pub page_id: Uuid,
  pub page_title: String,
  pub report_id: Uuid,
  pub published_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Postmortem {
  pub state: PostmortemState,
  /// Markdown; the template until someone saves.
  pub body: String,
  /// What readers of the incident's status reports may see.
  pub public_body: String,
  pub author: Option<String>,
  pub updated_at: Option<DateTime<Utc>>,
  pub completed_at: Option<DateTime<Utc>>,
  pub key_events: Vec<KeyEvent>,
  pub follow_ups: Vec<FollowUp>,
  /// The incident's published status reports, and when each got the public postmortem.
  pub reports: Vec<PublishedOn>,
}

/// One of the project's incidents, locked; another project's is not found.
async fn incident(tx: &mut Transaction<'_, Postgres>, project: Uuid, id: Uuid) -> ApiResult<Uuid> {
  sqlx::query_scalar!(
    "SELECT org_id FROM incidents WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    project
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("incident"))
}

async fn follow_ups(
  state: &AppState,
  org: Uuid,
  incident: Option<Uuid>,
  projects: Option<&[Uuid]>,
  filter: &FollowUpFilter,
  cursor: &Cursor,
) -> ApiResult<Vec<FollowUp>> {
  Ok(
    sqlx::query_as!(
      FollowUp,
      r#"SELECT f.id, f.incident_id, i.number AS incident_number, i.title AS incident_title, p.slug AS project_slug,
              f.title, f.owner_id, u.name AS "owner?", f.due_on, f.state, f.link, f.created_at, f.closed_at
       FROM incident_follow_ups f
       JOIN incidents i ON i.id = f.incident_id
       JOIN projects p ON p.id = i.project_id
       LEFT JOIN users u ON u.id = f.owner_id
       WHERE i.org_id = $1 AND ($2::uuid IS NULL OR f.incident_id = $2)
         AND ($3::uuid[] IS NULL OR i.project_id = ANY($3)) AND p.deleted_at IS NULL
         AND ($4::text IS NULL OR f.state = $4) AND ($5::uuid IS NULL OR f.owner_id = $5)
         AND f.id < $6
       ORDER BY f.state = 'open' DESC, f.due_on NULLS LAST, f.id DESC
       LIMIT $7"#,
      org,
      incident,
      projects,
      filter.state.map(FollowUpState::as_str),
      filter.owner,
      cursor.before(),
      cursor.limit() + 1,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

async fn load(state: &AppState, org: Uuid, id: Uuid) -> ApiResult<Postmortem> {
  let row = sqlx::query!(
    r#"SELECT pm.body, pm.state, pm.public_body, u.name AS "author?", pm.updated_at, pm.completed_at
       FROM incident_postmortems pm LEFT JOIN users u ON u.id = pm.author_id WHERE pm.incident_id = $1"#,
    id
  )
  .fetch_optional(&state.db)
  .await?;
  let key_events = sqlx::query_as!(
    KeyEvent,
    r#"SELECT e.id, e.kind, e.body, u.name AS "author?", e.created_at
       FROM incident_events e LEFT JOIN users u ON u.id = e.author_id
       WHERE e.incident_id = $1 AND e.key ORDER BY e.id"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  let reports = sqlx::query_as!(
    PublishedOn,
    r#"SELECT p.id AS page_id, p.title AS page_title, r.id AS report_id, r.postmortem_at AS published_at
       FROM status_report_incidents ri JOIN status_reports r ON r.id = ri.report_id
       JOIN status_pages p ON p.id = r.page_id
       WHERE ri.incident_id = $1 AND NOT r.draft ORDER BY r.id"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  let cursor = Cursor {
    before: None,
    limit: Some(200),
  };
  let follow_ups = follow_ups(state, org, Some(id), None, &FollowUpFilter::default(), &cursor).await?;
  Ok(match row {
    Some(row) => Postmortem {
      state: PostmortemState::of(Some(&row.state)),
      body: row.body,
      public_body: row.public_body,
      author: row.author,
      updated_at: Some(row.updated_at),
      completed_at: row.completed_at,
      key_events,
      follow_ups,
      reports,
    },
    None => Postmortem {
      state: PostmortemState::None,
      body: TEMPLATE.to_owned(),
      public_body: String::new(),
      author: None,
      updated_at: None,
      completed_at: None,
      key_events,
      follow_ups,
      reports,
    },
  })
}

/// Get a postmortem.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = Postmortem)))]
async fn get_postmortem(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Postmortem>> {
  let (_, _, id) = path;
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id
  )
  .fetch_one(&state.db)
  .await?;
  if !found {
    return Err(ApiError::NotFound("incident"));
  }
  Ok(Json(load(&state, access.org_id, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemInput {
  pub body: String,
  /// `draft`, `in_review` or `completed`. Saving a completed postmortem
  /// needs it set back to `draft` or `in_review` first.
  pub state: PostmortemState,
  #[serde(default)]
  pub public_body: String,
}

/// Save a postmortem.
///
/// Saves the postmortem. A completed one is read-only until it is reopened
/// as a draft or in review.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = PostmortemInput,
  responses((status = 200, body = Postmortem)))]
async fn save_postmortem(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<PostmortemInput>,
) -> ApiResult<Json<Postmortem>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  if input.state == PostmortemState::None {
    return Err(ApiError::invalid(
      "state",
      "a saved postmortem is a draft, in review or completed",
    ));
  }
  if input.body.chars().count() > 100_000 || input.public_body.chars().count() > 10_000 {
    return Err(ApiError::invalid("body", "the postmortem is too long"));
  }
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  let before = sqlx::query_scalar!("SELECT state FROM incident_postmortems WHERE incident_id = $1", id)
    .fetch_optional(&mut *tx)
    .await?;
  if before.as_deref() == Some("completed") && input.state == PostmortemState::Completed {
    return Err(ApiError::Conflict(
      "the postmortem is completed; reopen it as a draft to change it".to_owned(),
    ));
  }
  sqlx::query!(
    r#"INSERT INTO incident_postmortems (incident_id, body, state, public_body, author_id, completed_at)
       VALUES ($1, $2, $3, $4, $5, CASE WHEN $3 = 'completed' THEN now() END)
       ON CONFLICT (incident_id) DO UPDATE SET body = $2, state = $3, public_body = $4, updated_at = now(),
         completed_at = CASE WHEN $3 = 'completed' THEN now() END"#,
    id,
    input.body,
    input.state.as_str(),
    input.public_body.trim(),
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  if before.as_deref() != Some(input.state.as_str()) {
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'postmortem', $2, $3)",
      id,
      input.state.as_str(),
      access.actor.user_id(),
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "incident.postmortem_saved",
    id,
    json!({ "state": input.state }),
  )
  .await?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, org, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PublishPostmortem {
  /// Tell each report's subscribers; true unless false.
  #[serde(default = "yes")]
  pub notify: bool,
}

const fn yes() -> bool {
  true
}

/// Publish a postmortem.
///
/// Publishes the public postmortem on every published status report of the
/// incident: readers see it under the report.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem/publish", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = PublishPostmortem,
  responses((status = 200, body = Postmortem)))]
async fn publish_postmortem(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<PublishPostmortem>,
) -> ApiResult<Json<Postmortem>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  access.require(OrgAction::StatusReportsPost)?;
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  let public = sqlx::query_scalar!(
    "SELECT public_body FROM incident_postmortems WHERE incident_id = $1",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .filter(|text| !text.trim().is_empty())
  .ok_or_else(|| ApiError::invalid("publicBody", "write the public postmortem first"))?;
  let reports = sqlx::query!(
    r#"UPDATE status_reports r SET postmortem = $2, postmortem_at = now(), updated_at = now()
       FROM status_report_incidents ri
       WHERE ri.report_id = r.id AND ri.incident_id = $1 AND NOT r.draft
       RETURNING r.id, r.page_id"#,
    id,
    public,
  )
  .fetch_all(&mut *tx)
  .await?;
  if reports.is_empty() {
    return Err(ApiError::Conflict(
      "the incident has no published status report to put it on".to_owned(),
    ));
  }
  for report in &reports {
    if input.notify {
      sqlx::query!(
        r#"INSERT INTO status_deliveries (subscriber_id, kind, report_id)
           SELECT s.id, 'postmortem', $1 FROM status_subscribers s
           WHERE s.page_id = $2 AND s.confirmed_at IS NOT NULL AND s.disabled_at IS NULL
             AND (s.all_components OR EXISTS (
               SELECT 1 FROM status_subscriber_components x JOIN status_component_phases ph
               ON ph.component_id = x.component_id WHERE x.subscriber_id = s.id AND ph.report_id = $1))"#,
        report.id,
        report.page_id,
      )
      .execute(&mut *tx)
      .await?;
    }
    crate::api::status::changed(&mut tx, org, report.page_id).await?;
  }
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'postmortem', 'published', $2)",
    id,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "incident.postmortem_published",
    id,
    json!({ "reports": reports.iter().map(|r| r.id).collect::<Vec<_>>() }),
  )
  .await?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, org, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct KeyEventInput {
  pub key: bool,
}

/// Mark a timeline event as key.
///
/// Marks a timeline event as key, or not: the postmortem lists key events.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/events/{event}/key", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("event" = Uuid, Path)),
  request_body = KeyEventInput, responses((status = 204)))]
async fn mark_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Json(input): Json<KeyEventInput>,
) -> ApiResult<StatusCode> {
  let (_, _, id, event) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  sqlx::query!(
    "UPDATE incident_events SET key = $3 WHERE id = $1 AND incident_id = $2 RETURNING id",
    event,
    id,
    input.key,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("event"))?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct FollowUpFilter {
  pub state: Option<FollowUpState>,
  /// The owner's user id.
  pub owner: Option<Uuid>,
}

/// List an incident's follow-ups.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = Page<FollowUp>)))]
async fn list_incident_follow_ups(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Page<FollowUp>>> {
  let (_, _, id) = path;
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND project_id = $2) AS "found!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !found {
    return Err(ApiError::NotFound("incident"));
  }
  let cursor = Cursor {
    before: None,
    limit: Some(200),
  };
  Ok(Json(Page::all(
    follow_ups(
      &state,
      access.org_id,
      Some(id),
      Some(&[access.project_id]),
      &FollowUpFilter::default(),
      &cursor,
    )
    .await?,
  )))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpInput {
  pub title: String,
  /// Someone who reaches the project.
  pub owner_id: Option<Uuid>,
  pub due_on: Option<NaiveDate>,
  /// An issue elsewhere that tracks it.
  pub link: Option<String>,
}

async fn owner_reaches(state: &AppState, org: Uuid, project: Uuid, owner: Option<Uuid>) -> ApiResult<()> {
  if let Some(owner) = owner {
    let reaches = crate::api::projects::people_reaching(state, org, project)
      .await?
      .iter()
      .any(|person| person.user_id == owner);
    if !reaches {
      return Err(ApiError::invalid("ownerId", "they do not reach this project"));
    }
  }
  Ok(())
}

fn link(given: Option<&str>) -> ApiResult<Option<String>> {
  given
    .map(str::trim)
    .filter(|link| !link.is_empty())
    .map(|link| {
      url::Url::parse(link)
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http"))
        .map(|url| url.to_string())
        .ok_or_else(|| ApiError::invalid("link", "enter a full URL"))
    })
    .transpose()
}

/// Add a follow-up.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = FollowUpInput,
  responses((status = 201, body = Page<FollowUp>)))]
async fn add_follow_up(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<FollowUpInput>,
) -> ApiResult<(StatusCode, Json<Page<FollowUp>>)> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let title = required("title", &input.title, 200)?;
  let link = link(input.link.as_deref())?;
  owner_reaches(&state, access.org_id, access.project_id, input.owner_id).await?;
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  let follow_up = sqlx::query_scalar!(
    "INSERT INTO incident_follow_ups (incident_id, title, owner_id, due_on, link) VALUES ($1, $2, $3, $4, $5) RETURNING id",
    id,
    title,
    input.owner_id,
    input.due_on,
    link,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "incident.follow_up_added",
    follow_up,
    json!({ "incidentId": id, "title": title }),
  )
  .await?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  let cursor = Cursor {
    before: None,
    limit: Some(200),
  };
  Ok((
    StatusCode::CREATED,
    Json(Page::all(
      follow_ups(&state, org, Some(id), None, &FollowUpFilter::default(), &cursor).await?,
    )),
  ))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpChange {
  pub title: Option<String>,
  /// Omit to keep the owner; `null` leaves it without one.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub owner_id: Patch<Uuid>,
  #[serde(default)]
  #[schema(value_type = Option<NaiveDate>)]
  pub due_on: Patch<NaiveDate>,
  pub state: Option<FollowUpState>,
  #[serde(default)]
  #[schema(value_type = Option<String>)]
  pub link: Patch<String>,
}

/// Update a follow-up.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups/{follow_up}", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("follow_up" = Uuid, Path)),
  request_body = FollowUpChange, responses((status = 200, body = Page<FollowUp>)))]
async fn change_follow_up(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Json(change): Json<FollowUpChange>,
) -> ApiResult<Json<Page<FollowUp>>> {
  let (_, _, id, follow_up) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let title = change.title.as_deref().map(|t| required("title", t, 200)).transpose()?;
  let (link_given, link_value) = change.link.split();
  let link_value = if link_given { link(link_value.as_deref())? } else { None };
  let (owner_given, owner) = change.owner_id.split();
  let (due_given, due_on) = change.due_on.split();
  if owner_given {
    owner_reaches(&state, access.org_id, access.project_id, owner).await?;
  }
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  sqlx::query!(
    r#"UPDATE incident_follow_ups SET
         title = coalesce($3, title),
         owner_id = CASE WHEN $4 THEN $5 ELSE owner_id END,
         due_on = CASE WHEN $6 THEN $7 ELSE due_on END,
         state = coalesce($8, state),
         closed_at = CASE WHEN coalesce($8, state) = 'open' THEN NULL ELSE coalesce(closed_at, now()) END,
         link = CASE WHEN $9 THEN $10 ELSE link END
       WHERE id = $1 AND incident_id = $2 RETURNING id"#,
    follow_up,
    id,
    title,
    owner_given,
    owner,
    due_given,
    due_on,
    change.state.map(FollowUpState::as_str),
    link_given,
    link_value,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("follow-up"))?;
  audit::record(
    &mut *tx,
    &access,
    "incident.follow_up_changed",
    follow_up,
    json!({ "incidentId": id, "state": change.state }),
  )
  .await?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  let cursor = Cursor {
    before: None,
    limit: Some(200),
  };
  Ok(Json(Page::all(
    follow_ups(&state, org, Some(id), None, &FollowUpFilter::default(), &cursor).await?,
  )))
}

/// Delete a follow-up.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups/{follow_up}", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("follow_up" = Uuid, Path)),
  responses((status = 204)))]
async fn delete_follow_up(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id, follow_up) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let mut tx = state.db.begin().await?;
  let org = incident(&mut tx, access.project_id, id).await?;
  sqlx::query!(
    "DELETE FROM incident_follow_ups WHERE id = $1 AND incident_id = $2 RETURNING id",
    follow_up,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("follow-up"))?;
  audit::record(
    &mut *tx,
    &access,
    "incident.follow_up_deleted",
    follow_up,
    json!({ "incidentId": id }),
  )
  .await?;
  publish(
    &mut *tx,
    org,
    Some(access.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FollowUpProjects {
  /// Only these projects', each by slug or id; repeat it for more than one.
  #[serde(default)]
  pub project: Vec<String>,
}

/// List follow-ups across projects.
///
/// Follow-ups of every project the caller reaches: open ones first, the
/// soonest due first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/follow-ups", tag = "incidents",
  params(("org" = String, Path), Cursor, FollowUpFilter, FollowUpProjects),
  responses((status = 200, body = Page<FollowUp>)))]
async fn org_follow_ups(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<FollowUpFilter>,
  crate::extract::Query(facet): crate::extract::Query<FollowUpProjects>,
) -> ApiResult<Json<Page<FollowUp>>> {
  let named = reached_projects(&state, &access, &facet.project).await?;
  let projects = named.as_deref().or_else(|| access.reachable());
  let rows = follow_ups(&state, access.org_id, None, projects, &filter, &cursor).await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}

/// List a project's follow-ups.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/follow-ups", tag = "incidents",
  params(("org" = String, Path), ("project" = String, Path), Cursor, FollowUpFilter),
  responses((status = 200, body = Page<FollowUp>)))]
async fn project_follow_ups(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<FollowUpFilter>,
) -> ApiResult<Json<Page<FollowUp>>> {
  let rows = follow_ups(
    &state,
    access.org_id,
    None,
    Some(&[access.project_id]),
    &filter,
    &cursor,
  )
  .await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}
