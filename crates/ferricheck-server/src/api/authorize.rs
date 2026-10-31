//! ferricheck as the OAuth 2.1 authorization server for its own MCP
//! endpoint, per the MCP authorization specification.
//!
//! - Discovery: protected resource metadata (RFC 9728) for `/mcp`, named by
//!   the `WWW-Authenticate` challenge `/mcp` answers without a valid token,
//!   and authorization server metadata (RFC 8414).
//! - Clients: Client ID Metadata Documents, and dynamic registration (RFC
//!   7591) for clients written before them (`oauth_client.rs`).
//! - Authorization code with PKCE, `S256` only. The authorization endpoint
//!   checks the request and parks it; the person answers it in the web app
//!   (`api/agents.rs`), and the response carries `iss` (RFC 9207).
//! - Device authorization (RFC 8628) for clients with no browser at hand,
//!   such as the CLI over SSH: the person types a user code in the web app
//!   and answers the same consent screen, while the client polls.
//! - Every grant is for one resource (RFC 8707): the MCP endpoint, whose
//!   tokens only `/mcp` forwards, or the HTTP API, whose tokens `/mcp`
//!   refuses. Access tokens last an hour; refresh tokens rotate on every
//!   use, and one presented twice revokes its grant, as does a code
//!   presented twice.
//! - Revocation (RFC 7009).
//!
//! Tokens, codes and client secrets are stored as SHA-256 hashes.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{RawQuery, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, LOCATION, PRAGMA, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower_http::cors::{Any, CorsLayer};
use uuid::Uuid;

use crate::agent_policy;
use crate::api::agents::{redirect_with, revoke_grant};
use crate::api::audit;
use crate::auth::{AGENT_TOKEN_PREFIX, Bearer, Client, McpClient};
use crate::crypto::{hash_token, new_token};
use crate::error::ApiError;
use crate::limiter::{self, Quota};
use crate::oauth_client::{self, AuthMethod, Kind, Metadata, Refusal};
use crate::scopes::{Scope, Scopes};
use crate::state::AppState;

pub const REFRESH_TOKEN_PREFIX: &str = "fcor";
const ACCESS_LIFETIME: Duration = Duration::from_hours(1);
const REFRESH_LIFETIME: Duration = Duration::from_hours(30 * 24);
const REQUEST_LIFETIME_SECONDS: u32 = 600;
/// How often a device client may poll, at first (RFC 8628 section 3.2);
/// `slow_down` adds five seconds each time it polls sooner.
const DEVICE_POLL_SECONDS: i32 = 5;
/// RFC 8628 section 6.1's base-20 alphabet, without vowels or characters
/// easily mistaken for one another.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";
/// Device codes, which only the client holds.
const DEVICE_CODE_PREFIX: &str = "fcdc";
/// Unauthenticated endpoints, counted per client address. Generous, since
/// a hosted client sends every one of its users' requests from a few.
const PER_ADDRESS: Quota = Quota::per_minute("oauth", 120);

pub fn router() -> Router<AppState> {
  // Browser-based clients read the metadata and call the token endpoints
  // from another origin; none of these take a cookie.
  let cors = CorsLayer::new()
    .allow_origin(Any)
    .allow_methods([Method::GET, Method::POST])
    .allow_headers(Any);
  let open = Router::new()
    .route("/.well-known/oauth-protected-resource", get(resource_metadata))
    .route(
      "/.well-known/oauth-protected-resource/{*resource}",
      get(resource_metadata),
    )
    .route("/.well-known/oauth-authorization-server", get(server_metadata))
    .route(
      "/.well-known/oauth-authorization-server/{*issuer}",
      get(server_metadata),
    )
    .route("/api/v1/oauth/token", post(token))
    .route("/api/v1/oauth/device", post(device))
    .route("/api/v1/oauth/revoke", post(revoke))
    .route("/api/v1/oauth/register", post(register))
    .layer(cors)
    .layer(axum::extract::DefaultBodyLimit::max(64 * 1024));
  Router::new()
    .route("/api/v1/oauth/authorize", get(authorize))
    .merge(open)
}

/// `{origin}/.well-known/{name}{path}`, the path-inserted well-known URL
/// for a resource or issuer (RFC 9728 section 3.1, RFC 8414 section 3.1).
fn well_known(identifier: &str, name: &str) -> String {
  match url::Url::parse(identifier) {
    Ok(url) => format!(
      "{}/.well-known/{name}{}",
      url.origin().ascii_serialization(),
      url.path().trim_end_matches('/')
    ),
    Err(_) => format!("{identifier}/.well-known/{name}"),
  }
}

fn names(scopes: &[Scope]) -> Vec<&'static str> {
  scopes.iter().map(|scope| scope.as_str()).collect()
}

