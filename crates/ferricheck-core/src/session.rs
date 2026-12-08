//! Sessions: a browser kept alive on a runner for someone elsewhere to
//! drive, through the endpoint its [`SessionKind`] names.
//!
//! The runner holds one WebSocket open to the control plane per session
//! (`/runner/v1/sessions/{job}/socket`). Beside the live view of
//! `crate::recording` it carries byte streams through `crate::mux`, one
//! for each client connected to the session's endpoint: a CDP WebSocket's
//! messages as they are, or one MCP request and its answer. Text messages
//! are JSON: a [`crate::mux::Control`], or else a recorder message. A
//! binary message starts with a tag byte: [`FRAME_TAG`] before a screencast
//! frame, [`crate::mux::DATA_TAG`] before a stream's data.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::check::{ColorScheme, Geolocation, Header, Viewport};
use crate::model::SessionKind;
#[cfg(test)]
use crate::mux::encode_data;
use crate::mux::{DataKind, decode_data};

/// What the runner needs to open a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionTask {
  pub session_id: Uuid,
  pub kind: SessionKind,
  /// The page the browser opens on.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Run ferridriver's recorder on the page and report its spec; only a
  /// `ferridriver` session records.
  #[serde(default)]
  pub recorder: bool,
  /// The test's title in a recorded spec.
  #[serde(default)]
  pub title: String,
  /// How a recorded spec is written: the steps alone, or a test file. A
  /// control plane from before plain scripts asks for a test file.
  #[serde(default)]
  pub style: crate::ScriptStyle,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// The emulated device's user agent, when a device was chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  /// The emulated device's screen, when a device was chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub screen: Option<DeviceScreen>,
  /// Emulated `prefers-color-scheme`, when chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<ColorScheme>,
  /// Emulated BCP-47 locale (e.g. `en-GB`), when chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  /// Emulated IANA time zone (e.g. `Europe/Berlin`), when chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone: Option<String>,
  /// Emulated geolocation, when chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<Geolocation>,
  /// The longest the session may run.
  pub max_seconds: u32,
  /// The longest it may be extended to while it runs, the plan's longest
  /// session.
  #[serde(default)]
  pub extendable_to: u32,
  /// How long it may go with no client connected and nothing sent to it.
  pub idle_seconds: u32,
  /// What to keep for the session's replay; `None` keeps nothing.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub replay: Option<ReplayLimits>,
  /// A storage state (`{ cookies, origins }`) the browser starts from. Its
  /// values are redacted from everything the runner reports.
  #[cfg_attr(feature = "openapi", schema(value_type = Option<Object>))]
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub storage_state: Option<serde_json::Value>,
  /// The job's values the built-in agent may have the runner type into a
  /// page, by name. Each is redacted from everything the session reports,
  /// its MCP answers included.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub fill: Vec<String>,
  /// Where the session's socket is served, when a session gateway carries
  /// session traffic; the control plane the runner claims from otherwise.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub socket_url: Option<String>,
  /// The customer's proxy every connection of the browser leaves through.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<SessionProxy>,
  /// Read the browser's storage state when the session ends and report it,
  /// for the profile it writes back to.
  #[serde(default)]
  pub save_profile: bool,
  /// The engine the browser is. Chromium is served over the `DevTools`
  /// Protocol; Firefox and `WebKit` are launched by what drives them,
  /// ferridriver's MCP server or its session host.
  #[serde(default)]
  pub browser: crate::BrowserName,
  /// Extra HTTP headers added to every request the session's browser makes
  /// (e.g. authorized WAF/firewall allowlist headers). Values may reference
  /// project variables or secrets as `{{NAME}}`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_headers: Vec<Header>,
  /// Which live-view display transport the session requests (`auto`, `wayland`,
  /// or `screencast`). Defaults to `auto` when omitted by older control planes.
  #[serde(default)]
  pub display: SessionDisplay,
  /// Optional browser navigation egress policy enforced by `ferridriver mcp`
  /// (`[mcp.browser.policy]`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<SessionNavigationPolicy>,
  /// Whether Chromium launches with `--enable-features=WebMCP` so page-registered
  /// `WebMCP` tools can be discovered and invoked.
  #[serde(default)]
  pub enable_webmcp: bool,
}

