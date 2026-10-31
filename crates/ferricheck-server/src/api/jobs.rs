//! One-off jobs a person waits on: a test of an unsaved definition, a draft
//! step. Their result and evidence live on the job, not on a run, so they
//! never count towards a check's history.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::RunStatus;
use ferricheck_core::detail::{NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{Artifact, LiveStep, RunDetail, RunReport};
use serde::Serialize;
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::runs::{live, read_network_log, serve_artifact, serve_entry};
use crate::api::wait::{self, Wait};
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_job))
    .routes(routes!(cancel))
    .routes(routes!(network))
    .routes(routes!(artifact))
    .routes(routes!(artifact_entry))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
  pub id: Uuid,
  pub kind: String,
  /// `queued`, `offered` (handed to a runner that has not started it),
  /// `leased`, `done`, `cancelled`.
  pub status: String,
  pub location_id: Uuid,
  pub scheduled_at: DateTime<Utc>,
  pub leased_at: Option<DateTime<Utc>>,
  /// Trial and explore jobs: the runner's report, or why the job never ran.
  pub result: Option<RunReport>,
  /// Run jobs: the run they produced.
  pub run_id: Option<Uuid>,
  /// Browser tests: the steps so far while it runs.
  pub progress: Option<Vec<LiveStep>>,
}

impl JobView {
  #[must_use]
  pub fn settled(&self) -> bool {
    matches!(self.status.as_str(), "done" | "cancelled")
  }
}

/// A job's state. With `waitSeconds` the answer waits until the job is done
/// or cancelled, so a client waiting on a test need not poll.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/jobs/{id}", tag = "jobs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Wait), responses((status = 200, body = JobView)))]
async fn get_job(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<JobView>> {
  let (_, _, id) = path;
  let view = wait::until(
    &state,
    access.org_id,
    &wait,
    || load(&state, &access, id),
    JobView::settled,
    |event, _| wait::finishes(event, &[id]),
  )
  .await?;
  Ok(Json(view))
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<JobView> {
  // A job belongs to the project of its check, its test or its draft.
  let row = sqlx::query!(
    // No joins: through left joins sqlx infers nullability from the query
    // plan, which changes with the data, and so does what it prepares.
    r#"SELECT j.id, j.kind, j.status, j.location_id, j.scheduled_at, j.leased_at, j.result, j.progress,
              (SELECT r.id FROM runs r WHERE r.check_id = j.check_id AND r.id > j.id AND r.job_id = j.id
               ORDER BY r.id LIMIT 1) AS run_id
       FROM jobs j
       WHERE j.id = $1 AND j.org_id = $2
         AND coalesce(
               (SELECT c.project_id FROM checks c WHERE c.id = j.check_id),
               (j.payload->>'projectId')::uuid,
               (SELECT d.project_id FROM check_drafts d WHERE d.id = j.draft_id)) = $3"#,
    id,
    access.org_id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("job"))?;
  Ok(JobView {
    id: row.id,
    kind: row.kind,
    status: row.status,
    location_id: row.location_id,
    scheduled_at: row.scheduled_at,
    leased_at: row.leased_at,
    result: row.result.and_then(|value| serde_json::from_value(value).ok()),
    run_id: row.run_id,
    progress: row.progress.and_then(|value| serde_json::from_value(value).ok()),
  })
}

/// The report recorded on a job that never ran.
#[must_use]
pub fn not_run(reason: &str) -> serde_json::Value {
  serde_json::to_value(RunReport {
    status: RunStatus::Error,
    started_at: Utc::now(),
    duration_ms: 0,
    error: Some(reason.to_owned()),
    cause: None,
    detail: RunDetail::default(),
    artifacts: Vec::new(),
    trace: None,
    browser: None,
    results: None,
  })
  .unwrap_or_default()
}

/// Withdraws a test no runner has picked up yet. One already running
/// finishes; its result is still recorded.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/jobs/{id}/cancel", tag = "jobs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn cancel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksRun)?;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    r#"SELECT id FROM jobs
       WHERE id = $1 AND org_id = $2 AND kind = 'trial' AND draft_id IS NULL
         AND (payload->>'projectId')::uuid = $3 FOR UPDATE"#,
    id,
    access.org_id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("job"))?;
  let cancelled = sqlx::query_scalar!(
    "UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text
     WHERE id = $1 AND status = 'queued' RETURNING id",
    id,
    not_run("Cancelled before a runner picked it up."),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if cancelled.is_none() {
    return Err(ApiError::Conflict(
      "only a test still waiting for a runner can be cancelled".to_owned(),
    ));
  }
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "job.completed",
    json!({ "jobId": id, "status": "cancelled" }),
  )
  .await?;
  audit::record(&mut *tx, &access, "job.cancelled", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

async fn job_artifact(state: &AppState, access: &ProjectAccess, job: Uuid, name: &str) -> ApiResult<Artifact> {
  let value = sqlx::query_scalar!(
    r#"SELECT a AS "a!"
       FROM jobs j
       LEFT JOIN checks c ON c.id = j.check_id
       LEFT JOIN check_drafts d ON d.id = j.draft_id
       CROSS JOIN jsonb_array_elements(j.result->'artifacts') AS a
       WHERE j.id = $1 AND j.org_id = $2 AND a->>'name' = $3
         AND coalesce(c.project_id, (j.payload->>'projectId')::uuid, d.project_id) = $4"#,
    job,
    access.org_id,
    name,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("artifact"))?;
  live(serde_json::from_value(value).map_err(anyhow::Error::from)?)
}

/// A test's requests, console and film strip.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/jobs/{id}/network", tag = "jobs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = NetworkLog)))]
async fn network(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<NetworkLog>> {
  let (_, _, id) = path;
  let artifact = job_artifact(&state, &access, id, NETWORK_LOG).await?;
  Ok(Json(read_network_log(&state, &artifact).await?))
}

/// An artifact a test recorded. Answers byte ranges, so a video seeks.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/jobs/{id}/artifacts/{name}", tag = "jobs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream"), (status = 206, content_type = "application/octet-stream")))]
async fn artifact(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, _, id, name) = path;
  let artifact = job_artifact(&state, &access, id, &name).await?;
  serve_artifact(&state, artifact, &headers).await
}

/// One file inside a test's trace: a film-strip frame or a response body.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/jobs/{id}/artifacts/{name}/entries/{entry}", tag = "jobs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path), ("entry" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream")))]
async fn artifact_entry(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String, String)>,
) -> ApiResult<Response> {
  let (_, _, id, name, entry) = path;
  let artifact = job_artifact(&state, &access, id, &name).await?;
  serve_entry(&state, &artifact, &entry).await
}
