//! Who is calling, and with what role in which organization.
//!
//! A browser carries a session cookie; CI, the CLI and agents carry an API key
//! as a bearer token. [`Auth`] resolves either to an [`Actor`]; [`OrgAccess`]
//! additionally resolves the `{org}` path segment and the caller's role in it.

use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::request::Parts;
use axum::http::{Method, header};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use uuid::Uuid;

use crate::crypto::hash_token;
use crate::error::ApiError;
use crate::limiter::{self, Quota};
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "fc_session";
pub const API_KEY_PREFIX: &str = "fck";

#[derive(Debug, Clone)]
pub enum Actor {
  User {
    user_id: Uuid,
    session_id: Uuid,
    is_staff: bool,
  },
  ApiKey {
    key_id: Uuid,
    org_id: Uuid,
    role: Role,
  },
}

impl Actor {
  #[must_use]
  pub const fn user_id(&self) -> Option<Uuid> {
    match self {
      Self::User { user_id, .. } => Some(*user_id),
      Self::ApiKey { .. } => None,
    }
  }

  #[must_use]
  pub const fn key_id(&self) -> Option<Uuid> {
    match self {
      Self::ApiKey { key_id, .. } => Some(*key_id),
      Self::User { .. } => None,
    }
  }

  /// How the audit log names the way this actor reached the API.
  #[must_use]
  pub const fn auth_method(&self, via_mcp: bool) -> &'static str {
    match self {
      Self::User { .. } => "session",
      Self::ApiKey { .. } if via_mcp => "mcp",
      Self::ApiKey { .. } => "api_key",
    }
  }
}

#[derive(Debug, Clone)]
pub struct Auth(pub Actor);

impl Auth {
  /// Routes that only make sense for a person (profile, organization list).
  pub fn user(&self) -> Result<Uuid, ApiError> {
    self
      .0
      .user_id()
      .ok_or(ApiError::Forbidden("API keys cannot use this endpoint"))
  }
}

impl FromRequestParts<AppState> for Auth {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    if let Some(cached) = parts.extensions.get::<Self>() {
      return Ok(cached.clone());
    }
    let (actor, buckets) = if let Some(token) = bearer(parts) {
      api_key(state, token).await?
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

fn bearer(parts: &Parts) -> Option<&str> {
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
    r#"SELECT s.id, s.user_id, s.last_seen_at, u.is_staff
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

/// A key is held to its own budget and to its organization's, which all of
/// the organization's keys share; both come from the plan.
async fn api_key(state: &AppState, token: &str) -> Result<(Actor, Vec<(String, Quota)>), ApiError> {
  if !token.starts_with(API_KEY_PREFIX) {
    return Err(ApiError::Unauthenticated);
  }
  let row = sqlx::query!(
    r#"SELECT k.id, k.org_id, k.role, k.last_used_at, o.plan FROM api_keys k
       JOIN organizations o ON o.id = k.org_id AND o.deletion_requested_at IS NULL
       WHERE k.token_hash = $1 AND k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())"#,
    hash_token(token),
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
      let _ = sqlx::query!("UPDATE api_keys SET last_used_at = now() WHERE id = $1", id)
        .execute(&db)
        .await;
    });
  }
  let role = row.role.parse()?;
  let limits = crate::plans::limits(&row.plan);
  Ok((
    Actor::ApiKey {
      key_id: row.id,
      org_id: row.org_id,
      role,
    },
    vec![
      (
        format!("key:{}", row.id),
        Quota::per_minute("key", limits.key_requests_per_minute),
      ),
      (
        format!("org:{}", row.org_id),
        Quota::per_minute("org", limits.org_requests_per_minute),
      ),
    ],
  ))
}

/// The caller's access to the organization named by the `{org}` path segment.
#[derive(Debug, Clone)]
pub struct OrgAccess {
  pub org_id: Uuid,
  pub slug: String,
  pub role: Role,
  pub actor: Actor,
  pub client: Client,
}

impl OrgAccess {
  pub fn require(&self, role: Role) -> Result<(), ApiError> {
    if self.role.at_least(role) {
      Ok(())
    } else {
      Err(ApiError::Forbidden(match role {
        Role::Owner => "only an owner can do this",
        Role::Admin => "only an admin can do this",
        Role::Member | Role::Viewer => "viewers cannot make changes",
      }))
    }
  }

  /// Writes need at least member.
  pub fn write(&self) -> Result<(), ApiError> {
    self.require(Role::Member)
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
    let (org_id, role) = match &actor {
      Actor::User { user_id, is_staff, .. } => {
        let row = sqlx::query!(
          r#"SELECT o.id, m.role AS "role?" FROM organizations o
             LEFT JOIN memberships m ON m.org_id = o.id AND m.user_id = $2
             WHERE o.slug = $1 AND o.deletion_requested_at IS NULL"#,
          slug,
          user_id,
        )
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound("organization"))?;
        let role = match row.role {
          Some(role) => role.parse()?,
          // Staff can look, never touch.
          None if *is_staff => Role::Viewer,
          None => return Err(ApiError::NotFound("organization")),
        };
        (row.id, role)
      },
      Actor::ApiKey { org_id, role, .. } => {
        let found = sqlx::query_scalar!(
          "SELECT id FROM organizations WHERE slug = $1 AND deletion_requested_at IS NULL",
          slug
        )
        .fetch_optional(&state.db)
        .await?
        .filter(|id| id == org_id)
        .ok_or(ApiError::NotFound("organization"))?;
        (found, *role)
      },
    };
    let client = Client::of(parts, state);
    Ok(Self {
      org_id,
      slug,
      role,
      actor,
      client,
    })
  }
}

/// Marks a request the `/mcp` endpoint forwarded, with the client's name
/// when the request said it. An extension, never a header, so no caller can
/// claim one.
#[derive(Debug, Clone)]
pub struct McpClient(pub Option<String>);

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
    .then(|| {
      parts
        .headers
        .get("x-forwarded-for")?
        .to_str()
        .ok()?
        .split(',')
        .next()?
        .trim()
        .parse()
        .ok()
    })
    .flatten();
  let peer = parts
    .extensions
    .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    .map(|info| info.0.ip());
  forwarded.or(peer)
}
