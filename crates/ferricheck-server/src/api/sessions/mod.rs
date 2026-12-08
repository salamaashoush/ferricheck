//! Browser sessions: a browser kept on a runner at one of the
//! organization's locations for someone elsewhere to drive. A session is a
//! job of kind `session` that a runner claims; the runner opens the browser
//! and connects back with a socket of its own, which every client of the
//! session meets on the replica holding it (`live`, `crate::relay`):
//!
//! - the live view (`.../socket`): screencast frames down, input up from
//!   the one person in control, and for a recording, the steps
//!   ferridriver's recorder writes;
//! - a `cdp` session's `DevTools` endpoint (`.../cdp`), a WebSocket relayed
//!   message for message to the runner's `ferridriver browser serve`;
//! - an `mcp` session's MCP endpoint (`.../mcp`), each request relayed to
//!   the runner's `ferridriver mcp` for that browser.
//!
//! A session is refused (429) rather than queued when the organization has
//! as many open as its plan allows or no runner at the location can take it
//! within a few seconds. The runner ends it when it is released, goes
//! unused for its idle timeout, or reaches its hard limit, and keeps a
//! replay of it unless told not to (`evidence`). A recording is a session
//! with the recorder on; the built-in agent drives a session of its own.

mod codegen;
mod evidence;
mod live;
mod runner;
mod secrets;

use std::collections::BTreeMap;

use anyhow::Context as _;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::session::{ActiveDisplay, SessionDisplay, SessionNavigationPolicy};
use ferricheck_core::{BrowserName, ColorScheme, Geolocation, ProjectRole, ScriptStyle, SessionKind, Viewport};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::ProjectFacet;
use crate::api::wait::{self, Wait};
use crate::auth::{Actor, OrgAccess, ProjectAccess, Within};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{publish, wake_location};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub use live::{EndpointCaller, endpoints, sockets, streams};
pub(crate) use runner::{end_all, filled_secret, finish, finish_row, saved_state, task};

pub(crate) const OPEN: [&str; 3] = ["queued", "starting", "active"];
/// How long a request for a session waits for a runner with room before it
/// is refused: long enough for a runner finishing a job to say so.
const ADMISSION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const ADMISSION_POLL: std::time::Duration = std::time::Duration::from_millis(250);
/// A runner must start a session this soon after it was asked for, or the
/// session ends unstarted rather than waiting in the queue.
const START_DEADLINE_SECONDS: f64 = 30.0;
const START_DEADLINE_MS: i64 = 30_000;
/// A connect URL's life when the caller names none, and the longest it may
/// ask for; never beyond the session's own end.
const CONNECT_TTL: u32 = 3600;
const MIN_CONNECT_TTL: u32 = 30;
pub const CONNECT_TOKEN_PREFIX: &str = "fcb";
/// The shortest hard limit a session may ask for.
const MIN_SESSION_SECONDS: u32 = 10;
const MIN_IDLE_SECONDS: u32 = 10;
const MAX_LABELS: usize = 16;
const MAX_LABEL_VALUE: usize = 256;
/// How long saving a session's storage state waits for its runner.
const SAVE_STATE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_INSTRUCTIONS: usize = 2000;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org))
    .routes(routes!(list, create))
    .routes(routes!(end_labelled))
    .routes(routes!(get_session))
    .routes(routes!(end))
    .routes(routes!(keepalive))
    .routes(routes!(extend))
    .routes(routes!(update_tunnel))
    .routes(routes!(send_command))
    .routes(routes!(devtools))
    .routes(routes!(connect))
    .routes(routes!(take_control, release_control))
    .routes(routes!(save_state))
    .routes(routes!(ask_for_a_person))
    .routes(routes!(person_asked))
    .routes(routes!(answer_person))
    .merge(codegen::router())
    .merge(evidence::router())
    .merge(secrets::router())
}

// ── the model ──

/// Who started a session and with what.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartedBy {
  /// The person, directly or through an agent they authorized.
  pub user_id: Option<Uuid>,
  pub user_name: Option<String>,
  pub api_key_id: Option<Uuid>,
  pub api_key_name: Option<String>,
  /// For a key a CI job exchanged, the job, which a later token of the
  /// same job is the starter as.
  #[serde(skip)]
  pub api_key_job: Option<Uuid>,
  /// `session` (the web app), `api_key`, `mcp` or `agent`.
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

/// What a session looks like to the people and tools around it, one word
/// for every screen: waiting for a runner (`queued`), `starting`, `live`,
/// `ended` (by someone, idle or at its limit), `cancelled` before it
/// started, `failed` (the browser or its runner broke) or `no_runner` (no
/// runner at its location took it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
  Queued,
  Starting,
  Live,
  Ended,
  Cancelled,
  Failed,
  NoRunner,
}

impl SessionStatus {
  fn of(status: &str, reason: Option<&str>) -> Self {
    match (status, reason) {
      ("queued", _) => Self::Queued,
      ("starting", _) => Self::Starting,
      ("active", _) => Self::Live,
      ("finished", _) => Self::Ended,
      ("cancelled", _) => Self::Cancelled,
      (_, Some("no_runner")) => Self::NoRunner,
      _ => Self::Failed,
    }
  }

  pub(crate) const fn open(self) -> bool {
    matches!(self, Self::Queued | Self::Starting | Self::Live)
  }

  const fn as_str(self) -> &'static str {
    match self {
      Self::Queued => "queued",
      Self::Starting => "starting",
      Self::Live => "live",
      Self::Ended => "ended",
      Self::Cancelled => "cancelled",
      Self::Failed => "failed",
      Self::NoRunner => "no_runner",
    }
  }
}

/// What a caller may do with a session now, by the rules its routes
/// enforce: `drive` (take control of the live view, connect a client),
/// `take_over` (take control from whoever holds it, a project admin's),
/// `end`, `connect` (mint a connect URL for its CDP or MCP endpoint) and
/// `save_state` (save its storage state as a browser file).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionAction {
  Drive,
  TakeOver,
  End,
  Connect,
  SaveState,
  /// Keep a typed value out of an ended recording's spec, or let go of
  /// one it kept: whoever recorded it, or a project admin.
  EditRecording,
  /// Save a value an ended recording kept as one of the project's
  /// secrets: who may edit the recording and the project's values.
  SaveSecrets,
}

/// The one person whose input the live view takes.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Driver {
  pub user_id: Uuid,
  pub name: String,
  pub since: DateTime<Utc>,
}

/// Who is connected to a session now, as the replica holding it counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Clients {
  /// Live views open.
  #[serde(default)]
  pub viewers: u32,
  #[serde(default)]
  pub cdp: u32,
  #[serde(default)]
  pub mcp: u32,
}

/// An agent asked for a person to do something in the browser, such as a
/// sign-in with a one-time code.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HumanRequest {
  pub id: Uuid,
  pub instructions: String,
  pub requested_at: DateTime<Utc>,
  pub requested_by: Option<String>,
}

/// What a session's replay holds, once it ended.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySummary {
  pub frames: u32,
  pub pages: u32,
  pub console: u32,
  pub requests: u32,
  /// Frames stopped at the plan's size limit before it ended.
  pub truncated: bool,
  pub duration_ms: u64,
}

/// What a recording wrote, once it ended.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecordingOutput {
  pub spec: Option<String>,
  /// How `spec` is written, the style a check made from it takes.
  pub style: ScriptStyle,
  /// ferridriver's recorded actions.
  #[schema(value_type = Vec<Object>)]
  pub actions: serde_json::Value,
  /// The values typed into secret fields, which the spec reads from
  /// `process.env` instead; kept until a check made from it uses them.
  pub secrets: Vec<secrets::KeptSecret>,
}

impl RecordingOutput {
  fn read(
    spec: Option<String>,
    style: &str,
    actions: serde_json::Value,
    secrets: serde_json::Value,
  ) -> anyhow::Result<Self> {
    Ok(Self {
      spec,
      style: style.parse().unwrap_or(ScriptStyle::Test),
      actions,
      secrets: serde_json::from_value(secrets).context("reading a recording's kept secrets")?,
    })
  }
}

/// The run of the built-in agent a session is the browser of.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunRef {
  pub id: Uuid,
  /// `author` or `incident`.
  pub kind: String,
  /// What an author run was asked to check.
  pub goal: Option<String>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSession {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub location_id: Uuid,
  pub location_name: String,
  /// The project's tunnel the browser's connections leave through.
  pub tunnel: Option<crate::api::tunnels::TunnelRef>,
  /// What the session offers: `ferridriver` (the live view, and the
  /// recorder for a recording), `cdp` or `mcp`.
  pub kind: SessionKind,
  /// The browser: `chromium`, `firefox`, `webkit` or `lightpanda`.
  pub browser: BrowserName,
  /// Requested live-view display transport (`auto`, `wayland`, or `screencast`).
  pub display: SessionDisplay,
  /// Active live-view display transport reported by the runner once started.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub active_display: Option<ActiveDisplay>,
  /// ferridriver's recorder runs on it: a recording.
  pub recorder: bool,
  pub name: Option<String>,
  /// The page it opened on.
  pub url: Option<String>,
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  /// Emulated `prefers-color-scheme`, when chosen.
  pub color_scheme: Option<ColorScheme>,
  /// Emulated BCP-47 locale, when chosen.
  pub locale: Option<String>,
  /// Emulated IANA time zone, when chosen.
  pub timezone: Option<String>,
  /// Emulated geolocation, when chosen.
  pub geolocation: Option<Geolocation>,
  /// Extra HTTP headers added to every browser request (values may contain `{{SECRET}}` references).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  /// Optional browser navigation egress policy enforced by `ferridriver mcp`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<SessionNavigationPolicy>,
  /// Whether Chromium launches with `--enable-features=WebMCP`.
  #[serde(default)]
  pub enable_webmcp: bool,
  pub status: SessionStatus,
  /// Why it ended: `stopped`, `time_limit`, `idle`, `error`, `cancelled`,
  /// `runner_lost` or `no_runner`.
  pub ended_reason: Option<String>,
  pub error: Option<String>,
  /// Who ended it, for one that was ended.
  pub stopped_by: Option<String>,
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
  /// From its start to its end, or to now while it is live.
  pub duration_seconds: Option<i64>,
  /// While it is live, when it ends by itself: the earlier of its time
  /// limit and its idle deadline.
  pub ends_at: Option<DateTime<Utc>>,
  /// While it is live, when its time limit ends it, however busy it is.
  pub limit_at: Option<DateTime<Utc>>,
  /// While it is live, when it ends idle unless something happens; none
  /// while a client keeps it busy.
  pub idle_at: Option<DateTime<Utc>>,
  /// The caller's own key=value pairs.
  pub labels: BTreeMap<String, String>,
  /// It keeps a replay.
  pub record: bool,
  /// The storage state it started from.
  pub browser_file: Option<String>,
  /// The profile it started from, and whether it writes it back.
  pub profile: Option<SessionProfile>,
  /// The proxy its connections leave through.
  pub proxy: Option<ProxyInput>,
  pub driver: Option<Driver>,
  pub clients: Clients,
  /// An agent is waiting for a person to do something in it.
  pub human_request: Option<HumanRequest>,
  /// What its replay holds, once it ended and kept one.
  pub replay: Option<ReplaySummary>,
  /// What it recorded, for a recording.
  pub recording: Option<RecordingOutput>,
  /// The run of the built-in agent whose browser it is.
  pub agent_run: Option<AgentRunRef>,
  /// A connect URL minted with this answer, when a `cdp` or `mcp` session
  /// is created.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub connect: Option<ConnectUrl>,
  /// What the caller may do with it now.
  pub can: Vec<SessionAction>,
}

impl BrowserSession {
  fn may(&self, action: SessionAction) -> bool {
    self.can.contains(&action)
  }
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  location_id: Uuid,
  location_name: String,
  tunnel_id: Option<Uuid>,
  tunnel_name: Option<String>,
  tunnel_ephemeral: Option<bool>,
  kind: String,
  browser: String,
  recorder: bool,
  name: Option<String>,
  url: Option<String>,
  device: Option<String>,
  viewport: Option<serde_json::Value>,
  status: String,
  ended_reason: Option<String>,
  error: Option<String>,
  stopped_by: Option<String>,
  max_seconds: i32,
  idle_seconds: i32,
  stop_requested_at: Option<DateTime<Utc>>,
  created_by: Option<Uuid>,
  user_name: Option<String>,
  api_key_id: Option<Uuid>,
  api_key_name: Option<String>,
  api_key_job: Option<Uuid>,
  started_via: String,
  client: Option<String>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  ended_at: Option<DateTime<Utc>>,
  touched_at: Option<DateTime<Utc>>,
  idle_at: Option<DateTime<Utc>>,
  labels: serde_json::Value,
  record: bool,
  browser_file_name: Option<String>,
  profile_name: Option<String>,
  profile_write: bool,
  proxy: Option<serde_json::Value>,
  driver_id: Option<Uuid>,
  driver_name: Option<String>,
  driver_since: Option<DateTime<Utc>>,
  clients: serde_json::Value,
  human_request: Option<serde_json::Value>,
  evidence: Option<serde_json::Value>,
  spec: Option<String>,
  actions: serde_json::Value,
  secrets: serde_json::Value,
  script_style: String,
  agent_run_id: Option<Uuid>,
  agent_run_kind: Option<String>,
  agent_run_goal: Option<String>,
}

/// The profile a session started from.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionProfile {
  pub name: String,
  /// It starts from the profile and writes nothing back.
  pub read_only: bool,
}

/// What a replay kept, from the evidence the row holds.
fn replay_of(evidence: Option<serde_json::Value>) -> Option<ReplaySummary> {
  let evidence: ferricheck_core::session::SessionEvidence = serde_json::from_value(evidence?).ok()?;
  (!evidence.artifacts.is_empty()).then_some(ReplaySummary {
    frames: evidence.frames,
    pages: evidence.pages,
    console: evidence.console,
    requests: evidence.requests,
    truncated: evidence.truncated,
    duration_ms: evidence.duration_ms,
  })
}

