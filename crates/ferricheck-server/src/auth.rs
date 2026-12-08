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

use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, State};
use axum::http::request::Parts;
use axum::http::{Method, header};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use ferricheck_core::{ProjectRole, Role};
use uuid::Uuid;

use crate::access::{self, Custom, OrgAction, OrgActions, ProjectAction, ProjectActions, Reach};
use crate::agent_policy::AgentPolicy;
use crate::crypto::hash_token;
use crate::error::ApiError;
use crate::federation::{CiProvider, Condition};
use crate::limiter::{self, Quota};
use crate::resource::{McpScope, Resource};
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
  /// A passkey, which is a second factor in itself.
  Passkey,
}

impl SessionMethod {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Password => "password",
      Self::OAuth => "oauth",
      Self::Sso => "sso",
      Self::Passkey => "passkey",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "oauth" => Self::OAuth,
      "sso" => Self::Sso,
      "passkey" => Self::Passkey,
      _ => Self::Password,
    }
  }
}

/// The built-in agent's credential: the id of an agent run's key, set as a
/// request extension by the agent's harness when it calls the API
/// in-process. An extension cannot arrive over the network, so nothing but
/// the server itself ever presents one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentKey(pub Uuid);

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
    /// What the custom role it was made with adds.
    custom: Custom,
    /// Set for a token a CI job exchanged its OIDC id token for.
    federation: Option<Box<Federation>>,
    /// Set for the key of a run of the built-in agent.
    agent_run: Option<Uuid>,
  },
  /// An OAuth client a person authorized: an MCP client, or the CLI. It
  /// acts as that person in each organization its grant names, with what
  /// [`agent_standings`] resolves there at each request.
  Agent {
    grant_id: Uuid,
    user_id: Uuid,
    /// What the access token carries: the scopes granted, or fewer when a
    /// refresh narrowed them.
    scopes: Scopes,
    client_id: String,
    /// The client's name as registered, which the audit log records as
    /// the MCP client.
    client: String,
    /// The organization whose identity provider signed in the session that
    /// consented.
    sso_org: Option<Uuid>,
    /// A second factor was presented in the session that consented.
    second_factor: bool,
  },
  /// Whoever holds a share link's token: one run, suite run, incident or
  /// session of one project, read only, and nothing else of it.
  Share {
    link_id: Uuid,
    org_id: Uuid,
    project_id: Uuid,
  },
}

impl Actor {
  /// The person acting, directly or through an agent they authorized.
  #[must_use]
  pub const fn user_id(&self) -> Option<Uuid> {
    match self {
      Self::User { user_id, .. } | Self::Agent { user_id, .. } => Some(*user_id),
      Self::ApiKey { .. } | Self::Share { .. } => None,
    }
  }

  #[must_use]
  pub const fn key_id(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { key_id, .. } => Some(*key_id),
      Self::User { .. } | Self::Agent { .. } | Self::Share { .. } => None,
    }
  }

  /// The run of the built-in agent acting, if this is one.
  #[must_use]
  pub const fn agent_run(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { agent_run, .. } => *agent_run,
      Self::User { .. } | Self::Agent { .. } | Self::Share { .. } => None,
    }
  }

  /// The credential an automated caller presents: its API key, or the
  /// grant behind an agent's token. `None` for a person in the browser.
  #[must_use]
  pub const fn credential(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { key_id, .. } => Some(*key_id),
      Self::Agent { grant_id, .. } => Some(*grant_id),
      Self::Share { link_id, .. } => Some(*link_id),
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
      } => session_meets_mfa(true, org, *method, *sso_org, *second_factor),
      Self::ApiKey { .. } | Self::Agent { .. } | Self::Share { .. } => true,
    }
  }

  /// How the audit log names the way this actor reached the API.
  #[must_use]
  pub const fn auth_method(&self, via_mcp: bool) -> &'static str {
    match self {
      Self::User { .. } => "session",
      Self::ApiKey { agent_run: Some(_), .. } => "agent",
      Self::ApiKey { .. } if via_mcp => "mcp",
      Self::ApiKey {
        federation: Some(_), ..
      } => "oidc",
      Self::ApiKey { .. } => "api_key",
      Self::Agent { .. } => "mcp",
      Self::Share { .. } => "share_link",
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
      Actor::Share { .. } => Err(ApiError::Unauthenticated),
    }
  }
}

