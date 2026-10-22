//! Values checks reference as `{{NAME}}` (HTTP) or `process.env.NAME`
//! (browser). Write-only: the API never returns a value.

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
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Secret {
  pub id: Uuid,
  pub name: String,
  /// `null`: shared by every project.
  pub project_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/secrets", tag = "secrets", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Secret>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Secret>>> {
  let secrets = sqlx::query_as!(
    Secret,
    "SELECT id, name, project_id, created_at, updated_at FROM secrets
     WHERE org_id = $1 AND ($2::uuid[] IS NULL OR project_id IS NULL OR project_id = ANY($2)) ORDER BY name",
    access.org_id,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(secrets))
}

/// A project's own secrets are its admins' to manage; shared ones are the
/// organization's.
fn manage(access: &OrgAccess, project: Option<Uuid>) -> ApiResult<()> {
  match project {
    Some(project) => access.require_in(project, Role::Admin, "secret"),
    None => access.require(Role::Admin),
  }
}

async fn secret_project(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Option<Uuid>> {
  sqlx::query_scalar!(
    "SELECT project_id FROM secrets WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("secret"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretInput {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  pub value: String,
  pub project_id: Option<Uuid>,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/secrets", tag = "secrets", params(("org" = String, Path)),
  request_body = SecretInput, responses((status = 201, body = Secret)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<SecretInput>,
) -> ApiResult<(StatusCode, Json<Secret>)> {
  manage(&access, input.project_id).map_err(|error| match error {
    ApiError::NotFound(_) => ApiError::Unprocessable("unknown project".to_owned()),
    other => other,
  })?;
  if input.value.len() > 16 * 1024 {
    return Err(ApiError::Unprocessable("a secret is at most 16 KiB".to_owned()));
  }
  if let Some(project) = input.project_id {
    let owned = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2) AS "e!""#,
      project,
      access.org_id
    )
    .fetch_one(&state.db)
    .await?;
    if !owned {
      return Err(ApiError::Unprocessable("unknown project".to_owned()));
    }
  }
  let name = input.name.trim().to_owned();
  let sealed = state.crypto.seal(input.value.as_bytes())?;
  let mut tx = state.db.begin().await?;
  let secret = sqlx::query_as!(
    Secret,
    "INSERT INTO secrets (org_id, project_id, name, ciphertext) VALUES ($1, $2, $3, $4)
     RETURNING id, name, project_id, created_at, updated_at",
    access.org_id,
    input.project_id,
    name,
    sealed,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "secret.created",
    &secret.name,
    json!({ "projectId": secret.project_id }),
  )
  .await?;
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
  let (_, id) = path;
  let project = secret_project(&state, &access, id).await?;
  manage(&access, project)?;
  if input.value.len() > 16 * 1024 {
    return Err(ApiError::Unprocessable("a secret is at most 16 KiB".to_owned()));
  }
  let sealed = state.crypto.seal(input.value.as_bytes())?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "UPDATE secrets SET ciphertext = $3, updated_at = now()
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $4 RETURNING name",
    id,
    access.org_id,
    sealed,
    project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret"))?;
  audit::record(&mut *tx, &access, "secret.updated", &name, json!({})).await?;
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
  let (_, id) = path;
  let project = secret_project(&state, &access, id).await?;
  manage(&access, project)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM secrets WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 RETURNING name",
    id,
    access.org_id,
    project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("secret"))?;
  audit::record(&mut *tx, &access, "secret.deleted", &name, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
