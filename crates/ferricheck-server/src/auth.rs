//! Who is calling, and with what role in which organization.
//!
//! A browser carries a session cookie; CI, the CLI and agents carry an API key
//! as a bearer token, and an MCP client a person authorized carries an OAuth
//! access token. [`Auth`] resolves each to an [`Actor`]; [`OrgAccess`]
//! additionally resolves the `{org}` path segment, the caller's role in it and
//! the projects it reaches by the rule in [`crate::access`], and refuses a key
//! whose scopes do not cover the route, and [`ProjectAccess`] the `{project}`
//! segment and the caller's role there. Every organization route takes an
//! [`OrgAccess`] and every project route a [`ProjectAccess`], so this is
//! where access is decided.

use axum::extract::{FromRequestParts, MatchedPath, RawPathParams};
use axum::http::request::Parts;
use axum::http::{Method, header};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use ferricheck_core::{ProjectRole, Role};
use uuid::Uuid;

use crate::access::{self, OrgAction, ProjectAction, Reach};
use crate::agent_policy::AgentPolicy;
use crate::crypto::hash_token;
use crate::error::ApiError;
use crate::federation::{CiProvider, Condition};
use crate::limiter::{self, Quota};
use crate::scopes::{Need, Scope, Scopes};
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "fc_session";
pub const API_KEY_PREFIX: &str = "fck";
/// OAuth access tokens, for the MCP endpoint or the API by their grant.
pub const AGENT_TOKEN_PREFIX: &str = "fcoa";

/// How a session was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMethod {
  Password,
  /// GitHub or Google.
  OAuth,
  /// An organization's own identity provider.
  Sso,
}

impl SessionMethod {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Password => "password",
      Self::OAuth => "oauth",
      Self::Sso => "sso",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "oauth" => Self::OAuth,
      "sso" => Self::Sso,
      _ => Self::Password,
    }
  }
}

#[derive(Debug, Clone)]
pub enum Actor {
  User {
    user_id: Uuid,
    session_id: Uuid,
    is_staff: bool,
    method: SessionMethod,
    /// For an SSO session: the organization whose provider signed it in.
    sso_org: Option<Uuid>,
    /// A second factor was presented in this session.
    second_factor: bool,
  },
  ApiKey {
    key_id: Uuid,
    org_id: Uuid,
    /// What handlers check: the key's role, capped at what its scopes
    /// amount to.
    role: Role,
    scopes: Scopes,
    /// The projects the key reaches, capped at what its scopes amount to.
    reach: Reach,
    /// Set for a token a CI job exchanged its OIDC id token for.
    federation: Option<Box<Federation>>,
  },
  /// An OAuth client a person authorized: an MCP client, or the CLI. It
  /// acts as that person in the one organization they picked, with the
  /// scopes they granted cut down to what their role there and the
  /// organization's agent policy still allow.
  Agent {
    grant_id: Uuid,
    user_id: Uuid,
    org_id: Uuid,
    /// The person's role, capped at what the scopes amount to.
    role: Role,
    scopes: Scopes,
    /// The projects the person reaches, capped at what the scopes amount to.
    reach: Reach,
    /// The client's name as registered, which the audit log records as
    /// the MCP client.
    client: String,
  },
}

impl Actor {
  /// The person acting, directly or through an agent they authorized.
  #[must_use]
  pub const fn user_id(&self) -> Option<Uuid> {
    match self {
      Self::User { user_id, .. } | Self::Agent { user_id, .. } => Some(*user_id),
      Self::ApiKey { .. } => None,
    }
  }

  #[must_use]
  pub const fn key_id(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { key_id, .. } => Some(*key_id),
      Self::User { .. } | Self::Agent { .. } => None,
    }
  }

  /// The credential an automated caller presents: its API key, or the
  /// grant behind an agent's token. `None` for a person in the browser.
  #[must_use]
  pub const fn credential(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { key_id, .. } => Some(*key_id),
      Self::Agent { grant_id, .. } => Some(*grant_id),
      Self::User { .. } => None,
    }
  }

  /// Whether a person meets `org`'s two-factor policy: a factor was
  /// presented in the session, or `org`'s own identity provider signed it
  /// in and asked for its own. Another organization's provider vouches for
  /// nothing here. Keys are not held to the policy, and an agent is held to
  /// it when its token is read.
  #[must_use]
  pub fn meets_mfa(&self, org: Uuid) -> bool {
    match self {
      Self::User {
        method,
        sso_org,
        second_factor,
        ..
      } => *second_factor || (*method == SessionMethod::Sso && *sso_org == Some(org)),
      Self::ApiKey { .. } | Self::Agent { .. } => true,
    }
  }

  /// How the audit log names the way this actor reached the API.
  #[must_use]
  pub const fn auth_method(&self, via_mcp: bool) -> &'static str {
    match self {
      Self::User { .. } => "session",
      Self::ApiKey { .. } if via_mcp => "mcp",
      Self::ApiKey {
        federation: Some(_), ..
      } => "oidc",
      Self::ApiKey { .. } => "api_key",
      Self::Agent { .. } => "mcp",
    }
  }
}

