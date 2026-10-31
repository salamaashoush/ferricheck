//! Browser sessions: a browser kept on a runner at one of the
//! organization's locations for someone elsewhere to drive. A session is a
//! job of kind `session` that a runner claims; the runner opens the browser
//! and connects back with a socket of its own, which every client of the
//! session meets on the replica holding it (see `crate::relay`):
//!
//! - the live view (`.../socket`): screencast frames down, input up, and
//!   for a recording, the steps ferridriver's recorder writes;
//! - a `cdp` session's `DevTools` endpoint (`.../cdp`), a WebSocket relayed
//!   message for message to the runner's `ferridriver browser serve`;
//! - an `mcp` session's MCP endpoint (`.../mcp`), each request relayed to
//!   the runner's `ferridriver mcp` for that browser.
//!
//! A session is refused (429) rather than queued when the organization has
//! as many open as its plan allows or no runner at the location can take it
//! within a few seconds. The runner ends it when it is released, goes
//! unused for its idle timeout, or reaches its hard limit.

use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Query, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ferricheck_core::mux::{Chunk, Control, DataKind, HttpRequestHead, Incoming, StreamReceiver};
use ferricheck_core::recording::{RecorderCommand, RecorderUpdate, RunnerEvent};
use ferricheck_core::session::{
  Binary, MAX_STREAM_MESSAGE, MCP_REQUEST_HEADERS, MCP_RESPONSE_HEADERS, SessionEnd, SessionOutcome, SessionTask,
  decode_binary,
};
use ferricheck_core::{ProjectRole, ScriptStyle, SessionKind, Viewport};
use futures::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message as Upstream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as UpstreamClose;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::runner::Caller;
use crate::api::types::Page;
use crate::api::wait::{self, Wait};
use crate::auth::{Actor, AgentAudience, ProjectAccess};
use crate::crypto::{Crypto, hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::{publish, wake_location};
use crate::relay::{RELAY_TOKEN_HEADER, Session as Held};
use crate::state::AppState;

/// How often an idle socket is pinged, inside the idle limits of the load
/// balancers between it and its peer.
const PING: Duration = Duration::from_secs(20);
/// The largest spec a runner may report.
const MAX_SPEC: usize = 512 * 1024;
pub(crate) const OPEN: [&str; 3] = ["queued", "starting", "active"];
/// The largest message a viewer's socket takes: a command, with room for
/// pasted text.
const MAX_COMMAND: usize = 64 * 1024;
/// How long a request for a session waits for a runner with room before it
/// is refused: long enough for a runner finishing a job to say so.
const ADMISSION_WAIT: Duration = Duration::from_secs(5);
const ADMISSION_POLL: Duration = Duration::from_millis(250);
/// A runner must start a session this soon after it was asked for, or the
/// session ends unstarted rather than waiting in the queue.
const START_DEADLINE_SECONDS: f64 = 30.0;
/// How long a client of a session that has not started yet waits for it.
const READY_WAIT: Duration = Duration::from_mins(1);
/// The longest an MCP request waits for the server's answer to begin.
const MCP_ANSWER: Duration = Duration::from_mins(2);
const MAX_MCP_BODY: usize = 4 * 1024 * 1024;
/// A connect URL's life when the caller names none, and the longest it may
/// ask for; never beyond the session's own end.
const CONNECT_TTL: u32 = 3600;
const MIN_CONNECT_TTL: u32 = 30;
pub const CONNECT_TOKEN_PREFIX: &str = "fcb";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_session))
    .routes(routes!(end))
    .routes(routes!(keepalive))
    .routes(routes!(connect))
}

/// The live view, kept out of the request timeout and compression the other
/// API routes go through.
pub fn sockets() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(socket))
}

/// The endpoints clients drive the browser through, which also take a
/// connect URL's token and an MCP client's access token. Outside the
/// request timeout: a CDP socket or an MCP event stream lasts as long as
/// its client.
pub fn endpoints() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(cdp))
    .routes(routes!(mcp_post, mcp_get, mcp_delete))
    .layer(axum::middleware::from_fn(mark_agent_audience))
}

async fn mark_agent_audience(mut request: Request, next: axum::middleware::Next) -> Response {
  request.extensions_mut().insert(AgentAudience);
  next.run(request).await
}

/// The runner's socket and the ones replicas open to each other.
pub fn streams() -> Router<AppState> {
  Router::new()
    .route("/runner/v1/sessions/{job}/socket", axum::routing::get(runner_socket))
    .route("/internal/v1/sessions/{id}/socket", axum::routing::get(internal_socket))
    .route("/internal/v1/sessions/{id}/cdp", axum::routing::get(internal_cdp))
    .route("/internal/v1/sessions/{id}/mcp", axum::routing::any(internal_mcp))
}

// ── the API ──

/// Who started a session and with what.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartedBy {
  /// The person, directly or through an agent they authorized.
  pub user_id: Option<Uuid>,
  pub user_name: Option<String>,
  pub api_key_id: Option<Uuid>,
  pub api_key_name: Option<String>,
  /// `session` (the web app), `api_key` or `mcp`.
  pub via: String,
  /// The MCP client's name, or the client's user agent.
  pub client: Option<String>,
}

/// A connect URL: the endpoint's address with a token good for this one
/// session and endpoint until it expires, for clients that cannot send an
/// `Authorization` header.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectUrl {
  pub endpoint: SessionKind,
  pub url: String,
  pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSession {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub location_id: Uuid,
  /// The project's tunnel the browser's connections leave through.
  pub tunnel: Option<crate::api::tunnels::TunnelRef>,
  /// What the session offers: `ferridriver` (the live view, and the
  /// recorder for a recording), `cdp` or `mcp`.
  pub kind: SessionKind,
  /// ferridriver's recorder runs on it: a recording.
  pub recorder: bool,
  pub name: Option<String>,
  /// The page it opened on.
  pub url: Option<String>,
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  /// `queued`, `starting`, `active`, `finished`, `failed`, `cancelled`.
  pub status: String,
  /// Why it ended: `stopped`, `time_limit`, `idle`, `error`, `cancelled`,
  /// `runner_lost` or `no_runner`.
  pub ended_reason: Option<String>,
  pub error: Option<String>,
  /// The hard limit, from when it started.
  pub max_seconds: i32,
  /// How long it may go unused: no client connected, nothing sent to it.
  pub idle_seconds: i32,
  /// Someone asked it to end; the runner is closing it.
  pub stop_requested: bool,
  pub started_by: StartedBy,
  pub created_at: DateTime<Utc>,
  pub started_at: Option<DateTime<Utc>>,
  pub ended_at: Option<DateTime<Utc>>,
  /// When someone last asked to keep it alive.
  pub touched_at: Option<DateTime<Utc>>,
  /// A connect URL minted with this answer, when a `cdp` or `mcp` session
  /// is created.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connect: Option<ConnectUrl>,
  /// The caller may drive and end it: whoever started it, or an admin of
  /// its project, holding the right to run sessions there.
  pub drivable: bool,
}

impl BrowserSession {
  fn for_caller(mut self, access: &ProjectAccess) -> Self {
    self.drivable = access.allow(action(self.recorder)).is_ok() && may_drive(access, &self);
    self
  }
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  location_id: Uuid,
  tunnel_id: Option<Uuid>,
  tunnel_name: Option<String>,
  tunnel_ephemeral: Option<bool>,
  kind: String,
  recorder: bool,
  name: Option<String>,
  url: Option<String>,
  device: Option<String>,
  viewport: Option<serde_json::Value>,
  status: String,
  ended_reason: Option<String>,
  error: Option<String>,
  max_seconds: i32,
  idle_seconds: i32,
  stop_requested_at: Option<DateTime<Utc>>,
  created_by: Option<Uuid>,
  user_name: Option<String>,
  api_key_id: Option<Uuid>,
  api_key_name: Option<String>,
  started_via: String,
  client: Option<String>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  ended_at: Option<DateTime<Utc>>,
  touched_at: Option<DateTime<Utc>>,
}

impl From<Row> for BrowserSession {
  fn from(row: Row) -> Self {
    Self {
      id: row.id,
      project_id: row.project_id,
      project_slug: row.project_slug,
      location_id: row.location_id,
      tunnel: row
        .tunnel_id
        .zip(row.tunnel_name)
        .map(|(id, name)| crate::api::tunnels::TunnelRef {
          id,
          name,
          ephemeral: row.tunnel_ephemeral.unwrap_or(false),
        }),
      kind: row.kind.parse().unwrap_or_default(),
      recorder: row.recorder,
      name: row.name,
      url: row.url,
      device: row.device,
      viewport: row.viewport.and_then(|value| serde_json::from_value(value).ok()),
      status: row.status,
      ended_reason: row.ended_reason,
      error: row.error,
      max_seconds: row.max_seconds,
      idle_seconds: row.idle_seconds,
      stop_requested: row.stop_requested_at.is_some(),
      started_by: StartedBy {
        user_id: row.created_by,
        user_name: row.user_name,
        api_key_id: row.api_key_id,
        api_key_name: row.api_key_name,
        via: row.started_via,
        client: row.client,
      },
      created_at: row.created_at,
      started_at: row.started_at,
      ended_at: row.ended_at,
      touched_at: row.touched_at,
      connect: None,
      drivable: false,
    }
  }
}

