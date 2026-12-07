//! Single sign-on through an organization's own identity provider, over
//! `OpenID Connect` or SAML 2.0 (`crate::saml`).
//!
//! An organization proves it owns an email domain with a DNS TXT record;
//! only a proven domain routes sign-in to its provider, accepts identities
//! from it and can be closed to every other way in ("require SSO"). The
//! provider's word is trusted only for addresses in those domains, so one
//! organization's provider can never sign in as somebody else's account.
//!
//! A sign-in in flight lives in `sso_logins`: single use, ten minutes, and
//! bound to the browser that started it by a value only that browser's
//! cookie holds. The nonce and PKCE verifier stay on the server. A SAML
//! provider posts its response across sites, which carries no cookie, so
//! the ACS keeps the response on the sign-in's row and sends the browser
//! on to a same-site finish that does carry it, and only there is the
//! response verified and the session started.

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::{LOCATION, USER_AGENT};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use hickory_resolver::proto::rr::{RData, RecordType};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::auth::{session_cookie, start_session};
use crate::api::oauth::safe_redirect;
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::{Client, ClientIp, OrgAccess, SessionMethod};
use crate::crypto::hash_token;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::{Json, Path, Query};
use crate::oidc::{Identity, Provider};
use crate::state::AppState;

const BROWSER_COOKIE: &str = "fc_sso";
const COOKIE_PATH: &str = "/api/v1/auth/sso";
const LOGIN_SECONDS: i32 = 600;
const TXT_PREFIX: &str = "_ferricheck";
const TXT_VALUE: &str = "ferricheck-domain-verification=";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_connection, put_connection, delete_connection))
    .routes(routes!(list_domains, add_domain))
    .routes(routes!(remove_domain))
    .routes(routes!(verify_domain))
    .routes(routes!(list_group_roles, add_group_role))
    .routes(routes!(remove_group_role))
    .routes(routes!(sso_discover))
    .routes(routes!(sso_start))
    .routes(routes!(sso_callback))
    .routes(routes!(saml_metadata))
    .routes(routes!(saml_acs))
    .routes(routes!(saml_finish))
}

fn saml_place(state: &AppState, org: &str) -> crate::saml::SpPlace {
  crate::saml::SpPlace::of(&state.config.public_url, org)
}

/// The organization's service provider with its signing key, made the
/// first time it is asked for. Two replicas making one at once keep the
/// first stored.
async fn signing_place(state: &AppState, org: Uuid, slug: &str) -> ApiResult<crate::saml::SpPlace> {
  let place = saml_place(state, slug);
  let stored = sqlx::query!(
    "SELECT private_key, certificate FROM saml_sp_keys WHERE org_id = $1",
    org
  )
  .fetch_optional(&state.db)
  .await?;
  let stored = if let Some(row) = stored {
    (row.private_key, row.certificate)
  } else {
    let entity = place.entity_id.clone();
    let key = tokio::task::spawn_blocking(move || crate::saml::SpKey::generate(&entity))
      .await
      .map_err(anyhow::Error::from)??;
    let sealed = state
      .keys
      .seal(org, crate::crypto::Purpose::SamlSpKey, key.private_key.as_bytes())
      .await?;
    sqlx::query!(
      "INSERT INTO saml_sp_keys (org_id, private_key, certificate) VALUES ($1, $2, $3) ON CONFLICT (org_id) DO NOTHING",
      org,
      sealed,
      key.certificate,
    )
    .execute(&state.db)
    .await?;
    let row = sqlx::query!(
      "SELECT private_key, certificate FROM saml_sp_keys WHERE org_id = $1",
      org
    )
    .fetch_one(&state.db)
    .await?;
    (row.private_key, row.certificate)
  };
  let private_key = String::from_utf8(
    state
      .keys
      .open(org, crate::crypto::Purpose::SamlSpKey, &stored.0)
      .await?,
  )
  .map_err(anyhow::Error::from)?;
  Ok(place.signing_with(crate::saml::SpKey {
    private_key,
    certificate: stored.1,
  }))
}

fn callback_url(state: &AppState) -> String {
  state.config.link("/api/v1/auth/sso/callback")
}

