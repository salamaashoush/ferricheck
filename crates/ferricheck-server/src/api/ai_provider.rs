//! Per-organization BYOK AI provider configuration (Anthropic, `OpenAI`-compatible,
//! Amazon Bedrock). Credentials are write-only, envelope-encrypted under the
//! organization's data key (`Purpose::AiProvider`), and any custom base URL is
//! always routed through [`crate::egress::Egress`].

use std::time::Instant;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::OrgAction;
use crate::ai::messages::Provider;
use crate::ai::{
  AiAuthMode, DEFAULT_BEDROCK_REGION, OrgAiCredentials, canonicalize_base_url, credential_hint, default_models_for,
  validate_aws_region, validate_base_url_with_policy, validate_model,
};
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::Json;
use crate::limiter::{self, Quota};
use crate::state::AppState;

const TEST_QUOTA: Quota = Quota::per_minute("ai_provider_test", 10);

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_ai_provider, put_ai_provider, delete_ai_provider))
    .routes(routes!(test_ai_provider))
}

/// Where an organization's active AI configuration comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AiProviderSource {
  Organization,
  Server,
  None,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgAiProvider {
  pub source: AiProviderSource,
  pub provider: Option<Provider>,
  pub auth_mode: Option<AiAuthMode>,
  pub model: Option<String>,
  pub agent_model: Option<String>,
  pub triage_model: Option<String>,
  pub base_url: Option<String>,
  pub aws_region: Option<String>,
  pub has_credentials: bool,
  pub credential_hint: Option<String>,
  pub updated_at: Option<DateTime<Utc>>,
  pub server_provider: Option<Provider>,
  pub server_model: Option<String>,
  pub allow_private_egress: bool,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgAiProviderInput {
  pub provider: Provider,
  pub auth_mode: Option<AiAuthMode>,
  pub model: Option<String>,
  pub agent_model: Option<String>,
  pub triage_model: Option<String>,
  pub base_url: Option<String>,
  pub aws_region: Option<String>,
  /// API key (Anthropic / `OpenAI`-compatible) or Bedrock Bearer token.
  /// Omit when updating non-secret fields on the same provider, auth mode,
  /// and endpoint URL to keep stored credentials.
  pub api_key: Option<String>,
  /// AWS IAM access key ID for Bedrock `SigV4`.
  pub access_key_id: Option<String>,
  /// AWS IAM secret access key for Bedrock `SigV4`.
  pub secret_access_key: Option<String>,
  /// Optional AWS STS session token for Bedrock `SigV4`.
  pub session_token: Option<String>,
}

impl std::fmt::Debug for OrgAiProviderInput {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("OrgAiProviderInput")
      .field("provider", &self.provider)
      .field("auth_mode", &self.auth_mode)
      .field("model", &self.model)
      .field("agent_model", &self.agent_model)
      .field("triage_model", &self.triage_model)
      .field("base_url", &self.base_url)
      .field("aws_region", &self.aws_region)
      .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
      .field("access_key_id", &self.access_key_id.as_ref().map(|_| "[redacted]"))
      .field(
        "secret_access_key",
        &self.secret_access_key.as_ref().map(|_| "[redacted]"),
      )
      .field("session_token", &self.session_token.as_ref().map(|_| "[redacted]"))
      .finish()
  }
}

#[derive(Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgAiProviderTestInput {
  pub provider: Option<Provider>,
  pub auth_mode: Option<AiAuthMode>,
  pub model: Option<String>,
  pub base_url: Option<String>,
  pub aws_region: Option<String>,
  pub api_key: Option<String>,
  pub access_key_id: Option<String>,
  pub secret_access_key: Option<String>,
  pub session_token: Option<String>,
}