impl FromRequestParts<AppState> for Auth {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    if let Some(cached) = parts.extensions.get::<Self>() {
      return Ok(cached.clone());
    }
    // A share link's cookie speaks only for its own object's routes, and
    // for those before anything else the browser holds.
    let shared = match parts.extensions.get::<AgentKey>() {
      Some(_) => None,
      None => crate::api::share_links::actor(parts, state).await?,
    };
    let (actor, buckets) = if let Some(AgentKey(key)) = parts.extensions.get::<AgentKey>().copied() {
      agent_key(state, key).await?
    } else if let Some(shared) = shared {
      shared
    } else if let Some(token) = bearer(parts) {
      if token.starts_with(AGENT_TOKEN_PREFIX) {
        // A token's audience is the resource its grant names (RFC 8707):
        // an MCP token only on what the MCP endpoint it was issued for
        // forwards in-process, and on the session endpoints its tools hand
        // the agent; an API token on the API but never through MCP.
        let issuer = state.config.issuer();
        let audience = if parts.extensions.get::<McpClient>().is_some() {
          let scope = parts.extensions.get::<McpEndpoint>().map(|endpoint| endpoint.0.clone());
          Audience::Exact(Resource::Mcp(scope.unwrap_or_default()).identifier(&issuer))
        } else if parts.extensions.get::<AgentAudience>().is_some() {
          Audience::AnyMcpOrApi {
            mcp: Resource::Mcp(McpScope::default()).identifier(&issuer),
            api: Resource::Api.identifier(&issuer),
          }
        } else {
          Audience::Exact(Resource::Api.identifier(&issuer))
        };
        agent(state, token, audience).await?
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

/// An agent's budget before it names an organization, as generous as its
/// person's; in each organization it is held to that plan's key budget too.
const AGENT_QUOTA: Quota = Quota::per_minute("agent", 1200);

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

/// Whether a bearer token could authenticate at all: an API key, or an
/// OAuth access token for `resource` (the MCP endpoint asking), unexpired,
/// unrevoked, under a grant that still names an organization its person
/// belongs to. The MCP endpoint challenges any other, so its client signs
/// in again.
pub async fn bearer_live(state: &AppState, token: &str, resource: &str) -> sqlx::Result<Bearer> {
  if token.starts_with(AGENT_TOKEN_PREFIX) {
    let grant = sqlx::query_scalar!(
      "SELECT g.id FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id
       WHERE t.token_hash = $1 AND t.kind = 'access' AND t.revoked_at IS NULL AND t.expires_at > now()
         AND g.revoked_at IS NULL AND g.resource = $2
         AND EXISTS (SELECT 1 FROM oauth_grant_orgs go
                     JOIN organizations o ON o.id = go.org_id AND o.deletion_requested_at IS NULL
                     JOIN memberships m ON m.org_id = go.org_id AND m.user_id = go.user_id AND m.suspended_at IS NULL
                     WHERE go.grant_id = g.id)",
      hash_token(token),
      resource,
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
  custom_org: Option<Vec<String>>,
  custom_project: Option<Vec<String>>,
  last_used_at: Option<DateTime<Utc>>,
  plan: String,
  oidc_claims: Option<serde_json::Value>,
  agent_run_id: Option<Uuid>,
  policy_id: Option<Uuid>,
  provider: Option<String>,
  policy_project: Option<Uuid>,
  policy_scopes: Option<Vec<String>>,
  policy_environments: Option<Vec<Uuid>>,
  policy_conditions: Option<serde_json::Value>,
  /// Sorted live project ids when an owner/admin key's org has deleted
  /// projects; `None` means `Reach::Every(ProjectRole::Admin)` without a
  /// second round trip.
  live_projects: Option<Vec<Uuid>>,
}

/// A key is held to its own budget and to its organization's, which all of
/// the organization's keys share; both come from the plan.
async fn api_key(state: &AppState, token: &str) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  if !token.starts_with(API_KEY_PREFIX) {
    return Err(ApiError::Unauthenticated);
  }
  let row = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.org_id, k.role, k.scopes, cr.org_actions AS "custom_org?", cr.project_actions AS "custom_project?",
              k.last_used_at, coalesce(b.plan, 'free') AS "plan!", k.oidc_claims, k.agent_run_id,
              p.id AS "policy_id?", p.provider AS "provider?", p.project_id AS "policy_project?",
              p.scopes AS "policy_scopes?",
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id) AS "policy_environments?",
              p.conditions AS "policy_conditions?",
              CASE WHEN k.role IN ('owner', 'admin')
                    AND EXISTS (SELECT 1 FROM projects pr WHERE pr.org_id = k.org_id AND pr.deleted_at IS NOT NULL)
                   THEN coalesce((SELECT array_agg(pr.id ORDER BY pr.id) FROM projects pr
                                  WHERE pr.org_id = k.org_id AND pr.deleted_at IS NULL), '{}')
              END AS "live_projects: Vec<Uuid>"
       FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN organization_billing b ON b.org_id = o.id
       LEFT JOIN org_roles cr ON cr.id = k.custom_role_id
       LEFT JOIN trust_policies p ON p.id = k.trust_policy_id AND p.enabled AND EXISTS (
         SELECT 1 FROM projects pr WHERE pr.id = p.project_id AND pr.archived_at IS NULL AND pr.deleted_at IS NULL)
       WHERE k.token_hash = $1 AND k.agent_run_id IS NULL AND k.revoked_at IS NULL
         AND (k.expires_at IS NULL OR k.expires_at > now())"#,
    hash_token(token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  key_actor(state, row).await
}

/// A run of the built-in agent, by its key: live while the key is, the
/// run's organization not being deleted. The run has a budget of its own,
/// so it never spends the organization's keys'.
async fn agent_key(state: &AppState, key: Uuid) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  let row = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.org_id, k.role, k.scopes, cr.org_actions AS "custom_org?", cr.project_actions AS "custom_project?",
              k.last_used_at, coalesce(b.plan, 'free') AS "plan!", k.oidc_claims, k.agent_run_id,
              NULL::uuid AS "policy_id?", NULL::text AS "provider?", NULL::uuid AS "policy_project?",
              NULL::text[] AS "policy_scopes?", NULL::uuid[] AS "policy_environments?",
              NULL::jsonb AS "policy_conditions?",
              NULL::uuid[] AS "live_projects: Vec<Uuid>"
       FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN organization_billing b ON b.org_id = o.id
       LEFT JOIN org_roles cr ON cr.id = k.custom_role_id
       WHERE k.id = $1 AND k.agent_run_id IS NOT NULL AND k.revoked_at IS NULL
         AND (k.expires_at IS NULL OR k.expires_at > now())"#,
    key,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  let run = row.agent_run_id;
  let (actor, _) = key_actor(state, row).await?;
  Ok((
    actor,
    vec![(format!("agent-run:{}", run.unwrap_or_default()), AGENT_RUN_QUOTA)],
  ))
}

/// What one run of the built-in agent may ask of the API a minute: far
/// more than a model's turns need, so only a loop gone wrong meets it.
const AGENT_RUN_QUOTA: Quota = Quota::per_minute("agent-run", 600);

/// The key `key` of `org` as it stands now, for a credential it handed
/// out that outlives the request (a session's connect URL): `None` once it
/// is revoked or expired, or its trust policy no longer holds.
async fn key_now(state: &AppState, org: Uuid, key: Uuid) -> Result<Option<Actor>, ApiError> {
  let row = sqlx::query_as!(
    KeyRow,
    r#"SELECT k.id, k.org_id, k.role, k.scopes, cr.org_actions AS "custom_org?", cr.project_actions AS "custom_project?",
              k.last_used_at, coalesce(b.plan, 'free') AS "plan!", k.oidc_claims, k.agent_run_id,
              p.id AS "policy_id?", p.provider AS "provider?", p.project_id AS "policy_project?",
              p.scopes AS "policy_scopes?",
              ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id) AS "policy_environments?",
              p.conditions AS "policy_conditions?",
              CASE WHEN k.role IN ('owner', 'admin')
                    AND EXISTS (SELECT 1 FROM projects pr WHERE pr.org_id = k.org_id AND pr.deleted_at IS NOT NULL)
                   THEN coalesce((SELECT array_agg(pr.id ORDER BY pr.id) FROM projects pr
                                  WHERE pr.org_id = k.org_id AND pr.deleted_at IS NULL), '{}')
              END AS "live_projects: Vec<Uuid>"
       FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN organization_billing b ON b.org_id = o.id
       LEFT JOIN org_roles cr ON cr.id = k.custom_role_id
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
  /// For a key a CI job exchanged, that job ([`crate::federation::ci_job`]).
  pub job: Option<Uuid>,
}

/// Who opened something a run holds (a browser session, a run's tunnel):
/// the person, or the key, and for a key a CI job exchanged, the job,
/// which every token it exchanges shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Opener {
  pub user: Option<Uuid>,
  pub key: Option<Uuid>,
  pub job: Option<Uuid>,
}

impl Opener {
  /// No one: what a deploy names things as, which opens nothing.
  pub const NOBODY: Self = Self {
    user: None,
    key: None,
    job: None,
  };

  /// The credential `actor` presents.
  #[must_use]
  pub fn of(actor: &Actor) -> Self {
    match actor {
      Actor::User { user_id, .. } | Actor::Agent { user_id, .. } => Self {
        user: Some(*user_id),
        ..Self::NOBODY
      },
      Actor::ApiKey { key_id, federation, .. } => Self {
        key: Some(*key_id),
        job: federation
          .as_ref()
          .map(|federation| crate::federation::ci_job(federation.policy, federation.provider, &federation.claims)),
        ..Self::NOBODY
      },
      Actor::Share { .. } => Self::NOBODY,
    }
  }

  /// Whether this credential is who opened `opened`: the same person, the
  /// same key, or the same CI job through another token it exchanged,
  /// since a job exchanges again whenever its token runs out. Every check
  /// of what is the caller's own run, tunnel or session decides by this.
  #[must_use]
  pub fn opened(self, opened: Self) -> bool {
    let same = |mine: Option<Uuid>, theirs: Option<Uuid>| mine.is_some() && mine == theirs;
    same(self.user, opened.user) || same(self.key, opened.key) || same(self.job, opened.job)
  }
}

impl Minter {
  /// Whether this credential's person, key or CI job started the session.
  #[must_use]
  pub fn started(&self, starter: Opener) -> bool {
    Opener {
      user: self.user,
      key: self.key,
      job: self.job,
    }
    .opened(starter)
  }
}

/// Whether `standing` in a project (a role, what custom roles add, what the
/// credential's scopes allow) may take `action` there.
#[must_use]
pub fn may_take(standing: (ProjectRole, ProjectActions, Scopes), action: ProjectAction) -> bool {
  let (role, extra, scopes) = standing;
  (role.at_least(action.role()) || extra.contains(action)) && scopes.allows(action.scope())
}

/// Whether `standing` may drive a browser session `starter` started, for
/// `minter`: the action the session needs, and having started it or being
/// the project's admin. Opening a session's sockets, the session's `can`,
/// and every recheck of an open socket apply this one rule.
#[must_use]
pub fn may_drive(
  standing: (ProjectRole, ProjectActions, Scopes),
  action: ProjectAction,
  minter: Minter,
  starter: Opener,
) -> bool {
  may_take(standing, action) && (minter.started(starter) || standing.0 == ProjectRole::Admin)
}

/// Who holds a connection open to something of `project`, as it is checked
/// again while the connection lasts.
#[derive(Debug, Clone, Copy)]
pub struct Holder {
  pub org: Uuid,
  pub project: Uuid,
  pub minter: Minter,
  /// The person's session, which must stay signed in.
  pub session: Option<Uuid>,
  /// The address it connected from, which the allowlist must keep
  /// admitting.
  pub ip: Option<std::net::IpAddr>,
  /// The built-in agent's keys call from inside the server.
  pub network_exempt: bool,
  /// For a connection that drives a browser session: who started it, so
  /// the recheck applies [`may_drive`] as opening did.
  pub drives: Option<Opener>,
}

impl Holder {
  /// The holder a request's own credential makes.
  #[must_use]
  pub fn of(access: &OrgAccess, project: Uuid) -> Self {
    let (minter, session, network_exempt) = match &access.actor {
      Actor::User {
        user_id, session_id, ..
      } => (
        Minter {
          user: Some(*user_id),
          key: None,
          grant: None,
          job: None,
        },
        Some(*session_id),
        false,
      ),
      Actor::ApiKey { key_id, agent_run, .. } => (
        Minter {
          user: None,
          key: Some(*key_id),
          grant: None,
          job: Opener::of(&access.actor).job,
        },
        None,
        agent_run.is_some(),
      ),
      Actor::Agent { user_id, grant_id, .. } => (
        Minter {
          user: Some(*user_id),
          key: None,
          grant: Some(*grant_id),
          job: None,
        },
        None,
        false,
      ),
      Actor::Share { .. } => (
        Minter {
          user: None,
          key: None,
          grant: None,
          job: None,
        },
        None,
        false,
      ),
    };
    Self {
      org: access.org_id,
      project,
      minter,
      session,
      ip: access.client.ip,
      network_exempt,
      drives: None,
    }
  }

  /// The same holder, driving a session `starter` started.
  #[must_use]
  pub const fn driving(mut self, starter: Opener) -> Self {
    self.drives = Some(starter);
    self
  }

  /// Whether an `access.updated` event with `data` may concern this holder:
  /// one naming another member or key cannot, anything else may.
  #[must_use]
  pub fn concerned(&self, data: &serde_json::Value) -> bool {
    let named = |field: &str| data.get(field).and_then(|value| value.as_str()).map(str::to_owned);
    match (named("userId"), named("keyId")) {
      (Some(user), _) => self.minter.user.is_some_and(|mine| mine.to_string() == user),
      (None, Some(key)) => self.minter.key.is_some_and(|mine| mine.to_string() == key),
      (None, None) => true,
    }
  }

  /// Whether it may still take `action` in the project (and drive, for a
  /// connection that drives), from where it is. A person's standing is read
  /// in one query; a key's or an agent's goes through their credential's own
  /// resolution, which trust policies and agent policies decide.
  pub async fn holds(&self, state: &AppState, action: ProjectAction) -> Result<bool, ApiError> {
    let address = self.ip.map(|ip| ip.to_canonical().to_string());
    let standing = if let (Some(user), None, None) = (self.minter.user, self.minter.key, self.minter.grant) {
      self.person_standing(state, user, address).await?
    } else {
      let gate = sqlx::query!(
        r#"SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND expires_at > now())) AS "live!",
                    org_network_admits($2, $3::text::inet) AS "admits!""#,
        self.session,
        self.org,
        address,
      )
      .fetch_one(&state.db)
      .await?;
      if !gate.live || !(self.network_exempt || gate.admits) {
        return Ok(false);
      }
      standing_now(state, self.org, self.project, self.minter).await?
    };
    Ok(standing.is_some_and(|standing| match self.drives {
      Some(starter) => may_drive(standing, action, self.minter, starter),
      None => may_take(standing, action),
    }))
  }

  /// A signed-in person's standing in the project, with their session, MFA
  /// policy and the allowlist, in one query: the inputs the reach queries
  /// read, put together by the same rules (`access::standing_in`).
  async fn person_standing(
    &self,
    state: &AppState,
    user: Uuid,
    address: Option<String>,
  ) -> Result<Option<(ProjectRole, ProjectActions, Scopes)>, ApiError> {
    #[derive(sqlx::FromRow)]
    #[expect(
      clippy::struct_excessive_bools,
      reason = "mirrors the boolean columns returned by the SQLx standing query"
    )]
    struct PersonStandingRow {
      role: Option<String>,
      require_mfa: bool,
      live: bool,
      session_method: Option<String>,
      session_sso_org: Option<Uuid>,
      session_second_factor: bool,
      has_mfa_session: bool,
      admits: bool,
      default_access: Option<String>,
      custom: Vec<String>,
      roles: Vec<String>,
      groups: Vec<String>,
      extra: Vec<String>,
    }

    let row = sqlx::query_as!(
      PersonStandingRow,
      r#"WITH groups AS (
           SELECT g AS name FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = $1 AND i.user_id = $2
           UNION
           SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
           WHERE sg.org_id = $1 AND gm.user_id = $2
         ), held AS (
           SELECT r.project_actions FROM memberships m JOIN org_roles r ON r.id = m.custom_role_id
           WHERE m.org_id = $1 AND m.user_id = $2 AND m.suspended_at IS NULL
           UNION ALL
           SELECT r.project_actions FROM group_roles gr JOIN org_roles r ON r.id = gr.custom_role_id
           WHERE gr.org_id = $1 AND gr.group_name IN (SELECT name FROM groups)
         ), here AS (
           SELECT pm.role, coalesce(pm.group_name, '') AS group_name,
                  array_to_string(coalesce(r.project_actions, '{}'), ',') AS extra
           FROM project_members pm LEFT JOIN org_roles r ON r.id = pm.custom_role_id
           WHERE pm.project_id = $3 AND (pm.user_id = $2 OR pm.group_name IN (SELECT name FROM groups))
         )
         SELECT (SELECT m.role FROM memberships m JOIN organizations o ON o.id = m.org_id
                 WHERE m.org_id = $1 AND m.user_id = $2 AND m.suspended_at IS NULL
                   AND o.deletion_requested_at IS NULL) AS "role?",
                coalesce((SELECT o.require_mfa FROM organizations o
                          WHERE o.id = $1 AND o.deletion_requested_at IS NULL), false) AS "require_mfa!",
                ($4::uuid IS NULL OR EXISTS (SELECT 1 FROM sessions WHERE id = $4 AND expires_at > now())) AS "live!",
                (SELECT s.method FROM sessions s WHERE s.id = $4 AND s.expires_at > now()) AS "session_method?",
                (SELECT s.sso_org_id FROM sessions s WHERE s.id = $4 AND s.expires_at > now()) AS "session_sso_org?",
                coalesce((SELECT s.second_factor FROM sessions s WHERE s.id = $4 AND s.expires_at > now()), false)
                  AS "session_second_factor!",
                ($4::uuid IS NULL AND EXISTS (
                  SELECT 1 FROM sessions s
                  WHERE s.user_id = $2 AND s.expires_at > now()
                    AND (s.second_factor OR (s.method = 'sso' AND s.sso_org_id = $1))
                )) AS "has_mfa_session!",
                org_network_admits($1, $5::text::inet) AS "admits!",
                (SELECT p.default_access FROM projects p WHERE p.id = $3 AND p.org_id = $1 AND p.deleted_at IS NULL)
                  AS "default_access?",
                coalesce((SELECT array_agg(DISTINCT a) FROM held, unnest(held.project_actions) a), '{}') AS "custom!",
                coalesce((SELECT array_agg(role) FROM here), '{}') AS "roles!",
                coalesce((SELECT array_agg(group_name) FROM here), '{}') AS "groups!",
                coalesce((SELECT array_agg(extra) FROM here), '{}') AS "extra!""#,
      self.org,
      user,
      self.project,
      self.session,
      address,
    )
    .fetch_one(&state.db)
    .await?;
    if !row.live
      || !(self.network_exempt || row.admits)
      || !person_mfa_allowed(
        self.org,
        row.require_mfa,
        self.session,
        row.session_method.as_deref(),
        row.session_sso_org,
        row.session_second_factor,
        row.has_mfa_session,
      )
    {
      return Ok(None);
    }
    let (Some(role), Some(default)) = (row.role, row.default_access) else {
      return Ok(None);
    };
    Ok(
      access::standing_in(
        role.parse()?,
        ProjectActions::parse(&row.custom),
        &default,
        &row.roles,
        &row.groups,
        &row.extra,
      )?
      .map(|(role, extra)| (role, extra, Scopes::EVERYTHING)),
    )
  }
}