/// Optional browser navigation egress policy enforced by `ferridriver mcp`
/// (`[mcp.browser.policy]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionNavigationPolicy {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allow_hosts: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub deny_hosts: Vec<String>,
  #[serde(default)]
  pub block_private_networks: bool,
}

/// Which live-view display transport a browser session asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SessionDisplay {
  #[default]
  Auto,
  Wayland,
  Screencast,
}

impl SessionDisplay {
  pub const ALL: &'static [Self] = &[Self::Auto, Self::Wayland, Self::Screencast];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Auto => "auto",
      Self::Wayland => "wayland",
      Self::Screencast => "screencast",
    }
  }
}

impl std::str::FromStr for SessionDisplay {
  type Err = crate::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "auto" => Ok(Self::Auto),
      "wayland" => Ok(Self::Wayland),
      "screencast" => Ok(Self::Screencast),
      _ => Err(crate::model::UnknownVariant {
        kind: "SessionDisplay",
        value: s.to_owned(),
      }),
    }
  }
}

impl std::fmt::Display for SessionDisplay {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// The display transport actively carrying a session's live view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ActiveDisplay {
  Wayland,
  Screencast,
}

impl ActiveDisplay {
  pub const ALL: &'static [Self] = &[Self::Wayland, Self::Screencast];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Wayland => "wayland",
      Self::Screencast => "screencast",
    }
  }
}

impl std::str::FromStr for ActiveDisplay {
  type Err = crate::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "wayland" => Ok(Self::Wayland),
      "screencast" => Ok(Self::Screencast),
      _ => Err(crate::model::UnknownVariant {
        kind: "ActiveDisplay",
        value: s.to_owned(),
      }),
    }
  }
}

impl std::fmt::Display for ActiveDisplay {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Most extra HTTP headers a browser session may carry.
pub const MAX_EXTRA_HEADERS: usize = 32;
/// Longest HTTP header name accepted in a session's `extra_headers`.
pub const MAX_EXTRA_HEADER_NAME: usize = 256;
/// Longest HTTP header value accepted in a session's `extra_headers`.
pub const MAX_EXTRA_HEADER_VALUE: usize = 4096;

/// Validates and normalizes `extra_headers` for a browser session: at most
/// [`MAX_EXTRA_HEADERS`] entries, each with a non-empty RFC 7230 token name
/// and a value free of ASCII control characters (including `\r` and `\n`).
pub fn validate_extra_headers(headers: &[Header]) -> Result<Vec<Header>, String> {
  if headers.len() > MAX_EXTRA_HEADERS {
    return Err(format!("a session takes at most {MAX_EXTRA_HEADERS} extra headers"));
  }
  let mut checked = Vec::with_capacity(headers.len());
  for header in headers {
    let name = header.name.trim();
    if name.is_empty() || name.len() > MAX_EXTRA_HEADER_NAME || !crate::check::is_token(name) {
      return Err(format!("{:?} is not a valid HTTP header name", header.name));
    }
    if header.value.len() > MAX_EXTRA_HEADER_VALUE {
      return Err(format!(
        "the header {name} value is longer than {MAX_EXTRA_HEADER_VALUE} bytes"
      ));
    }
    if header.value.bytes().any(|byte| byte.is_ascii_control()) {
      return Err(format!("the header {name} value cannot contain control characters"));
    }
    checked.push(Header {
      name: name.to_owned(),
      value: header.value.clone(),
    });
  }
  Ok(checked)
}

/// Variable and secret names referenced via `{{NAME}}` in `headers`.
#[must_use]
pub fn extra_header_references(headers: &[Header]) -> std::collections::BTreeSet<String> {
  let mut names = std::collections::BTreeSet::new();
  for header in headers {
    crate::check::collect_placeholders(&header.value, &mut names);
  }
  names
}

impl SessionTask {
  /// Variable and secret names referenced via `{{NAME}}` in `extra_headers`.
  #[must_use]
  pub fn extra_header_references(&self) -> std::collections::BTreeSet<String> {
    extra_header_references(&self.extra_headers)
  }
}

/// How a proxy is spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
  /// HTTP `CONNECT`.
  Http,
  /// SOCKS5, names resolved by the proxy.
  Socks5,
}

