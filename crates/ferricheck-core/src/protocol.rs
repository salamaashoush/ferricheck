//! The runner protocol. A runner only ever calls out, with two kinds of
//! credential: its own bearer token, which can only claim work and send
//! heartbeats, and a token per job, minted when the job is offered, which
//! can only act on that job.
//!
//! A runner's own token is either a session token (`fcs_`) it registered
//! for with its location's key, or a runner token (`fcr_`) an admin added
//! it with:
//!
//! - `POST /runner/v1/register` with the location key (`fcl_`) and a
//!   [`RegisterRequest`], answered with a [`RegisterResponse`]. The same
//!   `instance` is the same runner; the session token expires unless a
//!   heartbeat renews it, and a heartbeat answer carries its replacement
//!   when it nears expiry.
//!
//! With the runner's own token:
//!
//! - `POST /runner/v1/claim` with [`ClaimRequest`], long-polling for
//!   [`ClaimResponse`]. The runner advertises its [`Capabilities`] and gets
//!   [`Offer`]s for jobs it can run and has a free slot for.
//! - `POST /runner/v1/heartbeat` with [`HeartbeatRequest`], long-polling for
//!   [`HeartbeatResponse`]. It renews the leases of the jobs the runner is
//!   running and answers early with any it must stop.
//! - `POST /runner/v1/goodbye` when it stops, so its silence reads as a
//!   disconnect rather than a loss.
//!
//! Both answers say whether the runner is paused (it claims nothing until
//! resumed) or draining (it claims nothing, finishes its jobs and exits).
//! A runner that was removed, or whose location was deleted, is answered
//! `410 Gone` with the reason, and stops rather than retrying.
//!
//! With an offer's job token:
//!
//! - `POST /runner/v1/jobs/{job}/ack` when the runner starts the job,
//!   answered with the [`Job`] to run. An offer not acknowledged within a
//!   few seconds goes back to the queue; `POST /runner/v1/jobs/{job}/release`
//!   hands one back at once.
//! - `POST /runner/v1/jobs/{job}/artifacts` with [`ArtifactUpload`],
//!   answered with an [`UploadTarget`]: a presigned URL to put the file to,
//!   or none, and then `PUT /runner/v1/jobs/{job}/artifacts/{name}` streams
//!   it through the control plane.
//! - `PUT /runner/v1/jobs/{job}/progress` with [`LiveStep`]s.
//! - `POST /runner/v1/jobs/{job}/report` with [`RunReport`].
//! - For a job naming a tunnel, a WebSocket at
//!   `/runner/v1/jobs/{job}/tunnel` carrying its connections (see
//!   [`crate::tunnel`]).
//! - For a [`Task::Session`] job, a WebSocket at
//!   `/runner/v1/sessions/{job}/socket` while it runs (see
//!   [`crate::session`]), and `POST /runner/v1/sessions/{job}/finish` with
//!   [`crate::session::SessionOutcome`] at the end, instead of a report.
//! - For a [`Task::Suite`] job, `GET /runner/v1/jobs/{job}/manifest` for its
//!   [`crate::suite::Manifest`] and `POST /runner/v1/jobs/{job}/blobs` with
//!   [`crate::suite::BlobRequest`] for the files the worker lacks, answered
//!   as a pack; `POST /runner/v1/jobs/{job}/events` with
//!   [`crate::suite::EventBatch`] as tests finish; and
//!   `POST /runner/v1/jobs/{job}/outcome` with [`crate::suite::UnitOutcome`]
//!   at the end, instead of a report.
//!
//! Register, claim and heartbeat requests carry the runner's protocol. A
//! runner speaking an older one than [`PROTOCOL_VERSION`] is refused with
//! `426 Upgrade Required`, naming the protocol it needs, for every job.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::assertion::AssertionResult;
use crate::capture::CaptureDirective;
use crate::check::{BrowserName, CheckConfig};
use crate::detail::{ConsoleEntry, Counts, HeartbeatMiss, HttpExchange, PageError, Ping, Step, Verdict};
use crate::model::{ErrorCause, Isolation, JobKind, Resource, RunStatus};
use crate::trace::TraceContext;

/// 2: capabilities, offers and job tokens, heartbeats. 3: registration
/// with a location key, session tokens, pause and drain in answers,
/// goodbye. 4: a run through a tunnel that had no agent for a connection
/// it tried, and failed, is reported not judged (`tunnel_offline`). 5:
/// every session kind on a served browser, with a replay, a starting state
/// and the draft's exploration, and plain scripts. The control plane
/// serves no runner older than this.
pub const PROTOCOL_VERSION: u32 = 5;

fn known_kinds<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<JobKind>, D::Error> {
  let names = Vec::<String>::deserialize(deserializer)?;
  Ok(names.iter().filter_map(|name| name.parse().ok()).collect())
}

/// The most labels a runner carries.
pub const MAX_LABELS: usize = 32;
const MAX_LABEL_LEN: usize = 64;

/// An operator's label for a runner (`gpu`, `region:eu`, `network:corp`):
/// lowercase letters and digits, and `:`, `.`, `_`, `-` or `/` after the
/// first character.
#[must_use]
pub fn valid_label(label: &str) -> bool {
  let mut chars = label.chars();
  label.len() <= MAX_LABEL_LEN
    && chars
      .next()
      .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ':' | '.' | '_' | '-' | '/'))
}

/// Whether a runner reporting `runner` is older than the control plane at
/// `current`, comparing `major.minor.patch`. A version either side cannot
/// read is never called outdated.
#[must_use]
pub fn is_outdated(runner: &str, current: &str) -> bool {
  matches!((version_parts(runner), version_parts(current)), (Some(runner), Some(current)) if runner < current)
}

