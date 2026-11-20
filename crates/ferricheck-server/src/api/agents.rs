//! Connected agents: the consent a person gives an MCP client, and the
//! grants that consent leaves behind.
//!
//! The authorization endpoint (`api/authorize.rs`) parks a checked request
//! and sends the browser to the web app, which reads it here, lets the
//! signed-in person pick the organizations and scopes, and approves or
//! denies it. A request for one organization's or project's MCP endpoint
//! is answered for that organization, or that project, alone. Approval is
//! held, in each organization picked, to its two-factor and single sign-on
//! policies as any session is, to what the person's role there allows, and
//! to its agent policy (`agent_policy.rs`). Each grant, revocation and
//! policy change is audited and announced in each organization it touches.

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
use crate::api::types::Page;
use crate::auth::{Actor, Auth, Client, OrgAccess, SessionMethod};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::oauth_client::{self, Kind};
use crate::resource::{McpScope, Resource};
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
  /// An MCP endpoint: only what it forwards accepts its tokens.
  Mcp,
  /// The HTTP API, as the CLI uses it; MCP refuses its tokens.
  Api,
}

/// The organization, and project, an MCP endpoint below `/mcp` names.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointScope {
  pub org: String,
  pub project: Option<String>,
}

fn resource_of(state: &AppState, resource: &str) -> (GrantResource, Option<EndpointScope>) {
  match Resource::parse(&state.config.issuer(), resource) {
    Some(Resource::Api) => (GrantResource::Api, None),
    Some(Resource::Mcp(McpScope { org, project })) => {
      (GrantResource::Mcp, org.map(|org| EndpointScope { org, project }))
    },
    None => (GrantResource::Mcp, None),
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
  /// For one organization's or project's MCP endpoint: the one it reaches,
  /// which is the only organization the person can pick.
  pub endpoint: Option<EndpointScope>,
  /// What the client asked for.
  pub scopes: Vec<Scope>,
  pub expires_at: DateTime<Utc>,
  /// The organizations the person may pick, each with what it lets them
  /// grant.
  pub organizations: Vec<ConsentOrganization>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
  /// The organizations the agent acts in, by slug: at least one, and for
  /// one organization's or project's endpoint that one alone.
  pub orgs: Vec<String>,
  /// What the agent may do; in each organization no more than the
  /// person's role there and its agent policy allow.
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

/// One organization a connected agent acts in.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentOrganization {
  pub slug: String,
  pub name: String,
  /// What it was granted there.
  pub scopes: Vec<Scope>,
  /// The one project it reaches, for one project's MCP endpoint.
  pub project: Option<String>,
  /// Why the organization's agent policy stops it now, if it does.
  pub blocked: Option<String>,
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
  /// The MCP endpoint below `/mcp` it was connected to, if one.
  pub endpoint: Option<EndpointScope>,
  /// What the person asked for, each organization holding no more than its
  /// own `scopes`; in an organization's list, what it holds there.
  pub scopes: Vec<Scope>,
  /// The organizations it acts in: every one for its person, the one an
  /// admin manages for them.
  pub organizations: Vec<AgentOrganization>,
  /// Who authorized it.
  pub user: AgentUser,
  pub mine: bool,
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

/// The project `named` in `org`, when the person reaches it.
async fn reached_project(state: &AppState, org: Uuid, user: Uuid, role: &str, named: &str) -> ApiResult<Option<Uuid>> {
  let Some(project) = crate::auth::resolve_project(state, org, named).await? else {
    return Ok(None);
  };
  let role: Role = role.parse()?;
  let reach = crate::access::person_reach(&state.db, org, user, role).await?;
  Ok(reach.role_in(project.id).map(|_| project.id))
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
  let (resource, endpoint) = resource_of(&state, &row.resource);
  let memberships = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, m.role, o.agents_allowed, o.agent_scopes, o.agent_clients_limited,
              o.agent_client_hosts, o.agent_client_ids
       FROM memberships m JOIN organizations o ON o.id = m.org_id AND o.deletion_requested_at IS NULL
       WHERE m.user_id = $1 AND m.suspended_at IS NULL AND ($2::text IS NULL OR o.slug = $2)
       ORDER BY o.name"#,
    user,
    endpoint.as_ref().map(|endpoint| endpoint.org.as_str()),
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
    let mut blocked = policy.refusal(&membership.name, &row.client_id, &row.name);
    if let Some(project) = endpoint.as_ref().and_then(|endpoint| endpoint.project.as_deref())
      && blocked.is_none()
      && reached_project(&state, membership.id, user, &membership.role, project)
        .await?
        .is_none()
    {
      blocked = Some(format!("you do not reach the project {project} in {}", membership.name));
    }
    organizations.push(ConsentOrganization {
      blocked,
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
    resource,
    endpoint,
    scopes: if requested.is_empty() {
      crate::mcp::offered_scopes()
    } else {
      requested
    },
    expires_at: row.expires_at,
    organizations,
  }))
}

/// What a person may grant an agent in one organization they picked.
struct Picked {
  org: Uuid,
  /// The scopes asked for, cut down to what the person's role there and
  /// its agent policy allow.
  scopes: Vec<String>,
  /// For one project's MCP endpoint, that project.
  project: Option<Uuid>,
}

/// A person allowed to grant an approval in the organizations it picks.
struct Consent {
  user: Uuid,
  orgs: Vec<Picked>,
  /// The organization whose identity provider signed the session in.
  sso_org: Option<Uuid>,
  /// A second factor was presented in the consenting session.
  second_factor: bool,
}

/// The client a pending request comes from.
struct Requester {
  id: String,
  name: String,
  endpoint: Option<EndpointScope>,
}

/// Holds an approval, in each organization it picks, to the policies a
/// session meets on its way into the organization (two-factor, single
/// sign-on), to what the person's role there allows and to its agent
/// policy. Scopes no organization picked lets the person grant are
/// refused; the rest are granted in each organization as far as it allows.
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
  let mut picked: Vec<&str> = body.orgs.iter().map(String::as_str).collect();
  picked.sort_unstable();
  picked.dedup();
  if picked.is_empty() {
    return Err(ApiError::invalid("orgs", "pick at least one organization"));
  }
  if let Some(endpoint) = &client.endpoint
    && picked != [endpoint.org.as_str()]
  {
    return Err(ApiError::invalid(
      "orgs",
      format!(
        "this agent connected to {}'s endpoint, so it acts there alone",
        endpoint.org
      ),
    ));
  }
  if body.scopes.is_empty() {
    return Err(ApiError::invalid("scopes", "pick at least one scope"));
  }
  let asked = Scopes::of(&body.scopes);
  let mut orgs = Vec::with_capacity(picked.len());
  let mut by_role = Scopes::NOTHING;
  let mut by_policy = Scopes::NOTHING;
  let mut caps = Vec::new();
  for slug in picked {
    let one = picking(state, actor, client, body, slug).await?;
    by_role = by_role.union(one.ceiling);
    by_policy = by_policy.union(one.allowed);
    caps.extend(one.cap);
    orgs.push((one.name, one.picked));
  }
  if !by_role.contains(asked) {
    return Err(ApiError::Forbidden(
      "an agent cannot be granted more than your role allows",
    ));
  }
  if !by_policy.contains(asked) {
    return Err(ApiError::Denied(caps.join("; ")));
  }
  if let Some((name, _)) = orgs.iter().find(|(_, picked)| picked.scopes.is_empty()) {
    return Err(ApiError::invalid(
      "scopes",
      format!("none of these scopes may be granted in {name}; leave it out or pick others"),
    ));
  }
  Ok(Consent {
    user: *user_id,
    orgs: orgs.into_iter().map(|(_, picked)| picked).collect(),
    sso_org: (*method == SessionMethod::Sso).then_some(*sso_org).flatten(),
    second_factor: *second_factor,
  })
}