/// What an exchanged CI token is bound to: the trust policy that admitted
/// it, as the policy stands now, and the claims its id token carried.
#[derive(Debug, Clone)]
pub struct Federation {
  pub policy: Uuid,
  pub provider: CiProvider,
  /// The environments whose secrets and variables the token may release.
  pub environments: Vec<Uuid>,
  pub claims: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct Auth(pub Actor);

impl Auth {
  /// Routes that only make sense for a person (profile, organization list).
  pub fn user(&self) -> Result<Uuid, ApiError> {
    match &self.0 {
      Actor::User { user_id, .. } => Ok(*user_id),
      Actor::ApiKey { .. } => Err(ApiError::Forbidden("API keys cannot use this endpoint")),
      Actor::Agent { .. } => Err(ApiError::Forbidden("agents cannot use this endpoint")),
    }
  }
}

impl FromRequestParts<AppState> for Auth {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    if let Some(cached) = parts.extensions.get::<Self>() {
      return Ok(cached.clone());
    }
    let (actor, buckets) = if let Some(token) = bearer(parts) {
      if token.starts_with(AGENT_TOKEN_PREFIX) {
        // A token's audience is the resource its grant names (RFC 8707):
        // an MCP token only on what `/mcp` forwards in-process and the
        // session endpoints its tools hand the agent, an API token on the
        // API but never through `/mcp`.
        let mcp = state.config.mcp_resource();
        let api = state.config.api_resource();
        let audiences = if parts.extensions.get::<McpClient>().is_some() {
          vec![mcp]
        } else if parts.extensions.get::<AgentAudience>().is_some() {
          vec![mcp, api]
        } else {
          vec![api]
        };
        agent(state, token, &audiences).await?
      } else {
        api_key(state, token).await?
      }
    } else {
      let jar = CookieJar::from_headers(&parts.headers);
      let token = jar
        .get(SESSION_COOKIE)
        .ok_or(ApiError::Unauthenticated)?
        .value()
        .to_owned();
      check_origin(parts, state)?;
      session(state, &token).await?
    };
    let decision = limiter::take(&state.db, &buckets).await?;
    let allowed = decision.allowed;
    let retry_after = decision.retry_after;
    if let Some(slot) = parts.extensions.get::<limiter::Slot>() {
      slot.fill(decision);
    }
    if !allowed {
      return Err(ApiError::RateLimited(retry_after));
    }
    let auth = Self(actor);
    parts.extensions.insert(auth.clone());
    Ok(auth)
  }
}

/// A person in the browser is held to a budget of their own, generous
/// enough for the web app, so a script riding a session cookie cannot
/// starve the server.
const SESSION_QUOTA: Quota = Quota::per_minute("user", 1200);

pub(crate) fn bearer(parts: &Parts) -> Option<&str> {
  parts
    .headers
    .get(header::AUTHORIZATION)?
    .to_str()
    .ok()?
    .strip_prefix("Bearer ")
    .map(str::trim)
}

/// A cookie rides along on any request the browser makes, so a write that
/// relies on one must prove it came from our own pages.
fn check_origin(parts: &Parts, state: &AppState) -> Result<(), ApiError> {
  if matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
    return Ok(());
  }
  let origin = parts.headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
  let same_site = parts
    .headers
    .get("sec-fetch-site")
    .and_then(|value| value.to_str().ok())
    .is_some_and(|site| site == "same-origin");
  match origin {
    Some(origin) if origin == state.config.public_origin() => Ok(()),
    None if same_site => Ok(()),
    _ => Err(ApiError::Forbidden("cross-origin request refused")),
  }
}

async fn session(state: &AppState, token: &str) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  let row = sqlx::query!(
    r#"SELECT s.id, s.user_id, s.last_seen_at, s.method, s.sso_org_id, s.second_factor, u.is_staff
       FROM sessions s JOIN users u ON u.id = s.user_id
       WHERE s.token_hash = $1 AND s.expires_at > now()"#,
    hash_token(token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  touch_session(state, row.id, row.last_seen_at);
  Ok((
    Actor::User {
      user_id: row.user_id,
      session_id: row.id,
      is_staff: row.is_staff,
      method: SessionMethod::parse(&row.method),
      sso_org: row.sso_org_id,
      second_factor: row.second_factor,
    },
    vec![(format!("user:{}", row.user_id), SESSION_QUOTA)],
  ))
}

/// Records activity at most every five minutes, off the request path.
fn touch_session(state: &AppState, id: Uuid, last_seen: DateTime<Utc>) {
  if Utc::now() - last_seen < chrono::Duration::minutes(5) {
    return;
  }
  let db = state.db.clone();
  tokio::spawn(async move {
    if let Err(error) = sqlx::query!("UPDATE sessions SET last_seen_at = now() WHERE id = $1", id)
      .execute(&db)
      .await
    {
      tracing::debug!(%error, "session touch failed");
    }
  });
}

/// What a bearer token is worth before any route looks at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bearer {
  /// It could authenticate.
  Live,
  /// Unknown, expired, revoked, or issued for another audience.
  Dead,
  /// Live, but the organization's agent policy refuses it, for this reason.
  Refused(String),
}

/// Whether a bearer token could authenticate at all: an API key or an OAuth
/// access token for this server's MCP endpoint, unexpired and unrevoked.
/// The MCP endpoint challenges any other, so its client signs in again.
pub async fn bearer_live(state: &AppState, token: &str) -> sqlx::Result<Bearer> {
  if token.starts_with(AGENT_TOKEN_PREFIX) {
    let grant = sqlx::query_scalar!(
      "SELECT g.id FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id
       WHERE t.token_hash = $1 AND t.kind = 'access' AND t.revoked_at IS NULL AND t.expires_at > now()
         AND g.revoked_at IS NULL AND g.resource = $2",
      hash_token(token),
      state.config.mcp_resource(),
    )
    .fetch_optional(&state.db)
    .await?;
    let Some(grant) = grant else {
      return Ok(Bearer::Dead);
    };
    Ok(match crate::agent_policy::grant_refusal(&state.db, grant).await? {
      Some(reason) => Bearer::Refused(reason),
      None => Bearer::Live,
    })
  } else if token.starts_with(API_KEY_PREFIX) {
    let live = sqlx::query_scalar!(
      r#"SELECT EXISTS (
           SELECT 1 FROM api_keys WHERE token_hash = $1 AND revoked_at IS NULL
             AND (expires_at IS NULL OR expires_at > now())) AS "e!""#,
      hash_token(token),
    )
    .fetch_one(&state.db)
    .await?;
    Ok(if live { Bearer::Live } else { Bearer::Dead })
  } else {
    Ok(Bearer::Dead)
  }
}