impl ProxyScheme {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Http => "http",
      Self::Socks5 => "socks5",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    match text {
      "http" => Some(Self::Http),
      "socks5" => Some(Self::Socks5),
      _ => None,
    }
  }
}

/// A session's outbound proxy, as the runner dials it. The credentials
/// travel as one of the job's secret values, named here, so the runner
/// redacts them like any other secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionProxy {
  pub scheme: ProxyScheme,
  pub host: String,
  pub port: u16,
  /// The job value holding `user:password`, when the proxy asks for them.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub credentials: Option<String>,
}

/// What a device's screen is beside its size: how many device pixels a CSS
/// pixel takes, whether pages lay out as on a phone (they read their
/// `<meta name="viewport">`), and whether it is touched rather than
/// clicked.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeviceScreen {
  pub scale_factor: f64,
  pub mobile: bool,
  pub touch: bool,
}

/// What a session's replay may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReplayLimits {
  /// The most its frames may take, the plan's video limit.
  pub max_bytes: u64,
  /// The least time between two frames kept, unless input came between.
  pub frame_interval_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SessionEnd {
  /// Someone ended it: the person recording stopped, or a client released
  /// it.
  Stopped,
  /// It reached its maximum length.
  TimeLimit,
  /// Nobody used it for its idle timeout.
  Idle,
  /// The browser could not be started or the page not opened.
  Error,
  Cancelled,
  /// The runner stopped calling in.
  RunnerLost,
  /// No runner at the location took it in time.
  NoRunner,
}

impl SessionEnd {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Stopped => "stopped",
      Self::TimeLimit => "time_limit",
      Self::Idle => "idle",
      Self::Error => "error",
      Self::Cancelled => "cancelled",
      Self::RunnerLost => "runner_lost",
      Self::NoRunner => "no_runner",
    }
  }

  /// Whether a recording kept its spec: it ran and ended on its own terms.
  #[must_use]
  pub const fn keeps_spec(self) -> bool {
    matches!(self, Self::Stopped | Self::TimeLimit | Self::Idle)
  }
}

/// How a session ended, as the runner reports it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOutcome {
  pub end: SessionEnd,
  /// The recorded test, for a session that recorded.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub spec: Option<String>,
  /// ferridriver's recorded actions, in order.
  #[serde(default)]
  pub actions: Vec<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// What the replay kept, uploaded through the job's artifact routes.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub evidence: Option<SessionEvidence>,
  /// The values typed into secret fields while recording, which the spec
  /// reads from `process.env` instead. Only this report carries them.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub secrets: Vec<RecordedSecret>,
  /// The browser's storage state at the end, for a session that writes its
  /// profile back.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub profile_state: Option<serde_json::Value>,
  /// Why the state could not be read, when it could not.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub profile_error: Option<String>,
}

/// A value typed into a secret field while recording, and the name the
/// spec reads it by.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedSecret {
  pub name: String,
  pub value: String,
}

impl std::fmt::Debug for RecordedSecret {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RecordedSecret")
      .field("name", &self.name)
      .field("value", &"<secret>")
      .finish()
  }
}