/// Whether a session satisfies an organization's two-factor policy.
fn session_meets_mfa(
  require_mfa: bool,
  org: Uuid,
  method: SessionMethod,
  sso_org: Option<Uuid>,
  second_factor: bool,
) -> bool {
  !require_mfa || second_factor || (method == SessionMethod::Sso && sso_org == Some(org))
}

/// Evaluates an organization's `require_mfa` policy for [`Holder::person_standing`]:
/// when a session id is pinned, that exact session must meet MFA; when a
/// session-less connect URL is held for a user, the user must hold an active
/// MFA-verified or same-org SSO session.
fn person_mfa_allowed(
  org: Uuid,
  require_mfa: bool,
  session: Option<Uuid>,
  session_method: Option<&str>,
  session_sso_org: Option<Uuid>,
  session_second_factor: bool,
  has_mfa_session: bool,
) -> bool {
  if !require_mfa {
    return true;
  }
  if session.is_some() {
    let Some(method) = session_method.map(SessionMethod::parse) else {
      return false;
    };
    session_meets_mfa(true, org, method, session_sso_org, session_second_factor)
  } else {
    has_mfa_session
  }
}

/// Serves `serve` while `holder` may take `action`: checked again on every
/// change to who may do what in the organization that may concern it, and
/// every minute. A check that cannot run ends it as a refusal would.
pub async fn guarded(state: AppState, holder: Holder, action: ProjectAction, serve: impl Future<Output = ()>) {
  tokio::select! {
    () = serve => {},
    () = until_revoked(state, holder, action) => {
      tracing::info!(org = %holder.org, project = %holder.project, "a connection lost its access and was closed");
    },
  }
}