/// A live key, as [`key_actor`] needs it.
struct KeyRow {
  id: Uuid,
  org_id: Uuid,
  role: String,
  scopes: Option<Vec<String>>,
  last_used_at: Option<DateTime<Utc>>,
  plan: String,
  oidc_claims: Option<serde_json::Value>,
  policy_id: Option<Uuid>,
  provider: Option<String>,
  policy_project: Option<Uuid>,
  policy_scopes: Option<Vec<String>>,
  policy_environments: Option<Vec<Uuid>>,
  policy_conditions: Option<serde_json::Value>,
}

/// A key is held to its own budget and to its organization's, which all of
/// the organization's keys share; both come from the plan.
async fn api_key(state: &AppState, token: &str) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  if !token.starts_with(API_KEY_PREFIX) {
    return Err(ApiError::Unauthenticated);
  }
  let row = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.org_id, k.role, k.scopes, k.last_used_at, o.plan, k.oidc_claims,
              p.id AS "policy_id?", p.provider AS "provider?", p.project_id AS "policy_project?",
              p.scopes AS "policy_scopes?",
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id) AS "policy_environments?",
              p.conditions AS "policy_conditions?"
       FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN trust_policies p ON p.id = k.trust_policy_id AND p.enabled AND EXISTS (
         SELECT 1 FROM projects pr WHERE pr.id = p.project_id AND pr.archived_at IS NULL AND pr.deleted_at IS NULL)
       WHERE k.token_hash = $1 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())"#,
    hash_token(token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  key_actor(state, row).await
}

/// The key `key` of `org` as it stands now, for a credential it handed
/// out that outlives the request (a session's connect URL): `None` once it
/// is revoked or expired, or its trust policy no longer holds.
async fn key_now(state: &AppState, org: Uuid, key: Uuid) -> Result<Option<Actor>, ApiError> {
  let row = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.org_id, k.role, k.scopes, k.last_used_at, o.plan, k.oidc_claims,
              p.id AS "policy_id?", p.provider AS "provider?", p.project_id AS "policy_project?",
              p.scopes AS "policy_scopes?",
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id) AS "policy_environments?",
              p.conditions AS "policy_conditions?"
       FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN trust_policies p ON p.id = k.trust_policy_id AND p.enabled AND EXISTS (
         SELECT 1 FROM projects pr WHERE pr.id = p.project_id AND pr.archived_at IS NULL AND pr.deleted_at IS NULL)
       WHERE k.id = $1 AND k.org_id = $2 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())"#,
    key,
    org,
  )
  .fetch_optional(&state.db)
  .await?;
  let Some(row) = row else {
    return Ok(None);
  };
  match key_actor(state, row).await {
    Ok((actor, _)) => Ok(Some(actor)),
    Err(ApiError::Unauthenticated) => Ok(None),
    Err(error) => Err(error),
  }
}

/// Who minted a credential a request handed out, as recorded beside it:
/// the person, the agent's grant they acted through, or the key.
#[derive(Debug, Clone, Copy)]
pub struct Minter {
  pub user: Option<Uuid>,
  pub key: Option<Uuid>,
  pub grant: Option<Uuid>,
}

/// What `minter` holds in `project` of `org` now: its role there and what
/// its credential may do. `None` once it holds nothing there: a person no
/// longer an active member or no longer reaching the project, a key
/// revoked, expired or taken off it, an agent whose grant was revoked.
pub async fn standing_now(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  minter: Minter,
) -> Result<Option<(ProjectRole, Scopes)>, ApiError> {
  if let Some(key) = minter.key {
    return Ok(key_now(state, org, key).await?.and_then(|actor| match actor {
      Actor::ApiKey { reach, scopes, .. } => reach.role_in(project).map(|role| (role, scopes)),
      Actor::User { .. } | Actor::Agent { .. } => None,
    }));
  }
  let Some(user) = minter.user else {
    return Ok(None);
  };
  if let Some(grant) = minter.grant {
    let live = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM oauth_grants WHERE id = $1 AND org_id = $2 AND user_id = $3
                        AND revoked_at IS NULL) AS "live!""#,
      grant,
      org,
      user
    )
    .fetch_one(&state.db)
    .await?;
    if !live {
      return Ok(None);
    }
  }
  let role = sqlx::query_scalar!(
    "SELECT m.role FROM memberships m JOIN organizations o ON o.id = m.org_id AND o.deletion_requested_at IS NULL
     WHERE m.org_id = $1 AND m.user_id = $2 AND m.suspended_at IS NULL",
    org,
    user
  )
  .fetch_optional(&state.db)
  .await?;
  let Some(role) = role else {
    return Ok(None);
  };
  let role: Role = role.parse()?;
  let reach = access::person_reach(&state.db, org, user, role).await?;
  Ok(reach.role_in(project).map(|role| (role, Scopes::EVERYTHING)))
}

