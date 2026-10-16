//! Where checks run. Public locations are run by the platform; a private
//! location is a set of runners an organization runs itself, typically
//! inside its own network.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{non_empty, slugify};
use crate::auth::{Actor, ClientIp, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub const RUNNER_TOKEN_PREFIX: &str = "fcr";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(delete))
    .routes(routes!(list_runners, create_runner))
    .routes(routes!(revoke_runner))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Location {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub region: String,
  pub private: bool,
  /// Runners seen in the last two minutes.
  pub runners_online: i64,
  /// Jobs waiting for a runner right now.
  pub queued: i64,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Location>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Location>>> {
  let locations = sqlx::query_as!(
    Location,
    r#"SELECT l.id, l.slug, l.name, l.region, l.org_id IS NOT NULL AS "private!",
              (SELECT count(*) FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                 AND r.last_seen_at > now() - interval '2 minutes') AS "runners_online!",
              (SELECT count(*) FROM jobs j WHERE j.location_id = l.id AND j.status = 'queued'
                 AND (l.org_id IS NOT NULL OR j.org_id = $1)) AS "queued!"
       FROM locations l
       WHERE (l.org_id IS NULL OR l.org_id = $1) AND l.id <> $2
       ORDER BY l.org_id NULLS FIRST, l.name"#,
    access.org_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(locations))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct LocationInput {
  pub name: String,
  pub slug: Option<String>,
  #[serde(default)]
  pub region: String,
  /// Staff only: a location every organization can use.
  #[serde(default)]
  pub public: bool,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations", tag = "locations", params(("org" = String, Path)),
  request_body = LocationInput, responses((status = 201, body = Location)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Json(input): Json<LocationInput>,
) -> ApiResult<(StatusCode, Json<Location>)> {
  access.require(Role::Admin)?;
  if input.public && !matches!(access.actor, Actor::User { is_staff: true, .. }) {
    return Err(ApiError::Forbidden("only staff can add public locations"));
  }
  let name = non_empty("name", &input.name, 60)?;
  let slug = slugify(input.slug.as_deref().unwrap_or(&name));
  if slug.is_empty() {
    return Err(ApiError::Unprocessable("the slug needs a letter or digit".to_owned()));
  }
  let owner = (!input.public).then_some(access.org_id);
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO locations (org_id, slug, name, region) VALUES ($1, $2, $3, $4) RETURNING id",
    owner,
    slug,
    name,
    input.region.trim(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    ip,
    "location.created",
    id,
    json!({ "name": name, "public": input.public }),
  )
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(Location {
      id,
      slug,
      name,
      region: input.region,
      private: owner.is_some(),
      runners_online: 0,
      queued: 0,
    }),
  ))
}

async fn owned_location(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<()> {
  let row = sqlx::query!(
    "SELECT org_id FROM locations WHERE id = $1 AND id <> $2",
    id,
    CONTROL_PLANE_LOCATION
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("location"))?;
  match row.org_id {
    Some(org) if org == access.org_id => Ok(()),
    None if matches!(access.actor, Actor::User { is_staff: true, .. }) => Ok(()),
    None => Err(ApiError::Forbidden("public locations are managed by the platform")),
    Some(_) => Err(ApiError::NotFound("location")),
  }
}

/// Removes the location from every check that used it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/locations/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM locations WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, ip, "location.deleted", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Runner {
  pub id: Uuid,
  pub name: String,
  pub version: Option<String>,
  pub capacity: i32,
  pub online: bool,
  pub last_seen_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/runners", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<Runner>)))]
async fn list_runners(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Vec<Runner>>> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, id).await?;
  let runners = sqlx::query_as!(
    Runner,
    r#"SELECT id, name, version, capacity, coalesce(last_seen_at > now() - interval '2 minutes', false) AS "online!",
              last_seen_at, created_at
       FROM runners WHERE location_id = $1 AND revoked_at IS NULL ORDER BY name"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(runners))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RunnerInput {
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunnerCreated {
  pub runner: Runner,
  /// Shown once. Start the runner with `FERRICHECK_RUNNER_TOKEN=<token>`.
  pub token: String,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/locations/{id}/runners", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RunnerInput, responses((status = 201, body = RunnerCreated)))]
async fn create_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<RunnerInput>,
) -> ApiResult<(StatusCode, Json<RunnerCreated>)> {
  let (_, location) = path;
  access.require(Role::Admin)?;
  owned_location(&state, &access, location).await?;
  let name = non_empty("name", &input.name, 60)?;
  let token = new_token(RUNNER_TOKEN_PREFIX);
  let mut tx = state.db.begin().await?;
  let runner = sqlx::query_as!(
    Runner,
    r#"INSERT INTO runners (location_id, name, token_hash) VALUES ($1, $2, $3)
       RETURNING id, name, version, capacity, false AS "online!", last_seen_at, created_at"#,
    location,
    name,
    hash_token(&token),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    ip,
    "runner.created",
    runner.id,
    json!({ "name": runner.name, "location": location }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(RunnerCreated { runner, token })))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/runners/{id}", tag = "locations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_runner(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let location = sqlx::query_scalar!("SELECT location_id FROM runners WHERE id = $1", id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("runner"))?;
  owned_location(&state, &access, location).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("UPDATE runners SET revoked_at = now() WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, ip, "runner.revoked", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
