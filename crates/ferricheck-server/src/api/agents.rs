//! Connected agents: the consent a person gives an MCP client, and the
//! grants that consent leaves behind.
//!
//! The authorization endpoint (`api/authorize.rs`) parks a checked request
//! and sends the browser to the web app, which reads it here, lets the
//! signed-in person pick an organization and scopes, and approves or denies
//! it. Approval is held to the organization's two-factor and single sign-on
//! policies as any session is, to what the person's role allows, and to the
//! organization's agent policy (`agent_policy.rs`). Each grant, revocation
//! and policy change is audited and announced to the web app.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::agent_policy::{self, AgentPolicy};
use crate::api::audit::{self, Scope as AuditScope};
use crate::auth::{Actor, Auth, Client, OrgAccess, SessionMethod};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::oauth_client::{self, Kind};
use crate::scopes::{Scope, Scopes};
use crate::state::AppState;

/// Authorization codes.
pub const CODE_PREFIX: &str = "fcod";
const CODE_LIFETIME_SECONDS: f64 = 60.0;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(request))
    .routes(routes!(approve))
    .routes(routes!(deny))
    .routes(routes!(look_up_device))
    .routes(routes!(list))
    .routes(routes!(revoke))
    .routes(routes!(list_mine))
    .routes(routes!(revoke_mine))
    .routes(routes!(get_policy, put_policy))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentClient {
  pub id: String,
  pub name: String,
  pub uri: Option<String>,
  /// The host serving the client's metadata document, which vouches for
  /// its name; `null` for a client that registered itself, whose name is
  /// only its own claim.
  pub host: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentOrganization {
  pub slug: String,
  pub name: String,
  pub role: String,
  /// The scopes the person may grant here: no more than their role holds
  /// and the organization's agent policy allows.
  pub allowed: Vec<Scope>,
  /// Why the organization's agent policy keeps this client out, if it does.
  pub blocked: Option<String>,
}

/// What the tokens of a grant are for (RFC 8707).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GrantResource {
  /// The MCP endpoint: only what `/mcp` forwards accepts its tokens.
  Mcp,
  /// The HTTP API, as the CLI uses it; `/mcp` refuses its tokens.
  Api,
}

impl GrantResource {
  fn of(state: &AppState, resource: &str) -> Self {
    if resource == state.config.api_resource() {
      Self::Api
    } else {
      Self::Mcp
    }
  }
}

/// An agent asking for access, as the consent screen shows it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizationRequest {
  pub id: Uuid,
  pub client: ConsentClient,
  /// `null` for a device authorization, which returns nowhere.
  pub redirect_uri: Option<String>,
  /// Where the browser goes back to.
  pub redirect_host: Option<String>,
  /// The redirect stays on this computer (a loopback address or an app's
  /// own scheme), which any program there could be listening on.
  pub local: bool,
  /// For a device authorization: the code the client shows, for the person
  /// to check against it (RFC 8628 section 5.4).
  pub user_code: Option<String>,
  /// The name the client gives the machine it runs on; its own claim.
  pub device_name: Option<String>,
  pub resource: GrantResource,
  /// What the client asked for.
  pub scopes: Vec<Scope>,
  pub expires_at: DateTime<Utc>,
  pub organizations: Vec<ConsentOrganization>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
  /// The organization's slug.
  pub org: String,
  pub scopes: Vec<Scope>,
}