async fn key_actor(state: &AppState, row: KeyRow) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  if row
    .last_used_at
    .is_none_or(|at| Utc::now() - at > chrono::Duration::minutes(5))
  {
    let db = state.db.clone();
    let id = row.id;
    tokio::spawn(async move {
      let _ = sqlx::query!("UPDATE api_keys SET last_used_at = now() WHERE id = $1", id)
        .execute(&db)
        .await;
    });
  }
  let limits = crate::plans::limits(&row.plan);
  let buckets = vec![
    (
      format!("key:{}", row.id),
      Quota::per_minute("key", limits.key_requests_per_minute),
    ),
    (
      format!("org:{}", row.org_id),
      Quota::per_minute("org", limits.org_requests_per_minute),
    ),
  ];
  if let Some(claims) = row.oidc_claims {
    let policy = FederatedPolicy {
      id: row.policy_id,
      provider: row.provider,
      project: row.policy_project,
      scopes: row.policy_scopes,
      environments: row.policy_environments,
      conditions: row.policy_conditions,
    };
    return Ok((federated(row.id, row.org_id, claims, policy)?, buckets));
  }
  let role: Role = row.role.parse()?;
  let reach = access::key_reach(&state.db, row.org_id, row.id, role).await?;
  let explicit = row.scopes.as_deref().map(parse_scopes).transpose()?;
  let scopes = access::key_scopes(role, &reach, explicit.as_deref());
  Ok((
    Actor::ApiKey {
      key_id: row.id,
      org_id: row.org_id,
      role: lower(role, scopes.role()),
      scopes,
      reach: reach.capped(access::scope_cap(scopes)),
      federation: None,
    },
    buckets,
  ))
}

fn parse_scopes(names: &[String]) -> Result<Vec<Scope>, ApiError> {
  Ok(
    names
      .iter()
      .map(|name| name.parse::<Scope>())
      .collect::<Result<_, _>>()?,
  )
}

/// The trust policy behind an exchanged token, each field absent when the
/// policy is gone or switched off.
struct FederatedPolicy {
  id: Option<Uuid>,
  provider: Option<String>,
  project: Option<Uuid>,
  scopes: Option<Vec<String>>,
  environments: Option<Vec<Uuid>>,
  conditions: Option<serde_json::Value>,
}

/// An exchanged token acts with what its trust policy grants now, not what
/// it granted at the exchange, and only while the claims it was issued for
/// still meet the policy's conditions: narrowing or switching off a policy
/// takes effect on the next request.
fn federated(key: Uuid, org: Uuid, claims: serde_json::Value, policy: FederatedPolicy) -> Result<Actor, ApiError> {
  let (Some(id), Some(provider), Some(project), Some(scopes), Some(environments), Some(conditions)) = (
    policy.id,
    policy.provider,
    policy.project,
    policy.scopes,
    policy.environments,
    policy.conditions,
  ) else {
    return Err(ApiError::Unauthenticated);
  };
  let conditions: Vec<Condition> = serde_json::from_value(conditions).map_err(anyhow::Error::from)?;
  let serde_json::Value::Object(claims) = claims else {
    return Err(ApiError::Unauthenticated);
  };
  if crate::federation::unmet(&conditions, &claims).is_some() {
    return Err(ApiError::Unauthenticated);
  }
  let provider = CiProvider::parse(&provider).ok_or(ApiError::Unauthenticated)?;
  let scopes = Scopes::of(&parse_scopes(&scopes)?);
  Ok(Actor::ApiKey {
    key_id: key,
    org_id: org,
    role: Role::Guest,
    scopes,
    reach: Reach::Only {
      ids: vec![project],
      roles: vec![access::scope_cap(scopes)],
    },
    federation: Some(Box::new(Federation {
      policy: id,
      provider,
      environments,
      claims,
    })),
  })
}

/// An OAuth access token: live, issued for one of `audiences`, under a
/// grant that still stands, for a person still an active
/// member of the grant's organization. The organization's two-factor policy
/// applies as it does to the person's own sessions, and its agent policy as
/// it stands now: off or a client off its list refuses the token, and its
/// scope cap narrows it like the person's role.
async fn agent(state: &AppState, token: &str, audiences: &[String]) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  let row = sqlx::query!(
    r#"SELECT g.id, g.user_id, g.org_id, g.client_id, g.client_name, g.sso_org_id, g.second_factor, g.last_used_at,
              t.scopes, o.name AS org_name, o.plan, o.require_mfa, o.agents_allowed, o.agent_scopes,
              o.agent_clients_limited, o.agent_client_hosts, o.agent_client_ids, m.role
       FROM oauth_tokens t
       JOIN oauth_grants g ON g.id = t.grant_id AND g.revoked_at IS NULL AND g.resource = ANY($2)
       JOIN organizations o ON o.id = g.org_id AND o.deletion_requested_at IS NULL
       JOIN memberships m ON m.org_id = g.org_id AND m.user_id = g.user_id AND m.suspended_at IS NULL
       WHERE t.token_hash = $1 AND t.kind = 'access' AND t.revoked_at IS NULL AND t.expires_at > now()"#,
    hash_token(token),
    audiences,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  if row.require_mfa && !row.second_factor && row.sso_org_id != Some(row.org_id) {
    return Err(ApiError::MfaRequired);
  }
  let policy = AgentPolicy::from_columns(
    row.agents_allowed,
    row.agent_scopes.as_deref(),
    row.agent_clients_limited,
    row.agent_client_hosts,
    row.agent_client_ids,
  );
  if let Some(refusal) = policy.refusal(&row.org_name, &row.client_id, &row.client_name) {
    return Err(ApiError::Denied(refusal));
  }
  if row
    .last_used_at
    .is_none_or(|at| Utc::now() - at > chrono::Duration::minutes(5))
  {
    let db = state.db.clone();
    let id = row.id;
    tokio::spawn(async move {
      let _ = sqlx::query!("UPDATE oauth_grants SET last_used_at = now() WHERE id = $1", id)
        .execute(&db)
        .await;
    });
  }
  let member: Role = row.role.parse()?;
  let reach = access::person_reach(&state.db, row.org_id, row.user_id, member).await?;
  let granted = row
    .scopes
    .iter()
    .map(|name| name.parse::<Scope>())
    .collect::<Result<Vec<_>, _>>()?;
  let scopes = Scopes::of(&granted)
    .intersection(Scopes::for_role(access::highest(member, &reach)))
    .intersection(policy.cap());
  let limits = crate::plans::limits(&row.plan);
  Ok((
    Actor::Agent {
      grant_id: row.id,
      user_id: row.user_id,
      org_id: row.org_id,
      role: lower(member, scopes.role()),
      scopes,
      reach: reach.capped(access::scope_cap(scopes)),
      client: row.client_name,
    },
    vec![
      (
        format!("agent:{}", row.id),
        Quota::per_minute("key", limits.key_requests_per_minute),
      ),
      (
        format!("org:{}", row.org_id),
        Quota::per_minute("org", limits.org_requests_per_minute),
      ),
    ],
  ))
}