/// Protected resource metadata (RFC 9728) for each resource: `/mcp`, the
/// default the MCP specification has a client fall back to, and `/api`.
async fn resource_metadata(State(state): State<AppState>, resource: Option<axum::extract::Path<String>>) -> Response {
  let (identifier, scopes, name) = match resource.as_ref().map(|path| path.0.trim_matches('/')) {
    None | Some("mcp") => (
      state.config.mcp_resource(),
      names(&crate::mcp::offered_scopes()),
      "ferricheck MCP",
    ),
    Some("api") => (state.config.api_resource(), names(&Scope::ALL), "ferricheck API"),
    Some(_) => return StatusCode::NOT_FOUND.into_response(),
  };
  Json(json!({
    "resource": identifier,
    "authorization_servers": [state.config.issuer()],
    "scopes_supported": scopes,
    "bearer_methods_supported": ["header"],
    "resource_name": name,
  }))
  .into_response()
}

async fn server_metadata(State(state): State<AppState>) -> Json<Value> {
  let issuer = state.config.issuer();
  let mut scopes = names(&Scope::ALL);
  scopes.push("offline_access");
  let methods = ["none", "client_secret_basic", "client_secret_post"];
  Json(json!({
    "issuer": issuer,
    "authorization_endpoint": format!("{issuer}/api/v1/oauth/authorize"),
    "token_endpoint": format!("{issuer}/api/v1/oauth/token"),
    "revocation_endpoint": format!("{issuer}/api/v1/oauth/revoke"),
    "registration_endpoint": format!("{issuer}/api/v1/oauth/register"),
    "device_authorization_endpoint": format!("{issuer}/api/v1/oauth/device"),
    "scopes_supported": scopes,
    "response_types_supported": ["code"],
    "response_modes_supported": ["query"],
    "grant_types_supported": ["authorization_code", "refresh_token", oauth_client::DEVICE_GRANT],
    "token_endpoint_auth_methods_supported": methods,
    "revocation_endpoint_auth_methods_supported": methods,
    "code_challenge_methods_supported": ["S256"],
    "client_id_metadata_document_supported": true,
    "authorization_response_iss_parameter_supported": true,
  }))
}

/// Answers `/mcp` requests that carry no usable token with the challenge
/// that starts an MCP client's OAuth flow (RFC 9728 section 5.1), and lets
/// the rest through to the endpoint, whose tools decide what each may do.
pub async fn protect_mcp(State(state): State<AppState>, request: Request, next: Next) -> Response {
  let token = request
    .headers()
    .get(AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim);
  let refusal = match token {
    None => None,
    // A database hiccup is not a reason to send the client through sign-in.
    Some(token) => match crate::auth::bearer_live(&state, token).await {
      Ok(Bearer::Live) | Err(_) => return next.run(request).await,
      // Signing in again would change nothing until an admin does.
      Ok(Bearer::Refused(reason)) => {
        return (
          StatusCode::FORBIDDEN,
          Json(json!({ "error": { "code": "forbidden", "message": reason } })),
        )
          .into_response();
      },
      Ok(Bearer::Dead) => Some("the token is unknown, expired or revoked"),
    },
  };
  let resource = state.config.mcp_resource();
  let mut challenge = format!(
    r#"Bearer resource_metadata="{}", scope="{}""#,
    well_known(&resource, "oauth-protected-resource"),
    names(&crate::mcp::offered_scopes()).join(" ")
  );
  if let Some(description) = refusal {
    let _ = write!(
      challenge,
      r#", error="invalid_token", error_description="{description}""#
    );
  }
  let mut response = (
    StatusCode::UNAUTHORIZED,
    Json(json!({ "error": { "code": "unauthenticated", "message": refusal.unwrap_or("authentication required") } })),
  )
    .into_response();
  if let Ok(value) = HeaderValue::from_str(&challenge) {
    response.headers_mut().insert(WWW_AUTHENTICATE, value);
  }
  response
}

/// Form or query parameters, each at most once (RFC 6749 section 3.1).
fn parameters(raw: &[u8]) -> Result<HashMap<String, String>, String> {
  let mut map = HashMap::new();
  for (name, value) in url::form_urlencoded::parse(raw) {
    if map.insert(name.to_string(), value.into_owned()).is_some() {
      return Err(format!("{name} is given more than once"));
    }
  }
  Ok(map)
}

/// The same resource, ignoring what RFC 3986 lets differ: the case of the
/// scheme and host, and a trailing slash.
fn same_resource(given: &str, ours: &str) -> bool {
  let canonical = |text: &str| {
    url::Url::parse(text).ok().map(|url| {
      let mut text = url.to_string();
      if text.ends_with('/') {
        text.pop();
      }
      text
    })
  };
  canonical(given).is_some_and(|given| Some(given) == canonical(ours))
}

/// The resource a request names, as this server spells it: the MCP
/// endpoint when it names none, as clients built before RFC 8707 do.
fn resource_of(state: &AppState, given: Option<&str>) -> Option<String> {
  let ours = [state.config.mcp_resource(), state.config.api_resource()];
  match given {
    None => Some(ours[0].clone()),
    Some(given) => ours.into_iter().find(|ours| same_resource(given, ours)),
  }
}

const UNKNOWN_RESOURCE: &str = "tokens are issued only for this server's MCP endpoint and its API";

/// A name a native client gives the machine it runs on, as the person's
/// list of agents shows it: printable, and short.
fn device_name(given: Option<&str>) -> Option<String> {
  let name: String = given?
    .chars()
    .filter(|c| !c.is_control())
    .take(64)
    .collect::<String>()
    .trim()
    .to_owned();
  (!name.is_empty()).then_some(name)
}