pub(crate) async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserSession> {
  let row = sqlx::query_as!(
    Row,
    r#"SELECT s.id, s.project_id, p.slug AS project_slug, s.location_id, s.tunnel_id, s.kind, s.recorder, s.name, s.url, s.device, s.viewport,
              s.status, s.ended_reason, s.error, s.max_seconds, s.idle_seconds, s.stop_requested_at, s.created_by,
              (SELECT u.name FROM users u WHERE u.id = s.created_by) AS user_name, s.api_key_id,
              (SELECT k.name FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_name,
              s.started_via, s.client, s.created_at, s.started_at, s.ended_at, s.touched_at,
              t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?"
       FROM browser_sessions s JOIN projects p ON p.id = s.project_id LEFT JOIN tunnels t ON t.id = s.tunnel_id
       WHERE s.id = $1 AND s.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("session"))?;
  Ok(BrowserSession::from(row).for_caller(access))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SessionQuery {
  pub before: Option<Uuid>,
  pub limit: Option<u32>,
  /// Only sessions still open: queued, starting or active.
  #[serde(default)]
  pub open: bool,
}

/// The project's recent sessions, newest first, recordings among them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions", tag = "sessions", params(("org" = String, Path), ("project" = String, Path), SessionQuery),
  responses((status = 200, body = Page<BrowserSession>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(query): Query<SessionQuery>,
) -> ApiResult<Json<Page<BrowserSession>>> {
  let cursor = crate::api::types::Cursor {
    before: query.before,
    limit: query.limit,
  };
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT s.id, s.project_id, p.slug AS project_slug, s.location_id, s.tunnel_id, s.kind, s.recorder, s.name,
              s.url, s.device, s.viewport,
              s.status, s.ended_reason, s.error, s.max_seconds, s.idle_seconds, s.stop_requested_at, s.created_by,
              (SELECT u.name FROM users u WHERE u.id = s.created_by) AS user_name, s.api_key_id,
              (SELECT k.name FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_name,
              s.started_via, s.client, s.created_at, s.started_at, s.ended_at, s.touched_at,
              t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?"
       FROM browser_sessions s JOIN projects p ON p.id = s.project_id LEFT JOIN tunnels t ON t.id = s.tunnel_id
       WHERE s.project_id = $1 AND s.id < $2 AND (NOT $4 OR s.status = ANY($5))
       ORDER BY s.id DESC LIMIT $3"#,
    access.project_id,
    cursor.before(),
    limit + 1,
    query.open,
    &OPEN.map(str::to_owned),
  )
  .fetch_all(&state.db)
  .await?;
  let rows: Vec<BrowserSession> = rows
    .into_iter()
    .map(|row| BrowserSession::from(row).for_caller(&access))
    .collect();
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

/// A session; with `waitSeconds`, held until it has started or ended.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Wait), responses((status = 200, body = BrowserSession)))]
async fn get_session(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = wait::until(
    &state,
    access.org_id,
    &wait,
    || load(&state, &access, id),
    |session| !matches!(session.status.as_str(), "queued" | "starting"),
    |event, _| names(event, id),
  )
  .await?;
  Ok(Json(session))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInput {
  /// Where the browser runs: a location with a runner online.
  pub location_id: Uuid,
  /// One of the project's tunnels for the browser's connections to leave
  /// through, so the session reaches hosts only the tunnel's network can.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  /// What the session offers: `cdp` for Playwright-compatible clients and
  /// agent frameworks, `mcp` for ferridriver's MCP tools on the browser,
  /// `ferridriver` for the live view alone.
  #[serde(default)]
  pub kind: SessionKind,
  /// The page the browser opens on.
  #[serde(default)]
  pub url: Option<String>,
  /// A device from the editor's device list, whose viewport and user agent
  /// the browser takes.
  #[serde(default)]
  pub device: Option<String>,
  /// The viewport, overriding the device's.
  #[serde(default)]
  pub viewport: Option<Viewport>,
  /// What it is for, shown on the sessions page.
  #[serde(default)]
  pub name: Option<String>,
  /// How long it may go unused before it ends, in seconds.
  #[serde(default)]
  pub idle_seconds: Option<u32>,
  /// The most it may run, in seconds, up to the plan's limit.
  #[serde(default)]
  pub max_seconds: Option<u32>,
}

/// What opening a session needs, from the sessions or the recordings API.
pub(crate) struct NewSession {
  pub location_id: Uuid,
  pub tunnel_id: Option<Uuid>,
  pub kind: SessionKind,
  pub recorder: bool,
  pub url: Option<String>,
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  pub name: Option<String>,
  pub idle_seconds: Option<u32>,
  pub max_seconds: Option<u32>,
  /// The audit log's word for it: `session` or `recording`.
  pub noun: &'static str,
}

/// The starting URL and the device, checked.
pub(crate) fn validate_page(
  url: Option<&str>,
  device: Option<&str>,
  viewport: Option<Viewport>,
  url_required: bool,
) -> ApiResult<(Option<url::Url>, Option<String>)> {
  let url = match url.map(str::trim).filter(|url| !url.is_empty()) {
    Some(text) => {
      let url = url::Url::parse(text).map_err(|e| ApiError::invalid("url", format!("invalid URL: {e}")))?;
      if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ApiError::invalid("url", "the URL must be http or https"));
      }
      Some(url)
    },
    None if url_required => return Err(ApiError::invalid("url", "a starting URL is required")),
    None => None,
  };
  let device = device.map(str::trim).filter(|device| !device.is_empty());
  if let Some(device) = device
    && !crate::api::editor::is_device(device)
  {
    return Err(ApiError::invalid("device", format!("no device is called {device}")));
  }
  if let Some(viewport) = viewport
    && !((200..=4000).contains(&viewport.width) && (200..=4000).contains(&viewport.height))
  {
    return Err(ApiError::invalid(
      "viewport",
      "the viewport must be between 200 and 4000 pixels each way",
    ));
  }
  Ok((url, device.map(str::to_owned)))
}

fn busy(code: &'static str, message: String, retry_after: u64) -> ApiError {
  ApiError::Busy {
    code,
    message,
    retry_after,
  }
}

/// Free browser slots at the location for a session: what the runners
/// there that can host one last said they had, less the browser work
/// already waiting for them.
async fn room(state: &AppState, location: Uuid) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"SELECT (coalesce((
               SELECT sum(least((r.capabilities->'slots'->'browser'->>'free')::int,
                                (r.capabilities->'slots'->'cpu'->>'free')::int))
               FROM runners r
               WHERE r.location_id = $1 AND r.revoked_at IS NULL AND r.capabilities IS NOT NULL
                 AND r.last_seen_at > now() - interval '1 minute'
                 AND job_fits(r.capabilities, 'session', 'browser', 'chromium', '{}', '{}', 'process', true)), 0)
             - (SELECT count(*) FROM jobs j
                WHERE j.location_id = $1 AND j.status IN ('queued', 'offered') AND j.resource = 'browser'
                  AND j.scheduled_at <= now()))::bigint AS "room!""#,
    location,
  )
  .fetch_one(&state.db)
  .await
}

async fn open_count(executor: impl sqlx::PgExecutor<'_>, org: Uuid) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"SELECT count(*) AS "count!" FROM browser_sessions WHERE org_id = $1 AND status = ANY($2)"#,
    org,
    &OPEN.map(str::to_owned),
  )
  .fetch_one(executor)
  .await
}

fn over_quota(max: i64) -> ApiError {
  busy(
    "quota_exceeded",
    format!("at most {max} sessions can be open at once on your plan; end one first"),
    30,
  )
}

/// The organization's plan limits, once the project and location are known
/// to be ones its session may use.
async fn plan_limits(state: &AppState, org: Uuid, project: Uuid, location: Uuid) -> ApiResult<crate::plans::Limits> {
  let usable = sqlx::query!(
    r#"SELECT o.plan, EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2) AS "project!"
       FROM organizations o WHERE o.id = $2"#,
    project,
    org,
  )
  .fetch_one(&state.db)
  .await?;
  if !usable.project {
    return Err(ApiError::Unprocessable("unknown project".to_owned()));
  }
  crate::api::locations::refuse_unusable(&state.db, project, &[location], "locationId", true).await?;
  Ok(crate::plans::limits(&usable.plan))
}

/// Refuses a tunnel that is not one of `project`'s, or whose run ended.
async fn tunnel_of(state: &AppState, project: Uuid, tunnel: Uuid) -> ApiResult<()> {
  let usable = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM tunnels WHERE id = $1 AND project_id = $2 AND closed_at IS NULL) AS "e!""#,
    tunnel,
    project,
  )
  .fetch_one(&state.db)
  .await?;
  if usable {
    Ok(())
  } else {
    Err(ApiError::invalid("tunnelId", "the project has no such tunnel"))
  }
}

/// The hard limit and idle timeout a new session gets, in seconds: what it
/// asked for within the plan, else the defaults.
fn lifetime(state: &AppState, new: &NewSession, limits: &crate::plans::Limits) -> ApiResult<(u32, u32)> {
  let plan_max = limits.max_session_seconds;
  let max_seconds = match new.max_seconds {
    Some(seconds) if seconds > plan_max => {
      return Err(ApiError::invalid(
        "maxSeconds",
        format!("your plan keeps a session at most {plan_max} seconds"),
      ));
    },
    Some(seconds) => seconds.max(10),
    None if new.recorder => state
      .config
      .recording_max_minutes
      .max(1)
      .saturating_mul(60)
      .min(plan_max),
    None => plan_max.min(3600),
  };
  let idle_seconds = new
    .idle_seconds
    .unwrap_or(state.config.recording_idle_seconds)
    .clamp(10, max_seconds);
  Ok((max_seconds, idle_seconds))
}

