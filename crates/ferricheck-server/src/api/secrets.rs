//! Values checks reference as `{{NAME}}` (HTTP) or `process.env.NAME`
//! (browser), at the organization, a project or one of its environments, as
//! variables are. Write-only: the API never returns a value.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::variables::{Owner, Scope, changed, claim_name};
use crate::auth::{OrgAccess, ProjectAccess};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .routes(routes!(list_project, create_project))
    .routes(routes!(update_project, delete_project))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Secret {
  pub id: Uuid,
  pub name: String,
  /// `null`: shared by every project.
  pub project_id: Option<Uuid>,
  /// Set: only checks running in this environment of the project read it,
  /// over the project's own value.
  pub environment_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

/// The organization's shared secrets, names only.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/secrets", tag = "secrets", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Secret>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Secret>>> {
  Ok(Json(list_at(&state, Owner::Org(&access)).await?))
}

/// The project's secrets and its environments', names only.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/secrets", tag = "secrets",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Vec<Secret>)))]
async fn list_project(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Vec<Secret>>> {
  Ok(Json(list_at(&state, Owner::Project(&access)).await?))
}

async fn list_at(state: &AppState, owner: Owner<'_>) -> ApiResult<Vec<Secret>> {
  Ok(
    sqlx::query_as!(
      Secret,
      "SELECT id, name, project_id, environment_id, created_at, updated_at FROM secrets
       WHERE org_id = $1 AND project_id IS NOT DISTINCT FROM $2
       ORDER BY name, environment_id NULLS FIRST",
      owner.org().org_id,
      owner.project(),
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// The scope of one of the owner's secrets, once the caller may manage it.
async fn secret_scope(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<Scope> {
  let row = sqlx::query!(
    "SELECT project_id, environment_id FROM secrets WHERE id = $1 AND org_id = $2
       AND project_id IS NOT DISTINCT FROM $3",
    id,
    owner.org().org_id,
    owner.project(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("secret"))?;
  owner.manage()?;
  Ok(Scope {
    project: row.project_id,
    environment: row.environment_id,
  })
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretInput {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  pub value: String,
  /// In a project: one of its environments, whose checks read it over the
  /// project's value.
  #[serde(default)]
  pub environment_id: Option<Uuid>,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/secrets", tag = "secrets", params(("org" = String, Path)),
  request_body = SecretInput, responses((status = 201, body = Secret)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<SecretInput>,
) -> ApiResult<(StatusCode, Json<Secret>)> {
  create_at(&state, Owner::Org(&access), input).await
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/secrets", tag = "secrets",
  params(("org" = String, Path), ("project" = String, Path)), request_body = SecretInput,
  responses((status = 201, body = Secret)))]
async fn create_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<SecretInput>,
) -> ApiResult<(StatusCode, Json<Secret>)> {
  create_at(&state, Owner::Project(&access), input).await
}

async fn create_at(state: &AppState, owner: Owner<'_>, input: SecretInput) -> ApiResult<(StatusCode, Json<Secret>)> {
  owner.manage()?;
  let scope = owner.scope(state, input.environment_id).await?;
  let org = owner.org().org_id;
  if input.value.len() > 16 * 1024 {
    return Err(ApiError::invalid("value", "a secret is at most 16 KiB"));
  }
  let name = input.name.trim().to_owned();
  let sealed = state.crypto.seal(input.value.as_bytes())?;
  let mut tx = state.db.begin().await?;
  claim_name(&mut tx, org, scope, &name, true).await?;
  let secret = sqlx::query_as!(
    Secret,
    "INSERT INTO secrets (org_id, project_id, environment_id, name, ciphertext) VALUES ($1, $2, $3, $4, $5)
     RETURNING id, name, project_id, environment_id, created_at, updated_at",
    org,
    scope.project,
    scope.environment,
    name,
    sealed,
  )
  .fetch_one(&mut *tx)
  .await?;
  owner
    .record(
      &mut *tx,
      "secret.created",
      &secret.name,
      json!({ "projectId": secret.project_id, "environmentId": secret.environment_id }),
    )
    .await?;
  changed(&mut *tx, org, scope).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(secret)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SecretValue {
  pub value: String,
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/secrets/{id}", tag = "secrets",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = SecretValue, responses((status = 204)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<SecretValue>,
) -> ApiResult<StatusCode> {
  let id = path.1;
  update_at(&state, Owner::Org(&access), id, input).await
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/secrets/{id}", tag = "secrets",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = SecretValue,
  responses((status = 204)))]
async fn update_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<SecretValue>,
) -> ApiResult<StatusCode> {
  let id = path.2;
  update_at(&state, Owner::Project(&access), id, input).await
}

async fn update_at(state: &AppState, owner: Owner<'_>, id: Uuid, input: SecretValue) -> ApiResult<StatusCode> {
  let scope = secret_scope(state, owner, id).await?;
  let org = owner.org().org_id;
  if input.value.len() > 16 * 1024 {
    return Err(ApiError::invalid("value", "a secret is at most 16 KiB"));
  }
  let sealed = state.crypto.seal(input.value.as_bytes())?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "UPDATE secrets SET ciphertext = $3, updated_at = now()
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $4 RETURNING name",
    id,
    org,
    sealed,
    scope.project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret"))?;
  owner
    .record(
      &mut *tx,
      "secret.updated",
      &name,
      json!({ "projectId": scope.project, "environmentId": scope.environment }),
    )
    .await?;
  changed(&mut *tx, org, scope).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/secrets/{id}", tag = "secrets",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.1;
  delete_at(&state, Owner::Org(&access), id).await
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/secrets/{id}", tag = "secrets",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.2;
  delete_at(&state, Owner::Project(&access), id).await
}

async fn delete_at(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<StatusCode> {
  let scope = secret_scope(state, owner, id).await?;
  let org = owner.org().org_id;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM secrets WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 RETURNING name",
    id,
    org,
    scope.project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret"))?;
  owner
    .record(
      &mut *tx,
      "secret.deleted",
      &name,
      json!({ "projectId": scope.project, "environmentId": scope.environment }),
    )
    .await?;
  changed(&mut *tx, org, scope).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