/// How an organization's provider signs people in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SsoProtocol {
  #[default]
  Oidc,
  Saml,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoConnection {
  pub protocol: SsoProtocol,
  /// The OIDC issuer, or the SAML provider's entity ID.
  pub issuer: Option<String>,
  pub client_id: Option<String>,
  /// Where the SAML provider's metadata is read from, when it is.
  pub saml_metadata_url: Option<String>,
  /// The assertion attribute holding the address; the subject's name ID
  /// when none.
  pub saml_email_attribute: Option<String>,
  pub saml_name_attribute: Option<String>,
  pub enabled: bool,
  /// Members whose address is in a verified domain sign in only through the
  /// provider; the organization's owners keep their password as a way back
  /// in.
  pub require_sso: bool,
  /// Creates an account and membership on first sign-in.
  pub jit: bool,
  /// The role of a member no mapped group places.
  pub default_role: String,
  /// The ID token claim holding the person's groups.
  pub groups_claim: String,
  pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoSettings {
  pub connection: Option<SsoConnection>,
  /// The redirect URI to register with the provider.
  pub callback_url: String,
  /// The organization as a SAML service provider, for its identity
  /// provider's admin.
  pub saml: SamlServiceProvider,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SamlServiceProvider {
  pub entity_id: String,
  /// The assertion consumer service, HTTP-POST.
  pub acs_url: String,
  /// The service provider's metadata, which most providers import.
  pub metadata_url: String,
}

fn settings(state: &AppState, slug: &str, connection: Option<SsoConnection>) -> SsoSettings {
  let place = saml_place(state, slug);
  SsoSettings {
    connection,
    callback_url: callback_url(state),
    saml: SamlServiceProvider {
      metadata_url: place.entity_id.clone(),
      entity_id: place.entity_id,
      acs_url: place.acs_url,
    },
  }
}

/// Get the single sign-on connection.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = SsoSettings)))]
async fn get_connection(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<SsoSettings>> {
  access.require(OrgAction::SsoManage)?;
  Ok(Json(settings(
    &state,
    &access.slug,
    load_connection(&state, access.org_id).await?,
  )))
}

async fn load_connection(state: &AppState, org: Uuid) -> ApiResult<Option<SsoConnection>> {
  Ok(
    sqlx::query!(
      r#"SELECT protocol, coalesce(issuer, saml_idp_entity_id) AS issuer, client_id, saml_metadata_url,
                saml_email_attribute, saml_name_attribute, enabled, require_sso, jit, default_role, groups_claim,
                updated_at
         FROM sso_connections WHERE org_id = $1"#,
      org
    )
    .fetch_optional(&state.db)
    .await?
    .map(|row| SsoConnection {
      protocol: if row.protocol == "saml" {
        SsoProtocol::Saml
      } else {
        SsoProtocol::Oidc
      },
      issuer: row.issuer,
      client_id: row.client_id,
      saml_metadata_url: row.saml_metadata_url,
      saml_email_attribute: row.saml_email_attribute,
      saml_name_attribute: row.saml_name_attribute,
      enabled: row.enabled,
      require_sso: row.require_sso,
      jit: row.jit,
      default_role: row.default_role,
      groups_claim: row.groups_claim,
      updated_at: row.updated_at,
    }),
  )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInput {
  #[serde(default)]
  pub protocol: SsoProtocol,
  /// OIDC: the issuer URL; its `/.well-known/openid-configuration`
  /// must name it.
  #[serde(default)]
  pub issuer: Option<String>,
  #[serde(default)]
  pub client_id: Option<String>,
  /// Required the first time; left out, the stored secret stays.
  pub client_secret: Option<String>,
  #[serde(default)]
  pub enabled: bool,
  #[serde(default)]
  pub require_sso: bool,
  #[serde(default = "yes")]
  pub jit: bool,
  #[serde(default = "member")]
  pub default_role: Role,
  pub groups_claim: Option<String>,
  /// SAML: where the provider's metadata is served, read now and on every
  /// save.
  #[serde(default)]
  pub saml_metadata_url: Option<String>,
  /// SAML: the provider's metadata itself, uploaded instead of a URL.
  #[serde(default)]
  pub saml_metadata_xml: Option<String>,
  /// SAML: the attribute holding the address; the subject's name ID when
  /// none.
  #[serde(default)]
  pub saml_email_attribute: Option<String>,
  #[serde(default)]
  pub saml_name_attribute: Option<String>,
}

const fn yes() -> bool {
  true
}

const fn member() -> Role {
  Role::Member
}

/// Set the single sign-on connection.
///
/// Sets the organization's provider. Turning it on reads the provider's
/// discovery document first, so a typo fails here rather than at sign-in.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  request_body = ConnectionInput, responses((status = 200, body = SsoSettings)))]
async fn put_connection(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ConnectionInput>,
) -> ApiResult<Json<SsoSettings>> {
  access.require(OrgAction::SsoManage)?;
  if input.default_role == Role::Owner {
    return Err(ApiError::invalid("defaultRole", "the default role is admin at most"));
  }
  let groups_claim = input
    .groups_claim
    .as_deref()
    .map(str::trim)
    .filter(|claim| !claim.is_empty())
    .unwrap_or("groups")
    .to_owned();
  if groups_claim.len() > 100 {
    return Err(ApiError::invalid("groupsClaim", "at most 100 characters"));
  }
  if input.require_sso {
    can_require(&state, access.org_id, input.enabled).await?;
  }
  let mut tx = state.db.begin().await?;
  let target = match input.protocol {
    SsoProtocol::Oidc => put_oidc(&state, &access, &input, &mut tx).await?,
    SsoProtocol::Saml => put_saml(&state, &access, &input, &mut tx).await?,
  };
  sqlx::query!(
    "UPDATE sso_connections SET enabled = $2, require_sso = $3, jit = $4, default_role = $5, groups_claim = $6,
            updated_at = now()
     WHERE org_id = $1",
    access.org_id,
    input.enabled,
    input.require_sso,
    input.jit,
    input.default_role.as_str(),
    groups_claim,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "sso.updated",
    &target,
    json!({ "protocol": input.protocol, "enabled": input.enabled, "requireSso": input.require_sso, "jit": input.jit,
            "defaultRole": input.default_role }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(settings(
    &state,
    &access.slug,
    load_connection(&state, access.org_id).await?,
  )))
}

/// Stores an OIDC provider, reading its discovery document first
/// when it is turned on, so a typo fails here rather than at sign-in.
async fn put_oidc(
  state: &AppState,
  access: &OrgAccess,
  input: &ConnectionInput,
  tx: &mut Transaction<'_, Postgres>,
) -> ApiResult<String> {
  let issuer = valid_issuer(state, input.issuer.as_deref().unwrap_or_default())?;
  let client_id = required("clientId", input.client_id.as_deref().unwrap_or_default(), 256)?;
  let secret = client_secret(state, access.org_id, input.client_secret.as_deref()).await?;
  if input.enabled {
    Provider::discover(
      &state.egress,
      &issuer,
      client_id.clone(),
      secret.clone(),
      callback_url(state),
    )
    .await
    .map_err(|error| ApiError::invalid("issuer", error.to_string()))?;
  }
  sqlx::query!(
    "INSERT INTO sso_connections (org_id, protocol, issuer, client_id, client_secret)
     VALUES ($1, 'oidc', $2, $3, $4)
     ON CONFLICT (org_id) DO UPDATE SET protocol = 'oidc', issuer = $2, client_id = $3, client_secret = $4,
       saml_metadata_url = NULL, saml_metadata = NULL, saml_idp_entity_id = NULL, saml_email_attribute = NULL,
       saml_name_attribute = NULL",
    access.org_id,
    issuer,
    client_id,
    state
      .keys
      .seal(
        access.org_id,
        crate::crypto::Purpose::SsoClientSecret,
        secret.as_bytes()
      )
      .await?,
  )
  .execute(&mut **tx)
  .await?;
  Ok(issuer)
}

/// The SAML provider's metadata: read from its URL through the egress
/// client, else as uploaded, else as stored.
async fn saml_metadata_of(state: &AppState, org: Uuid, input: &ConnectionInput) -> ApiResult<(Option<String>, String)> {
  let url = input
    .saml_metadata_url
    .as_deref()
    .map(str::trim)
    .filter(|url| !url.is_empty());
  let uploaded = input
    .saml_metadata_xml
    .as_deref()
    .map(str::trim)
    .filter(|xml| !xml.is_empty());
  if let Some(url) = url {
    let parsed = url::Url::parse(url).map_err(|e| ApiError::invalid("samlMetadataUrl", format!("not a URL: {e}")))?;
    if parsed.scheme() != "https" && !state.config.allow_private_egress {
      return Err(ApiError::invalid("samlMetadataUrl", "the metadata URL must be https"));
    }
    crate::egress::check_url(url, state.config.allow_private_egress)
      .map_err(|e| ApiError::invalid("samlMetadataUrl", e))?;
    let response = state
      .egress
      .get(url)
      .timeout(std::time::Duration::from_secs(10))
      .send()
      .await
      .map_err(|e| ApiError::invalid("samlMetadataUrl", format!("could not read the metadata: {e}")))?;
    if !response.status().is_success() {
      return Err(ApiError::invalid(
        "samlMetadataUrl",
        format!("the metadata URL answered {}", response.status()),
      ));
    }
    let bytes = crate::egress::Egress::read_limited(response, crate::saml::MAX_METADATA)
      .await
      .map_err(|e| match e {
        crate::egress::ReadError::TooLarge { .. } => {
          ApiError::invalid("samlMetadataUrl", "the metadata is larger than 512 KiB")
        },
        crate::egress::ReadError::Request(err) => {
          ApiError::invalid("samlMetadataUrl", format!("could not read the metadata: {err}"))
        },
      })?;
    let xml =
      String::from_utf8(bytes).map_err(|_| ApiError::invalid("samlMetadataUrl", "the metadata is not UTF-8 text"))?;
    return Ok((Some(url.to_owned()), xml));
  }
  if let Some(xml) = uploaded {
    if xml.len() > crate::saml::MAX_METADATA {
      return Err(ApiError::invalid(
        "samlMetadataXml",
        "the metadata is larger than 512 KiB",
      ));
    }
    return Ok((None, xml.to_owned()));
  }
  sqlx::query!(
    "SELECT saml_metadata_url, saml_metadata FROM sso_connections WHERE org_id = $1 AND protocol = 'saml'",
    org
  )
  .fetch_optional(&state.db)
  .await?
  .and_then(|row| row.saml_metadata.map(|xml| (row.saml_metadata_url, xml)))
  .ok_or_else(|| {
    ApiError::invalid(
      "samlMetadataUrl",
      "give the provider's metadata URL, or upload its metadata",
    )
  })
}

fn attribute_name(field: &'static str, given: Option<&str>) -> ApiResult<Option<String>> {
  match given.map(str::trim).filter(|name| !name.is_empty()) {
    Some(name) if name.len() > 200 => Err(ApiError::invalid(field, "at most 200 characters")),
    Some(name) => Ok(Some(name.to_owned())),
    None => Ok(None),
  }
}

/// Stores a SAML provider by its metadata, which must name an identity
/// provider with a signing certificate.
async fn put_saml(
  state: &AppState,
  access: &OrgAccess,
  input: &ConnectionInput,
  tx: &mut Transaction<'_, Postgres>,
) -> ApiResult<String> {
  let (url, xml) = saml_metadata_of(state, access.org_id, input).await?;
  let field = if url.is_some() {
    "samlMetadataUrl"
  } else {
    "samlMetadataXml"
  };
  let idp = crate::saml::Idp::read(&xml)
    .map_err(|error| ApiError::invalid(field, format!("not identity provider metadata: {error}")))?;
  let entity = idp.entity_id().to_owned();
  sqlx::query!(
    "INSERT INTO sso_connections (org_id, protocol, saml_metadata_url, saml_metadata, saml_idp_entity_id,
                                  saml_email_attribute, saml_name_attribute)
     VALUES ($1, 'saml', $2, $3, $4, $5, $6)
     ON CONFLICT (org_id) DO UPDATE SET protocol = 'saml', saml_metadata_url = $2, saml_metadata = $3,
       saml_idp_entity_id = $4, saml_email_attribute = $5, saml_name_attribute = $6, issuer = NULL,
       client_id = NULL, client_secret = NULL",
    access.org_id,
    url,
    xml,
    entity,
    attribute_name("samlEmailAttribute", input.saml_email_attribute.as_deref())?,
    attribute_name("samlNameAttribute", input.saml_name_attribute.as_deref())?,
  )
  .execute(&mut **tx)
  .await?;
  Ok(entity)
}

/// An https issuer on a public address; plain http and private addresses
/// only where egress to them is allowed.
fn valid_issuer(state: &AppState, given: &str) -> ApiResult<String> {
  let issuer = required("issuer", given, 500)?.trim_end_matches('/').to_owned();
  let parsed = url::Url::parse(&issuer).map_err(|e| ApiError::invalid("issuer", format!("not a URL: {e}")))?;
  if parsed.scheme() != "https" && !state.config.allow_private_egress {
    return Err(ApiError::invalid("issuer", "the issuer must be an https URL"));
  }
  crate::egress::check_url(&issuer, state.config.allow_private_egress).map_err(|e| ApiError::invalid("issuer", e))?;
  Ok(issuer)
}

/// The secret given, or the one stored when none is.
async fn client_secret(state: &AppState, org: Uuid, given: Option<&str>) -> ApiResult<String> {
  if let Some(secret) = given.map(str::trim).filter(|secret| !secret.is_empty()) {
    if secret.len() > 1024 {
      return Err(ApiError::invalid("clientSecret", "at most 1024 characters"));
    }
    return Ok(secret.to_owned());
  }
  let stored = sqlx::query_scalar!("SELECT client_secret FROM sso_connections WHERE org_id = $1", org)
    .fetch_optional(&state.db)
    .await?
    .flatten()
    .ok_or_else(|| ApiError::invalid("clientSecret", "the client secret is required"))?;
  Ok(
    String::from_utf8(
      state
        .keys
        .open(org, crate::crypto::Purpose::SsoClientSecret, &stored)
        .await?,
    )
    .map_err(anyhow::Error::from)?,
  )
}

/// Requiring SSO needs it on and a domain it can be required for.
async fn can_require(state: &AppState, org: Uuid, enabled: bool) -> ApiResult<()> {
  if !enabled {
    return Err(ApiError::invalid(
      "requireSso",
      "turn single sign-on on before requiring it",
    ));
  }
  let verified = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM org_domains WHERE org_id = $1 AND verified_at IS NOT NULL) AS "e!""#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  if verified {
    Ok(())
  } else {
    Err(ApiError::invalid(
      "requireSso",
      "verify a domain before requiring single sign-on",
    ))
  }
}

/// Remove the single sign-on connection.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  responses((status = 204)))]
async fn delete_connection(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(OrgAction::SsoManage)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM sso_connections WHERE org_id = $1", access.org_id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "sso.deleted", "", json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainClaim {
  pub id: Uuid,
  pub domain: String,
  pub verified_at: Option<DateTime<Utc>>,
  /// The TXT record to publish: its name and value.
  pub record_name: String,
  pub record_value: String,
  pub created_at: DateTime<Utc>,
}

struct DomainRow {
  id: Uuid,
  domain: String,
  token: String,
  verified_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
}

impl From<DomainRow> for DomainClaim {
  fn from(row: DomainRow) -> Self {
    Self {
      record_name: format!("{TXT_PREFIX}.{}", row.domain),
      record_value: format!("{TXT_VALUE}{}", row.token),
      id: row.id,
      domain: row.domain,
      verified_at: row.verified_at,
      created_at: row.created_at,
    }
  }
}

/// List verified domains.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/domains", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = Page<DomainClaim>)))]
async fn list_domains(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<DomainClaim>>> {
  access.require(OrgAction::SsoManage)?;
  let rows = sqlx::query_as!(
    DomainRow,
    r#"SELECT id, domain::text AS "domain!", token, verified_at, created_at FROM org_domains
       WHERE org_id = $1 ORDER BY domain"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(rows.into_iter().map(DomainClaim::from).collect())))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DomainInput {
  pub domain: String,
}

/// Claim a domain.
///
/// Claims a domain; it counts once the TXT record it names is published and
/// verified.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/domains", tag = "sso", params(("org" = String, Path)),
  request_body = DomainInput, responses((status = 201, body = DomainClaim)))]
async fn add_domain(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<DomainInput>,
) -> ApiResult<(StatusCode, Json<DomainClaim>)> {
  access.require(OrgAction::SsoManage)?;
  let domain = input.domain.trim().trim_end_matches('.').to_lowercase();
  let domain = domain.strip_prefix('@').unwrap_or(&domain).to_owned();
  if domain.len() > 253 || !domain.contains('.') {
    return Err(ApiError::invalid("domain", "a domain like example.com"));
  }
  let token = {
    let bytes: [u8; 24] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
  };
  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    DomainRow,
    r#"INSERT INTO org_domains (org_id, domain, token) VALUES ($1, $2, $3)
       RETURNING id, domain::text AS "domain!", token, verified_at, created_at"#,
    access.org_id,
    domain,
    token,
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match ApiError::from(error) {
    ApiError::Unprocessable(_) => ApiError::invalid("domain", "a domain like example.com"),
    other => other,
  })?;
  audit::record(&mut *tx, &access, "domain.added", &domain, json!({})).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(row.into())))
}