/// Space-separated scope names; `offline_access` asks for what every
/// client that may refresh gets anyway.
fn parse_scopes(text: Option<&str>) -> Result<Vec<Scope>, String> {
  let mut scopes = Vec::new();
  for name in text.unwrap_or_default().split_ascii_whitespace() {
    if name == "offline_access" {
      continue;
    }
    let scope: Scope = name.parse().map_err(|_| format!("unknown scope {name}"))?;
    if !scopes.contains(&scope) {
      scopes.push(scope);
    }
  }
  Ok(scopes)
}

fn s256(verifier: &str) -> String {
  URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A PKCE verifier or challenge: 43 to 128 unreserved characters.
fn pkce_shaped(value: &str) -> bool {
  (43..=128).contains(&value.len())
    && value
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

async fn within_quota(state: &AppState, client: &Client) -> Result<(), ApiError> {
  let who = client.ip.map_or_else(|| "unknown".to_owned(), |ip| ip.to_string());
  let decision = limiter::take(&state.db, &[(format!("oauth:{who}"), PER_ADDRESS)]).await?;
  if decision.allowed {
    Ok(())
  } else {
    Err(ApiError::RateLimited(decision.retry_after))
  }
}

fn see_other(location: &str) -> Response {
  (StatusCode::SEE_OTHER, [(LOCATION, location.to_owned())]).into_response()
}

/// A request that cannot go back to its client (an unknown client or a
/// redirect URI it never registered) is explained in the web app instead,
/// so the browser is never sent somewhere unverified.
fn explain(state: &AppState, message: &str) -> Response {
  let message: String = url::form_urlencoded::byte_serialize(message.as_bytes()).collect();
  see_other(&state.config.link(&format!("/authorize?error={message}")))
}

async fn authorize(State(state): State<AppState>, client: Client, RawQuery(query): RawQuery) -> Response {
  if let Err(error) = within_quota(&state, &client).await {
    return error.into_response();
  }
  let params = match parameters(query.unwrap_or_default().as_bytes()) {
    Ok(params) => params,
    Err(message) => return explain(&state, &message),
  };
  let get = |name: &str| params.get(name).map(String::as_str).filter(|value| !value.is_empty());
  let Some(client_id) = get("client_id") else {
    return explain(&state, "the request names no client_id");
  };
  let agent = match oauth_client::resolve(&state, client_id).await {
    Ok(agent) => agent,
    Err(message) => return explain(&state, &message),
  };
  let redirect_uri = match get("redirect_uri") {
    Some(requested) if agent.redirect_for(requested).is_some() => requested.to_owned(),
    Some(_) => return explain(&state, "the redirect URI is not one this application registered"),
    None if agent.redirect_uris.len() == 1 => agent.redirect_uris[0].clone(),
    None => return explain(&state, "the request names no redirect_uri"),
  };
  let client_state = get("state");
  let issuer = state.config.issuer();
  let refuse = |error: &str, description: &str| {
    let mut params = vec![("error", error), ("error_description", description)];
    if let Some(client_state) = client_state {
      params.push(("state", client_state));
    }
    params.push(("iss", issuer.as_str()));
    see_other(&redirect_with(&redirect_uri, &params))
  };
  if get("response_type") != Some("code") {
    return refuse(
      "unsupported_response_type",
      "only the authorization code flow is supported",
    );
  }
  let Some(challenge) = get("code_challenge").filter(|challenge| pkce_shaped(challenge)) else {
    return refuse("invalid_request", "PKCE is required: send code_challenge");
  };
  if get("code_challenge_method") != Some("S256") {
    return refuse("invalid_request", "code_challenge_method must be S256");
  }
  let Some(resource) = resource_of(&state, get("resource")) else {
    return refuse("invalid_target", UNKNOWN_RESOURCE);
  };
  let scopes = match parse_scopes(get("scope")) {
    Ok(scopes) => scopes,
    Err(message) => return refuse("invalid_scope", &message),
  };
  if client_state.is_some_and(|value| value.len() > 1024) {
    return refuse("invalid_request", "state is too long");
  }
  let scope_names: Vec<String> = scopes.iter().map(|scope| scope.as_str().to_owned()).collect();
  let parked = sqlx::query_scalar!(
    "INSERT INTO oauth_requests (client_id, redirect_uri, state, code_challenge, scopes, resource, device_name,
                                 expires_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8)) RETURNING id",
    agent.id,
    redirect_uri,
    client_state,
    challenge,
    &scope_names,
    resource,
    device_name(get("device_name")),
    f64::from(REQUEST_LIFETIME_SECONDS),
  )
  .fetch_one(&state.db)
  .await;
  match parked {
    Ok(id) => see_other(&state.config.link(&format!("/authorize?request={id}"))),
    Err(error) => ApiError::from(error).into_response(),
  }
}

/// An error as the token, revocation and registration endpoints answer it
/// (RFC 6749 section 5.2, RFC 7591 section 3.2.2).
struct OAuthError {
  status: StatusCode,
  code: &'static str,
  description: String,
}