/// Refuses a session the plan's quota has no room for, or that no runner
/// at the location can take within a few seconds, rather than queueing it.
async fn admit(state: &AppState, org: Uuid, location: Uuid, max_sessions: i64) -> ApiResult<()> {
  if open_count(&state.db, org).await? >= max_sessions {
    return Err(over_quota(max_sessions));
  }
  let waited = tokio::time::Instant::now() + ADMISSION_WAIT;
  while room(state, location).await? <= 0 {
    if tokio::time::Instant::now() >= waited {
      return Err(busy(
        "no_capacity",
        "no runner at this location can start a browser session now; try again shortly or pick another location"
          .to_owned(),
        10,
      ));
    }
    tokio::time::sleep(ADMISSION_POLL).await;
  }
  Ok(())
}

/// Opens a session: checks it, refuses it when the plan's quota is reached
/// or no runner can take it soon, and queues its job. Returns its id.
pub(crate) async fn open(state: &AppState, access: &ProjectAccess, new: NewSession) -> ApiResult<Uuid> {
  access.allow(action(new.recorder))?;
  let project = access.project_id;
  let (url, device) = validate_page(new.url.as_deref(), new.device.as_deref(), new.viewport, new.recorder)?;
  let name = new
    .name
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(|name| name.chars().take(200).collect::<String>());
  let limits = plan_limits(state, access.org_id, project, new.location_id).await?;
  if let Some(tunnel) = new.tunnel_id {
    tunnel_of(state, project, tunnel).await?;
  }
  let (max_seconds, idle_seconds) = lifetime(state, &new, &limits)?;
  admit(state, access.org_id, new.location_id, limits.max_sessions).await?;

  let mut tx = state.db.begin().await?;
  // Serializes concurrent opens in one organization, so the quota holds.
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  if open_count(&mut *tx, access.org_id).await? >= limits.max_sessions {
    return Err(over_quota(limits.max_sessions));
  }
  let client = access
    .client
    .mcp
    .as_ref()
    .and_then(|client| client.0.clone())
    .or_else(|| access.client.user_agent.clone());
  let grant = match &access.actor {
    Actor::Agent { grant_id, .. } => Some(*grant_id),
    Actor::User { .. } | Actor::ApiKey { .. } => None,
  };
  let id = sqlx::query_scalar!(
    "INSERT INTO browser_sessions (org_id, project_id, location_id, kind, recorder, name, url, device, viewport,
                                   max_seconds, idle_seconds, created_by, api_key_id, agent_grant_id, started_via,
                                   client, tunnel_id, script_style)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
     RETURNING id",
    access.org_id,
    project,
    new.location_id,
    new.kind.as_str(),
    new.recorder,
    name,
    url.as_ref().map(url::Url::as_str),
    device.as_deref(),
    new
      .viewport
      .map(|viewport| json!({ "width": viewport.width, "height": viewport.height })),
    i32::try_from(max_seconds).unwrap_or(i32::MAX),
    i32::try_from(idle_seconds).unwrap_or(i32::MAX),
    access.actor.user_id(),
    access.actor.key_id(),
    grant,
    access.actor.auth_method(access.client.mcp.is_some()),
    client,
    new.tunnel_id,
    // A recorder writes the steps alone, the style a new check starts in.
    if new.recorder { "script" } else { "test" },
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, browser_session_id, created_by, deadline)
     VALUES ($1, $3, $2, 'session', 'manual', $4, $5, now() + make_interval(secs => $6))",
    access.org_id,
    new.location_id,
    project,
    id,
    access.actor.user_id(),
    START_DEADLINE_SECONDS,
  )
  .execute(&mut *tx)
  .await?;
  wake_location(&mut *tx, new.location_id).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    "session.updated",
    json!({ "sessionId": id, "status": "queued" }),
  )
  .await?;
  audit::record(
    &mut *tx,
    access,
    &format!("{}.created", new.noun),
    id,
    json!({ "kind": new.kind, "url": url.as_ref().map(url::Url::as_str), "locationId": new.location_id,
            "device": device, "name": name, "tunnelId": new.tunnel_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(id)
}

/// Opens a session: a runner at the location starts the browser, and the
/// session's endpoint drives it. Refused with 429 when the plan's quota of
/// open sessions is reached or no runner there can start it within a few
/// seconds; a `cdp` or `mcp` session comes with a connect URL.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions", tag = "sessions", params(("org" = String, Path), ("project" = String, Path)),
  request_body = SessionInput,
  responses((status = 201, body = BrowserSession), (status = 429, description = "Over the quota, or no runner has room")))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<SessionInput>,
) -> ApiResult<(StatusCode, Json<BrowserSession>)> {
  let kind = input.kind;
  let id = open(
    &state,
    &access,
    NewSession {
      location_id: input.location_id,
      tunnel_id: input.tunnel_id,
      kind,
      recorder: false,
      url: input.url,
      device: input.device,
      viewport: input.viewport,
      name: input.name,
      idle_seconds: input.idle_seconds,
      max_seconds: input.max_seconds,
      noun: "session",
    },
  )
  .await?;
  let mut session = load(&state, &access, id).await?;
  if matches!(kind, SessionKind::Cdp | SessionKind::Mcp) {
    session.connect = Some(mint(&state, &access, &session, None).await?);
  }
  Ok((StatusCode::CREATED, Json(session)))
}

/// Who may drive a session: whoever started it (the person, an agent of
/// theirs, or the same API key) and the project's admins.
fn may_drive(access: &ProjectAccess, session: &BrowserSession) -> bool {
  started_by_caller(access, session.started_by.user_id, session.started_by.api_key_id)
    || access.role == ProjectRole::Admin
}

fn started_by_caller(access: &ProjectAccess, user: Option<Uuid>, key: Option<Uuid>) -> bool {
  let same_person = access.actor.user_id().is_some_and(|id| user == Some(id));
  let same_key = access.actor.key_id().is_some_and(|id| key == Some(id));
  same_person || same_key
}

/// Whether the caller may drive and end a session of its project that
/// `user` or `key` started, as [`drivable`] decides it.
pub(crate) fn may_drive_one(access: &ProjectAccess, recorder: bool, user: Option<Uuid>, key: Option<Uuid>) -> bool {
  access.allow(action(recorder)).is_ok() && (started_by_caller(access, user, key) || access.role == ProjectRole::Admin)
}

/// What opening or driving a session takes: a recording is how a check is
/// written, any other session is run.
const fn action(recorder: bool) -> ProjectAction {
  if recorder {
    ProjectAction::ChecksEdit
  } else {
    ProjectAction::SessionsRun
  }
}

/// The session, for a caller about to drive or end it.
pub(crate) async fn drivable(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserSession> {
  let session = load(state, access, id).await?;
  access.allow(action(session.recorder))?;
  if !may_drive(access, &session) {
    return Err(ApiError::Forbidden(
      "only whoever started this session, or a project admin, can drive or end it",
    ));
  }
  Ok(session)
}

/// Ends a session: the runner closes the browser (a recording reports its
/// spec first). One no runner has started yet is cancelled instead.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = BrowserSession), (status = 409)))]
async fn end(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  stop(&state, &access, &session, "session.ended").await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Asks the runner to end a session it started, or cancels one it has not.
pub(crate) async fn stop(
  state: &AppState,
  access: &ProjectAccess,
  session: &BrowserSession,
  action: &str,
) -> ApiResult<()> {
  if session.status == "queued" {
    return cancel(state, access, session.id, action).await;
  }
  let mut tx = state.db.begin().await?;
  let stopped = sqlx::query_scalar!(
    "UPDATE browser_sessions SET stop_requested_at = coalesce(stop_requested_at, now())
     WHERE id = $1 AND status IN ('starting', 'active') RETURNING status",
    session.id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict(format!("the session has already ended ({})", session.status)))?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "session.updated",
    json!({ "sessionId": session.id, "status": stopped, "stopRequested": true }),
  )
  .await?;
  audit::record(&mut *tx, access, action, session.id, json!({})).await?;
  tx.commit().await?;
  Ok(())
}

/// Ends a session at once, keeping nothing it recorded.
pub(crate) async fn cancel(state: &AppState, access: &ProjectAccess, id: Uuid, action: &str) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  if !finish_row(&mut tx, id, SessionEnd::Cancelled, None).await? {
    return Err(ApiError::Conflict("the session has already ended".to_owned()));
  }
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "session.updated",
    json!({ "sessionId": id, "status": "cancelled" }),
  )
  .await?;
  audit::record(&mut *tx, access, action, id, json!({})).await?;
  tx.commit().await?;
  Ok(())
}

/// Keeps a session from ending idle while nothing is connected to it, for
/// a client between connections (`ferricheck session open` does it while it
/// runs).
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/keepalive", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = BrowserSession), (status = 409)))]
async fn keepalive(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  drivable(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    "UPDATE browser_sessions SET touched_at = now() WHERE id = $1 AND status = ANY($2) RETURNING id",
    id,
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the session has ended".to_owned()))?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "session.updated",
    json!({ "sessionId": id, "touched": true }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectInput {
  /// How long the URL lets a client connect, in seconds (30 to 3600,
  /// default 3600); never past the session's own end.
  #[serde(default)]
  pub ttl_seconds: Option<u32>,
}

/// A fresh connect URL for a `cdp` or `mcp` session: its endpoint's address
/// with a token for that endpoint alone, for clients that cannot send an
/// `Authorization` header.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/connect", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = ConnectInput,
  responses((status = 200, body = ConnectUrl), (status = 409)))]
async fn connect(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<ConnectInput>,
) -> ApiResult<Json<ConnectUrl>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  Ok(Json(mint(&state, &access, &session, input.ttl_seconds).await?))
}