/// Verify a domain.
///
/// Looks the TXT record up and, when it is there, marks the domain proven.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/domains/{id}/verify", tag = "sso",
  params(("org" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = DomainClaim), (status = 422, description = "The record is not there yet")))]
async fn verify_domain(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<DomainClaim>> {
  let (_, id) = path;
  access.require(OrgAction::SsoManage)?;
  let row = sqlx::query_as!(
    DomainRow,
    r#"SELECT id, domain::text AS "domain!", token, verified_at, created_at FROM org_domains
       WHERE id = $1 AND org_id = $2"#,
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("domain"))?;
  if row.verified_at.is_some() {
    return Ok(Json(row.into()));
  }
  let name = format!("{TXT_PREFIX}.{}", row.domain);
  let expected = format!("{TXT_VALUE}{}", row.token);
  let records = txt_records(&state, &name)
    .await
    .map_err(|error| ApiError::Unprocessable(format!("looking up {name} failed: {error}")))?;
  if !records.iter().any(|record| record.trim() == expected) {
    return Err(ApiError::Unprocessable(format!(
      "no TXT record at {name} holds the verification value yet; DNS changes can take a few minutes"
    )));
  }
  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    DomainRow,
    r#"UPDATE org_domains SET verified_at = now() WHERE id = $1
       RETURNING id, domain::text AS "domain!", token, verified_at, created_at"#,
    id
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "domain.verified", &row.domain, json!({})).await?;
  tx.commit().await?;
  Ok(Json(row.into()))
}

