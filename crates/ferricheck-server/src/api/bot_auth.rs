//! Persisted RFC 9421 Web Bot Auth Ed25519 signing keys per project and the
//! unauthenticated public `/.well-known/http-message-signatures-directory`
//! endpoint.
//!
//! Private key seeds (32-byte Ed25519 seeds) are envelope-encrypted at rest
//! through [`crate::crypto::OrgKeys`] (`state.keys`) using the organization's
//! data key and are never returned by any HTTP API response or debug output.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use ferricheck_core::bot_auth::{
  BotAuthSignerConfig, PublicJwk, SIGNATURE_ALG_ED25519, SigningKeyState, decode_seed, extract_authority,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::auth::ProjectAccess;
use crate::bot_auth::{DirectoryDocument, KeyRing, project_directory_path, render_directory};
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path};
use crate::state::AppState;

/// Default overlap window (in hours) for retiring keys after rotation.
pub const DEFAULT_GRACE_PERIOD_HOURS: i64 = 24;
/// Minimum permitted overlap window (in hours) for retiring keys.
pub const MIN_GRACE_PERIOD_HOURS: i64 = 1;
/// Maximum permitted overlap window (in hours) for retiring keys (30 days).
pub const MAX_GRACE_PERIOD_HOURS: i64 = 720;

/// Envelope encryption purpose binding persisted Web Bot Auth Ed25519 seeds
/// under the organization's data key (`state.keys`).
const SIGNING_KEY_PURPOSE: Purpose = Purpose::IssuerKey;

/// Documented project Web Bot Auth management routes under
/// `/api/v1/orgs/{org}/projects/{project}/bot-auth/...`, ready to merge into
/// [`crate::api::openapi_router`].
#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_bot_auth_keys))
    .routes(routes!(rotate_bot_auth_key))
    .routes(routes!(revoke_bot_auth_key))
}

/// Authenticated project-scoped Web Bot Auth routes (`/bot-auth/keys`,
/// `/bot-auth/keys/rotate`, `/bot-auth/keys/{key_id}/revoke`) for nesting
/// under `/api/v1/orgs/{org}/projects/{project}`.
pub fn project_router() -> Router<AppState> {
  Router::new()
    .route("/bot-auth/keys", get(list_bot_auth_keys))
    .route("/bot-auth/keys/rotate", post(rotate_bot_auth_key))
    .route("/bot-auth/keys/{key_id}/revoke", post(revoke_bot_auth_key))
}

/// Unauthenticated public RFC 9421 key directory route:
/// `GET /orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory`.
pub fn public_router() -> Router<AppState> {
  Router::new().route(
    "/orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory",
    get(get_bot_auth_directory),
  )
}

/// Public metadata for a persisted project Web Bot Auth Ed25519 signing key.
///
/// Private key material (`private_key_encrypted` or raw Ed25519 seed) is never
/// included in this DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSigningKey {
  pub id: Uuid,
  /// RFC 7638 SHA-256 JWK thumbprint identifying this signing key.
  pub key_id: String,
  /// RFC 9421 signature algorithm (`"ed25519"`).
  pub algorithm: String,
  pub public_key_jwk: PublicJwk,
  pub state: SigningKeyState,
  pub created_at: DateTime<Utc>,
  pub expires_at: Option<DateTime<Utc>>,
  pub revoked_at: Option<DateTime<Utc>>,
  /// Full public RFC 9421 key directory URL for this project.
  pub directory_url: String,
}

/// All persisted Web Bot Auth signing keys for a project, together with its
/// public RFC 9421 key directory URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSigningKeys {
  /// Full public RFC 9421 key directory URL for this project.
  pub directory_url: String,
  pub items: Vec<ProjectSigningKey>,
}

/// Optional input for rotating a project's Web Bot Auth signing key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RotateSigningKeyRequest {
  /// Hours any currently active key stays in `retiring` state before expiring
  /// (default 24, clamped to `1..=720`).
  #[serde(default, alias = "grace_period_hours")]
  pub grace_period_hours: Option<i64>,
}

impl RotateSigningKeyRequest {
  /// Returns the effective overlap grace period in hours, clamped to
  /// `MIN_GRACE_PERIOD_HOURS..=MAX_GRACE_PERIOD_HOURS`.
  #[must_use]
  pub fn clamped_grace_hours(&self) -> i64 {
    self
      .grace_period_hours
      .unwrap_or(DEFAULT_GRACE_PERIOD_HOURS)
      .clamp(MIN_GRACE_PERIOD_HOURS, MAX_GRACE_PERIOD_HOURS)
  }
}

#[derive(Debug, Deserialize)]
struct KeyIdPath {
  key_id: String,
}