const fn lower(a: Role, b: Role) -> Role {
  if a.at_least(b) { b } else { a }
}

/// The caller's access to the organization named by the `{org}` path segment.
#[derive(Debug, Clone)]
pub struct OrgAccess {
  pub org_id: Uuid,
  pub slug: String,
  pub role: Role,
  pub actor: Actor,
  pub client: Client,
  /// The projects the caller reaches, by [`access::standing`].
  pub reach: Reach,
  /// What the credential may do: everything for a person in the browser.
  scopes: Scopes,
  members_create_projects: bool,
}

impl OrgAccess {
  /// An organization-wide action.
  pub fn require(&self, action: OrgAction) -> Result<(), ApiError> {
    if !self.role.at_least(action.role(self.members_create_projects)) {
      return Err(ApiError::Forbidden(action.denial(self.members_create_projects)));
    }
    if !self.scopes.allows(action.scope()) {
      return Err(ApiError::MissingScope(action.scope()));
    }
    Ok(())
  }

  /// The organization-wide actions the caller may take.
  #[must_use]
  pub fn can(&self) -> Vec<OrgAction> {
    OrgAction::ALL
      .iter()
      .copied()
      .filter(|action| self.require(*action).is_ok())
      .collect()
  }

  /// For the few routes whose body decides what they do (a bulk action
  /// that runs checks), the scope that action needs beyond the route's own.
  pub fn require_scope(&self, scope: Scope) -> Result<(), ApiError> {
    if self.scopes.allows(scope) {
      Ok(())
    } else {
      Err(ApiError::MissingScope(scope))
    }
  }

  /// Whether the caller may have `environment`'s secrets and variables
  /// released into work it starts. Every caller may, except an exchanged CI
  /// token whose trust policy does not name the environment.
  pub fn release_environment(&self, environment: Option<Uuid>) -> Result<(), ApiError> {
    match (&self.actor, environment) {
      (
        Actor::ApiKey {
          federation: Some(federation),
          ..
        },
        Some(environment),
      ) if !federation.environments.contains(&environment) => Err(ApiError::Forbidden(
        "this CI token's trust policy does not release that environment's secrets and variables",
      )),
      _ => Ok(()),
    }
  }

  /// The caller's role in `project`, if they reach it at all.
  #[must_use]
  pub fn role_in(&self, project: Uuid) -> Option<ProjectRole> {
    self.reach.role_in(project)
  }

  /// Whether the caller may take `action` in `project`, for aggregates
  /// that cross projects and for the `can` of a project the request did
  /// not name in its path.
  #[must_use]
  pub fn may(&self, project: Uuid, action: ProjectAction) -> bool {
    self
      .role_in(project)
      .is_some_and(|role| self.permits(role, action).is_ok())
  }

  fn permits(&self, role: ProjectRole, action: ProjectAction) -> Result<(), ApiError> {
    if !role.at_least(action.role()) {
      return Err(ApiError::Forbidden(action.denial()));
    }
    if !self.scopes.allows(action.scope()) {
      return Err(ApiError::MissingScope(action.scope()));
    }
    Ok(())
  }

  /// The actions the caller may take in a project it reaches.
  #[must_use]
  pub fn can_in(&self, project: Uuid) -> Vec<ProjectAction> {
    self.role_in(project).map(|role| self.can_as(role)).unwrap_or_default()
  }

  /// The actions `role` allows in a project under this credential's
  /// scopes: what the caller may do in a project it has just been given.
  #[must_use]
  pub fn can_as(&self, role: ProjectRole) -> Vec<ProjectAction> {
    ProjectAction::ALL
      .iter()
      .copied()
      .filter(|action| self.permits(role, *action).is_ok())
      .collect()
  }

  /// Refuses a caller who may take `action` in no project, for the
  /// organization routes that serve project work (shipping a suite's files
  /// before the run names its project).
  pub fn allow_somewhere(&self, action: ProjectAction) -> Result<(), ApiError> {
    let somewhere = match &self.reach {
      Reach::Every(role) => self.permits(*role, action).is_ok(),
      Reach::Only { roles, .. } => roles.iter().any(|role| self.permits(*role, action).is_ok()),
    };
    if somewhere {
      Ok(())
    } else {
      Err(ApiError::Forbidden(action.denial()))
    }
  }