impl OAuthError {
  fn new(code: &'static str, description: impl Into<String>) -> Self {
    let status = if code == "invalid_client" {
      StatusCode::UNAUTHORIZED
    } else {
      StatusCode::BAD_REQUEST
    };
    Self {
      status,
      code,
      description: description.into(),
    }
  }
}

impl From<ApiError> for OAuthError {
  fn from(error: ApiError) -> Self {
    match error {
      ApiError::RateLimited(_) | ApiError::TooMany(_) => Self {
        status: StatusCode::TOO_MANY_REQUESTS,
        code: "temporarily_unavailable",
        description: error.to_string(),
      },
      other => {
        tracing::error!(error = ?other, "OAuth request failed");
        Self {
          status: StatusCode::INTERNAL_SERVER_ERROR,
          code: "server_error",
          description: "internal error".to_owned(),
        }
      },
    }
  }
}

impl From<sqlx::Error> for OAuthError {
  fn from(error: sqlx::Error) -> Self {
    Self::from(ApiError::from(error))
  }
}

impl IntoResponse for OAuthError {
  fn into_response(self) -> Response {
    let mut response = (
      self.status,
      Json(json!({ "error": self.code, "error_description": self.description })),
    )
      .into_response();
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if self.status == StatusCode::UNAUTHORIZED {
      headers.insert(
        WWW_AUTHENTICATE,
        HeaderValue::from_static(r#"Basic realm="ferricheck""#),
      );
    }
    response
  }
}

fn no_store(status: StatusCode, body: Value) -> Response {
  (
    status,
    [
      (CACHE_CONTROL, HeaderValue::from_static("no-store")),
      (PRAGMA, HeaderValue::from_static("no-cache")),
    ],
    Json(body),
  )
    .into_response()
}

/// `client_id` and `client_secret` from HTTP Basic, whose parts are form
/// encoded (RFC 6749 section 2.3.1).
fn basic(headers: &HeaderMap) -> Option<(String, String)> {
  let encoded = headers.get(AUTHORIZATION)?.to_str().ok()?.strip_prefix("Basic ")?;
  let decoded = String::from_utf8(STANDARD.decode(encoded.trim()).ok()?).ok()?;
  let (id, secret) = decoded.split_once(':')?;
  let unescape = |part: &str| {
    url::form_urlencoded::parse(format!("x={part}").as_bytes())
      .next()
      .map(|(_, value)| value.into_owned())
  };
  Some((unescape(id)?, unescape(secret)?))
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
  a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// The client making a token or revocation request: a confidential client
/// proves itself with its secret, a public one names itself.
async fn authenticate(
  state: &AppState,
  headers: &HeaderMap,
  form: &HashMap<String, String>,
) -> Result<oauth_client::Client, OAuthError> {
  let form_id = form.get("client_id").filter(|id| !id.is_empty());
  let form_secret = form.get("client_secret").filter(|secret| !secret.is_empty());
  let (id, secret) = match basic(headers) {
    Some((id, secret)) if form_secret.is_none() && form_id.is_none_or(|form_id| *form_id == id) => (id, Some(secret)),
    Some(_) => {
      return Err(OAuthError::new(
        "invalid_request",
        "authenticate the client one way, not two",
      ));
    },
    None => (
      form_id
        .cloned()
        .ok_or_else(|| OAuthError::new("invalid_client", "client_id is missing"))?,
      form_secret.cloned(),
    ),
  };
  let client = oauth_client::load(&state.db, &id)
    .await?
    .ok_or_else(|| OAuthError::new("invalid_client", "unknown client"))?;
  let proven = match (&client.secret_hash, secret) {
    (Some(hash), Some(secret)) => same_bytes(hash, &hash_token(&secret)),
    (Some(_), None) | (None, Some(_)) => false,
    (None, None) => true,
  };
  if proven {
    Ok(client)
  } else {
    Err(OAuthError::new("invalid_client", "client authentication failed"))
  }
}

async fn token(State(state): State<AppState>, client: Client, headers: HeaderMap, body: Bytes) -> Response {
  match exchange(&state, &client, &headers, &body).await {
    Ok(response) => response,
    Err(error) => error.into_response(),
  }
}

async fn exchange(state: &AppState, from: &Client, headers: &HeaderMap, body: &[u8]) -> Result<Response, OAuthError> {
  within_quota(state, from).await?;
  let form = parameters(body).map_err(|message| OAuthError::new("invalid_request", message))?;
  let client = authenticate(state, headers, &form).await?;
  // A grant is for one resource; a token request may name it, never another.
  let resource = match form.get("resource") {
    Some(given) => {
      Some(resource_of(state, Some(given)).ok_or_else(|| OAuthError::new("invalid_target", UNKNOWN_RESOURCE))?)
    },
    None => None,
  };
  let resource = resource.as_deref();
  match form.get("grant_type").map(String::as_str) {
    Some("authorization_code") => redeem_code(state, &client, &form, resource).await,
    Some("refresh_token") => refresh(state, &client, &form, resource).await,
    Some(oauth_client::DEVICE_GRANT) => redeem_device(state, &client, &form, resource).await,
    Some(_) => Err(OAuthError::new(
      "unsupported_grant_type",
      "only authorization_code, refresh_token and the device code grant are supported",
    )),
    None => Err(OAuthError::new("invalid_request", "grant_type is missing")),
  }
}

/// Refuses a token request naming a resource other than its grant's.
fn same_target(asked: Option<&str>, granted: &str) -> Result<(), OAuthError> {
  match asked {
    Some(asked) if asked != granted => Err(OAuthError::new(
      "invalid_target",
      "the grant is for another resource; sign in again for this one",
    )),
    _ => Ok(()),
  }
}

async fn redeem_code(
  state: &AppState,
  client: &oauth_client::Client,
  form: &HashMap<String, String>,
  resource: Option<&str>,
) -> Result<Response, OAuthError> {
  let code = form
    .get("code")
    .ok_or_else(|| OAuthError::new("invalid_request", "code is missing"))?;
  let verifier = form
    .get("code_verifier")
    .ok_or_else(|| OAuthError::new("invalid_request", "PKCE is required: send code_verifier"))?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT c.grant_id, c.code_challenge, c.redirect_uri, c.used_at, c.expires_at > now() AS "live!",
              g.client_id, g.scopes, g.revoked_at, g.resource
       FROM oauth_codes c JOIN oauth_grants g ON g.id = c.grant_id
       WHERE c.code_hash = $1 FOR UPDATE OF c"#,
    hash_token(code),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| OAuthError::new("invalid_grant", "the code is unknown"))?;
  if row.client_id != client.id {
    return Err(OAuthError::new(
      "invalid_grant",
      "the code was issued to another client",
    ));
  }
  if row.used_at.is_some() {
    revoke_grant(&mut tx, row.grant_id, audit::Actor::SYSTEM, "code_replayed").await?;
    tx.commit().await?;
    return Err(OAuthError::new(
      "invalid_grant",
      "the code was already used, so the access it granted is revoked",
    ));
  }
  if !row.live || row.revoked_at.is_some() {
    return Err(OAuthError::new("invalid_grant", "the code has expired"));
  }
  if form
    .get("redirect_uri")
    .is_some_and(|redirect| *redirect != row.redirect_uri)
  {
    return Err(OAuthError::new(
      "invalid_grant",
      "redirect_uri differs from the authorization request's",
    ));
  }
  if !pkce_shaped(verifier) || !same_bytes(s256(verifier).as_bytes(), row.code_challenge.as_bytes()) {
    return Err(OAuthError::new(
      "invalid_grant",
      "the code_verifier does not match the challenge",
    ));
  }
  same_target(resource, &row.resource)?;
  if let Some(refusal) = agent_policy::grant_refusal(&mut *tx, row.grant_id).await? {
    return Err(OAuthError::new("invalid_grant", refusal));
  }
  sqlx::query!(
    "UPDATE oauth_codes SET used_at = now() WHERE code_hash = $1",
    hash_token(code)
  )
  .execute(&mut *tx)
  .await?;
  let issued = issue(
    &mut tx,
    row.grant_id,
    &row.scopes,
    client.refreshes().then_some(&row.scopes),
  )
  .await?;
  tx.commit().await?;
  Ok(issued)
}

async fn refresh(
  state: &AppState,
  client: &oauth_client::Client,
  form: &HashMap<String, String>,
  resource: Option<&str>,
) -> Result<Response, OAuthError> {
  let token = form
    .get("refresh_token")
    .ok_or_else(|| OAuthError::new("invalid_request", "refresh_token is missing"))?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT t.grant_id, t.rotated_at, t.revoked_at, t.expires_at > now() AS "live!",
              g.client_id, g.scopes, g.revoked_at AS grant_revoked_at, g.resource
       FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id
       WHERE t.token_hash = $1 AND t.kind = 'refresh' FOR UPDATE OF t"#,
    hash_token(token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| OAuthError::new("invalid_grant", "the refresh token is unknown"))?;
  if row.client_id != client.id {
    return Err(OAuthError::new(
      "invalid_grant",
      "the refresh token was issued to another client",
    ));
  }
  if row.grant_revoked_at.is_some() || row.revoked_at.is_some() {
    return Err(OAuthError::new("invalid_grant", "the refresh token is revoked"));
  }
  // Only one party can hold a refresh token that was already exchanged:
  // whoever stole it, or the client it was stolen from.
  if row.rotated_at.is_some() {
    revoke_grant(&mut tx, row.grant_id, audit::Actor::SYSTEM, "refresh_token_reused").await?;
    tx.commit().await?;
    return Err(OAuthError::new(
      "invalid_grant",
      "the refresh token was already used, so the access it granted is revoked",
    ));
  }
  if !row.live {
    return Err(OAuthError::new("invalid_grant", "the refresh token has expired"));
  }
  same_target(resource, &row.resource)?;
  if let Some(refusal) = agent_policy::grant_refusal(&mut *tx, row.grant_id).await? {
    return Err(OAuthError::new("invalid_grant", refusal));
  }
  let granted: Vec<Scope> = row.scopes.iter().filter_map(|name| name.parse().ok()).collect();
  let access_scopes = match form.get("scope") {
    Some(text) => {
      let asked = parse_scopes(Some(text)).map_err(|message| OAuthError::new("invalid_scope", message))?;
      if asked.is_empty() || !Scopes::of(&granted).contains(Scopes::of(&asked)) {
        return Err(OAuthError::new(
          "invalid_scope",
          "a refresh may narrow the granted scopes, never widen them",
        ));
      }
      asked.iter().map(|scope| scope.as_str().to_owned()).collect()
    },
    None => row.scopes.clone(),
  };
  sqlx::query!(
    "UPDATE oauth_tokens SET rotated_at = now() WHERE token_hash = $1",
    hash_token(token)
  )
  .execute(&mut *tx)
  .await?;
  let issued = issue(&mut tx, row.grant_id, &access_scopes, Some(&row.scopes)).await?;
  tx.commit().await?;
  Ok(issued)
}

/// A new access token, and a refresh token when the client refreshes.
async fn issue(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  grant: Uuid,
  scopes: &[String],
  refresh_scopes: Option<&Vec<String>>,
) -> Result<Response, OAuthError> {
  let access = new_token(AGENT_TOKEN_PREFIX);
  sqlx::query!(
    "INSERT INTO oauth_tokens (grant_id, kind, token_hash, scopes, expires_at)
     VALUES ($1, 'access', $2, $3, now() + make_interval(secs => $4))",
    grant,
    hash_token(&access),
    scopes,
    ACCESS_LIFETIME.as_secs_f64(),
  )
  .execute(&mut **tx)
  .await?;
  let mut body = json!({
    "access_token": access,
    "token_type": "Bearer",
    "expires_in": ACCESS_LIFETIME.as_secs(),
    "scope": scopes.join(" "),
  });
  if let Some(refresh_scopes) = refresh_scopes {
    let refresh = new_token(REFRESH_TOKEN_PREFIX);
    sqlx::query!(
      "INSERT INTO oauth_tokens (grant_id, kind, token_hash, scopes, expires_at)
       VALUES ($1, 'refresh', $2, $3, now() + make_interval(secs => $4))",
      grant,
      hash_token(&refresh),
      refresh_scopes,
      REFRESH_LIFETIME.as_secs_f64(),
    )
    .execute(&mut **tx)
    .await?;
    body["refresh_token"] = Value::String(refresh);
  }
  Ok(no_store(StatusCode::OK, body))
}

async fn device(State(state): State<AppState>, from: Client, headers: HeaderMap, body: Bytes) -> Response {
  match authorize_device(&state, &from, &headers, &body).await {
    Ok(response) => response,
    Err(error) => error.into_response(),
  }
}

/// `ABCD-EFGH`: eight letters from [`USER_CODE_ALPHABET`], about 34 bits,
/// with a ten-minute lifetime and lookups limited per person.
fn user_code() -> String {
  use rand::RngExt as _;
  let mut rng = rand::rng();
  (0..8)
    .map(|_| char::from(USER_CODE_ALPHABET[rng.random_range(0..USER_CODE_ALPHABET.len())]))
    .collect()
}

/// A user code as typed: any case, with or without its dash or spaces.
#[must_use]
pub fn normalized_user_code(typed: &str) -> String {
  typed
    .chars()
    .filter(char::is_ascii_alphabetic)
    .map(|c| c.to_ascii_uppercase())
    .collect()
}

/// The device authorization endpoint (RFC 8628 section 3.1): parks the
/// request under a device code for the client and a user code for the
/// person, who answers it on the consent screen after typing the code at
/// `/device`.
async fn authorize_device(
  state: &AppState,
  from: &Client,
  headers: &HeaderMap,
  body: &[u8],
) -> Result<Response, OAuthError> {
  within_quota(state, from).await?;
  let form = parameters(body).map_err(|message| OAuthError::new("invalid_request", message))?;
  let client = authenticate(state, headers, &form).await?;
  if !client.uses_devices() {
    return Err(OAuthError::new(
      "unauthorized_client",
      "this client may not use the device authorization grant",
    ));
  }
  let resource = resource_of(state, form.get("resource").map(String::as_str))
    .ok_or_else(|| OAuthError::new("invalid_target", UNKNOWN_RESOURCE))?;
  let scopes =
    parse_scopes(form.get("scope").map(String::as_str)).map_err(|message| OAuthError::new("invalid_scope", message))?;
  let scope_names: Vec<String> = scopes.iter().map(|scope| scope.as_str().to_owned()).collect();
  let device_code = new_token(DEVICE_CODE_PREFIX);
  // A user code another pending request holds is drawn again.
  let mut code = user_code();
  for _ in 0..5 {
    let inserted = sqlx::query!(
      "INSERT INTO oauth_requests (client_id, scopes, resource, device_name, user_code, device_code_hash,
                                   poll_seconds, expires_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8))
       ON CONFLICT (user_code) DO NOTHING",
      client.id,
      &scope_names,
      resource,
      device_name(form.get("device_name").map(String::as_str)),
      code,
      hash_token(&device_code),
      DEVICE_POLL_SECONDS,
      f64::from(REQUEST_LIFETIME_SECONDS),
    )
    .execute(&state.db)
    .await?;
    if inserted.rows_affected() == 1 {
      let shown = format!("{}-{}", &code[..4], &code[4..]);
      let verification = state.config.link("/device");
      return Ok(no_store(
        StatusCode::OK,
        json!({
          "device_code": device_code,
          "user_code": shown,
          "verification_uri": verification,
          "verification_uri_complete": format!("{verification}?code={shown}"),
          "expires_in": REQUEST_LIFETIME_SECONDS,
          "interval": DEVICE_POLL_SECONDS,
        }),
      ));
    }
    code = user_code();
  }
  Err(OAuthError::from(ApiError::Internal(anyhow::anyhow!(
    "no free user code"
  ))))
}