#[derive(Debug, Deserialize)]
struct DirectoryPath {
  org: String,
  project: String,
}

struct SigningKeyRow {
  id: Uuid,
  key_id: String,
  algorithm: String,
  public_key_jwk: Value,
  state: String,
  created_at: DateTime<Utc>,
  expires_at: Option<DateTime<Utc>>,
  revoked_at: Option<DateTime<Utc>>,
}

impl SigningKeyRow {
  fn into_dto(self, directory_url: String) -> ApiResult<ProjectSigningKey> {
    let public_key_jwk: PublicJwk = serde_json::from_value(self.public_key_jwk)
      .map_err(|e| ApiError::Internal(anyhow::anyhow!("invalid stored public_key_jwk: {e}")))?;
    let state = parse_key_state(&self.state)?;
    Ok(ProjectSigningKey {
      id: self.id,
      key_id: self.key_id,
      algorithm: self.algorithm,
      public_key_jwk,
      state,
      created_at: self.created_at,
      expires_at: self.expires_at,
      revoked_at: self.revoked_at,
      directory_url,
    })
  }
}

fn parse_key_state(raw: &str) -> ApiResult<SigningKeyState> {
  match raw {
    "active" => Ok(SigningKeyState::Active),
    "retiring" => Ok(SigningKeyState::Retiring),
    "revoked" => Ok(SigningKeyState::Revoked),
    other => Err(ApiError::Internal(anyhow::anyhow!(
      "unexpected project_signing_keys.state \"{other}\""
    ))),
  }
}

/// Builds the full public RFC 9421 key directory URL for `(org_slug, project_slug)`.
#[must_use]
pub fn project_directory_url(state: &AppState, org_slug: &str, project_slug: &str) -> String {
  state.config.link(&project_directory_path(org_slug, project_slug))
}

async fn lock_project_keys(tx: &mut Transaction<'_, Postgres>, project_id: Uuid) -> sqlx::Result<()> {
  let key = format!("project_signing_keys:{project_id}");
  sqlx::query_scalar!(
    r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended($1, 0))"#,
    key
  )
  .fetch_one(&mut **tx)
  .await?;
  Ok(())
}

/// List Web Bot Auth signing keys.
///
/// Returns every persisted Ed25519 signing key for the project along with its
/// public RFC 9421 key directory URL. Private key material is never exposed.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys",
  tag = "projects",
  params(
    ("org" = String, Path, description = "Organization slug"),
    ("project" = String, Path, description = "Project slug or ID"),
  ),
  responses(
    (status = 200, description = "Project Web Bot Auth signing keys", body = ProjectSigningKeys),
  )
)]
async fn list_bot_auth_keys(
  State(state): State<AppState>,
  access: ProjectAccess,
) -> ApiResult<Json<ProjectSigningKeys>> {
  let directory_url = project_directory_url(&state, &access.slug, &access.project_slug);
  let rows = sqlx::query_as!(
    SigningKeyRow,
    r#"SELECT id, key_id, algorithm, public_key_jwk, state, created_at, expires_at, revoked_at
       FROM project_signing_keys
       WHERE project_id = $1
       ORDER BY CASE state WHEN 'active' THEN 0 WHEN 'retiring' THEN 1 ELSE 2 END, created_at DESC"#,
    access.project_id,
  )
  .fetch_all(&state.db)
  .await?;
  let items = rows
    .into_iter()
    .map(|row| row.into_dto(directory_url.clone()))
    .collect::<ApiResult<Vec<_>>>()?;
  Ok(Json(ProjectSigningKeys { directory_url, items }))
}