type Deadlines = (Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

impl Row {
  /// When a live session ends: its time limit, going idle, and the sooner.
  fn deadlines(&self, live: bool) -> Deadlines {
    let limit_at = self
      .started_at
      .map(|started| started + chrono::Duration::seconds(i64::from(self.max_seconds)))
      .filter(|_| live);
    let idle_at = self.idle_at.filter(|_| live);
    let ends_at = match (limit_at, idle_at) {
      (Some(limit), Some(idle)) => Some(limit.min(idle)),
      (limit, idle) => limit.or(idle),
    };
    (limit_at, idle_at, ends_at)
  }

  fn started_by(&mut self) -> StartedBy {
    StartedBy {
      user_id: self.created_by,
      user_name: self.user_name.take(),
      api_key_id: self.api_key_id,
      api_key_name: self.api_key_name.take(),
      api_key_job: self.api_key_job,
      via: std::mem::take(&mut self.started_via),
      client: self.client.take(),
    }
  }

  fn into_session(mut self, access: &ProjectAccess) -> anyhow::Result<BrowserSession> {
    let status = SessionStatus::of(&self.status, self.ended_reason.as_deref());
    let now = Utc::now();
    let (limit_at, idle_at, ends_at) = self.deadlines(status == SessionStatus::Live);
    let started_by = self.started_by();
    let recording = if self.recorder {
      Some(RecordingOutput::read(
        self.spec,
        &self.script_style,
        self.actions,
        self.secrets,
      )?)
    } else {
      None
    };
    let mut session = BrowserSession {
      id: self.id,
      project_id: self.project_id,
      project_slug: self.project_slug,
      location_id: self.location_id,
      location_name: self.location_name,
      tunnel: self
        .tunnel_id
        .zip(self.tunnel_name)
        .map(|(id, name)| crate::api::tunnels::TunnelRef {
          id,
          name,
          ephemeral: self.tunnel_ephemeral.unwrap_or(false),
        }),
      kind: self.kind.parse().unwrap_or_default(),
      browser: self.browser.parse().unwrap_or_default(),
      display: SessionDisplay::Auto,
      active_display: None,
      recorder: self.recorder,
      name: self.name,
      url: self.url,
      device: self.device,
      viewport: self.viewport.and_then(|value| serde_json::from_value(value).ok()),
      color_scheme: None,
      locale: None,
      timezone: None,
      geolocation: None,
      extra_headers: Vec::new(),
      navigation_policy: None,
      enable_webmcp: false,
      status,
      ended_reason: self.ended_reason,
      error: self.error,
      stopped_by: self.stopped_by,
      max_seconds: self.max_seconds,
      idle_seconds: self.idle_seconds,
      stop_requested: self.stop_requested_at.is_some(),
      started_by,
      created_at: self.created_at,
      started_at: self.started_at,
      ended_at: self.ended_at,
      touched_at: self.touched_at,
      duration_seconds: self
        .started_at
        .map(|started| (self.ended_at.unwrap_or(now) - started).num_seconds().max(0)),
      ends_at,
      limit_at,
      idle_at,
      labels: serde_json::from_value(self.labels).unwrap_or_default(),
      record: self.record,
      browser_file: self.browser_file_name,
      profile: profile_of(self.profile_name, self.profile_write),
      proxy: proxy_of_row(self.proxy),
      driver: match (self.driver_id, self.driver_since) {
        (Some(user_id), Some(since)) if status.open() => Some(Driver {
          user_id,
          name: self.driver_name.unwrap_or_default(),
          since,
        }),
        _ => None,
      },
      clients: if status.open() {
        serde_json::from_value(self.clients).unwrap_or_default()
      } else {
        Clients::default()
      },
      human_request: self
        .human_request
        .filter(|_| status.open())
        .and_then(|value| serde_json::from_value(value).ok()),
      replay: replay_of(self.evidence),
      recording,
      agent_run: self
        .agent_run_id
        .zip(self.agent_run_kind)
        .map(|(id, kind)| AgentRunRef {
          id,
          kind,
          goal: self.agent_run_goal,
        }),
      connect: None,
      can: Vec::new(),
    };
    session.can = can(access, &session);
    Ok(session)
  }
}

/// The profile a session row names, as the session shows it.
fn profile_of(name: Option<String>, write: bool) -> Option<SessionProfile> {
  name.map(|name| SessionProfile {
    name,
    read_only: !write,
  })
}

/// The proxy a session row holds, as the session shows it.
fn proxy_of_row(proxy: Option<serde_json::Value>) -> Option<ProxyInput> {
  proxy
    .and_then(|proxy| serde_json::from_value::<ferricheck_core::session::SessionProxy>(proxy).ok())
    .as_ref()
    .map(proxy_shown)
}

/// What `access` may do with `session`.
fn can(access: &ProjectAccess, session: &BrowserSession) -> Vec<SessionAction> {
  let allowed = access.allow(action(session.recorder)).is_ok();
  let own = started_by_caller(access, session);
  let admin = access.role == ProjectRole::Admin;
  let drive = allowed && may_drive(access, session) && session.status.open();
  let edit_recording = allowed
    && (own || admin)
    && !session.status.open()
    && session
      .recording
      .as_ref()
      .is_some_and(|recording| recording.spec.is_some());
  let me = access.actor.user_id();
  let driving = me.is_some() && session.driver.as_ref().map(|driver| driver.user_id) == me;
  let save_state = allowed
    && session.status == SessionStatus::Live
    && access.allow(ProjectAction::ValuesEdit).is_ok()
    && (own || driving);
  [
    (SessionAction::Drive, drive),
    (SessionAction::TakeOver, drive && admin && me.is_some()),
    (SessionAction::End, drive),
    (
      SessionAction::Connect,
      drive && matches!(session.kind, SessionKind::Cdp | SessionKind::Mcp),
    ),
    (SessionAction::SaveState, save_state),
    (SessionAction::EditRecording, edit_recording),
    (
      SessionAction::SaveSecrets,
      edit_recording && access.allow(ProjectAction::ValuesEdit).is_ok(),
    ),
  ]
  .into_iter()
  .filter_map(|(action, allowed)| allowed.then_some(action))
  .collect()
}

#[derive(Default)]
pub(super) struct RowEmulation {
  pub color_scheme: Option<ColorScheme>,
  pub locale: Option<String>,
  pub timezone: Option<String>,
  pub geolocation: Option<Geolocation>,
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  pub display: SessionDisplay,
  pub active_display: Option<ActiveDisplay>,
  pub navigation_policy: Option<SessionNavigationPolicy>,
  pub enable_webmcp: bool,
}

#[derive(sqlx::FromRow)]
struct EmulationRow {
  id: Uuid,
  color_scheme: Option<String>,
  locale: Option<String>,
  timezone: Option<String>,
  geolocation: Option<serde_json::Value>,
  extra_headers: serde_json::Value,
  display: String,
  active_display: Option<String>,
  navigation_policy: Option<serde_json::Value>,
  enable_webmcp: bool,
}

fn parse_color_scheme(raw: Option<&str>) -> Option<ColorScheme> {
  match raw {
    Some("light") => Some(ColorScheme::Light),
    Some("dark") => Some(ColorScheme::Dark),
    _ => None,
  }
}

pub(super) async fn load_emulation(
  db: &sqlx::PgPool,
  ids: &[Uuid],
) -> sqlx::Result<rustc_hash::FxHashMap<Uuid, RowEmulation>> {
  let mut out = rustc_hash::FxHashMap::default();
  if ids.is_empty() {
    return Ok(out);
  }
  // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
  let rows: Vec<EmulationRow> = sqlx::query_as(
    "SELECT id, color_scheme, locale, timezone, geolocation, extra_headers, display, active_display, navigation_policy, enable_webmcp FROM browser_sessions WHERE id = ANY($1)",
  )
  .bind(ids)
  .fetch_all(db)
  .await?;
  for row in rows {
    out.insert(
      row.id,
      RowEmulation {
        color_scheme: parse_color_scheme(row.color_scheme.as_deref()),
        locale: row.locale,
        timezone: row.timezone,
        geolocation: row.geolocation.and_then(|value| serde_json::from_value(value).ok()),
        extra_headers: serde_json::from_value(row.extra_headers).unwrap_or_default(),
        display: row.display.parse().unwrap_or_default(),
        active_display: row.active_display.as_deref().and_then(|value| value.parse().ok()),
        navigation_policy: row
          .navigation_policy
          .and_then(|value| serde_json::from_value(value).ok()),
        enable_webmcp: row.enable_webmcp,
      },
    );
  }
  Ok(out)
}

fn apply_emulation(session: &mut BrowserSession, emulation: RowEmulation) {
  session.color_scheme = emulation.color_scheme;
  session.locale = emulation.locale;
  session.timezone = emulation.timezone;
  session.geolocation = emulation.geolocation;
  session.extra_headers = emulation.extra_headers;
  session.display = emulation.display;
  session.active_display = emulation.active_display;
  session.navigation_policy = emulation.navigation_policy;
  session.enable_webmcp = emulation.enable_webmcp;
}

pub(crate) async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserSession> {
  let row = sqlx::query_as!(
    Row,
    r#"SELECT s.id, s.project_id, p.slug AS project_slug, s.location_id, l.name AS location_name, s.tunnel_id,
              t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?", s.kind, s.recorder, s.name, s.url,
              s.device, s.viewport, s.status, s.ended_reason, s.error, s.stopped_by, s.max_seconds, s.idle_seconds,
              s.stop_requested_at, s.created_by, (SELECT u.name FROM users u WHERE u.id = s.created_by) AS user_name,
              s.api_key_id, (SELECT k.name FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_name,
              (SELECT k.ci_job FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_job,
              s.started_via, s.client, s.created_at, s.started_at, s.ended_at, s.touched_at, s.idle_at, s.labels,
              s.record, s.browser_file_name, s.profile_name, s.profile_write, s.proxy, s.driver_id,
              (SELECT u.name FROM users u WHERE u.id = s.driver_id) AS driver_name, s.driver_since, s.clients,
              s.human_request, s.evidence, s.spec, s.actions,
              (SELECT coalesce(jsonb_agg(jsonb_build_object('name', k.name, 'field', k.field, 'host', k.host)
                                         ORDER BY k.created_at, k.name), '[]')
               FROM browser_session_secrets k WHERE k.session_id = s.id) AS "secrets!",
              s.script_style, s.browser,
              r.id AS "agent_run_id?", r.kind AS "agent_run_kind?", r.goal AS "agent_run_goal?"
       FROM browser_sessions s JOIN projects p ON p.id = s.project_id JOIN locations l ON l.id = s.location_id
       LEFT JOIN tunnels t ON t.id = s.tunnel_id LEFT JOIN agent_runs r ON r.id = s.agent_run_id
       WHERE s.id = $1 AND s.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("session"))?;
  let mut session = row.into_session(access)?;
  let mut emulation = load_emulation(&state.db, &[id]).await?;
  if let Some(emulation) = emulation.remove(&id) {
    apply_emulation(&mut session, emulation);
  }
  Ok(session)
}

// ── the list ──

/// Which sessions a list holds, by how they stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionFilter {
  /// Waiting for a runner, starting or live.
  Live,
  /// Ended or cancelled.
  Ended,
  /// Failed, or no runner took it.
  Failed,
}

impl SessionFilter {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Live => "live",
      Self::Ended => "ended",
      Self::Failed => "failed",
    }
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SessionQuery {
  pub before: Option<Uuid>,
  pub limit: Option<u32>,
  pub status: Option<SessionFilter>,
  /// `ferridriver`, `cdp` or `mcp`; repeat for more than one.
  #[serde(default)]
  pub kind: Vec<SessionKind>,
  /// Only recordings, or only sessions that are not.
  pub recorder: Option<bool>,
  /// Location ids; repeat for more than one.
  #[serde(default)]
  pub location: Vec<Uuid>,
  /// `me`, or the id of a person or an API key.
  pub started_by: Option<String>,
  /// `key=value`; repeat to ask for every one.
  #[serde(default)]
  pub label: Vec<String>,
}

/// How many sessions each status holds, under the list's other filters.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionCounts {
  pub all: i64,
  pub live: i64,
  pub ended: i64,
  pub failed: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionPage {
  pub items: Vec<BrowserSession>,
  pub next_cursor: Option<Uuid>,
  pub counts: SessionCounts,
}

/// `key=value` pairs as a JSON object, each checked.
fn labels_of(pairs: &[String], field: &str) -> ApiResult<serde_json::Map<String, serde_json::Value>> {
  let mut labels = serde_json::Map::new();
  for pair in pairs {
    let (key, value) = pair
      .split_once('=')
      .ok_or_else(|| ApiError::invalid(field, format!("{pair} is not key=value")))?;
    labels.insert(key.trim().to_owned(), json!(value.trim()));
  }
  Ok(labels)
}

/// The id `startedBy` names: the caller's own for `me`.
fn starter(access: &OrgAccess, started_by: Option<&str>) -> ApiResult<Option<Uuid>> {
  match started_by.map(str::trim).filter(|value| !value.is_empty()) {
    None => Ok(None),
    Some("me") => Ok(Some(access.actor.user_id().or(access.actor.key_id()).ok_or_else(
      || ApiError::invalid("startedBy", "these credentials have no one to be"),
    )?)),
    Some(id) => id
      .parse()
      .map(Some)
      .map_err(|_| ApiError::invalid("startedBy", "me, or the id of a person or an API key")),
  }
}

/// List browser sessions.
///
/// The project's sessions, newest first, recordings and agents' among them,
/// with how many each status holds under the other filters.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions", tag = "sessions", params(("org" = String, Path), ("project" = String, Path), SessionQuery),
  responses((status = 200, body = SessionPage)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  crate::extract::Query(query): crate::extract::Query<SessionQuery>,
) -> ApiResult<Json<SessionPage>> {
  let (rows, page) = sessions(&state, &access, &Within::project(&access), &query).await?;
  let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
  let mut emulation = load_emulation(&state.db, &ids).await?;
  let items = rows
    .into_iter()
    .map(|row| {
      let id = row.id;
      let mut session = row.into_session(&access)?;
      if let Some(emu) = emulation.remove(&id) {
        apply_emulation(&mut session, emu);
      }
      Ok(session)
    })
    .collect::<anyhow::Result<_>>()?;
  Ok(Json(page.with(items)))
}

/// List browser sessions across projects.
///
/// The sessions of every project the caller reaches, or of those `project`
/// names, newest first, with how many each status holds under the other
/// filters.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/sessions", tag = "sessions", params(("org" = String, Path), SessionQuery, ProjectFacet),
  responses((status = 200, body = SessionPage)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(query): crate::extract::Query<SessionQuery>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<SessionPage>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  let (rows, page) = sessions(&state, &access, &within, &query).await?;
  let ids: Vec<Uuid> = rows.iter().map(|row| row.project_id).collect();
  let session_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
  let mut emulation = load_emulation(&state.db, &session_ids).await?;
  // What the caller may do with each session depends on its project.
  let projects = sqlx::query!(
    r#"SELECT id, slug, archived_at IS NOT NULL AS "archived!" FROM projects WHERE id = ANY($1)"#,
    &ids,
  )
  .fetch_all(&state.db)
  .await?;
  let mut items = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(project) = projects.iter().find(|p| p.id == row.project_id) else {
      continue;
    };
    let Some((role, extra)) = access.reach.grant_in(project.id) else {
      continue;
    };
    let here = ProjectAccess {
      org: access.clone(),
      project_id: project.id,
      project_slug: project.slug.clone(),
      role,
      extra,
      archived: project.archived,
    };
    let id = row.id;
    let mut session = row.into_session(&here)?;
    if let Some(emu) = emulation.remove(&id) {
      apply_emulation(&mut session, emu);
    }
    items.push(session);
  }
  Ok(Json(page.with(items)))
}

/// A page of sessions before each is turned into what the caller sees.
struct Paged {
  next_cursor: Option<Uuid>,
  counts: SessionCounts,
}

impl Paged {
  fn with(self, items: Vec<BrowserSession>) -> SessionPage {
    SessionPage {
      items,
      next_cursor: self.next_cursor,
      counts: self.counts,
    }
  }
}

async fn sessions(
  state: &AppState,
  access: &OrgAccess,
  within: &Within,
  query: &SessionQuery,
) -> ApiResult<(Vec<Row>, Paged)> {
  let cursor = crate::api::types::Cursor {
    before: query.before,
    limit: query.limit,
  };
  let limit = cursor.limit();
  let kinds: Vec<String> = query.kind.iter().map(|kind| kind.as_str().to_owned()).collect();
  let starter = starter(access, query.started_by.as_deref())?;
  let labels = serde_json::Value::Object(labels_of(&query.label, "label")?);
  let status = query.status.map(SessionFilter::as_str);
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT s.id, s.project_id, p.slug AS project_slug, s.location_id, l.name AS location_name, s.tunnel_id,
              t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?", s.kind, s.recorder, s.name, s.url,
              s.device, s.viewport, s.status, s.ended_reason, s.error, s.stopped_by, s.max_seconds, s.idle_seconds,
              s.stop_requested_at, s.created_by, (SELECT u.name FROM users u WHERE u.id = s.created_by) AS user_name,
              s.api_key_id, (SELECT k.name FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_name,
              (SELECT k.ci_job FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_job,
              s.started_via, s.client, s.created_at, s.started_at, s.ended_at, s.touched_at, s.idle_at, s.labels,
              s.record, s.browser_file_name, s.profile_name, s.profile_write, s.proxy, s.driver_id,
              (SELECT u.name FROM users u WHERE u.id = s.driver_id) AS driver_name, s.driver_since, s.clients,
              s.human_request, s.evidence, s.spec, s.actions,
              (SELECT coalesce(jsonb_agg(jsonb_build_object('name', k.name, 'field', k.field, 'host', k.host)
                                         ORDER BY k.created_at, k.name), '[]')
               FROM browser_session_secrets k WHERE k.session_id = s.id) AS "secrets!",
              s.script_style, s.browser,
              r.id AS "agent_run_id?", r.kind AS "agent_run_kind?", r.goal AS "agent_run_goal?"
       FROM browser_sessions s JOIN projects p ON p.id = s.project_id JOIN locations l ON l.id = s.location_id
       LEFT JOIN tunnels t ON t.id = s.tunnel_id LEFT JOIN agent_runs r ON r.id = s.agent_run_id
       WHERE ($1::uuid[] IS NULL OR s.project_id = ANY($1)) AND s.id < $2
         AND ($10::uuid IS NULL OR p.org_id = $10) AND p.deleted_at IS NULL
         AND (cardinality($4::text[]) = 0 OR s.kind = ANY($4))
         AND ($5::boolean IS NULL OR s.recorder = $5)
         AND (cardinality($6::uuid[]) = 0 OR s.location_id = ANY($6))
         AND ($7::uuid IS NULL OR s.created_by = $7 OR s.api_key_id = $7)
         AND s.labels @> $8
         AND CASE $9::text WHEN 'live' THEN s.status IN ('queued', 'starting', 'active')
                           WHEN 'ended' THEN s.status IN ('finished', 'cancelled')
                           WHEN 'failed' THEN s.status = 'failed'
                           ELSE true END
       ORDER BY s.id DESC LIMIT $3"#,
    within.projects(),
    cursor.before(),
    limit + 1,
    &kinds,
    query.recorder,
    &query.location,
    starter,
    labels,
    status,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  let counts = sqlx::query_as!(
    SessionCounts,
    r#"SELECT count(*) AS "all!",
              count(*) FILTER (WHERE s.status IN ('queued', 'starting', 'active')) AS "live!",
              count(*) FILTER (WHERE s.status IN ('finished', 'cancelled')) AS "ended!",
              count(*) FILTER (WHERE s.status = 'failed') AS "failed!"
       FROM browser_sessions s JOIN projects p ON p.id = s.project_id
       WHERE ($1::uuid[] IS NULL OR s.project_id = ANY($1))
         AND ($7::uuid IS NULL OR p.org_id = $7) AND p.deleted_at IS NULL
         AND (cardinality($2::text[]) = 0 OR s.kind = ANY($2))
         AND ($3::boolean IS NULL OR s.recorder = $3)
         AND (cardinality($4::uuid[]) = 0 OR s.location_id = ANY($4))
         AND ($5::uuid IS NULL OR s.created_by = $5 OR s.api_key_id = $5)
         AND s.labels @> $6"#,
    within.projects(),
    &kinds,
    query.recorder,
    &query.location,
    starter,
    labels,
    within.org(),
  )
  .fetch_one(&state.db)
  .await?;
  let mut rows = rows;
  let next_cursor = if rows.len() > usize::try_from(limit).unwrap_or(usize::MAX) {
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    rows.last().map(|row| row.id)
  } else {
    None
  };
  Ok((rows, Paged { next_cursor, counts }))
}

/// Get a browser session.
///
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
    |session| !matches!(session.status, SessionStatus::Queued | SessionStatus::Starting),
    |event, _| names(event, id),
  )
  .await?;
  Ok(Json(session))
}

// ── opening ──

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
  /// The browser: `chromium` (the default), `firefox`, `webkit` or
  /// `lightpanda`. Non-Chromium sessions are `mcp` or `ferridriver`
  /// sessions: only Chromium runs behind a `cdp` session.
  #[serde(default)]
  pub browser: BrowserName,
  /// Live-view display transport (`auto`, `wayland`, or `screencast`; default `auto`).
  #[serde(default)]
  pub display: SessionDisplay,
  /// Run ferridriver's recorder: what is done in the live view becomes a
  /// browser check. Only a `ferridriver` session with a starting URL
  /// records, and it takes the right to edit checks.
  #[serde(default)]
  pub recorder: bool,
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
  /// Preferred color scheme (`light` or `dark`).
  #[serde(default)]
  pub color_scheme: Option<ColorScheme>,
  /// A BCP 47 locale such as `en-GB`.
  #[serde(default)]
  pub locale: Option<String>,
  /// An IANA time zone such as `Europe/Berlin`.
  #[serde(default)]
  pub timezone: Option<String>,
  /// Emulated geolocation; also grants the geolocation permission.
  #[serde(default)]
  pub geolocation: Option<Geolocation>,
  /// What it is for, shown on the sessions page.
  #[serde(default)]
  pub name: Option<String>,
  /// How long it may go unused before it ends, in seconds; shorter than
  /// its time limit.
  #[serde(default)]
  pub idle_seconds: Option<u32>,
  /// The most it may run, in seconds, up to the plan's limit.
  #[serde(default)]
  pub max_seconds: Option<u32>,
  /// The caller's own key=value pairs (`ci_run=1234`), at most 16, to find
  /// and end it by.
  #[serde(default)]
  pub labels: BTreeMap<String, String>,
  /// Keep a replay of it: frames, the pages it visited, console and
  /// network, without bodies. On unless the organization keeps none.
  #[serde(default)]
  pub record: Option<bool>,
  /// One of the project's storage states for the browser to start from,
  /// by name.
  #[serde(default)]
  pub browser_file: Option<String>,
  /// One of the project's browser profiles for the browser to start from,
  /// by name, which the session writes back when it ends so the next one
  /// starts signed in as this one ended; made when the project has none of
  /// that name. One session at a time writes a profile.
  #[serde(default)]
  pub profile: Option<String>,
  /// Start from the profile and write nothing back, so a session may use
  /// a profile another is writing.
  #[serde(default)]
  pub profile_read_only: bool,
  /// The proxy every connection of the browser leaves through.
  #[serde(default)]
  pub proxy: Option<ProxyInput>,
  /// Extra HTTP headers added to every browser request (max 32, e.g. authorized
  /// WAF/firewall allowlist headers). Values may reference project variables or
  /// secrets as `{{NAME}}`.
  #[serde(default)]
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  /// Optional browser navigation egress policy enforced by `ferridriver mcp`.
  #[serde(default)]
  pub navigation_policy: Option<SessionNavigationPolicy>,
  /// Launch Chromium with `--enable-features=WebMCP` so page-registered
  /// `WebMCP` tools can be discovered and invoked.
  #[serde(default)]
  pub enable_webmcp: bool,
}