/// A device client's poll (RFC 8628 section 3.4): pending until the person
/// answers, then the grant's tokens once.
async fn redeem_device(
  state: &AppState,
  client: &oauth_client::Client,
  form: &HashMap<String, String>,
  resource: Option<&str>,
) -> Result<Response, OAuthError> {
  let code = form
    .get("device_code")
    .ok_or_else(|| OAuthError::new("invalid_request", "device_code is missing"))?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT r.id, r.client_id, r.resource, r.grant_id, r.denied_at, r.expires_at > now() AS "live!",
              r.poll_seconds AS "poll_seconds!",
              r.polled_at IS NOT NULL AND r.polled_at + make_interval(secs => r.poll_seconds) > now() AS "early!",
              g.scopes AS "scopes?"
       FROM oauth_requests r LEFT JOIN oauth_grants g ON g.id = r.grant_id AND g.revoked_at IS NULL
       WHERE r.device_code_hash = $1 FOR UPDATE OF r"#,
    hash_token(code),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| OAuthError::new("invalid_grant", "the device code is unknown"))?;
  if row.client_id != client.id {
    return Err(OAuthError::new(
      "invalid_grant",
      "the device code was issued to another client",
    ));
  }
  same_target(resource, &row.resource)?;
  let ended = if row.denied_at.is_some() {
    Some(("access_denied", "the person declined"))
  } else if row.live {
    None
  } else {
    Some(("expired_token", "the code expired; sign in again"))
  };
  if let Some((error, description)) = ended {
    sqlx::query!("DELETE FROM oauth_requests WHERE id = $1", row.id)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    return Err(OAuthError::new(error, description));
  }
  let (Some(grant), Some(scopes)) = (row.grant_id, row.scopes) else {
    if row.early {
      sqlx::query!(
        "UPDATE oauth_requests SET poll_seconds = poll_seconds + 5, polled_at = now() WHERE id = $1",
        row.id
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
      return Err(OAuthError::new("slow_down", "poll less often"));
    }
    sqlx::query!("UPDATE oauth_requests SET polled_at = now() WHERE id = $1", row.id)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    return Err(OAuthError::new(
      "authorization_pending",
      "the person has not answered yet",
    ));
  };
  sqlx::query!("DELETE FROM oauth_requests WHERE id = $1", row.id)
    .execute(&mut *tx)
    .await?;
  if let Some(refusal) = agent_policy::grant_refusal(&mut *tx, grant).await? {
    return Err(OAuthError::new("invalid_grant", refusal));
  }
  let issued = issue(&mut tx, grant, &scopes, client.refreshes().then_some(&scopes)).await?;
  tx.commit().await?;
  Ok(issued)
}

