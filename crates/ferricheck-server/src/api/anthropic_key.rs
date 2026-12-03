//! An organization's own Anthropic API key. Its model calls, the agent's and
//! failure explanations alike, go out with it and are neither counted nor
//! metered. The key is write-only: sealed with the organization's data key,
//! and only its last four characters are ever shown again.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::OrgAction;
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(get_key, put_key, delete_key))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnthropicKey {
  /// Whether the organization stored a key.
  pub set: bool,
  /// The key's last four characters.
  pub hint: Option<String>,
  pub set_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnthropicKeyInput {
  /// An Anthropic API key, `sk-ant-…`.
  pub key: String,
}

async fn load(state: &AppState, org: uuid::Uuid) -> ApiResult<AnthropicKey> {
  let row = sqlx::query!(
    r#"SELECT anthropic_key IS NOT NULL AS "set!", anthropic_key_hint, anthropic_key_set_at
       FROM organizations WHERE id = $1"#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  Ok(AnthropicKey {
    set: row.set,
    hint: row.anthropic_key_hint,
    set_at: row.anthropic_key_set_at,
  })
}

/// Get the organization's Anthropic key.
///
/// Whether one is stored, and its last four characters; never the key.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/anthropic-key", tag = "organizations",
  params(("org" = String, Path)), responses((status = 200, body = AnthropicKey)))]
async fn get_key(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<AnthropicKey>> {
  access.require(OrgAction::OrganizationEdit)?;
  Ok(Json(load(&state, access.org_id).await?))
}

/// Store the organization's Anthropic key.
///
/// Replaces any key stored before. From now on the organization's model
/// calls go out with it, and none counts against the plan's explanations
/// or agent credit.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/anthropic-key", tag = "organizations",
  params(("org" = String, Path)), request_body = AnthropicKeyInput, responses((status = 200, body = AnthropicKey)))]
async fn put_key(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<AnthropicKeyInput>,
) -> ApiResult<Json<AnthropicKey>> {
  access.require(OrgAction::OrganizationEdit)?;
  let key = input.key.trim();
  if !key.starts_with("sk-ant-") || key.len() < 24 || key.len() > 512 || key.chars().any(char::is_whitespace) {
    return Err(ApiError::invalid("key", "an Anthropic API key starts with sk-ant-"));
  }
  let hint: String = key.chars().skip(key.chars().count() - 4).collect();
  let sealed = state
    .keys
    .seal(access.org_id, Purpose::AnthropicKey, key.as_bytes())
    .await?;
  let mut tx = state.db.begin().await?;
  let replaced = sqlx::query_scalar!(
    r#"SELECT anthropic_key IS NOT NULL AS "set!" FROM organizations WHERE id = $1 FOR UPDATE"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE organizations SET anthropic_key = $2, anthropic_key_hint = $3, anthropic_key_set_at = now()
     WHERE id = $1",
    access.org_id,
    sealed,
    hint,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "organization.anthropic_key_set",
    &access.slug,
    json!({ "hint": hint, "replaced": replaced }),
  )
  .await?;
  publish(&mut *tx, access.org_id, None, EventKind::BillingUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(Json(load(&state, access.org_id).await?))
}

/// Remove the organization's Anthropic key.
///
/// Its model calls go out with ferricheck's key again, within the plan.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/anthropic-key", tag = "organizations",
  params(("org" = String, Path)), responses((status = 204), (status = 404, description = "No key is stored")))]
async fn delete_key(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(OrgAction::OrganizationEdit)?;
  let mut tx = state.db.begin().await?;
  let hint = sqlx::query_scalar!(
    "UPDATE organizations o SET anthropic_key = NULL, anthropic_key_hint = NULL, anthropic_key_set_at = NULL
     FROM (SELECT id, anthropic_key_hint FROM organizations WHERE id = $1 AND anthropic_key IS NOT NULL FOR UPDATE) old
     WHERE o.id = old.id RETURNING old.anthropic_key_hint",
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("Anthropic key"))?;
  audit::record(
    &mut *tx,
    &access,
    "organization.anthropic_key_removed",
    &access.slug,
    json!({ "hint": hint }),
  )
  .await?;
  publish(&mut *tx, access.org_id, None, EventKind::BillingUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
