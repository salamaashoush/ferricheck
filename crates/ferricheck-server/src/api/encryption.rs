//! An organization's data key: when it was made, and rotating it. Rotation
//! retires the current key and starts a new one at once; the rotation loop
//! (`engine::encryption`) then moves every value to the new key and deletes
//! the retired one when nothing uses it.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::OrgAction;
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(encryption)).routes(routes!(rotate))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Encryption {
  /// When the current data key was made; absent until something was sealed.
  pub key_created_at: Option<DateTime<Utc>>,
  /// A rotation still moving values off the retired key.
  pub rotation: Option<KeyRotation>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyRotation {
  pub started_at: DateTime<Utc>,
  /// Values still sealed with the retired key.
  pub values_left: i64,
}

async fn read(state: &AppState, access: &OrgAccess) -> ApiResult<Encryption> {
  let created = sqlx::query_scalar!(
    "SELECT created_at FROM org_keys WHERE org_id = $1 AND retired_at IS NULL",
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?;
  let rotation = sqlx::query!(
    r#"SELECT retired_at AS "retired_at!", org_key_uses(id) AS "left!" FROM org_keys
       WHERE org_id = $1 AND retired_at IS NOT NULL ORDER BY retired_at DESC LIMIT 1"#,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|row| row.left > 0)
  .map(|row| KeyRotation {
    started_at: row.retired_at,
    values_left: row.left,
  });
  Ok(Encryption {
    key_created_at: created,
    rotation,
  })
}

/// Get the organization's data key.
///
/// The organization's data key, which seals its secret variables, browser
/// files, channel settings and other credentials.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/encryption", tag = "organizations",
  params(("org" = String, Path)), responses((status = 200, body = Encryption)))]
async fn encryption(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Encryption>> {
  access.require(OrgAction::OrganizationEdit)?;
  Ok(Json(read(&state, &access).await?))
}

/// Rotate the organization's data key.
///
/// Starts a new data key: everything sealed from now on uses it, and what
/// the old one sealed moves to it in the background. Refused while an
/// earlier rotation is still moving values.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/encryption/rotate", tag = "organizations",
  params(("org" = String, Path)),
  responses((status = 200, body = Encryption), (status = 409, description = "A rotation is still moving values")))]
async fn rotate(State(state): State<AppState>, access: OrgAccess) -> ApiResult<(StatusCode, Json<Encryption>)> {
  access.require(OrgAction::OrganizationEdit)?;
  let org = access.org_id;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended('org_keys:' || $1::text, 0))"#,
    org.to_string()
  )
  .fetch_one(&mut *tx)
  .await?;
  let moving = sqlx::query_scalar!(
    r#"SELECT coalesce(sum(org_key_uses(id)), 0)::bigint AS "n!" FROM org_keys WHERE org_id = $1 AND retired_at IS NOT NULL"#,
    org
  )
  .fetch_one(&mut *tx)
  .await?;
  if moving > 0 {
    return Err(ApiError::Conflict(format!(
      "the last rotation is still moving {moving} values to the new key; rotate again once it finishes"
    )));
  }
  sqlx::query!(
    "UPDATE org_keys SET retired_at = now() WHERE org_id = $1 AND retired_at IS NULL",
    org
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO org_keys (org_id, wrapped) VALUES ($1, $2)",
    org,
    state.crypto.new_data_key(org)?
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "encryption.rotated", &access.slug, json!({})).await?;
  tx.commit().await?;
  state.keys.forget(org).await;
  Ok((StatusCode::OK, Json(read(&state, &access).await?)))
}