  /// The projects the caller reaches, for the aggregates that cross them:
  /// `($n::uuid[] IS NULL OR project_id = ANY($n))`.
  #[must_use]
  pub fn reachable(&self) -> Option<&[Uuid]> {
    self.reach.ids()
  }

  /// Whether the caller reaches what belongs to the organization and no
  /// project (a status page, an organization-wide window): everyone but a
  /// guest, who reaches only the projects it was given.
  #[must_use]
  pub fn org_wide(&self) -> bool {
    self.role.at_least(Role::Viewer)
  }
}

impl OrgAccess {
  /// What the caller reaches among the organization's deleted projects, by
  /// the same rule, for restoring one before it is purged.
  pub async fn deleted_reach(&self, state: &AppState) -> Result<Reach, ApiError> {
    let reach = match &self.actor {
      Actor::ApiKey {
        federation: Some(_), ..
      } => Reach::Only {
        ids: Vec::new(),
        roles: Vec::new(),
      },
      Actor::ApiKey { key_id, .. } => {
        access::key_reach_among(&state.db, self.org_id, *key_id, self.role, access::Among::Deleted).await?
      },
      Actor::User { user_id, .. } | Actor::Agent { user_id, .. } => {
        access::person_reach_among(&state.db, self.org_id, *user_id, self.role, access::Among::Deleted).await?
      },
    };
    Ok(reach.capped(access::scope_cap(self.scopes)))
  }

  /// Resolves the caller's role and reach again, for a long-lived request
  /// (the event stream) that outlives a change to either. A credential that
  /// no longer authenticates is left as it was; whoever holds the request
  /// checks that separately.
  pub async fn refresh(&mut self, state: &AppState) -> Result<(), ApiError> {
    let person = match &self.actor {
      Actor::User { user_id, .. } | Actor::Agent { user_id, .. } => Some(*user_id),
      Actor::ApiKey { .. } => None,
    };
    match (&self.actor, person) {
      (
        Actor::ApiKey {
          key_id,
          federation: None,
          ..
        },
        _,
      ) => {
        let role = sqlx::query_scalar!("SELECT role FROM api_keys WHERE id = $1", key_id)
          .fetch_optional(&state.db)
          .await?;
        if let Some(role) = role {
          let role: Role = role.parse()?;
          let reach = access::key_reach(&state.db, self.org_id, *key_id, role).await?;
          self.reach = reach.capped(access::scope_cap(self.scopes));
        }
      },
      (_, Some(user)) => {
        let role = sqlx::query_scalar!(
          "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 AND suspended_at IS NULL",
          self.org_id,
          user
        )
        .fetch_optional(&state.db)
        .await?;
        if let Some(role) = role {
          let role: Role = role.parse()?;
          let reach = access::person_reach(&state.db, self.org_id, user, role).await?;
          self.role = lower(role, self.scopes.role());
          self.reach = reach.capped(access::scope_cap(self.scopes));
        }
      },
      _ => {},
    }
    Ok(())
  }
}

impl FromRequestParts<AppState> for OrgAccess {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let Auth(actor) = Auth::from_request_parts(parts, state).await?;
    let params = RawPathParams::from_request_parts(parts, state)
      .await
      .map_err(|_| ApiError::BadRequest("missing organization".to_owned()))?;
    let slug = params
      .iter()
      .find(|(name, _)| *name == "org")
      .map(|(_, value)| value.to_owned())
      .ok_or_else(|| ApiError::BadRequest("missing organization".to_owned()))?;
    let (org_id, role, reach, scopes, members_create_projects) = match &actor {
      Actor::User { user_id, is_staff, .. } => {
        let row = sqlx::query!(
          r#"SELECT o.id, o.require_mfa, o.members_create_projects, m.role AS "role?"
             FROM organizations o
             LEFT JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
             WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
          slug,
          user_id,
        )
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound("organization"))?;
        let role: Option<Role> = row.role.as_deref().map(str::parse).transpose()?;
        if role.is_none() && !*is_staff {
          return Err(ApiError::NotFound("organization"));
        }
        if row.require_mfa && !actor.meets_mfa(row.id) {
          return Err(ApiError::MfaRequired);
        }
        let (role, reach) = match role {
          Some(role) => (role, access::person_reach(&state.db, row.id, *user_id, role).await?),
          // Staff can look, never touch.
          None => (
            Role::Viewer,
            access::every(&state.db, row.id, ProjectRole::Viewer).await?,
          ),
        };
        (row.id, role, reach, Scopes::EVERYTHING, row.members_create_projects)
      },
      Actor::ApiKey {
        org_id,
        role,
        scopes,
        reach,
        ..
      }
      | Actor::Agent {
        org_id,
        role,
        scopes,
        reach,
        ..
      } => {
        let members_create_projects = own_org(state, &slug, *org_id).await?;
        route_scope(parts, *scopes)?;
        (*org_id, *role, reach.clone(), *scopes, members_create_projects)
      },
    };
    let mut client = Client::of(parts, state);
    if let Actor::Agent { client: name, .. } = &actor {
      client.mcp = Some(McpClient(Some(name.clone())));
    }
    Ok(Self {
      org_id,
      slug,
      role,
      actor,
      client,
      reach,
      scopes,
      members_create_projects,
    })
  }
}