/// One organization an approval picks, held to the policies a session
/// meets on its way in and to its agent policy.
struct PickedOrg {
  name: String,
  picked: Picked,
  /// What the person's role there lets them grant.
  ceiling: Scopes,
  /// That, within the organization's agent policy.
  allowed: Scopes,
  /// The policy's cap, said for a refusal, when it sets one.
  cap: Option<String>,
}

async fn picking(
  state: &AppState,
  actor: &Actor,
  client: &Requester,
  body: &Approval,
  slug: &str,
) -> ApiResult<PickedOrg> {
  let Actor::User { user_id, method, .. } = actor else {
    return Err(ApiError::Forbidden("only a signed-in person can authorize an agent"));
  };
  let membership = sqlx::query!(
    r#"SELECT o.id, o.name, o.require_mfa, m.role, u.email::text AS "email!"
       FROM organizations o
       JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
       JOIN users u ON u.id = m.user_id
       WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
    slug,
    user_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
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
  let project = match client
    .endpoint
    .as_ref()
    .and_then(|endpoint| endpoint.project.as_deref())
  {
    Some(named) => Some(
      reached_project(state, membership.id, *user_id, &membership.role, named)
        .await?
        .ok_or(ApiError::NotFound("project"))?,
    ),
    None => None,
  };
  let ceiling = Scopes::for_role(highest(state, membership.id, *user_id, &membership.role).await?);
  let allowed = ceiling.intersection(policy.cap());
  let cap = (policy.cap() != Scopes::EVERYTHING).then(|| {
    format!(
      "{} lets an agent hold at most {}",
      membership.name,
      policy
        .cap()
        .list()
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(", ")
    )
  });
  let mut held: Vec<String> = body
    .scopes
    .iter()
    .filter(|scope| allowed.contains(Scopes::of(&[**scope])))
    .map(|scope| scope.as_str().to_owned())
    .collect();
  held.sort_unstable();
  held.dedup();
  Ok(PickedOrg {
    name: membership.name,
    picked: Picked {
      org: membership.id,
      scopes: held,
      project,
    },
    ceiling,
    allowed,
    cap,
  })
}

/// Approve an authorization request.
///
/// Grants the client what the person picked, in the organizations they
/// picked, and sends the browser back to it with a single-use code.
#[utoipa::path(post, path = "/api/v1/oauth/requests/{id}/approve", tag = "agents",
  params(("id" = Uuid, Path)), request_body = Approval, responses((status = 200, body = ConsentAnswer)))]
