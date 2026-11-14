//! Many checks run at once and read back as one result: CI queues every
//! check tagged `smoke` after a deploy, then polls the batch until it
//! settles and fails the build if any run failed.

use std::collections::BTreeSet;

use axum::extract::State;
use axum::http::StatusCode;
use ferricheck_core::{CheckKind, RunStatus, Trigger};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::deploy::location_ids;
use crate::api::wait::{self, Wait};
use crate::auth::ProjectAccess;
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::wake_location;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(create_batch))
    .routes(routes!(get_batch))
}

/// Which of the project's checks to run. Tags and ids add up: a check runs
/// when it carries every listed tag or is listed by id; `all` runs every
/// check of the project. `locations` narrows that down. Checks picked by
/// tag or with `all` skip paused ones; a check listed by id runs even when
/// paused.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub checks: Vec<Uuid>,
  /// Every check of the project, beside any tags and ids.
  #[serde(default)]
  pub all: bool,
  /// Location slugs; each check runs from those of its locations that are
  /// listed. Defaults to all of them.
  #[serde(default)]
  pub locations: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchRun {
  pub check_id: Uuid,
  pub check_name: String,
  pub location_id: Uuid,
  /// The location's slug.
  pub location: String,
  pub job_id: Uuid,
  /// `queued`, `running`, the run's own `passed`, `degraded`, `failed` or
  /// `error`, or `cancelled` when no runner took it in time.
  pub status: String,
  pub run_id: Option<Uuid>,
  pub duration_ms: Option<i32>,
  pub error: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
  pub id: Uuid,
  /// `pending` while any run is queued or running, then `failed` if any run
  /// failed, errored or never ran, else `passed`. Degraded runs pass.
  pub status: String,
  pub passed: usize,
  pub failed: usize,
  pub pending: usize,
  pub runs: Vec<BatchRun>,
}

impl BatchRun {
  fn settled(&self) -> bool {
    !matches!(self.status.as_str(), "queued" | "running")
  }

  fn failed(&self) -> bool {
    self.status == "cancelled" || self.status.parse::<RunStatus>().is_ok_and(RunStatus::is_failure)
  }
}

fn normalized_tags(tags: &[String]) -> Vec<String> {
  let mut tags: Vec<String> = tags
    .iter()
    .map(|t| t.trim().to_lowercase())
    .filter(|t| !t.is_empty())
    .collect();
  tags.sort_unstable();
  tags.dedup();
  tags
}

/// Run checks in a batch.
///
/// Queues one run per selected check and location; poll the batch for the
/// outcome.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/batches", tag = "runs", params(("org" = String, Path), ("project" = String, Path)),
  request_body = BatchRequest, responses((status = 202, body = Batch)))]
async fn create_batch(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<BatchRequest>,
) -> ApiResult<(StatusCode, Json<Batch>)> {
  access.allow(ProjectAction::ChecksRun)?;
  let tags = normalized_tags(&request.tags);
  if tags.is_empty() && request.checks.is_empty() && !request.all {
    return Err(ApiError::Unprocessable(
      "pick checks by tag or by id, or all of the project's".to_owned(),
    ));
  }
  let listed = sqlx::query!(
    "SELECT id, kind FROM checks WHERE project_id = $1 AND id = ANY($2)",
    access.project_id,
    &request.checks,
  )
  .fetch_all(&state.db)
  .await?;
  if let Some(missing) = request.checks.iter().find(|id| !listed.iter().any(|c| c.id == **id)) {
    return Err(ApiError::invalid("checks", format!("no check {missing}")));
  }
  if listed.iter().any(|c| c.kind == CheckKind::Heartbeat.as_str()) {
    return Err(ApiError::invalid(
      "checks",
      "heartbeat checks run when their job pings them",
    ));
  }
  let slugs: BTreeSet<&str> = request.locations.iter().map(String::as_str).collect();
  let locations: Vec<Uuid> = location_ids(&state, access.org_id, &slugs)
    .await
    .map_err(|error| ApiError::invalid("locations", error.to_string()))?
    .into_values()
    .collect();
  crate::api::locations::refuse_unusable(&state.db, access.project_id, &locations, "locations", true).await?;

  let id = Uuid::now_v7();
  let mut tx = state.db.begin().await?;
  // Runs triggered through the API are judged as they come, without retries,
  // like a manual run: CI wants this attempt's verdict.
  let queued = sqlx::query!(
    r#"INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, created_by, batch_id)
       SELECT $1, $6, c.id, cl.location_id, 'run', $2, $3, $4
       FROM checks c JOIN check_locations cl ON cl.check_id = c.id
       WHERE c.project_id = $6 AND c.kind <> 'heartbeat' AND cl.location_id <> $5
         AND (c.id = ANY($7) OR (c.enabled AND ($10 OR (cardinality($8::text[]) > 0 AND c.tags @> $8))))
         AND (cardinality($9::uuid[]) = 0 OR cl.location_id = ANY($9))
         AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.id = cl.location_id AND l.paused_at IS NOT NULL)
       RETURNING location_id, browser IS NOT NULL AS "browser!""#,
    access.org_id,
    Trigger::Api.as_str(),
    access.actor.user_id(),
    id,
    CONTROL_PLANE_LOCATION,
    access.project_id,
    &request.checks,
    &tags,
    &locations,
    request.all,
  )
  .fetch_all(&mut *tx)
  .await?;
  if queued.is_empty() {
    return Err(ApiError::Unprocessable(
      "no enabled check matches, or none runs from those locations".to_owned(),
    ));
  }
  crate::billing::meter::admit_queued(
    &state,
    access.org_id,
    queued.iter().map(|job| (job.location_id, job.browser)),
  )
  .await?;
  let runs = queued.len();
  let woken: BTreeSet<Uuid> = queued.into_iter().map(|job| job.location_id).collect();
  for location in woken {
    wake_location(&mut *tx, location).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "checks.triggered",
    id,
    json!({ "runs": runs, "tags": tags, "checks": request.checks, "all": request.all }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(load(&state, &access, id).await?)))
}

