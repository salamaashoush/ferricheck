use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use ferricheck_core::protocol::{Artifact, RunDetail};

use crate::ai::{Diagnosis, DiagnosisInput};
use crate::api::types::{Cursor, Page};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_runs))
    .routes(routes!(check_runs))
    .routes(routes!(get_run))
    .routes(routes!(artifact))
    .routes(routes!(diagnose))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
  pub id: Uuid,
  pub check_id: Uuid,
  pub check_name: String,
  pub location_id: Option<Uuid>,
  pub trigger: String,
  pub status: String,
  pub attempt: i16,
  pub started_at: DateTime<Utc>,
  pub duration_ms: i32,
  pub error: Option<String>,
  pub in_maintenance: bool,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RunFilter {
  /// `passed`, `degraded`, `failed`, `error`, or `failures` for the last two.
  pub status: Option<String>,
  pub location: Option<Uuid>,
}

fn statuses(filter: &RunFilter) -> Option<Vec<String>> {
  filter.status.as_deref().map(|status| match status {
    "failures" => vec!["failed".to_owned(), "error".to_owned()],
    other => vec![other.to_owned()],
  })
}

/// Recent runs across the organization, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runs", tag = "runs", params(("org" = String, Path), Cursor, RunFilter),
  responses((status = 200, body = Page<RunSummary>)))]
async fn list_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<RunFilter>,
) -> ApiResult<Json<Page<RunSummary>>> {
  let limit = cursor.limit();
  let wanted = statuses(&filter);
  let rows = sqlx::query_as!(
    RunSummary,
    r#"SELECT r.id, r.check_id, c.name AS check_name, r.location_id, r.trigger, r.status, r.attempt, r.started_at,
              r.duration_ms, r.error, r.in_maintenance
       FROM runs r JOIN checks c ON c.id = r.check_id
       WHERE r.org_id = $1 AND r.id < $2
         AND ($3::text[] IS NULL OR r.status = ANY($3))
         AND ($4::uuid IS NULL OR r.location_id = $4)
       ORDER BY r.id DESC LIMIT $5"#,
    access.org_id,
    cursor.before(),
    wanted.as_deref(),
    filter.location,
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/checks/{id}/runs", tag = "runs",
  params(("org" = String, Path), ("id" = Uuid, Path), Cursor, RunFilter), responses((status = 200, body = Page<RunSummary>)))]