/// `major.minor.patch` of a version such as `0.9.0`, `v0.9.0` or
/// `0.9.0-rc.1`; `None` when it cannot be read.
#[must_use]
pub fn version_parts(version: &str) -> Option<(u64, u64, u64)> {
  let core = version.trim().trim_start_matches('v');
  let core = core.split(['-', '+', ' ']).next()?;
  let mut numbers = core.split('.').map(str::parse::<u64>);
  Some((numbers.next()?.ok()?, numbers.next()?.ok()?, numbers.next()?.ok()?))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest {
  /// How many more jobs the runner will take now.
  pub capacity: u32,
  /// How long the control plane may hold the request open when nothing is due.
  pub wait_ms: u32,
  pub version: String,
  pub protocol: u32,
  pub capabilities: Capabilities,
}

/// What a runner can do and has room for, sent with every claim and
/// heartbeat; the control plane keeps the latest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
  /// The kinds of job it runs. Kinds this control plane no longer has
  /// (an older runner's `explore`) are left out rather than refused, so
  /// that runner still takes the work it can do.
  #[serde(deserialize_with = "known_kinds")]
  pub kinds: Vec<JobKind>,
  /// The browsers that launched when asked, with their versions.
  #[serde(default)]
  pub browsers: Vec<BrowserBuild>,
  /// Whether every browser has been asked yet; until then one missing from
  /// `browsers` may still turn up.
  #[serde(default)]
  pub browsers_probed: bool,
  /// What `ferridriver --version` printed, once the runner has asked.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ferridriver: Option<String>,
  /// `wlandr` version when `wlandr --version` advertises `profile:session` and `http`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub wlandr: Option<String>,
  /// `linux`, `macos`, `windows`.
  pub os: String,
  /// `x86_64`, `aarch64`.
  pub arch: String,
  pub slots: ResourceSlots,
  /// What the runner's operator says about it (`gpu`, `region:eu`).
  #[serde(default)]
  pub labels: Vec<String>,
  #[serde(default)]
  pub isolation: Isolation,
  /// Whether this runner has an active warm `ferridriver worker` process pool.
  #[serde(default)]
  pub worker_pool: bool,
  /// Number of pre-booted single-use standby sandboxes currently ready.
  #[serde(default)]
  pub standby_sandboxes: u32,
  /// Managed mobile emulators/simulators available on this runner.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub mobile_devices: Vec<crate::mobile::DeviceCapability>,
}

impl Capabilities {
  /// Jobs needing `resource` the runner can start now: a browser job needs
  /// a CPU slot as well.
  #[must_use]
  pub fn free(&self, resource: Resource) -> u32 {
    match resource {
      Resource::Cpu => self.slots.cpu.free,
      Resource::Browser => self.slots.browser.free.min(self.slots.cpu.free),
    }
  }
}

/// Slots per resource. Every job takes a CPU slot; a browser job takes a
/// browser slot too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResourceSlots {
  pub cpu: Slot,
  pub browser: Slot,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Slot {
  pub total: u32,
  pub free: u32,
}

/// What a job needs from the runner that takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Requirements {
  pub kind: JobKind,
  pub resource: Resource,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<BrowserName>,
  /// Every browser a job launching more than one needs, `browser` among
  /// them.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub browsers: Vec<BrowserName>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub labels: Vec<String>,
  #[serde(default)]
  pub isolation: Isolation,
}

/// A job handed to a runner, which it acknowledges with `token` when it
/// starts it.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Offer {
  pub id: Uuid,
  /// The job's own credential, good for its routes while it is offered or
  /// leased and for nothing else.
  pub token: String,
  pub requirements: Requirements,
}

impl std::fmt::Debug for Offer {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Offer")
      .field("id", &self.id)
      .field("token", &"<redacted>")
      .field("requirements", &self.requirements)
      .finish()
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRequest {
  pub version: String,
  pub protocol: u32,
  /// The jobs it is running, whose leases this renews.
  #[serde(default)]
  pub running: Vec<Uuid>,
  pub capabilities: Capabilities,
  /// How long the control plane may hold the request open when no job has
  /// to stop.
  pub wait_ms: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatResponse {
  /// Jobs to stop: cancelled, deleted, or no longer leased to this runner.
  #[serde(default)]
  pub cancelled: Vec<Uuid>,
  /// How long the renewed leases last.
  pub lease_ms: u32,
  /// An admin paused the runner: it claims nothing until resumed.
  #[serde(default)]
  pub paused: bool,
  /// An admin asked the runner to stop: it claims nothing, finishes its
  /// jobs and exits.
  #[serde(default)]
  pub drain: bool,
  /// The session token to use from now on, when the current one nears
  /// expiry.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub session: Option<Session>,
}

/// A process joining its location: sent with the location key, answered
/// with a [`RegisterResponse`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
  /// Kept in the runner's work directory, so a restart is the same runner
  /// and a fresh machine a new one.
  pub instance: Uuid,
  /// What to call the runner when it is new; its hostname when absent.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  pub hostname: String,
  pub version: String,
  pub protocol: u32,
  pub capabilities: Capabilities,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RegisterResponse {
  pub runner_id: Uuid,
  /// Claims and heartbeats carry it until a heartbeat hands over the next.
  pub session_token: String,
  /// How long it stays good without a heartbeat.
  pub session_ttl_ms: u64,
}

impl std::fmt::Debug for RegisterResponse {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RegisterResponse")
      .field("runner_id", &self.runner_id)
      .field("session_token", &"<redacted>")
      .field("session_ttl_ms", &self.session_ttl_ms)
      .finish()
  }
}

/// A renewed session token.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Session {
  pub token: String,
  pub ttl_ms: u64,
}

impl std::fmt::Debug for Session {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Session")
      .field("token", &"<redacted>")
      .field("ttl_ms", &self.ttl_ms)
      .finish()
  }
}