/// Mints a connect URL for `session`'s endpoint, stored by its hash.
async fn mint(
  state: &AppState,
  access: &ProjectAccess,
  session: &BrowserSession,
  ttl: Option<u32>,
) -> ApiResult<ConnectUrl> {
  if !matches!(session.kind, SessionKind::Cdp | SessionKind::Mcp) {
    return Err(ApiError::Conflict(
      "only a cdp or mcp session has an endpoint to connect to".to_owned(),
    ));
  }
  if !OPEN.contains(&session.status.as_str()) {
    return Err(ApiError::Conflict("the session has ended".to_owned()));
  }
  let ttl = ttl
    .unwrap_or(CONNECT_TTL)
    .clamp(MIN_CONNECT_TTL, CONNECT_TTL)
    .min(u32::try_from(session.max_seconds).unwrap_or(CONNECT_TTL));
  let token = new_token(CONNECT_TOKEN_PREFIX);
  let mut tx = state.db.begin().await?;
  let expires_at = sqlx::query_scalar!(
    "INSERT INTO browser_session_tokens (session_id, endpoint, token_hash, expires_at, created_by, api_key_id)
     VALUES ($1, $2, $3, now() + make_interval(secs => $4), $5, $6) RETURNING expires_at",
    session.id,
    session.kind.as_str(),
    hash_token(&token),
    f64::from(ttl),
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    "session.connect_url",
    session.id,
    json!({ "endpoint": session.kind, "expiresAt": expires_at }),
  )
  .await?;
  tx.commit().await?;
  Ok(ConnectUrl {
    endpoint: session.kind,
    url: connect_url(
      &state.config.public_url,
      (&access.slug, &access.project_slug),
      session.id,
      session.kind,
      &token,
    )?,
    expires_at,
  })
}

/// Where a client reaches a session's endpoint through the web app: the
/// CDP socket under `/sockets`, whose relay carries a WebSocket, and MCP
/// under `/api`, both by the organization's and the project's slugs.
fn connect_url(
  public: &url::Url,
  (org, project): (&str, &str),
  id: Uuid,
  kind: SessionKind,
  token: &str,
) -> anyhow::Result<String> {
  let mut url = match kind {
    SessionKind::Cdp => {
      let mut url = public.join(&format!("sockets/sessions/{org}/{project}/{id}/cdp"))?;
      let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
      url
        .set_scheme(scheme)
        .map_err(|()| anyhow::anyhow!("the public URL cannot carry a WebSocket"))?;
      url
    },
    SessionKind::Mcp | SessionKind::Ferridriver => {
      public.join(&format!("api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp"))?
    },
  };
  url.query_pairs_mut().append_pair("token", token);
  Ok(url.into())
}

// ── the session's life, for the runner and the reaper ──

/// The status a session takes when it ends this way.
const fn status_for(end: SessionEnd) -> &'static str {
  match end {
    SessionEnd::Stopped | SessionEnd::TimeLimit | SessionEnd::Idle => "finished",
    SessionEnd::Cancelled => "cancelled",
    SessionEnd::Error | SessionEnd::RunnerLost | SessionEnd::NoRunner => "failed",
  }
}