async fn approve(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
  Json(body): Json<Approval>,
) -> ApiResult<Json<ConsentAnswer>> {
  let pending = sqlx::query!(
    "SELECT c.id, c.name, r.resource FROM oauth_requests r JOIN oauth_clients c ON c.id = r.client_id
     WHERE r.id = $1 AND r.expires_at > now() AND r.grant_id IS NULL AND r.denied_at IS NULL",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Gone(EXPIRED.to_owned()))?;
  let requester = Requester {
    id: pending.id,
    name: pending.name,
    endpoint: resource_of(&state, &pending.resource).1,
  };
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
  // `org_id`, the first organization picked, is for the release before,
  // which reads nothing else while a rolling deploy runs it beside this one.
  let grant = sqlx::query_scalar!(
    "INSERT INTO oauth_grants (user_id, client_id, client_name, redirect_uri, scopes, resource, sso_org_id,
                               device_name, second_factor, org_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
    user_id,
    pending.client_id,
    client_name,
    pending.redirect_uri,
    &names,
    pending.resource,
    consent.sso_org,
    pending.device_name,
    consent.second_factor,
    consent.orgs.first().map(|picked| picked.org),
  )
  .fetch_one(&mut *tx)
  .await?;
  let granted = Granted {
    grant,
    user: user_id,
    client_id: &pending.client_id,
    client_name: &client_name,
    redirect_uri: pending.redirect_uri.as_deref(),
    device_name: pending.device_name.as_deref(),
    resource: &pending.resource,
  };
  record_orgs(&mut tx, &state, &client, &granted, &consent.orgs).await?;
  let code = answer_request(
    &mut tx,
    id,
    grant,
    pending.redirect_uri.as_deref(),
    pending.code_challenge.as_deref(),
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

/// A grant just written, as each of its organizations records it.
struct Granted<'a> {
  grant: Uuid,
  user: Uuid,
  client_id: &'a str,
  client_name: &'a str,
  redirect_uri: Option<&'a str>,
  device_name: Option<&'a str>,
  resource: &'a str,
}

/// Names each organization picked on the grant, with what it holds there,
/// audited and announced in each.
async fn record_orgs(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  client: &Client,
  granted: &Granted<'_>,
  orgs: &[Picked],
) -> ApiResult<()> {
  let (resource, endpoint) = resource_of(state, granted.resource);
  for picked in orgs {
    // The row the release before's trigger made for the first organization
    // takes what this one holds.
    sqlx::query!(
      "INSERT INTO oauth_grant_orgs (grant_id, org_id, user_id, project_id, scopes) VALUES ($1, $2, $3, $4, $5)
       ON CONFLICT (grant_id, org_id) DO UPDATE SET project_id = EXCLUDED.project_id, scopes = EXCLUDED.scopes",
      granted.grant,
      picked.org,
      granted.user,
      picked.project,
      &picked.scopes,
    )
    .execute(&mut **tx)
    .await?;
    audit::write(
      &mut **tx,
      AuditScope::Org(picked.org),
      crate::api::auth::person(granted.user, "session", client),
      "agent.authorized",
      granted.grant,
      json!({
        "clientId": granted.client_id,
        "clientName": granted.client_name,
        "scopes": picked.scopes,
        "redirectHost": granted.redirect_uri.map(oauth_client::redirect_host),
        "deviceName": granted.device_name,
        "resource": resource,
        "endpoint": endpoint,
      }),
    )
    .await?;
    crate::events::publish(
      &mut **tx,
      picked.org,
      None,
      EventKind::AgentUpdated,
      json!({ "grantId": granted.grant }),
    )
    .await?;
  }
  Ok(())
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
}

/// One organization of a grant, as the lists show it.
struct GrantOrgRow {
  grant_id: Uuid,
  slug: String,
  name: String,
  scopes: Vec<String>,
  project: Option<String>,
  agents_allowed: bool,
  agent_scopes: Option<Vec<String>>,
  agent_clients_limited: bool,
  agent_client_hosts: Vec<String>,
  agent_client_ids: Vec<String>,
}

/// The grants as the lists show them, each with the organizations among
/// `orgs` it acts in.
fn shown(state: &AppState, grants: Vec<GrantRow>, orgs: &[GrantOrgRow], me: Option<Uuid>) -> Vec<ConnectedAgent> {
  grants
    .into_iter()
    .map(|grant| {
      let organizations = orgs
        .iter()
        .filter(|org| org.grant_id == grant.id)
        .map(|org| AgentOrganization {
          blocked: AgentPolicy::from_columns(
            org.agents_allowed,
            org.agent_scopes.as_deref(),
            org.agent_clients_limited,
            org.agent_client_hosts.clone(),
            org.agent_client_ids.clone(),
          )
          .refusal(&org.name, &grant.client_id, &grant.client_name),
          slug: org.slug.clone(),
          name: org.name.clone(),
          scopes: scopes_of(&org.scopes),
          project: org.project.clone(),
        })
        .collect();
      let (resource, endpoint) = resource_of(state, &grant.resource);
      ConnectedAgent {
        id: grant.id,
        client_host: agent_policy::document_host(&grant.client_id),
        redirect_host: grant.redirect_uri.as_deref().map(oauth_client::redirect_host),
        device_name: grant.device_name,
        resource,
        endpoint,
        client_id: grant.client_id,
        client_name: grant.client_name,
        scopes: scopes_of(&grant.scopes),
        organizations,
        mine: me == Some(grant.user_id),
        user: AgentUser {
          id: grant.user_id,
          name: grant.user_name,
          email: grant.user_email,
        },
        created_at: grant.created_at,
        last_used_at: grant.last_used_at,
      }
    })
    .collect()
}

/// The organizations of `grants`, or of them `org` alone.
async fn grant_orgs(state: &AppState, grants: &[Uuid], org: Option<Uuid>) -> ApiResult<Vec<GrantOrgRow>> {
  Ok(
    sqlx::query_as!(
      GrantOrgRow,
      r#"SELECT go.grant_id, o.slug, o.name, go.scopes, p.slug AS "project?", o.agents_allowed, o.agent_scopes,
                o.agent_clients_limited, o.agent_client_hosts, o.agent_client_ids
         FROM oauth_grant_orgs go
         JOIN organizations o ON o.id = go.org_id AND o.deletion_requested_at IS NULL
         LEFT JOIN projects p ON p.id = go.project_id
         WHERE go.grant_id = ANY($1) AND ($2::uuid IS NULL OR go.org_id = $2)
         ORDER BY o.name"#,
      grants,
      org,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// List the organization's connected agents.
///
/// Every agent connected to the organization, whoever authorized it: the
/// admin's view, which shows each in this organization alone. A person's
/// own agents, in every organization, are at `/me/agents`.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/agents", tag = "agents", params(("org" = String, Path)),
  responses((status = 200, body = Page<ConnectedAgent>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<ConnectedAgent>>> {
  access.require(OrgAction::AgentsManage)?;
  let grants = sqlx::query_as!(
    GrantRow,
    r#"SELECT g.id, g.client_id, g.client_name, g.redirect_uri, g.device_name, g.resource, g.scopes, g.created_at,
              g.last_used_at,
              u.id AS user_id, u.name AS user_name, u.email::text AS "user_email!"
       FROM oauth_grants g JOIN users u ON u.id = g.user_id
       JOIN oauth_grant_orgs go ON go.grant_id = g.id AND go.org_id = $1
       WHERE g.revoked_at IS NULL
       ORDER BY g.id DESC"#,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  let ids: Vec<Uuid> = grants.iter().map(|grant| grant.id).collect();
  let orgs = grant_orgs(&state, &ids, Some(access.org_id)).await?;
  // What the person granted elsewhere is theirs to see, not this admin's.
  let agents = shown(&state, grants, &orgs, access.actor.user_id())
    .into_iter()
    .map(|mut agent| {
      agent.scopes = agent
        .organizations
        .first()
        .map(|org| org.scopes.clone())
        .unwrap_or_default();
      agent
    })
    .collect();
  Ok(Json(Page::all(agents)))
}

/// Disconnect an agent from the organization.
///
/// Takes the organization off any member's agent at once: its tokens stop
/// working here on the next request. An agent left in no organization is
/// disconnected altogether.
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
    "SELECT g.id FROM oauth_grants g JOIN oauth_grant_orgs go ON go.grant_id = g.id AND go.org_id = $2
     WHERE g.id = $1 AND g.revoked_at IS NULL FOR UPDATE OF g",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  if found.is_none() {
    return Err(ApiError::NotFound("connected agent"));
  }
  // An agent acts as its person: one whose person holds more than the
  // caller could give is not theirs to disconnect, unless it is their own.
  let person = sqlx::query!(
    "SELECT g.user_id, m.role, m.custom_role_id FROM oauth_grants g
     JOIN memberships m ON m.user_id = g.user_id AND m.org_id = $2
     WHERE g.id = $1",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(person) = person
    && access.actor.user_id() != Some(person.user_id)
  {
    crate::api::roles::may_replace(&mut tx, &access, person.role.parse()?, person.custom_role_id).await?;
  }
  leave_org(&mut tx, id, access.org_id, audit::Actor::from(&access), "revoked").await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// List your connected agents.
///
/// The person's own agents, each with every organization it acts in.
#[utoipa::path(get, path = "/api/v1/me/agents", tag = "agents",
  responses((status = 200, body = Page<ConnectedAgent>)))]
async fn list_mine(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Page<ConnectedAgent>>> {
  let user = auth.user()?;
  let grants = sqlx::query_as!(
    GrantRow,
    r#"SELECT g.id, g.client_id, g.client_name, g.redirect_uri, g.device_name, g.resource, g.scopes, g.created_at,
              g.last_used_at,
              u.id AS user_id, u.name AS user_name, u.email::text AS "user_email!"
       FROM oauth_grants g JOIN users u ON u.id = g.user_id
       WHERE g.user_id = $1 AND g.revoked_at IS NULL
         AND EXISTS (SELECT 1 FROM oauth_grant_orgs go WHERE go.grant_id = g.id)
       ORDER BY g.id DESC"#,
    user,
  )
  .fetch_all(&state.db)
  .await?;
  let ids: Vec<Uuid> = grants.iter().map(|grant| grant.id).collect();
  let orgs = grant_orgs(&state, &ids, None).await?;
  Ok(Json(Page::all(shown(&state, grants, &orgs, Some(user)))))
}

/// Disconnect one of your agents.
///
/// Disconnects one of the person's own agents, from every organization it
/// acts in.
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
       WHERE c.kind = 'first_party' OR EXISTS (SELECT 1 FROM oauth_grants g JOIN oauth_grant_orgs go ON go.grant_id = g.id
                                               WHERE g.client_id = c.id AND go.org_id = $1)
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
      EventKind::AgentUpdated,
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

/// Revokes a grant and every token issued under it, audited in each of its
/// organizations as `actor` did it for `reason`. False when it was already
/// revoked.
pub(crate) async fn revoke_grant(
  tx: &mut Transaction<'_, Postgres>,
  grant: Uuid,
  actor: audit::Actor<'_>,
  reason: &str,
) -> sqlx::Result<bool> {
  let Some(row) = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL
     RETURNING client_id, client_name",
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
  let orgs = sqlx::query_scalar!("SELECT org_id FROM oauth_grant_orgs WHERE grant_id = $1", grant)
    .fetch_all(&mut **tx)
    .await?;
  for org in orgs {
    announce_revoked(tx, grant, org, actor, &row.client_id, &row.client_name, reason).await?;
  }
  Ok(true)
}

/// Takes `org` off a grant, audited as `actor` did it for `reason`; a
/// grant left in no organization is revoked with its tokens by the table's
/// trigger.
pub(crate) async fn leave_org(
  tx: &mut Transaction<'_, Postgres>,
  grant: Uuid,
  org: Uuid,
  actor: audit::Actor<'_>,
  reason: &str,
) -> sqlx::Result<()> {
  let removed = sqlx::query!(
    "DELETE FROM oauth_grant_orgs go USING oauth_grants g
     WHERE go.grant_id = $1 AND go.org_id = $2 AND g.id = go.grant_id RETURNING g.client_id, g.client_name",
    grant,
    org
  )
  .fetch_optional(&mut **tx)
  .await?;
  if let Some(removed) = removed {
    announce_revoked(tx, grant, org, actor, &removed.client_id, &removed.client_name, reason).await?;
    // The agent's own event stream reads its access again at once.
    crate::events::publish(
      &mut **tx,
      org,
      None,
      EventKind::AccessUpdated,
      json!({ "grantId": grant }),
    )
    .await?;
  }
  Ok(())
}

async fn announce_revoked(
  tx: &mut Transaction<'_, Postgres>,
  grant: Uuid,
  org: Uuid,
  actor: audit::Actor<'_>,
  client_id: &str,
  client_name: &str,
  reason: &str,
) -> sqlx::Result<()> {
  audit::write(
    &mut **tx,
    AuditScope::Org(org),
    actor,
    "agent.revoked",
    grant,
    json!({ "clientId": client_id, "clientName": client_name, "reason": reason }),
  )
  .await?;
  crate::events::publish(
    &mut **tx,
    org,
    None,
    EventKind::AgentUpdated,
    json!({ "grantId": grant }),
  )
  .await
}
