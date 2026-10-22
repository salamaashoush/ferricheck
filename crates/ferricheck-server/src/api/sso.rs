//! Single sign-on through an organization's own `OpenID Connect` provider.
//!
//! An organization proves it owns an email domain with a DNS TXT record;
//! only a proven domain routes sign-in to its provider, accepts identities
//! from it and can be closed to every other way in ("require SSO"). The
//! provider's word is trusted only for addresses in those domains, so one
//! organization's provider can never sign in as somebody else's account.
//!
//! A sign-in in flight lives in `sso_logins`: single use, ten minutes, and
//! bound to the browser that started it by a value only that browser's
//! cookie holds. The nonce and PKCE verifier stay on the server.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::header::{LOCATION, USER_AGENT};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::{Resolver, TokioResolver};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::auth::{session_cookie, start_session};
use crate::api::oauth::safe_redirect;
use crate::api::orgs::{ProjectRole, set_projects};
use crate::api::types::required;
use crate::auth::{Client, ClientIp, OrgAccess, SessionMethod};
use crate::crypto::hash_token;
use crate::error::{ApiError, ApiResult};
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
}

fn callback_url(state: &AppState) -> String {
  state.config.link("/api/v1/auth/sso/callback")
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SsoConnection {
  pub issuer: String,
  pub client_id: String,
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
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = SsoSettings)))]
async fn get_connection(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<SsoSettings>> {
  access.require(Role::Admin)?;
  Ok(Json(SsoSettings {
    connection: load_connection(&state, access.org_id).await?,
    callback_url: callback_url(&state),
  }))
}

async fn load_connection(state: &AppState, org: Uuid) -> ApiResult<Option<SsoConnection>> {
  Ok(
    sqlx::query_as!(
      SsoConnection,
      "SELECT issuer, client_id, enabled, require_sso, jit, default_role, groups_claim, updated_at
       FROM sso_connections WHERE org_id = $1",
      org
    )
    .fetch_optional(&state.db)
    .await?,
  )
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInput {
  /// The issuer URL; its `/.well-known/openid-configuration` must name it.
  pub issuer: String,
  pub client_id: String,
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
}

const fn yes() -> bool {
  true
}

const fn member() -> Role {
  Role::Member
}

/// Sets the organization's provider. Turning it on reads the provider's
/// discovery document first, so a typo fails here rather than at sign-in.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  request_body = ConnectionInput, responses((status = 200, body = SsoSettings)))]
async fn put_connection(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ConnectionInput>,
) -> ApiResult<Json<SsoSettings>> {
  access.require(Role::Admin)?;
  let issuer = valid_issuer(&state, &input.issuer)?;
  let client_id = required("clientId", &input.client_id, 256)?;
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
  let secret = client_secret(&state, access.org_id, input.client_secret.as_deref()).await?;
  if input.require_sso {
    can_require(&state, access.org_id, input.enabled).await?;
  }
  if input.enabled {
    Provider::discover(
      &state.egress,
      &issuer,
      client_id.clone(),
      secret.clone(),
      callback_url(&state),
    )
    .await
    .map_err(|error| ApiError::invalid("issuer", error.to_string()))?;
  }
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "INSERT INTO sso_connections (org_id, issuer, client_id, client_secret, enabled, require_sso, jit, default_role, groups_claim)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     ON CONFLICT (org_id) DO UPDATE SET issuer = $2, client_id = $3, client_secret = $4, enabled = $5, require_sso = $6,
       jit = $7, default_role = $8, groups_claim = $9, updated_at = now()",
    access.org_id,
    issuer,
    client_id,
    state.crypto.seal(secret.as_bytes())?,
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
    &issuer,
    json!({ "enabled": input.enabled, "requireSso": input.require_sso, "jit": input.jit, "defaultRole": input.default_role }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(SsoSettings {
    connection: load_connection(&state, access.org_id).await?,
    callback_url: callback_url(&state),
  }))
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
    .ok_or_else(|| ApiError::invalid("clientSecret", "the client secret is required"))?;
  Ok(String::from_utf8(state.crypto.open(&stored)?).map_err(anyhow::Error::from)?)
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

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/sso", tag = "sso", params(("org" = String, Path)),
  responses((status = 204)))]
async fn delete_connection(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(Role::Admin)?;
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

#[utoipa::path(get, path = "/api/v1/orgs/{org}/domains", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = Vec<DomainClaim>)))]
async fn list_domains(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<DomainClaim>>> {
  access.require(Role::Admin)?;
  let rows = sqlx::query_as!(
    DomainRow,
    r#"SELECT id, domain::text AS "domain!", token, verified_at, created_at FROM org_domains
       WHERE org_id = $1 ORDER BY domain"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows.into_iter().map(DomainClaim::from).collect()))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DomainInput {
  pub domain: String,
}

/// Claims a domain; it counts once the TXT record it names is published and
/// verified.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/domains", tag = "sso", params(("org" = String, Path)),
  request_body = DomainInput, responses((status = 201, body = DomainClaim)))]
async fn add_domain(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<DomainInput>,
) -> ApiResult<(StatusCode, Json<DomainClaim>)> {
  access.require(Role::Admin)?;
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
    ApiError::Conflict(_) => ApiError::Conflict("that domain is already listed".to_owned()),
    other => other,
  })?;
  audit::record(&mut *tx, &access, "domain.added", &domain, json!({})).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(row.into())))
}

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
  access.require(Role::Admin)?;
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
  .await
  .map_err(|error| match ApiError::from(error) {
    ApiError::Conflict(_) => ApiError::Conflict("another organization has already verified this domain".to_owned()),
    other => other,
  })?;
  audit::record(&mut *tx, &access, "domain.verified", &row.domain, json!({})).await?;
  tx.commit().await?;
  Ok(Json(row.into()))
}