/// A session's outbound proxy: the customer's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProxyInput {
  /// `http://host:port` (HTTP `CONNECT`) or `socks5://host:port`.
  pub server: String,
  /// The name of a secret variable holding `user:password`, when the proxy
  /// asks for them; its value is read only into the session's job.
  #[serde(default)]
  pub credentials: Option<String>,
}

/// What opening a session needs.
pub(crate) struct NewSession {
  pub location_id: Uuid,
  pub tunnel_id: Option<Uuid>,
  pub kind: SessionKind,
  pub browser: BrowserName,
  pub display: SessionDisplay,
  pub recorder: bool,
  pub url: Option<String>,
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  pub color_scheme: Option<ColorScheme>,
  pub locale: Option<String>,
  pub timezone: Option<String>,
  pub geolocation: Option<Geolocation>,
  pub name: Option<String>,
  pub idle_seconds: Option<u32>,
  pub max_seconds: Option<u32>,
  pub labels: BTreeMap<String, String>,
  pub record: Option<bool>,
  pub browser_file: Option<String>,
  pub profile: Option<String>,
  pub profile_read_only: bool,
  pub proxy: Option<ProxyInput>,
  pub extra_headers: Vec<ferricheck_core::check::Header>,
  pub navigation_policy: Option<SessionNavigationPolicy>,
  pub enable_webmcp: bool,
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

/// The labels, checked: at most 16, keys of letters, digits, `_`, `-` and
/// `.`, values of at most 256 characters.
fn validate_labels(labels: &BTreeMap<String, String>) -> ApiResult<serde_json::Value> {
  if labels.len() > MAX_LABELS {
    return Err(ApiError::invalid(
      "labels",
      format!("a session takes at most {MAX_LABELS} labels"),
    ));
  }
  let mut checked = serde_json::Map::new();
  for (key, value) in labels {
    let key = key.trim();
    let valid_key = !key.is_empty()
      && key.len() <= 64
      && key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid_key {
      return Err(ApiError::invalid(
        "labels",
        format!("{key:?} is not a label name: letters, digits, _, - and ., at most 64"),
      ));
    }
    let value = value.trim();
    if value.chars().count() > MAX_LABEL_VALUE {
      return Err(ApiError::invalid(
        "labels",
        format!("the label {key} is longer than {MAX_LABEL_VALUE} characters"),
      ));
    }
    checked.insert(key.to_owned(), json!(value));
  }
  Ok(serde_json::Value::Object(checked))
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
async fn room(state: &AppState, location: Uuid, browser: BrowserName, display: SessionDisplay) -> sqlx::Result<i64> {
  // Static SQL with bound parameters only; keeps SQLX_OFFLINE green until `just prepare`.
  sqlx::query_scalar::<_, i64>(
    r"SELECT (coalesce((
               SELECT sum(least((r.capabilities->'slots'->'browser'->>'free')::int,
                                (r.capabilities->'slots'->'cpu'->>'free')::int))
               FROM runners r
               WHERE r.location_id = $1 AND r.revoked_at IS NULL AND r.capabilities IS NOT NULL
                 AND r.last_seen_at > now() - interval '1 minute'
                 AND (NOT $3 OR r.wland_available)
                 AND job_fits(r.capabilities, 'session', 'browser', $2, '{}', '{}', 'process', true)), 0)
             - (SELECT count(*) FROM jobs j
                WHERE j.location_id = $1 AND j.status IN ('queued', 'offered') AND j.resource = 'browser'
                  AND j.scheduled_at <= now()))::bigint",
  )
  .bind(location)
  .bind(browser.as_str())
  .bind(display == SessionDisplay::Wayland)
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

/// The organization's plan narrowed by its data controls, once the
/// location is known to be one the project's session may use.
async fn plan_limits(state: &AppState, org: Uuid, project: Uuid, location: Uuid) -> ApiResult<crate::plans::Limits> {
  crate::api::locations::refuse_unusable(&state.db, project, &[location], "locationId", true).await?;
  Ok(crate::api::data::effective_for(state, &state.db, org).await?)
}

/// Refuses a tunnel that is not one of `project`'s, whose run ended, or
/// that is another's run's: a run's tunnel is its opener's alone.
async fn tunnel_of(state: &AppState, access: &ProjectAccess, tunnel: Uuid) -> ApiResult<()> {
  let usable =
    crate::api::tunnels::usable(state, access.project_id, tunnel, crate::auth::Opener::of(&access.actor)).await?;
  if usable {
    Ok(())
  } else {
    Err(ApiError::invalid("tunnelId", "the project has no such tunnel"))
  }
}

/// The project's storage state `name`, as its id.
async fn browser_file_of(state: &AppState, project: Uuid, name: &str) -> ApiResult<Uuid> {
  sqlx::query_scalar!(
    "SELECT id FROM browser_files WHERE project_id = $1 AND kind = 'storage_state' AND name = $2",
    project,
    name,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::invalid("browserFile", format!("the project has no storage state called {name}")))
}