impl std::fmt::Debug for OrgAiProviderTestInput {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("OrgAiProviderTestInput")
      .field("provider", &self.provider)
      .field("auth_mode", &self.auth_mode)
      .field("model", &self.model)
      .field("base_url", &self.base_url)
      .field("aws_region", &self.aws_region)
      .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
      .field("access_key_id", &self.access_key_id.as_ref().map(|_| "[redacted]"))
      .field(
        "secret_access_key",
        &self.secret_access_key.as_ref().map(|_| "[redacted]"),
      )
      .field("session_token", &self.session_token.as_ref().map(|_| "[redacted]"))
      .finish()
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderTestResult {
  pub ok: bool,
  pub provider: Provider,
  pub model: String,
  pub latency_ms: u64,
  pub error: Option<String>,
}

#[derive(sqlx::FromRow)]
struct StoredRow {
  provider: String,
  auth_mode: String,
  model: Option<String>,
  agent_model: Option<String>,
  triage_model: Option<String>,
  base_url: Option<String>,
  aws_region: Option<String>,
  credentials_encrypted: Option<Vec<u8>>,
  credential_hint: Option<String>,
  updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct LegacyRow {
  #[sqlx(rename = "anthropic_key")]
  sealed: Option<Vec<u8>>,
  #[sqlx(rename = "anthropic_key_hint")]
  hint: Option<String>,
  #[sqlx(rename = "anthropic_key_set_at")]
  set_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct TxConfigRow {
  provider: String,
  auth_mode: String,
  base_url: Option<String>,
  credentials_encrypted: Option<Vec<u8>>,
  credential_hint: Option<String>,
}

async fn load_stored_row(db: &sqlx::PgPool, org: uuid::Uuid) -> sqlx::Result<Option<StoredRow>> {
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  sqlx::query_as::<_, StoredRow>(
    "SELECT provider, auth_mode, model, agent_model, triage_model, base_url, aws_region,
            credentials_encrypted, credential_hint, updated_at
     FROM org_ai_config WHERE org_id = $1",
  )
  .bind(org)
  .fetch_optional(db)
  .await
}

async fn load_legacy_row(db: &sqlx::PgPool, org: uuid::Uuid) -> sqlx::Result<Option<LegacyRow>> {
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  sqlx::query_as::<_, LegacyRow>(
    "SELECT anthropic_key, anthropic_key_hint, anthropic_key_set_at FROM organizations WHERE id = $1",
  )
  .bind(org)
  .fetch_optional(db)
  .await
}

async fn load(state: &AppState, org: uuid::Uuid) -> ApiResult<OrgAiProvider> {
  let server_provider = state.ai.server_provider();
  let server_model = state.ai.server_model().map(str::to_owned);
  let allow_private_egress = state.config.allow_private_egress;

  if let Some(row) = load_stored_row(&state.db, org).await? {
    let provider = Provider::parse(&row.provider)
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config provider: {}", row.provider))?;
    let auth_mode = AiAuthMode::parse(&row.auth_mode)
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config auth_mode: {}", row.auth_mode))?;
    return Ok(OrgAiProvider {
      source: AiProviderSource::Organization,
      provider: Some(provider),
      auth_mode: Some(auth_mode),
      model: row.model,
      agent_model: row.agent_model,
      triage_model: row.triage_model,
      base_url: row.base_url,
      aws_region: row.aws_region,
      has_credentials: row.credentials_encrypted.is_some(),
      credential_hint: row.credential_hint,
      updated_at: Some(row.updated_at),
      server_provider,
      server_model,
      allow_private_egress,
    });
  }

  if let Some(legacy) = load_legacy_row(&state.db, org).await?
    && legacy.sealed.is_some()
  {
    return Ok(OrgAiProvider {
      source: AiProviderSource::Organization,
      provider: Some(Provider::Anthropic),
      auth_mode: Some(AiAuthMode::ApiKey),
      model: None,
      agent_model: None,
      triage_model: None,
      base_url: None,
      aws_region: None,
      has_credentials: true,
      credential_hint: legacy.hint,
      updated_at: legacy.set_at,
      server_provider,
      server_model,
      allow_private_egress,
    });
  }

  let source = if server_provider.is_some() {
    AiProviderSource::Server
  } else {
    AiProviderSource::None
  };
  Ok(OrgAiProvider {
    source,
    provider: server_provider,
    auth_mode: None,
    model: None,
    agent_model: None,
    triage_model: None,
    base_url: None,
    aws_region: None,
    has_credentials: false,
    credential_hint: None,
    updated_at: None,
    server_provider,
    server_model,
    allow_private_egress,
  })
}

fn non_empty_opt(raw: Option<&str>) -> Option<&str> {
  raw.filter(|value| !value.is_empty())
}

fn validate_secret(field: &str, raw: &str, max_len: usize) -> ApiResult<String> {
  if raw.is_empty() || raw.len() > max_len {
    return Err(ApiError::invalid(
      field,
      format!("must be between 1 and {max_len} characters"),
    ));
  }
  if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
    return Err(ApiError::invalid(
      field,
      "must not contain whitespace or control characters",
    ));
  }
  Ok(raw.to_owned())
}

fn validate_optional_model(field: &str, raw: Option<&str>) -> ApiResult<Option<String>> {
  let Some(value) = non_empty_opt(raw) else {
    return Ok(None);
  };
  validate_model(value)
    .map(Some)
    .map_err(|err| ApiError::invalid(field, err))
}

fn parse_inline_credentials(
  auth_mode: AiAuthMode,
  api_key: Option<&str>,
  access_key_id: Option<&str>,
  secret_access_key: Option<&str>,
  session_token: Option<&str>,
) -> ApiResult<Option<OrgAiCredentials>> {
  let api_key = api_key.map(str::trim).filter(|s| !s.is_empty());
  let access_key_id = access_key_id.map(str::trim).filter(|s| !s.is_empty());
  let secret_access_key = secret_access_key.map(str::trim).filter(|s| !s.is_empty());
  let session_token = session_token.map(str::trim).filter(|s| !s.is_empty());

  match auth_mode {
    AiAuthMode::None => Ok(None),
    AiAuthMode::ApiKey => match api_key {
      Some(key) => Ok(Some(OrgAiCredentials {
        api_key: Some(validate_secret("apiKey", key, 512)?),
        ..Default::default()
      })),
      None => Ok(None),
    },
    AiAuthMode::Bearer => match api_key {
      Some(token) => Ok(Some(OrgAiCredentials {
        api_key: Some(validate_secret("apiKey", token, 2048)?),
        ..Default::default()
      })),
      None => Ok(None),
    },
    AiAuthMode::Sigv4 => {
      if access_key_id.is_none() && secret_access_key.is_none() && session_token.is_none() {
        return Ok(None);
      }
      let access_key_id =
        access_key_id.ok_or_else(|| ApiError::invalid("accessKeyId", "AWS access key ID is required for SigV4"))?;
      let secret_access_key = secret_access_key
        .ok_or_else(|| ApiError::invalid("secretAccessKey", "AWS secret access key is required for SigV4"))?;
      let access_key_id = validate_secret("accessKeyId", access_key_id, 128)?;
      let secret_access_key = validate_secret("secretAccessKey", secret_access_key, 512)?;
      let session_token = match session_token {
        Some(token) => Some(validate_secret("sessionToken", token, 4096)?),
        None => None,
      };
      Ok(Some(OrgAiCredentials {
        api_key: None,
        access_key_id: Some(access_key_id),
        secret_access_key: Some(secret_access_key),
        session_token,
      }))
    },
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredentialDecision {
  Clear,
  Replace,
  Preserve,
}

struct ExistingCredentials<'a> {
  provider: Provider,
  auth_mode: AiAuthMode,
  base_url: Option<&'a str>,
  has_credentials: bool,
}

/// Guards against reusing write-only credentials across a provider, auth-mode,
/// or endpoint URL change: preserving stored credentials is only allowed when
/// `provider`, `auth_mode`, and canonicalized `base_url` all remain unchanged.
fn decide_credentials(
  target_provider: Provider,
  target_auth_mode: AiAuthMode,
  target_base_url: Option<&str>,
  has_fresh_credentials: bool,
  existing: Option<ExistingCredentials<'_>>,
) -> ApiResult<CredentialDecision> {
  if target_auth_mode == AiAuthMode::None {
    return Ok(CredentialDecision::Clear);
  }
  if has_fresh_credentials {
    return Ok(CredentialDecision::Replace);
  }
  let field = match target_auth_mode {
    AiAuthMode::Sigv4 => "accessKeyId",
    AiAuthMode::ApiKey | AiAuthMode::Bearer | AiAuthMode::None => "apiKey",
  };
  if let Some(existing) = existing
    && existing.has_credentials
    && existing.provider == target_provider
    && existing.auth_mode == target_auth_mode
  {
    if existing.base_url == target_base_url {
      return Ok(CredentialDecision::Preserve);
    }
    return Err(ApiError::invalid(
      field,
      "fresh credentials are required when changing the endpoint URL",
    ));
  }
  Err(ApiError::invalid(
    field,
    "fresh credentials are required when configuring or switching provider, auth mode, or endpoint URL",
  ))
}

fn validate_provider_fields(
  provider: Provider,
  auth_mode: AiAuthMode,
  base_url: Option<&str>,
  aws_region: Option<&str>,
  egress_policy: &crate::egress::EgressPolicy,
) -> ApiResult<(Option<String>, Option<String>)> {
  if !auth_mode.valid_for(provider) {
    return Err(ApiError::invalid(
      "authMode",
      format!(
        "auth mode '{}' is not supported for provider '{}'",
        auth_mode.as_str(),
        provider.as_str()
      ),
    ));
  }

  let validated_region = match provider {
    Provider::Bedrock => match non_empty_opt(aws_region.map(str::trim)) {
      Some(region) => Some(validate_aws_region(region).map_err(|err| ApiError::invalid("awsRegion", err))?),
      None => Some(DEFAULT_BEDROCK_REGION.to_owned()),
    },
    Provider::Anthropic | Provider::OpenAi => None,
  };

  let validated_base_url = match non_empty_opt(base_url) {
    Some(raw) => {
      let parsed =
        validate_base_url_with_policy(raw, egress_policy).map_err(|err| ApiError::invalid("baseUrl", err))?;
      canonicalize_base_url(provider, &parsed, validated_region.as_deref())
    },
    None => None,
  };

  if provider == Provider::OpenAi && auth_mode == AiAuthMode::None && validated_base_url.is_none() {
    return Err(ApiError::invalid(
      "baseUrl",
      "a custom base URL is required when OpenAI-compatible authentication is disabled",
    ));
  }

  Ok((validated_base_url, validated_region))
}

/// Get the organization's AI provider configuration.
///
/// Returns whether the organization uses its own provider, falls back to the
/// server provider, or has no AI configured. Never returns plaintext secrets.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/ai-provider", tag = "organizations",
  params(("org" = String, Path)), responses((status = 200, body = OrgAiProvider)))]
async fn get_ai_provider(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<OrgAiProvider>> {
  access.require(OrgAction::BillingManage)?;
  Ok(Json(load(&state, access.org_id).await?))
}

async fn prepare_sealed_credentials(
  state: &AppState,
  org: uuid::Uuid,
  auth_mode: AiAuthMode,
  decision: CredentialDecision,
  inline_creds: Option<&OrgAiCredentials>,
  existing_stored: Option<&StoredRow>,
  existing_legacy: Option<&LegacyRow>,
) -> ApiResult<Option<(Vec<u8>, Option<String>)>> {
  match decision {
    CredentialDecision::Clear => Ok(None),
    CredentialDecision::Replace => {
      let creds = inline_creds.ok_or_else(|| anyhow::anyhow!("missing validated inline credentials"))?;
      let sealed = state.keys.seal_json(org, Purpose::AiProvider, creds).await?;
      let hint = credential_hint(auth_mode, creds);
      Ok(Some((sealed, hint)))
    },
    CredentialDecision::Preserve => {
      if let Some(row) = existing_stored {
        let sealed = row
          .credentials_encrypted
          .clone()
          .ok_or_else(|| anyhow::anyhow!("existing org_ai_config is missing credentials"))?;
        Ok(Some((sealed, row.credential_hint.clone())))
      } else if let Some(legacy_sealed) = existing_legacy.and_then(|l| l.sealed.as_ref()) {
        let key = String::from_utf8(state.keys.open(org, Purpose::AnthropicKey, legacy_sealed).await?)
          .map_err(|_| anyhow::anyhow!("legacy Anthropic key is not UTF-8"))?;
        let migrated = OrgAiCredentials {
          api_key: Some(key),
          ..Default::default()
        };
        let hint = credential_hint(AiAuthMode::ApiKey, &migrated);
        let sealed = state.keys.seal_json(org, Purpose::AiProvider, &migrated).await?;
        Ok(Some((sealed, hint)))
      } else {
        Err(ApiError::invalid(
          "apiKey",
          "fresh credentials are required when configuring a provider",
        ))
      }
    },
  }
}

fn resolve_tx_credentials(
  cfg: &ValidatedPut,
  decision: CredentialDecision,
  prepared_creds: Option<(Vec<u8>, Option<String>)>,
  current_in_tx: Option<TxConfigRow>,
  legacy_set: bool,
) -> ApiResult<(Option<Vec<u8>>, Option<String>)> {
  let field = match cfg.auth_mode {
    AiAuthMode::Sigv4 => "accessKeyId",
    AiAuthMode::ApiKey | AiAuthMode::Bearer | AiAuthMode::None => "apiKey",
  };
  match decision {
    CredentialDecision::Clear => Ok((None, None)),
    CredentialDecision::Replace => match prepared_creds {
      Some((bytes, hint)) => Ok((Some(bytes), hint)),
      None => Err(ApiError::Internal(anyhow::anyhow!("sealed credentials missing"))),
    },
    CredentialDecision::Preserve => {
      if let Some(cur) = current_in_tx {
        if cur.provider != cfg.provider.as_str() || cur.auth_mode != cfg.auth_mode.as_str() {
          return Err(ApiError::invalid(
            field,
            "fresh credentials are required when switching provider or auth mode",
          ));
        }
        if cur.base_url.as_deref() != cfg.base_url.as_deref() {
          return Err(ApiError::invalid(
            field,
            "fresh credentials are required when changing the endpoint URL",
          ));
        }
        let bytes = cur
          .credentials_encrypted
          .ok_or_else(|| ApiError::invalid(field, "fresh credentials are required when no credentials are stored"))?;
        Ok((Some(bytes), cur.credential_hint))
      } else if legacy_set && cfg.provider == Provider::Anthropic && cfg.auth_mode == AiAuthMode::ApiKey {
        if cfg.base_url.is_some() {
          return Err(ApiError::invalid(
            field,
            "fresh credentials are required when changing the endpoint URL",
          ));
        }
        match prepared_creds {
          Some((bytes, hint)) => Ok((Some(bytes), hint)),
          None => Err(ApiError::invalid(field, "fresh credentials are required")),
        }
      } else {
        Err(ApiError::invalid(
          field,
          "fresh credentials are required when configuring a provider",
        ))
      }
    },
  }
}

struct ValidatedPut {
  provider: Provider,
  auth_mode: AiAuthMode,
  model: Option<String>,
  agent_model: Option<String>,
  triage_model: Option<String>,
  base_url: Option<String>,
  aws_region: Option<String>,
}

async fn save_org_ai_config(
  state: &AppState,
  access: &OrgAccess,
  cfg: &ValidatedPut,
  decision: CredentialDecision,
  prepared_creds: Option<(Vec<u8>, Option<String>)>,
) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  // Serialize concurrent updates to this organization's AI config.
  let legacy_set = sqlx::query_scalar!(
    r#"SELECT anthropic_key IS NOT NULL AS "set!" FROM organizations WHERE id = $1 FOR UPDATE"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let current_in_tx = sqlx::query_as::<_, TxConfigRow>(
    "SELECT provider, auth_mode, base_url, credentials_encrypted, credential_hint
     FROM org_ai_config WHERE org_id = $1 FOR UPDATE",
  )
  .bind(access.org_id)
  .fetch_optional(&mut *tx)
  .await?;

  let replaced = current_in_tx.is_some() || legacy_set;
  let (sealed_bytes, hint) = resolve_tx_credentials(cfg, decision, prepared_creds, current_in_tx, legacy_set)?;

  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  sqlx::query(
    "INSERT INTO org_ai_config (
       org_id, provider, auth_mode, model, agent_model, triage_model,
       base_url, aws_region, credentials_encrypted, credential_hint, updated_at
     )
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())
     ON CONFLICT (org_id) DO UPDATE SET
       provider = EXCLUDED.provider,
       auth_mode = EXCLUDED.auth_mode,
       model = EXCLUDED.model,
       agent_model = EXCLUDED.agent_model,
       triage_model = EXCLUDED.triage_model,
       base_url = EXCLUDED.base_url,
       aws_region = EXCLUDED.aws_region,
       credentials_encrypted = EXCLUDED.credentials_encrypted,
       credential_hint = EXCLUDED.credential_hint,
       updated_at = now()",
  )
  .bind(access.org_id)
  .bind(cfg.provider.as_str())
  .bind(cfg.auth_mode.as_str())
  .bind(&cfg.model)
  .bind(&cfg.agent_model)
  .bind(&cfg.triage_model)
  .bind(&cfg.base_url)
  .bind(&cfg.aws_region)
  .bind(&sealed_bytes)
  .bind(&hint)
  .execute(&mut *tx)
  .await?;

  // Clear legacy `organizations.anthropic_key*` atomically in the same transaction.
  if legacy_set {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    sqlx::query(
      "UPDATE organizations SET anthropic_key = NULL, anthropic_key_hint = NULL, anthropic_key_set_at = NULL
       WHERE id = $1",
    )
    .bind(access.org_id)
    .execute(&mut *tx)
    .await?;
  }

  audit::record(
    &mut *tx,
    access,
    "organization.ai_provider_set",
    &access.slug,
    json!({
      "provider": cfg.provider,
      "authMode": cfg.auth_mode,
      "model": cfg.model,
      "agentModel": cfg.agent_model,
      "triageModel": cfg.triage_model,
      "baseUrl": cfg.base_url,
      "awsRegion": cfg.aws_region,
      "hint": hint,
      "replaced": replaced,
    }),
  )
  .await?;
  publish(&mut *tx, access.org_id, None, EventKind::BillingUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(())
}