/// A file the runner is about to upload for a job.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ArtifactUpload {
  pub name: String,
  pub content_type: String,
  pub size: u64,
}

/// Where an artifact goes: to `presigned` when the store takes uploads
/// directly, otherwise streamed to the job's artifact route.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UploadTarget {
  pub artifact: Artifact,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub presigned: Option<PresignedUpload>,
}

/// A `PUT` the store accepts without other credentials, sent with exactly
/// these headers.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PresignedUpload {
  pub url: String,
  pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for PresignedUpload {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    // The query string is the credential.
    let target = self.url.split('?').next().unwrap_or_default();
    f.debug_struct("PresignedUpload")
      .field("url", &target)
      .finish_non_exhaustive()
  }
}

/// A browser and the version it reported when launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserBuild {
  pub name: BrowserName,
  pub version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClaimResponse {
  /// Jobs due at the runner's location that no runner has taken yet,
  /// counted up to 1,000.
  #[serde(default)]
  pub queued: u32,
  /// Jobs to acknowledge before running them.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub offers: Vec<Offer>,
  pub protocol: u32,
  /// As in [`HeartbeatResponse::paused`].
  #[serde(default)]
  pub paused: bool,
  /// As in [`HeartbeatResponse::drain`].
  #[serde(default)]
  pub drain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Job {
  pub id: Uuid,
  pub kind: JobKind,
  /// Which of the check's own attempts this is: 0, then 1 for its first
  /// retry. Work the platform had to hand out again keeps its attempt.
  pub attempt: u16,
  /// How many times the platform has handed this work to a runner that
  /// started it, this time included.
  #[serde(default)]
  pub delivery: u16,
  pub task: Task,
  /// The secrets and variables the check references, secrets decrypted
  /// for this job only.
  #[serde(default)]
  pub env: Vec<EnvVar>,
  pub lease_ms: u32,
  #[serde(default)]
  pub capture: CaptureDirective,
  /// Sent as `traceparent` with the check's requests; absent when the
  /// organization turned trace propagation off.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub trace: Option<TraceContext>,
  /// The tunnel the job's traffic leaves through: the runner proxies it
  /// over the job's tunnel socket (`/runner/v1/jobs/{job}/tunnel`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tunnel: Option<crate::tunnel::JobTunnel>,
  /// How the job's screenshots are compared; absent for work that takes
  /// none, and from a control plane that predates visual comparisons.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub visual: Option<crate::visual::VisualJob>,
  /// The project files the check's browser starts from (its storage
  /// state, the archive it replays), decrypted for this job only.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub files: Vec<crate::browser::JobFile>,
  /// RFC 9421 Web Bot Auth signing configuration for outbound HTTP requests,
  /// decrypted for this job only.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bot_auth: Option<crate::bot_auth::BotAuthSignerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Task {
  Check {
    #[serde(flatten)]
    spec: Box<CheckSpec>,
  },
  /// Keep a browser for someone elsewhere to drive, relayed through the
  /// control plane (see [`crate::session`]).
  Session(Box<crate::session::SessionTask>),
  /// Run a unit of a suite run (see [`crate::suite`]).
  Suite(Box<crate::suite::SuiteTask>),
  /// List a suite's tests from its shipped files, for a client that cannot
  /// run ferridriver itself (see [`crate::suite::ListingTask`]).
  Listing(Box<crate::suite::ListingTask>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CheckSpec {
  pub check_id: Option<Uuid>,
  #[serde(flatten)]
  pub config: CheckConfig,
  pub timeout_ms: u32,
  pub degraded_ms: Option<u32>,
}

/// Names a job's values may not take, because the runner's child process
/// reads them as its own: where binaries and libraries load from, where the
/// browser and its caches live, how traffic leaves the machine. A value
/// under one of them would replace the runner's, which on a shared runner
/// is a way around ferridriver's sandbox.
#[must_use]
pub fn reserved_env_name(name: &str) -> bool {
  const EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LANGUAGE",
    "TZ",
    "DISPLAY",
    "SHELL",
    "USER",
    "LOGNAME",
    "PWD",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "NO_COLOR",
    "IFS",
    "ENV",
    "BASH_ENV",
  ];
  const PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "LC_",
    "XDG_",
    "FERRIDRIVER_",
    "FERRICHECK_",
    "PLAYWRIGHT_",
    "NODE_",
    "BUN_",
    "DENO_",
    "RUST_",
    "CARGO_",
    "SSL_",
    "OPENSSL_",
    "CURL_",
    "GIT_",
    "CHROME_",
    "GOOGLE_",
    "MOZ_",
    "WEBKIT_",
    "GTK_",
    "GDK_",
    "GSK_",
    "WAYLAND_",
    "GIO_",
    "DBUS_",
  ];
  EXACT.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EnvVar {
  pub name: String,
  pub value: String,
  /// Redacted from everything the runner reports. A variable (`false`) is
  /// shown as it is. A control plane that predates variables sends no
  /// flag, and its values are all secrets.
  #[serde(default = "secret")]
  pub secret: bool,
}

const fn secret() -> bool {
  true
}

impl std::fmt::Debug for EnvVar {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let value: &dyn std::fmt::Debug = if self.secret { &"<redacted>" } else { &self.value };
    f.debug_struct("EnvVar")
      .field("name", &self.name)
      .field("value", value)
      .field("secret", &self.secret)
      .finish()
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LiveStatus {
  Running,
  Passed,
  Failed,
}

/// A step of a test as it runs, for someone watching it from the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LiveStep {
  pub title: String,
  /// Playwright's step category: `test.step`, `pw:api` or `expect`.
  pub category: String,
  /// How many shown steps enclose it.
  pub depth: u8,
  pub status: LiveStatus,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub duration_ms: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// The most steps one progress update carries; a script past this is
/// shown up to it until its result arrives.
pub const MAX_LIVE_STEPS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
  pub status: RunStatus,
  pub started_at: DateTime<Utc>,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// Why an `error` run could not be judged. Absent means the check.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cause: Option<ErrorCause>,
  #[serde(default)]
  pub detail: RunDetail,
  #[serde(default)]
  pub artifacts: Vec<Artifact>,
  /// The trace context the run's requests carried, when any did.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub trace: Option<TraceContext>,
  /// The browser that ran the check, for the kinds that use one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<BrowserBuild>,
  /// A browser check's tests and each of their attempts.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub results: Option<crate::suite::UnitResults>,
}

impl RunReport {
  /// The platform, not the check, kept this run from being judged.
  #[must_use]
  pub fn is_platform_error(&self) -> bool {
    self.status == RunStatus::Error && self.cause.is_some_and(ErrorCause::is_unjudged)
  }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<AssertionResult>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timings: Option<Timings>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response: Option<ResponseSummary>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tests: Vec<TestOutcome>,
  /// The first lines; the rest are in the run's network log.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub console: Vec<ConsoleEntry>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub web_vitals: Option<WebVitals>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub insights: Vec<InsightSummary>,
  /// Executor output, trimmed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub log: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub verdict: Option<Verdict>,
  /// A browser run's steps, each holding its actions.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub steps: Vec<Step>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exchange: Option<HttpExchange>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub page_errors: Vec<PageError>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub counts: Option<Counts>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub heartbeat: Option<HeartbeatMiss>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ping: Option<Ping>,
  /// Why evidence a person might expect is missing (not kept by the
  /// capture policy, or skipped during an outage).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub capture_note: Option<String>,
  /// DNS checks: what the resolver answered.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dns: Option<crate::detail::DnsAnswer>,
  /// TCP checks: the connection and what crossed it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tcp: Option<crate::detail::TcpExchange>,
  /// SSL checks: the certificate the server presented.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub certificate: Option<crate::detail::TlsDetails>,
  /// Multistep checks: each request in order, up to the one that failed.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub api_steps: Vec<crate::detail::ApiStepResult>,
  /// Accessibility checks: what axe-core and the page-quality audits found.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<crate::accessibility::AccessibilityAudit>,
  /// Browser checks: the numbers the script recorded with `check.metric`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub metrics: Vec<crate::check_api::ScriptMetric>,
  /// Browser checks: what the script recorded with `check.note`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub notes: Vec<crate::check_api::ScriptNote>,
  /// Unified Lighthouse and security-header audit checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub audit: Option<AuditSummary>,
  /// V8 heap memory-leak regression checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub heap: Option<HeapSummary>,
  /// Streamable-HTTP MCP server synthetic checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mcp: Option<McpCheckSummary>,
  /// Streaming LLM / AI endpoint synthetic checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub llm: Option<LlmCheckSummary>,
  /// `WebMCP` site contract checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub webmcp: Option<WebmcpCheckSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
/// Milliseconds per phase of an HTTP request.
pub struct Timings {
  #[serde(rename = "dnsMs")]
  pub dns: Option<u32>,
  #[serde(rename = "connectMs")]
  pub connect: Option<u32>,
  #[serde(rename = "tlsMs")]
  pub tls: Option<u32>,
  #[serde(rename = "firstByteMs")]
  pub first_byte: Option<u32>,
  #[serde(rename = "downloadMs", default, skip_serializing_if = "Option::is_none")]
  pub download: Option<u32>,
  #[serde(rename = "totalMs")]
  pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResponseSummary {
  pub status: u16,
  pub headers: Vec<(String, String)>,
  /// The first bytes of the body, for the run page.
  pub body_preview: String,
  pub body_bytes: u64,
  pub cert_expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TestOutcome {
  pub title: String,
  pub status: String,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// JavaScript execution and parse/compile time attributed to one script URL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BootupScriptSummary {
  pub url: String,
  pub total_ms: f64,
  pub scripting_ms: f64,
  pub script_parse_compile_ms: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebVitals {
  pub lcp_ms: Option<f64>,
  pub fcp_ms: Option<f64>,
  pub cls: Option<f64>,
  pub ttfb_ms: Option<f64>,
  pub load_ms: Option<f64>,
  pub requests: u32,
  /// Saturates at 4 GiB, far past any page.
  pub transfer_bytes: u32,
  /// 0–100 Lighthouse Performance score (simulated Lantern primary, observed fallback).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub score: Option<u32>,
  /// 0–100 Lighthouse Performance score computed from raw observed metrics.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub observed_score: Option<u32>,
  /// Total Blocking Time in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt_ms: Option<f64>,
  /// Interaction to Next Paint in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub inp_ms: Option<f64>,
  /// Time to Interactive in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tti_ms: Option<f64>,
  /// Speed Index in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub speed_index_ms: Option<f64>,
  /// Lantern simulated First Contentful Paint in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub simulated_fcp_ms: Option<f64>,
  /// Lantern simulated Largest Contentful Paint in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub simulated_lcp_ms: Option<f64>,
  /// Lantern simulated Total Blocking Time in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub simulated_tbt_ms: Option<f64>,
  /// Lantern simulated Time to Interactive in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub simulated_tti_ms: Option<f64>,
  /// Number of main-thread tasks exceeding 50 ms.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub long_tasks_count: Option<u32>,
  /// Total main-thread self-time across all work categories in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub main_thread_ms: Option<f64>,
  /// Slowest scripts by JavaScript bootup time (bounded to top 10).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub bootup_scripts: Vec<BootupScriptSummary>,
}

impl WebVitals {
  /// The value a budget on `metric` is judged against.
  #[must_use]
  pub fn get(&self, metric: crate::Metric) -> Option<f64> {
    use crate::Metric;
    match metric {
      Metric::Lcp => self.lcp_ms,
      Metric::Fcp => self.fcp_ms,
      Metric::Cls => self.cls,
      Metric::Ttfb => self.ttfb_ms,
      Metric::Load => self.load_ms,
      Metric::Requests => Some(f64::from(self.requests)),
      Metric::TransferBytes => Some(f64::from(self.transfer_bytes)),
    }
  }
}

/// One `DevTools` insight about the page load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InsightSummary {
  pub key: String,
  pub title: String,
  /// `pass`, `informative` or `fail`.
  pub severity: String,
  pub description: String,
  /// Highest quantified latency savings across FCP/LCP or wasted time, in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub estimated_savings_ms: Option<f64>,
  /// Quantified First Contentful Paint savings from Lantern simulation, in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub estimated_savings_fcp_ms: Option<f64>,
  /// Quantified Largest Contentful Paint savings from Lantern simulation, in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub estimated_savings_lcp_ms: Option<f64>,
  /// Quantified network transfer savings in bytes.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub estimated_savings_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
  pub name: String,
  pub key: String,
  pub content_type: String,
  pub size: u64,
  /// Absent on runs recorded before artifacts had kinds; inferred from the
  /// content type then.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<ArtifactKind>,
  /// When the object is deleted; the run keeps its summary after that.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
  Trace,
  Video,
  Screenshot,
  PerfTrace,
  /// The run's network log, console and film strip (`detail.json.gz`).
  Detail,
  ErrorContext,
  Log,
  /// A test's requests and responses as a HAR archive.
  Har,
  /// Full unified Lighthouse + security audit JSON report.
  AuditJson,
  /// Full unified Lighthouse + security audit HTML report.
  AuditHtml,
  /// Full V8 heap leak analysis JSON report.
  HeapReport,
  /// Raw gzipped V8 `.heapsnapshot` file.
  HeapSnapshot,
}

/// 0–100 Lighthouse category scores and advisory security-header score.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditScores {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub performance: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
}

/// Core Web Vitals measured during a unified audit run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditVitals {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fcp_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cls: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ttfb_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub speed_index_ms: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tti_ms: Option<f64>,
}

/// Verdict for one Lighthouse Trust-and-Safety security-header audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecurityHeaderVerdict {
  /// Lighthouse audit ID (e.g. `csp-xss`, `has-hsts`).
  pub id: String,
  /// Canonical HTTP header name (e.g. `Content-Security-Policy`).
  pub header: String,
  pub title: String,
  pub passed: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub explanation: Option<String>,
}

/// One failing audit item retained in [`AuditSummary::top_failures`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditFailureSummary {
  pub id: String,
  pub category: crate::audit::AuditCategory,
  pub title: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub explanation: Option<String>,
  #[serde(default)]
  pub item_count: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub help_url: Option<String>,
}

/// Bounded summary stored in [`RunDetail::audit`] for unified Lighthouse + security checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditSummary {
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub url: String,
  #[serde(default)]
  pub preset: crate::check::Device,
  #[serde(default)]
  pub scores: AuditScores,
  #[serde(default)]
  pub vitals: AuditVitals,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub security_headers: Vec<SecurityHeaderVerdict>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub top_failures: Vec<AuditFailureSummary>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub a11y_counts: Option<crate::accessibility::ImpactCounts>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub total_a11y_violations: Option<u32>,
}