/// TXT records at `name`.
async fn txt_records(state: &AppState, name: &str) -> Result<Vec<String>, String> {
  Ok(
    crate::dns::records(state, name, RecordType::TXT)
      .await?
      .into_iter()
      .filter_map(|data| match data {
        RData::TXT(txt) => Some(
          txt
            .txt_data
            .iter()
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect::<String>(),
        ),
        _ => None,
      })
      .collect(),
  )
}

/// Remove a domain.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/domains/{id}", tag = "sso",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn remove_domain(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::SsoManage)?;
  let mut tx = state.db.begin().await?;
  let domain = sqlx::query_scalar!(
    r#"DELETE FROM org_domains WHERE id = $1 AND org_id = $2 RETURNING domain::text AS "domain!""#,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("domain"))?;
  let stranded = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM sso_connections WHERE org_id = $1 AND require_sso)
          AND NOT EXISTS (SELECT 1 FROM org_domains WHERE org_id = $1 AND verified_at IS NOT NULL) AS "e!""#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if stranded {
    return Err(ApiError::Conflict(
      "single sign-on is required through this domain; stop requiring it first".to_owned(),
    ));
  }
  audit::record(&mut *tx, &access, "domain.removed", &domain, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupRole {
  pub id: Uuid,
  pub group_name: String,
  /// The organization role the group's members get, a custom role's base
  /// for a group mapped to one. A group's role in a project is a project
  /// membership.
  pub role: String,
  /// The custom role the group's members hold while they are in it, its
  /// actions added on every request.
  pub custom_role_id: Option<Uuid>,
}

/// List group roles.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/group-roles", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = Page<GroupRole>)))]
async fn list_group_roles(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<GroupRole>>> {
  access.require(OrgAction::SsoManage)?;
  let rows = sqlx::query_as!(
    GroupRole,
    "SELECT id, group_name, role, custom_role_id FROM group_roles WHERE org_id = $1 ORDER BY group_name",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(rows)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupRoleInput {
  /// As the provider names it: the groups claim's value or the SCIM
  /// group's display name.
  pub group_name: String,
  pub role: Option<Role>,
  /// One of the organization's custom roles, in place of `role`.
  pub custom_role_id: Option<Uuid>,
}

/// Map a group to a role.
///
/// Maps an identity-provider group to a role. Members' access follows at
/// their next sign-in or provisioning update.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/group-roles", tag = "sso", params(("org" = String, Path)),
  request_body = GroupRoleInput, responses((status = 201, body = GroupRole)))]
async fn add_group_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<GroupRoleInput>,
) -> ApiResult<(StatusCode, Json<GroupRole>)> {
  access.require(OrgAction::SsoManage)?;
  let group = required("groupName", &input.group_name, 256)?;
  if input.role == Some(Role::Owner) && input.custom_role_id.is_none() {
    return Err(ApiError::invalid(
      "role",
      "groups grant admin at most; owners are made by hand",
    ));
  }
  let mut tx = state.db.begin().await?;
  let (role, custom) = crate::api::roles::org_role(&mut tx, &access, input.role, input.custom_role_id).await?;
  let custom_id = custom.map(|custom| custom.id);
  let row = sqlx::query_as!(
    GroupRole,
    "INSERT INTO group_roles (org_id, group_name, role, custom_role_id) VALUES ($1, $2, $3, $4)
     RETURNING id, group_name, role, custom_role_id",
    access.org_id,
    group,
    role.as_str(),
    custom_id,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "group_role.added",
    &group,
    json!({ "role": role, "customRoleId": custom_id }),
  )
  .await?;
  crate::events::publish(&mut *tx, access.org_id, None, EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(row)))
}