/// TXT records at `name`, from the configured nameserver or the system's.
/// A DNS query reaches only the resolver, never the domain's own hosts, so
/// it needs none of the egress client's address checks.
async fn txt_records(state: &AppState, name: &str) -> Result<Vec<String>, String> {
  let resolver: TokioResolver = match &state.config.dns_resolver {
    None => TokioResolver::builder_tokio()
      .and_then(hickory_resolver::ResolverBuilder::build)
      .map_err(|e| e.to_string())?,
    Some(server) => {
      let address =
        ferricheck_core::net::nameserver(server).ok_or_else(|| format!("`{server}` is not a nameserver address"))?;
      let mut nameserver = NameServerConfig::udp_and_tcp(address.ip());
      for connection in &mut nameserver.connections {
        connection.port = address.port();
      }
      Resolver::builder_with_config(
        ResolverConfig::from_parts(None, Vec::new(), vec![nameserver]),
        TokioRuntimeProvider::default(),
      )
      .build()
      .map_err(|e| e.to_string())?
    },
  };
  let query = format!("{}.", name.trim_end_matches('.'));
  match tokio::time::timeout(
    std::time::Duration::from_secs(10),
    resolver.lookup(query, RecordType::TXT),
  )
  .await
  {
    Ok(Ok(lookup)) => Ok(
      lookup
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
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
    ),
    Ok(Err(error)) if error.is_no_records_found() => Ok(Vec::new()),
    Ok(Err(error)) => Err(error.to_string()),
    Err(_) => Err("no answer within 10 seconds".to_owned()),
  }
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/domains/{id}", tag = "sso",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn remove_domain(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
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
  pub role: String,
  /// Set: the role in this project only. Unset: the organization role.
  pub project_id: Option<Uuid>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/group-roles", tag = "sso", params(("org" = String, Path)),
  responses((status = 200, body = Vec<GroupRole>)))]