/// One growing V8 heap class with sample retaining path and dominator chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct GrowingClassSummary {
  pub name: String,
  pub count_delta: i64,
  pub size_delta_bytes: i64,
  #[serde(default)]
  pub added_count: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sample_retaining_path: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub dominators: Vec<String>,
}

/// Bounded summary stored in [`RunDetail::heap`] for V8 heap regression checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeapSummary {
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub url: String,
  #[serde(default)]
  pub iterations: u32,
  pub baseline_bytes: u64,
  pub final_bytes: u64,
  pub growth_bytes: i64,
  pub detached_dom_count: u32,
  #[serde(default)]
  pub detached_dom_bytes: u64,
  pub duplicate_string_bytes: u64,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub top_growing_classes: Vec<GrowingClassSummary>,
}

/// Result of one `tools/call` invocation in an MCP check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpToolCallResult {
  pub name: String,
  pub duration_ms: u32,
  #[serde(default)]
  pub is_error: bool,
  pub passed: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_preview: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<AssertionResult>,
}

/// Structured diff between expected/baseline MCP tool schemas and discovered tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpSchemaDiff {
  /// Tool names advertised by the server that were not in the baseline.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub added: Vec<String>,
  /// Tool names in the baseline that are no longer advertised by the server.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub removed: Vec<String>,
  /// Tool names present in both baseline and server whose canonical schema changed.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub changed: Vec<String>,
}