/// The hard limit and idle timeout a new session gets, in seconds: what it
/// asked for within the plan, else the defaults. An idle timeout is
/// shorter than the limit, or it would never apply.
fn lifetime(state: &AppState, new: &NewSession, limits: &crate::plans::Limits) -> ApiResult<(u32, u32)> {
  let plan_max = limits.max_session_seconds;
  let max_seconds = match new.max_seconds {
    Some(seconds) if seconds > plan_max => {
      return Err(ApiError::invalid(
        "maxSeconds",
        format!("your plan keeps a session at most {plan_max} seconds"),
      ));
    },
    Some(seconds) if seconds < MIN_SESSION_SECONDS => {
      return Err(ApiError::invalid(
        "maxSeconds",
        format!("a session runs at least {MIN_SESSION_SECONDS} seconds"),
      ));
    },
    Some(seconds) => seconds,
    None if new.recorder => state
      .config
      .recording_max_minutes
      .max(1)
      .saturating_mul(60)
      .min(plan_max),
    None => plan_max.min(3600),
  };
  let idle_seconds = match new.idle_seconds {
    Some(seconds) if seconds >= max_seconds => {
      return Err(ApiError::invalid(
        "idleSeconds",
        format!("the idle timeout must be shorter than the time limit ({max_seconds} seconds)"),
      ));
    },
    Some(seconds) if seconds < MIN_IDLE_SECONDS => {
      return Err(ApiError::invalid(
        "idleSeconds",
        format!("the idle timeout is at least {MIN_IDLE_SECONDS} seconds"),
      ));
    },
    Some(seconds) => seconds,
    None => state
      .config
      .recording_idle_seconds
      .min(max_seconds - 1)
      .max(MIN_IDLE_SECONDS),
  };
  Ok((max_seconds, idle_seconds))
}

/// Refuses a session the plan's quota has no room for, or that no runner
/// at the location can take within a few seconds, rather than queueing it.
async fn admit(
  state: &AppState,
  org: Uuid,
  location: Uuid,
  browser: BrowserName,
  display: SessionDisplay,
  max_sessions: i64,
) -> ApiResult<()> {
  crate::billing::meter::admit_browser(state, org, location).await?;
  if open_count(&state.db, org).await? >= max_sessions {
    return Err(over_quota(max_sessions));
  }
  let waited = tokio::time::Instant::now() + ADMISSION_WAIT;
  while room(state, location, browser, display).await? <= 0 {
    if tokio::time::Instant::now() >= waited {
      return Err(busy(
        "no_capacity",
        no_room(state, location, browser, display).await?,
        10,
      ));
    }
    tokio::time::sleep(ADMISSION_POLL).await;
  }
  Ok(())
}

#[derive(sqlx::FromRow)]
struct RoomRunners {
  online: i64,
  hosting: i64,
  wland: i64,
  name: Option<String>,
}

/// Why no runner at the location took a session, and what would help: one
/// started there, one that runs sessions, or a browser freed.
async fn no_room(
  state: &AppState,
  location: Uuid,
  browser: BrowserName,
  display: SessionDisplay,
) -> sqlx::Result<String> {
  // Static SQL with bound parameters only; keeps SQLX_OFFLINE green until `just prepare`.
  let runners = sqlx::query_as::<_, RoomRunners>(
    r"SELECT count(*) FILTER (WHERE r.last_seen_at > now() - interval '1 minute') AS online,
             count(*) FILTER (WHERE r.last_seen_at > now() - interval '1 minute' AND r.capabilities IS NOT NULL
                                AND job_fits(r.capabilities, 'session', 'browser', $2, '{}', '{}',
                                             'process', true)) AS hosting,
             count(*) FILTER (WHERE r.last_seen_at > now() - interval '1 minute' AND r.capabilities IS NOT NULL
                                AND r.wland_available
                                AND job_fits(r.capabilities, 'session', 'browser', $2, '{}', '{}',
                                             'process', true)) AS wland,
             (SELECT l.name FROM locations l WHERE l.id = $1) AS name
      FROM runners r WHERE r.location_id = $1 AND r.revoked_at IS NULL",
  )
  .bind(location)
  .bind(browser.as_str())
  .fetch_one(&state.db)
  .await?;
  let name = runners.name.unwrap_or_else(|| "this location".to_owned());
  Ok(if runners.online == 0 {
    format!("no runner at {name} is online; start one there from its location page, or pick another location")
  } else if runners.hosting == 0 {
    format!(
      "the runners at {name} do not run browser sessions on {} (they need it installed and sessions allowed); pick another location",
      match browser {
        BrowserName::Chromium => "Chromium",
        BrowserName::Firefox => "Firefox",
        BrowserName::Webkit => "WebKit",
        BrowserName::Lightpanda => "Lightpanda",
      }
    )
  } else if display == SessionDisplay::Wayland && runners.wland == 0 {
    format!("no online runner at {name} supports Wayland (wland); pick another location or use display: auto")
  } else {
    format!("every browser at {name} is in use; try again shortly, end a session there, or pick another location")
  })
}

/// The caller as a timeline and an audit name them: the person, or the key.
async fn actor_name(state: &AppState, access: &ProjectAccess) -> sqlx::Result<Option<String>> {
  sqlx::query_scalar!(
    "SELECT coalesce((SELECT name FROM users WHERE id = $1), (SELECT name FROM api_keys WHERE id = $2))",
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&state.db)
  .await
}

/// Adds `kind` to the session's timeline, by `actor` when there is one.
pub(crate) async fn timeline(
  executor: impl sqlx::PgExecutor<'_>,
  session: Uuid,
  kind: &str,
  actor: Option<(Option<Uuid>, Option<&str>)>,
  data: serde_json::Value,
) -> sqlx::Result<()> {
  let (actor_id, actor_name) = actor.unwrap_or((None, None));
  sqlx::query!(
    "INSERT INTO browser_session_events (session_id, kind, actor_id, actor_name, data) VALUES ($1, $2, $3, $4, $5)",
    session,
    kind,
    actor_id,
    actor_name,
    data,
  )
  .execute(executor)
  .await?;
  Ok(())
}

/// A session to open, checked.
struct Checked {
  url: Option<url::Url>,
  device: Option<String>,
  color_scheme: Option<ColorScheme>,
  locale: Option<String>,
  timezone: Option<String>,
  geolocation: Option<Geolocation>,
  name: Option<String>,
  labels: serde_json::Value,
  limits: crate::plans::Limits,
  browser_file: Option<(Uuid, String)>,
  /// The profile's name, and whether the session writes it back.
  profile: Option<(String, bool)>,
  proxy: Option<ferricheck_core::session::SessionProxy>,
  extra_headers: Vec<ferricheck_core::check::Header>,
  navigation_policy: Option<SessionNavigationPolicy>,
  max_seconds: u32,
  idle_seconds: u32,
  record: bool,
}

fn validate_locale(locale: Option<&str>) -> ApiResult<Option<String>> {
  let Some(locale) = locale.map(str::trim).filter(|value| !value.is_empty()) else {
    return Ok(None);
  };
  if !ferricheck_core::recording::is_bcp47_locale(locale) {
    return Err(ApiError::invalid(
      "locale",
      format!("{locale} is not a locale such as en-GB"),
    ));
  }
  Ok(Some(locale.to_owned()))
}

fn validate_geolocation(geo: Option<Geolocation>) -> ApiResult<Option<Geolocation>> {
  let Some(geo) = geo else {
    return Ok(None);
  };
  let lat_ok = geo.latitude.is_finite() && (-90.0..=90.0).contains(&geo.latitude);
  let lon_ok = geo.longitude.is_finite() && (-180.0..=180.0).contains(&geo.longitude);
  let acc_ok = geo
    .accuracy
    .is_none_or(|accuracy| accuracy.is_finite() && (0.0..=1_000_000.0).contains(&accuracy));
  if !(lat_ok && lon_ok && acc_ok) {
    return Err(ApiError::invalid(
      "geolocation",
      "latitude must be between -90 and 90, longitude between -180 and 180, and accuracy between 0 and 1000000",
    ));
  }
  Ok(Some(geo))
}

/// What a Firefox, `WebKit` or Lightpanda session can be: anything a Chromium
/// one can but a `cdp` session, since `browser serve` serves Chromium alone.
fn engine_allows(new: &NewSession) -> ApiResult<()> {
  let engine = match new.browser {
    BrowserName::Firefox => "Firefox",
    BrowserName::Webkit => "WebKit",
    BrowserName::Lightpanda => "Lightpanda",
    BrowserName::Chromium => return Ok(()),
  };
  if new.browser == BrowserName::Lightpanda && new.display == SessionDisplay::Wayland {
    return Err(ApiError::invalid(
      "display",
      "Lightpanda is headless-only and does not support Wayland display",
    ));
  }
  if new.kind == SessionKind::Cdp {
    return Err(ApiError::invalid(
      "browser",
      format!(
        "a {engine} session is an mcp or live view session: only Chromium serves the DevTools Protocol a cdp session hands out"
      ),
    ));
  }
  let phone = new
    .device
    .as_deref()
    .map(str::trim)
    .and_then(crate::api::editor::device)
    .is_some_and(|device| device.is_mobile);
  if new.browser == BrowserName::Firefox && phone {
    return Err(ApiError::invalid(
      "device",
      "Firefox has no phone's mobile viewport to emulate; open this device on Chromium or WebKit",
    ));
  }
  Ok(())
}

async fn validate_timezone(db: &sqlx::PgPool, timezone: Option<&str>) -> ApiResult<Option<String>> {
  let Some(zone) = timezone.map(str::trim).filter(|value| !value.is_empty()) else {
    return Ok(None);
  };
  if zone.len() > 64 || zone.contains(char::is_whitespace) || !crate::api::types::known_time_zone(db, zone).await? {
    return Err(ApiError::invalid(
      "timezone",
      format!("{zone} is not a known time zone such as Europe/Berlin"),
    ));
  }
  Ok(Some(zone.to_owned()))
}

/// Checks a session to open against the caller's rights, the project and
/// the plan.
async fn check(state: &AppState, access: &ProjectAccess, new: &NewSession) -> ApiResult<Checked> {
  access.allow(action(new.recorder))?;
  if new.recorder && new.kind != SessionKind::Ferridriver {
    return Err(ApiError::invalid("recorder", "only a live view session records"));
  }
  if new.browser != BrowserName::Chromium {
    engine_allows(new)?;
  }
  let project = access.project_id;
  let (url, device) = validate_page(new.url.as_deref(), new.device.as_deref(), new.viewport, new.recorder)?;
  let locale = validate_locale(new.locale.as_deref())?;
  let timezone = validate_timezone(&state.db, new.timezone.as_deref()).await?;
  let geolocation = validate_geolocation(new.geolocation)?;
  let name = new
    .name
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(|name| name.chars().take(200).collect::<String>());
  let labels = validate_labels(&new.labels)?;
  let limits = plan_limits(state, access.org_id, project, new.location_id).await?;
  if new.proxy.is_some() && new.tunnel_id.is_some() {
    return Err(ApiError::invalid(
      "proxy",
      "a session leaves through a tunnel or a proxy, not both",
    ));
  }
  if let Some(tunnel) = new.tunnel_id {
    tunnel_of(state, access, tunnel).await?;
  }
  let browser_file = match new
    .browser_file
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
  {
    Some(name) => Some((browser_file_of(state, project, name).await?, name.to_owned())),
    None => None,
  };
  let profile = match new.profile.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
    Some(_) if browser_file.is_some() => {
      return Err(ApiError::invalid(
        "profile",
        "a session starts from a browser file or a profile, not both",
      ));
    },
    Some(name) if crate::api::browser_files::valid_file_name(name) => Some((name.to_owned(), !new.profile_read_only)),
    Some(_) => {
      return Err(ApiError::invalid(
        "profile",
        "a profile's name is letters, digits, -, _ and .",
      ));
    },
    None => None,
  };
  let proxy = match &new.proxy {
    Some(proxy) => Some(proxy_of(state, access, proxy).await?),
    None => None,
  };
  let extra_headers = ferricheck_core::session::validate_extra_headers(&new.extra_headers)
    .map_err(|message| ApiError::invalid("extraHeaders", message))?;
  let navigation_policy = new
    .navigation_policy
    .as_ref()
    .map(crate::api::agent_runs::validate_navigation_policy)
    .transpose()?;
  let (max_seconds, idle_seconds) = lifetime(state, new, &limits)?;
  let record = new.record.unwrap_or(true) && limits.session_replays;
  Ok(Checked {
    url,
    device,
    color_scheme: new.color_scheme,
    locale,
    timezone,
    geolocation,
    name,
    labels,
    limits,
    browser_file,
    profile,
    proxy,
    extra_headers,
    navigation_policy,
    max_seconds,
    idle_seconds,
    record,
  })
}

/// The proxy a session asked for, checked: an `http` or `socks5` server
/// with a port and nothing else, whose credentials are one of the
/// project's secrets rather than written into the address.
async fn proxy_of(
  state: &AppState,
  access: &ProjectAccess,
  input: &ProxyInput,
) -> ApiResult<ferricheck_core::session::SessionProxy> {
  let field = "proxy.server";
  let url =
    url::Url::parse(input.server.trim()).map_err(|e| ApiError::invalid(field, format!("not a proxy address: {e}")))?;
  let scheme = ferricheck_core::session::ProxyScheme::parse(url.scheme())
    .ok_or_else(|| ApiError::invalid(field, "a proxy is http://host:port or socks5://host:port"))?;
  if !url.username().is_empty() || url.password().is_some() {
    return Err(ApiError::invalid(
      field,
      "put the proxy's credentials in a secret variable and name it in proxy.credentials",
    ));
  }
  if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
    return Err(ApiError::invalid(field, "a proxy address is host and port alone"));
  }
  let host = url
    .host_str()
    .map(|host| host.trim_matches(['[', ']']).to_owned())
    .ok_or_else(|| ApiError::invalid(field, "the proxy address names no host"))?;
  let port = url
    .port()
    .ok_or_else(|| ApiError::invalid(field, "name the proxy's port, as in http://proxy.example.com:8080"))?;
  let credentials = match input
    .credentials
    .as_deref()
    .map(str::trim)
    .filter(|name| !name.is_empty())
  {
    Some(name) => {
      let found = crate::api::variables::resolve(&state.db, access.org_id, Some(access.project_id), None)
        .await?
        .into_iter()
        .find(|variable| variable.name == name);
      match found {
        Some(variable) if variable.secret => Some(name.to_owned()),
        Some(_) => {
          return Err(ApiError::invalid(
            "proxy.credentials",
            format!("{name} is a plain variable; the proxy's credentials must be a secret"),
          ));
        },
        None => {
          return Err(ApiError::invalid(
            "proxy.credentials",
            format!("the project has no secret called {name}; add it under Variables"),
          ));
        },
      }
    },
    None => None,
  };
  Ok(ferricheck_core::session::SessionProxy {
    scheme,
    host,
    port,
    credentials,
  })
}

/// What a session shows of its proxy: the server and the secret's name.
fn proxy_shown(proxy: &ferricheck_core::session::SessionProxy) -> ProxyInput {
  let host = if proxy.host.contains(':') {
    format!("[{}]", proxy.host)
  } else {
    proxy.host.clone()
  };
  ProxyInput {
    server: format!("{}://{host}:{}", proxy.scheme.as_str(), proxy.port),
    credentials: proxy.credentials.clone(),
  }
}