async fn list_group_roles(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<GroupRole>>> {
  access.require(Role::Admin)?;
  let rows = sqlx::query_as!(
    GroupRole,
    "SELECT id, group_name, role, project_id FROM group_roles WHERE org_id = $1 ORDER BY group_name, project_id NULLS FIRST",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupRoleInput {
  /// As the provider names it: the groups claim's value or the SCIM
  /// group's display name.
  pub group_name: String,
  pub role: Role,
  pub project_id: Option<Uuid>,
}

/// Maps an identity-provider group to a role. Members' access follows at
/// their next sign-in or provisioning update.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/group-roles", tag = "sso", params(("org" = String, Path)),
  request_body = GroupRoleInput, responses((status = 201, body = GroupRole)))]
async fn add_group_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<GroupRoleInput>,
) -> ApiResult<(StatusCode, Json<GroupRole>)> {
  access.require(Role::Admin)?;
  let group = required("groupName", &input.group_name, 256)?;
  if input.role == Role::Owner {
    return Err(ApiError::invalid(
      "role",
      "groups grant admin at most; owners are made by hand",
    ));
  }
  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    GroupRole,
    "INSERT INTO group_roles (org_id, group_name, role, project_id) VALUES ($1, $2, $3, $4)
     RETURNING id, group_name, role, project_id",
    access.org_id,
    group,
    input.role.as_str(),
    input.project_id,
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match ApiError::from(error) {
    ApiError::BadRequest(_) => ApiError::invalid("projectId", "unknown project"),
    ApiError::Conflict(_) => ApiError::Conflict("that group already has a role there".to_owned()),
    other => other,
  })?;
  audit::record(
    &mut *tx,
    &access,
    "group_role.added",
    &group,
    json!({ "role": input.role, "projectId": input.project_id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(row)))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/group-roles/{id}", tag = "sso",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn remove_group_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let group = sqlx::query_scalar!(
    "DELETE FROM group_roles WHERE id = $1 AND org_id = $2 RETURNING group_name",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("group role"))?;
  audit::record(&mut *tx, &access, "group_role.removed", &group, json!({})).await?;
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

/// Finds the identity provider for an address by its domain.
#[utoipa::path(post, path = "/api/v1/auth/sso/discover", tag = "auth", request_body = DiscoverRequest,
  responses((status = 200, body = Discovered), (status = 404, description = "No SSO for that domain")))]