/// Resolves once `holder` may no longer take `action`, as [`guarded`]
/// checks it.
pub async fn until_revoked(state: AppState, holder: Holder, action: ProjectAction) {
  let mut events = state.hub.subscribe();
  let mut tick = tokio::time::interval(std::time::Duration::from_mins(1));
  tick.tick().await;
  loop {
    tokio::select! {
      event = events.recv() => match event {
        Ok(event) if event.org_id == holder.org
          && event.kind == crate::events::EventKind::AccessUpdated
          && holder.concerned(&event.data) => {},
        Ok(_) => continue,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {},
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
      },
      _ = tick.tick() => {},
    }
    if !holder.holds(&state, action).await.unwrap_or(false) {
      return;
    }
  }
}

/// What `minter` holds in `project` of `org` now: its role there, what
/// custom roles add to it and what its credential may do. `None` once it holds nothing there: a person no
/// longer an active member or no longer reaching the project, a key
/// revoked, expired or taken off it, an agent whose grant was revoked or no
/// longer names the organization, or whose organization's policy refuses
/// it.
pub async fn standing_now(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  minter: Minter,
) -> Result<Option<(ProjectRole, ProjectActions, Scopes)>, ApiError> {
  if let Some(key) = minter.key {
    return Ok(key_now(state, org, key).await?.and_then(|actor| match actor {
      Actor::ApiKey { reach, scopes, .. } => reach.grant_in(project).map(|(role, extra)| (role, extra, scopes)),
      Actor::User { .. } | Actor::Agent { .. } | Actor::Share { .. } => None,
    }));
  }
  let Some(user) = minter.user else {
    return Ok(None);
  };
  if let Some(grant) = minter.grant {
    return grant_now(state, org, project, user, grant).await;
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
  Ok(
    reach
      .grant_in(project)
      .map(|(role, extra)| (role, extra, Scopes::EVERYTHING)),
  )
}

/// What an agent's grant holds in `project` of `org` now, as a request it
/// made there would resolve it.
async fn grant_now(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  user: Uuid,
  grant: Uuid,
) -> Result<Option<(ProjectRole, ProjectActions, Scopes)>, ApiError> {
  let Some(row) = sqlx::query!(
    "SELECT g.client_id, g.client_name, g.sso_org_id, g.second_factor, g.scopes, o.slug
     FROM oauth_grants g JOIN organizations o ON o.id = $2
     WHERE g.id = $1 AND g.user_id = $3 AND g.revoked_at IS NULL",
    grant,
    org,
    user,
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(None);
  };
  let actor = Actor::Agent {
    grant_id: grant,
    user_id: user,
    scopes: Scopes::of(&parse_scopes(&row.scopes)?),
    client_id: row.client_id,
    client: row.client_name,
    sso_org: row.sso_org_id,
    second_factor: row.second_factor,
  };
  Ok(
    agent_standings(state, &actor, Some(&row.slug))
      .await?
      .into_iter()
      .find_map(|org| org.held.ok())
      .and_then(|standing| {
        standing
          .reach
          .grant_in(project)
          .map(|(role, extra)| (role, extra, standing.scopes))
      }),
  )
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
  let limits = state.effective_limits(&row.plan);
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
  let custom = Custom::of(
    row.custom_org.as_deref().unwrap_or_default(),
    row.custom_project.as_deref().unwrap_or_default(),
  );
  // An agent run's key acts as a member in its run's project and reaches
  // no other.
  let reach = match row.agent_run_id {
    Some(run) => {
      let project = sqlx::query_scalar!(
        "SELECT r.project_id FROM agent_runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = $1 AND p.deleted_at IS NULL",
        run
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or(ApiError::Unauthenticated)?;
      Reach::one(project, ProjectRole::Member)
    },
    None if role.at_least(Role::Admin) => access::reach_from_live(ProjectRole::Admin, row.live_projects),
    None => access::key_reach_among(&state.db, row.org_id, row.id, role, custom, access::Among::Live).await?,
  };
  let explicit = row.scopes.as_deref().map(parse_scopes).transpose()?;
  let scopes = access::key_scopes(role, &reach, custom, explicit.as_deref());
  Ok((
    Actor::ApiKey {
      key_id: row.id,
      org_id: row.org_id,
      role: lower(role, scopes.role()),
      scopes,
      reach: reach.capped(access::scope_cap(scopes)),
      custom,
      federation: None,
      agent_run: row.agent_run_id,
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
    reach: Reach::one(project, access::scope_cap(scopes)),
    custom: Custom::NONE,
    agent_run: None,
    federation: Some(Box::new(Federation {
      policy: id,
      provider,
      environments,
      claims,
    })),
  })
}

/// The audience a request accepts OAuth access tokens for (RFC 8707).
#[derive(Debug, Clone)]
enum Audience {
  /// One resource: the MCP endpoint a client connected to, or the API.
  Exact(String),
  /// Any of this server's MCP endpoints, or the API: the session endpoints
  /// an MCP tool hands its agent.
  AnyMcpOrApi { mcp: String, api: String },
}

/// An OAuth access token: live, issued for `audience`, under a grant that
/// still stands and still names an organization its person belongs to.
/// What it may do in each is resolved when a route names one
/// ([`agent_standings`]).
async fn agent(state: &AppState, token: &str, audience: Audience) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  let (exact, mcp_prefix) = match audience {
    Audience::Exact(resource) => (vec![resource], None),
    Audience::AnyMcpOrApi { mcp, api } => (vec![mcp.clone(), api], Some(format!("{mcp}/"))),
  };
  let row = sqlx::query!(
    r#"SELECT g.id, g.user_id, g.client_id, g.client_name, g.sso_org_id, g.second_factor, g.last_used_at, t.scopes
       FROM oauth_tokens t
       JOIN oauth_grants g ON g.id = t.grant_id AND g.revoked_at IS NULL
         AND (g.resource = ANY($2) OR starts_with(g.resource, $3))
       WHERE t.token_hash = $1 AND t.kind = 'access' AND t.revoked_at IS NULL AND t.expires_at > now()
         AND EXISTS (SELECT 1 FROM oauth_grant_orgs go
                     JOIN organizations o ON o.id = go.org_id AND o.deletion_requested_at IS NULL
                     JOIN memberships m ON m.org_id = go.org_id AND m.user_id = go.user_id AND m.suspended_at IS NULL
                     WHERE go.grant_id = g.id)"#,
    hash_token(token),
    &exact,
    mcp_prefix,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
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
  let carried = parse_scopes(&row.scopes)?;
  Ok((
    Actor::Agent {
      grant_id: row.id,
      user_id: row.user_id,
      scopes: Scopes::of(&carried),
      client_id: row.client_id,
      client: row.client_name,
      sso_org: row.sso_org_id,
      second_factor: row.second_factor,
    },
    vec![(format!("agent:{}", row.id), AGENT_QUOTA)],
  ))
}

/// What an agent's grant holds in one organization now.
#[derive(Debug, Clone)]
pub struct AgentStanding {
  pub org_id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  /// The person's role, capped at what the scopes amount to; a guest's for
  /// a grant to one project, which reaches nothing else.
  pub role: Role,
  /// What the grant holds there, cut down to the token's, to what the
  /// person's role allows and to the organization's agent policy.
  pub scopes: Scopes,
  /// The projects the person reaches, capped at what the scopes amount to;
  /// the one project of a grant to one project.
  pub reach: Reach,
  /// What the person's custom roles add; nothing across the organization
  /// for a grant to one project.
  pub custom: Custom,
  pub project: Option<Uuid>,
  pub members_create_projects: bool,
}

/// Why a grant holds nothing in one of its organizations now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRefusal {
  /// The organization requires a second factor the consenting session did
  /// not present.
  Mfa,
  /// The organization's agent policy refuses the client, for this reason.
  Policy(String),
}

impl From<AgentRefusal> for ApiError {
  fn from(refusal: AgentRefusal) -> Self {
    match refusal {
      AgentRefusal::Mfa => Self::MfaRequired,
      AgentRefusal::Policy(reason) => Self::Denied(reason),
    }
  }
}

/// One organization an agent's grant names, and what it holds there.
#[derive(Debug, Clone)]
pub struct AgentOrg {
  pub org_id: Uuid,
  pub slug: String,
  pub name: String,
  pub held: Result<AgentStanding, AgentRefusal>,
}

/// What `actor`'s grant holds in each organization it names, or in the one
/// `slug` names, each as it stands now: the organization's two-factor
/// policy applies as it does to the person's own sessions, its agent policy
/// refuses or narrows, and the person's role bounds the scopes. An
/// organization the person left, or one being deleted, is not listed.
pub async fn agent_standings(state: &AppState, actor: &Actor, slug: Option<&str>) -> Result<Vec<AgentOrg>, ApiError> {
  let Actor::Agent {
    grant_id,
    user_id,
    scopes: carried,
    client_id,
    client,
    sso_org,
    second_factor,
  } = actor
  else {
    return Ok(Vec::new());
  };
  let rows = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, coalesce(b.plan, 'free') AS "plan!", o.require_mfa, o.members_create_projects, o.agents_allowed,
              o.agent_scopes, o.agent_clients_limited, o.agent_client_hosts, o.agent_client_ids,
              m.role, go.scopes, go.project_id
       FROM oauth_grant_orgs go
       JOIN organizations o ON o.id = go.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN organization_billing b ON b.org_id = o.id
       JOIN memberships m ON m.org_id = go.org_id AND m.user_id = go.user_id AND m.suspended_at IS NULL
       WHERE go.grant_id = $1 AND ($2::text IS NULL OR o.slug = $2)
       ORDER BY o.name"#,
    grant_id,
    slug,
  )
  .fetch_all(&state.db)
  .await?;
  let mut orgs = Vec::with_capacity(rows.len());
  for row in rows {
    let policy = AgentPolicy::from_columns(
      row.agents_allowed,
      row.agent_scopes.as_deref(),
      row.agent_clients_limited,
      row.agent_client_hosts,
      row.agent_client_ids,
    );
    let held = if row.require_mfa && !*second_factor && *sso_org != Some(row.id) {
      Err(AgentRefusal::Mfa)
    } else if let Some(reason) = policy.refusal(&row.name, client_id, client) {
      Err(AgentRefusal::Policy(reason))
    } else {
      let member: Role = row.role.parse()?;
      let (custom, reach) = access::person_standing(&state.db, row.id, *user_id, member, access::Among::Live).await?;
      let scopes = carried
        .intersection(Scopes::of(&parse_scopes(&row.scopes)?))
        .intersection(access::role_scopes(member, &reach, custom))
        .intersection(policy.cap());
      let reach = reach.capped(access::scope_cap(scopes));
      let (role, reach, custom) = match row.project_id {
        Some(project) => (Role::Guest, reach.narrowed_to(project), Custom::NONE),
        None => (lower(member, scopes.role()), reach, custom),
      };
      Ok(AgentStanding {
        org_id: row.id,
        slug: row.slug.clone(),
        name: row.name.clone(),
        plan: row.plan,
        role,
        scopes,
        reach,
        custom,
        project: row.project_id,
        members_create_projects: row.members_create_projects,
      })
    };
    orgs.push(AgentOrg {
      org_id: row.id,
      slug: row.slug,
      name: row.name,
      held,
    });
  }
  Ok(orgs)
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
  /// What the caller's custom roles add across the organization.
  pub custom: Custom,
  /// What the credential may do: everything for a person in the browser.
  scopes: Scopes,
  members_create_projects: bool,
  /// The one project a grant to one project's MCP endpoint reaches.
  only_project: Option<Uuid>,
}

impl OrgAccess {
  /// What the credential's scopes allow, everything for a person.
  #[must_use]
  pub const fn scopes(&self) -> Scopes {
    self.scopes
  }

  /// An organization-wide action: the caller's role allows it, or a custom
  /// role they hold names it.
  pub fn require(&self, action: OrgAction) -> Result<(), ApiError> {
    if !self.role.at_least(action.role(self.members_create_projects)) && !self.custom.org.contains(action) {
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

  /// What the caller may do in every project it could be given: all of it
  /// for an owner or admin, else what its custom roles add everywhere.
  #[must_use]
  pub fn project_actions_everywhere(&self) -> ProjectActions {
    if self.role.at_least(Role::Admin) {
      ProjectActions::for_role(ProjectRole::Admin)
    } else {
      self.custom.project
    }
  }

  /// Refuses an organization role the caller could not hold themselves: a
  /// built-in role above their own, or a custom role naming an action they
  /// may not take across the organization or in every project.
  pub fn may_grant(&self, role: Role, custom: Option<&access::CustomRole>) -> Result<(), ApiError> {
    match custom {
      None if role == Role::Owner => self.require(OrgAction::OwnersManage),
      None if self.role.at_least(role) => Ok(()),
      None => Err(ApiError::Forbidden("you cannot give a role above your own")),
      Some(custom) => {
        // The base decides what the role reads: a guest's own base keeps
        // them from handing anyone, themselves included, a viewer's reach.
        if !self.role.at_least(custom.base) {
          return Err(ApiError::Forbidden("you cannot give a role above your own"));
        }
        let held = OrgActions::of(&self.can());
        if held.covers(custom.org) && self.project_actions_everywhere().covers(custom.project) {
          Ok(())
        } else {
          Err(ApiError::Forbidden("that role allows something you cannot do yourself"))
        }
      },
    }
  }

  /// Refuses a role in `project` the caller could not hold there
  /// themselves.
  pub fn may_grant_in(
    &self,
    project: Uuid,
    role: ProjectRole,
    custom: Option<&access::CustomRole>,
  ) -> Result<(), ApiError> {
    let Some((held, extra)) = self.reach.grant_in(project) else {
      return Err(ApiError::NotFound("project"));
    };
    let ok = match custom {
      None => held.at_least(role),
      Some(custom) => ProjectActions::of(&self.can_with(held, extra)).covers(custom.project),
    };
    if ok {
      Ok(())
    } else {
      Err(ApiError::Forbidden(
        "you cannot give a role in this project above your own",
      ))
    }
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
      .reach
      .grant_in(project)
      .is_some_and(|(role, extra)| self.permits(role, extra, action).is_ok())
  }

  fn permits(&self, role: ProjectRole, extra: ProjectActions, action: ProjectAction) -> Result<(), ApiError> {
    if !role.at_least(action.role()) && !extra.contains(action) {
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
    self
      .reach
      .grant_in(project)
      .map_or_default(|(role, extra)| self.can_with(role, extra))
  }

  /// The actions `role` allows in a project under this credential's
  /// scopes: what the caller may do in a project it has just been given.
  #[must_use]
  pub fn can_as(&self, role: ProjectRole) -> Vec<ProjectAction> {
    self.can_with(role, self.custom.project)
  }

  /// The actions `role` and `extra` allow under this credential's scopes.
  #[must_use]
  pub fn can_with(&self, role: ProjectRole, extra: ProjectActions) -> Vec<ProjectAction> {
    ProjectAction::ALL
      .iter()
      .copied()
      .filter(|action| self.permits(role, extra, *action).is_ok())
      .collect()
  }

  /// Refuses a caller who may take `action` in no project, for the
  /// organization routes that serve project work (shipping a suite's files
  /// before the run names its project).
  pub fn allow_somewhere(&self, action: ProjectAction) -> Result<(), ApiError> {
    let somewhere = self
      .reach
      .grants()
      .any(|(role, extra)| self.permits(role, extra, action).is_ok());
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
      }
      | Actor::Share { .. } => Reach::nothing(),
      Actor::ApiKey { key_id, custom, .. } => {
        access::key_reach_among(
          &state.db,
          self.org_id,
          *key_id,
          self.role,
          *custom,
          access::Among::Deleted,
        )
        .await?
      },
      Actor::User { user_id, .. } | Actor::Agent { user_id, .. } => {
        access::person_reach_among(
          &state.db,
          self.org_id,
          *user_id,
          self.role,
          self.custom,
          access::Among::Deleted,
        )
        .await?
      },
    };
    let reach = reach.capped(access::scope_cap(self.scopes));
    Ok(match self.only_project {
      Some(project) => reach.narrowed_to(project),
      None => reach,
    })
  }

  /// Resolves the caller's role and reach again, for a long-lived request
  /// (the event stream) that outlives a change to either. A credential that
  /// no longer authenticates is left as it was; whoever holds the request
  /// checks that separately.
  pub async fn refresh(&mut self, state: &AppState) -> Result<(), ApiError> {
    if matches!(self.actor, Actor::Agent { .. }) {
      let held = agent_standings(state, &self.actor, Some(&self.slug))
        .await?
        .into_iter()
        .next()
        .and_then(|org| org.held.ok());
      if let Some(standing) = held {
        self.role = standing.role;
        self.scopes = standing.scopes;
        self.reach = standing.reach;
        self.custom = standing.custom;
      } else {
        // Taken off this organization, or refused by its policy: the
        // stream shows nothing more until it ends.
        self.role = Role::Guest;
        self.scopes = Scopes::NOTHING;
        self.reach = Reach::nothing();
        self.custom = Custom::NONE;
      }
      return Ok(());
    }
    let person = match &self.actor {
      Actor::User { user_id, .. } => Some(*user_id),
      Actor::ApiKey { .. } | Actor::Agent { .. } | Actor::Share { .. } => None,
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
          let custom = access::key_custom(&state.db, *key_id).await?;
          let reach =
            access::key_reach_among(&state.db, self.org_id, *key_id, role, custom, access::Among::Live).await?;
          self.reach = reach.capped(access::scope_cap(self.scopes));
          self.custom = custom;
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
          let (custom, reach) =
            access::person_standing(&state.db, self.org_id, user, role, access::Among::Live).await?;
          self.role = lower(role, self.scopes.role());
          self.reach = reach.capped(access::scope_cap(self.scopes));
          self.custom = custom;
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
    // A guard ahead of the handler resolves it too; once is enough, and
    // only once against the organization's budgets.
    if let Some(cached) = parts.extensions.get::<Self>() {
      return Ok(cached.clone());
    }
    let Auth(actor) = Auth::from_request_parts(parts, state).await?;
    let params = RawPathParams::from_request_parts(parts, state)
      .await
      .map_err(|_| ApiError::BadRequest("missing organization".to_owned()))?;
    let slug = params
      .iter()
      .find(|(name, _)| *name == "org")
      .map(|(_, value)| value.to_owned())
      .ok_or_else(|| ApiError::BadRequest("missing organization".to_owned()))?;
    let ip = client_ip(parts, state);
    let address = ip.map(|ip| ip.to_canonical().to_string());
    let (org_id, role, reach, custom, scopes, members_create_projects, only_project) = match &actor {
      Actor::User { user_id, is_staff, .. } => {
        person_access(state, parts, &actor, *user_id, *is_staff, &slug, ip).await?
      },
      Actor::ApiKey {
        org_id,
        role,
        scopes,
        reach,
        custom,
        agent_run,
        ..
      } => {
        let (members_create_projects, network_ok) = own_org(state, &slug, *org_id, address.as_deref()).await?;
        // The built-in agent calls the API from inside the server.
        if !network_ok && agent_run.is_none() {
          crate::network::outside(state, parts, &actor, *org_id, ip).await?;
        }
        route_scope(parts, *scopes)?;
        (
          *org_id,
          *role,
          reach.clone(),
          *custom,
          *scopes,
          members_create_projects,
          None,
        )
      },
      Actor::Agent { grant_id, .. } => {
        let held = agent_access(state, parts, &actor, *grant_id, &slug).await?;
        if !crate::network::admits(state, held.0, ip).await? {
          crate::network::outside(state, parts, &actor, held.0, ip).await?;
        }
        held
      },
      Actor::Share { org_id, project_id, .. } => share_access(state, &slug, *org_id, *project_id).await?,
    };
    let mut client = Client::of(parts, state);
    if let Actor::Agent { client: name, .. } = &actor {
      client.mcp = Some(McpClient(Some(name.clone())));
    }
    let mut access = Self {
      org_id,
      slug,
      role,
      actor,
      client,
      reach,
      custom,
      scopes,
      members_create_projects,
      only_project,
    };
    if let Some(McpEndpoint(scope)) = parts.extensions.get::<McpEndpoint>() {
      access.confine(state, scope).await?;
    }
    parts.extensions.insert(access.clone());
    Ok(access)
  }
}

/// What a person signed in holds in the organization `slug` names, once
/// its allowlist and two-factor policy admit them: their membership, or a
/// viewer's look for staff.
async fn person_access(
  state: &AppState,
  parts: &Parts,
  actor: &Actor,
  user_id: Uuid,
  is_staff: bool,
  slug: &str,
  ip: Option<std::net::IpAddr>,
) -> Result<(Uuid, Role, Reach, Custom, Scopes, bool, Option<Uuid>), ApiError> {
  let address = ip.map(|ip| ip.to_canonical().to_string());
  let row = sqlx::query!(
    r#"SELECT o.id, o.require_mfa, o.members_create_projects, m.role AS "role?",
              org_network_admits(o.id, $3::text::inet) AS "network_ok!",
              CASE
                WHEN (m.role IS NULL OR m.role IN ('owner', 'admin'))
                 AND EXISTS (SELECT 1 FROM projects p WHERE p.org_id = o.id AND p.deleted_at IS NOT NULL)
                THEN coalesce((SELECT array_agg(p.id ORDER BY p.id) FROM projects p
                               WHERE p.org_id = o.id AND p.deleted_at IS NULL), '{}')
              END AS "live_projects: Vec<Uuid>",
              coalesce((
                SELECT array_agg(DISTINCT a) FROM (
                  SELECT r.org_actions FROM org_roles r WHERE r.id = m.custom_role_id
                  UNION ALL
                  SELECT r.org_actions FROM group_roles gr JOIN org_roles r ON r.id = gr.custom_role_id
                  WHERE gr.org_id = o.id AND gr.group_name IN (
                    SELECT g FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = o.id AND i.user_id = $2
                    UNION
                    SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
                    WHERE sg.org_id = o.id AND gm.user_id = $2
                  )
                ) held, unnest(held.org_actions) a
                WHERE m.role IS NOT NULL AND m.role <> 'owner'
              ), '{}') AS "custom_org!",
              coalesce((
                SELECT array_agg(DISTINCT a) FROM (
                  SELECT r.project_actions FROM org_roles r WHERE r.id = m.custom_role_id
                  UNION ALL
                  SELECT r.project_actions FROM group_roles gr JOIN org_roles r ON r.id = gr.custom_role_id
                  WHERE gr.org_id = o.id AND gr.group_name IN (
                    SELECT g FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = o.id AND i.user_id = $2
                    UNION
                    SELECT sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
                    WHERE sg.org_id = o.id AND gm.user_id = $2
                  )
                ) held, unnest(held.project_actions) a
                WHERE m.role IS NOT NULL AND m.role <> 'owner'
              ), '{}') AS "custom_project!"
       FROM organizations o
       LEFT JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 AND m.suspended_at IS NULL
       WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
    slug,
    user_id,
    address,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  let role: Option<Role> = row.role.as_deref().map(str::parse).transpose()?;
  if role.is_none() && !is_staff {
    return Err(ApiError::NotFound("organization"));
  }
  // Staff, granted by the operator and audited, may look in read only;
  // the organization's allowlist holds them as it holds its members.
  if !row.network_ok {
    crate::network::outside(state, parts, actor, row.id, ip).await?;
  }
  if row.require_mfa && !actor.meets_mfa(row.id) {
    return Err(ApiError::MfaRequired);
  }
  let (role, reach, custom) = match role {
    Some(role) if role.at_least(Role::Admin) => (
      role,
      access::reach_from_live(ProjectRole::Admin, row.live_projects),
      if role == Role::Owner {
        Custom::NONE
      } else {
        Custom::of(&row.custom_org, &row.custom_project)
      },
    ),
    Some(role) => {
      let custom = Custom::of(&row.custom_org, &row.custom_project);
      let reach = access::person_reach_among(&state.db, row.id, user_id, role, custom, access::Among::Live).await?;
      (role, reach, custom)
    },
    // Staff can look, never touch.
    None => (
      Role::Viewer,
      access::reach_from_live(ProjectRole::Viewer, row.live_projects),
      Custom::NONE,
    ),
  };
  Ok((
    row.id,
    role,
    reach,
    custom,
    Scopes::EVERYTHING,
    row.members_create_projects,
    None,
  ))
}

/// A share link's standing in the organization `slug` names: a guest
/// reaching the link's project alone, as a viewer. Another organization is
/// not found.
async fn share_access(
  state: &AppState,
  slug: &str,
  org: Uuid,
  project: Uuid,
) -> Result<(Uuid, Role, Reach, Custom, Scopes, bool, Option<Uuid>), ApiError> {
  let named = sqlx::query_scalar!(
    "SELECT id FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL",
    slug
  )
  .fetch_optional(&state.db)
  .await?;
  if named != Some(org) {
    return Err(ApiError::NotFound("organization"));
  }
  Ok((
    org,
    Role::Guest,
    Reach::one(project, ProjectRole::Viewer),
    Custom::NONE,
    Scopes::of(&[Scope::ChecksRead, Scope::IncidentsRead]),
    false,
    Some(project),
  ))
}

impl OrgAccess {
  /// Holds a request an MCP endpoint narrowed below `/mcp` forwarded to
  /// what its path names, whatever the credential: another organization is
  /// not found, and under a project's endpoint the caller acts as a guest
  /// given that project alone.
  async fn confine(&mut self, state: &AppState, scope: &McpScope) -> Result<(), ApiError> {
    if scope.org.as_ref().is_some_and(|org| *org != self.slug) {
      return Err(ApiError::NotFound("organization"));
    }
    if let Some(named) = &scope.project {
      let project = resolve_project(state, self.org_id, named)
        .await?
        .ok_or(ApiError::NotFound("project"))?;
      self.role = Role::Guest;
      self.reach = std::mem::replace(&mut self.reach, Reach::Every(ProjectRole::Viewer)).narrowed_to(project.id);
      self.custom = Custom::NONE;
      self.only_project = Some(project.id);
    }
    Ok(())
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
  /// What custom roles add to the role here.
  pub extra: ProjectActions,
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
    self.org.permits(self.role, self.extra, action)?;
    if self.archived && !action.while_archived() {
      return Err(archived(&self.project_slug));
    }
    Ok(())
  }

  /// The actions the caller may take here.
  #[must_use]
  pub fn can(&self) -> Vec<ProjectAction> {
    let mut can = self.org.can_with(self.role, self.extra);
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
  let noted = noted.0.lock().map_or_default(|list| list.clone());
  for warning in noted {
    if let Ok(value) = http::HeaderValue::from_str(&warning) {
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
    let (role, extra) = org.reach.grant_in(project.id).ok_or(ApiError::NotFound("project"))?;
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
      extra,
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
  let resolved = if named.len() == 1 {
    vec![reached_project(state, access, Some(&named[0])).await?]
  } else {
    futures::future::try_join_all(named.iter().map(|name| reached_project(state, access, Some(name)))).await?
  };
  let mut ids: Vec<Uuid> = resolved.into_iter().flatten().collect();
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

/// What an agent's grant holds in the organization `slug` names, as
/// [`OrgAccess`] keeps it, once the route's scope and the organization's
/// budgets for it allow the request.
async fn agent_access(
  state: &AppState,
  parts: &Parts,
  actor: &Actor,
  grant: Uuid,
  slug: &str,
) -> Result<(Uuid, Role, Reach, Custom, Scopes, bool, Option<Uuid>), ApiError> {
  let org = agent_standings(state, actor, Some(slug))
    .await?
    .into_iter()
    .next()
    .ok_or(ApiError::NotFound("organization"))?;
  let standing = org.held?;
  route_scope(parts, standing.scopes)?;
  let limits = state.effective_limits(&standing.plan);
  let decision = limiter::take(
    &state.db,
    &[
      (
        format!("agent:{grant}:{}", standing.org_id),
        Quota::per_minute("key", limits.key_requests_per_minute),
      ),
      (
        format!("org:{}", standing.org_id),
        Quota::per_minute("org", limits.org_requests_per_minute),
      ),
    ],
  )
  .await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  Ok((
    standing.org_id,
    standing.role,
    standing.reach,
    standing.custom,
    standing.scopes,
    standing.members_create_projects,
    standing.project,
  ))
}

/// Whether members may create projects in the organization named by
/// `slug`, when it is the one a key belongs to, and whether its network
/// allowlist admits `address`; any other answers as not found.
async fn own_org(state: &AppState, slug: &str, org_id: Uuid, address: Option<&str>) -> Result<(bool, bool), ApiError> {
  sqlx::query!(
    r#"SELECT id, members_create_projects, org_network_admits(id, $2::text::inet) AS "network_ok!"
       FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL"#,
    slug,
    address,
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|row| row.id == org_id)
  .map(|row| (row.members_create_projects, row.network_ok))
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

/// The MCP endpoint a request came in on: `/mcp`, or one organization's or
/// project's below it. Set by the endpoint's middleware and carried onto
/// what it forwards, so a token is accepted only by the endpoint it was
/// issued for.
#[derive(Debug, Clone, Default)]
pub struct McpEndpoint(pub McpScope);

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

/// The client address a request arriving from outside resolved to, carried
/// to the requests the server makes to itself on its behalf (MCP's calls to
/// the API), which have no peer or proxy of their own to read it from.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedClient(pub Option<std::net::IpAddr>);

/// Resolves the client address once, where a request enters, unless the
/// server made the request itself and carries it already.
pub async fn resolve_client(
  State(state): State<AppState>,
  mut request: axum::extract::Request,
  next: axum::middleware::Next,
) -> axum::response::Response {
  if request.extensions().get::<ResolvedClient>().is_none() {
    let (parts, body) = request.into_parts();
    let ip = client_ip(&parts, &state);
    request = axum::extract::Request::from_parts(parts, body);
    request.extensions_mut().insert(ResolvedClient(ip));
  }
  next.run(request).await
}

pub(crate) fn client_ip(parts: &Parts, state: &AppState) -> Option<std::net::IpAddr> {
  if let Some(ResolvedClient(ip)) = parts.extensions.get::<ResolvedClient>() {
    return *ip;
  }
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
pub fn forwarded_for(headers: &http::HeaderMap) -> Option<std::net::IpAddr> {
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn holder_person_standing_enforces_require_mfa_consistently_with_session_auth() {
    let org = Uuid::now_v7();
    let other_org = Uuid::now_v7();
    let session = Some(Uuid::now_v7());

    // When require_mfa is false, password sessions without 2FA are allowed.
    assert!(person_mfa_allowed(
      org,
      false,
      session,
      Some("password"),
      None,
      false,
      false
    ));

    // When require_mfa is true, password/OAuth sessions without second_factor are denied.
    assert!(!person_mfa_allowed(
      org,
      true,
      session,
      Some("password"),
      None,
      false,
      false
    ));
    assert!(!person_mfa_allowed(
      org,
      true,
      session,
      Some("oauth"),
      None,
      false,
      false
    ));

    // A second factor satisfies require_mfa regardless of login method.
    assert!(person_mfa_allowed(
      org,
      true,
      session,
      Some("password"),
      None,
      true,
      false
    ));
    assert!(person_mfa_allowed(
      org,
      true,
      session,
      Some("passkey"),
      None,
      true,
      false
    ));

    // SSO satisfies require_mfa only for the organization whose IdP signed the session in.
    assert!(person_mfa_allowed(
      org,
      true,
      session,
      Some("sso"),
      Some(org),
      false,
      false
    ));
    assert!(!person_mfa_allowed(
      org,
      true,
      session,
      Some("sso"),
      Some(other_org),
      false,
      false
    ));

    // A missing/expired session fails closed when require_mfa is true.
    assert!(!person_mfa_allowed(org, true, session, None, None, false, false));

    // Session-less connect tokens require an active MFA/same-org-SSO session when require_mfa is true.
    assert!(!person_mfa_allowed(org, true, None, None, None, false, false));
    assert!(person_mfa_allowed(org, true, None, None, None, false, true));

    // Consistency with Actor::meets_mfa.
    let user = |method: SessionMethod, sso_org: Option<Uuid>, second_factor: bool| Actor::User {
      user_id: Uuid::now_v7(),
      session_id: Uuid::now_v7(),
      is_staff: false,
      method,
      sso_org,
      second_factor,
    };
    assert!(!user(SessionMethod::Password, None, false).meets_mfa(org));
    assert!(user(SessionMethod::Password, None, true).meets_mfa(org));
    assert!(user(SessionMethod::Sso, Some(org), false).meets_mfa(org));
    assert!(!user(SessionMethod::Sso, Some(other_org), false).meets_mfa(org));
  }
}