/// Rotate Web Bot Auth signing key.
///
/// Generates a fresh Ed25519 keypair, envelope-encrypts the 32-byte private
/// seed under the organization's data key, transitions any currently active
/// key to `retiring` for the configured overlap grace period (default 24 hours,
/// clamped to `1..=720`), and activates the new key in a single transaction.
#[utoipa::path(
  post,
  path = "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/rotate",
  tag = "projects",
  params(
    ("org" = String, Path, description = "Organization slug"),
    ("project" = String, Path, description = "Project slug or ID"),
  ),
  request_body(
    content = Option<RotateSigningKeyRequest>,
    description = "Optional rotation overlap grace period in hours",
  ),
  responses(
    (status = 201, description = "Newly activated signing key", body = ProjectSigningKey),
  )
)]
async fn rotate_bot_auth_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  body: Option<Json<RotateSigningKeyRequest>>,
) -> ApiResult<(StatusCode, Json<ProjectSigningKey>)> {
  access.allow(ProjectAction::ProjectEdit)?;
  let request = body.map_or_else(RotateSigningKeyRequest::default, |Json(req)| req);
  let grace_hours = request.clamped_grace_hours();
  let grace_hours_i32 = i32::try_from(grace_hours).unwrap_or(24);
  let directory_url = project_directory_url(&state, &access.slug, &access.project_slug);

  let (signer_cfg, public_jwk) = BotAuthSignerConfig::generate(&directory_url, Vec::new());
  let seed = decode_seed(&signer_cfg.private_key_seed_b64)
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("failed to decode generated Ed25519 seed: {e}")))?;
  let private_key_encrypted = state.keys.seal(access.org_id, SIGNING_KEY_PURPOSE, &seed).await?;
  let public_key_jwk_json = serde_json::to_value(&public_jwk).map_err(anyhow::Error::from)?;

  let mut tx = state.db.begin().await?;
  lock_project_keys(&mut tx, access.project_id).await?;

  // Expire any retiring keys whose grace period has already elapsed.
  sqlx::query!(
    "UPDATE project_signing_keys
     SET state = 'revoked', revoked_at = COALESCE(revoked_at, now())
     WHERE project_id = $1 AND state = 'retiring' AND expires_at IS NOT NULL AND expires_at <= now()",
    access.project_id,
  )
  .execute(&mut *tx)
  .await?;

  // Transition any currently active key to retiring with the requested overlap window.
  let retired_key_ids = sqlx::query_scalar!(
    "UPDATE project_signing_keys
     SET state = 'retiring', expires_at = now() + make_interval(hours => $2)
     WHERE project_id = $1 AND state = 'active'
     RETURNING key_id",
    access.project_id,
    grace_hours_i32,
  )
  .fetch_all(&mut *tx)
  .await?;

  let row = sqlx::query_as!(
    SigningKeyRow,
    "INSERT INTO project_signing_keys
       (org_id, project_id, key_id, algorithm, public_key_jwk, private_key_encrypted, state)
     VALUES ($1, $2, $3, $4, $5, $6, 'active')
     RETURNING id, key_id, algorithm, public_key_jwk, state, created_at, expires_at, revoked_at",
    access.org_id,
    access.project_id,
    public_jwk.kid,
    SIGNATURE_ALG_ED25519,
    public_key_jwk_json,
    private_key_encrypted,
  )
  .fetch_one(&mut *tx)
  .await?;

  audit::record(
    &mut *tx,
    &access,
    "bot_auth.key_rotated",
    &row.key_id,
    json!({
      "projectId": access.project_id,
      "keyId": row.key_id,
      "retiredKeyIds": retired_key_ids,
      "gracePeriodHours": grace_hours,
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;

  Ok((StatusCode::CREATED, Json(row.into_dto(directory_url)?)))
}

/// Revoke a Web Bot Auth signing key.
///
/// Immediately transitions the signing key to `revoked` with `revoked_at = now()`,
/// excluding it from the project's public RFC 9421 key directory.
#[utoipa::path(
  post,
  path = "/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/{key_id}/revoke",
  tag = "projects",
  params(
    ("org" = String, Path, description = "Organization slug"),
    ("project" = String, Path, description = "Project slug or ID"),
    ("key_id" = String, Path, description = "RFC 7638 JWK thumbprint or signing key UUID"),
  ),
  responses(
    (status = 200, description = "Revoked signing key", body = ProjectSigningKey),
    (status = 404, description = "Signing key not found"),
  )
)]
async fn revoke_bot_auth_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<KeyIdPath>,
) -> ApiResult<Json<ProjectSigningKey>> {
  access.allow(ProjectAction::ProjectEdit)?;
  let directory_url = project_directory_url(&state, &access.slug, &access.project_slug);
  let row_uuid = path.key_id.parse::<Uuid>().ok();

  let mut tx = state.db.begin().await?;
  lock_project_keys(&mut tx, access.project_id).await?;

  let row = sqlx::query_as!(
    SigningKeyRow,
    "UPDATE project_signing_keys
     SET state = 'revoked', revoked_at = COALESCE(revoked_at, now())
     WHERE project_id = $1
       AND (key_id = $2 OR ($3::uuid IS NOT NULL AND id = $3))
     RETURNING id, key_id, algorithm, public_key_jwk, state, created_at, expires_at, revoked_at",
    access.project_id,
    path.key_id,
    row_uuid,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("signing key"))?;

  audit::record(
    &mut *tx,
    &access,
    "bot_auth.key_revoked",
    &row.key_id,
    json!({
      "projectId": access.project_id,
      "keyId": row.key_id,
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;

  Ok(Json(row.into_dto(directory_url)?))
}

struct DirectoryKeyRow {
  public_key_jwk: Value,
  private_key_encrypted: Option<Vec<u8>>,
  state: String,
  created_at: DateTime<Utc>,
  expires_at: Option<DateTime<Utc>>,
}

/// Get public Web Bot Auth key directory.
///
/// Serves the unauthenticated, self-signed RFC 9421
/// `http-message-signatures-directory` document containing the project's
/// active and non-expired retiring Ed25519 public JWKs. Returns `404` when the
/// organization, project, or an active signing key does not exist.
#[utoipa::path(
  get,
  path = "/orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory",
  tag = "projects",
  params(
    ("org" = String, Path, description = "Organization slug or ID"),
    ("project" = String, Path, description = "Project slug or ID"),
  ),
  responses(
    (
      status = 200,
      description = "Self-signed RFC 9421 public key directory",
      body = DirectoryDocument,
      content_type = "application/http-message-signatures-directory+json",
    ),
    (status = 404, description = "No active signing key exists for this project"),
  )
)]
async fn get_bot_auth_directory(State(state): State<AppState>, Path(path): Path<DirectoryPath>) -> ApiResult<Response> {
  // Always answer with the same generic 404 when the org, project, or active
  // key is missing so private organization/project existence is never leaked.
  let org_uuid = path.org.parse::<Uuid>().ok();
  let org_id = sqlx::query_scalar!(
    r#"SELECT id FROM organizations
       WHERE deletion_requested_at IS NULL
         AND (($1::uuid IS NULL AND slug = $2) OR id = $1)
       LIMIT 1"#,
    org_uuid,
    path.org,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("signing key directory"))?;

  let project = crate::auth::resolve_project(&state, org_id, &path.project)
    .await?
    .ok_or(ApiError::NotFound("signing key directory"))?;

  let rows = sqlx::query_as!(
    DirectoryKeyRow,
    r#"SELECT public_key_jwk,
              CASE WHEN state = 'active' THEN private_key_encrypted ELSE NULL END AS private_key_encrypted,
              state, created_at, expires_at
       FROM project_signing_keys
       WHERE project_id = $1
         AND (state = 'active' OR (state = 'retiring' AND (expires_at IS NULL OR expires_at > now())))
       ORDER BY CASE WHEN state = 'active' THEN 0 ELSE 1 END, created_at DESC"#,
    project.id,
  )
  .fetch_all(&state.db)
  .await?;

  let mut active: Option<(PublicJwk, Vec<u8>, DateTime<Utc>)> = None;
  let mut retiring = Vec::new();
  for row in rows {
    let jwk: PublicJwk = serde_json::from_value(row.public_key_jwk)
      .map_err(|e| ApiError::Internal(anyhow::anyhow!("invalid stored public_key_jwk: {e}")))?;
    match parse_key_state(&row.state)? {
      SigningKeyState::Active => {
        let encrypted = row
          .private_key_encrypted
          .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("active signing key is missing private_key_encrypted")))?;
        active = Some((jwk, encrypted, row.created_at));
      },
      SigningKeyState::Retiring => {
        retiring.push((jwk, row.created_at, row.expires_at));
      },
      SigningKeyState::Revoked => {},
    }
  }

  let Some((active_jwk, active_encrypted, active_created_at)) = active else {
    return Err(ApiError::NotFound("signing key directory"));
  };

  let decrypted = state.keys.open(org_id, SIGNING_KEY_PURPOSE, &active_encrypted).await?;
  let active_seed: [u8; 32] = decrypted
    .try_into()
    .map_err(|_| ApiError::Internal(anyhow::anyhow!("decrypted Ed25519 signing key seed must be 32 bytes")))?;

  let ring = KeyRing::for_directory(active_seed, active_jwk, active_created_at, retiring)
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("failed to construct bot auth key ring: {e}")))?;
  let authority = extract_authority(&state.config.public_url)
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("invalid public_url authority: {e}")))?;
  let rendered = render_directory(&ring, &authority, Utc::now())
    .map_err(|e| ApiError::Internal(anyhow::anyhow!("failed to render bot auth directory: {e}")))?;

  Ok(rendered.into_response())
}