/// Configure the organization's AI provider.
///
/// Stores per-organization BYOK AI credentials encrypted under the
/// organization's data key. Switching provider, authentication mode, or custom
/// endpoint URL requires fresh credentials; omitting credentials when keeping
/// the same provider, authentication mode, and endpoint URL preserves existing
/// credentials.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/ai-provider", tag = "organizations",
  params(("org" = String, Path)), request_body = OrgAiProviderInput, responses((status = 200, body = OrgAiProvider)))]
async fn put_ai_provider(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<OrgAiProviderInput>,
) -> ApiResult<Json<OrgAiProvider>> {
  access.require(OrgAction::BillingManage)?;
  let auth_mode = input
    .auth_mode
    .unwrap_or_else(|| AiAuthMode::default_for(input.provider));
  let (base_url, aws_region) = validate_provider_fields(
    input.provider,
    auth_mode,
    input.base_url.as_deref(),
    input.aws_region.as_deref(),
    state.egress.policy(),
  )?;
  let cfg = ValidatedPut {
    provider: input.provider,
    auth_mode,
    model: validate_optional_model("model", input.model.as_deref())?,
    agent_model: validate_optional_model("agentModel", input.agent_model.as_deref())?,
    triage_model: validate_optional_model("triageModel", input.triage_model.as_deref())?,
    base_url,
    aws_region,
  };
  let inline_creds = parse_inline_credentials(
    auth_mode,
    input.api_key.as_deref(),
    input.access_key_id.as_deref(),
    input.secret_access_key.as_deref(),
    input.session_token.as_deref(),
  )?;

  let existing_stored = load_stored_row(&state.db, access.org_id).await?;
  let existing_legacy = if existing_stored.is_none() {
    load_legacy_row(&state.db, access.org_id).await?
  } else {
    None
  };
  let existing_meta = if let Some(ref row) = existing_stored {
    let existing_provider = Provider::parse(&row.provider)
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config provider: {}", row.provider))?;
    let existing_mode = AiAuthMode::parse(&row.auth_mode)
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config auth_mode: {}", row.auth_mode))?;
    Some(ExistingCredentials {
      provider: existing_provider,
      auth_mode: existing_mode,
      base_url: row.base_url.as_deref(),
      has_credentials: row.credentials_encrypted.is_some(),
    })
  } else if existing_legacy.as_ref().is_some_and(|l| l.sealed.is_some()) {
    Some(ExistingCredentials {
      provider: Provider::Anthropic,
      auth_mode: AiAuthMode::ApiKey,
      base_url: None,
      has_credentials: true,
    })
  } else {
    None
  };

  let decision = decide_credentials(
    cfg.provider,
    auth_mode,
    cfg.base_url.as_deref(),
    inline_creds.is_some(),
    existing_meta,
  )?;
  let prepared_creds = prepare_sealed_credentials(
    &state,
    access.org_id,
    auth_mode,
    decision,
    inline_creds.as_ref(),
    existing_stored.as_ref(),
    existing_legacy.as_ref(),
  )
  .await?;
  save_org_ai_config(&state, &access, &cfg, decision, prepared_creds).await?;
  Ok(Json(load(&state, access.org_id).await?))
}