async fn check_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<RunFilter>,
) -> ApiResult<Json<Page<RunSummary>>> {
  let (_, check) = path;
  let limit = cursor.limit();
  let wanted = statuses(&filter);
  let rows = sqlx::query_as!(
    RunSummary,
    r#"SELECT r.id, r.check_id, c.name AS check_name, r.location_id, r.trigger, r.status, r.attempt, r.started_at,
              r.duration_ms, r.error, r.in_maintenance
       FROM runs r JOIN checks c ON c.id = r.check_id
       WHERE r.check_id = $1 AND c.org_id = $2 AND r.id < $3
         AND ($4::text[] IS NULL OR r.status = ANY($4))
         AND ($5::uuid IS NULL OR r.location_id = $5)
       ORDER BY r.id DESC LIMIT $6"#,
    check,
    access.org_id,
    cursor.before(),
    wanted.as_deref(),
    filter.location,
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Run {
  #[serde(flatten)]
  pub summary: RunSummary,
  pub detail: RunDetail,
  pub artifacts: Vec<Artifact>,
  pub diagnosis: Option<Diagnosis>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/runs/{id}", tag = "runs",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Run)))]
async fn get_run(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Run>> {
  let (_, id) = path;
  Ok(Json(load_run(&state, access.org_id, id).await?))
}

async fn load_run(state: &AppState, org: Uuid, id: Uuid) -> ApiResult<Run> {
  let row = sqlx::query!(
    r#"SELECT r.id, r.check_id, c.name AS check_name, r.location_id, r.trigger, r.status, r.attempt, r.started_at,
              r.duration_ms, r.error, r.in_maintenance, r.detail, r.artifacts, r.diagnosis
       FROM runs r JOIN checks c ON c.id = r.check_id
       WHERE r.id = $1 AND r.org_id = $2"#,
    id,
    org,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("run"))?;
  Ok(Run {
    summary: RunSummary {
      id: row.id,
      check_id: row.check_id,
      check_name: row.check_name,
      location_id: row.location_id,
      trigger: row.trigger,
      status: row.status,
      attempt: row.attempt,
      started_at: row.started_at,
      duration_ms: row.duration_ms,
      error: row.error,
      in_maintenance: row.in_maintenance,
    },
    detail: serde_json::from_value(row.detail).map_err(anyhow::Error::from)?,
    artifacts: serde_json::from_value(row.artifacts).map_err(anyhow::Error::from)?,
    // A diagnosis written by an older shape is dropped rather than failing the run.
    diagnosis: row.diagnosis.and_then(|value| serde_json::from_value(value).ok()),
  })
}

/// Streams an artifact (trace, screenshot, log) recorded with a run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runs/{id}/artifacts/{name}", tag = "runs",
  params(("org" = String, Path), ("id" = Uuid, Path), ("name" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream")))]
async fn artifact(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, String)>,
) -> ApiResult<Response> {
  let (_, id, name) = path;
  let artifact = sqlx::query!(
    r#"SELECT a->>'key' AS "key!", a->>'contentType' AS "content_type!"
       FROM runs r, jsonb_array_elements(r.artifacts) AS a
       WHERE r.id = $1 AND r.org_id = $2 AND a->>'name' = $3"#,
    id,
    access.org_id,
    name,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("artifact"))?;
  let object = state
    .storage
    .get(&artifact.key)
    .await
    .map_err(|_| ApiError::NotFound("artifact"))?;
  let size = object.meta.size;
  let body = Body::from_stream(object.into_stream());
  Response::builder()
    .status(StatusCode::OK)
    .header(header::CONTENT_TYPE, artifact.content_type)
    .header(header::CONTENT_LENGTH, size)
    .header(header::CACHE_CONTROL, "private, max-age=86400, immutable")
    .header(header::CONTENT_DISPOSITION, format!("inline; filename=\"{name}\""))
    .header("x-content-type-options", "nosniff")
    .body(body)
    .map_err(|e| ApiError::Internal(e.into()))
}

/// Asks the model what went wrong with a failed run. Cached on the run.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/runs/{id}/diagnose", tag = "runs",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Diagnosis)))]
async fn diagnose(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Diagnosis>> {
  let (_, id) = path;
  access.write()?;
  let run = load_run(&state, access.org_id, id).await?;
  if let Some(diagnosis) = run.diagnosis {
    return Ok(Json(diagnosis));
  }
  let diagnosis = diagnose_run(&state, access.org_id, id).await?;
  Ok(Json(diagnosis))
}

/// Gathers the evidence for a run, asks the model, and stores the answer on
/// the run (and on its incident, as the likely cause).
pub async fn diagnose_run(state: &AppState, org: Uuid, run_id: Uuid) -> ApiResult<Diagnosis> {
  let ai = state
    .ai
    .as_ref()
    .ok_or_else(|| ApiError::Unavailable("AI is not configured on this server".to_owned()))?;
  let run = load_run(state, org, run_id).await?;
  let check = sqlx::query!(
    "SELECT name, kind, config FROM checks WHERE id = $1",
    run.summary.check_id
  )
  .fetch_one(&state.db)
  .await?;
  let last_pass = sqlx::query_scalar!(
    "SELECT detail FROM runs WHERE check_id = $1 AND status = 'passed' AND id < $2 ORDER BY id DESC LIMIT 1",
    run.summary.check_id,
    run_id,
  )
  .fetch_optional(&state.db)
  .await?;
  let recent: Vec<String> = sqlx::query_scalar!(
    "SELECT status FROM runs WHERE check_id = $1 AND id <= $2 ORDER BY id DESC LIMIT 20",
    run.summary.check_id,
    run_id,
  )
  .fetch_all(&state.db)
  .await?;
  let diagnosis = ai
    .diagnose(&DiagnosisInput {
      check_name: &check.name,
      kind: &check.kind,
      config: &check.config,
      error: run.summary.error.as_deref(),
      detail: &run.detail,
      last_pass: last_pass.as_ref(),
      recent_statuses: &recent,
    })
    .await
    .map_err(|e| ApiError::Unavailable(format!("the model call failed: {e:#}")))?;
  let value = serde_json::to_value(&diagnosis).map_err(anyhow::Error::from)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE runs SET diagnosis = $3 WHERE id = $1 AND org_id = $2",
    run_id,
    org,
    value
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE incidents SET cause = $2 WHERE last_run_id = $1 OR first_run_id = $1",
    run_id,
    diagnosis.summary
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    org,
    "run.diagnosed",
    json!({ "runId": run_id, "checkId": run.summary.check_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(diagnosis)
}