/// Ends a session still open, and its job with it; `false` when it had
/// already ended. The caller publishes the change.
pub(crate) async fn finish_row(
  tx: &mut sqlx::PgConnection,
  id: Uuid,
  end: SessionEnd,
  error: Option<&str>,
) -> sqlx::Result<bool> {
  let ended = sqlx::query_scalar!(
    "UPDATE browser_sessions SET status = $2, ended_reason = $3, error = $4, ended_at = now(),
            relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND status = ANY($5) RETURNING id",
    id,
    status_for(end),
    end.as_str(),
    error,
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?
  .is_some();
  // A leased job the runner no longer finds renewed is one it stops.
  sqlx::query!(
    "UPDATE jobs SET status = 'cancelled', lease_until = NULL, platform_error = $2
     WHERE browser_session_id = $1 AND status IN ('queued', 'offered', 'leased')",
    id,
    status_for(end) == "failed",
  )
  .execute(&mut *tx)
  .await?;
  Ok(ended)
}

/// Ends sessions the control plane gave up on, telling whoever watches.
pub(crate) async fn end_all(state: &AppState, ended: &[(Uuid, SessionEnd, &str)]) -> anyhow::Result<()> {
  for (id, how, error) in ended {
    let mut tx = state.db.begin().await?;
    if finish_row(&mut tx, *id, *how, Some(error)).await?
      && let Some(session) = sqlx::query!("SELECT org_id, project_id FROM browser_sessions WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
    {
      publish(
        &mut *tx,
        session.org_id,
        Some(session.project_id),
        "session.updated",
        json!({ "sessionId": id, "status": status_for(*how) }),
      )
      .await?;
    }
    tx.commit().await?;
  }
  Ok(())
}

/// What a runner that claimed a session's job is to do. Marks the session
/// as starting.
pub(crate) async fn task(state: &AppState, id: Uuid) -> anyhow::Result<SessionTask> {
  let row = sqlx::query!(
    "UPDATE browser_sessions SET status = 'starting' WHERE id = $1 AND status IN ('queued', 'starting')
     RETURNING org_id, project_id, kind, recorder, url, device, viewport, max_seconds, idle_seconds, script_style",
    id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| anyhow::anyhow!("the session has ended"))?;
  publish(
    &state.db,
    row.org_id,
    Some(row.project_id),
    "session.updated",
    json!({ "sessionId": id, "status": "starting" }),
  )
  .await?;
  let device = row.device.as_deref().and_then(crate::api::editor::device);
  let viewport = row
    .viewport
    .and_then(|value| serde_json::from_value::<Viewport>(value).ok())
    .or_else(|| {
      device.map(|device| Viewport {
        width: device.viewport.width,
        height: device.viewport.height,
      })
    });
  let host = row
    .url
    .as_deref()
    .and_then(|url| url::Url::parse(url).ok())
    .and_then(|url| url.host_str().map(str::to_owned))
    .unwrap_or_else(|| "page".to_owned());
  Ok(SessionTask {
    session_id: id,
    kind: row.kind.parse()?,
    url: row.url,
    recorder: row.recorder,
    title: format!("recorded on {host}"),
    style: if row.script_style == "script" {
      ScriptStyle::Script
    } else {
      ScriptStyle::Test
    },
    viewport,
    user_agent: device
      .map(|device| device.user_agent.clone())
      .filter(|agent| !agent.is_empty()),
    max_seconds: u32::try_from(row.max_seconds).unwrap_or(900),
    idle_seconds: u32::try_from(row.idle_seconds).unwrap_or(300),
  })
}

/// The session behind a job leased to the caller, with its kind.
async fn leased_session(state: &AppState, caller: &Caller, job: Uuid) -> ApiResult<(Uuid, Uuid, SessionKind)> {
  let row = sqlx::query!(
    r#"SELECT j.org_id, j.browser_session_id AS "session_id!",
              (SELECT s.kind FROM browser_sessions s WHERE s.id = j.browser_session_id) AS kind
       FROM jobs j
       WHERE j.id = $1 AND ((j.runner_id = $2 AND j.token_hash IS NULL) OR j.token_hash = $3)
         AND j.status = 'leased' AND j.kind = 'session' AND j.browser_session_id IS NOT NULL"#,
    job,
    caller.runner(),
    caller.token_hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Conflict(
    "the session's job is not leased to this runner".to_owned(),
  ))?;
  let kind = row.kind.as_deref().unwrap_or_default().parse().unwrap_or_default();
  Ok((row.org_id, row.session_id, kind))
}

/// How the session ended, with a recording's spec. Ends the job too.
pub async fn finish(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(outcome): Json<SessionOutcome>,
) -> ApiResult<StatusCode> {
  let (org, id, _) = leased_session(&state, &caller, job).await?;
  if outcome.spec.as_ref().is_some_and(|spec| spec.len() > MAX_SPEC) {
    return Err(ApiError::BadRequest("the spec is too large".to_owned()));
  }
  let keeps = outcome.end.keeps_spec();
  let mut tx = state.db.begin().await?;
  let ended = sqlx::query!(
    "UPDATE browser_sessions SET status = $2, ended_reason = $3, error = $4, spec = $5, actions = $6,
            ended_at = now(), relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND status = ANY($7) RETURNING status, project_id",
    id,
    status_for(outcome.end),
    outcome.end.as_str(),
    outcome.error.as_deref(),
    outcome.spec.as_deref().filter(|_| keeps),
    serde_json::Value::Array(if keeps { outcome.actions } else { Vec::new() }),
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE jobs SET status = 'done', lease_until = NULL, platform_error = $2 WHERE id = $1",
    job,
    status_for(outcome.end) == "failed",
  )
  .execute(&mut *tx)
  .await?;
  if let Some(ended) = ended {
    publish(
      &mut *tx,
      org,
      Some(ended.project_id),
      "session.updated",
      json!({ "sessionId": id, "status": ended.status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

// ── the runner's socket ──

/// The runner's socket: frames, recorded steps and stream data up;
/// commands and stream data down. The replica it lands on holds the
/// session and says so on the row, so every client can find it.
async fn runner_socket(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (org, id, kind) = leased_session(&state, &caller, job).await?;
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE + 64)
      .on_upgrade(move |socket| async move {
        if let Err(error) = serve_runner(&state, org, id, kind, socket).await {
          tracing::warn!(session = %id, error = %format!("{error:#}"), "session relay failed");
        }
      }),
  )
}

async fn serve_runner(
  state: &AppState,
  org: Uuid,
  id: Uuid,
  kind: SessionKind,
  socket: WebSocket,
) -> anyhow::Result<()> {
  let mut events = state.hub.subscribe();
  let (session, outbox) = state.relay.open(id, kind);
  match hold(state, org, id).await? {
    None => {
      session.command(RecorderCommand::Cancel).await;
    },
    Some(true) => {
      session.command(RecorderCommand::Stop).await;
    },
    Some(false) => {},
  }
  let (sink, mut stream) = socket.split();
  let writer = tokio::spawn(write_runner(sink, outbox, session.ended.clone()));
  loop {
    tokio::select! {
      message = stream.next() => match message {
        Some(Ok(Message::Binary(message))) => take_binary(&session, &message),
        Some(Ok(Message::Text(text))) => match Control::parse(&text) {
          Some(control) => {
            session.streams.control(&control);
          },
          None => match serde_json::from_str::<RunnerEvent>(&text) {
            Ok(event) => session.runner_event(event),
            Err(error) => tracing::debug!(%error, "unreadable message from a runner"),
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        Some(Ok(_)) => {},
      },
      event = events.recv() => match event.ok().and_then(|event| control(&event, id)) {
        Some(Signal::Command(command)) => {
          session.command(command).await;
        },
        Some(Signal::Touch) => session.touch(),
        None => {},
      },
      () = session.ended.cancelled() => break,
      () = state.shutdown.cancelled() => break,
    }
  }
  state.relay.close(&session);
  writer.abort();
  // The runner came back on this replica, and the row names it already.
  if state.relay.get(id).is_some() {
    return Ok(());
  }
  release(state, org, id).await
}

/// A frame for viewers, or a stream's data for its client.
fn take_binary(session: &Held, message: &Bytes) {
  match decode_binary(message) {
    Some(Binary::Frame(frame)) => session.frame(message.slice(message.len() - frame.len()..)),
    Some(Binary::Data { stream, kind, payload }) => session.streams.deliver(
      stream,
      Chunk {
        kind,
        payload: message.slice(message.len() - payload.len()..),
      },
    ),
    None => tracing::debug!("unreadable binary message from a runner"),
  }
}

/// Names this replica as the session's relay, so its clients find it.
/// `None` when the session has ended, else whether an end was already
/// asked for.
async fn hold(state: &AppState, org: Uuid, id: Uuid) -> anyhow::Result<Option<bool>> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "UPDATE browser_sessions SET relay_replica = $2, relay_url = $3, status = 'active',
            started_at = coalesce(started_at, now())
     WHERE id = $1 AND status IN ('starting', 'active')
     RETURNING stop_requested_at, project_id",
    id,
    state.relay.replica,
    state.config.internal_url.as_ref().map(url::Url::as_str),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(row) = &row {
    publish(
      &mut *tx,
      org,
      Some(row.project_id),
      "session.updated",
      json!({ "sessionId": id, "status": "active" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(row.map(|row| row.stop_requested_at.is_some()))
}

/// Stops naming this replica as the relay, unless another took over.
async fn release(state: &AppState, org: Uuid, id: Uuid) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let left = sqlx::query!(
    "UPDATE browser_sessions SET relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND relay_replica = $2 RETURNING status, project_id",
    id,
    state.relay.replica,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(left) = left {
    publish(
      &mut *tx,
      org,
      Some(left.project_id),
      "session.updated",
      json!({ "sessionId": id, "status": left.status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// Sends the runner its commands and the streams' messages, and a ping when
/// there are none.
async fn write_runner(
  mut sink: futures::stream::SplitSink<WebSocket, Message>,
  mut outbox: crate::relay::Outbox,
  ended: tokio_util::sync::CancellationToken,
) {
  let mut ping = tokio::time::interval(PING);
  loop {
    let message = tokio::select! {
      command = outbox.commands.recv() => match command {
        Some(command) => Message::Text(serde_json::to_string(&command).unwrap_or_default().into()),
        None => break,
      },
      outgoing = outbox.streams.recv() => match outgoing {
        Some(ferricheck_core::mux::Outgoing::Control(control)) => {
          Message::Text(serde_json::to_string(&control).unwrap_or_default().into())
        },
        Some(ferricheck_core::mux::Outgoing::Data(data)) => Message::Binary(data.into()),
        None => break,
      },
      _ = ping.tick() => Message::Ping(Bytes::new()),
      () = ended.cancelled() => break,
    };
    if sink.send(message).await.is_err() {
      break;
    }
  }
  let _ = sink.close().await;
}

/// What a change to the session asks of its runner.
#[derive(Debug, PartialEq)]
enum Signal {
  Command(RecorderCommand),
  Touch,
}

/// To stop when someone ended the session, to give up when it was
/// cancelled, to reset its idle timer when someone asked to keep it.
fn control(event: &crate::events::Event, id: Uuid) -> Option<Signal> {
  if !names(event, id) {
    return None;
  }
  match event.data["status"].as_str() {
    Some("cancelled" | "failed") => Some(Signal::Command(RecorderCommand::Cancel)),
    _ if event.data["stopRequested"] == true => Some(Signal::Command(RecorderCommand::Stop)),
    _ if event.data["touched"] == true => Some(Signal::Touch),
    _ => None,
  }
}

pub(crate) fn names(event: &crate::events::Event, id: Uuid) -> bool {
  event.kind == "session.updated" && event.data["sessionId"].as_str() == Some(id.to_string().as_str())
}

// ── finding the session ──

/// Where a client finds the session.
enum Hub {
  Ended,
  Here(std::sync::Arc<Held>),
  There(url::Url),
  /// Held by a replica with no internal address to reach it by.
  Unreachable,
  Waiting,
}

async fn hub(state: &AppState, id: Uuid) -> Hub {
  let row = sqlx::query!(
    "SELECT status, relay_replica, relay_url FROM browser_sessions WHERE id = $1",
    id
  )
  .fetch_optional(&state.db)
  .await;
  let row = match row {
    Ok(Some(row)) => row,
    Ok(None) => return Hub::Ended,
    // The next look decides; a database hiccup ends nothing.
    Err(_) => return Hub::Waiting,
  };
  if !OPEN.contains(&row.status.as_str()) {
    return Hub::Ended;
  }
  match (row.relay_replica, row.relay_url) {
    (Some(replica), _) if replica == state.relay.replica => state.relay.get(id).map_or(Hub::Waiting, Hub::Here),
    (Some(_), Some(address)) => address.parse().map_or(Hub::Unreachable, Hub::There),
    (Some(_), None) => Hub::Unreachable,
    (None, _) => Hub::Waiting,
  }
}

/// Resolves when the session changes, or when events were missed.
async fn changed(events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::events::Event>>, id: Uuid) {
  loop {
    match events.recv().await {
      Ok(event) if names(&event, id) => return,
      Ok(_) => {},
      Err(_) => return,
    }
  }
}

const UNREACHABLE: &str = "Another server replica holds this session, and this one has no FERRICHECK_INTERNAL_URL \
                           to reach it by. Ask your administrator to set it on every replica.";

/// Where an endpoint's client meets the session.
enum Found {
  Here(std::sync::Arc<Held>),
  There(url::Url),
  /// Why there is nothing to connect to.
  Gone(&'static str),
}

/// Waits up to `patience` for the session's runner to connect somewhere.
async fn find(state: &AppState, id: Uuid, patience: Duration) -> Found {
  let mut events = state.hub.subscribe();
  let deadline = tokio::time::Instant::now() + patience;
  loop {
    match hub(state, id).await {
      Hub::Ended => return Found::Gone("the session has ended"),
      Hub::Here(session) => return Found::Here(session),
      Hub::There(address) => return Found::There(address),
      Hub::Unreachable => return Found::Gone(UNREACHABLE),
      Hub::Waiting => {},
    }
    tokio::select! {
      () = changed(&mut events, id) => {},
      () = tokio::time::sleep(Duration::from_secs(5)) => {},
      () = tokio::time::sleep_until(deadline) => return Found::Gone("the session's browser did not start in time"),
      () = state.shutdown.cancelled() => return Found::Gone("the server is shutting down"),
    }
  }
}

// ── the live view ──

/// What a viewer's input may do.
#[derive(Debug, Clone, Copy)]
struct Rights {
  /// Drive the page: whoever started the session, or a project admin.
  drive: bool,
  /// Use the recorder's controls: the session records.
  record: bool,
}

/// A session's live view: binary messages are screencast frames (an 8-byte
/// header holding the viewport's width and height as big-endian `u32`s,
/// then a JPEG), text messages are `RecorderUpdate`s. Whoever started the
/// session, or a project admin, takes control by sending
/// `RecorderCommand`s as text; anyone else in the project watches.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/socket", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn socket(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  live_view(state, access, id, &headers, upgrade).await
}

/// The live view's socket, for the sessions and the recordings routes.
pub(crate) async fn live_view(
  state: AppState,
  access: ProjectAccess,
  id: Uuid,
  headers: &HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  same_origin(&state, &access, headers)?;
  let session = load(&state, &access, id).await?;
  access.allow(action(session.recorder))?;
  let rights = Rights {
    drive: may_drive(&access, &session),
    record: session.recorder,
  };
  Ok(
    upgrade
      .max_message_size(MAX_COMMAND)
      .on_upgrade(move |socket| serve_client(state, id, rights, socket)),
  )
}

/// A browser sends cookies with a cross-site WebSocket too, and the
/// handshake is a GET, which the cookie check lets through.
fn same_origin(state: &AppState, access: &ProjectAccess, headers: &HeaderMap) -> ApiResult<()> {
  if matches!(access.actor, Actor::User { .. }) {
    let origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
    if origin != Some(state.config.public_origin().as_str()) {
      return Err(ApiError::Forbidden("cross-origin request refused"));
    }
  }
  Ok(())
}

/// Why a viewer stopped.
enum Left {
  /// The person hung up.
  Client,
  /// The runner's side went; look for it again.
  Runner,
}

async fn send(socket: &mut WebSocket, update: &RecorderUpdate) -> bool {
  let text = serde_json::to_string(update).unwrap_or_default();
  socket.send(Message::Text(text.into())).await.is_ok()
}

async fn serve_client(state: AppState, id: Uuid, rights: Rights, mut socket: WebSocket) {
  let mut events = state.hub.subscribe();
  let mut told_waiting = false;
  let mut told_unreachable = false;
  loop {
    let wait = match hub(&state, id).await {
      Hub::Ended => {
        let _ = socket
          .send(Message::Close(Some(CloseFrame {
            code: 1000,
            reason: "the session ended".into(),
          })))
          .await;
        return;
      },
      Hub::Here(session) => {
        told_waiting = false;
        if matches!(serve_viewer(&mut socket, &session, &state, rights).await, Left::Client) {
          return;
        }
        false
      },
      Hub::There(address) => match upstream(&state, &address, id, Purpose::Socket).await {
        Ok(upstream) => {
          told_waiting = false;
          if matches!(proxy(&mut socket, upstream, &state, rights).await, Left::Client) {
            return;
          }
          false
        },
        Err(error) => {
          tracing::warn!(session = %id, %address, error = %format!("{error:#}"), "could not reach the replica relaying a session");
          true
        },
      },
      Hub::Unreachable => {
        if !told_unreachable {
          told_unreachable = true;
          let notice = RecorderUpdate::Notice {
            message: UNREACHABLE.to_owned(),
          };
          if !send(&mut socket, &notice).await {
            return;
          }
        }
        true
      },
      Hub::Waiting => true,
    };
    // The runner's side just went: look again at once, since the session
    // may have ended or moved rather than be waiting.
    if !wait {
      continue;
    }
    if !told_waiting {
      told_waiting = true;
      if !send(&mut socket, &RecorderUpdate::Waiting).await {
        return;
      }
    }
    tokio::select! {
      () = changed(&mut events, id) => {},
      message = socket.recv() => {
        // Input with nobody to take it is dropped; a hang-up ends it all.
        if matches!(message, None | Some(Err(_) | Ok(Message::Close(_)))) {
          return;
        }
      },
      () = tokio::time::sleep(Duration::from_secs(5)) => {},
      () = state.shutdown.cancelled() => return,
    }
  }
}

fn command(text: &str, rights: Rights) -> Result<RecorderCommand, String> {
  let command: RecorderCommand =
    serde_json::from_str(text).map_err(|error| format!("could not read the message: {error}"))?;
  command.validate()?;
  if !rights.drive {
    return Err("only whoever started this session, or a project admin, can take control of it".to_owned());
  }
  let recorder_only = matches!(
    command,
    RecorderCommand::Mode { .. } | RecorderCommand::Assert { .. } | RecorderCommand::Stop
  );
  if recorder_only && !rights.record {
    return Err("this session does not record; end it from the sessions page or the API".to_owned());
  }
  Ok(command)
}

/// Relays between a viewer's socket and the session held here: the newest
/// frame whenever the socket can take one, every update, and its input.
async fn serve_viewer(socket: &mut WebSocket, session: &Held, state: &AppState, rights: Rights) -> Left {
  let (mut frames, mut updates) = session.watch();
  if !send(socket, &session.snapshot()).await {
    return Left::Client;
  }
  let mut ping = tokio::time::interval(PING);
  loop {
    tokio::select! {
      () = session.ended.cancelled() => return Left::Runner,
      () = state.shutdown.cancelled() => return Left::Client,
      message = socket.recv() => match message {
        Some(Ok(Message::Text(text))) => match command(&text, rights) {
          Ok(command) => {
            if !session.command(command).await {
              return Left::Runner;
            }
          },
          Err(message) => {
            if !send(socket, &RecorderUpdate::Notice { message }).await {
              return Left::Client;
            }
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => return Left::Client,
        Some(Ok(_)) => {},
      },
      update = updates.recv() => {
        let update = match update {
          Ok(update) => update,
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => session.snapshot(),
          Err(tokio::sync::broadcast::error::RecvError::Closed) => return Left::Runner,
        };
        if !send(socket, &update).await {
          return Left::Client;
        }
      },
      changed = frames.changed() => {
        if changed.is_err() {
          return Left::Runner;
        }
        let frame = frames.borrow_and_update().clone();
        if let Some(frame) = frame
          && socket.send(Message::Binary(frame)).await.is_err()
        {
          return Left::Client;
        }
      },
      _ = ping.tick() => {
        if socket.send(Message::Ping(Bytes::new())).await.is_err() {
          return Left::Client;
        }
      },
    }
  }
}

/// What a replica asks another replica's socket or request for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
  Socket,
  Cdp,
  Mcp,
}

impl Purpose {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Socket => "socket",
      Self::Cdp => "cdp",
      Self::Mcp => "mcp",
    }
  }
}

/// A token another replica presents to reach `purpose` of session `id`
/// here, sealed with the key every replica shares.
fn relay_token(crypto: &Crypto, id: Uuid, purpose: Purpose) -> anyhow::Result<String> {
  crate::relay::relay_token(crypto, id, purpose.as_str())
}

fn relay_token_valid(crypto: &Crypto, token: &str, id: Uuid, purpose: Purpose) -> bool {
  crate::relay::relay_token_valid(crypto, token, id, purpose.as_str())
}

fn relayed(state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose) -> ApiResult<std::sync::Arc<Held>> {
  let token = headers
    .get(RELAY_TOKEN_HEADER)
    .and_then(|value| value.to_str().ok())
    .ok_or(ApiError::Unauthenticated)?;
  if !relay_token_valid(&state.crypto, token, id, purpose) {
    return Err(ApiError::Unauthenticated);
  }
  state.relay.get(id).ok_or(ApiError::NotFound("session"))
}

async fn upstream(
  state: &AppState,
  address: &url::Url,
  id: Uuid,
  purpose: Purpose,
) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
  let url = address.join(&format!("internal/v1/sessions/{id}/{}", purpose.as_str()))?;
  let request = state
    .relay
    .http
    .get(url)
    .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, purpose)?);
  ferricheck_core::recording::websocket(request).await
}

/// Relays between a viewer's socket here and the session on another
/// replica. The input is checked here as well as there, so nothing
/// malformed or unpermitted crosses between replicas.
async fn proxy(
  socket: &mut WebSocket,
  upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  state: &AppState,
  rights: Rights,
) -> Left {
  let (mut up, mut down) = upstream.split();
  let mut ping = tokio::time::interval(PING);
  loop {
    tokio::select! {
      () = state.shutdown.cancelled() => return Left::Client,
      message = socket.recv() => match message {
        Some(Ok(Message::Text(text))) => match command(&text, rights) {
          Ok(_) => {
            if up.send(Upstream::Text(text.as_str().into())).await.is_err() {
              return Left::Runner;
            }
          },
          Err(message) => {
            if !send(socket, &RecorderUpdate::Notice { message }).await {
              return Left::Client;
            }
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => {
          let _ = up.close().await;
          return Left::Client;
        },
        Some(Ok(_)) => {},
      },
      message = down.next() => {
        let relayed = match message {
          Some(Ok(Upstream::Text(text))) => Message::Text(text.as_str().into()),
          Some(Ok(Upstream::Binary(frame))) => Message::Binary(frame),
          Some(Ok(Upstream::Close(_)) | Err(_)) | None => return Left::Runner,
          Some(Ok(_)) => continue,
        };
        if socket.send(relayed).await.is_err() {
          let _ = up.close().await;
          return Left::Client;
        }
      },
      _ = ping.tick() => {
        if socket.send(Message::Ping(Bytes::new())).await.is_err() {
          return Left::Client;
        }
      },
    }
  }
}

/// The live view another replica opens to relay a viewer of a session held
/// here; that replica checked what the viewer may do.
async fn internal_socket(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let session = relayed(&state, &headers, id, Purpose::Socket)?;
  let rights = Rights {
    drive: true,
    record: true,
  };
  Ok(
    upgrade
      .max_message_size(MAX_COMMAND)
      .on_upgrade(move |mut socket| async move {
        serve_viewer(&mut socket, &session, &state, rights).await;
        let _ = socket.send(Message::Close(None)).await;
      }),
  )
}

// ── the endpoints ──

/// Who connects to a session's endpoint: the holder of a connect URL's
/// token, or a caller of the API.
pub enum EndpointCaller {
  Token { session: Uuid, endpoint: SessionKind },
  Access(Box<ProjectAccess>),
}

fn query_token(parts: &Parts) -> Option<String> {
  let query = parts.uri.query()?;
  url::form_urlencoded::parse(query.as_bytes())
    .find(|(name, _)| name == "token")
    .map(|(_, value)| value.into_owned())
}

impl FromRequestParts<AppState> for EndpointCaller {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let bearer = crate::auth::bearer(parts)
      .filter(|token| {
        token
          .strip_prefix(CONNECT_TOKEN_PREFIX)
          .is_some_and(|rest| rest.starts_with('_'))
      })
      .map(str::to_owned);
    let Some(token) = query_token(parts).or(bearer) else {
      return Ok(Self::Access(Box::new(
        ProjectAccess::from_request_parts(parts, state).await?,
      )));
    };
    let params = RawPathParams::from_request_parts(parts, state)
      .await
      .map_err(|_| ApiError::Unauthenticated)?;
    let param = |name: &str| {
      params
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
    };
    let (slug, project, id) = (
      param("org"),
      param("project"),
      param("id").and_then(|id| id.parse::<Uuid>().ok()),
    );
    let row = sqlx::query!(
      r#"SELECT t.session_id, t.endpoint, o.slug, p.slug AS project_slug, p.id AS project_id
         FROM browser_session_tokens t
         JOIN browser_sessions s ON s.id = t.session_id
         JOIN organizations o ON o.id = s.org_id AND o.deletion_requested_at IS NULL
         JOIN projects p ON p.id = s.project_id
         WHERE t.token_hash = $1 AND t.expires_at > now()"#,
      hash_token(&token),
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthenticated)?;
    // A token opens its own session's endpoint and nothing else; any other
    // answers as no credential at all.
    let own_project = project
      .as_deref()
      .is_some_and(|named| named == row.project_slug || named == row.project_id.to_string());
    if slug.as_deref() != Some(row.slug.as_str()) || !own_project || id != Some(row.session_id) {
      return Err(ApiError::Unauthenticated);
    }
    Ok(Self::Token {
      session: row.session_id,
      endpoint: row.endpoint.parse()?,
    })
  }
}

/// Checks that `caller` may use `endpoint` of session `id` now.
async fn authorize(
  state: &AppState,
  caller: EndpointCaller,
  id: Uuid,
  endpoint: SessionKind,
  headers: &HeaderMap,
) -> ApiResult<()> {
  match caller {
    EndpointCaller::Token {
      session,
      endpoint: granted,
    } => {
      if session != id || granted != endpoint {
        return Err(ApiError::Unauthenticated);
      }
      let open = sqlx::query_scalar!(
        r#"SELECT status = ANY($2) AS "open!" FROM browser_sessions WHERE id = $1"#,
        id,
        &OPEN.map(str::to_owned),
      )
      .fetch_optional(&state.db)
      .await?
      .unwrap_or(false);
      if !open {
        return Err(ApiError::Gone("the session has ended".to_owned()));
      }
    },
    EndpointCaller::Access(access) => {
      same_origin(state, &access, headers)?;
      let session = drivable(state, &access, id).await?;
      if session.kind != endpoint {
        return Err(ApiError::NotFound("endpoint"));
      }
      if !OPEN.contains(&session.status.as_str()) {
        return Err(ApiError::Gone("the session has ended".to_owned()));
      }
    },
  }
  Ok(())
}

/// A `cdp` session's `DevTools` endpoint: a WebSocket a CDP client
/// (`connectOverCDP`, `ferridriver test --connect`) dials, relayed message
/// for message to the browser. Takes the token of a connect URL as
/// `?token=`, an API key or an MCP client's access token with
/// `sessions:run`. A session not started yet is waited for.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn cdp(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  authorize(&state, caller, id, SessionKind::Cdp, &headers).await?;
  tracing::info!(session = %id, "CDP client connected");
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE)
      .on_upgrade(move |socket| serve_cdp(state, id, socket)),
  )
}

async fn close_socket(mut socket: WebSocket, code: u16, reason: &str) {
  let _ = socket
    .send(Message::Close(Some(CloseFrame {
      code,
      reason: reason.to_owned().into(),
    })))
    .await;
}

async fn serve_cdp(state: AppState, id: Uuid, socket: WebSocket) {
  match find(&state, id, READY_WAIT).await {
    Found::Here(session) => cdp_local(socket, &session).await,
    Found::There(address) => match upstream(&state, &address, id, Purpose::Cdp).await {
      Ok(upstream) => pipe(socket, upstream).await,
      Err(error) => {
        tracing::warn!(session = %id, %address, error = %format!("{error:#}"), "could not reach the replica relaying a session");
        close_socket(socket, 1011, "the replica holding the session could not be reached").await;
      },
    },
    Found::Gone(reason) => close_socket(socket, 1011, reason).await,
  }
}

fn to_upstream(message: Message) -> Option<Upstream> {
  match message {
    Message::Text(text) => Some(Upstream::Text(text.as_str().into())),
    Message::Binary(data) => Some(Upstream::Binary(data)),
    _ => None,
  }
}

/// A CDP client's socket bridged to a stream on the runner's socket held
/// here. Each direction runs on its own, so a client slow to read never
/// stops its own requests from going out, nor the other way round.
async fn cdp_local(socket: WebSocket, session: &Held) {
  let Some((sender, mut receiver)) = session.open_stream(None).await else {
    close_socket(socket, 1013, "the session has as many connections as it takes").await;
    return;
  };
  let (mut sink, mut stream) = socket.split();
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      let sent = match &message {
        Message::Text(text) => sender.send(DataKind::Text, text.as_bytes()).await,
        Message::Binary(data) => sender.send(DataKind::Binary, data).await,
        Message::Close(_) => break,
        Message::Ping(_) | Message::Pong(_) => Ok(()),
      };
      if sent.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  };
  let down = async move {
    let mut ping = tokio::time::interval(PING);
    let close = loop {
      let message = tokio::select! {
        incoming = receiver.recv() => match incoming {
          Some(Incoming::Data(chunk)) => match chunk.kind {
            DataKind::Text => match String::from_utf8(chunk.payload.to_vec()) {
              Ok(text) => Message::Text(text.into()),
              Err(_) => break Some((1007, "the browser sent text that is not UTF-8".to_owned())),
            },
            DataKind::Binary | DataKind::Bytes => Message::Binary(chunk.payload),
          },
          Some(Incoming::Response { .. }) => continue,
          Some(Incoming::End(None)) => break Some((1000, "the browser closed the connection".to_owned())),
          Some(Incoming::End(Some(error))) => break Some((1011, error)),
          None => break Some((1011, "the runner's connection to the session dropped".to_owned())),
        },
        _ = ping.tick() => Message::Ping(Bytes::new()),
      };
      if sink.send(message).await.is_err() {
        break None;
      }
    };
    if let Some((code, reason)) = close {
      let reason: String = reason.chars().take(120).collect();
      let _ = sink
        .send(Message::Close(Some(CloseFrame {
          code,
          reason: reason.into(),
        })))
        .await;
    }
  };
  tokio::select! {
    () = up => {},
    () = down => {},
  }
}

/// A client's socket here and the holding replica's socket for it, joined
/// message for message, each direction on its own.
async fn pipe(socket: WebSocket, upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>) {
  let (mut sink, mut stream) = socket.split();
  let (mut to_holder, mut from_holder) = upstream.split();
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      if matches!(message, Message::Close(_)) {
        break;
      }
      if let Some(message) = to_upstream(message)
        && to_holder.send(message).await.is_err()
      {
        return;
      }
    }
    let _ = to_holder.close().await;
  };
  let down = async move {
    let mut ping = tokio::time::interval(PING);
    loop {
      let message = tokio::select! {
        message = from_holder.next() => match message {
          Some(Ok(Upstream::Text(text))) => Message::Text(text.as_str().into()),
          Some(Ok(Upstream::Binary(data))) => Message::Binary(data),
          Some(Ok(Upstream::Close(frame))) => {
            let frame = frame.map(|UpstreamClose { code, reason }| CloseFrame {
              code: code.into(),
              reason: reason.as_str().into(),
            });
            let _ = sink.send(Message::Close(frame)).await;
            return;
          },
          Some(Ok(_)) => continue,
          Some(Err(_)) | None => {
            let _ = sink
              .send(Message::Close(Some(CloseFrame {
                code: 1011,
                reason: "the replica holding the session went away".into(),
              })))
              .await;
            return;
          },
        },
        _ = ping.tick() => Message::Ping(Bytes::new()),
      };
      if sink.send(message).await.is_err() {
        return;
      }
    }
  };
  tokio::select! {
    () = up => {},
    () = down => {},
  }
}

/// The CDP socket another replica opens to relay a client of a session held
/// here; that replica checked the client.
async fn internal_cdp(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let session = relayed(&state, &headers, id, Purpose::Cdp)?;
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE)
      .on_upgrade(move |socket| async move { cdp_local(socket, &session).await }),
  )
}

/// An `mcp` session's MCP endpoint (streamable HTTP): each request is
/// relayed to ferridriver's MCP server for the session's browser, its
/// answer streamed back. Takes the token of a connect URL as `?token=`, an
/// API key or an MCP client's access token with `sessions:run`.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "The MCP server's answer, JSON or an event stream")))]
async fn mcp_post(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

/// The MCP endpoint's event stream for messages the server starts.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "An event stream")))]
async fn mcp_get(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

/// Ends the client's MCP session on the server; the browser session stays.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "The MCP server's answer")))]
async fn mcp_delete(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

async fn mcp(state: AppState, caller: EndpointCaller, id: Uuid, request: Request) -> ApiResult<Response> {
  authorize(&state, caller, id, SessionKind::Mcp, request.headers()).await?;
  match find(&state, id, READY_WAIT).await {
    Found::Here(session) => mcp_local(&session, request).await,
    Found::There(address) => mcp_remote(&state, &address, id, request).await,
    Found::Gone(reason) => Err(ApiError::Unavailable(reason.to_owned())),
  }
}

fn kept_headers(headers: &HeaderMap, allowed: &[&str]) -> Vec<(String, String)> {
  headers
    .iter()
    .filter(|(name, _)| allowed.contains(&name.as_str()))
    .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned())))
    .collect()
}

fn header_map(headers: &[(String, String)], allowed: &[&str]) -> HeaderMap {
  let mut map = HeaderMap::new();
  for (name, value) in headers {
    let name = name.to_ascii_lowercase();
    if !allowed.contains(&name.as_str()) {
      continue;
    }
    if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(value)) {
      map.append(name, value);
    }
  }
  map
}

/// One MCP request as a stream on the runner's socket held here: the
/// request's head and body up, the answer's head and body down as the
/// server writes them, an event stream included.
async fn mcp_local(session: &Held, request: Request) -> ApiResult<Response> {
  let (parts, body) = request.into_parts();
  let head = HttpRequestHead {
    method: parts.method.to_string(),
    headers: kept_headers(&parts.headers, MCP_REQUEST_HEADERS),
  };
  let Some((sender, mut receiver)) = session.open_stream(Some(head)).await else {
    return Err(ApiError::Unavailable(
      "the session has as many connections as it takes".to_owned(),
    ));
  };
  tokio::spawn(async move {
    let mut body = body.into_data_stream();
    let mut size = 0;
    while let Some(Ok(chunk)) = body.next().await {
      size += chunk.len();
      if size > MAX_MCP_BODY || sender.send(DataKind::Binary, &chunk).await.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  });
  let (status, headers) = match tokio::time::timeout(MCP_ANSWER, receiver.recv()).await {
    Ok(Some(Incoming::Response { status, headers })) => (status, headers),
    Ok(Some(Incoming::End(Some(error)))) => return Err(ApiError::Unavailable(error)),
    Ok(_) => {
      return Err(ApiError::Unavailable(
        "the session's MCP server did not answer".to_owned(),
      ));
    },
    Err(_) => {
      return Err(ApiError::Unavailable(
        "the session's MCP server took too long to answer".to_owned(),
      ));
    },
  };
  let mut response = Body::from_stream(answer(receiver)).into_response();
  *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
  *response.headers_mut() = header_map(&headers, MCP_RESPONSE_HEADERS);
  Ok(response)
}

/// The body of an MCP answer as it arrives.
fn answer(receiver: StreamReceiver) -> impl futures::Stream<Item = std::io::Result<Bytes>> {
  futures::stream::unfold(receiver, |mut receiver| async move {
    loop {
      match receiver.recv().await? {
        Incoming::Data(chunk) => return Some((Ok(chunk.payload), receiver)),
        Incoming::Response { .. } => {},
        Incoming::End(None) => return None,
        Incoming::End(Some(error)) => return Some((Err(std::io::Error::other(error)), receiver)),
      }
    }
  })
}

/// One MCP request relayed to the replica holding the session.
async fn mcp_remote(state: &AppState, address: &url::Url, id: Uuid, request: Request) -> ApiResult<Response> {
  let (parts, body) = request.into_parts();
  let url = address
    .join(&format!("internal/v1/sessions/{id}/mcp"))
    .map_err(anyhow::Error::from)?;
  let mut forwarded = state
    .relay
    .http
    .request(parts.method.clone(), url)
    .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, Purpose::Mcp)?)
    .body(reqwest::Body::wrap_stream(body.into_data_stream()));
  for (name, value) in kept_headers(&parts.headers, MCP_REQUEST_HEADERS) {
    forwarded = forwarded.header(name, value);
  }
  let answer = forwarded
    .send()
    .await
    .map_err(|error| ApiError::Unavailable(format!("the replica holding the session could not be reached: {error}")))?;
  let status = answer.status();
  let headers = kept_headers(answer.headers(), MCP_RESPONSE_HEADERS);
  let mut response = Body::from_stream(answer.bytes_stream()).into_response();
  *response.status_mut() = status;
  *response.headers_mut() = header_map(&headers, MCP_RESPONSE_HEADERS);
  Ok(response)
}

/// An MCP request another replica relays for a client of a session held
/// here; that replica checked the client.
async fn internal_mcp(State(state): State<AppState>, Path(id): Path<Uuid>, request: Request) -> ApiResult<Response> {
  let session = relayed(&state, request.headers(), id, Purpose::Mcp)?;
  mcp_local(&session, request).await
}

#[cfg(test)]
mod tests {
  use super::*;

  fn event(data: serde_json::Value) -> crate::events::Event {
    crate::events::Event {
      org_id: Uuid::nil(),
      project_id: None,
      kind: "session.updated".to_owned(),
      data,
    }
  }

  #[test]
  fn changes_to_the_session_become_signals_for_its_runner() {
    let id = Uuid::now_v7();
    let stop = event(json!({ "sessionId": id, "status": "active", "stopRequested": true }));
    assert_eq!(control(&stop, id), Some(Signal::Command(RecorderCommand::Stop)));
    let cancelled = event(json!({ "sessionId": id, "status": "cancelled" }));
    assert_eq!(control(&cancelled, id), Some(Signal::Command(RecorderCommand::Cancel)));
    let touched = event(json!({ "sessionId": id, "touched": true }));
    assert_eq!(control(&touched, id), Some(Signal::Touch));
    let started = event(json!({ "sessionId": id, "status": "active" }));
    assert_eq!(control(&started, id), None);
    assert_eq!(control(&stop, Uuid::now_v7()), None, "another session's stop");
  }

  #[test]
  fn the_socket_takes_only_well_formed_permitted_commands() {
    let all = Rights {
      drive: true,
      record: true,
    };
    assert_eq!(
      command(r#"{"type":"insert_text","text":"salama@example.com"}"#, all),
      Ok(RecorderCommand::InsertText {
        text: "salama@example.com".into()
      })
    );
    assert!(command(r#"{"type":"cancel"}"#, all).is_err());
    assert!(command(r#"{"type":"run","code":"process.exit()"}"#, all).is_err());
    assert!(command("not json", all).is_err());
    let watching = Rights {
      drive: false,
      record: true,
    };
    assert!(command(r#"{"type":"mouse_move","x":1,"y":2}"#, watching).is_err());
    let browsing = Rights {
      drive: true,
      record: false,
    };
    assert!(command(r#"{"type":"mouse_move","x":1,"y":2}"#, browsing).is_ok());
    assert!(command(r#"{"type":"mode","mode":"assertingText"}"#, browsing).is_err());
    assert!(command(r#"{"type":"stop"}"#, browsing).is_err());
  }

  #[test]
  fn a_relay_token_opens_only_its_session_and_purpose() {
    let crypto = Crypto::from_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    let id = Uuid::now_v7();
    let token = relay_token(&crypto, id, Purpose::Cdp).unwrap();
    assert!(relay_token_valid(&crypto, &token, id, Purpose::Cdp));
    assert!(!relay_token_valid(&crypto, &token, id, Purpose::Mcp));
    assert!(!relay_token_valid(&crypto, &token, Uuid::now_v7(), Purpose::Cdp));
    let other = Crypto::from_base64("HxwdHh8AAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRo=").unwrap();
    assert!(
      !relay_token_valid(&other, &token, id, Purpose::Cdp),
      "sealed with another key"
    );
    assert!(!relay_token_valid(&crypto, "not-a-token", id, Purpose::Cdp));
  }

  #[test]
  fn sessions_end_in_the_status_their_reason_implies() {
    assert_eq!(status_for(SessionEnd::Idle), "finished");
    assert_eq!(status_for(SessionEnd::RunnerLost), "failed");
    assert_eq!(status_for(SessionEnd::Cancelled), "cancelled");
  }

  #[test]
  fn connect_urls_go_through_the_web_app() {
    let id = Uuid::nil();
    let public: url::Url = "https://app.example.com/".parse().unwrap();
    let place = ("acme", "storefront");
    let cdp = connect_url(&public, place, id, SessionKind::Cdp, "fcb_abc").unwrap();
    assert_eq!(
      cdp,
      format!("wss://app.example.com/sockets/sessions/acme/storefront/{id}/cdp?token=fcb_abc")
    );
    let mcp = connect_url(&public, place, id, SessionKind::Mcp, "fcb_abc").unwrap();
    assert_eq!(
      mcp,
      format!("https://app.example.com/api/v1/orgs/acme/projects/storefront/sessions/{id}/mcp?token=fcb_abc")
    );
    let local: url::Url = "http://localhost:3000".parse().unwrap();
    assert!(
      connect_url(&local, place, id, SessionKind::Cdp, "t")
        .unwrap()
        .starts_with("ws://localhost:3000/")
    );
  }

  #[test]
  fn mcp_requests_carry_only_the_protocol_s_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer fck_secret"));
    headers.insert(header::COOKIE, HeaderValue::from_static("fc_session=x"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("mcp-session-id", HeaderValue::from_static("abc"));
    let kept = kept_headers(&headers, MCP_REQUEST_HEADERS);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept.iter().all(|(name, _)| name != "authorization" && name != "cookie"));
    let back = header_map(
      &[
        ("Content-Type".into(), "text/event-stream".into()),
        ("set-cookie".into(), "x=y".into()),
      ],
      MCP_RESPONSE_HEADERS,
    );
    assert_eq!(back.len(), 1);
    assert_eq!(back[header::CONTENT_TYPE], "text/event-stream");
  }
}