/// Where the browser goes next: back to the client, or for a device
/// authorization nowhere, since the client is polling.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentAnswer {
  pub redirect_to: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentUser {
  pub id: Uuid,
  pub name: String,
  pub email: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentOrganization {
  pub slug: String,
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedAgent {
  pub id: Uuid,
  pub client_id: String,
  pub client_name: String,
  /// As for [`ConsentClient::host`].
  pub client_host: Option<String>,
  /// `null` for a device authorization.
  pub redirect_host: Option<String>,
  /// The name the client gave the machine it runs on, such as the CLI's
  /// host name; its own claim.
  pub device_name: Option<String>,
  pub resource: GrantResource,
  pub scopes: Vec<Scope>,
  /// The organization it acts in.
  pub organization: AgentOrganization,
  /// Who authorized it.
  pub user: AgentUser,
  pub mine: bool,
  /// Why the organization's agent policy stops it now, if it does.
  pub blocked: Option<String>,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
}

fn scopes_of(names: &[String]) -> Vec<Scope> {
  names.iter().filter_map(|name| name.parse().ok()).collect()
}

/// The highest role a membership holds anywhere, its projects included.
/// The most a person holds anywhere in the organization, which bounds what
/// they may grant an agent: a guest made admin of one project grants an
/// admin's scopes, which reach no further than that project.
async fn highest(state: &AppState, org: Uuid, user: Uuid, role: &str) -> ApiResult<Role> {
  let role: Role = role.parse()?;
  let reach = crate::access::person_reach(&state.db, org, user, role).await?;
  Ok(crate::access::highest(role, &reach))
}

/// `uri` with `params` added to its query, as an authorization response
/// goes back to the client (RFC 9207's `iss` included by the callers).
pub(crate) fn redirect_with(uri: &str, params: &[(&str, &str)]) -> String {
  match url::Url::parse(uri) {
    Ok(mut url) => {
      url.query_pairs_mut().extend_pairs(params);
      url.to_string()
    },
    Err(_) => uri.to_owned(),
  }
}

const EXPIRED: &str = "this authorization request expired or was already answered; start again from your agent";

/// Get an authorization request.
#[utoipa::path(get, path = "/api/v1/oauth/requests/{id}", tag = "agents",
  params(("id" = Uuid, Path)), responses((status = 200, body = AuthorizationRequest)))]
async fn request(
  State(state): State<AppState>,
  auth: Auth,
  Path(id): Path<Uuid>,
) -> ApiResult<Json<AuthorizationRequest>> {
  let user = auth.user()?;
  let row = sqlx::query!(
    "SELECT r.id, r.redirect_uri, r.scopes, r.expires_at, r.user_code, r.device_name, r.resource,
            c.id AS client_id, c.name, c.uri, c.kind
     FROM oauth_requests r JOIN oauth_clients c ON c.id = r.client_id
     WHERE r.id = $1 AND r.expires_at > now() AND r.grant_id IS NULL AND r.denied_at IS NULL",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let memberships = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, m.role, o.agents_allowed, o.agent_scopes, o.agent_clients_limited,
              o.agent_client_hosts, o.agent_client_ids
       FROM memberships m JOIN organizations o ON o.id = m.org_id AND o.deletion_requested_at IS NULL
       WHERE m.user_id = $1 AND m.suspended_at IS NULL ORDER BY o.name"#,
    user
  )
  .fetch_all(&state.db)
  .await?;
  let mut organizations = Vec::with_capacity(memberships.len());
  for membership in memberships {
    let policy = AgentPolicy::from_columns(
      membership.agents_allowed,
      membership.agent_scopes.as_deref(),
      membership.agent_clients_limited,
      membership.agent_client_hosts,
      membership.agent_client_ids,
    );
    let role = highest(&state, membership.id, user, &membership.role).await?;
    organizations.push(ConsentOrganization {
      blocked: policy.refusal(&membership.name, &row.client_id, &row.name),
      allowed: Scopes::for_role(role).intersection(policy.cap()).list(),
      slug: membership.slug,
      name: membership.name,
      role: membership.role,
    });
  }
  let requested = scopes_of(&row.scopes);
  Ok(Json(AuthorizationRequest {
    id: row.id,
    client: ConsentClient {
      host: if row.kind == Kind::MetadataDocument.as_str() {
        agent_policy::document_host(&row.client_id)
      } else if row.kind == Kind::FirstParty.as_str() {
        state.config.public_url.host_str().map(str::to_owned)
      } else {
        None
      },
      id: row.client_id,
      name: row.name,
      uri: row.uri,
    },
    redirect_host: row.redirect_uri.as_deref().map(oauth_client::redirect_host),
    local: row.redirect_uri.as_deref().is_some_and(oauth_client::redirect_is_local),
    redirect_uri: row.redirect_uri,
    user_code: row.user_code.map(|code| format!("{}-{}", &code[..4], &code[4..])),
    device_name: row.device_name,
    resource: GrantResource::of(&state, &row.resource),
    scopes: if requested.is_empty() {
      crate::mcp::offered_scopes()
    } else {
      requested
    },
    expires_at: row.expires_at,
    organizations,
  }))
}