/// Opens a session: checks it, refuses it when the plan's quota is reached
/// or no runner can take it soon, and queues its job. Returns its id.
pub(crate) async fn open(state: &AppState, access: &ProjectAccess, new: NewSession) -> ApiResult<Uuid> {
  let checked = check(state, access, &new).await?;
  let project = access.project_id;
  let max_sessions = checked.limits.max_sessions;
  admit(
    state,
    access.org_id,
    new.location_id,
    new.browser,
    new.display,
    max_sessions,
  )
  .await?;
  let starter_name = actor_name(state, access).await?;

  let mut tx = state.db.begin().await?;
  // Serializes concurrent opens in one organization, so the quota holds.
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  if open_count(&mut *tx, access.org_id).await? >= max_sessions {
    return Err(over_quota(max_sessions));
  }
  let via = access.actor.auth_method(access.client.mcp.is_some());
  let id = insert_row(&mut tx, access, &new, &checked, via).await?;
  if let Some((name, write)) = &checked.profile {
    let profile = crate::api::browser_profiles::take(&mut tx, state, access, name, id, *write).await?;
    sqlx::query!("UPDATE browser_sessions SET profile_id = $2 WHERE id = $1", id, profile)
      .execute(&mut *tx)
      .await?;
  }
  sqlx::query!(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, browser_session_id, created_by, deadline,
                       payload)
     VALUES ($1, $3, $2, 'session', 'manual', $4, $5, now() + make_interval(secs => $6), $7)",
    access.org_id,
    new.location_id,
    project,
    id,
    access.actor.user_id(),
    START_DEADLINE_SECONDS,
    json!({ "browser": new.browser.as_str(), "display": new.display.as_str() }),
  )
  .execute(&mut *tx)
  .await?;
  timeline(
    &mut *tx,
    id,
    "opened",
    Some((access.actor.user_id(), starter_name.as_deref())),
    json!({ "via": via }),
  )
  .await?;
  wake_location(&mut *tx, new.location_id).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "status": "queued" }),
  )
  .await?;
  audit::record(
    &mut *tx,
    access,
    if new.recorder {
      "recording.created"
    } else {
      "session.created"
    },
    id,
    json!({ "kind": new.kind, "browser": new.browser, "display": new.display, "url": checked.url.as_ref().map(url::Url::as_str),
            "locationId": new.location_id,
            "device": checked.device, "name": checked.name, "tunnelId": new.tunnel_id, "labels": new.labels,
            "record": checked.record, "browserFile": checked.browser_file.as_ref().map(|(_, name)| name),
            "profile": checked.profile.as_ref().map(|(name, _)| name),
            "profileReadOnly": checked.profile.as_ref().map(|(_, write)| !write),
            "proxy": checked.proxy.as_ref().map(|proxy| proxy_shown(proxy).server),
            "extraHeaderNames": checked.extra_headers.iter().map(|h| h.name.as_str()).collect::<Vec<_>>() }),
  )
  .await?;
  tx.commit().await?;
  Ok(id)
}

/// The session's row, as `access` opens it.
async fn insert_row(
  tx: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  new: &NewSession,
  checked: &Checked,
  via: &str,
) -> sqlx::Result<Uuid> {
  let client = access
    .client
    .mcp
    .as_ref()
    .and_then(|client| client.0.clone())
    .or_else(|| access.client.user_agent.clone());
  let grant = match &access.actor {
    Actor::Agent { grant_id, .. } => Some(*grant_id),
    Actor::User { .. } | Actor::ApiKey { .. } | Actor::Share { .. } => None,
  };
  let id = sqlx::query_scalar!(
    "INSERT INTO browser_sessions (org_id, project_id, location_id, kind, recorder, name, url, device, viewport,
                                   max_seconds, idle_seconds, created_by, api_key_id, agent_grant_id, started_via,
                                   client, tunnel_id, script_style, labels, record, browser_file_id,
                                   browser_file_name, profile_name, profile_write, proxy, browser, agent_run_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22,
             $23, $24, $25, $26, $27)
     RETURNING id",
    access.org_id,
    access.project_id,
    new.location_id,
    new.kind.as_str(),
    new.recorder,
    checked.name,
    checked.url.as_ref().map(url::Url::as_str),
    checked.device.as_deref(),
    new
      .viewport
      .map(|viewport| json!({ "width": viewport.width, "height": viewport.height })),
    i32::try_from(checked.max_seconds).unwrap_or(i32::MAX),
    i32::try_from(checked.idle_seconds).unwrap_or(i32::MAX),
    access.actor.user_id(),
    access.actor.key_id(),
    grant,
    via,
    client,
    new.tunnel_id,
    // A recorder writes the steps alone, the style a new check starts in.
    if new.recorder { "script" } else { "test" },
    checked.labels,
    checked.record,
    checked.browser_file.as_ref().map(|(id, _)| *id),
    checked.browser_file.as_ref().map(|(_, name)| name.as_str()),
    checked.profile.as_ref().map(|(name, _)| name.as_str()),
    checked.profile.as_ref().is_some_and(|(_, write)| *write),
    checked.proxy.as_ref().map(|proxy| json!(proxy)),
    new.browser.as_str(),
    access.actor.agent_run(),
  )
  .fetch_one(&mut *tx)
  .await?;
  if checked.color_scheme.is_some()
    || checked.locale.is_some()
    || checked.timezone.is_some()
    || checked.geolocation.is_some()
    || !checked.extra_headers.is_empty()
    || new.display != SessionDisplay::Auto
    || checked.navigation_policy.is_some()
    || new.enable_webmcp
  {
    // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
    sqlx::query(
      "UPDATE browser_sessions SET color_scheme = $2, locale = $3, timezone = $4, geolocation = $5, extra_headers = $6, display = $7, navigation_policy = $8, enable_webmcp = $9 WHERE id = $1",
    )
    .bind(id)
    .bind(checked.color_scheme.map(ColorScheme::as_str))
    .bind(checked.locale.as_deref())
    .bind(checked.timezone.as_deref())
    .bind(checked.geolocation.map(|geo| json!(geo)))
    .bind(json!(&checked.extra_headers))
    .bind(new.display.as_str())
    .bind(checked.navigation_policy.as_ref().map(|policy| json!(policy)))
    .bind(new.enable_webmcp)
    .execute(&mut *tx)
    .await?;
  }
  Ok(id)
}

/// Open a browser session.
///
/// Opens a session: a runner at the location starts the browser, and the
/// session's endpoint drives it. Refused with 429 when the plan's quota of
/// open sessions is reached or no runner there can start it within a few
/// seconds, with `Retry-After`; a `cdp` or `mcp` session comes with a
/// connect URL. Takes `Idempotency-Key`, so a retried open holds one place
/// of the quota.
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
      browser: input.browser,
      display: input.display,
      recorder: input.recorder,
      url: input.url,
      device: input.device,
      viewport: input.viewport,
      color_scheme: input.color_scheme,
      locale: input.locale,
      timezone: input.timezone,
      geolocation: input.geolocation,
      name: input.name,
      idle_seconds: input.idle_seconds,
      max_seconds: input.max_seconds,
      labels: input.labels,
      record: input.record,
      browser_file: input.browser_file,
      profile: input.profile,
      profile_read_only: input.profile_read_only,
      proxy: input.proxy,
      extra_headers: input.extra_headers,
      navigation_policy: input.navigation_policy,
      enable_webmcp: input.enable_webmcp,
    },
  )
  .await?;
  let mut session = load(&state, &access, id).await?;
  if matches!(kind, SessionKind::Cdp | SessionKind::Mcp) {
    session.connect = Some(mint(&state, &access, &session, None).await?);
  }
  Ok((StatusCode::CREATED, Json(session)))
}

// ── who may do what ──

/// Who started `session`.
pub(crate) const fn starter_of(session: &BrowserSession) -> crate::auth::Opener {
  crate::auth::Opener {
    user: session.started_by.user_id,
    key: session.started_by.api_key_id,
    job: session.started_by.api_key_job,
  }
}

/// [`crate::auth::may_drive`] for `access`: the rule opening a session's
/// sockets and every recheck of them apply.
pub(crate) fn may_drive(access: &ProjectAccess, session: &BrowserSession) -> bool {
  crate::auth::may_drive(
    (access.role, access.extra, access.scopes()),
    action(session.recorder),
    crate::auth::Holder::of(access, access.project_id).minter,
    starter_of(session),
  )
}

fn started_by_caller(access: &ProjectAccess, session: &BrowserSession) -> bool {
  crate::auth::Opener::of(&access.actor).opened(starter_of(session))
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

/// The session, for a caller about to drive or end it: whoever started it
/// (the person, an agent of theirs, or the same API key) or a project
/// admin, holding the right to run sessions there.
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

fn ended(session: &BrowserSession) -> ApiError {
  ApiError::Conflict(format!("the session has already ended ({})", session.status.as_str()))
}

// ── ending ──

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndInput {
  /// For a recording: keep nothing it recorded.
  #[serde(default)]
  pub discard: bool,
}

/// End a browser session.
///
/// Ends a session: the runner closes the browser, keeping its replay (a
/// recording reports its spec first, unless `discard`). One no runner has
/// started yet is cancelled instead.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = EndInput,
  responses((status = 200, body = BrowserSession), (status = 409)))]
async fn end(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  input: Option<Json<EndInput>>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let discard = input.is_some_and(|Json(input)| input.discard);
  let session = drivable(&state, &access, id).await?;
  if discard {
    let action = if session.recorder {
      "recording.cancelled"
    } else {
      "session.cancelled"
    };
    cancel(&state, &access, &session, action).await?;
  } else {
    stop(&state, &access, &session).await?;
  }
  Ok(Json(load(&state, &access, id).await?))
}

/// Asks the runner to end a session it started, or cancels one it has not.
pub(crate) async fn stop(state: &AppState, access: &ProjectAccess, session: &BrowserSession) -> ApiResult<()> {
  if session.status == SessionStatus::Queued {
    let action = if session.recorder {
      "recording.cancelled"
    } else {
      "session.ended"
    };
    return cancel(state, access, session, action).await;
  }
  let action = if session.recorder {
    "recording.stopped"
  } else {
    "session.ended"
  };
  let by = actor_name(state, access).await?;
  let mut tx = state.db.begin().await?;
  let stopped = sqlx::query_scalar!(
    "UPDATE browser_sessions SET stop_requested_at = coalesce(stop_requested_at, now()),
            stopped_by = coalesce(stopped_by, $2)
     WHERE id = $1 AND status IN ('starting', 'active') RETURNING status",
    session.id,
    by,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ended(session))?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": session.id, "status": stopped, "stopRequested": true }),
  )
  .await?;
  audit::record(&mut *tx, access, action, session.id, json!({})).await?;
  tx.commit().await?;
  Ok(())
}

/// Ends a session at once, keeping nothing it recorded, audited as
/// `action`.
pub(crate) async fn cancel(
  state: &AppState,
  access: &ProjectAccess,
  session: &BrowserSession,
  action: &str,
) -> ApiResult<()> {
  let by = actor_name(state, access).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE browser_sessions SET stopped_by = coalesce(stopped_by, $2) WHERE id = $1",
    session.id,
    by,
  )
  .execute(&mut *tx)
  .await?;
  if !finish_row(
    &mut tx,
    session.id,
    ferricheck_core::session::SessionEnd::Cancelled,
    None,
  )
  .await?
  {
    return Err(ended(session));
  }
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": session.id, "status": "cancelled" }),
  )
  .await?;
  audit::record(&mut *tx, access, action, session.id, json!({})).await?;
  tx.commit().await?;
  sqlx::query!("DELETE FROM browser_session_secrets WHERE session_id = $1", session.id)
    .execute(&state.db)
    .await?;
  // What its checkpoints put up is kept nowhere, as nothing else of it is.
  let prefix = crate::storage::Storage::session_prefix(access.org_id, session.id);
  if let Err(error) = state.storage.delete_prefix(&prefix).await {
    tracing::warn!(%error, prefix, "deleting a cancelled session's replay failed");
  }
  Ok(())
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndLabelled {
  /// Every label a session must carry to be ended.
  pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndedSessions {
  pub ended: Vec<Uuid>,
}

/// End your labelled sessions.
///
/// Ends every open session of the caller's own (started by the same
/// person, an agent of theirs, the same API key, or another token the same
/// CI job exchanged) that carries all of `labels`: the clean-up after a
/// pipeline that was killed.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/end", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path)), request_body = EndLabelled,
  responses((status = 200, body = EndedSessions)))]
async fn end_labelled(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<EndLabelled>,
) -> ApiResult<Json<EndedSessions>> {
  access.allow(ProjectAction::SessionsRun)?;
  if input.labels.is_empty() {
    return Err(ApiError::invalid(
      "labels",
      "name at least one label to end sessions by",
    ));
  }
  let labels = validate_labels(&input.labels)?;
  let ids = sqlx::query_scalar!(
    "SELECT id FROM browser_sessions
     WHERE project_id = $1 AND status = ANY($2) AND labels @> $3
     ORDER BY id",
    access.project_id,
    &OPEN.map(str::to_owned),
    labels,
  )
  .fetch_all(&state.db)
  .await?;
  let mut ended = Vec::with_capacity(ids.len());
  for id in ids {
    let session = load(&state, &access, id).await?;
    if !started_by_caller(&access, &session) || !session.may(SessionAction::End) {
      continue;
    }
    match stop(&state, &access, &session).await {
      Ok(()) => ended.push(id),
      // It ended by itself meanwhile.
      Err(ApiError::Conflict(_)) => {},
      Err(error) => return Err(error),
    }
  }
  Ok(Json(EndedSessions { ended }))
}

// ── keeping it alive ──

/// Keep a session alive.
///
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
  let session = drivable(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    "UPDATE browser_sessions SET touched_at = now() WHERE id = $1 AND status = ANY($2) RETURNING id",
    id,
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ended(&session))?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "touched": true }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtendInput {
  /// Seconds to add to its time limit, which stays within the plan's.
  pub seconds: u32,
}

/// Extend a session's time limit.
///
/// Moves a session's time limit later, within the plan's longest session.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/extend", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = ExtendInput,
  responses((status = 200, body = BrowserSession), (status = 409), (status = 422)))]