impl McpSchemaDiff {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
  }
}

/// Bounded summary stored in [`RunDetail::mcp`] for Streamable-HTTP MCP checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpCheckSummary {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub server_name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub server_version: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub protocol_version: Option<String>,
  pub tool_count: u32,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub schema_sha256: String,
  #[serde(default)]
  pub schema_drifted: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub schema_diff: Option<McpSchemaDiff>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub missing_tools: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub unexpected_tools: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub call_results: Vec<McpToolCallResult>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub oauth_discovered: Option<bool>,
}

/// Bounded summary stored in [`RunDetail::llm`] for streaming LLM checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmCheckSummary {
  pub status: u16,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ttft_ms: Option<u32>,
  pub total_ms: u32,
  pub output_tokens: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_tokens: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cached_tokens: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub resolved_model: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tokens_per_sec: Option<f64>,
  #[serde(default)]
  pub stalled: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub schema_valid: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub finish_reason: Option<String>,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub response_preview: String,
}

/// One `WebMCP` tool discovered on a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredWebmcpTool {
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub read_only: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub consequential: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_schema_sha256: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub frame_url: Option<String>,
}

/// Annotation invariant violation on a discovered `WebMCP` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpAnnotationMismatch {
  pub tool: String,
  pub field: String,
  pub expected: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub actual: Option<bool>,
}