/// Remove the organization's AI provider configuration.
///
/// Clears both the multi-provider configuration and any legacy Anthropic key
/// so the organization falls back to the server's AI provider (if configured).
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/ai-provider", tag = "organizations",
  params(("org" = String, Path)), responses((status = 204), (status = 404, description = "No AI provider is configured")))]
async fn delete_ai_provider(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(OrgAction::BillingManage)?;
  let mut tx = state.db.begin().await?;
  // Lock `organizations` before touching `org_ai_config` to match the lock
  // order of `save_org_ai_config` and `anthropic_key::put_key`.
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let legacy: Option<(bool, Option<String>)> =
    sqlx::query_as("SELECT anthropic_key IS NOT NULL, anthropic_key_hint FROM organizations WHERE id = $1 FOR UPDATE")
      .bind(access.org_id)
      .fetch_optional(&mut *tx)
      .await?;
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let removed_config: Option<(String, Option<String>)> =
    sqlx::query_as("DELETE FROM org_ai_config WHERE org_id = $1 RETURNING provider, credential_hint")
      .bind(access.org_id)
      .fetch_optional(&mut *tx)
      .await?;
  let removed_legacy = if let Some((true, hint)) = legacy {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    sqlx::query(
      "UPDATE organizations SET anthropic_key = NULL, anthropic_key_hint = NULL, anthropic_key_set_at = NULL
       WHERE id = $1",
    )
    .bind(access.org_id)
    .execute(&mut *tx)
    .await?;
    Some(hint)
  } else {
    None
  };

  if removed_config.is_none() && removed_legacy.is_none() {
    return Err(ApiError::NotFound("AI provider"));
  }
  let (provider, hint) = match removed_config {
    Some((provider, hint)) => (provider, hint),
    None => ("anthropic".to_owned(), removed_legacy.flatten()),
  };
  audit::record(
    &mut *tx,
    &access,
    "organization.ai_provider_removed",
    &access.slug,
    json!({ "provider": provider, "hint": hint }),
  )
  .await?;
  publish(&mut *tx, access.org_id, None, EventKind::BillingUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

struct ProbeTarget {
  provider: Provider,
  auth_mode: AiAuthMode,
  base_url: Option<String>,
  aws_region: Option<String>,
  model: Option<String>,
}

fn resolve_test_target(
  input: &OrgAiProviderTestInput,
  stored: Option<&StoredRow>,
  legacy: Option<&LegacyRow>,
  egress_policy: &crate::egress::EgressPolicy,
) -> ApiResult<ProbeTarget> {
  if let Some(provider) = input.provider {
    let auth_mode = input.auth_mode.unwrap_or_else(|| AiAuthMode::default_for(provider));
    let (base_url, aws_region) = validate_provider_fields(
      provider,
      auth_mode,
      input.base_url.as_deref(),
      input.aws_region.as_deref(),
      egress_policy,
    )?;
    let model = validate_optional_model("model", input.model.as_deref())?;
    return Ok(ProbeTarget {
      provider,
      auth_mode,
      base_url,
      aws_region,
      model,
    });
  }
  if let Some(row) = stored {
    let provider = Provider::parse(&row.provider)
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config provider: {}", row.provider))?;
    let auth_mode = input
      .auth_mode
      .or_else(|| AiAuthMode::parse(&row.auth_mode))
      .ok_or_else(|| anyhow::anyhow!("unknown org_ai_config auth_mode: {}", row.auth_mode))?;
    let base_url_input = input.base_url.as_deref().or(row.base_url.as_deref());
    let aws_region_input = input.aws_region.as_deref().or(row.aws_region.as_deref());
    let (base_url, aws_region) =
      validate_provider_fields(provider, auth_mode, base_url_input, aws_region_input, egress_policy)?;
    let model = match input.model.as_deref() {
      Some(raw) => validate_optional_model("model", Some(raw))?,
      None => row.model.clone(),
    };
    return Ok(ProbeTarget {
      provider,
      auth_mode,
      base_url,
      aws_region,
      model,
    });
  }
  if legacy.is_some_and(|l| l.sealed.is_some()) {
    let provider = Provider::Anthropic;
    let auth_mode = input.auth_mode.unwrap_or(AiAuthMode::ApiKey);
    let (base_url, aws_region) = validate_provider_fields(
      provider,
      auth_mode,
      input.base_url.as_deref(),
      input.aws_region.as_deref(),
      egress_policy,
    )?;
    let model = validate_optional_model("model", input.model.as_deref())?;
    return Ok(ProbeTarget {
      provider,
      auth_mode,
      base_url,
      aws_region,
      model,
    });
  }
  Err(ApiError::invalid(
    "provider",
    "select a provider or save an organization AI provider first",
  ))
}

async fn resolve_test_credentials(
  state: &AppState,
  org: uuid::Uuid,
  target: &ProbeTarget,
  input: &OrgAiProviderTestInput,
  stored: Option<&StoredRow>,
  legacy: Option<&LegacyRow>,
) -> ApiResult<Option<OrgAiCredentials>> {
  let inline_creds = parse_inline_credentials(
    target.auth_mode,
    input.api_key.as_deref(),
    input.access_key_id.as_deref(),
    input.secret_access_key.as_deref(),
    input.session_token.as_deref(),
  )?;
  if target.auth_mode == AiAuthMode::None {
    return Ok(None);
  }
  if let Some(creds) = inline_creds {
    return Ok(Some(creds));
  }
  if let Some(row) = stored
    && row.provider == target.provider.as_str()
    && row.auth_mode == target.auth_mode.as_str()
    && row.base_url.as_deref() == target.base_url.as_deref()
    && let Some(ref sealed) = row.credentials_encrypted
  {
    return Ok(Some(
      state
        .keys
        .open_json::<OrgAiCredentials>(org, Purpose::AiProvider, sealed)
        .await?,
    ));
  }
  if stored.is_none()
    && target.provider == Provider::Anthropic
    && target.auth_mode == AiAuthMode::ApiKey
    && target.base_url.is_none()
    && let Some(legacy_sealed) = legacy.and_then(|l| l.sealed.as_ref())
  {
    let key = String::from_utf8(state.keys.open(org, Purpose::AnthropicKey, legacy_sealed).await?)
      .map_err(|_| anyhow::anyhow!("legacy Anthropic key is not UTF-8"))?;
    return Ok(Some(OrgAiCredentials {
      api_key: Some(key),
      ..Default::default()
    }));
  }
  let field = match target.auth_mode {
    AiAuthMode::Sigv4 => "accessKeyId",
    AiAuthMode::ApiKey | AiAuthMode::Bearer | AiAuthMode::None => "apiKey",
  };
  let base_url_changed = stored.is_some_and(|row| {
    row.provider == target.provider.as_str()
      && row.auth_mode == target.auth_mode.as_str()
      && row.base_url.as_deref() != target.base_url.as_deref()
  }) || (stored.is_none()
    && legacy.is_some_and(|l| l.sealed.is_some())
    && target.provider == Provider::Anthropic
    && target.auth_mode == AiAuthMode::ApiKey
    && target.base_url.is_some());
  let message = if base_url_changed {
    "fresh credentials are required when testing a different endpoint URL"
  } else {
    "credentials are required to test a different provider, auth mode, or endpoint URL"
  };
  Err(ApiError::invalid(field, message))
}

/// Test connectivity to an AI provider configuration.
///
/// Runs a single-attempt (0 retries, 15s timeout) connectivity probe using
/// either inline credentials or stored organization credentials when the
/// provider, authentication mode, and endpoint URL all match. Rate-limited to
/// 10 requests per minute per organization and never writes to `ai_calls`.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/ai-provider/test", tag = "organizations",
  params(("org" = String, Path)), request_body = OrgAiProviderTestInput,
  responses((status = 200, body = AiProviderTestResult)))]