async fn extend(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<ExtendInput>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  if !session.status.open() {
    return Err(ended(&session));
  }
  if input.seconds == 0 {
    return Err(ApiError::invalid("seconds", "add at least a second"));
  }
  let plan = crate::api::data::effective_for(&state, &state.db, access.org_id)
    .await?
    .max_session_seconds;
  let current = u32::try_from(session.max_seconds).unwrap_or(0);
  let wanted = current.saturating_add(input.seconds);
  if wanted > plan {
    return Err(ApiError::invalid(
      "seconds",
      format!(
        "your plan keeps a session at most {} minutes; this one can run {} seconds more",
        plan / 60,
        plan.saturating_sub(current)
      ),
    ));
  }
  let by = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  let max = sqlx::query_scalar!(
    "UPDATE browser_sessions SET max_seconds = $2 WHERE id = $1 AND status = ANY($3) RETURNING max_seconds",
    id,
    i32::try_from(wanted).unwrap_or(i32::MAX),
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ended(&session))?;
  timeline(
    &mut *tx,
    id,
    "extended",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "seconds": input.seconds, "maxSeconds": max }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "maxSeconds": max }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "session.extended",
    id,
    json!({ "seconds": input.seconds, "maxSeconds": max }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

// ── live tunnel switching ──

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTunnelInput {
  /// One of the project's tunnels to route the browser's connections
  /// through, or `null` to detach and route directly from the runner.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
}

/// Attach, switch, or detach a session's tunnel mid-session.
///
/// Updates the session's active tunnel and notifies the runner immediately so
/// subsequent browser connections route through the new tunnel (or directly
/// when `tunnelId` is `null`).
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/tunnel", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = SessionTunnelInput,
  responses((status = 200, body = BrowserSession), (status = 409), (status = 422)))]
async fn update_tunnel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<SessionTunnelInput>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  if !session.status.open() {
    return Err(ended(&session));
  }
  if session.proxy.is_some() && input.tunnel_id.is_some() {
    return Err(ApiError::invalid(
      "tunnelId",
      "a session leaves through a tunnel or a proxy, not both",
    ));
  }
  let tunnel_name = if let Some(tid) = input.tunnel_id {
    tunnel_of(&state, &access, tid).await?;
    // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
    sqlx::query_scalar::<_, String>("SELECT name FROM tunnels WHERE id = $1")
      .bind(tid)
      .fetch_optional(&state.db)
      .await?
  } else {
    None
  };
  let by = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
  let updated: Option<Uuid> =
    sqlx::query_scalar("UPDATE browser_sessions SET tunnel_id = $2 WHERE id = $1 AND status = ANY($3) RETURNING id")
      .bind(id)
      .bind(input.tunnel_id)
      .bind(OPEN.as_slice())
      .fetch_optional(&mut *tx)
      .await?;
  if updated.is_none() {
    return Err(ended(&session));
  }
  // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
  sqlx::query(
    "UPDATE jobs SET tunnel_id = $2 WHERE browser_session_id = $1 AND status IN ('queued', 'offered', 'leased')",
  )
  .bind(id)
  .bind(input.tunnel_id)
  .execute(&mut *tx)
  .await?;
  timeline(
    &mut *tx,
    id,
    "tunnel_changed",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "tunnelId": input.tunnel_id, "tunnelName": tunnel_name }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "session.tunnel_updated",
    id,
    json!({ "tunnelId": input.tunnel_id, "tunnelName": tunnel_name }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({
      "sessionId": id,
      "tunnel": { "enabled": input.tunnel_id.is_some(), "tunnelId": input.tunnel_id }
    }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

// ── live commands & DevTools summary ──

/// Safe navigation, tab, and emulation commands an agent or API caller may
/// dispatch to a live browser session.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionCommandInput {
  Navigate {
    url: String,
  },
  GoBack,
  GoForward,
  Reload,
  NewTab {
    #[serde(default)]
    url: Option<String>,
  },
  SelectPage {
    page: String,
  },
  ClosePage {
    page: String,
  },
  SetEmulation(ferricheck_core::recording::SetEmulation),
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionCommandResult {
  pub ok: bool,
  pub command: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pages: Option<ferricheck_core::recording::PageList>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub emulation: Option<ferricheck_core::recording::EmulationState>,
}

/// Strips userinfo, query parameters, and fragments from a URL before recording
/// it in the session timeline so tokens in query strings never leak.
fn sanitize_timeline_url(raw: &str) -> String {
  let Ok(mut url) = url::Url::parse(raw) else {
    return String::new();
  };
  let _ = url.set_username("");
  let _ = url.set_password(None);
  url.set_query(None);
  url.set_fragment(None);
  url.into()
}

/// Resolves a named device descriptor into a `SetEmulation` patch without
/// clobbering explicitly supplied `viewport`, `screen`, or `user_agent`.
fn resolve_emulation_device(
  browser: BrowserName,
  patch: &mut ferricheck_core::recording::SetEmulation,
) -> ApiResult<()> {
  let Some(raw_device) = patch.device.as_deref() else {
    return Ok(());
  };
  let trimmed = raw_device.trim();
  if trimmed.is_empty() {
    patch.device = None;
    return Ok(());
  }
  let Some(descriptor) = crate::api::editor::device(trimmed) else {
    return Err(ApiError::invalid("device", format!("no device is called {trimmed}")));
  };
  if browser == BrowserName::Firefox && descriptor.is_mobile {
    return Err(ApiError::invalid(
      "device",
      "Firefox has no phone's mobile viewport to emulate; open this device on Chromium or WebKit",
    ));
  }
  patch.device = Some(descriptor.name.clone());
  if patch.viewport.is_none() {
    patch.viewport = Some(Viewport {
      width: descriptor.viewport.width,
      height: descriptor.viewport.height,
    });
  }
  if patch.screen.is_none() {
    patch.screen = Some(ferricheck_core::session::DeviceScreen {
      scale_factor: descriptor.device_scale_factor,
      mobile: descriptor.is_mobile,
      touch: descriptor.has_touch,
    });
  }
  if patch.user_agent.is_none() && !descriptor.user_agent.is_empty() {
    patch.user_agent = Some(descriptor.user_agent.clone());
  }
  Ok(())
}

fn validate_page_id(raw: &str) -> ApiResult<String> {
  let page = raw.trim();
  if page.is_empty() || page.len() > 128 || page.bytes().any(|b| b.is_ascii_control()) {
    return Err(ApiError::invalid("page", "page must be 1 to 128 characters"));
  }
  Ok(page.to_owned())
}

async fn validate_emulation_command(
  state: &AppState,
  browser: BrowserName,
  mut emulation: ferricheck_core::recording::SetEmulation,
) -> ApiResult<(
  &'static str,
  ferricheck_core::recording::RecorderCommand,
  serde_json::Value,
)> {
  resolve_emulation_device(browser, &mut emulation)?;
  if let Some(tz) = emulation.timezone.as_deref().map(str::trim) {
    if tz.is_empty()
      || tz.len() > 64
      || tz.contains(char::is_whitespace)
      || !crate::api::types::known_time_zone(&state.db, tz).await?
    {
      return Err(ApiError::invalid(
        "timezone",
        format!("{tz} is not a known time zone such as Europe/Berlin"),
      ));
    }
    emulation.timezone = Some(tz.to_owned());
  }
  if !emulation.is_valid() {
    return Err(ApiError::invalid(
      "emulation",
      "provide at least one valid emulation override",
    ));
  }
  let summary = json!({
    "command": "set_emulation",
    "device": emulation.device,
    "viewport": emulation.viewport,
    "colorScheme": emulation.color_scheme,
    "locale": emulation.locale,
    "timezone": emulation.timezone,
    "clearGeolocation": emulation.clear_geolocation,
  });
  Ok((
    "set_emulation",
    ferricheck_core::recording::RecorderCommand::SetEmulation(emulation),
    summary,
  ))
}

/// Validates a [`SessionCommandInput`] against the session's browser and
/// database timezone registry, returning `(command_name, recorder_command,
/// sanitized_timeline_data)`.
async fn validate_session_command(
  state: &AppState,
  browser: BrowserName,
  input: SessionCommandInput,
) -> ApiResult<(
  &'static str,
  ferricheck_core::recording::RecorderCommand,
  serde_json::Value,
)> {
  match input {
    SessionCommandInput::Navigate { url } => {
      let url = url.trim().to_owned();
      if !ferricheck_core::recording::is_http_url(&url) {
        return Err(ApiError::invalid("url", "the URL must be http or https"));
      }
      let safe_url = sanitize_timeline_url(&url);
      Ok((
        "navigate",
        ferricheck_core::recording::RecorderCommand::Navigate { url },
        json!({ "command": "navigate", "url": safe_url }),
      ))
    },
    SessionCommandInput::GoBack => Ok((
      "go_back",
      ferricheck_core::recording::RecorderCommand::GoBack,
      json!({ "command": "go_back" }),
    )),
    SessionCommandInput::GoForward => Ok((
      "go_forward",
      ferricheck_core::recording::RecorderCommand::GoForward,
      json!({ "command": "go_forward" }),
    )),
    SessionCommandInput::Reload => Ok((
      "reload",
      ferricheck_core::recording::RecorderCommand::Reload,
      json!({ "command": "reload" }),
    )),
    SessionCommandInput::NewTab { url } => {
      let url = url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
      if let Some(url) = &url
        && !ferricheck_core::recording::is_http_url(url)
      {
        return Err(ApiError::invalid("url", "the URL must be http or https"));
      }
      let safe_url = url.as_deref().map(sanitize_timeline_url);
      Ok((
        "new_tab",
        ferricheck_core::recording::RecorderCommand::NewTab { url },
        json!({ "command": "new_tab", "url": safe_url }),
      ))
    },
    SessionCommandInput::SelectPage { page } => {
      let page = validate_page_id(&page)?;
      Ok((
        "select_page",
        ferricheck_core::recording::RecorderCommand::SelectPage { page: page.clone() },
        json!({ "command": "select_page", "page": page }),
      ))
    },
    SessionCommandInput::ClosePage { page } => {
      let page = validate_page_id(&page)?;
      Ok((
        "close_page",
        ferricheck_core::recording::RecorderCommand::ClosePage { page: page.clone() },
        json!({ "command": "close_page", "page": page }),
      ))
    },
    SessionCommandInput::SetEmulation(emulation) => validate_emulation_command(state, browser, emulation).await,
  }
}

/// Whether `actor` (with `role`) is blocked from sending commands while a
/// human `driver` holds live control of the session. Only a human `Actor::User`
/// who is the active driver or a project admin may override live control;
/// automated callers (`Actor::Agent`, `Actor::ApiKey`, `Actor::Share`) are
/// always blocked while a person is driving.
fn command_blocked_by_driver(actor: &Actor, role: ProjectRole, driver: &Driver) -> bool {
  let is_driver_human = matches!(actor, Actor::User { user_id, .. } if *user_id == driver.user_id);
  let is_admin_human = matches!(actor, Actor::User { .. }) && role == ProjectRole::Admin;
  !is_driver_human && !is_admin_human
}

/// Send a live command to a browser session.
///
/// Navigates, manages tabs, or updates browser emulation overrides on a live
/// session. Refused with 409 if a person currently holds control of the live
/// view (unless the caller is that person or a project admin).
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/command", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = SessionCommandInput,
  responses((status = 200, body = SessionCommandResult), (status = 409), (status = 422)))]
async fn send_command(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<SessionCommandInput>,
) -> ApiResult<Json<SessionCommandResult>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  if session.status != SessionStatus::Live {
    return Err(ApiError::Conflict("the session is not live".to_owned()));
  }
  if let Some(driver) = &session.driver
    && command_blocked_by_driver(&access.actor, access.role, driver)
  {
    let name = if driver.name.is_empty() {
      "Someone else"
    } else {
      driver.name.as_str()
    };
    return Err(ApiError::Conflict(format!(
      "{name} is currently in control of this session"
    )));
  }

  let (command_name, cmd, timeline_data) = validate_session_command(&state, session.browser, input).await?;

  live::dispatch_command(&state, id, cmd).await?;
  let by = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    "UPDATE browser_sessions SET touched_at = now() WHERE id = $1 AND status = ANY($2) RETURNING id",
    id,
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?;
  timeline(
    &mut *tx,
    id,
    "command",
    Some((access.actor.user_id(), by.as_deref())),
    timeline_data,
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "touched": true }),
  )
  .await?;
  tx.commit().await?;

  let live_state = live::read_live_state(&state, id).await.ok().flatten();
  Ok(Json(SessionCommandResult {
    ok: true,
    command: command_name.to_owned(),
    pages: live_state.as_ref().and_then(|s| s.pages.clone()),
    emulation: live_state.and_then(|s| s.emulation),
  }))
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionDevtoolsSummary {
  pub live: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pages: Option<ferricheck_core::recording::PageList>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub emulation: Option<ferricheck_core::recording::EmulationState>,
  pub console_count: usize,
  pub console_error_count: usize,
  pub network_count: usize,
  pub failed_network_count: usize,
}

/// Get a live `DevTools` summary for a session.
///
/// Returns open tabs, active emulation overrides, and live console/network
/// counts directly from the relay holding the session (or an empty summary
/// when the session is not yet connected or has ended).
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/devtools", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = SessionDevtoolsSummary)))]
async fn devtools(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SessionDevtoolsSummary>> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  if !session.status.open() {
    return Ok(Json(SessionDevtoolsSummary::default()));
  }
  let Some(live_state) = live::read_live_state(&state, id).await? else {
    return Ok(Json(SessionDevtoolsSummary::default()));
  };
  let console_count = live_state.console.len();
  let console_error_count = live_state
    .console
    .iter()
    .filter(|e| evidence::is_console_error(e))
    .count();
  let network_count = live_state.network.len();
  let failed_network_count = live_state
    .network
    .iter()
    .filter(|e| evidence::is_failed_network(e))
    .count();
  Ok(Json(SessionDevtoolsSummary {
    live: true,
    pages: live_state.pages,
    emulation: live_state.emulation,
    console_count,
    console_error_count,
    network_count,
    failed_network_count,
  }))
}

// ── control of the live view ──