/// Get a batch.
///
/// The batch's verdict so far. With `waitSeconds` the answer waits until
/// every run has settled.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/batches/{id}", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Wait), responses((status = 200, body = Batch)))]
async fn get_batch(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<Batch>> {
  let (_, _, id) = path;
  let batch = wait::until(
    &state,
    access.org_id,
    &wait,
    || load(&state, &access, id),
    |batch: &Batch| batch.pending == 0,
    |event, batch| {
      let pending: Vec<Uuid> = batch
        .runs
        .iter()
        .filter(|run| !run.settled())
        .map(|run| run.job_id)
        .collect();
      wait::finishes(event, &pending)
    },
  )
  .await?;
  Ok(Json(batch))
}

/// The batch's runs, all in the caller's project.
pub(crate) async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Batch> {
  let rows = sqlx::query!(
    r#"SELECT j.id, j.check_id AS "check_id!", c.name AS check_name, j.location_id, l.slug AS location,
              j.status, j.result->>'error' AS job_error,
              r.id AS "run_id?", r.status AS "run_status?", r.duration_ms AS "duration_ms?", r.error AS run_error
       FROM jobs j
       JOIN checks c ON c.id = j.check_id
       JOIN locations l ON l.id = j.location_id
       LEFT JOIN LATERAL (
         SELECT r.id, r.status, r.duration_ms, r.error FROM runs r
         WHERE r.check_id = j.check_id AND r.id > j.id AND r.job_id = j.id
         ORDER BY r.id LIMIT 1
       ) r ON true
       WHERE j.batch_id = $1 AND j.org_id = $2 AND c.project_id = $3
       ORDER BY c.name, l.slug, j.id"#,
    id,
    access.org_id,
    access.project_id,
  )
  .fetch_all(&state.db)
  .await?;
  if rows.is_empty() {
    return Err(ApiError::NotFound("batch"));
  }
  let runs: Vec<BatchRun> = rows
    .into_iter()
    .map(|row| {
      let (status, error) = match (row.status.as_str(), row.run_status) {
        ("queued" | "offered", _) => ("queued".to_owned(), None),
        ("leased", _) => ("running".to_owned(), None),
        (_, Some(run)) => (run, row.run_error),
        ("cancelled", None) => (
          "cancelled".to_owned(),
          Some(
            row
              .job_error
              .unwrap_or_else(|| "No runner at this location picked the run up in time.".to_owned()),
          ),
        ),
        (_, None) => (
          RunStatus::Error.as_str().to_owned(),
          Some("The run finished without a result.".to_owned()),
        ),
      };
      BatchRun {
        check_id: row.check_id,
        check_name: row.check_name,
        location_id: row.location_id,
        location: row.location,
        job_id: row.id,
        status,
        run_id: row.run_id,
        duration_ms: row.duration_ms,
        error,
      }
    })
    .collect();
  let pending = runs.iter().filter(|run| !run.settled()).count();
  let failed = runs.iter().filter(|run| run.failed()).count();
  let status = if pending > 0 {
    "pending"
  } else if failed > 0 {
    "failed"
  } else {
    "passed"
  };
  Ok(Batch {
    id,
    status: status.to_owned(),
    passed: runs.len() - pending - failed,
    failed,
    pending,
    runs,
  })
}