async fn sso_discover(
  State(state): State<AppState>,
  ip: ClientIp,
  Json(body): Json<DiscoverRequest>,
) -> ApiResult<Json<Discovered>> {
  crate::api::auth::attempt(&state, &format!("sso:{:?}", ip.0), "too many attempts, try again later").await?;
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

async fn begin(state: &AppState, org: &str, query: &StartQuery) -> ApiResult<(Cookie<'static>, String)> {
  let connection = sqlx::query!(
    "SELECT s.org_id, s.issuer, s.client_id, s.client_secret FROM sso_connections s
     JOIN organizations o ON o.id = s.org_id WHERE o.slug = $1 AND s.enabled",
    org
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("single sign-on for this organization"))?;
  let secret = String::from_utf8(state.crypto.open(&connection.client_secret)?).map_err(anyhow::Error::from)?;
  let provider = Provider::discover(
    &state.egress,
    &connection.issuer,
    connection.client_id,
    secret,
    callback_url(state),
  )
  .await
  .map_err(|error| ApiError::Internal(error.into()))?;
  let started = provider
    .start(query.email.as_deref())
    .map_err(|error| ApiError::Internal(error.into()))?;
  let browser = {
    let bytes: [u8; 32] = rand::rng().random();
    URL_SAFE_NO_PAD.encode(bytes)
  };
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
  // Lax, so it comes back on the provider's top-level redirect.
  let cookie = Cookie::build((BROWSER_COOKIE, browser))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Lax)
    .path(COOKIE_PATH)
    .max_age(time::Duration::seconds(i64::from(LOGIN_SECONDS)))
    .build();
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
     WHERE org_id = $1 AND enabled",
    login.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("single sign-on is off for this organization".to_owned()))?;
  let secret = String::from_utf8(state.crypto.open(&connection.client_secret)?).map_err(anyhow::Error::from)?;
  let provider = Provider::discover(
    &state.egress,
    &connection.issuer,
    connection.client_id,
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
  let session = start_session(state, user, user_agent, ip, SessionMethod::Sso, Some(login.org_id)).await?;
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
  let domain = identity
    .email
    .rsplit_once('@')
    .map(|(_, domain)| domain)
    .unwrap_or_default();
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
  sqlx::query!(
    "UPDATE users SET email_verified_at = coalesce(email_verified_at, now()) WHERE id = $1",
    user
  )
  .execute(&mut *tx)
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
  let invited = sqlx::query_scalar!(
    "UPDATE invitations SET accepted_at = now()
     WHERE org_id = $1 AND email = $2 AND accepted_at IS NULL AND expires_at > now() RETURNING role",
    org,
    identity.email
  )
  .fetch_optional(&mut **tx)
  .await?;
  let role = match invited {
    Some(role) => role,
    None if jit.enabled => jit.role.as_str().to_owned(),
    None => {
      return Err(ApiError::Forbidden(
        "you are not a member of this organization; ask an administrator to invite you",
      ));
    },
  };
  sqlx::query!(
    "INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, $3)",
    org,
    user,
    role
  )
  .execute(&mut **tx)
  .await?;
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

/// Brings a member's role in line with the groups the organization maps:
/// the highest organization role any of their groups grants; failing that,
/// the projects their groups grant roles in, and nothing else; failing
/// that, the default role. Owners are left alone, and with no mappings at
/// all nothing changes. `claimed` replaces the groups the last sign-in
/// reported; groups SCIM provisioned count alongside them.
pub(crate) async fn apply_group_roles(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  user: Uuid,
  claimed: Option<&[String]>,
) -> ApiResult<()> {
  let mappings = sqlx::query!(
    "SELECT group_name, role, project_id FROM group_roles WHERE org_id = $1",
    org
  )
  .fetch_all(&mut **tx)
  .await?;
  if mappings.is_empty() {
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
  let mut org_role: Option<Role> = None;
  let mut project_roles: Vec<ProjectRole> = Vec::new();
  for mapping in mappings.iter().filter(|m| groups.contains(&m.group_name)) {
    let role: Role = mapping.role.parse()?;
    match mapping.project_id {
      None => org_role = Some(org_role.map_or(role, |held| if held.at_least(role) { held } else { role })),
      Some(project) => match project_roles.iter_mut().find(|p| p.project_id == project) {
        Some(held) if !held.role.at_least(role) => held.role = role,
        Some(_) => {},
        None => project_roles.push(ProjectRole {
          project_id: project,
          role,
        }),
      },
    }
  }
  let (role, projects) = match org_role {
    Some(role) => (role, None),
    None if !project_roles.is_empty() => (Role::Viewer, Some(project_roles)),
    None => {
      let default = sqlx::query_scalar!("SELECT default_role FROM sso_connections WHERE org_id = $1", org)
        .fetch_optional(&mut **tx)
        .await?;
      (default.as_deref().unwrap_or("member").parse()?, None)
    },
  };
  // The restriction goes first: a restricted membership cannot hold a
  // role above member, and lifting it must not wait for the new role.
  if projects.is_none() {
    set_projects(tx, org, user, role, None).await?;
  }
  sqlx::query!(
    "UPDATE memberships SET role = $3 WHERE org_id = $1 AND user_id = $2",
    org,
    user,
    role.as_str()
  )
  .execute(&mut **tx)
  .await?;
  if let Some(projects) = &projects {
    set_projects(tx, org, user, role, Some(projects)).await?;
  }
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