/// A person allowed to grant an approval's scopes in its organization.
struct Consent {
  user: Uuid,
  org: Uuid,
  /// The organization, when its own identity provider signed the session in.
  sso_org: Option<Uuid>,
  /// A second factor was presented in the consenting session.
  second_factor: bool,
}

/// The client a pending request comes from.
struct Requester {
  id: String,
  name: String,
}

/// Holds an approval to the policies a session meets on its way into the
/// organization (two-factor, single sign-on), and to what the person's
/// role there allows, and to the organization's agent policy.
async fn consenting(state: &AppState, actor: &Actor, client: &Requester, body: &Approval) -> ApiResult<Consent> {
  let Actor::User {
    user_id,
    method,
    sso_org,
    second_factor,
    ..
  } = actor
  else {
    return Err(ApiError::Forbidden("only a signed-in person can authorize an agent"));
  };
  let membership = sqlx::query!(
    r#"SELECT o.id, o.name, o.require_mfa, m.role, u.email::text AS "email!"
       FROM organizations o
       JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
       JOIN users u ON u.id = m.user_id
       WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
    body.org,
    user_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  let vouched = *method == SessionMethod::Sso && *sso_org == Some(membership.id);
  if membership.require_mfa && !actor.meets_mfa(membership.id) {
    return Err(ApiError::MfaRequired);
  }
  if *method != SessionMethod::Sso {
    crate::api::sso::refuse_if_sso_required(state, Some(*user_id), &membership.email).await?;
  }
  let policy = agent_policy::load(&state.db, membership.id).await?;
  if let Some(refusal) = policy.refusal(&membership.name, &client.id, &client.name) {
    return Err(ApiError::Denied(refusal));
  }
  if body.scopes.is_empty() {
    return Err(ApiError::invalid("scopes", "pick at least one scope"));
  }
  let asked = Scopes::of(&body.scopes);
  let ceiling = Scopes::for_role(highest(state, membership.id, *user_id, &membership.role).await?);
  if !ceiling.contains(asked) {
    return Err(ApiError::Forbidden(
      "an agent cannot be granted more than your role allows",
    ));
  }
  if !policy.cap().contains(asked) {
    return Err(ApiError::Denied(format!(
      "{} lets an agent hold at most {}",
      membership.name,
      policy
        .cap()
        .list()
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(", ")
    )));
  }
  Ok(Consent {
    user: *user_id,
    org: membership.id,
    sso_org: vouched.then_some(membership.id),
    second_factor: *second_factor,
  })
}

/// Approve an authorization request.
///
/// Grants the client what the person picked, in one organization, and
/// sends the browser back to it with a single-use code.
#[utoipa::path(post, path = "/api/v1/oauth/requests/{id}/approve", tag = "agents",
  params(("id" = Uuid, Path)), request_body = Approval, responses((status = 200, body = ConsentAnswer)))]
