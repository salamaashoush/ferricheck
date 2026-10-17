use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{Cursor, Page, non_empty};
use crate::auth::{ClientIp, OrgAccess};
use crate::engine::record::enqueue;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list))
    .routes(routes!(get_incident))
    .routes(routes!(acknowledge))
    .routes(routes!(resolve))
    .routes(routes!(comment))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Incident {
  pub id: Uuid,
  pub check_id: Uuid,
  pub check_name: String,
  pub check_kind: String,
  pub project_id: Uuid,
  pub status: String,
  pub title: String,
  pub cause: Option<String>,
  pub opened_at: DateTime<Utc>,
  pub acknowledged_at: Option<DateTime<Utc>>,
  pub acknowledged_by: Option<String>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub first_run_id: Uuid,
  pub last_run_id: Uuid,
  pub failing_locations: Vec<Uuid>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct IncidentFilter {
  /// `open` (open or acknowledged), `resolved`, or omitted for all.
  pub status: Option<String>,
  pub check: Option<Uuid>,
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
    r#"SELECT i.id, i.check_id, c.name AS check_name, c.kind AS check_kind, c.project_id, i.status, i.title, i.cause,
              i.opened_at, i.acknowledged_at, u.name AS "acknowledged_by?", i.resolved_at, i.first_run_id, i.last_run_id,
              i.failing_locations
       FROM incidents i JOIN checks c ON c.id = i.check_id
       LEFT JOIN users u ON u.id = i.acknowledged_by
       WHERE i.org_id = $1 AND i.id < $2
         AND ($3::bool IS NULL OR (i.status <> 'resolved') = $3)
         AND ($4::uuid IS NULL OR i.check_id = $4)
       ORDER BY i.id DESC LIMIT $5"#,
    access.org_id,
    cursor.before(),
    open,
    filter.check,
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentEvent {
  pub id: Uuid,
  /// `opened`, `location_failing`, `acknowledged`, `comment`, `resolved`.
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

async fn load(state: &AppState, org: Uuid, id: Uuid) -> ApiResult<IncidentDetail> {
  let incident = sqlx::query_as!(
    Incident,
    // Pinned non-null: with enough users the planner turns the outer join
    // round, and sqlx then reads the incident's own columns as nullable.
    r#"SELECT i.id AS "id!", i.check_id AS "check_id!", c.name AS "check_name!", c.kind AS "check_kind!",
              c.project_id AS "project_id!", i.status AS "status!", i.title AS "title!", i.cause,
              i.opened_at AS "opened_at!", i.acknowledged_at, u.name AS "acknowledged_by?", i.resolved_at,
              i.first_run_id AS "first_run_id!", i.last_run_id AS "last_run_id!", i.failing_locations AS "failing_locations!"
       FROM incidents i JOIN checks c ON c.id = i.check_id
       LEFT JOIN users u ON u.id = i.acknowledged_by
       WHERE i.id = $1 AND i.org_id = $2"#,
    id,
    org,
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
  Ok(Json(load(&state, access.org_id, id).await?))
}

/// Tells everyone (and `PagerDuty`) that someone is on it.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/incidents/{id}/acknowledge", tag = "incidents",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = IncidentDetail)))]
async fn acknowledge(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  access.write()?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"UPDATE incidents i SET status = 'acknowledged', acknowledged_at = now(), acknowledged_by = $3
       FROM checks c WHERE i.id = $1 AND i.org_id = $2 AND i.status = 'open' AND c.id = i.check_id
       RETURNING i.check_id, c.project_id"#,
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
  enqueue(&mut tx, access.org_id, row.project_id, row.check_id, id, "acknowledged").await?;
  audit::record(&mut *tx, &access, ip, "incident.acknowledged", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.updated",
    json!({ "incidentId": id, "checkId": row.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, access.org_id, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct ResolveRequest {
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
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
  body: Option<Json<ResolveRequest>>,
) -> ApiResult<Json<IncidentDetail>> {
  let (_, id) = path;
  access.write()?;
  let note = body.and_then(|Json(body)| body.note).unwrap_or_default();
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"UPDATE incidents i SET status = 'resolved', resolved_at = now(), failing_locations = '{}'
       FROM checks c WHERE i.id = $1 AND i.org_id = $2 AND i.status <> 'resolved' AND c.id = i.check_id
       RETURNING i.check_id, c.project_id"#,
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
    row.check_id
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
  enqueue(&mut tx, access.org_id, row.project_id, row.check_id, id, "resolved").await?;
  audit::record(&mut *tx, &access, ip, "incident.resolved", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    "incident.resolved",
    json!({ "incidentId": id, "checkId": row.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, access.org_id, id).await?))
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
  access.write()?;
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
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(event)))
}