/// A session's replay as kept: the artifacts and what they hold.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionEvidence {
  pub artifacts: Vec<crate::protocol::Artifact>,
  pub frames: u32,
  /// Frames stopped at the size limit before the session ended.
  #[serde(default)]
  pub truncated: bool,
  pub pages: u32,
  pub console: u32,
  pub requests: u32,
  pub duration_ms: u64,
  /// The first frame each segment of the frames holds, segment `i` being
  /// the artifact [`replay_segment`]`(i)`; empty for a replay kept as one
  /// [`REPLAY_FRAMES`].
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub segments: Vec<u32>,
}

impl SessionEvidence {
  /// The artifact holding frame `n`.
  #[must_use]
  pub fn frames_artifact(&self, n: u32) -> String {
    match self.segments.partition_point(|first| *first <= n).checked_sub(1) {
      Some(segment) => replay_segment(u32::try_from(segment).unwrap_or(u32::MAX)),
      None if self.segments.is_empty() => REPLAY_FRAMES.to_owned(),
      None => replay_segment(0),
    }
  }
}

/// The artifact a replay kept before its frames went up in segments held
/// its frames in, one stored JPEG entry each.
pub const REPLAY_FRAMES: &str = "replay.zip";

/// The artifact holding segment `n` of a replay's frames: a stored zip of
/// the frames from the one [`SessionEvidence::segments`] names on, each
/// entry named by [`frame_entry`]. The runner uploads a segment once it
/// fills or a checkpoint closes it, so a runner that dies loses only the
/// frames since.
#[must_use]
pub fn replay_segment(n: u32) -> String {
  format!("replay-{n:04}.zip")
}

/// The segment a name of [`replay_segment`]'s is, if it is one.
#[must_use]
pub fn segment_of(name: &str) -> Option<u32> {
  let digits = name.strip_prefix("replay-")?.strip_suffix(".zip")?;
  if digits.len() < 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  let n = digits.parse().ok()?;
  (replay_segment(n) == name).then_some(n)
}

/// The content type [`REPLAY_FRAMES`] is uploaded as, which holds it to the
/// plan's video limit.
pub const REPLAY_CONTENT_TYPE: &str = "application/vnd.ferricheck.replay+zip";

/// The entry in [`REPLAY_FRAMES`] holding frame `n`.
#[must_use]
pub fn frame_entry(n: u32) -> String {
  format!("frames/{n:06}.jpg")
}
/// The artifact holding a replay's index, pages, console and network. The
/// runner uploads it at every checkpoint while the session runs, naming
/// only frames already up, and once more at the end.
pub const EVIDENCE_LOG: &str = "evidence.json.gz";

/// What [`EVIDENCE_LOG`] holds. Times are milliseconds from `started_at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct EvidenceLog {
  pub started_at: chrono::DateTime<chrono::Utc>,
  /// How long the session had run when it was written.
  #[serde(default)]
  pub duration_ms: u64,
  #[serde(default)]
  pub frames: Vec<crate::detail::Frame>,
  /// Frames stopped at the size limit.
  #[serde(default)]
  pub truncated: bool,
  #[serde(default)]
  pub pages: Vec<PageEvent>,
  #[serde(default)]
  pub console: Vec<crate::detail::ConsoleEntry>,
  #[serde(default)]
  pub network: Vec<crate::detail::NetworkEntry>,
}

/// A page opened, navigated or closed during a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageEvent {
  pub at_ms: u32,
  pub kind: PageEventKind,
  /// The tab, numbered in the order the session opened them.
  pub page: u32,
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PageEventKind {
  Opened,
  Navigated,
  Closed,
}

/// The storage state a runner read out of a session's browser for the
/// request the control plane named, or why it could not.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedState {
  pub request: Uuid,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub state: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// Whether the runner typed a value into the page for the request the
/// control plane named, and if not why. It never carries the value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilledSecret {
  pub request: Uuid,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// The first byte of a binary message holding a screencast frame; a
/// stream's data carries [`crate::mux::DATA_TAG`].
pub const FRAME_TAG: u8 = 0;

/// Streams one session carries at once.
pub const MAX_STREAMS: usize = 64;
/// The largest message a stream carries: a CDP screenshot of a long page
/// is the largest thing a client asks for.
pub const MAX_STREAM_MESSAGE: usize = 32 * 1024 * 1024;