#[cfg(test)]
mod tests {
  use axum::body::Body;
  use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
  use axum::http::{Request, StatusCode};
  use clap::Parser;
  use ferricheck_core::bot_auth::{
    DIRECTORY_CONTENT_TYPE, DIRECTORY_SIGNATURE_TAG, HEADER_SIGNATURE, HEADER_SIGNATURE_INPUT,
  };
  use tower::ServiceExt as _;

  use super::*;
  use crate::bot_auth::{DIRECTORY_CACHE_CONTROL, HEADER_CONTENT_DIGEST, RenderedDirectory, verify_directory_response};
  use crate::config::ServerConfig;

  #[derive(Parser)]
  struct ConfigWrapper {
    #[command(flatten)]
    server: ServerConfig,
  }

  fn test_state_with_pool(pool: sqlx::PgPool, public_url: &str) -> AppState {
    let config = ConfigWrapper::try_parse_from([
      "ferricheck-server",
      "--database-url",
      "postgres://unused/unused",
      "--secret-key",
      "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      "--storage",
      "file:///tmp/ferricheck-bot-auth-test",
      "--public-url",
      public_url,
    ])
    .unwrap()
    .server;
    AppState::new(pool, config).unwrap()
  }

  fn lazy_test_state(public_url: &str) -> AppState {
    let pool = sqlx::PgPool::connect_lazy("postgres://unused/unused").unwrap();
    test_state_with_pool(pool, public_url)
  }