async fn revoke(State(state): State<AppState>, client: Client, headers: HeaderMap, body: Bytes) -> Response {
  match revoke_token(&state, &client, &headers, &body).await {
    Ok(()) => (StatusCode::OK, [(CACHE_CONTROL, HeaderValue::from_static("no-store"))]).into_response(),
    Err(error) => error.into_response(),
  }
}

/// Revokes an access token alone, or a refresh token with its whole grant
/// (RFC 7009 section 2.1). A token that is unknown, or another client's,
/// answers the same as success, so the endpoint tells nobody which tokens
/// exist.
async fn revoke_token(state: &AppState, from: &Client, headers: &HeaderMap, body: &[u8]) -> Result<(), OAuthError> {
  within_quota(state, from).await?;
  let form = parameters(body).map_err(|message| OAuthError::new("invalid_request", message))?;
  let client = authenticate(state, headers, &form).await?;
  let token = form
    .get("token")
    .ok_or_else(|| OAuthError::new("invalid_request", "token is missing"))?;
  let mut tx = state.db.begin().await?;
  let Some(row) = sqlx::query!(
    "SELECT t.id, t.kind, t.grant_id, g.client_id, g.user_id, g.client_name
     FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id WHERE t.token_hash = $1",
    hash_token(token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .filter(|row| row.client_id == client.id) else {
    return Ok(());
  };
  if row.kind == "refresh" {
    let by = Client {
      mcp: Some(McpClient(Some(row.client_name))),
      ..from.clone()
    };
    let actor = audit::Actor {
      user: Some(row.user_id),
      key: None,
      method: "mcp",
      client: Some(&by),
    };
    revoke_grant(&mut tx, row.grant_id, actor, "revoked_by_client").await?;
  } else {
    sqlx::query!(
      "UPDATE oauth_tokens SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
      row.id
    )
    .execute(&mut *tx)
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

async fn register(State(state): State<AppState>, client: Client, body: Bytes) -> Response {
  match register_client(&state, &client, &body).await {
    Ok(response) => response,
    Err(error) => error.into_response(),
  }
}

/// Dynamic client registration (RFC 7591). Open to anyone, as MCP clients
/// need it to be; a registration grants nothing until a person approves a
/// request from it, and one nobody approved within a day is deleted.
async fn register_client(state: &AppState, from: &Client, body: &[u8]) -> Result<Response, OAuthError> {
  within_quota(state, from).await?;
  let metadata: Metadata = serde_json::from_slice(body)
    .map_err(|_| OAuthError::new("invalid_client_metadata", "the body is not client metadata as JSON"))?;
  let checked = metadata.check(false).map_err(|refusal| match refusal {
    Refusal::RedirectUri(message) => OAuthError::new("invalid_redirect_uri", message),
    Refusal::Metadata(message) => OAuthError::new("invalid_client_metadata", message),
  })?;
  let id = new_token(oauth_client::REGISTERED_PREFIX);
  let secret = (checked.auth_method != AuthMethod::None).then(|| new_token(oauth_client::SECRET_PREFIX));
  let issued_at = sqlx::query_scalar!(
    r#"INSERT INTO oauth_clients (id, kind, name, uri, redirect_uris, grant_types, secret_hash)
       VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING extract(epoch FROM created_at)::bigint AS "issued!""#,
    id,
    Kind::Registered.as_str(),
    checked.name,
    checked.uri,
    &checked.redirect_uris,
    &checked.grant_types,
    secret.as_deref().map(hash_token),
  )
  .fetch_one(&state.db)
  .await?;
  let mut body = json!({
    "client_id": id,
    "client_id_issued_at": issued_at,
    "client_name": checked.name,
    "redirect_uris": checked.redirect_uris,
    "grant_types": checked.grant_types,
    "response_types": ["code"],
    "token_endpoint_auth_method": checked.auth_method.as_str(),
  });
  if let Some(uri) = &checked.uri {
    body["client_uri"] = Value::String(uri.clone());
  }
  if let Some(secret) = secret {
    body["client_secret"] = Value::String(secret);
    body["client_secret_expires_at"] = json!(0);
  }
  Ok(no_store(StatusCode::CREATED, body))
}

/// Deletes what the flow leaves behind: requests nobody answered, codes and
/// tokens a day past their expiry (a code replayed within that day still
/// revokes its grant), grants revoked a month ago, and clients no grant or
/// request names a day after they appeared, which is every registration
/// nobody approved.
pub async fn sweep(state: &AppState) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM oauth_requests WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM oauth_codes WHERE expires_at < now() - interval '1 day'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM oauth_tokens WHERE expires_at < now() - interval '1 day'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM oauth_grants WHERE revoked_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!(
    "DELETE FROM oauth_clients c WHERE created_at < now() - interval '1 day' AND kind <> 'first_party'
       AND NOT EXISTS (SELECT 1 FROM oauth_grants g WHERE g.client_id = c.id)
       AND NOT EXISTS (SELECT 1 FROM oauth_requests r WHERE r.client_id = c.id)"
  )
  .execute(&state.db)
  .await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn resources_compare_as_rfc_3986_allows() {
    let ours = "https://ferricheck.example.com/mcp";
    assert!(same_resource("https://ferricheck.example.com/mcp", ours));
    assert!(same_resource("HTTPS://Ferricheck.Example.com/mcp/", ours));
    assert!(!same_resource("https://ferricheck.example.com/", ours));
    assert!(!same_resource("https://other.example.com/mcp", ours));
    assert!(!same_resource("https://ferricheck.example.com/mcp#x", ours));
    assert!(!same_resource("ferricheck.example.com/mcp", ours));
  }

  #[test]
  fn well_known_urls_insert_the_path() {
    assert_eq!(
      well_known("https://ferricheck.example.com/mcp", "oauth-protected-resource"),
      "https://ferricheck.example.com/.well-known/oauth-protected-resource/mcp"
    );
    assert_eq!(
      well_known("https://ferricheck.example.com", "oauth-authorization-server"),
      "https://ferricheck.example.com/.well-known/oauth-authorization-server"
    );
  }

  #[test]
  fn pkce_is_s256_of_a_well_formed_verifier() {
    // RFC 7636 appendix B.
    assert_eq!(
      s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
      "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert!(pkce_shaped("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
    assert!(!pkce_shaped("short"));
    assert!(!pkce_shaped(&"a=".repeat(30)));
  }

  #[test]
  fn scopes_parse_strictly() {
    assert_eq!(
      parse_scopes(Some("checks:read offline_access checks:read")).unwrap(),
      vec![Scope::ChecksRead]
    );
    assert!(parse_scopes(Some("checks:delete")).is_err());
    assert_eq!(parse_scopes(None).unwrap(), Vec::<Scope>::new());
  }

  #[test]
  fn parameters_appear_once() {
    assert!(parameters(b"code=a&code=b").is_err());
    assert_eq!(
      parameters(b"a=1&b=%20").unwrap().get("b").map(String::as_str),
      Some(" ")
    );
  }
}