/// The headers an MCP request carries to the session's MCP server, and its
/// answer back; anything else, credentials above all, stays on its side.
pub const MCP_REQUEST_HEADERS: &[&str] = &[
  "content-type",
  "accept",
  "mcp-session-id",
  "mcp-protocol-version",
  "last-event-id",
];
pub const MCP_RESPONSE_HEADERS: &[&str] = &["content-type", "mcp-session-id", "cache-control"];

/// A screencast frame (`crate::recording::encode_frame`'s message) as the
/// runner's socket carries it.
#[must_use]
pub fn encode_tagged_frame(viewport: Viewport, jpeg: &[u8]) -> Vec<u8> {
  let mut message = Vec::with_capacity(1 + crate::recording::FRAME_HEADER + jpeg.len());
  message.push(FRAME_TAG);
  message.extend_from_slice(&viewport.width.to_be_bytes());
  message.extend_from_slice(&viewport.height.to_be_bytes());
  message.extend_from_slice(jpeg);
  message
}

/// What a binary message on the runner's socket holds.
#[derive(Debug, PartialEq, Eq)]
pub enum Binary<'a> {
  /// A frame without its tag: what a viewer is sent.
  Frame(&'a [u8]),
  Data {
    stream: u32,
    kind: DataKind,
    payload: &'a [u8],
  },
}