/// Remove a group role.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/group-roles/{id}", tag = "sso",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn remove_group_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::SsoManage)?;
  let mut tx = state.db.begin().await?;
  let held = sqlx::query!(
    "SELECT role, custom_role_id FROM group_roles WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("group role"))?;
  crate::api::roles::may_replace(&mut tx, &access, held.role.parse()?, held.custom_role_id).await?;
  let group = sqlx::query_scalar!(
    "DELETE FROM group_roles WHERE id = $1 AND org_id = $2 RETURNING group_name",
    id,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "group_role.removed", &group, json!({})).await?;
  crate::events::publish(&mut *tx, access.org_id, None, EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DiscoverRequest {
  pub email: String,
  /// A path in the web app to land on afterwards.
  pub redirect: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Discovered {
  /// Where to send the browser to sign in.
  pub url: String,
}

/// Find an address's identity provider.
///
/// Finds the identity provider for an address by its domain.
#[utoipa::path(post, path = "/api/v1/auth/sso/discover", tag = "auth", request_body = DiscoverRequest,
  responses((status = 200, body = Discovered), (status = 404, description = "No SSO for that domain")))]
async fn sso_discover(
  State(state): State<AppState>,
  ip: ClientIp,
  Json(body): Json<DiscoverRequest>,
) -> ApiResult<Json<Discovered>> {
  crate::api::auth::attempt(
    &state,
    &format!("sso:{}", crate::limiter::address(ip.0)),
    "too many attempts, try again later",
  )
  .await?;
  let email = body.email.trim().to_lowercase();
  let domain = email
    .rsplit_once('@')
    .map(|(_, domain)| domain)
    .filter(|domain| !domain.is_empty())
    .ok_or_else(|| ApiError::invalid("email", "that is not an email address"))?;
  let slug = sqlx::query_scalar!(
    "SELECT o.slug FROM org_domains d
     JOIN sso_connections s ON s.org_id = d.org_id AND s.enabled
     JOIN organizations o ON o.id = d.org_id
     WHERE d.domain = $1 AND d.verified_at IS NOT NULL",
    domain
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("single sign-on for that address"))?;
  let mut url = url::form_urlencoded::Serializer::new(String::new());
  url.append_pair("redirect", &safe_redirect(body.redirect.as_deref()));
  url.append_pair("email", &email);
  Ok(Json(Discovered {
    url: format!("/api/v1/auth/sso/{slug}/start?{}", url.finish()),
  }))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StartQuery {
  pub redirect: Option<String>,
  /// Passed to the provider as `login_hint`.
  pub email: Option<String>,
}

/// Start a single sign-on.
///
/// Sends the browser to the organization's provider.
#[utoipa::path(get, path = "/api/v1/auth/sso/{org}/start", tag = "auth",
  params(("org" = String, Path), StartQuery), responses((status = 303, description = "To the identity provider")))]
async fn sso_start(
  State(state): State<AppState>,
  Path(org): Path<String>,
  Query(query): Query<StartQuery>,
  jar: CookieJar,
) -> Response {
  match begin(&state, &org, &query).await {
    Ok((cookie, url)) => (jar.add(cookie), [(LOCATION, url)], StatusCode::SEE_OTHER).into_response(),
    Err(error) => to_login(&state, jar, error),
  }
}

/// A value only the browser that started a sign-in holds, and the cookie
/// carrying it.
fn browser_binding(state: &AppState) -> (String, Cookie<'static>) {
  let browser = {
    let bytes: [u8; 32] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
  };
  // Lax, so it comes back on the provider's top-level redirect, and on
  // the redirect the SAML ACS answers with.
  let cookie = Cookie::build((BROWSER_COOKIE, browser.clone()))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Lax)
    .path(COOKIE_PATH)
    .max_age(time::Duration::seconds(i64::from(LOGIN_SECONDS)))
    .build();
  (browser, cookie)
}

fn random_token() -> String {
  let bytes: [u8; 32] = rand::rng().random();
  URL_SAFE_NO_PAD.encode(bytes)
}

async fn begin(state: &AppState, org: &str, query: &StartQuery) -> ApiResult<(Cookie<'static>, String)> {
  let connection = sqlx::query!(
    "SELECT s.org_id, s.protocol, s.issuer, s.client_id, s.client_secret, s.saml_metadata FROM sso_connections s
     JOIN organizations o ON o.id = s.org_id WHERE o.slug = $1 AND s.enabled",
    org
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("single sign-on for this organization"))?;
  if connection.protocol == "saml" {
    let idp = crate::saml::Idp::read(connection.saml_metadata.as_deref().unwrap_or_default())
      .map_err(|error| ApiError::Internal(anyhow::anyhow!("the provider's metadata no longer reads: {error}")))?;
    let relay = random_token();
    let started = crate::saml::start(&signing_place(state, connection.org_id, org).await?, &idp, &relay)
      .map_err(|error| ApiError::Internal(anyhow::anyhow!("could not start a SAML sign-in: {error}")))?;
    let (browser, cookie) = browser_binding(state);
    sqlx::query!(
      "INSERT INTO sso_logins (org_id, state_hash, browser_hash, nonce, verifier, redirect, expires_at, saml_request_id)
       VALUES ($1, $2, $3, '', '', $4, now() + make_interval(secs => $5), $6)",
      connection.org_id,
      hash_token(&relay),
      hash_token(&browser),
      safe_redirect(query.redirect.as_deref()),
      f64::from(LOGIN_SECONDS),
      started.request_id,
    )
    .execute(&state.db)
    .await?;
    return Ok((cookie, started.url));
  }
  let secret = String::from_utf8(
    state
      .keys
      .open(
        connection.org_id,
        crate::crypto::Purpose::SsoClientSecret,
        connection.client_secret.as_deref().unwrap_or_default(),
      )
      .await?,
  )
  .map_err(anyhow::Error::from)?;
  let provider = Provider::discover(
    &state.egress,
    connection.issuer.as_deref().unwrap_or_default(),
    connection.client_id.unwrap_or_default(),
    secret,
    callback_url(state),
  )
  .await
  .map_err(|error| ApiError::Internal(error.into()))?;
  let started = provider
    .start(query.email.as_deref())
    .map_err(|error| ApiError::Internal(error.into()))?;
  let (browser, cookie) = browser_binding(state);
  sqlx::query!(
    "INSERT INTO sso_logins (org_id, state_hash, browser_hash, nonce, verifier, redirect, expires_at)
     VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))",
    connection.org_id,
    hash_token(&started.state),
    hash_token(&browser),
    started.nonce,
    started.verifier,
    safe_redirect(query.redirect.as_deref()),
    f64::from(LOGIN_SECONDS),
  )
  .execute(&state.db)
  .await?;
  Ok((cookie, started.url))
}

fn to_login(state: &AppState, jar: CookieJar, error: ApiError) -> Response {
  let message = match error {
    ApiError::Internal(error) => {
      tracing::warn!(error = %format!("{error:#}"), "single sign-on failed");
      "single sign-on failed; try again or ask your administrator".to_owned()
    },
    other => other.to_string(),
  };
  let target = format!(
    "/login?error={}",
    url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
  );
  (jar, [(LOCATION, state.config.link(&target))], StatusCode::SEE_OTHER).into_response()
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CallbackQuery {
  pub code: Option<String>,
  pub state: Option<String>,
  pub error: Option<String>,
  pub error_description: Option<String>,
}

/// Finish a single sign-on.
///
/// Where the provider sends the browser back.
#[utoipa::path(get, path = "/api/v1/auth/sso/callback", tag = "auth", params(CallbackQuery),
  responses((status = 303, description = "Into the app, signed in")))]