async fn approve(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
  Json(body): Json<Approval>,
) -> ApiResult<Json<ConsentAnswer>> {
  let requester = sqlx::query_as!(
    Requester,
    "SELECT c.id, c.name FROM oauth_requests r JOIN oauth_clients c ON c.id = r.client_id
     WHERE r.id = $1 AND r.expires_at > now() AND r.grant_id IS NULL AND r.denied_at IS NULL",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let consent = consenting(&state, &auth.0, &requester, &body).await?;
  let user_id = consent.user;
  let mut names: Vec<String> = body.scopes.iter().map(|scope| scope.as_str().to_owned()).collect();
  names.sort_unstable();
  names.dedup();
  let mut tx = state.db.begin().await?;
  let pending = sqlx::query!(
    "SELECT client_id, redirect_uri, state, code_challenge, resource, device_name FROM oauth_requests
     WHERE id = $1 AND expires_at > now() AND grant_id IS NULL AND denied_at IS NULL FOR UPDATE",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let client_name = sqlx::query_scalar!("SELECT name FROM oauth_clients WHERE id = $1", pending.client_id)
    .fetch_one(&mut *tx)
    .await?;
  let grant = sqlx::query_scalar!(
    "INSERT INTO oauth_grants (org_id, user_id, client_id, client_name, redirect_uri, scopes, resource, sso_org_id,
                               device_name, second_factor)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
    consent.org,
    user_id,
    pending.client_id,
    client_name,
    pending.redirect_uri,
    &names,
    pending.resource,
    consent.sso_org,
    pending.device_name,
    consent.second_factor,
  )
  .fetch_one(&mut *tx)
  .await?;
  let code = answer_request(
    &mut tx,
    id,
    grant,
    pending.redirect_uri.as_deref(),
    pending.code_challenge.as_deref(),
  )
  .await?;
  audit::write(
    &mut *tx,
    AuditScope::Org(consent.org),
    crate::api::auth::person(user_id, "session", &client),
    "agent.authorized",
    grant,
    json!({
      "clientId": pending.client_id,
      "clientName": client_name,
      "scopes": names,
      "redirectHost": pending.redirect_uri.as_deref().map(oauth_client::redirect_host),
      "deviceName": pending.device_name,
      "resource": GrantResource::of(&state, &pending.resource),
    }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    consent.org,
    None,
    "agent.updated",
    json!({ "grantId": grant }),
  )
  .await?;
  tx.commit().await?;
  let (Some(code), Some(redirect_uri)) = (code, pending.redirect_uri) else {
    return Ok(Json(ConsentAnswer { redirect_to: None }));
  };
  let issuer = state.config.issuer();
  let mut params = vec![("code", code.as_str())];
  if let Some(client_state) = pending.state.as_deref() {
    params.push(("state", client_state));
  }
  params.push(("iss", issuer.as_str()));
  Ok(Json(ConsentAnswer {
    redirect_to: Some(redirect_with(&redirect_uri, &params)),
  }))
}

/// Answers an approved request: a redirect gets a single-use code now,
/// which the client redeems with its PKCE verifier; a device's next poll
/// redeems the grant itself.
async fn answer_request(
  tx: &mut Transaction<'_, Postgres>,
  id: Uuid,
  grant: Uuid,
  redirect_uri: Option<&str>,
  challenge: Option<&str>,
) -> sqlx::Result<Option<String>> {
  let (Some(redirect_uri), Some(challenge)) = (redirect_uri, challenge) else {
    sqlx::query!("UPDATE oauth_requests SET grant_id = $2 WHERE id = $1", id, grant)
      .execute(&mut **tx)
      .await?;
    return Ok(None);
  };
  sqlx::query!("DELETE FROM oauth_requests WHERE id = $1", id)
    .execute(&mut **tx)
    .await?;
  let code = new_token(CODE_PREFIX);
  sqlx::query!(
    "INSERT INTO oauth_codes (code_hash, grant_id, code_challenge, redirect_uri, expires_at)
     VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))",
    hash_token(&code),
    grant,
    challenge,
    redirect_uri,
    CODE_LIFETIME_SECONDS,
  )
  .execute(&mut **tx)
  .await?;
  Ok(Some(code))
}

/// Deny an authorization request.
#[utoipa::path(post, path = "/api/v1/oauth/requests/{id}/deny", tag = "agents",
  params(("id" = Uuid, Path)), responses((status = 200, body = ConsentAnswer)))]