/// Reads a binary message, or `None` for one with an unknown tag or too
/// short for its header.
#[must_use]
pub fn decode_binary(message: &[u8]) -> Option<Binary<'_>> {
  if let Some(rest) = message.strip_prefix(&[FRAME_TAG]) {
    return Some(Binary::Frame(rest));
  }
  let (stream, kind, payload) = decode_data(message)?;
  Some(Binary::Data { stream, kind, payload })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_frame_is_found_in_its_segment() {
    let evidence = SessionEvidence {
      segments: vec![0, 40, 95],
      ..SessionEvidence::default()
    };
    assert_eq!(evidence.frames_artifact(0), "replay-0000.zip");
    assert_eq!(evidence.frames_artifact(39), "replay-0000.zip");
    assert_eq!(evidence.frames_artifact(40), "replay-0001.zip");
    assert_eq!(evidence.frames_artifact(200), "replay-0002.zip");
    assert_eq!(SessionEvidence::default().frames_artifact(3), REPLAY_FRAMES);
    assert_eq!(segment_of("replay-0002.zip"), Some(2));
    assert_eq!(segment_of(&replay_segment(12_345)), Some(12_345));
    for name in [
      "replay.zip",
      "replay-2.zip",
      "replay-00002.zip",
      "replay-+002.zip",
      "evidence.json.gz",
    ] {
      assert_eq!(segment_of(name), None, "{name}");
    }
  }

  #[test]
  fn binary_messages_carry_their_tag() {
    let frame = encode_tagged_frame(
      Viewport {
        width: 800,
        height: 600,
      },
      b"\xff\xd8jpeg",
    );
    let Some(Binary::Frame(untagged)) = decode_binary(&frame) else {
      panic!("a frame");
    };
    let (viewport, jpeg) = crate::recording::decode_frame(untagged).unwrap();
    assert_eq!((viewport.width, viewport.height), (800, 600));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
    let data = encode_data(7, DataKind::Text, br#"{"id":1}"#);
    assert_eq!(
      decode_binary(&data),
      Some(Binary::Data {
        stream: 7,
        kind: DataKind::Text,
        payload: br#"{"id":1}"#
      })
    );
    assert_eq!(
      decode_binary(&[crate::mux::DATA_TAG, 0, 0]),
      None,
      "too short for its header"
    );
    assert_eq!(decode_binary(&[9, 1, 2]), None, "an unknown tag");
  }

  #[test]
  fn extra_headers_validate_and_extract_placeholders() {
    let valid = vec![
      Header {
        name: " X-WAF-Bypass ".into(),
        value: "Bearer {{WAF_TOKEN}}".into(),
      },
      Header {
        name: "CF-Access-Client-Id".into(),
        value: "{{CF_CLIENT_ID}}".into(),
      },
    ];
    let normalized = validate_extra_headers(&valid).unwrap();
    assert_eq!(normalized[0].name, "X-WAF-Bypass");
    assert_eq!(normalized[0].value, "Bearer {{WAF_TOKEN}}");
    let refs: Vec<String> = extra_header_references(&normalized).into_iter().collect();
    assert_eq!(refs, vec!["CF_CLIENT_ID", "WAF_TOKEN"]);

    // Reject empty name, invalid token chars, CR/LF/control chars, and > MAX_EXTRA_HEADERS.
    assert!(
      validate_extra_headers(&[Header {
        name: "   ".into(),
        value: "ok".into(),
      }])
      .is_err()
    );
    assert!(
      validate_extra_headers(&[Header {
        name: "Bad Header".into(),
        value: "ok".into(),
      }])
      .is_err()
    );
    assert!(
      validate_extra_headers(&[Header {
        name: "X-Test".into(),
        value: "val\r\nInjected: 1".into(),
      }])
      .is_err()
    );
    assert!(
      validate_extra_headers(&[Header {
        name: "X-Test".into(),
        value: "val\0null".into(),
      }])
      .is_err()
    );
    let too_many: Vec<Header> = (0..=MAX_EXTRA_HEADERS)
      .map(|i| Header {
        name: format!("X-Header-{i}"),
        value: "v".into(),
      })
      .collect();
    assert!(validate_extra_headers(&too_many).is_err());
  }

  #[test]
  fn session_display_round_trips_and_defaults_to_auto() {
    assert_eq!(SessionDisplay::default(), SessionDisplay::Auto);
    for display in SessionDisplay::ALL {
      assert_eq!(display.to_string(), display.as_str());
      assert_eq!(display.as_str().parse::<SessionDisplay>().unwrap(), *display);
      let json = serde_json::to_string(display).unwrap();
      assert_eq!(serde_json::from_str::<SessionDisplay>(&json).unwrap(), *display);
    }
    assert!("invalid".parse::<SessionDisplay>().is_err());

    for active in ActiveDisplay::ALL {
      assert_eq!(active.to_string(), active.as_str());
      assert_eq!(active.as_str().parse::<ActiveDisplay>().unwrap(), *active);
      let json = serde_json::to_string(active).unwrap();
      assert_eq!(serde_json::from_str::<ActiveDisplay>(&json).unwrap(), *active);
    }
    assert!("auto".parse::<ActiveDisplay>().is_err());

    // Older control planes omit `display`, `navigationPolicy`, and `enableWebmcp`.
    let task: SessionTask = serde_json::from_value(serde_json::json!({
      "sessionId": Uuid::nil(),
      "kind": "ferridriver",
      "maxSeconds": 300,
      "idleSeconds": 60,
    }))
    .unwrap();
    assert_eq!(task.display, SessionDisplay::Auto);
    assert_eq!(task.navigation_policy, None);
    assert!(!task.enable_webmcp);

    let configured: SessionTask = serde_json::from_value(serde_json::json!({
      "sessionId": Uuid::nil(),
      "kind": "mcp",
      "maxSeconds": 300,
      "idleSeconds": 60,
      "enableWebmcp": true,
      "navigationPolicy": {
        "allowHosts": ["example.com", "*.example.com"],
        "denyHosts": ["admin.example.com"],
        "blockPrivateNetworks": true,
      },
    }))
    .unwrap();
    assert!(configured.enable_webmcp);
    assert_eq!(
      configured.navigation_policy,
      Some(SessionNavigationPolicy {
        allow_hosts: vec!["example.com".into(), "*.example.com".into()],
        deny_hosts: vec!["admin.example.com".into()],
        block_private_networks: true,
      })
    );
  }
}