async fn sso_callback(
  State(state): State<AppState>,
  Query(query): Query<CallbackQuery>,
  ip: ClientIp,
  headers: axum::http::HeaderMap,
  jar: CookieJar,
) -> Response {
  let user_agent = headers.get(USER_AGENT).and_then(|v| v.to_str().ok()).map(str::to_owned);
  let result = finish(&state, &query, &jar, ip, user_agent).await;
  let jar = jar.remove(Cookie::build(BROWSER_COOKIE).path(COOKIE_PATH));
  match result {
    Ok((session, redirect)) => (
      jar.add(session_cookie(&state, session)),
      [(LOCATION, state.config.link(&redirect))],
      StatusCode::SEE_OTHER,
    )
      .into_response(),
    Err(error) => to_login(&state, jar, error),
  }
}

async fn finish(
  state: &AppState,
  query: &CallbackQuery,
  jar: &CookieJar,
  ip: ClientIp,
  user_agent: Option<String>,
) -> ApiResult<(String, String)> {
  if let Some(error) = &query.error {
    let detail = query.error_description.as_deref().unwrap_or(error);
    return Err(ApiError::BadRequest(format!(
      "the identity provider declined: {detail}"
    )));
  }
  let expired = || ApiError::BadRequest("the sign-in expired or was already used; start again".to_owned());
  let given_state = query.state.as_deref().ok_or_else(expired)?;
  let login = sqlx::query!(
    "UPDATE sso_logins SET used_at = now()
     WHERE state_hash = $1 AND used_at IS NULL AND expires_at > now()
     RETURNING org_id, browser_hash, nonce, verifier, redirect",
    hash_token(given_state),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(expired)?;
  let browser = jar.get(BROWSER_COOKIE).map(|cookie| hash_token(cookie.value()));
  if browser.as_deref() != Some(login.browser_hash.as_slice()) {
    return Err(ApiError::BadRequest(
      "the sign-in was started in another browser; start again here".to_owned(),
    ));
  }
  let code = query
    .code
    .as_deref()
    .ok_or_else(|| ApiError::BadRequest("the identity provider sent no code".to_owned()))?;
  let connection = sqlx::query!(
    "SELECT issuer, client_id, client_secret, jit, default_role, groups_claim FROM sso_connections
     WHERE org_id = $1 AND enabled AND protocol = 'oidc'",
    login.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("single sign-on is off for this organization".to_owned()))?;
  let secret = String::from_utf8(
    state
      .keys
      .open(
        login.org_id,
        crate::crypto::Purpose::SsoClientSecret,
        connection.client_secret.as_deref().unwrap_or_default(),
      )
      .await?,
  )
  .map_err(anyhow::Error::from)?;
  let provider = Provider::discover(
    &state.egress,
    connection.issuer.as_deref().unwrap_or_default(),
    connection.client_id.unwrap_or_default(),
    secret,
    callback_url(state),
  )
  .await
  .map_err(|error| ApiError::Internal(error.into()))?;
  let identity = provider
    .finish(
      &state.egress,
      code,
      &login.verifier,
      &login.nonce,
      &connection.groups_claim,
    )
    .await
    .map_err(|error| {
      tracing::warn!(%error, org = %login.org_id, "an SSO sign-in failed verification");
      ApiError::BadRequest(error.to_string())
    })?;
  let jit = Jit {
    enabled: connection.jit,
    role: connection.default_role.parse()?,
  };
  let client = Client {
    ip: ip.0,
    user_agent: user_agent.clone(),
    mcp: None,
  };
  let user = account_for(state, login.org_id, jit, &identity, &client).await?;
  let session = start_session(
    state,
    user,
    user_agent,
    ip,
    SessionMethod::Sso,
    Some(login.org_id),
    false,
  )
  .await?;
  Ok((session, login.redirect))
}

/// The service provider's metadata.
///
/// The organization as a SAML service provider: its entity ID, which is
/// this address, and its assertion consumer service.
#[utoipa::path(get, path = "/api/v1/auth/saml/{org}/metadata", tag = "auth", params(("org" = String, Path)),
  responses((status = 200, description = "SAML 2.0 metadata", content_type = "application/samlmetadata+xml")))]
async fn saml_metadata(State(state): State<AppState>, Path(org): Path<String>) -> ApiResult<Response> {
  let id = sqlx::query_scalar!(
    "SELECT id FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL",
    org
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  let xml = signing_place(&state, id, &org)
    .await?
    .metadata()
    .map_err(|error| ApiError::Internal(anyhow::anyhow!("{error}")))?;
  Ok(
    (
      [(axum::http::header::CONTENT_TYPE, "application/samlmetadata+xml")],
      xml,
    )
      .into_response(),
  )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct AcsForm {
  /// The provider's response, base64.
  #[serde(rename = "SAMLResponse")]
  pub saml_response: String,
  #[serde(rename = "RelayState", default)]
  pub relay_state: Option<String>,
}

/// Receive a SAML response.
///
/// Where the identity provider posts its response. It is kept with the
/// sign-in it answers, and the browser is sent on to finish it.
#[utoipa::path(post, path = "/api/v1/auth/saml/{org}/acs", tag = "auth", params(("org" = String, Path)),
  request_body(content = AcsForm, content_type = "application/x-www-form-urlencoded"),
  responses((status = 303, description = "On to finish the sign-in")))]
async fn saml_acs(
  State(state): State<AppState>,
  Path(org): Path<String>,
  jar: CookieJar,
  axum::extract::Form(form): axum::extract::Form<AcsForm>,
) -> Response {
  let kept = async {
    let relay = form
      .relay_state
      .as_deref()
      .ok_or_else(|| ApiError::BadRequest("the identity provider sent no RelayState; start again".to_owned()))?;
    if form.saml_response.len() > 2 * crate::saml::MAX_METADATA {
      return Err(ApiError::BadRequest("the SAML response is too large".to_owned()));
    }
    let code = random_token();
    let kept = sqlx::query_scalar!(
      "UPDATE sso_logins l SET saml_response = $3, finish_hash = $4, saml_relay_state = $1
       FROM organizations o
       WHERE l.state_hash = $5 AND o.slug = $2 AND o.id = l.org_id AND l.saml_request_id IS NOT NULL
         AND l.saml_response IS NULL AND l.used_at IS NULL AND l.expires_at > now()
       RETURNING l.id",
      relay,
      org,
      form.saml_response,
      hash_token(&code),
      hash_token(relay),
    )
    .fetch_optional(&state.db)
    .await?;
    kept.ok_or_else(|| ApiError::BadRequest("the sign-in expired or was already used; start again".to_owned()))?;
    Ok(code)
  }
  .await;
  match kept {
    Ok(code) => (
      [(
        LOCATION,
        state.config.link(&format!("/api/v1/auth/sso/saml/finish?code={code}")),
      )],
      StatusCode::SEE_OTHER,
    )
      .into_response(),
    Err(error) => to_login(&state, jar, error),
  }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FinishQuery {
  pub code: String,
}

/// Finish a SAML sign-in.
///
/// Verifies the response the identity provider posted, in the browser
/// that started the sign-in, and starts the session.
#[utoipa::path(get, path = "/api/v1/auth/sso/saml/finish", tag = "auth", params(FinishQuery),
  responses((status = 303, description = "Into the app, signed in")))]
