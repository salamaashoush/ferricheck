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
use crate::api::types::non_empty;
use crate::auth::{API_KEY_PREFIX, ClientIp, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(revoke))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiKey {
  pub id: Uuid,
  pub name: String,
  /// The first characters, to tell keys apart.
  pub prefix: String,
  pub role: String,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
  pub expires_at: Option<DateTime<Utc>>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/api-keys", tag = "api-keys", params(("org" = String, Path)),
  responses((status = 200, body = Vec<ApiKey>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<ApiKey>>> {
  access.require(Role::Admin)?;
  let keys = sqlx::query_as!(
    ApiKey,
    "SELECT id, name, prefix, role, created_at, last_used_at, expires_at FROM api_keys
     WHERE org_id = $1 AND revoked_at IS NULL ORDER BY id DESC",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(keys))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyInput {
  pub name: String,
  pub role: Role,
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct KeyCreated {
  pub key: ApiKey,
  /// Shown once.
  pub token: String,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/api-keys", tag = "api-keys", params(("org" = String, Path)),
  request_body = KeyInput, responses((status = 201, body = KeyCreated)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Json(input): Json<KeyInput>,
) -> ApiResult<(StatusCode, Json<KeyCreated>)> {
  access.require(Role::Admin)?;
  if input.role == Role::Owner {
    return Err(ApiError::Unprocessable("keys can be admin at most".to_owned()));
  }
  // A key cannot hold more than whoever made it.
  if !access.role.at_least(input.role) {
    return Err(ApiError::Forbidden("a key cannot outrank its creator"));
  }
  if input.expires_at.is_some_and(|at| at <= Utc::now()) {
    return Err(ApiError::Unprocessable("the expiry is in the past".to_owned()));
  }
  let name = non_empty("name", &input.name, 80)?;
  let token = new_token(API_KEY_PREFIX);
  let prefix: String = token.chars().take(10).collect();
  let mut tx = state.db.begin().await?;
  let key = sqlx::query_as!(
    ApiKey,
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, created_by, expires_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7)
     RETURNING id, name, prefix, role, created_at, last_used_at, expires_at",
    access.org_id,
    name,
    prefix,
    hash_token(&token),
    input.role.as_str(),
    access.actor.user_id(),
    input.expires_at,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    ip,
    "api_key.created",
    key.id,
    json!({ "name": key.name, "role": key.role }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(KeyCreated { key, token })))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/api-keys/{id}", tag = "api-keys",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let revoked = sqlx::query!(
    "UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if revoked.rows_affected() == 0 {
    return Err(ApiError::NotFound("API key"));
  }
  audit::record(&mut *tx, &access, ip, "api_key.revoked", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
