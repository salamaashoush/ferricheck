//! Many checks run at once and read back as one result: CI queues every
//! check tagged `smoke` after a deploy, then polls the batch until it
//! settles and fails the build if any run failed.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, Query, State};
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
use crate::auth::OrgAccess;
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::wake_location;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(create_batch))
    .routes(routes!(get_batch))
}

/// Which checks to run. Tags and ids add up: a check runs when it carries
/// every listed tag or is listed by id. `project` and `locations` narrow
/// that down. Checks picked by tag or project skip paused ones; a check
/// listed by id runs even when paused.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub checks: Vec<Uuid>,
  /// A project's slug.
  pub project: Option<String>,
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

/// Queues one run per selected check and location; poll the batch for the
/// outcome.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/batches", tag = "runs", params(("org" = String, Path)),
  request_body = BatchRequest, responses((status = 202, body = Batch)))]
async fn create_batch(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(request): Json<BatchRequest>,
) -> ApiResult<(StatusCode, Json<Batch>)> {
  // A caller runs the checks of the projects it may run checks in and no
  // others, whatever the tags match.
  access.allow_somewhere(ProjectAction::ChecksRun)?;
  let writable = access.allowed_in(ProjectAction::ChecksRun);
  let tags = normalized_tags(&request.tags);
  if tags.is_empty() && request.checks.is_empty() && request.project.is_none() {
    return Err(ApiError::Unprocessable(
      "pick checks by tag, by id or by project".to_owned(),
    ));
  }
  let project = match &request.project {
    Some(slug) => Some(
      sqlx::query_scalar!(
        "SELECT id FROM projects WHERE org_id = $1 AND slug = $2 AND ($3::uuid[] IS NULL OR id = ANY($3))",
        access.org_id,
        slug,
        writable.as_deref(),
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or_else(|| ApiError::invalid("project", format!("no project with the slug {slug}")))?,
    ),
    None => None,
  };
  let listed = sqlx::query!(
    "SELECT id, kind FROM checks WHERE org_id = $1 AND id = ANY($2) AND ($3::uuid[] IS NULL OR project_id = ANY($3))",
    access.org_id,
    &request.checks,
    writable.as_deref(),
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
  crate::api::locations::refuse_paused(&state.db, &locations).await?;

  let id = Uuid::now_v7();
  let mut tx = state.db.begin().await?;
  // Runs triggered through the API are judged as they come, without retries,
  // like a manual run: CI wants this attempt's verdict.
  let queued = sqlx::query_scalar!(
    r#"INSERT INTO jobs (org_id, check_id, location_id, kind, trigger, created_by, batch_id)
       SELECT $1, c.id, cl.location_id, 'run', $2, $3, $4
       FROM checks c JOIN check_locations cl ON cl.check_id = c.id
       WHERE c.org_id = $1 AND c.kind <> 'heartbeat' AND cl.location_id <> $5
         AND ($6::uuid IS NULL OR c.project_id = $6)
         AND (c.id = ANY($7)
              OR (c.enabled AND (cardinality($8::text[]) > 0 OR cardinality($7) = 0) AND c.tags @> $8))
         AND (cardinality($9::uuid[]) = 0 OR cl.location_id = ANY($9))
         AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.id = cl.location_id AND l.paused_at IS NOT NULL)
         AND ($10::uuid[] IS NULL OR c.project_id = ANY($10))
       RETURNING location_id"#,
    access.org_id,
    Trigger::Api.as_str(),
    access.actor.user_id(),
    id,
    CONTROL_PLANE_LOCATION,
    project,
    &request.checks,
    &tags,
    &locations,
    writable.as_deref(),
  )
  .fetch_all(&mut *tx)
  .await?;
  if queued.is_empty() {
    return Err(ApiError::Unprocessable(
      "no enabled check matches, or none runs from those locations".to_owned(),
    ));
  }
  let runs = queued.len();
  let woken: BTreeSet<Uuid> = queued.into_iter().collect();
  for location in woken {
    wake_location(&mut *tx, location).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "checks.triggered",
    id,
    json!({ "runs": runs, "tags": tags, "checks": request.checks, "project": request.project }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(load(&state, &access, id).await?)))
}

/// The batch's verdict so far. With `waitSeconds` the answer waits until
/// every run has settled.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/batches/{id}", tag = "runs",
  params(("org" = String, Path), ("id" = Uuid, Path), Wait), responses((status = 200, body = Batch)))]
async fn get_batch(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<Batch>> {
  let (_, id) = path;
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

/// The batch's runs in projects the caller can see.
pub(crate) async fn load(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Batch> {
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
       WHERE j.batch_id = $1 AND j.org_id = $2 AND ($3::uuid[] IS NULL OR c.project_id = ANY($3))
       ORDER BY c.name, l.slug, j.id"#,
    id,
    access.org_id,
    access.visible(),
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