  async fn rendered_from_response(response: Response) -> RenderedDirectory {
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(
      headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()),
      Some(DIRECTORY_CONTENT_TYPE)
    );
    assert_eq!(
      headers.get(CACHE_CONTROL).and_then(|v| v.to_str().ok()),
      Some(DIRECTORY_CACHE_CONTROL)
    );
    let content_digest = headers
      .get(HEADER_CONTENT_DIGEST)
      .and_then(|v| v.to_str().ok())
      .expect("Content-Digest header")
      .to_owned();
    let signature_input = headers
      .get(HEADER_SIGNATURE_INPUT)
      .and_then(|v| v.to_str().ok())
      .expect("Signature-Input header")
      .to_owned();
    let signature = headers
      .get(HEADER_SIGNATURE)
      .and_then(|v| v.to_str().ok())
      .expect("Signature header")
      .to_owned();
    let body_bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let body = String::from_utf8(body_bytes.to_vec()).unwrap();
    RenderedDirectory {
      content_type: DIRECTORY_CONTENT_TYPE,
      cache_control: DIRECTORY_CACHE_CONTROL,
      content_digest,
      signature_input,
      signature,
      body,
    }
  }

  #[test]
  fn rotate_request_grace_period_defaults_and_clamps() {
    let default_req: RotateSigningKeyRequest = serde_json::from_str("{}").unwrap();
    assert_eq!(default_req.clamped_grace_hours(), DEFAULT_GRACE_PERIOD_HOURS);

    let camel: RotateSigningKeyRequest = serde_json::from_str(r#"{"gracePeriodHours":48}"#).unwrap();
    assert_eq!(camel.clamped_grace_hours(), 48);

    let snake: RotateSigningKeyRequest = serde_json::from_str(r#"{"grace_period_hours":72}"#).unwrap();
    assert_eq!(snake.clamped_grace_hours(), 72);

    let too_small: RotateSigningKeyRequest = serde_json::from_str(r#"{"gracePeriodHours":0}"#).unwrap();
    assert_eq!(too_small.clamped_grace_hours(), MIN_GRACE_PERIOD_HOURS);

    let negative: RotateSigningKeyRequest = serde_json::from_str(r#"{"gracePeriodHours":-5}"#).unwrap();
    assert_eq!(negative.clamped_grace_hours(), MIN_GRACE_PERIOD_HOURS);

    let too_large: RotateSigningKeyRequest = serde_json::from_str(r#"{"gracePeriodHours":9999}"#).unwrap();
    assert_eq!(too_large.clamped_grace_hours(), MAX_GRACE_PERIOD_HOURS);
  }

  #[tokio::test]
  async fn signing_key_dto_redacts_private_material_and_formats_directory_url() {
    let state = lazy_test_state("https://monitor.ferricheck.example/");
    let directory_url = project_directory_url(&state, "acme", "checkout");
    assert_eq!(
      directory_url,
      "https://monitor.ferricheck.example/orgs/acme/projects/checkout/.well-known/http-message-signatures-directory"
    );

    let (signer_cfg, public_jwk) = BotAuthSignerConfig::generate(&directory_url, Vec::new());
    let now = Utc::now();
    let row = SigningKeyRow {
      id: Uuid::now_v7(),
      key_id: public_jwk.kid.clone(),
      algorithm: SIGNATURE_ALG_ED25519.to_owned(),
      public_key_jwk: serde_json::to_value(&public_jwk).unwrap(),
      state: "active".to_owned(),
      created_at: now,
      expires_at: None,
      revoked_at: None,
    };

    let dto = row.into_dto(directory_url.clone()).unwrap();
    let json_text = serde_json::to_string(&dto).unwrap();
    let json_val: Value = serde_json::from_str(&json_text).unwrap();

    assert_eq!(json_val["keyId"], public_jwk.kid);
    assert_eq!(json_val["algorithm"], "ed25519");
    assert_eq!(json_val["state"], "active");
    assert_eq!(json_val["directoryUrl"], directory_url);
    assert_eq!(json_val["publicKeyJwk"]["kty"], "OKP");
    assert_eq!(json_val["publicKeyJwk"]["crv"], "Ed25519");
    assert!(json_val.get("privateKeyEncrypted").is_none());
    assert!(json_val.get("private_key_encrypted").is_none());
    assert!(json_val.get("privateKeySeedB64").is_none());
    assert!(!json_text.contains(&signer_cfg.private_key_seed_b64));
    assert!(!format!("{dto:?}").contains(&signer_cfg.private_key_seed_b64));

    let list = ProjectSigningKeys {
      directory_url: directory_url.clone(),
      items: vec![dto],
    };
    let list_json = serde_json::to_string(&list).unwrap();
    assert!(!list_json.contains(&signer_cfg.private_key_seed_b64));
  }

  #[tokio::test]
  async fn directory_response_from_persisted_keys_sets_headers_and_verifies() {
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let (active_cfg, active_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());
    let (_, retiring_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());
    let active_seed = decode_seed(&active_cfg.private_key_seed_b64).unwrap();

    // Mismatched seed vs JWK is rejected.
    assert!(KeyRing::for_directory(active_seed, retiring_jwk.clone(), now, Vec::new()).is_err());

    let ring = KeyRing::for_directory(
      active_seed,
      active_jwk.clone(),
      now,
      vec![(retiring_jwk.clone(), now, Some(now + chrono::TimeDelta::hours(24)))],
    )
    .unwrap();
    let rendered = render_directory(&ring, "monitor.ferricheck.example", now).unwrap();
    let response = rendered.into_response();

    let reconstructed = rendered_from_response(response).await;
    assert!(reconstructed.content_digest.starts_with("sha-256=:"));
    assert!(reconstructed.signature_input.contains(DIRECTORY_SIGNATURE_TAG));
    assert!(reconstructed.signature.starts_with("sig1=:"));

    let (doc, verified) =
      verify_directory_response(&reconstructed, "monitor.ferricheck.example", now.timestamp() + 5).unwrap();
    assert_eq!(doc.keys.len(), 2);
    assert_eq!(doc.keys[0], active_jwk);
    assert_eq!(doc.keys[1], retiring_jwk);
    assert_eq!(verified.key_id, active_jwk.kid);
    assert_eq!(verified.tag, DIRECTORY_SIGNATURE_TAG);
  }

  #[test]
  fn openapi_router_exposes_bot_auth_paths_without_bare_arrays_or_dangling_refs() {
    let (_, mut doc) = router().split_for_parts();
    crate::api::document::finish(&mut doc);
    let value = serde_json::to_value(&doc).unwrap();
    let paths = value["paths"].as_object().unwrap();

    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/rotate"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/{key_id}/revoke"));

    for (path, item) in paths {
      for (method, op) in item.as_object().unwrap() {
        let title = op["summary"].as_str().unwrap_or_default();
        assert!(!title.is_empty() && title.len() <= 60, "{method} {path}: {title}");
        for (code, resp) in op["responses"].as_object().into_iter().flatten() {
          assert_ne!(
            resp["content"]["application/json"]["schema"]["type"], "array",
            "{method} {path} {code} returned bare array"
          );
        }
      }
    }

    let schemas = value["components"]["schemas"].as_object().unwrap();
    for expected in [
      "ProjectSigningKey",
      "ProjectSigningKeys",
      "RotateSigningKeyRequest",
      "PublicJwk",
      "SigningKeyState",
    ] {
      assert!(schemas.contains_key(expected), "missing OpenAPI schema {expected}");
    }
  }

  #[sqlx::test(migrator = "crate::MIGRATOR")]
  async fn persisted_directory_lifecycle_handles_rotation_expiration_revocation_and_404(pool: sqlx::PgPool) {
    let state = test_state_with_pool(pool.clone(), "https://monitor.ferricheck.example");
    let app = public_router().with_state(state.clone());

    let org_id = Uuid::now_v7();
    sqlx::query("INSERT INTO organizations (id, slug, name) VALUES ($1, 'acme', 'Acme')")
      .bind(org_id)
      .execute(&pool)
      .await
      .unwrap();
    let project_id: Uuid =
      sqlx::query_scalar("INSERT INTO projects (org_id, slug, name) VALUES ($1, 'web', 'Web') RETURNING id")
        .bind(org_id)
        .fetch_one(&pool)
        .await
        .unwrap();

    // Missing org, missing project, and project with no keys all return identical 404.
    for uri in [
      "/orgs/no-such-org/projects/web/.well-known/http-message-signatures-directory",
      "/orgs/acme/projects/no-such-project/.well-known/http-message-signatures-directory",
      "/orgs/acme/projects/web/.well-known/http-message-signatures-directory",
    ] {
      let resp = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
      assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
    }

    // Seed three keys: 1 active, 1 retiring (valid), 1 retiring (expired), 1 revoked.
    let (active_cfg, active_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());
    let (retiring_cfg, retiring_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());
    let (expired_cfg, expired_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());
    let (revoked_cfg, revoked_jwk) = BotAuthSignerConfig::generate("https://monitor.ferricheck.example", Vec::new());

    let active_seed = decode_seed(&active_cfg.private_key_seed_b64).unwrap();
    let active_enc = state
      .keys
      .seal(org_id, SIGNING_KEY_PURPOSE, &active_seed)
      .await
      .unwrap();
    assert!(!active_enc.windows(32).any(|w| w == active_seed));

    for (cfg, jwk, key_state, expires_offset_hours, revoked_now) in [
      (&active_cfg, &active_jwk, "active", None, false),
      (&retiring_cfg, &retiring_jwk, "retiring", Some(24_i64), false),
      (&expired_cfg, &expired_jwk, "retiring", Some(-1_i64), false),
      (&revoked_cfg, &revoked_jwk, "revoked", None, true),
    ] {
      let seed = decode_seed(&cfg.private_key_seed_b64).unwrap();
      let enc = state.keys.seal(org_id, SIGNING_KEY_PURPOSE, &seed).await.unwrap();
      let expires_at = expires_offset_hours.map(|h| Utc::now() + chrono::TimeDelta::hours(h));
      let revoked_at = revoked_now.then(Utc::now);
      sqlx::query(
        "INSERT INTO project_signing_keys
           (org_id, project_id, key_id, algorithm, public_key_jwk, private_key_encrypted, state, expires_at, revoked_at)
         VALUES ($1, $2, $3, 'ed25519', $4, $5, $6, $7, $8)",
      )
      .bind(org_id)
      .bind(project_id)
      .bind(&jwk.kid)
      .bind(serde_json::to_value(jwk).unwrap())
      .bind(enc)
      .bind(key_state)
      .bind(expires_at)
      .bind(revoked_at)
      .execute(&pool)
      .await
      .unwrap();
    }

    // Fetch public directory by slug AND by UUID — both publish only active + non-expired retiring.
    for uri in [
      "/orgs/acme/projects/web/.well-known/http-message-signatures-directory".to_owned(),
      format!("/orgs/{org_id}/projects/{project_id}/.well-known/http-message-signatures-directory"),
    ] {
      let resp = app
        .clone()
        .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
      let rendered = rendered_from_response(resp).await;
      let (doc, verified) =
        verify_directory_response(&rendered, "monitor.ferricheck.example", Utc::now().timestamp()).unwrap();
      assert_eq!(
        doc.keys.len(),
        2,
        "only active + non-expired retiring should be published"
      );
      assert_eq!(doc.keys[0].kid, active_jwk.kid);
      assert_eq!(doc.keys[1].kid, retiring_jwk.kid);
      assert_eq!(verified.key_id, active_jwk.kid);
      assert_eq!(verified.tag, DIRECTORY_SIGNATURE_TAG);
    }

    // Revoking the active key immediately makes the public directory return 404.
    sqlx::query("UPDATE project_signing_keys SET state = 'revoked', revoked_at = now() WHERE key_id = $1")
      .bind(&active_jwk.kid)
      .execute(&pool)
      .await
      .unwrap();

    let resp = app
      .oneshot(
        Request::get("/orgs/acme/projects/web/.well-known/http-message-signatures-directory")
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
  }

  #[sqlx::test(migrator = "crate::MIGRATOR")]
  async fn authenticated_rotation_listing_revocation_and_directory_e2e(pool: sqlx::PgPool) {
    let state = test_state_with_pool(pool.clone(), "https://monitor.ferricheck.example");
    let (api_router, _) = router().split_for_parts();
    let app = Router::new()
      .merge(api_router)
      .merge(public_router())
      .with_state(state.clone());
    let nested_app = Router::new()
      .nest("/api/v1/orgs/{org}/projects/{project}", project_router())
      .merge(public_router())
      .with_state(state.clone());

    let org_id = Uuid::now_v7();
    sqlx::query("INSERT INTO organizations (id, slug, name) VALUES ($1, 'acme', 'Acme')")
      .bind(org_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO projects (org_id, slug, name) VALUES ($1, 'web', 'Web')")
      .bind(org_id)
      .execute(&pool)
      .await
      .unwrap();

    let admin_token = crate::crypto::new_token(crate::auth::API_KEY_PREFIX);
    sqlx::query(
      "INSERT INTO api_keys (org_id, name, prefix, token_hash, role) VALUES ($1, 'Admin key', $2, $3, 'admin')",
    )
    .bind(org_id)
    .bind(&admin_token[..12])
    .bind(crate::crypto::hash_token(&admin_token))
    .execute(&pool)
    .await
    .unwrap();

    let viewer_token = crate::crypto::new_token(crate::auth::API_KEY_PREFIX);
    sqlx::query(
      "INSERT INTO api_keys (org_id, name, prefix, token_hash, role) VALUES ($1, 'Viewer key', $2, $3, 'viewer')",
    )
    .bind(org_id)
    .bind(&viewer_token[..12])
    .bind(crate::crypto::hash_token(&viewer_token))
    .execute(&pool)
    .await
    .unwrap();

    let auth_header = format!("Bearer {admin_token}");
    let viewer_header = format!("Bearer {viewer_token}");

    // Viewer cannot rotate keys (403 Forbidden).
    let resp = app
      .clone()
      .oneshot(
        Request::post("/api/v1/orgs/acme/projects/web/bot-auth/keys/rotate")
          .header("authorization", &viewer_header)
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 1. Rotate with no body (default 24h grace) via OpenApiRouter -> 201 Created.
    let resp = app
      .clone()
      .oneshot(
        Request::post("/api/v1/orgs/acme/projects/web/bot-auth/keys/rotate")
          .header("authorization", &auth_header)
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let key1: ProjectSigningKey = serde_json::from_slice(&body).unwrap();
    assert_eq!(key1.state, SigningKeyState::Active);
    assert_eq!(key1.algorithm, "ed25519");
    assert_eq!(
      key1.directory_url,
      "https://monitor.ferricheck.example/orgs/acme/projects/web/.well-known/http-message-signatures-directory"
    );

    // 2. Rotate again via nested `project_router()` with gracePeriodHours=48 -> key1 becomes retiring, key2 active.
    let resp = nested_app
      .clone()
      .oneshot(
        Request::post("/api/v1/orgs/acme/projects/web/bot-auth/keys/rotate")
          .header("authorization", &auth_header)
          .header("content-type", "application/json")
          .body(Body::from(r#"{"gracePeriodHours":48}"#))
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let key2: ProjectSigningKey = serde_json::from_slice(&body).unwrap();
    assert_eq!(key2.state, SigningKeyState::Active);
    assert_ne!(key1.key_id, key2.key_id);

    // 3. List keys -> returns both keys with no private key fields.
    let resp = nested_app
      .clone()
      .oneshot(
        Request::get("/api/v1/orgs/acme/projects/web/bot-auth/keys")
          .header("authorization", &auth_header)
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list_bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let list_text = String::from_utf8(list_bytes.to_vec()).unwrap();
    assert!(!list_text.contains("privateKeyEncrypted"));
    assert!(!list_text.contains("private_key_encrypted"));
    let list: ProjectSigningKeys = serde_json::from_str(&list_text).unwrap();
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[0].key_id, key2.key_id);
    assert_eq!(list.items[0].state, SigningKeyState::Active);
    assert_eq!(list.items[1].key_id, key1.key_id);
    assert_eq!(list.items[1].state, SigningKeyState::Retiring);
    assert!(list.items[1].expires_at.is_some());

    // 4. Public directory publishes BOTH active (key2) and retiring (key1), self-signed by key2.
    let resp = app
      .clone()
      .oneshot(
        Request::get("/orgs/acme/projects/web/.well-known/http-message-signatures-directory")
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    let rendered = rendered_from_response(resp).await;
    let (doc, verified) =
      verify_directory_response(&rendered, "monitor.ferricheck.example", Utc::now().timestamp()).unwrap();
    assert_eq!(doc.keys.len(), 2);
    assert_eq!(verified.key_id, key2.key_id);

    // 5. Revoke key1 via nested `project_router()` -> immediately excluded from public directory.
    let resp = nested_app
      .clone()
      .oneshot(
        Request::post(format!(
          "/api/v1/orgs/acme/projects/web/bot-auth/keys/{}/revoke",
          key1.key_id
        ))
        .header("authorization", &auth_header)
        .body(Body::empty())
        .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let revoked_body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let revoked: ProjectSigningKey = serde_json::from_slice(&revoked_body).unwrap();
    assert_eq!(revoked.state, SigningKeyState::Revoked);
    assert!(revoked.revoked_at.is_some());

    let resp = app
      .oneshot(
        Request::get("/orgs/acme/projects/web/.well-known/http-message-signatures-directory")
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .unwrap();
    let rendered = rendered_from_response(resp).await;
    let (doc, verified) =
      verify_directory_response(&rendered, "monitor.ferricheck.example", Utc::now().timestamp()).unwrap();
    assert_eq!(doc.keys.len(), 1);
    assert_eq!(doc.keys[0].kid, key2.key_id);
    assert_eq!(verified.key_id, key2.key_id);
  }
}