async fn saml_finish(
  State(state): State<AppState>,
  Query(query): Query<FinishQuery>,
  ip: ClientIp,
  headers: axum::http::HeaderMap,
  jar: CookieJar,
) -> Response {
  let user_agent = headers.get(USER_AGENT).and_then(|v| v.to_str().ok()).map(str::to_owned);
  let result = finish_saml(&state, &query.code, &jar, ip, user_agent).await;
  let jar = jar.remove(Cookie::build(BROWSER_COOKIE).path(COOKIE_PATH));
  match result {
    Ok((session, redirect)) => (
      jar.add(session_cookie(&state, session)),
      [(LOCATION, state.config.link(&redirect))],
      StatusCode::SEE_OTHER,
    )
      .into_response(),
    Err(error) => to_login(&state, jar, error),
  }
}

async fn finish_saml(
  state: &AppState,
  code: &str,
  jar: &CookieJar,
  ip: ClientIp,
  user_agent: Option<String>,
) -> ApiResult<(String, String)> {
  let expired = || ApiError::BadRequest("the sign-in expired or was already used; start again".to_owned());
  let login = sqlx::query!(
    r#"UPDATE sso_logins l SET used_at = now()
       FROM organizations o
       WHERE l.finish_hash = $1 AND l.used_at IS NULL AND l.expires_at > now() AND o.id = l.org_id
       RETURNING l.org_id, o.slug, l.browser_hash, l.redirect, l.saml_request_id AS "request_id!",
                 l.saml_response AS "response!", l.saml_relay_state AS "relay_state!""#,
    hash_token(code),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(expired)?;
  let browser = jar.get(BROWSER_COOKIE).map(|cookie| hash_token(cookie.value()));
  if browser.as_deref() != Some(login.browser_hash.as_slice()) {
    return Err(ApiError::BadRequest(
      "the sign-in was started in another browser; start again here".to_owned(),
    ));
  }
  let connection = sqlx::query!(
    "SELECT saml_metadata, saml_email_attribute, saml_name_attribute, jit, default_role, groups_claim
     FROM sso_connections WHERE org_id = $1 AND enabled AND protocol = 'saml'",
    login.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("single sign-on is off for this organization".to_owned()))?;
  let idp = crate::saml::Idp::read(connection.saml_metadata.as_deref().unwrap_or_default())
    .map_err(|error| ApiError::Internal(anyhow::anyhow!("the provider's metadata no longer reads: {error}")))?;
  let accepted = crate::saml::finish(
    &signing_place(state, login.org_id, &login.slug).await?,
    &idp,
    (&login.request_id, &login.relay_state),
    &login.response,
    &crate::saml::Mapping {
      email: connection.saml_email_attribute.as_deref(),
      name: connection.saml_name_attribute.as_deref(),
      groups: &connection.groups_claim,
    },
    std::time::SystemTime::now(),
  )
  .map_err(|error| {
    tracing::warn!(%error, org = %login.org_id, "a SAML sign-in failed verification");
    ApiError::BadRequest(format!("the identity provider's response was refused: {error}"))
  })?;
  for (kind, value, expires_at) in &accepted.seen {
    let fresh = sqlx::query_scalar!(
      "INSERT INTO saml_replay (org_id, kind, value, expires_at) VALUES ($1, $2, $3, $4)
       ON CONFLICT DO NOTHING RETURNING value",
      login.org_id,
      kind,
      value,
      DateTime::<Utc>::from(*expires_at),
    )
    .fetch_optional(&state.db)
    .await?;
    if fresh.is_none() {
      return Err(ApiError::BadRequest(
        "that SAML response was already used; start again".to_owned(),
      ));
    }
  }
  let jit = Jit {
    enabled: connection.jit,
    role: connection.default_role.parse()?,
  };
  let client = Client {
    ip: ip.0,
    user_agent: user_agent.clone(),
    mcp: None,
  };
  let user = account_for(state, login.org_id, jit, &accepted.identity, &client).await?;
  let session = start_session(
    state,
    user,
    user_agent,
    ip,
    SessionMethod::Sso,
    Some(login.org_id),
    false,
  )
  .await?;
  Ok((session, login.redirect))
}

#[derive(Debug, Clone, Copy)]
struct Jit {
  enabled: bool,
  role: Role,
}

/// The account an identity signs in as, and its membership, made or brought
/// up to date: linked by the provider's subject, else by an address in one
/// of the organization's verified domains, else created when the
/// organization provisions just in time.
async fn account_for(state: &AppState, org: Uuid, jit: Jit, identity: &Identity, client: &Client) -> ApiResult<Uuid> {
  let domain = identity.email.rsplit_once('@').map_or_default(|(_, domain)| domain);
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM org_domains WHERE org_id = $1 AND domain = $2 AND verified_at IS NOT NULL) AS "e!""#,
    org,
    domain
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::Forbidden(
      "this address is not in a domain the organization has verified",
    ));
  }
  let mut tx = state.db.begin().await?;
  let user = user_for(&mut tx, org, jit, identity).await?;
  crate::api::auth::claim_unproven(
    &mut tx,
    user,
    audit::Actor {
      user: Some(user),
      key: None,
      method: "sso",
      client: Some(client),
    },
  )
  .await?;
  let groups_before = sqlx::query_scalar!(
    "SELECT groups FROM sso_identities WHERE org_id = $1 AND subject = $2 FOR UPDATE",
    org,
    identity.subject,
  )
  .fetch_optional(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO sso_identities (org_id, subject, user_id, email, groups) VALUES ($1, $2, $3, $4, $5)
     ON CONFLICT (org_id, subject) DO UPDATE SET email = $4, groups = $5, last_login_at = now()",
    org,
    identity.subject,
    user,
    identity.email,
    &identity.groups,
  )
  .execute(&mut *tx)
  .await?;
  join(&mut tx, org, user, jit, identity, client).await?;
  apply_group_roles(&mut tx, org, user, Some(&identity.groups)).await?;
  // A group holds memberships in projects, so new groups move what the
  // person reaches even when their role stays.
  let same_groups = groups_before.is_some_and(|before| {
    let before: std::collections::BTreeSet<&String> = before.iter().collect();
    before == identity.groups.iter().collect()
  });
  if !same_groups {
    crate::events::publish(&mut *tx, org, None, EventKind::AccessUpdated, json!({ "userId": user })).await?;
  }
  audit::write(
    &mut *tx,
    audit::Scope::Org(org),
    audit::Actor {
      user: Some(user),
      key: None,
      method: "sso",
      client: Some(client),
    },
    "sso.signed_in",
    &identity.email,
    json!({ "groups": identity.groups }),
  )
  .await?;
  tx.commit().await?;
  Ok(user)
}