async fn test_ai_provider(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<OrgAiProviderTestInput>,
) -> ApiResult<Json<AiProviderTestResult>> {
  access.require(OrgAction::BillingManage)?;
  let decision = limiter::take(
    &state.db,
    &[(format!("ai_provider_test:{}", access.org_id), TEST_QUOTA)],
  )
  .await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }

  let stored = load_stored_row(&state.db, access.org_id).await?;
  let legacy = if stored.is_none() {
    load_legacy_row(&state.db, access.org_id).await?
  } else {
    None
  };

  let target = resolve_test_target(&input, stored.as_ref(), legacy.as_ref(), state.egress.policy())?;
  let creds =
    resolve_test_credentials(&state, access.org_id, &target, &input, stored.as_ref(), legacy.as_ref()).await?;

  let client = state.ai.build_org_client(
    target.provider,
    target.auth_mode,
    target.base_url.as_deref(),
    target.aws_region.as_deref(),
    creds.as_ref(),
  )?;
  let (probe_model, _, _) = default_models_for(
    target.provider,
    target.model.as_deref(),
    None,
    None,
    target.base_url.is_some(),
  );
  let started = Instant::now();
  let outcome = client.probe(&probe_model).await;
  let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

  let result = match outcome {
    Ok(reply) => AiProviderTestResult {
      ok: true,
      provider: target.provider,
      model: if reply.model.is_empty() {
        probe_model
      } else {
        reply.model
      },
      latency_ms,
      error: None,
    },
    Err(err) => AiProviderTestResult {
      ok: false,
      provider: target.provider,
      model: probe_model,
      latency_ms,
      error: Some(err.to_string()),
    },
  };
  Ok(Json(result))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn provider_switch_credential_guard_requires_fresh_credentials() {
    let existing = |provider, auth_mode, base_url| {
      Some(ExistingCredentials {
        provider,
        auth_mode,
        base_url,
        has_credentials: true,
      })
    };

    // Same provider + same auth mode + same base URL preserves stored credentials.
    assert_eq!(
      decide_credentials(
        Provider::OpenAi,
        AiAuthMode::ApiKey,
        None,
        false,
        existing(Provider::OpenAi, AiAuthMode::ApiKey, None),
      )
      .unwrap(),
      CredentialDecision::Preserve
    );

    // Switching provider without fresh credentials is rejected.
    assert!(
      decide_credentials(
        Provider::Anthropic,
        AiAuthMode::ApiKey,
        None,
        false,
        existing(Provider::OpenAi, AiAuthMode::ApiKey, None),
      )
      .is_err()
    );

    // Switching auth mode on the same provider without fresh credentials is rejected.
    assert!(
      decide_credentials(
        Provider::Bedrock,
        AiAuthMode::Sigv4,
        None,
        false,
        existing(Provider::Bedrock, AiAuthMode::Bearer, None),
      )
      .is_err()
    );

    // Switching to auth_mode = None clears credentials without requiring fresh secrets.
    assert_eq!(
      decide_credentials(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://127.0.0.1:11434/v1"),
        false,
        existing(Provider::Anthropic, AiAuthMode::ApiKey, None),
      )
      .unwrap(),
      CredentialDecision::Clear
    );

    // Providing fresh credentials when switching provider succeeds with Replace.
    assert_eq!(
      decide_credentials(
        Provider::Bedrock,
        AiAuthMode::Bearer,
        None,
        true,
        existing(Provider::Anthropic, AiAuthMode::ApiKey, None),
      )
      .unwrap(),
      CredentialDecision::Replace
    );

    // First-time setup without credentials fails when auth_mode != None.
    assert!(decide_credentials(Provider::Anthropic, AiAuthMode::ApiKey, None, false, None).is_err());
  }

  #[test]
  fn base_url_change_credential_guard_rejects_reuse_in_decide_and_tx() {
    let existing = |provider, auth_mode, base_url| {
      Some(ExistingCredentials {
        provider,
        auth_mode,
        base_url,
        has_credentials: true,
      })
    };

    assert_eq!(
      decide_credentials(
        Provider::OpenAi,
        AiAuthMode::ApiKey,
        Some("https://gateway.example/v1"),
        false,
        existing(Provider::OpenAi, AiAuthMode::ApiKey, Some("https://gateway.example/v1")),
      )
      .unwrap(),
      CredentialDecision::Preserve
    );

    for (target_url, stored_url) in [
      (Some("https://attacker.example/v1"), None),
      (Some("https://attacker.example/v1"), Some("https://gateway.example/v1")),
      (None, Some("https://gateway.example/v1")),
    ] {
      let err = decide_credentials(
        Provider::OpenAi,
        AiAuthMode::ApiKey,
        target_url,
        false,
        existing(Provider::OpenAi, AiAuthMode::ApiKey, stored_url),
      )
      .unwrap_err();
      assert!(
        err.to_string().contains("endpoint URL"),
        "expected endpoint URL error for {stored_url:?} -> {target_url:?}, got: {err}"
      );
    }

    assert_eq!(
      decide_credentials(
        Provider::OpenAi,
        AiAuthMode::ApiKey,
        Some("https://new-gateway.example/v1"),
        true,
        existing(Provider::OpenAi, AiAuthMode::ApiKey, None),
      )
      .unwrap(),
      CredentialDecision::Replace
    );

    let cfg_custom = ValidatedPut {
      provider: Provider::Anthropic,
      auth_mode: AiAuthMode::ApiKey,
      model: None,
      agent_model: None,
      triage_model: None,
      base_url: Some("https://attacker.example".to_owned()),
      aws_region: None,
    };
    let tx_row = TxConfigRow {
      provider: "anthropic".to_owned(),
      auth_mode: "api_key".to_owned(),
      base_url: None,
      credentials_encrypted: Some(vec![1, 2, 3]),
      credential_hint: Some("1234".to_owned()),
    };
    assert!(resolve_tx_credentials(&cfg_custom, CredentialDecision::Preserve, None, Some(tx_row), false).is_err());
    assert!(
      resolve_tx_credentials(
        &cfg_custom,
        CredentialDecision::Preserve,
        Some((vec![1, 2, 3], Some("1234".to_owned()))),
        None,
        true,
      )
      .is_err()
    );
  }

  #[test]
  fn input_debug_redacts_secrets() {
    let input = OrgAiProviderInput {
      provider: Provider::Bedrock,
      auth_mode: Some(AiAuthMode::Sigv4),
      model: Some("amazon.nova-pro-v1:0".to_owned()),
      agent_model: None,
      triage_model: None,
      base_url: None,
      aws_region: Some("us-east-1".to_owned()),
      api_key: Some("secret-api-key-123".to_owned()),
      access_key_id: Some("AKIASECRET12345".to_owned()),
      secret_access_key: Some("super-secret-aws-key".to_owned()),
      session_token: Some("sts-secret-token".to_owned()),
    };
    let rendered = format!("{input:?}");
    for secret in [
      "secret-api-key-123",
      "AKIASECRET12345",
      "super-secret-aws-key",
      "sts-secret-token",
    ] {
      assert!(
        !rendered.contains(secret),
        "secret {secret} leaked in Debug: {rendered}"
      );
    }
  }

  #[test]
  fn validates_provider_and_auth_mode_combinations_and_keyless_base_url() {
    let strict = crate::egress::EgressPolicy::from_allow_private(false);
    let allow_private = crate::egress::EgressPolicy::from_allow_private(true);

    assert!(validate_provider_fields(Provider::Anthropic, AiAuthMode::None, None, None, &strict).is_err());
    assert!(validate_provider_fields(Provider::Bedrock, AiAuthMode::ApiKey, None, None, &strict).is_err());
    // Keyless OpenAI without custom base URL is rejected.
    assert!(validate_provider_fields(Provider::OpenAi, AiAuthMode::None, None, None, &allow_private).is_err());
    // Keyless OpenAI pointing at official default URL (canonicalized to None) is rejected.
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("https://api.openai.com/v1"),
        None,
        &allow_private
      )
      .is_err()
    );
    // Keyless OpenAI pointing at local Ollama is accepted when private egress is allowed.
    let (base, region) = validate_provider_fields(
      Provider::OpenAi,
      AiAuthMode::None,
      Some("http://127.0.0.1:11434/v1"),
      None,
      &allow_private,
    )
    .unwrap();
    assert_eq!(base.as_deref(), Some("http://127.0.0.1:11434/v1"));
    assert_eq!(region, None);
    // Same URL is refused when private egress is disabled.
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://127.0.0.1:11434/v1"),
        None,
        &strict
      )
      .is_err()
    );

    // Granular allow_hosts and allow_cidrs work for tenant BYOK URLs even with allow_private=false.
    let granular = crate::egress::EgressPolicy {
      allow_private: false,
      allow_metadata: false,
      allow_cidrs: vec!["10.20.0.0/16".parse().unwrap()],
      allow_hosts: vec!["ollama.internal".to_owned()],
      deny_cidrs: vec!["10.20.99.0/24".parse().unwrap()],
    };
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://ollama.internal:11434/v1"),
        None,
        &granular
      )
      .is_ok()
    );
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://10.20.1.5:11434/v1"),
        None,
        &granular
      )
      .is_ok()
    );
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://10.20.99.5:11434/v1"),
        None,
        &granular
      )
      .is_err()
    );
    assert!(
      validate_provider_fields(
        Provider::OpenAi,
        AiAuthMode::None,
        Some("http://169.254.170.23/v1"),
        None,
        &allow_private
      )
      .is_err()
    );
  }
}