/// The caller's access to the project named by the `{project}` path
/// segment, its slug, a slug it had before, or its id, inside the
/// organization `{org}` names. Every project route takes one: a project the
/// caller does not reach, or one deleted, is not found, so its contents
/// stay unknown, and handlers query by [`Self::project_id`], so an object
/// of another project is not found either.
#[derive(Debug, Clone)]
pub struct ProjectAccess {
  pub org: OrgAccess,
  pub project_id: Uuid,
  /// Its slug now, whatever the path named.
  pub project_slug: String,
  /// The caller's role here, by [`access::standing`].
  pub role: ProjectRole,
  /// Archived: nothing changes here but bringing it back or deleting it.
  pub archived: bool,
}

impl std::ops::Deref for ProjectAccess {
  type Target = OrgAccess;

  fn deref(&self) -> &OrgAccess {
    &self.org
  }
}

impl ProjectAccess {
  /// An action in this project.
  pub fn allow(&self, action: ProjectAction) -> Result<(), ApiError> {
    self.org.permits(self.role, action)?;
    if self.archived && !action.while_archived() {
      return Err(archived(&self.project_slug));
    }
    Ok(())
  }

  /// The actions the caller may take here.
  #[must_use]
  pub fn can(&self) -> Vec<ProjectAction> {
    let mut can = self.org.can_as(self.role);
    if self.archived {
      can.retain(|action| action.while_archived());
    }
    can
  }
}

/// The refusal of a change to an archived project.
#[must_use]
pub fn archived(slug: &str) -> ApiError {
  ApiError::Conflict(format!("project {slug} is archived"))
}

/// Set on each API request, so a [`ProjectAccess`] whose path named a
/// project by a slug it had before can say so on the response as
/// `ferricheck-warning`: deploy files and CI jobs naming the old slug keep
/// working, and the CLI tells whoever runs them to update.
#[derive(Debug, Clone, Default)]
pub struct Warnings(pub std::sync::Arc<std::sync::Mutex<Vec<String>>>);

pub const WARNING_HEADER: &str = "ferricheck-warning";

/// Adds every warning a request's extractors noted to its response.
pub async fn warnings(mut request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
  let noted = Warnings::default();
  request.extensions_mut().insert(noted.clone());
  let mut response = next.run(request).await;
  let noted = noted.0.lock().map(|list| list.clone()).unwrap_or_default();
  for warning in noted {
    if let Ok(value) = axum::http::HeaderValue::from_str(&warning) {
      response.headers_mut().append(WARNING_HEADER, value);
    }
  }
  response
}

impl FromRequestParts<AppState> for ProjectAccess {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let org = OrgAccess::from_request_parts(parts, state).await?;
    let params = RawPathParams::from_request_parts(parts, state)
      .await
      .map_err(|_| ApiError::BadRequest("missing project".to_owned()))?;
    let named = params
      .iter()
      .find(|(name, _)| *name == "project")
      .map(|(_, value)| value.to_owned())
      .ok_or_else(|| ApiError::BadRequest("missing project".to_owned()))?;
    let project = resolve_project(state, org.org_id, &named)
      .await?
      .ok_or(ApiError::NotFound("project"))?;
    let role = org.role_in(project.id).ok_or(ApiError::NotFound("project"))?;
    if project.slug != named
      && project.id.to_string() != named
      && let Some(warnings) = parts.extensions.get::<Warnings>()
      && let Ok(mut list) = warnings.0.lock()
    {
      list.push(format!(
        "project {named} is now {}; update ferricheck.toml",
        project.slug
      ));
    }
    Ok(Self {
      org,
      project_id: project.id,
      project_slug: project.slug,
      role,
      archived: project.archived,
    })
  }
}

/// The project an aggregate's `?project=` names, once the caller is known
/// to reach it; `None` when it names none.
pub async fn reached_project(
  state: &AppState,
  access: &OrgAccess,
  named: Option<&str>,
) -> Result<Option<Uuid>, ApiError> {
  let Some(named) = named else {
    return Ok(None);
  };
  resolve_project(state, access.org_id, named)
    .await?
    .map(|project| project.id)
    .filter(|id| access.role_in(*id).is_some())
    .map(Some)
    .ok_or(ApiError::NotFound("project"))
}

/// The projects a facet names, each one the caller reaches, or `None` for
/// a facet naming none, which leaves the aggregate across every project the
/// caller reaches. A name the caller does not reach is not found.
pub async fn reached_projects(
  state: &AppState,
  access: &OrgAccess,
  named: &[String],
) -> Result<Option<Vec<Uuid>>, ApiError> {
  if named.is_empty() {
    return Ok(None);
  }
  let mut ids = Vec::with_capacity(named.len());
  for name in named {
    if let Some(id) = reached_project(state, access, Some(name)).await? {
      ids.push(id);
    }
  }
  ids.sort_unstable();
  ids.dedup();
  Ok(Some(ids))
}

/// The projects a list reads: the one a project route names, or, on an
/// organization route, every project the caller reaches, narrowed to those
/// a `?project=` facet names. Queries bind it as
/// `($org::uuid IS NULL OR p.org_id = $org) AND p.deleted_at IS NULL
///  AND ($projects::uuid[] IS NULL OR x.project_id = ANY($projects))`.
#[derive(Debug, Clone)]
pub struct Within {
  org: Option<Uuid>,
  projects: Option<Vec<Uuid>>,
}

impl Within {
  #[must_use]
  pub fn project(access: &ProjectAccess) -> Self {
    Self {
      org: Some(access.org_id),
      projects: Some(vec![access.project_id]),
    }
  }

