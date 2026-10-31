//! Listing a suite on a worker. `ferricheck run` lists a suite with the
//! developer's own ferridriver before starting it; a client with none (an
//! agent that only speaks MCP) ships the files, asks for a listing here,
//! and starts the run with the listing a worker made. Listing loads the
//! specs, so it runs where a unit would, sandboxed alike, never in the
//! control plane.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use ferricheck_core::SuiteMode;
use ferricheck_core::suite::{ListingOutcome, ListingTask};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::wake_location;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(start)).routes(routes!(read))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingRequest {
  /// The manifest's digest, uploaded first.
  pub manifest: String,
  /// `test` for specs (the default), `bdd` for Cucumber features.
  pub mode: Option<SuiteMode>,
  /// The config's directory inside the tree; empty for its root.
  pub workdir: Option<String>,
  /// The config file in `workdir`, when ferridriver is not to find it.
  pub config: Option<String>,
  /// A location's slug; the first the project may use with a worker
  /// online that runs suites when left out.
  pub location: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingStatus {
  /// Waiting for a worker, or being listed.
  Pending,
  /// Listed: `listing` names the blob a suite run starts from.
  Listed,
  /// No listing: `error` says why.
  Failed,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteListing {
  pub id: Uuid,
  pub status: ListingStatus,
  /// The listing's digest, for `listing` when starting the suite run.
  pub listing: Option<String>,
  pub tests: u32,
  /// What keeps the suite from running as listed, one line each.
  pub problems: Vec<String>,
  pub error: Option<String>,
}

/// Asks a worker to list a suite whose files and manifest are uploaded.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-listings", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path)), request_body = ListingRequest,
  responses((status = 201, body = SuiteListing)))]
async fn start(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(body): Json<ListingRequest>,
) -> ApiResult<(StatusCode, Json<SuiteListing>)> {
  access.allow(ProjectAction::SuitesRun)?;
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM manifests WHERE org_id = $1 AND digest = $2) AS "e!""#,
    access.org_id,
    body.manifest,
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
    return Err(ApiError::invalid("manifest", "upload the manifest first"));
  }
  let location = crate::api::suites::location_for(
    &state,
    access.org_id,
    access.project_id,
    body.location.as_deref(),
    ferricheck_core::JobKind::Listing,
  )
  .await?;
  let task = ListingTask {
    mode: body.mode.unwrap_or_default(),
    manifest: body.manifest,
    workdir: body.workdir.unwrap_or_default(),
    config: body.config,
  };
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, created_by)
     VALUES ($1, $2, $3, 'listing', 'api', $4, $5) RETURNING id",
    access.org_id,
    access.project_id,
    location,
    serde_json::to_value(&task).map_err(anyhow::Error::from)?,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  wake_location(&mut *tx, location).await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(SuiteListing {
      id,
      status: ListingStatus::Pending,
      listing: None,
      tests: 0,
      problems: Vec::new(),
      error: None,
    }),
  ))
}

/// A listing at once, or with `waitSeconds` once a worker has made it.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-listings/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), crate::api::wait::Wait),
  responses((status = 200, body = SuiteListing)))]
async fn read(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(wait): Query<crate::api::wait::Wait>,
) -> ApiResult<Json<SuiteListing>> {
  let (_, _, id) = path;
  let listing = crate::api::wait::until(
    &state,
    access.org_id,
    &wait,
    || load(&state, &access, id),
    |listing| listing.status != ListingStatus::Pending,
    |event, _| crate::api::wait::finishes(event, &[id]),
  )
  .await?;
  Ok(Json(listing))
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<SuiteListing> {
  let row = sqlx::query!(
    "SELECT status, result FROM jobs WHERE id = $1 AND project_id = $2 AND kind = 'listing'",
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("suite listing"))?;
  let outcome: Option<ListingOutcome> = row.result.and_then(|result| serde_json::from_value(result).ok());
  let status = match (row.status.as_str(), &outcome) {
    ("done", Some(outcome)) if outcome.listing.is_some() => ListingStatus::Listed,
    ("done" | "cancelled", _) => ListingStatus::Failed,
    _ => ListingStatus::Pending,
  };
  let outcome = outcome.unwrap_or_default();
  Ok(SuiteListing {
    id,
    status,
    listing: outcome.listing,
    tests: outcome.tests,
    problems: outcome.problems,
    error: outcome.error.or_else(|| {
      (status == ListingStatus::Failed && row.status == "cancelled").then(|| "the listing was cancelled".to_owned())
    }),
  })
}

/// Stores a worker's listing and wakes whoever waits on it.
pub(crate) async fn finish(state: &AppState, org: Uuid, job: Uuid, outcome: &ListingOutcome) -> ApiResult<()> {
  if let Some(digest) = &outcome.listing {
    let stored = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM blobs WHERE org_id = $1 AND digest = $2) AS "e!""#,
      org,
      digest,
    )
    .fetch_one(&state.db)
    .await?;
    if !stored {
      return Err(ApiError::invalid("listing", "upload the listing as a blob first"));
    }
  }
  let mut tx = state.db.begin().await?;
  let project = sqlx::query_scalar!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL, result = $2 WHERE id = $1 RETURNING project_id"#,
    job,
    serde_json::to_value(outcome).map_err(anyhow::Error::from)?,
  )
  .fetch_one(&mut *tx)
  .await?;
  crate::events::publish(
    &mut *tx,
    org,
    Some(project),
    "job.completed",
    json!({ "jobId": job, "status": if outcome.listing.is_some() { "listed" } else { "failed" } }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}