async fn deny(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> ApiResult<Json<ConsentAnswer>> {
  auth.user()?;
  let mut tx = state.db.begin().await?;
  let pending = sqlx::query!(
    "SELECT redirect_uri, state FROM oauth_requests
     WHERE id = $1 AND expires_at > now() AND grant_id IS NULL AND denied_at IS NULL FOR UPDATE",
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let Some(redirect_uri) = pending.redirect_uri else {
    // The device learns it at its next poll.
    sqlx::query!("UPDATE oauth_requests SET denied_at = now() WHERE id = $1", id)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    return Ok(Json(ConsentAnswer { redirect_to: None }));
  };
  sqlx::query!("DELETE FROM oauth_requests WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  tx.commit().await?;
  let issuer = state.config.issuer();
  let mut params = vec![("error", "access_denied"), ("error_description", "the person declined")];
  if let Some(client_state) = pending.state.as_deref() {
    params.push(("state", client_state));
  }
  params.push(("iss", issuer.as_str()));
  Ok(Json(ConsentAnswer {
    redirect_to: Some(redirect_with(&redirect_uri, &params)),
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLookup {
  /// As the device shows it; case, spaces and the dash do not matter.
  pub user_code: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRequest {
  /// The authorization request to answer on the consent screen.
  pub request: Uuid,
}

/// A person's lookups of user codes, which are short enough to guess
/// (RFC 8628 section 5.1): ten a minute.
const DEVICE_LOOKUPS: Quota = Quota::per_minute("device", 10);

/// Look up a device code.
///
/// The device authorization a user code names, for the consent screen.
#[utoipa::path(post, path = "/api/v1/oauth/device/lookup", tag = "agents", request_body = DeviceLookup,
  responses((status = 200, body = DeviceRequest)))]
async fn look_up_device(
  State(state): State<AppState>,
  auth: Auth,
  Json(body): Json<DeviceLookup>,
) -> ApiResult<Json<DeviceRequest>> {
  let user = auth.user()?;
  let decision = limiter::take(&state.db, &[(format!("device:{user}"), DEVICE_LOOKUPS)]).await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  let code = crate::api::authorize::normalized_user_code(&body.user_code);
  let request = sqlx::query_scalar!(
    "SELECT id FROM oauth_requests
     WHERE user_code = $1 AND expires_at > now() AND grant_id IS NULL AND denied_at IS NULL",
    code
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| {
    ApiError::invalid(
      "userCode",
      "no sign-in is waiting for that code; check it against your terminal, or start again there",
    )
  })?;
  Ok(Json(DeviceRequest { request }))
}

/// The grants a query returns, as the lists show them.
struct GrantRow {
  id: Uuid,
  client_id: String,
  client_name: String,
  redirect_uri: Option<String>,
  device_name: Option<String>,
  resource: String,
  scopes: Vec<String>,
  created_at: DateTime<Utc>,
  last_used_at: Option<DateTime<Utc>>,
  user_id: Uuid,
  user_name: String,
  user_email: String,
  org_slug: String,
  org_name: String,
  agents_allowed: bool,
  agent_scopes: Option<Vec<String>>,
  agent_clients_limited: bool,
  agent_client_hosts: Vec<String>,
  agent_client_ids: Vec<String>,
}

impl GrantRow {
  fn shown(self, state: &AppState, me: Option<Uuid>) -> ConnectedAgent {
    let policy = AgentPolicy::from_columns(
      self.agents_allowed,
      self.agent_scopes.as_deref(),
      self.agent_clients_limited,
      self.agent_client_hosts,
      self.agent_client_ids,
    );
    ConnectedAgent {
      id: self.id,
      blocked: policy.refusal(&self.org_name, &self.client_id, &self.client_name),
      client_host: agent_policy::document_host(&self.client_id),
      redirect_host: self.redirect_uri.as_deref().map(oauth_client::redirect_host),
      device_name: self.device_name,
      resource: GrantResource::of(state, &self.resource),
      client_id: self.client_id,
      client_name: self.client_name,
      scopes: scopes_of(&self.scopes),
      mine: me == Some(self.user_id),
      organization: AgentOrganization {
        slug: self.org_slug,
        name: self.org_name,
      },
      user: AgentUser {
        id: self.user_id,
        name: self.user_name,
        email: self.user_email,
      },
      created_at: self.created_at,
      last_used_at: self.last_used_at,
    }
  }
}

/// List the organization's connected agents.
///
/// Every agent connected to the organization, whoever authorized it: the
/// admin's view. A person's own agents, in every organization, are at
/// `/me/agents`.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/agents", tag = "agents", params(("org" = String, Path)),
  responses((status = 200, body = Vec<ConnectedAgent>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<ConnectedAgent>>> {
  access.require(OrgAction::AgentsManage)?;
  let rows = sqlx::query_as!(
    GrantRow,
    r#"SELECT g.id, g.client_id, g.client_name, g.redirect_uri, g.device_name, g.resource, g.scopes, g.created_at,
              g.last_used_at,
              u.id AS user_id, u.name AS user_name, u.email::text AS "user_email!",
              o.slug AS org_slug, o.name AS org_name, o.agents_allowed, o.agent_scopes, o.agent_clients_limited,
              o.agent_client_hosts, o.agent_client_ids
       FROM oauth_grants g JOIN users u ON u.id = g.user_id JOIN organizations o ON o.id = g.org_id
       WHERE g.org_id = $1 AND g.revoked_at IS NULL
       ORDER BY g.id DESC"#,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  let me = access.actor.user_id();
  Ok(Json(rows.into_iter().map(|row| row.shown(&state, me)).collect()))
}

/// Disconnect an agent.
///
/// Disconnects any member's agent at once: its tokens stop working on the
/// next request.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/agents/{id}", tag = "agents",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AgentsManage)?;
  let mut tx = state.db.begin().await?;
  let found = sqlx::query_scalar!(
    "SELECT id FROM oauth_grants WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  if found.is_none() || !revoke_grant(&mut tx, id, audit::Actor::from(&access), "revoked").await? {
    return Err(ApiError::NotFound("connected agent"));
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// List your connected agents.
///
/// The person's own agents, in every organization they belong to.
#[utoipa::path(get, path = "/api/v1/me/agents", tag = "agents",
  responses((status = 200, body = Vec<ConnectedAgent>)))]
async fn list_mine(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<ConnectedAgent>>> {
  let user = auth.user()?;
  let rows = sqlx::query_as!(
    GrantRow,
    r#"SELECT g.id, g.client_id, g.client_name, g.redirect_uri, g.device_name, g.resource, g.scopes, g.created_at,
              g.last_used_at,
              u.id AS user_id, u.name AS user_name, u.email::text AS "user_email!",
              o.slug AS org_slug, o.name AS org_name, o.agents_allowed, o.agent_scopes, o.agent_clients_limited,
              o.agent_client_hosts, o.agent_client_ids
       FROM oauth_grants g JOIN users u ON u.id = g.user_id
       JOIN organizations o ON o.id = g.org_id AND o.deletion_requested_at IS NULL
       WHERE g.user_id = $1 AND g.revoked_at IS NULL
       ORDER BY g.id DESC"#,
    user,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(
    rows.into_iter().map(|row| row.shown(&state, Some(user))).collect(),
  ))
}

/// Disconnect one of your agents.
///
/// Disconnects one of the person's own agents, in whichever organization
/// it acts.
#[utoipa::path(delete, path = "/api/v1/me/agents/{id}", tag = "agents",
  params(("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_mine(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  let found = sqlx::query_scalar!(
    "SELECT id FROM oauth_grants WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL FOR UPDATE",
    id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?;
  let actor = crate::api::auth::person(user, "session", &client);
  if found.is_none() || !revoke_grant(&mut tx, id, actor, "revoked").await? {
    return Err(ApiError::NotFound("connected agent"));
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KnownClientKind {
  /// A host serving Client ID Metadata Documents.
  Host,
  /// A client id: a registration, or ferricheck's own CLI.
  Client,
}

/// A client the policy's list may name: one that connected here, one the
/// list names already, or ferricheck's own.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KnownClient {
  pub kind: KnownClientKind,
  /// The host, or the client id.
  pub value: String,
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentPolicyView {
  pub policy: AgentPolicy,
  pub clients: Vec<KnownClient>,
}

async fn policy_view(state: &AppState, org: Uuid) -> ApiResult<AgentPolicyView> {
  let policy = agent_policy::load(&state.db, org).await?;
  let connected = sqlx::query!(
    r#"SELECT DISTINCT ON (c.id) c.id, c.name FROM oauth_clients c
       WHERE c.kind = 'first_party' OR EXISTS (SELECT 1 FROM oauth_grants g WHERE g.client_id = c.id AND g.org_id = $1)
       ORDER BY c.id"#,
    org
  )
  .fetch_all(&state.db)
  .await?;
  let mut clients: Vec<KnownClient> = Vec::new();
  let mut add = |kind: KnownClientKind, value: String, name: String| {
    if !clients.iter().any(|known| known.kind == kind && known.value == value) {
      clients.push(KnownClient { kind, value, name });
    }
  };
  for row in connected {
    match agent_policy::document_host(&row.id) {
      Some(host) => add(KnownClientKind::Host, host, row.name),
      None => add(KnownClientKind::Client, row.id, row.name),
    }
  }
  if let Some(listed) = &policy.clients {
    for host in &listed.hosts {
      add(KnownClientKind::Host, host.clone(), host.clone());
    }
    for id in &listed.ids {
      add(KnownClientKind::Client, id.clone(), id.clone());
    }
  }
  clients.sort_by_key(|client| client.name.to_lowercase());
  Ok(AgentPolicyView { policy, clients })
}

/// Get the agent policy.
///
/// The organization's agent policy, with the clients its list may name.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/agent-policy", tag = "agents", params(("org" = String, Path)),
  responses((status = 200, body = AgentPolicyView)))]
async fn get_policy(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<AgentPolicyView>> {
  access.require(OrgAction::AgentsManage)?;
  Ok(Json(policy_view(&state, access.org_id).await?))
}

/// Replace the agent policy.
///
/// Replaces the organization's agent policy. It applies to every grant at
/// once, at its next use.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/agent-policy", tag = "agents", params(("org" = String, Path)),
  request_body = AgentPolicy, responses((status = 200, body = AgentPolicyView)))]
async fn put_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<AgentPolicy>,
) -> ApiResult<Json<AgentPolicyView>> {
  access.require(OrgAction::AgentsManage)?;
  let policy = checked(body)?;
  let mut tx = state.db.begin().await?;
  let before = agent_policy::load(&mut *tx, access.org_id).await?;
  let scopes: Option<Vec<String>> = policy
    .scopes
    .as_ref()
    .map(|scopes| scopes.iter().map(|scope| scope.as_str().to_owned()).collect());
  let listed = policy.clients.clone().unwrap_or_default();
  sqlx::query!(
    "UPDATE organizations SET agents_allowed = $2, agent_scopes = $3, agent_clients_limited = $4,
       agent_client_hosts = $5, agent_client_ids = $6 WHERE id = $1",
    access.org_id,
    policy.allowed,
    scopes.as_deref(),
    policy.clients.is_some(),
    &listed.hosts,
    &listed.ids,
  )
  .execute(&mut *tx)
  .await?;
  if before != policy {
    audit::write(
      &mut *tx,
      AuditScope::Org(access.org_id),
      audit::Actor::from(&access),
      "agent.policy_updated",
      access.org_id,
      json!({ "before": before, "after": policy }),
    )
    .await?;
    crate::events::publish(
      &mut *tx,
      access.org_id,
      None,
      "agent.updated",
      json!({ "policy": true }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(policy_view(&state, access.org_id).await?))
}

/// A policy as it is stored: scopes deduplicated, hosts in lower case, and
/// a list that names at least one client.
fn checked(mut policy: AgentPolicy) -> ApiResult<AgentPolicy> {
  if let Some(scopes) = &mut policy.scopes {
    if scopes.is_empty() {
      return Err(ApiError::invalid(
        "scopes",
        "pick at least one scope, or leave it to each person's role",
      ));
    }
    let named = std::mem::take(scopes);
    *scopes = Scope::ALL.into_iter().filter(|scope| named.contains(scope)).collect();
  }
  if let Some(clients) = &mut policy.clients {
    for host in &mut clients.hosts {
      let trimmed = host.trim().to_ascii_lowercase();
      if trimmed.is_empty() || trimmed.contains(['/', ':', ' ']) || url::Host::parse(&trimmed).is_err() {
        return Err(ApiError::invalid("clients", format!("{host} is not a host name")));
      }
      *host = trimmed;
    }
    for id in &mut clients.ids {
      let trimmed = id.trim().to_owned();
      if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(ApiError::invalid("clients", "a client id is empty or too long"));
      }
      *id = trimmed;
    }
    clients.hosts.sort_unstable();
    clients.hosts.dedup();
    clients.ids.sort_unstable();
    clients.ids.dedup();
    if clients.hosts.is_empty() && clients.ids.is_empty() {
      return Err(ApiError::invalid(
        "clients",
        "name at least one client, or let any client connect",
      ));
    }
  }
  Ok(policy)
}

/// Revokes a grant and every token issued under it, audited as `actor` did
/// it for `reason`. False when it was already revoked.
pub(crate) async fn revoke_grant(
  tx: &mut Transaction<'_, Postgres>,
  grant: Uuid,
  actor: audit::Actor<'_>,
  reason: &str,
) -> sqlx::Result<bool> {
  let Some(row) = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL
     RETURNING org_id, client_id, client_name",
    grant
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(false);
  };
  sqlx::query!(
    "UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = $1 AND revoked_at IS NULL",
    grant
  )
  .execute(&mut **tx)
  .await?;
  audit::write(
    &mut **tx,
    AuditScope::Org(row.org_id),
    actor,
    "agent.revoked",
    grant,
    json!({ "clientId": row.client_id, "clientName": row.client_name, "reason": reason }),
  )
  .await?;
  crate::events::publish(
    &mut **tx,
    row.org_id,
    None,
    "agent.updated",
    json!({ "grantId": grant }),
  )
  .await?;
  Ok(true)
}