async fn user_for(tx: &mut Transaction<'_, Postgres>, org: Uuid, jit: Jit, identity: &Identity) -> ApiResult<Uuid> {
  let linked = sqlx::query_scalar!(
    "SELECT user_id FROM sso_identities WHERE org_id = $1 AND subject = $2",
    org,
    identity.subject
  )
  .fetch_optional(&mut **tx)
  .await?;
  if let Some(user) = linked {
    return Ok(user);
  }
  let existing = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", identity.email)
    .fetch_optional(&mut **tx)
    .await?;
  if let Some(user) = existing {
    return Ok(user);
  }
  if !jit.enabled {
    return Err(ApiError::Forbidden(
      "you have no account here yet; ask an administrator to invite you",
    ));
  }
  let name = identity
    .name
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .unwrap_or_else(|| identity.email.split('@').next().unwrap_or(""));
  Ok(
    sqlx::query_scalar!(
      "INSERT INTO users (email, name, email_verified_at) VALUES ($1, $2, now()) RETURNING id",
      identity.email,
      name.chars().take(100).collect::<String>(),
    )
    .fetch_one(&mut **tx)
    .await?,
  )
}

/// A membership for the person: the one they have unless it is suspended,
/// else one from a pending invitation, else one in the default role when
/// the organization provisions just in time.
async fn join(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  user: Uuid,
  jit: Jit,
  identity: &Identity,
  client: &Client,
) -> ApiResult<()> {
  let membership = sqlx::query!(
    "SELECT suspended_at FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    org,
    user
  )
  .fetch_optional(&mut **tx)
  .await?;
  if let Some(row) = membership {
    return if row.suspended_at.is_some() {
      Err(ApiError::Forbidden(
        "your access to this organization has been turned off",
      ))
    } else {
      Ok(())
    };
  }
  let invited = sqlx::query!(
    "UPDATE invitations SET accepted_at = now()
     WHERE org_id = $1 AND email = $2 AND accepted_at IS NULL AND expires_at > now() RETURNING id, role",
    org,
    identity.email
  )
  .fetch_optional(&mut **tx)
  .await?;
  let invitation = invited.as_ref().map(|invited| invited.id);
  let role = match invited {
    Some(invited) => invited.role,
    None if jit.enabled => jit.role.as_str().to_owned(),
    None => {
      return Err(ApiError::Forbidden(
        "you are not a member of this organization; ask an administrator to invite you",
      ));
    },
  };
  crate::api::orgs::join(tx, org, user, &role, invitation).await?;
  audit::write(
    &mut **tx,
    audit::Scope::Org(org),
    audit::Actor {
      user: Some(user),
      key: None,
      method: "sso",
      client: Some(client),
    },
    "member.joined",
    user,
    json!({ "via": "sso", "role": role }),
  )
  .await?;
  Ok(())
}

/// Brings a member's organization role in line with the groups the
/// organization maps: the highest role any of their groups grants; failing
/// that, guest if any of their groups is a member of a project, so they
/// reach those projects and nothing else; failing that, the default role.
/// Owners are left alone, and with no mappings nor group memberships at all
/// nothing changes. `claimed` replaces the groups the last sign-in
/// reported; groups SCIM provisioned count alongside them. What the groups
/// hold in projects applies on every request, not here.
pub(crate) async fn apply_group_roles(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  user: Uuid,
  claimed: Option<&[String]>,
) -> ApiResult<()> {
  let mappings = sqlx::query!("SELECT group_name, role FROM group_roles WHERE org_id = $1", org)
    .fetch_all(&mut **tx)
    .await?;
  let in_projects = sqlx::query_scalar!(
    "SELECT DISTINCT group_name AS \"group_name!\" FROM project_members WHERE org_id = $1 AND group_name IS NOT NULL",
    org
  )
  .fetch_all(&mut **tx)
  .await?;
  if mappings.is_empty() && in_projects.is_empty() {
    return Ok(());
  }
  let Some(current) = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    org,
    user
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(());
  };
  if current == Role::Owner.as_str() {
    return Ok(());
  }
  let mut groups: Vec<String> = match claimed {
    Some(claimed) => claimed.to_vec(),
    None => {
      sqlx::query_scalar!(
        r#"SELECT coalesce((SELECT array_agg(DISTINCT g) FROM sso_identities i, unnest(i.groups) g
                          WHERE i.org_id = $1 AND i.user_id = $2), '{}') AS "groups!""#,
        org,
        user
      )
      .fetch_one(&mut **tx)
      .await?
    },
  };
  groups.extend(
    sqlx::query_scalar!(
      "SELECT g.display_name FROM scim_groups g JOIN scim_group_members m ON m.group_id = g.id
       WHERE g.org_id = $1 AND m.user_id = $2",
      org,
      user
    )
    .fetch_all(&mut **tx)
    .await?,
  );
  let mut granted: Option<Role> = None;
  for mapping in mappings.iter().filter(|m| groups.contains(&m.group_name)) {
    let role: Role = mapping.role.parse()?;
    granted = Some(granted.map_or(role, |held| if held.at_least(role) { held } else { role }));
  }
  let role = match granted {
    Some(role) => role,
    None if in_projects.iter().any(|group| groups.contains(group)) => Role::Guest,
    None => {
      let default = sqlx::query_scalar!("SELECT default_role FROM sso_connections WHERE org_id = $1", org)
        .fetch_optional(&mut **tx)
        .await?;
      default.as_deref().unwrap_or("member").parse()?
    },
  };
  if current == role.as_str() {
    return Ok(());
  }
  // The groups now decide the role; a custom role mapped to a group
  // applies through the group on every request.
  sqlx::query!(
    "UPDATE memberships SET role = $3, custom_role_id = NULL WHERE org_id = $1 AND user_id = $2",
    org,
    user,
    role.as_str()
  )
  .execute(&mut **tx)
  .await?;
  crate::events::publish(
    &mut **tx,
    org,
    None,
    EventKind::AccessUpdated,
    json!({ "userId": user }),
  )
  .await?;
  Ok(())
}

/// Refuses a password or social sign-in for an address whose domain an
/// organization has verified and closed to everything but its provider.
/// That organization's owners pass, so a broken provider cannot lock
/// everyone out.
pub(crate) async fn refuse_if_sso_required(state: &AppState, user: Option<Uuid>, email: &str) -> ApiResult<()> {
  let Some((_, domain)) = email.rsplit_once('@') else {
    return Ok(());
  };
  let required = sqlx::query_scalar!(
    r#"SELECT EXISTS (
         SELECT 1 FROM org_domains d JOIN sso_connections s ON s.org_id = d.org_id AND s.enabled AND s.require_sso
         WHERE d.domain = $1 AND d.verified_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM memberships m WHERE m.org_id = d.org_id AND m.user_id = $2
                           AND m.role = 'owner' AND m.suspended_at IS NULL)) AS "e!""#,
    domain.to_lowercase(),
    user,
  )
  .fetch_one(&state.db)
  .await?;
  if required { Err(ApiError::SsoRequired) } else { Ok(()) }
}