/// Take control of a session.
///
/// Takes control of the live view, so the caller's input reaches the page
/// and nobody else's does. Free control goes to whoever may drive; a
/// project admin also takes it from someone else, which the timeline
/// records.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = BrowserSession), (status = 403), (status = 409)))]
async fn take_control(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  let Some(me) = access.actor.user_id() else {
    return Err(ApiError::Forbidden("control of the live view is a person's"));
  };
  if session.status != SessionStatus::Live {
    return Err(ApiError::Conflict("the session is not live".to_owned()));
  }
  let name = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  let current = sqlx::query!(
    r#"SELECT s.driver_id, (SELECT u.name FROM users u WHERE u.id = s.driver_id) AS driver_name
       FROM browser_sessions s WHERE s.id = $1 AND s.status = 'active' FOR UPDATE"#,
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the session is not live".to_owned()))?;
  if current.driver_id == Some(me) {
    tx.rollback().await?;
    return Ok(Json(session));
  }
  let taken_from = match current.driver_id {
    None => None,
    Some(_) if access.role == ProjectRole::Admin => Some(current.driver_name.clone().unwrap_or_default()),
    Some(_) => {
      return Err(ApiError::Conflict(format!(
        "{} is in control; they can release it, or a project admin can take it",
        current.driver_name.as_deref().unwrap_or("someone else")
      )));
    },
  };
  sqlx::query!(
    "UPDATE browser_sessions SET driver_id = $2, driver_since = now() WHERE id = $1",
    id,
    me,
  )
  .execute(&mut *tx)
  .await?;
  let kind = if taken_from.is_some() {
    "control_taken_over"
  } else {
    "control_taken"
  };
  timeline(
    &mut *tx,
    id,
    kind,
    Some((Some(me), name.as_deref())),
    json!({ "from": taken_from }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "driver": me }),
  )
  .await?;
  if taken_from.is_some() {
    audit::record(
      &mut *tx,
      &access,
      "session.control_taken",
      id,
      json!({ "from": taken_from }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Release control of a session.
///
/// Releases control of the live view, so someone else may take it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = BrowserSession), (status = 409)))]
async fn release_control(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<BrowserSession>> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  access.allow(action(session.recorder))?;
  let me = access.actor.user_id();
  if me.is_none() || session.driver.as_ref().map(|driver| driver.user_id) != me {
    return Err(ApiError::Conflict("you are not in control of this session".to_owned()));
  }
  let name = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  release(
    &mut tx,
    access.org_id,
    access.project_id,
    id,
    me,
    name.as_deref(),
    "released",
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Releases `driver`'s control of session `id`, saying `how` on the
/// timeline; nothing when someone else holds it now.
pub(crate) async fn release(
  tx: &mut sqlx::PgConnection,
  org: Uuid,
  project: Uuid,
  id: Uuid,
  driver: Option<Uuid>,
  name: Option<&str>,
  how: &str,
) -> sqlx::Result<bool> {
  let released = sqlx::query_scalar!(
    "UPDATE browser_sessions SET driver_id = NULL, driver_since = NULL
     WHERE id = $1 AND driver_id = $2 RETURNING id",
    id,
    driver,
  )
  .fetch_optional(&mut *tx)
  .await?
  .is_some();
  if released {
    timeline(
      &mut *tx,
      id,
      "control_released",
      Some((driver, name)),
      json!({ "how": how }),
    )
    .await?;
    publish(
      &mut *tx,
      org,
      Some(project),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "driver": null }),
    )
    .await?;
  }
  Ok(released)
}

// ── connect URLs ──

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectInput {
  /// How long the URL lets a client connect, in seconds (30 to 3600,
  /// default 3600); never past the session's own end.
  #[serde(default)]
  pub ttl_seconds: Option<u32>,
}

/// Make a new connect URL.
///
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

/// The latest a session can still be open: its time limit counted from
/// its start, or from the latest it may start.
fn latest_end(session: &BrowserSession) -> DateTime<Utc> {
  let start = session
    .started_at
    .unwrap_or_else(|| session.created_at + chrono::Duration::milliseconds(START_DEADLINE_MS));
  start + chrono::Duration::seconds(i64::from(session.max_seconds))
}

/// Mints a connect URL for `session`'s endpoint, stored by its hash, that
/// expires with the session at the latest.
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
  if !session.status.open() {
    return Err(ended(session));
  }
  let ttl = ttl.unwrap_or(CONNECT_TTL).clamp(MIN_CONNECT_TTL, CONNECT_TTL);
  let token = new_token(CONNECT_TOKEN_PREFIX);
  let grant = match &access.actor {
    Actor::Agent { grant_id, .. } => Some(*grant_id),
    Actor::User { .. } | Actor::ApiKey { .. } | Actor::Share { .. } => None,
  };
  let mut tx = state.db.begin().await?;
  let expires_at = sqlx::query_scalar!(
    r#"INSERT INTO browser_session_tokens (session_id, endpoint, token_hash, expires_at, created_by, api_key_id,
                                           agent_grant_id)
       VALUES ($1, $2, $3, least(now() + make_interval(secs => $4), $7), $5, $6, $8) RETURNING expires_at"#,
    session.id,
    session.kind.as_str(),
    hash_token(&token),
    f64::from(ttl),
    access.actor.user_id(),
    access.actor.key_id(),
    latest_end(session),
    grant,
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
      state.config.session_url.as_ref(),
      (&access.slug, &access.project_slug),
      session.id,
      session.kind,
      &token,
    )?,
    expires_at,
  })
}

/// Where a client reaches a session's endpoint: the session gateway's own
/// endpoints when one carries session traffic; otherwise through the web
/// app, the CDP socket under `/sockets`, whose relay carries a WebSocket,
/// and MCP under `/api`, both by the organization's and the project's
/// slugs.
fn connect_url(
  public: &url::Url,
  gateway: Option<&url::Url>,
  (org, project): (&str, &str),
  id: Uuid,
  kind: SessionKind,
  token: &str,
) -> anyhow::Result<String> {
  let endpoint = match kind {
    SessionKind::Cdp => "cdp",
    SessionKind::Mcp | SessionKind::Ferridriver => "mcp",
  };
  let mut url = match (gateway, kind) {
    (Some(gateway), _) => {
      let mut url = gateway.join(&format!(
        "api/v1/orgs/{org}/projects/{project}/sessions/{id}/{endpoint}"
      ))?;
      if kind == SessionKind::Cdp {
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url
          .set_scheme(scheme)
          .map_err(|()| anyhow::anyhow!("the session URL cannot carry a WebSocket"))?;
      }
      url
    },
    (None, SessionKind::Cdp) => {
      let mut url = public.join(&format!("sockets/sessions/{org}/{project}/{id}/cdp"))?;
      let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
      url
        .set_scheme(scheme)
        .map_err(|()| anyhow::anyhow!("the public URL cannot carry a WebSocket"))?;
      url
    },
    (None, SessionKind::Mcp | SessionKind::Ferridriver) => public.join(&format!(
      "api/v1/orgs/{org}/projects/{project}/sessions/{id}/{endpoint}"
    ))?,
  };
  url.query_pairs_mut().append_pair("token", token);
  Ok(url.into())
}

// ── saving the browser's state ──

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveStateInput {
  /// The browser file's name: letters, digits, `-`, `_` and `.`.
  pub name: String,
  /// Replace the project's storage state of that name, if it has one.
  #[serde(default)]
  pub replace: bool,
}

/// Save a session's sign-in.
///
/// Saves the browser's storage state (its cookies and local storage) as one
/// of the project's browser files, so a check starts signed in as the
/// session is. Taken by whoever started the session or holds control, who
/// may also manage the project's values.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/state", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = SaveStateInput,
  responses((status = 201, body = crate::api::browser_files::BrowserFile), (status = 409), (status = 503)))]
async fn save_state(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<SaveStateInput>,
) -> ApiResult<(StatusCode, Json<crate::api::browser_files::BrowserFile>)> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  access.allow(ProjectAction::ValuesEdit)?;
  if session.status != SessionStatus::Live {
    return Err(ApiError::Conflict("the session is not live".to_owned()));
  }
  if !session.may(SessionAction::SaveState) {
    return Err(ApiError::Forbidden(
      "only whoever started this live session or holds control of it can save its state",
    ));
  }
  let name = input.name.trim().to_owned();
  if !crate::api::browser_files::valid_file_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name of letters, digits, -, _ and . such as signed-in",
    ));
  }
  if !input.replace {
    let taken = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM browser_files WHERE project_id = $1 AND kind = 'storage_state' AND name = $2) AS "e!""#,
      access.project_id,
      name,
    )
    .fetch_one(&state.db)
    .await?;
    if taken {
      return Err(ApiError::conflict_on(
        "name",
        format!("the project has a storage state called {name} already; replace it, or pick another name"),
      ));
    }
  }
  let request = Uuid::now_v7();
  let mut events = state.hub.subscribe();
  let mut tx = state.db.begin().await?;
  let asked = sqlx::query_scalar!(
    "UPDATE browser_sessions SET state_request = $2 WHERE id = $1 AND status = 'active' RETURNING id",
    id,
    json!({ "id": request, "name": name, "replace": input.replace, "userId": access.actor.user_id() }),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if asked.is_none() {
    return Err(ApiError::Conflict("the session is not live".to_owned()));
  }
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "saveState": request }),
  )
  .await?;
  tx.commit().await?;
  let outcome = state_answer(&mut events, id, request).await;
  sqlx::query!(
    "UPDATE browser_sessions SET state_request = NULL WHERE id = $1 AND state_request->>'id' = $2",
    id,
    request.to_string(),
  )
  .execute(&state.db)
  .await?;
  if let Some(error) = outcome["error"].as_str() {
    return Err(ApiError::Unavailable(format!(
      "could not save the session's state: {error}"
    )));
  }
  let file = outcome["fileId"]
    .as_str()
    .and_then(|file| file.parse::<Uuid>().ok())
    .ok_or_else(|| ApiError::Unavailable("could not save the session's state".to_owned()))?;
  let saved = crate::api::browser_files::one(&state, &access, file).await?;
  let by = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  timeline(
    &mut *tx,
    id,
    "state_saved",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "browserFile": saved.name }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "session.state_saved",
    id,
    json!({ "browserFile": saved.name, "replaced": input.replace }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(saved)))
}

/// What the runner answered a request for the session's state with: the
/// browser file it became, or why there is none.
async fn state_answer(
  events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::events::Event>>,
  id: Uuid,
  request: Uuid,
) -> serde_json::Value {
  let deadline = tokio::time::Instant::now() + SAVE_STATE_WAIT;
  loop {
    tokio::select! {
      event = events.recv() => match event {
        Ok(event) if names(&event, id) && event.data["stateSaved"]["request"] == json!(request) => {
          return event.data["stateSaved"].clone();
        },
        Ok(event) if names(&event, id) && event.data["status"].as_str().is_some_and(|s| s != "active") => {
          return json!({ "error": "the session ended before its state was saved" });
        },
        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {},
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return json!({ "error": "the server is stopping" }),
      },
      () = tokio::time::sleep_until(deadline) => {
        return json!({ "error": "the session's runner did not answer in time" });
      },
    }
  }
}

// ── typing a value the model never sees ──

/// Has the session's runner type the job's value `name` into the focused
/// element of the page it shows, if that page is on `host`, and waits for
/// it to say it did. The value is read only into the session's job, so
/// neither this replica nor the built-in agent that asked ever holds it.
///
/// # Errors
/// Why the value was not typed, in words for the agent.
pub(crate) async fn fill_secret(
  state: &AppState,
  (org, project, id): (Uuid, Uuid, Uuid),
  name: &str,
  host: &str,
) -> Result<(), String> {
  let request = Uuid::now_v7();
  let mut events = state.hub.subscribe();
  let asked = async {
    let mut tx = state.db.begin().await?;
    let live = sqlx::query_scalar!(
      r#"SELECT status = 'active' AS "live!" FROM browser_sessions WHERE id = $1 AND project_id = $2"#,
      id,
      project
    )
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or(false);
    if live {
      publish(
        &mut *tx,
        org,
        Some(project),
        EventKind::SessionUpdated,
        json!({ "sessionId": id, "fillSecret": { "request": request, "name": name, "host": host } }),
      )
      .await?;
      tx.commit().await?;
    }
    Ok::<_, sqlx::Error>(live)
  }
  .await
  .map_err(|error| error.to_string())?;
  if !asked {
    return Err("the browser session is not live".to_owned());
  }
  let deadline = tokio::time::Instant::now() + SAVE_STATE_WAIT;
  loop {
    tokio::select! {
      event = events.recv() => match event {
        Ok(event) if names(&event, id) && event.data["secretFilled"]["request"] == json!(request) => {
          return match event.data["secretFilled"]["error"].as_str() {
            Some(error) => Err(error.to_owned()),
            None => Ok(()),
          };
        },
        Ok(event) if names(&event, id) && event.data["status"].as_str().is_some_and(|s| s != "active") => {
          return Err("the browser session ended".to_owned());
        },
        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {},
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return Err("the server is stopping".to_owned()),
      },
      () = tokio::time::sleep_until(deadline) => {
        return Err("the session's runner did not answer in time".to_owned());
      },
    }
  }
}

// ── an agent asking for a person ──

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AskInput {
  /// What the person is to do, shown on the session's page.
  pub instructions: String,
}

/// Where a request for a person stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PersonAnswer {
  /// Nobody answered yet.
  Pending,
  /// The person did what was asked.
  Done,
  /// The person could not, or would not.
  GaveUp,
  /// The session ended first.
  Ended,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonRequest {
  pub id: Uuid,
  pub instructions: String,
  pub answer: PersonAnswer,
  /// Who answered.
  pub answered_by: Option<String>,
  /// The session's page in the web app, for the person.
  pub live_url: String,
}

fn live_url(state: &AppState, access: &ProjectAccess, id: Uuid) -> String {
  state
    .config
    .public_url
    .join(&format!("{}/{}/sessions/{id}", access.slug, access.project_slug))
    .map_or_default(String::from)
}

/// Ask for a person.
///
/// Asks for a person to do something in the browser (a sign-in with a
/// one-time code, a CAPTCHA): the instructions show on the session's page
/// with Done and Give up until someone answers or the session ends. A new
/// request replaces one still open.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = AskInput,
  responses((status = 201, body = PersonRequest), (status = 409)))]
async fn ask_for_a_person(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<AskInput>,
) -> ApiResult<(StatusCode, Json<PersonRequest>)> {
  let (_, _, id) = path;
  let session = drivable(&state, &access, id).await?;
  if !session.status.open() {
    return Err(ended(&session));
  }
  let instructions = crate::api::types::non_empty("instructions", &input.instructions, MAX_INSTRUCTIONS)?;
  let by = actor_name(&state, &access).await?;
  let request = HumanRequest {
    id: Uuid::now_v7(),
    instructions: instructions.clone(),
    requested_at: Utc::now(),
    requested_by: by.clone(),
  };
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE browser_sessions SET human_request = $2 WHERE id = $1",
    id,
    serde_json::to_value(&request).map_err(anyhow::Error::from)?,
  )
  .execute(&mut *tx)
  .await?;
  timeline(
    &mut *tx,
    id,
    "person_asked",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "request": request.id, "instructions": instructions }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "humanRequest": request.id }),
  )
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(PersonRequest {
      id: request.id,
      instructions,
      answer: PersonAnswer::Pending,
      answered_by: None,
      live_url: live_url(&state, &access, id),
    }),
  ))
}