  /// One project its caller resolved already.
  #[must_use]
  pub fn one(project: Uuid) -> Self {
    Self {
      org: None,
      projects: Some(vec![project]),
    }
  }

  /// Every project `access` reaches, or those of them `named`; a name it
  /// does not reach is not found.
  pub async fn reached(state: &AppState, access: &OrgAccess, named: &[String]) -> Result<Self, ApiError> {
    let projects = match reached_projects(state, access, named).await? {
      Some(ids) => Some(ids),
      None => access.reachable().map(<[Uuid]>::to_vec),
    };
    Ok(Self {
      org: Some(access.org_id),
      projects,
    })
  }

  #[must_use]
  pub const fn org(&self) -> Option<Uuid> {
    self.org
  }

  #[must_use]
  pub fn projects(&self) -> Option<&[Uuid]> {
    self.projects.as_deref()
  }
}

/// A live project, as a path or a parameter named it.
#[derive(Debug, Clone)]
pub struct NamedProject {
  pub id: Uuid,
  /// Its slug now.
  pub slug: String,
  pub archived: bool,
}

/// The live project `named` (its slug, a slug it had before and still
/// holds, or its id, which no slug can look like) in `org`.
pub async fn resolve_project(state: &AppState, org: Uuid, named: &str) -> Result<Option<NamedProject>, ApiError> {
  let id = named.parse::<Uuid>().ok();
  let row = sqlx::query_as!(
    NamedProject,
    r#"SELECT p.id, p.slug, p.archived_at IS NOT NULL AS "archived!" FROM projects p
       WHERE p.org_id = $1 AND p.deleted_at IS NULL
         AND ($2::uuid IS NULL AND (p.slug = $3 OR EXISTS (
                SELECT 1 FROM project_slugs s WHERE s.project_id = p.id AND s.slug = $3 AND s.freed_at IS NULL))
              OR p.id = $2)
       ORDER BY p.slug = $3 DESC LIMIT 1"#,
    org,
    id,
    named,
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(row)
}

/// Whether members may create projects in the organization named by
/// `slug`, when it is the one a key or an agent's grant belongs to; any
/// other answers as not found.
async fn own_org(state: &AppState, slug: &str, org_id: Uuid) -> Result<bool, ApiError> {
  sqlx::query!(
    "SELECT id, members_create_projects FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL",
    slug
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|row| row.id == org_id)
  .map(|row| row.members_create_projects)
  .ok_or(ApiError::NotFound("organization"))
}

/// Refuses a key or agent whose scopes miss the one the matched route needs.
fn route_scope(parts: &Parts, scopes: Scopes) -> Result<(), ApiError> {
  let need = parts
    .extensions
    .get::<MatchedPath>()
    .and_then(|template| crate::scopes::for_route(&parts.method, template.as_str()))
    .unwrap_or(Need::Scope(Scope::Admin));
  match need {
    Need::Scope(scope) if !scopes.allows(scope) => Err(ApiError::MissingScope(scope)),
    _ => Ok(()),
  }
}

/// Marks a request the `/mcp` endpoint forwarded, with the client's name
/// when the request said it. An extension, never a header, so no caller can
/// claim one.
#[derive(Debug, Clone)]
pub struct McpClient(pub Option<String>);

/// Marks a route beside `/mcp` that an MCP client's access token reaches:
/// a session's CDP and MCP endpoints, which the session tools hand an
/// agent to drive the browser with directly. Set by the route, never by a
/// caller.
#[derive(Debug, Clone, Copy)]
pub struct AgentAudience;

/// Where a request came from, as the audit log records it.
#[derive(Debug, Clone, Default)]
pub struct Client {
  pub ip: Option<std::net::IpAddr>,
  pub user_agent: Option<String>,
  /// Set when the request came through MCP; holds the client's name if it
  /// gave one.
  pub mcp: Option<McpClient>,
}

impl Client {
  #[must_use]
  pub fn of(parts: &Parts, state: &AppState) -> Self {
    Self {
      ip: client_ip(parts, state),
      user_agent: parts
        .headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|agent| agent.chars().take(300).collect()),
      mcp: parts.extensions.get::<McpClient>().cloned(),
    }
  }
}

impl FromRequestParts<AppState> for Client {
  type Rejection = std::convert::Infallible;

  fn from_request_parts(
    parts: &mut Parts,
    state: &AppState,
  ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
    std::future::ready(Ok(Self::of(parts, state)))
  }
}

/// The client address, trusting `X-Forwarded-For` only from a configured proxy.
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub Option<std::net::IpAddr>);

impl FromRequestParts<AppState> for ClientIp {
  type Rejection = std::convert::Infallible;

  fn from_request_parts(
    parts: &mut Parts,
    state: &AppState,
  ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
    std::future::ready(Ok(Self(client_ip(parts, state))))
  }
}

fn client_ip(parts: &Parts, state: &AppState) -> Option<std::net::IpAddr> {
  let forwarded = state
    .config
    .trust_proxy
    .then(|| forwarded_for(&parts.headers))
    .flatten();
  let peer = parts
    .extensions
    .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    .map(|info| info.0.ip());
  forwarded.or(peer)
}

/// The address the trusted proxy saw: the right-most `X-Forwarded-For`
/// entry, the one it appended. Entries left of it are whatever the client
/// sent, so a client could name any address there.
#[must_use]
pub fn forwarded_for(headers: &axum::http::HeaderMap) -> Option<std::net::IpAddr> {
  headers
    .get_all("x-forwarded-for")
    .iter()
    .next_back()?
    .to_str()
    .ok()?
    .rsplit(',')
    .next()?
    .trim()
    .parse()
    .ok()
}
