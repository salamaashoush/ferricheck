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
use crate::api::types::required;
use crate::auth::{API_KEY_PREFIX, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::scopes::{Scope, Scopes};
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
  /// The role handlers check: the one the key was made with, or what its
  /// scopes amount to.
  pub role: String,
  /// Every scope the key holds, those its role or other scopes imply
  /// included.
  pub scopes: Vec<Scope>,
  /// The key was made with explicit scopes rather than a role.
  pub scoped: bool,
  /// The projects the key reaches; `null` for every project.
  pub project_ids: Option<Vec<Uuid>>,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
  pub expires_at: Option<DateTime<Utc>>,
}

struct KeyRow {
  id: Uuid,
  name: String,
  prefix: String,
  role: String,
  scopes: Option<Vec<String>>,
  project_ids: Option<Vec<Uuid>>,
  created_at: DateTime<Utc>,
  last_used_at: Option<DateTime<Utc>>,
  expires_at: Option<DateTime<Utc>>,
}

impl TryFrom<KeyRow> for ApiKey {
  type Error = ApiError;

  fn try_from(row: KeyRow) -> Result<Self, Self::Error> {
    let role: Role = row.role.parse()?;
    let held = match &row.scopes {
      Some(names) => Scopes::of(
        &names
          .iter()
          .map(|name| name.parse::<Scope>())
          .collect::<Result<Vec<_>, _>>()?,
      ),
      None => Scopes::for_role(role),
    };
    Ok(Self {
      id: row.id,
      name: row.name,
      prefix: row.prefix,
      role: row.role,
      scopes: held.list(),
      scoped: row.scopes.is_some(),
      project_ids: row.project_ids,
      created_at: row.created_at,
      last_used_at: row.last_used_at,
      expires_at: row.expires_at,
    })
  }
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/api-keys", tag = "api-keys", params(("org" = String, Path)),
  responses((status = 200, body = Vec<ApiKey>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<ApiKey>>> {
  access.require(Role::Admin)?;
  let keys = sqlx::query_as!(
    KeyRow,
    "SELECT id, name, prefix, role, scopes, project_ids, created_at, last_used_at, expires_at FROM api_keys
     WHERE org_id = $1 AND revoked_at IS NULL AND oidc_claims IS NULL ORDER BY id DESC",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(keys.into_iter().map(ApiKey::try_from).collect::<Result<_, _>>()?))
}

/// A key holds either a role (and every scope it implies) or explicit
/// scopes; with scopes, its role is what they amount to.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyInput {
  pub name: String,
  pub role: Option<Role>,
  pub scopes: Option<Vec<Scope>>,
  /// Limits the key to these projects; omit for every project.
  pub project_ids: Option<Vec<Uuid>>,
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
  Json(input): Json<KeyInput>,
) -> ApiResult<(StatusCode, Json<KeyCreated>)> {
  access.require(Role::Admin)?;
  let (role, scopes) = match (input.role, &input.scopes) {
    (Some(_), Some(_)) => {
      return Err(ApiError::invalid("scopes", "give a role or scopes, not both"));
    },
    (None, None) => return Err(ApiError::invalid("scopes", "pick at least one scope")),
    (Some(role), None) => (role, None),
    (None, Some(scopes)) if scopes.is_empty() => {
      return Err(ApiError::invalid("scopes", "pick at least one scope"));
    },
    (None, Some(scopes)) => (Scopes::of(scopes).role(), Some(scopes.clone())),
  };
  if role == Role::Owner {
    return Err(ApiError::Unprocessable("keys can be admin at most".to_owned()));
  }
  // A key cannot hold more than whoever made it.
  let held = scopes.as_deref().map_or_else(|| Scopes::for_role(role), Scopes::of);
  if !access.role.at_least(role) || !Scopes::for_role(access.role).contains(held) {
    return Err(ApiError::Forbidden("a key cannot outrank its creator"));
  }
  if input.expires_at.is_some_and(|at| at <= Utc::now()) {
    return Err(ApiError::invalid("expiresAt", "the expiry is in the past"));
  }
  let projects = match input.project_ids {
    Some(mut ids) => {
      ids.sort_unstable();
      ids.dedup();
      if ids.is_empty() {
        return Err(ApiError::invalid(
          "projectIds",
          "name at least one project, or leave it out",
        ));
      }
      let found = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM projects WHERE org_id = $1 AND id = ANY($2)"#,
        access.org_id,
        &ids
      )
      .fetch_one(&state.db)
      .await?;
      if usize::try_from(found).unwrap_or(0) != ids.len() {
        return Err(ApiError::invalid("projectIds", "unknown project"));
      }
      Some(ids)
    },
    None => None,
  };
  let name = required("name", &input.name, 80)?;
  let token = new_token(API_KEY_PREFIX);
  let prefix: String = token.chars().take(10).collect();
  let scope_names: Option<Vec<String>> = scopes
    .as_ref()
    .map(|scopes| scopes.iter().map(|scope| scope.as_str().to_owned()).collect());
  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    KeyRow,
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, created_by, expires_at, scopes, project_ids)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     RETURNING id, name, prefix, role, scopes, project_ids, created_at, last_used_at, expires_at",
    access.org_id,
    name,
    prefix,
    hash_token(&token),
    role.as_str(),
    access.actor.user_id(),
    input.expires_at,
    scope_names.as_deref(),
    projects.as_deref(),
  )
  .fetch_one(&mut *tx)
  .await?;
  let key = ApiKey::try_from(row)?;
  audit::record(
    &mut *tx,
    &access,
    "api_key.created",
    key.id,
    json!({ "name": key.name, "role": key.role, "scopes": scope_names, "projectIds": key.project_ids }),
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
  audit::record(&mut *tx, &access, "api_key.revoked", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