async fn person_request(state: &AppState, access: &ProjectAccess, id: Uuid, request: Uuid) -> ApiResult<PersonRequest> {
  let session = load(state, access, id).await?;
  let asked = sqlx::query_scalar!(
    r#"SELECT data->>'instructions' AS "instructions!" FROM browser_session_events
       WHERE session_id = $1 AND kind = 'person_asked' AND data->>'request' = $2"#,
    id,
    request.to_string(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("request"))?;
  let answered = sqlx::query!(
    r#"SELECT data->>'answer' AS "answer!", actor_name FROM browser_session_events
       WHERE session_id = $1 AND kind = 'person_answered' AND data->>'request' = $2"#,
    id,
    request.to_string(),
  )
  .fetch_optional(&state.db)
  .await?;
  let (answer, answered_by) = match answered {
    Some(row) => (
      if row.answer == "done" {
        PersonAnswer::Done
      } else {
        PersonAnswer::GaveUp
      },
      row.actor_name,
    ),
    None if !session.status.open() => (PersonAnswer::Ended, None),
    None => (PersonAnswer::Pending, None),
  };
  Ok(PersonRequest {
    id: request,
    instructions: asked,
    answer,
    answered_by,
    live_url: live_url(state, access, id),
  })
}

/// Get a request for a person.
///
/// A request for a person; with `waitSeconds`, held until someone answers
/// it or the session ends.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human/{request}", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("request" = Uuid, Path), Wait),
  responses((status = 200, body = PersonRequest)))]
async fn person_asked(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<PersonRequest>> {
  let (_, _, id, request) = path;
  let answer = wait::until(
    &state,
    access.org_id,
    &wait,
    || person_request(&state, &access, id, request),
    |request| request.answer != PersonAnswer::Pending,
    |event, _| names(event, id),
  )
  .await?;
  Ok(Json(answer))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnswerInput {
  /// `done` or `gave_up`.
  pub answer: PersonAnswer,
}

/// Answer a request for a person.
///
/// Answers an agent's request for a person: Done, or Give up.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human/{request}/answer", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("request" = Uuid, Path)),
  request_body = AnswerInput, responses((status = 200, body = PersonRequest), (status = 409)))]
async fn answer_person(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Json(input): Json<AnswerInput>,
) -> ApiResult<Json<PersonRequest>> {
  let (_, _, id, request) = path;
  drivable(&state, &access, id).await?;
  let answer = match input.answer {
    PersonAnswer::Done => "done",
    PersonAnswer::GaveUp => "gave_up",
    PersonAnswer::Pending | PersonAnswer::Ended => {
      return Err(ApiError::invalid("answer", "answer done or gave_up"));
    },
  };
  let by = actor_name(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  let cleared = sqlx::query_scalar!(
    "UPDATE browser_sessions SET human_request = NULL
     WHERE id = $1 AND human_request->>'id' = $2 AND status = ANY($3) RETURNING id",
    id,
    request.to_string(),
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if cleared.is_none() {
    return Err(ApiError::Conflict(
      "that request was answered already, or the session ended".to_owned(),
    ));
  }
  timeline(
    &mut *tx,
    id,
    "person_answered",
    Some((access.actor.user_id(), by.as_deref())),
    json!({ "request": request, "answer": answer }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "humanAnswer": request }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(person_request(&state, &access, id, request).await?))
}

pub(crate) fn names(event: &crate::events::Event, id: Uuid) -> bool {
  event.kind == EventKind::SessionUpdated && event.data["sessionId"].as_str() == Some(id.to_string().as_str())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sessions_read_in_one_vocabulary() {
    assert_eq!(SessionStatus::of("active", None), SessionStatus::Live);
    assert_eq!(SessionStatus::of("finished", Some("idle")), SessionStatus::Ended);
    assert_eq!(SessionStatus::of("failed", Some("no_runner")), SessionStatus::NoRunner);
    assert_eq!(SessionStatus::of("failed", Some("runner_lost")), SessionStatus::Failed);
    assert_eq!(
      SessionStatus::of("cancelled", Some("cancelled")),
      SessionStatus::Cancelled
    );
  }

  #[test]
  fn labels_are_checked() {
    let labels = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
      pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    };
    assert_eq!(
      validate_labels(&labels(&[("ci_run", "1234")])).unwrap(),
      json!({ "ci_run": "1234" })
    );
    assert!(validate_labels(&labels(&[("has space", "x")])).is_err());
    let many: BTreeMap<String, String> = (0..17).map(|n| (format!("k{n}"), "v".to_owned())).collect();
    assert!(validate_labels(&many).is_err());
    assert_eq!(
      serde_json::Value::Object(labels_of(&["ci_run=1234".to_owned(), "branch = main".to_owned()], "label").unwrap()),
      json!({ "ci_run": "1234", "branch": "main" })
    );
    assert!(labels_of(&["nothing".to_owned()], "label").is_err());
  }

  #[test]
  fn connect_urls_go_through_the_web_app() {
    let id = Uuid::nil();
    let public: url::Url = "https://app.example.com/".parse().unwrap();
    let place = ("acme", "storefront");
    let cdp = connect_url(&public, None, place, id, SessionKind::Cdp, "fcb_abc").unwrap();
    assert_eq!(
      cdp,
      format!("wss://app.example.com/sockets/sessions/acme/storefront/{id}/cdp?token=fcb_abc")
    );
    let mcp = connect_url(&public, None, place, id, SessionKind::Mcp, "fcb_abc").unwrap();
    assert_eq!(
      mcp,
      format!("https://app.example.com/api/v1/orgs/acme/projects/storefront/sessions/{id}/mcp?token=fcb_abc")
    );
    let local: url::Url = "http://localhost:3000".parse().unwrap();
    assert!(
      connect_url(&local, None, place, id, SessionKind::Cdp, "t")
        .unwrap()
        .starts_with("ws://localhost:3000/")
    );
  }

  #[test]
  fn connect_urls_name_the_session_gateway_when_there_is_one() {
    let id = Uuid::nil();
    let public: url::Url = "https://app.example.com/".parse().unwrap();
    let gateway: url::Url = "https://sessions.example.com/".parse().unwrap();
    let place = ("acme", "storefront");
    assert_eq!(
      connect_url(&public, Some(&gateway), place, id, SessionKind::Cdp, "fcb_abc").unwrap(),
      format!("wss://sessions.example.com/api/v1/orgs/acme/projects/storefront/sessions/{id}/cdp?token=fcb_abc")
    );
    assert_eq!(
      connect_url(&public, Some(&gateway), place, id, SessionKind::Mcp, "fcb_abc").unwrap(),
      format!("https://sessions.example.com/api/v1/orgs/acme/projects/storefront/sessions/{id}/mcp?token=fcb_abc")
    );
  }

  #[test]
  fn emulation_inputs_are_validated() {
    assert_eq!(validate_locale(None).unwrap(), None);
    assert_eq!(validate_locale(Some("  ")).unwrap(), None);
    assert_eq!(validate_locale(Some("en-GB")).unwrap().as_deref(), Some("en-GB"));
    assert!(validate_locale(Some("en_GB")).is_err());
    assert!(validate_locale(Some("en-GB;evil")).is_err());

    let valid_geo = Geolocation {
      latitude: 52.52,
      longitude: 13.405,
      accuracy: Some(25.0),
    };
    assert_eq!(validate_geolocation(Some(valid_geo)).unwrap(), Some(valid_geo));
    assert!(
      validate_geolocation(Some(Geolocation {
        latitude: 91.0,
        longitude: 0.0,
        accuracy: None
      }))
      .is_err()
    );
    assert!(
      validate_geolocation(Some(Geolocation {
        latitude: 0.0,
        longitude: -181.0,
        accuracy: None
      }))
      .is_err()
    );
    assert!(
      validate_geolocation(Some(Geolocation {
        latitude: 0.0,
        longitude: 0.0,
        accuracy: Some(2_000_000.0)
      }))
      .is_err()
    );
    assert!(
      validate_geolocation(Some(Geolocation {
        latitude: f64::NAN,
        longitude: 0.0,
        accuracy: None
      }))
      .is_err()
    );
  }

  #[test]
  fn command_timeline_url_strips_secrets_and_query_params() {
    assert_eq!(
      sanitize_timeline_url("https://user:pass@example.com/checkout?token=secret#frag"),
      "https://example.com/checkout"
    );
    assert_eq!(
      sanitize_timeline_url("https://example.com/items"),
      "https://example.com/items"
    );
  }

  #[test]
  fn emulation_device_resolution_populates_defaults_and_respects_overrides() {
    let mut patch = ferricheck_core::recording::SetEmulation {
      device: Some("iPhone 15".into()),
      ..Default::default()
    };
    resolve_emulation_device(BrowserName::Chromium, &mut patch).unwrap();
    assert!(patch.viewport.is_some());
    assert!(patch.screen.is_some());
    assert!(patch.user_agent.as_deref().is_some_and(|ua| ua.contains("iPhone")));

    // Explicit viewport override is preserved.
    let custom_vp = Viewport {
      width: 500,
      height: 900,
    };
    let mut overridden = ferricheck_core::recording::SetEmulation {
      device: Some("iPhone 15".into()),
      viewport: Some(custom_vp),
      ..Default::default()
    };
    resolve_emulation_device(BrowserName::Chromium, &mut overridden).unwrap();
    assert_eq!(overridden.viewport, Some(custom_vp));

    // Firefox rejects mobile devices.
    let mut firefox_mobile = ferricheck_core::recording::SetEmulation {
      device: Some("iPhone 15".into()),
      ..Default::default()
    };
    assert!(resolve_emulation_device(BrowserName::Firefox, &mut firefox_mobile).is_err());

    // Unknown device is rejected.
    let mut unknown = ferricheck_core::recording::SetEmulation {
      device: Some("NoSuchDevice 999".into()),
      ..Default::default()
    };
    assert!(resolve_emulation_device(BrowserName::Chromium, &mut unknown).is_err());
  }

  #[test]
  fn session_command_input_deserializes_all_variants() {
    let nav: SessionCommandInput =
      serde_json::from_value(json!({ "type": "navigate", "url": "https://example.com" })).unwrap();
    assert!(matches!(nav, SessionCommandInput::Navigate { .. }));
    let back: SessionCommandInput = serde_json::from_value(json!({ "type": "go_back" })).unwrap();
    assert!(matches!(back, SessionCommandInput::GoBack));
    let emu: SessionCommandInput = serde_json::from_value(json!({
      "type": "set_emulation",
      "colorScheme": "dark",
      "viewport": { "width": 393, "height": 852 }
    }))
    .unwrap();
    assert!(matches!(emu, SessionCommandInput::SetEmulation(_)));
    let close: SessionCommandInput = serde_json::from_value(json!({
      "type": "close_page",
      "page": "tab-2"
    }))
    .unwrap();
    assert!(matches!(close, SessionCommandInput::ClosePage { ref page } if page == "tab-2"));
  }

  #[test]
  fn command_blocked_by_driver_only_allows_human_driver_or_human_admin() {
    let driver_id = Uuid::now_v7();
    let other_id = Uuid::now_v7();
    let driver = Driver {
      user_id: driver_id,
      name: "Alice".to_owned(),
      since: Utc::now(),
    };

    let human_driver = Actor::User {
      user_id: driver_id,
      session_id: Uuid::now_v7(),
      is_staff: false,
      method: crate::auth::SessionMethod::Password,
      sso_org: None,
      second_factor: false,
    };
    assert!(
      !command_blocked_by_driver(&human_driver, ProjectRole::Member, &driver),
      "human driver must be allowed"
    );

    let human_admin = Actor::User {
      user_id: other_id,
      session_id: Uuid::now_v7(),
      is_staff: false,
      method: crate::auth::SessionMethod::Password,
      sso_org: None,
      second_factor: false,
    };
    assert!(
      !command_blocked_by_driver(&human_admin, ProjectRole::Admin, &driver),
      "human project admin must be allowed to override"
    );
    assert!(
      command_blocked_by_driver(&human_admin, ProjectRole::Member, &driver),
      "another non-admin human must be blocked"
    );

    let oauth_agent_same_user = Actor::Agent {
      grant_id: Uuid::now_v7(),
      user_id: driver_id,
      scopes: crate::scopes::Scopes::EVERYTHING,
      client_id: "client".to_owned(),
      client: "Claude".to_owned(),
      sso_org: None,
      second_factor: false,
    };
    assert!(
      command_blocked_by_driver(&oauth_agent_same_user, ProjectRole::Admin, &driver),
      "OAuth Actor::Agent with same user_id and admin role must be blocked while human drives"
    );

    let admin_api_key = Actor::ApiKey {
      key_id: Uuid::now_v7(),
      org_id: Uuid::now_v7(),
      role: ferricheck_core::Role::Admin,
      scopes: crate::scopes::Scopes::EVERYTHING,
      reach: crate::access::Reach::Every(ProjectRole::Admin),
      custom: crate::access::Custom::NONE,
      federation: None,
      agent_run: None,
    };
    assert!(
      command_blocked_by_driver(&admin_api_key, ProjectRole::Admin, &driver),
      "admin Actor::ApiKey must be blocked while human drives"
    );
  }

  #[test]
  fn session_input_deserializes_and_validates_navigation_policy_and_webmcp() {
    let loc = Uuid::now_v7();
    let input: SessionInput = serde_json::from_value(json!({
      "locationId": loc,
      "kind": "mcp",
      "navigationPolicy": {
        "allowHosts": ["  app.example.com ", ""],
        "denyHosts": ["169.254.169.254"],
        "blockPrivateNetworks": true
      },
      "enableWebmcp": true
    }))
    .unwrap();
    assert!(input.enable_webmcp);
    let raw_policy = input.navigation_policy.as_ref().expect("navigation_policy present");
    let validated = crate::api::agent_runs::validate_navigation_policy(raw_policy).unwrap();
    assert_eq!(validated.allow_hosts, vec!["app.example.com"]);
    assert_eq!(validated.deny_hosts, vec!["169.254.169.254"]);
    assert!(validated.block_private_networks);

    let bad = SessionNavigationPolicy {
      allow_hosts: vec!["bad host with spaces".to_owned()],
      deny_hosts: Vec::new(),
      block_private_networks: false,
    };
    assert!(crate::api::agent_runs::validate_navigation_policy(&bad).is_err());

    let default_input: SessionInput = serde_json::from_value(json!({ "locationId": loc })).unwrap();
    assert!(!default_input.enable_webmcp);
    assert!(default_input.navigation_policy.is_none());
  }
}