/// Input schema SHA-256 drift detected on a discovered `WebMCP` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpSchemaDrift {
  pub tool: String,
  pub expected_sha256: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub actual_sha256: Option<String>,
}

/// Result of one optional `WebMCP` tool invocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpCallResult {
  pub name: String,
  pub duration_ms: u32,
  #[serde(default)]
  pub is_error: bool,
  pub passed: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_preview: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<AssertionResult>,
}

/// Bounded summary stored in [`RunDetail::webmcp`] for `WebMCP` site contract checks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpCheckSummary {
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub url: String,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub discovered_tools: Vec<DiscoveredWebmcpTool>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub missing_tools: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub annotation_mismatches: Vec<WebmcpAnnotationMismatch>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub schema_drifts: Vec<WebmcpSchemaDrift>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub call_results: Vec<WebmcpCallResult>,
}

impl Artifact {
  /// The kind, inferred from the content type for runs recorded before
  /// artifacts carried one.
  #[must_use]
  pub fn kind(&self) -> ArtifactKind {
    self.kind.unwrap_or_else(|| match self.content_type.as_str() {
      "application/zip" => ArtifactKind::Trace,
      t if t.starts_with("video/") => ArtifactKind::Video,
      t if t.starts_with("image/") => ArtifactKind::Screenshot,
      "application/gzip" if self.name == crate::detail::NETWORK_LOG => ArtifactKind::Detail,
      "application/gzip" => ArtifactKind::PerfTrace,
      "text/markdown" => ArtifactKind::ErrorContext,
      _ => ArtifactKind::Log,
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::check::TcpConfig;

  #[test]
  fn names_the_child_reads_are_reserved() {
    for name in [
      "PATH",
      "LD_PRELOAD",
      "DYLD_INSERT_LIBRARIES",
      "NODE_OPTIONS",
      "FERRIDRIVER_NO_INHERIT",
      "HTTPS_PROXY",
      "WAYLAND_DISPLAY",
      "WAYLAND_SOCKET",
      "GDK_BACKEND",
      "GSK_RENDERER",
    ] {
      assert!(reserved_env_name(name), "{name}");
    }
    for name in ["API_TOKEN", "BASE_URL", "PATHNAME", "HOMEPAGE_URL", "MFA_SECRET"] {
      assert!(!reserved_env_name(name), "{name}");
    }
  }

  #[test]
  fn capabilities_deserializes_without_wlandr() {
    let old: Capabilities = serde_json::from_value(serde_json::json!({
      "kinds": ["run", "session"],
      "os": "linux",
      "arch": "x86_64",
      "slots": {
        "cpu": { "total": 4, "free": 4 },
        "browser": { "total": 2, "free": 2 }
      }
    }))
    .unwrap();
    assert_eq!(old.wlandr, None);
    let serialized = serde_json::to_value(&old).unwrap();
    assert!(serialized.get("wlandr").is_none());

    let mut with_wlandr = old;
    with_wlandr.wlandr = Some("0.1.0-261125-0023837".into());
    let serialized = serde_json::to_value(&with_wlandr).unwrap();
    assert_eq!(serialized["wlandr"], "0.1.0-261125-0023837");
    let round_trip: Capabilities = serde_json::from_value(serialized).unwrap();
    assert_eq!(round_trip, with_wlandr);
  }

  #[test]
  fn job_wire_shape_is_flat() {
    let job = Job {
      id: Uuid::nil(),
      kind: JobKind::Run,
      attempt: 0,
      delivery: 1,
      task: Task::Check {
        spec: Box::new(CheckSpec {
          check_id: None,
          config: CheckConfig::Tcp(TcpConfig {
            host: "example.com".into(),
            port: 443,
            send: None,
            assertions: Vec::new(),
          }),
          timeout_ms: 5000,
          degraded_ms: None,
        }),
      },
      env: vec![EnvVar {
        name: "TOKEN".into(),
        value: "s3cr3t-token".into(),
        secret: true,
      }],
      lease_ms: 60_000,
      capture: CaptureDirective::default(),
      trace: None,
      tunnel: None,
      visual: None,
      files: vec![crate::browser::JobFile {
        kind: crate::browser::BrowserFileKind::StorageState,
        name: "signed-in".into(),
        content: r#"{"cookies":[{"name":"sid","value":"s3cr3t-cookie"}]}"#.into(),
      }],
      bot_auth: None,
    };
    let value = serde_json::to_value(&job).unwrap();
    assert_eq!(value["task"]["type"], "check");
    assert_eq!(value["task"]["kind"], "tcp");
    assert_eq!(value["task"]["config"]["port"], 443);
    assert_eq!(value["files"][0]["kind"], "storage_state");
    let back: Job = serde_json::from_value(value).unwrap();
    assert!(matches!(back.task, Task::Check { .. }));
    assert!(!format!("{job:?}").contains("s3cr3t-token"));
    assert!(!format!("{job:?}").contains("s3cr3t-cookie"));
  }

  #[test]
  fn values_without_a_flag_are_secrets() {
    let old: EnvVar = serde_json::from_str(r#"{ "name": "TOKEN", "value": "s3cr3t" }"#).unwrap();
    assert!(old.secret, "a control plane that predates variables sends only secrets");
    let variable: EnvVar = serde_json::from_str(r#"{ "name": "BASE_URL", "value": "x", "secret": false }"#).unwrap();
    assert!(!variable.secret);
  }

  #[test]
  fn labels_are_plain_words() {
    for label in ["gpu", "region:eu", "network:corp", "os/linux-6.1", "a"] {
      assert!(valid_label(label), "{label}");
    }
    for label in ["", "GPU", ":eu", "has space", "\u{e9}t\u{e9}", &"x".repeat(65)] {
      assert!(!valid_label(label), "{label}");
    }
  }

  #[test]
  fn offer_tokens_stay_out_of_logs() {
    let offer = Offer {
      id: Uuid::nil(),
      token: "fcj_s3cr3t".into(),
      requirements: Requirements {
        kind: JobKind::Run,
        resource: Resource::Cpu,
        browser: None,
        browsers: Vec::new(),
        labels: Vec::new(),
        isolation: Isolation::Process,
      },
    };
    assert!(!format!("{offer:?}").contains("s3cr3t"));
    let upload = PresignedUpload {
      url: "https://bucket.example.com/key?X-Amz-Signature=s3cr3t".into(),
      headers: Vec::new(),
    };
    assert!(!format!("{upload:?}").contains("s3cr3t"));
  }

  #[test]
  fn older_runners_are_outdated() {
    assert!(is_outdated("0.1.0", "0.2.0"));
    assert!(is_outdated("0.9.9", "1.0.0"));
    assert!(!is_outdated("0.2.0", "0.2.0"));
    assert!(!is_outdated("0.3.0-dev", "0.2.0"));
    assert!(!is_outdated("unknown", "0.2.0"));
  }

  #[test]
  fn insight_summary_savings_fields_are_backward_compatible() {
    let legacy: InsightSummary = serde_json::from_value(serde_json::json!({
      "key": "RenderBlocking",
      "title": "Render blocking requests",
      "severity": "fail",
      "description": "Requests are blocking the page's initial render."
    }))
    .unwrap();
    assert_eq!(legacy.estimated_savings_ms, None);
    assert_eq!(legacy.estimated_savings_fcp_ms, None);
    assert_eq!(legacy.estimated_savings_lcp_ms, None);
    assert_eq!(legacy.estimated_savings_bytes, None);
    let legacy_wire = serde_json::to_value(&legacy).unwrap();
    assert!(legacy_wire.get("estimatedSavingsMs").is_none());
    assert!(legacy_wire.get("estimatedSavingsFcpMs").is_none());
    assert!(legacy_wire.get("estimatedSavingsLcpMs").is_none());
    assert!(legacy_wire.get("estimatedSavingsBytes").is_none());

    let enriched = InsightSummary {
      estimated_savings_ms: Some(250.0),
      estimated_savings_fcp_ms: Some(150.0),
      estimated_savings_lcp_ms: Some(250.0),
      estimated_savings_bytes: Some(81_920),
      ..legacy
    };
    let wire = serde_json::to_value(&enriched).unwrap();
    assert_eq!(wire["estimatedSavingsMs"], 250.0);
    assert_eq!(wire["estimatedSavingsFcpMs"], 150.0);
    assert_eq!(wire["estimatedSavingsLcpMs"], 250.0);
    assert_eq!(wire["estimatedSavingsBytes"], 81_920);
    let round_trip: InsightSummary = serde_json::from_value(wire).unwrap();
    assert_eq!(round_trip, enriched);
  }

  #[test]
  fn run_detail_audit_and_heap_are_optional_and_round_trip() {
    let empty: RunDetail = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(empty.audit, None);
    assert_eq!(empty.heap, None);
    let empty_wire = serde_json::to_value(&empty).unwrap();
    assert!(empty_wire.get("audit").is_none());
    assert!(empty_wire.get("heap").is_none());

    let detail = RunDetail {
      audit: Some(AuditSummary {
        url: "https://example.com/".into(),
        preset: crate::check::Device::Desktop,
        scores: AuditScores {
          performance: Some(95),
          accessibility: Some(98),
          best_practices: Some(100),
          seo: Some(90),
          security: Some(80),
        },
        vitals: AuditVitals {
          lcp_ms: Some(1200.0),
          fcp_ms: Some(600.0),
          cls: Some(0.01),
          tbt_ms: Some(20.0),
          ..AuditVitals::default()
        },
        security_headers: vec![SecurityHeaderVerdict {
          id: "has-hsts".into(),
          header: "Strict-Transport-Security".into(),
          title: "HSTS present".into(),
          passed: true,
          explanation: None,
        }],
        top_failures: vec![],
        a11y_counts: None,
        total_a11y_violations: Some(0),
      }),
      heap: Some(HeapSummary {
        url: "https://example.com/".into(),
        iterations: 5,
        baseline_bytes: 5_000_000,
        final_bytes: 5_100_000,
        growth_bytes: 100_000,
        detached_dom_count: 1,
        detached_dom_bytes: 2048,
        duplicate_string_bytes: 4096,
        top_growing_classes: vec![GrowingClassSummary {
          name: "Detached HTMLDivElement".into(),
          count_delta: 1,
          size_delta_bytes: 2048,
          added_count: 1,
          sample_retaining_path: Some("Window -> cache -> [0]".into()),
          dominators: vec!["Window @1".into()],
        }],
      }),
      ..RunDetail::default()
    };
    let wire = serde_json::to_value(&detail).unwrap();
    assert_eq!(wire["audit"]["scores"]["performance"], 95);
    assert_eq!(wire["heap"]["growthBytes"], 100_000);
    let back: RunDetail = serde_json::from_value(wire).unwrap();
    assert_eq!(back, detail);
  }

  #[test]
  fn run_detail_ai_era_summaries_are_optional_and_round_trip() {
    let empty: RunDetail = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(empty.mcp, None);
    assert_eq!(empty.llm, None);
    assert_eq!(empty.webmcp, None);
    let empty_wire = serde_json::to_value(&empty).unwrap();
    assert!(empty_wire.get("mcp").is_none());
    assert!(empty_wire.get("llm").is_none());
    assert!(empty_wire.get("webmcp").is_none());

    let detail = RunDetail {
      mcp: Some(McpCheckSummary {
        server_name: Some("demo-mcp".into()),
        server_version: Some("0.1.0".into()),
        protocol_version: Some("2025-03-26".into()),
        tool_count: 2,
        schema_sha256: "a".repeat(64),
        schema_drifted: false,
        schema_diff: None,
        missing_tools: vec![],
        unexpected_tools: vec![],
        call_results: vec![],
        oauth_discovered: Some(true),
      }),
      llm: Some(LlmCheckSummary {
        status: 200,
        ttft_ms: Some(180),
        total_ms: 920,
        output_tokens: 32,
        input_tokens: Some(120),
        cached_tokens: Some(40),
        resolved_model: Some("gpt-4o-mini-2024-07-18".into()),
        tokens_per_sec: Some(43.2),
        stalled: false,
        schema_valid: Some(true),
        finish_reason: Some("stop".into()),
        response_preview: r#"{"ok":true}"#.into(),
      }),
      webmcp: Some(WebmcpCheckSummary {
        url: "https://example.com/".into(),
        discovered_tools: vec![DiscoveredWebmcpTool {
          name: "search".into(),
          description: Some("Search".into()),
          read_only: Some(true),
          consequential: Some(false),
          input_schema_sha256: Some("b".repeat(64)),
          frame_url: Some("https://example.com/".into()),
        }],
        missing_tools: vec![],
        annotation_mismatches: vec![],
        schema_drifts: vec![],
        call_results: vec![],
      }),
      ..RunDetail::default()
    };
    let wire = serde_json::to_value(&detail).unwrap();
    assert_eq!(wire["mcp"]["toolCount"], 2);
    assert_eq!(wire["llm"]["ttftMs"], 180);
    assert_eq!(wire["webmcp"]["discoveredTools"][0]["readOnly"], true);
    let back: RunDetail = serde_json::from_value(wire).unwrap();
    assert_eq!(back, detail);
  }

  #[test]
  fn capabilities_wave2_3_fields_are_backwards_compatible() {
    let legacy: Capabilities = serde_json::from_value(serde_json::json!({
      "kinds": ["run"],
      "os": "linux",
      "arch": "x86_64",
      "slots": {
        "cpu": { "total": 4, "free": 4 },
        "browser": { "total": 2, "free": 2 }
      }
    }))
    .unwrap();
    assert!(!legacy.worker_pool);
    assert_eq!(legacy.standby_sandboxes, 0);
    assert_eq!(legacy.mobile_devices, Vec::new());
    let legacy_wire = serde_json::to_value(&legacy).unwrap();
    assert!(legacy_wire.get("mobileDevices").is_none());

    let mut modern = legacy;
    modern.worker_pool = true;
    modern.standby_sandboxes = 3;
    modern.mobile_devices = vec![crate::mobile::DeviceCapability {
      platform: crate::mobile::MobilePlatform::Android,
      model: "pixel_7".into(),
      os_version: "35".into(),
      max_slots: 2,
      available_slots: 2,
      emulator: true,
    }];
    let wire = serde_json::to_value(&modern).unwrap();
    assert_eq!(wire["workerPool"], true);
    assert_eq!(wire["standbySandboxes"], 3);
    assert_eq!(wire["mobileDevices"][0]["model"], "pixel_7");
    let round_trip: Capabilities = serde_json::from_value(wire).unwrap();
    assert_eq!(round_trip, modern);
  }

  #[test]
  fn job_bot_auth_is_backwards_compatible_and_redacted_in_debug() {
    let (signer, _jwk) = crate::bot_auth::BotAuthSignerConfig::generate(
      "https://monitor.example/.well-known/http-message-signatures-directory",
      vec!["https://app.example".into()],
    );
    let seed = signer.private_key_seed_b64.clone();
    let job = Job {
      id: Uuid::nil(),
      kind: JobKind::Run,
      attempt: 0,
      delivery: 1,
      task: Task::Check {
        spec: Box::new(CheckSpec {
          check_id: None,
          config: CheckConfig::Tcp(TcpConfig {
            host: "example.com".into(),
            port: 443,
            send: None,
            assertions: Vec::new(),
          }),
          timeout_ms: 5000,
          degraded_ms: None,
        }),
      },
      env: Vec::new(),
      lease_ms: 60_000,
      capture: CaptureDirective::default(),
      trace: None,
      tunnel: None,
      visual: None,
      files: Vec::new(),
      bot_auth: Some(signer.clone()),
    };

    let debug_text = format!("{job:?}");
    assert!(!debug_text.contains(&seed), "private seed must never appear in Debug");
    assert!(debug_text.contains("[REDACTED]"), "{debug_text}");

    let wire = serde_json::to_value(&job).unwrap();
    assert_eq!(wire["botAuth"]["keyId"], signer.key_id);
    let round_trip: Job = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(round_trip.bot_auth, Some(signer));

    let mut legacy_wire = wire;
    legacy_wire.as_object_mut().unwrap().remove("botAuth");
    let legacy: Job = serde_json::from_value(legacy_wire).unwrap();
    assert_eq!(legacy.bot_auth, None);
  }
}
