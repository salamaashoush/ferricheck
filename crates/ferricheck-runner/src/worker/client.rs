//! NUL-delimited JSON client for long-lived `ferridriver worker` processes.
//!
//! Speaks the `ferridriver v0.9.0` worker wire protocol (`\x00`-terminated UTF-8
//! JSON frames, capped at 64 MiB) over stdin/stdout pipes tied via
//! `std::io::pipe()` and `--exit-with-stdin` so worker processes terminate
//! cleanly whenever the runner exits or crashes. Every streamed event and final
//! response is scrubbed through the request's [`Secrets`] redactor before
//! leaving this module.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::groups::Group;
use crate::secrets::Secrets;

/// Current worker wire protocol version verified via `worker.ping`.
pub const WORKER_PROTOCOL_VERSION: u32 = 1;

/// Maximum size in bytes of a single NUL-delimited JSON frame (64 MiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of recent stderr lines kept for crash diagnostics.
const MAX_STDERR_LINES: usize = 32;

/// Bounded queue depth for outbound serialized frames awaiting stdin write.
const WRITE_QUEUE_CAPACITY: usize = 256;

/// Grace period after sending `SIGTERM` to a worker before escalating to `SIGKILL`.
const TERMINATE_GRACE: Duration = Duration::from_secs(3);

/// Environment variables forwarded from the runner to a local worker process.
const WORKER_ENV: &[&str] = &[
  "PATH",
  "HOME",
  "TMPDIR",
  "LANG",
  "XDG_CACHE_HOME",
  "PLAYWRIGHT_BROWSERS_PATH",
  "FERRIDRIVER_BROWSERS_PATH",
  "DISPLAY",
  "HTTPS_PROXY",
  "https_proxy",
  "HTTP_PROXY",
  "http_proxy",
  "ALL_PROXY",
  "all_proxy",
  "NO_PROXY",
  "no_proxy",
];

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

const fn default_true() -> bool {
  true
}

const fn default_heap_iterations() -> usize {
  1
}

fn default_audit_preset() -> String {
  "mobile".to_owned()
}

/// Command sent from `ferricheck-runner` to `ferridriver worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCommand {
  pub id: u64,
  pub verb: WorkerVerb,
  #[serde(default)]
  pub args: serde_json::Value,
}

/// Supported worker wire protocol verbs (`ferridriver v0.9.0` + `job.run_test` fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkerVerb {
  #[serde(rename = "worker.auth")]
  Auth,
  #[serde(rename = "worker.ping")]
  Ping,
  #[serde(rename = "worker.stats")]
  Stats,
  #[serde(rename = "worker.run_script")]
  RunScript,
  #[serde(rename = "worker.audit")]
  Audit,
  #[serde(rename = "worker.heap_check")]
  HeapCheck,
  #[serde(rename = "worker.recycle")]
  Recycle,
  #[serde(rename = "worker.shutdown")]
  Shutdown,
  /// Optional test-runner verb; `ferridriver v0.9.0` replies `unknown_verb`,
  /// triggering transparent fallback to cold `ferridriver test` CLI execution.
  #[serde(rename = "job.run_test")]
  RunTest,
}

impl WorkerVerb {
  /// Wire-level verb identifier for diagnostics.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Auth => "worker.auth",
      Self::Ping => "worker.ping",
      Self::Stats => "worker.stats",
      Self::RunScript => "worker.run_script",
      Self::Audit => "worker.audit",
      Self::HeapCheck => "worker.heap_check",
      Self::Recycle => "worker.recycle",
      Self::Shutdown => "worker.shutdown",
      Self::RunTest => "job.run_test",
    }
  }
}

/// Frame emitted by `ferridriver worker` on stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerFrame {
  Event(WorkerEvent),
  Response(WorkerResponse),
}

/// Streaming progress/output event correlated with a [`WorkerCommand::id`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEvent {
  pub id: u64,
  #[serde(flatten)]
  pub payload: WorkerEventPayload,
}

/// Event payloads emitted while a job runs on `ferridriver v0.9.0`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkerEventPayload {
  /// Console message emitted by the running script (`ferridriver v0.9.0`).
  Console { level: String, message: String, ts_ms: u64 },
  /// Browser action lifecycle event (`begin`, `end`, `log`) from `ferridriver v0.9.0`.
  Action {
    phase: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Mirrors a `ferridriver-test` `ReporterEvent` JSONL line (when a worker supports `job.run_test`).
  Reporter { data: serde_json::Value },
}

/// Final response to a [`WorkerCommand`], echoing its `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResponse {
  pub id: u64,
  pub ok: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub result: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<WorkerError>,
}

/// Structured error returned by `ferridriver worker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerError {
  pub code: WorkerErrorCode,
  pub message: String,
}

/// Machine-readable error categories from `ferridriver v0.9.0` (`ferridriver worker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorCode {
  Unauthorized,
  UnknownVerb,
  InvalidArgs,
  Draining,
  BrowserUnavailable,
  CompileError,
  ExecutionError,
  Internal,
}

/// Payload returned by `worker.ping` in `ferridriver v0.9.0`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PingResponse {
  pub ok: bool,
  pub version: String,
  pub pid: u32,
  pub protocol: u32,
}

/// Lifecycle state of one warm browser slot in `ferridriver v0.9.0`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserSlotState {
  #[default]
  Active,
  Retiring,
}

/// Per-browser slot metrics returned inside [`WorkerStatsResponse`] (`ferridriver v0.9.0`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserSlotStats {
  pub instance_id: u64,
  pub browser: String,
  pub headless: bool,
  pub active_contexts: usize,
  pub total_runs: u64,
  pub age_ms: u64,
  pub idle_ms: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub rss_mb: Option<u64>,
  pub tainted: bool,
  pub state: BrowserSlotState,
  pub connected: bool,
}

/// Aggregate worker daemon metrics returned by `worker.stats` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkerStatsResponse {
  pub browsers: Vec<BrowserSlotStats>,
  pub total_runs: u64,
  pub cache_hits: u64,
  pub cache_misses: u64,
  pub cache_evictions: u64,
  pub cache_entries: usize,
  pub cache_bytes: usize,
  pub uptime_ms: u64,
}

/// Proxy configuration passed over the `ferridriver v0.9.0` worker wire protocol.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireProxyConfig {
  pub server: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bypass: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub username: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub password: Option<String>,
}

impl WireProxyConfig {
  /// Builds a [`WireProxyConfig`] from a serialized context-proxy JSON object
  /// (as produced by `crate::egress::Settings::context_proxy`).
  #[must_use]
  pub fn from_json(value: &serde_json::Value) -> Option<Self> {
    serde_json::from_value(value.clone()).ok()
  }
}

/// Viewport dimensions passed inside [`WireContextOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireViewport {
  pub width: i64,
  pub height: i64,
}

/// Per-job browser context options matching `ferridriver v0.9.0`'s `WireContextOptions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WireContextOptions {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<WireViewport>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub no_viewport: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub extra_http_headers: Option<BTreeMap<String, String>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ignore_https_errors: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bypass_csp: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub is_mobile: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub has_touch: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub java_script_enabled: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub offline: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub permissions: Option<Vec<String>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub storage_state: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<String>,
}

impl WireContextOptions {
  /// Whether no context option has been populated.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }
}

/// Optional per-job browser navigation policy passed on `job.run_test` fallback calls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigationPolicy {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allow_navigate: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub deny_navigate: Vec<String>,
  #[serde(default)]
  pub block_private_networks: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allow_schemes: Vec<String>,
  #[serde(default)]
  pub enforce_subresources: bool,
}

/// Arguments for `job.run_test` (triggers `unknown_verb` fallback on `ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRunTestArgs {
  pub work_dir: PathBuf,
  pub config_path: PathBuf,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source_digest: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_list: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<NavigationPolicy>,
  pub timeout_ms: u64,
}

/// Arguments for `worker.run_script` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRunScriptArgs {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub script_path: Option<PathBuf>,
  #[serde(default, rename = "isTypeScript", skip_serializing_if = "is_false")]
  pub is_typescript: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub args: Vec<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub work_dir: Option<PathBuf>,
  #[serde(default = "default_true")]
  pub open_page: bool,
}

impl Default for JobRunScriptArgs {
  fn default() -> Self {
    Self {
      code: None,
      script_path: None,
      is_typescript: false,
      args: Vec::new(),
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      secrets: BTreeMap::new(),
      env: BTreeMap::new(),
      timeout_ms: None,
      work_dir: None,
      open_page: true,
    }
  }
}

/// Arguments for `worker.audit` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobAuditArgs {
  pub url: String,
  #[serde(default = "default_audit_preset")]
  pub preset: String,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub categories: Vec<String>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_coverage: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_selector_stats: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub budget: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub save_trace_path: Option<PathBuf>,
  #[serde(default = "default_true")]
  pub emulate_viewport: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
}

impl Default for JobAuditArgs {
  fn default() -> Self {
    Self {
      url: String::new(),
      preset: default_audit_preset(),
      categories: Vec::new(),
      include_coverage: false,
      include_selector_stats: false,
      budget: None,
      save_trace_path: None,
      emulate_viewport: true,
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      timeout_ms: None,
    }
  }
}

/// Arguments for `worker.heap_check` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobHeapCheckArgs {
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  pub action_script: String,
  #[serde(default = "default_heap_iterations")]
  pub iterations: usize,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub top_classes: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_delta_bytes: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_retaining_paths: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_path_depth: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
}

impl Default for JobHeapCheckArgs {
  fn default() -> Self {
    Self {
      url: String::new(),
      setup_script: None,
      action_script: String::new(),
      iterations: default_heap_iterations(),
      top_classes: None,
      min_delta_bytes: None,
      max_retaining_paths: None,
      max_path_depth: None,
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      secrets: BTreeMap::new(),
      env: BTreeMap::new(),
      timeout_ms: None,
    }
  }
}

/// Arguments for `worker.recycle` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleArgs {
  /// Only recycle warm browsers that currently have zero active contexts.
  #[serde(default, alias = "idle_only")]
  pub idle_only: bool,
}

/// Errors produced by [`WorkerClient`].
#[derive(Debug, Clone, thiserror::Error)]
pub enum ClientError {
  #[error("could not spawn ferridriver worker: {0}")]
  Spawn(String),
  #[error("frame of {len} bytes exceeds the {limit}-byte protocol limit")]
  FrameTooLarge { len: usize, limit: usize },
  #[error("worker protocol error: {0}")]
  Protocol(String),
  #[error("worker exited unexpectedly: {0}")]
  WorkerExited(String),
  #[error("worker command `{verb}` timed out after {} ms", deadline.as_millis())]
  Timeout { verb: &'static str, deadline: Duration },
  #[error("worker command `{verb}` was cancelled")]
  Cancelled { verb: &'static str },
  #[error("worker rejected `{verb}` ({code:?}): {message}")]
  Remote {
    verb: &'static str,
    code: WorkerErrorCode,
    message: String,
  },
}

/// Configuration used to spawn a `ferridriver worker --stdio --exit-with-stdin` process.
#[derive(Debug, Clone)]
pub struct WorkerSpawnConfig {
  pub program: PathBuf,
  pub work_dir: PathBuf,
  /// Optional config file path passed via `--config`.
  pub config_path: Option<PathBuf>,
  /// Pass `--no-inherit` so the worker ignores ambient config files.
  pub no_inherit: bool,
  /// Maximum warm browser processes kept alive (`--max-browsers`, default `4`).
  pub max_browsers: usize,
  /// Recycle a warm browser after this many completed runs (`--max-runs`, default `100`).
  pub max_runs: u64,
  /// Recycle a warm browser when sampled RSS exceeds this value in MiB (`--max-rss-mb`, default `1536`).
  pub max_rss_mb: u64,
  /// Close idle warm browsers unused for longer than this many seconds (`--idle-timeout`, default `300`).
  pub idle_timeout_secs: u64,
  pub extra_args: Vec<OsString>,
  pub extra_env: Vec<(OsString, OsString)>,
  /// Whether `spawn` runs an initial `worker.ping` protocol check before returning.
  pub perform_ping: bool,
  pub ping_timeout: Duration,
  pub max_frame_bytes: usize,
}

impl WorkerSpawnConfig {
  /// Default spawn configuration for `ferridriver v0.9.0` running from `work_dir`.
  #[must_use]
  pub fn new(program: impl Into<PathBuf>, work_dir: impl Into<PathBuf>) -> Self {
    Self {
      program: program.into(),
      work_dir: work_dir.into(),
      config_path: None,
      no_inherit: true,
      max_browsers: 4,
      max_runs: 100,
      max_rss_mb: 1536,
      idle_timeout_secs: 300,
      extra_args: Vec::new(),
      extra_env: Vec::new(),
      perform_ping: true,
      ping_timeout: Duration::from_secs(10),
      max_frame_bytes: MAX_FRAME_BYTES,
    }
  }

  /// CLI arguments passed to `ferridriver` matching `ferridriver v0.9.0`'s `WorkerArgs`.
  #[must_use]
  pub fn build_args(&self) -> Vec<OsString> {
    let mut args = vec![OsString::from("worker")];
    if self.no_inherit {
      args.push(OsString::from("--no-inherit"));
    }
    if let Some(config_path) = &self.config_path {
      args.push(OsString::from("--config"));
      args.push(config_path.as_os_str().to_owned());
    }
    args.push(OsString::from("--stdio"));
    args.push(OsString::from("--exit-with-stdin"));
    args.push(OsString::from("--max-browsers"));
    args.push(OsString::from(self.max_browsers.max(1).to_string()));
    args.push(OsString::from("--max-runs"));
    args.push(OsString::from(self.max_runs.to_string()));
    args.push(OsString::from("--max-rss-mb"));
    args.push(OsString::from(self.max_rss_mb.to_string()));
    args.push(OsString::from("--idle-timeout"));
    args.push(OsString::from(self.idle_timeout_secs.to_string()));
    args.extend(self.extra_args.iter().cloned());
    args
  }
}

struct PendingRequest {
  events: Option<mpsc::Sender<WorkerEvent>>,
  response: oneshot::Sender<Result<WorkerResponse, ClientError>>,
  secrets: Arc<Secrets>,
}

struct ChildState {
  child: Option<Child>,
  group: Option<Group>,
}

/// Multiplexed client speaking NUL-delimited JSON to one `ferridriver worker` process.
pub struct WorkerClient {
  next_id: AtomicU64,
  writer_tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
  pending: Arc<Mutex<FxHashMap<u64, PendingRequest>>>,
  alive: Arc<AtomicBool>,
  close_reason: Arc<Mutex<Option<String>>>,
  stderr_tail: Arc<Mutex<VecDeque<String>>>,
  child: tokio::sync::Mutex<ChildState>,
  pid: Option<u32>,
  max_frame_bytes: usize,
  on_exit: Arc<Notify>,
  ping_info: Mutex<Option<PingResponse>>,
}

impl WorkerClient {
  /// Spawns a `ferridriver worker --stdio --exit-with-stdin` child process whose
  /// stdin is tied via `std::io::pipe()` so the child drains and exits whenever
  /// the runner exits.
  pub async fn spawn(config: &WorkerSpawnConfig) -> Result<Arc<Self>, ClientError> {
    let _ = tokio::fs::create_dir_all(&config.work_dir).await;

    let (stdin_reader, stdin_writer) =
      std::io::pipe().map_err(|err| ClientError::Spawn(format!("creating stdin pipe: {err}")))?;

    let mut command = Command::new(&config.program);
    #[cfg(unix)]
    command.process_group(0);
    command
      .current_dir(&config.work_dir)
      .env_clear()
      .env("NO_COLOR", "1")
      .env("FERRIDRIVER_NO_INHERIT", "1")
      .env("MOZ_REMOTE_SETTINGS_DEVTOOLS", "1");
    for key in WORKER_ENV {
      if let Some(value) = std::env::var_os(key) {
        command.env(key, value);
      }
    }
    for (key, value) in &config.extra_env {
      command.env(key, value);
    }
    command
      .args(config.build_args())
      .stdin(Stdio::from(stdin_reader))
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);

    let mut child = command
      .spawn()
      .map_err(|err| ClientError::Spawn(format!("spawning {}: {err}", config.program.display())))?;

    let pid = child.id();
    let group = pid.map(Group::track);
    let stdout = child
      .stdout
      .take()
      .ok_or_else(|| ClientError::Spawn("worker stdout pipe was not opened".to_owned()))?;
    let stderr = child
      .stderr
      .take()
      .ok_or_else(|| ClientError::Spawn("worker stderr pipe was not opened".to_owned()))?;

    let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
    tokio::spawn(drain_stderr(pid, stderr, stderr_tail.clone()));

    let (writer_tx, writer_rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE_CAPACITY);
    let pending: Arc<Mutex<FxHashMap<u64, PendingRequest>>> = Arc::new(Mutex::new(FxHashMap::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let close_reason = Arc::new(Mutex::new(None));
    let on_exit = Arc::new(Notify::new());

    // Dedicated OS thread writes frames into `std::io::PipeWriter`. Dropping
    // `writer_tx` exits this thread and closes the write end of the pipe,
    // triggering `--exit-with-stdin` on the worker cleanly.
    spawn_pipe_writer(stdin_writer, writer_rx, alive.clone(), close_reason.clone());

    let client = Arc::new(Self {
      next_id: AtomicU64::new(1),
      writer_tx: Mutex::new(Some(writer_tx)),
      pending: pending.clone(),
      alive: alive.clone(),
      close_reason: close_reason.clone(),
      stderr_tail: stderr_tail.clone(),
      child: tokio::sync::Mutex::new(ChildState {
        child: Some(child),
        group,
      }),
      pid,
      max_frame_bytes: config.max_frame_bytes,
      on_exit: on_exit.clone(),
      ping_info: Mutex::new(None),
    });

    tokio::spawn(read_loop(
      BufReader::new(stdout),
      config.max_frame_bytes,
      pending,
      alive,
      close_reason,
      stderr_tail,
      on_exit,
    ));

    if config.perform_ping {
      match client.ping(config.ping_timeout).await {
        Ok(info) => {
          *client.ping_info.lock() = Some(info);
        },
        Err(err) => {
          client.terminate().await;
          return Err(err);
        },
      }
    }

    Ok(client)
  }

  /// Constructs a client over arbitrary async reader/writer streams (useful for
  /// tests and non-stdio transports such as Unix domain sockets).
  #[must_use]
  pub fn from_streams<R, W>(reader: R, mut writer: W, max_frame_bytes: usize) -> Arc<Self>
  where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
  {
    let (writer_tx, mut writer_rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE_CAPACITY);
    let pending: Arc<Mutex<FxHashMap<u64, PendingRequest>>> = Arc::new(Mutex::new(FxHashMap::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let close_reason = Arc::new(Mutex::new(None));
    let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
    let on_exit = Arc::new(Notify::new());

    {
      let alive = alive.clone();
      let close_reason = close_reason.clone();
      tokio::spawn(async move {
        while let Some(frame) = writer_rx.recv().await {
          if let Err(err) = writer.write_all(&frame).await {
            record_close(&alive, &close_reason, format!("writing to worker stream failed: {err}"));
            break;
          }
          if let Err(err) = writer.flush().await {
            record_close(&alive, &close_reason, format!("flushing worker stream failed: {err}"));
            break;
          }
        }
        let _ = writer.shutdown().await;
      });
    }

    tokio::spawn(read_loop(
      BufReader::new(reader),
      max_frame_bytes,
      pending.clone(),
      alive.clone(),
      close_reason.clone(),
      stderr_tail.clone(),
      on_exit.clone(),
    ));

    Arc::new(Self {
      next_id: AtomicU64::new(1),
      writer_tx: Mutex::new(Some(writer_tx)),
      pending,
      alive,
      close_reason,
      stderr_tail,
      child: tokio::sync::Mutex::new(ChildState {
        child: None,
        group: None,
      }),
      pid: None,
      max_frame_bytes,
      on_exit,
      ping_info: Mutex::new(None),
    })
  }

  /// Whether the worker transport is still open and accepting commands.
  #[must_use]
  pub fn is_alive(&self) -> bool {
    self.alive.load(Ordering::Acquire) && self.writer_tx.lock().is_some()
  }

  /// Number of commands currently awaiting a final [`WorkerResponse`].
  #[must_use]
  pub fn in_flight(&self) -> usize {
    self.pending.lock().len()
  }

  /// Child OS process ID when spawned via [`Self::spawn`].
  #[must_use]
  pub const fn pid(&self) -> Option<u32> {
    self.pid
  }

  /// Notification fired when the worker reader encounters EOF or a fatal error.
  #[must_use]
  pub fn exit_notify(&self) -> Arc<Notify> {
    self.on_exit.clone()
  }

  /// Version/protocol details captured during initial `worker.ping`, if performed.
  #[must_use]
  pub fn ping_info(&self) -> Option<PingResponse> {
    self.ping_info.lock().clone()
  }

  /// Recent stderr lines captured from the worker process.
  #[must_use]
  pub fn recent_stderr(&self) -> Vec<String> {
    self.stderr_tail.lock().iter().cloned().collect()
  }

  /// Authenticates a `--listen` worker connection using `worker.auth`.
  pub async fn auth(&self, token: &str, deadline: Duration) -> Result<(), ClientError> {
    let secrets = Arc::new(Secrets::default().redacting("WORKER_TOKEN", vec![token.to_owned()]));
    let _ = self
      .call_ok(
        WorkerVerb::Auth,
        serde_json::json!({ "token": token }),
        secrets,
        None,
        deadline,
        None,
      )
      .await?;
    Ok(())
  }

  /// Sends a `worker.ping` liveness and protocol-version probe.
  pub async fn ping(&self, deadline: Duration) -> Result<PingResponse, ClientError> {
    let value = self
      .call_ok(
        WorkerVerb::Ping,
        serde_json::Value::Null,
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    let info: PingResponse = serde_json::from_value(value)
      .map_err(|err| ClientError::Protocol(format!("invalid worker.ping response: {err}")))?;
    if info.protocol != 0 && info.protocol != WORKER_PROTOCOL_VERSION {
      return Err(ClientError::Protocol(format!(
        "unsupported worker protocol version {} (expected {WORKER_PROTOCOL_VERSION})",
        info.protocol
      )));
    }
    Ok(info)
  }

  /// Queries `worker.stats` from the worker daemon.
  pub async fn stats(&self, deadline: Duration) -> Result<WorkerStatsResponse, ClientError> {
    let value = self
      .call_ok(
        WorkerVerb::Stats,
        serde_json::Value::Null,
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    serde_json::from_value(value).map_err(|err| ClientError::Protocol(format!("invalid worker.stats response: {err}")))
  }

  /// Executes `job.run_test`, redacting all streamed events and the final response.
  /// `ferridriver v0.9.0` responds with `WorkerErrorCode::UnknownVerb`, which
  /// triggers transparent fallback to cold `ferridriver test` CLI execution.
  pub async fn run_test(
    &self,
    args: &JobRunTestArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing job.run_test args: {err}")))?;
    self
      .call_ok(WorkerVerb::RunTest, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Executes `worker.run_script`, redacting all streamed events and the final response.
  pub async fn run_script(
    &self,
    args: &JobRunScriptArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing worker.run_script args: {err}")))?;
    self
      .call_ok(WorkerVerb::RunScript, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Executes `worker.audit`, redacting all streamed events and the final response.
  pub async fn audit(
    &self,
    args: &JobAuditArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing worker.audit args: {err}")))?;
    self
      .call_ok(WorkerVerb::Audit, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Executes `worker.heap_check`, redacting all streamed events and the final response.
  pub async fn heap_check(
    &self,
    args: &JobHeapCheckArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing worker.heap_check args: {err}")))?;
    self
      .call_ok(WorkerVerb::HeapCheck, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Requests browser recycling inside the worker daemon (`worker.recycle`).
  pub async fn recycle(&self, args: &RecycleArgs, deadline: Duration) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing worker.recycle args: {err}")))?;
    self
      .call_ok(
        WorkerVerb::Recycle,
        encoded,
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await
  }

  /// Gracefully shuts down the worker: sends `worker.shutdown`, closes stdin
  /// (triggering `--exit-with-stdin`), and waits for the child process to exit
  /// before falling back to process-group termination.
  pub async fn shutdown(&self, deadline: Duration) -> Result<(), ClientError> {
    let rpc_result = if self.is_alive() {
      self
        .call_ok(
          WorkerVerb::Shutdown,
          serde_json::Value::Null,
          Arc::new(Secrets::default()),
          None,
          deadline,
          None,
        )
        .await
        .map(|_| ())
    } else {
      Ok(())
    };
    self.close_stdin();
    self.reap_child(deadline).await;
    rpc_result
  }

  /// Immediately closes stdin and terminates the underlying worker process group.
  pub async fn terminate(&self) {
    self.close_stdin();
    self.alive.store(false, Ordering::Release);
    fail_all_pending(
      &self.pending,
      &ClientError::WorkerExited("worker terminated".to_owned()),
    );
    let mut state = self.child.lock().await;
    if let Some(group) = state.group.as_ref() {
      group.terminate();
    }
    if let Some(mut child) = state.child.take()
      && tokio::time::timeout(TERMINATE_GRACE, child.wait()).await.is_err()
    {
      if let Some(group) = state.group.as_ref() {
        group.kill();
      }
      let _ = child.kill().await;
      let _ = child.wait().await;
    }
    state.group.take();
  }

  /// Low-level request dispatch returning the raw (secret-redacted) [`WorkerResponse`].
  pub async fn call(
    &self,
    verb: WorkerVerb,
    args: serde_json::Value,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<WorkerResponse, ClientError> {
    if !self.is_alive() {
      return Err(self.exited_error());
    }
    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
    let command = WorkerCommand { id, verb, args };
    let frame = encode_nul_frame(&command, self.max_frame_bytes)?;

    let (resp_tx, resp_rx) = oneshot::channel();
    {
      let mut pending = self.pending.lock();
      if !self.is_alive() {
        return Err(self.exited_error());
      }
      pending.insert(
        id,
        PendingRequest {
          events,
          response: resp_tx,
          secrets,
        },
      );
    }

    let sender = self.writer_tx.lock().clone();
    let Some(sender) = sender else {
      self.pending.lock().remove(&id);
      return Err(self.exited_error());
    };
    if sender.send(frame).await.is_err() {
      self.pending.lock().remove(&id);
      return Err(self.exited_error());
    }

    let cancelled = async {
      match &cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
      }
    };

    tokio::select! {
      received = resp_rx => match received {
        Ok(result) => result,
        Err(_) => Err(self.exited_error()),
      },
      () = tokio::time::sleep(deadline) => {
        self.pending.lock().remove(&id);
        Err(ClientError::Timeout {
          verb: verb.as_str(),
          deadline,
        })
      },
      () = cancelled => {
        self.pending.lock().remove(&id);
        Err(ClientError::Cancelled { verb: verb.as_str() })
      },
    }
  }

  async fn call_ok(
    &self,
    verb: WorkerVerb,
    args: serde_json::Value,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let response = self.call(verb, args, secrets, events, deadline, cancel).await?;
    if response.ok {
      Ok(response.result.unwrap_or(serde_json::Value::Null))
    } else {
      let err = response.error.unwrap_or(WorkerError {
        code: WorkerErrorCode::Internal,
        message: "worker returned ok=false without an error payload".to_owned(),
      });
      Err(ClientError::Remote {
        verb: verb.as_str(),
        code: err.code,
        message: err.message,
      })
    }
  }

  fn close_stdin(&self) {
    let _ = self.writer_tx.lock().take();
  }

  async fn reap_child(&self, wait_limit: Duration) {
    let mut state = self.child.lock().await;
    if let Some(mut child) = state.child.take()
      && tokio::time::timeout(wait_limit, child.wait()).await.is_err()
    {
      if let Some(group) = state.group.as_ref() {
        group.terminate();
      }
      if tokio::time::timeout(TERMINATE_GRACE, child.wait()).await.is_err() {
        if let Some(group) = state.group.as_ref() {
          group.kill();
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
      }
    }
    state.group.take();
    self.alive.store(false, Ordering::Release);
  }

  fn exited_error(&self) -> ClientError {
    let reason = self
      .close_reason
      .lock()
      .clone()
      .unwrap_or_else(|| "worker stream closed".to_owned());
    ClientError::WorkerExited(reason)
  }
}

impl Drop for WorkerClient {
  fn drop(&mut self) {
    let _ = self.writer_tx.get_mut().take();
    self.alive.store(false, Ordering::Release);
    let state = self.child.get_mut();
    if let Some(group) = state.group.take() {
      group.terminate();
    }
  }
}

fn spawn_pipe_writer(
  mut stdin_writer: std::io::PipeWriter,
  mut rx: mpsc::Receiver<Vec<u8>>,
  alive: Arc<AtomicBool>,
  close_reason: Arc<Mutex<Option<String>>>,
) {
  let _ = std::thread::Builder::new()
    .name("ferricheck-worker-stdin".to_owned())
    .spawn(move || {
      while let Some(frame) = rx.blocking_recv() {
        if let Err(err) = stdin_writer.write_all(&frame).and_then(|()| stdin_writer.flush()) {
          record_close(&alive, &close_reason, format!("writing to worker stdin failed: {err}"));
          break;
        }
      }
      // Dropping `stdin_writer` closes the pipe and signals `--exit-with-stdin`.
      drop(stdin_writer);
    });
}

async fn drain_stderr(pid: Option<u32>, stderr: tokio::process::ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) {
  let mut lines = BufReader::new(stderr).lines();
  while let Ok(Some(line)) = lines.next_line().await {
    tracing::debug!(worker_pid = ?pid, line, "ferridriver worker stderr");
    let mut guard = tail.lock();
    if guard.len() >= MAX_STDERR_LINES {
      let _ = guard.pop_front();
    }
    guard.push_back(line);
  }
}

async fn read_loop<R: AsyncBufRead + Unpin>(
  mut reader: R,
  max_frame_bytes: usize,
  pending: Arc<Mutex<FxHashMap<u64, PendingRequest>>>,
  alive: Arc<AtomicBool>,
  close_reason: Arc<Mutex<Option<String>>>,
  stderr_tail: Arc<Mutex<VecDeque<String>>>,
  on_exit: Arc<Notify>,
) {
  let exit_err = loop {
    match read_nul_frame(&mut reader, max_frame_bytes).await {
      Ok(Some(bytes)) => match serde_json::from_slice::<WorkerFrame>(&bytes) {
        Ok(WorkerFrame::Event(event)) => dispatch_event(&pending, event).await,
        Ok(WorkerFrame::Response(response)) => dispatch_response(&pending, response),
        Err(err) => {
          break ClientError::Protocol(format!("malformed worker JSON frame: {err}"));
        },
      },
      Ok(None) => {
        let stderr_note = format_stderr_note(&stderr_tail);
        break ClientError::WorkerExited(format!("stdout closed{stderr_note}"));
      },
      Err(err) => break err,
    }
  };

  record_close(&alive, &close_reason, exit_err.to_string());
  fail_all_pending(&pending, &exit_err);
  on_exit.notify_waiters();
}

async fn dispatch_event(pending: &Mutex<FxHashMap<u64, PendingRequest>>, mut event: WorkerEvent) {
  let target = {
    let guard = pending.lock();
    guard
      .get(&event.id)
      .map(|req| (req.events.clone(), req.secrets.clone()))
  };
  let Some((events_tx, secrets)) = target else {
    tracing::debug!(id = event.id, "ignoring worker event for unknown or timed-out id");
    return;
  };
  redact_event(&secrets, &mut event);
  if let Some(tx) = events_tx {
    let _ = tx.send(event).await;
  }
}

fn dispatch_response(pending: &Mutex<FxHashMap<u64, PendingRequest>>, mut response: WorkerResponse) {
  let entry = pending.lock().remove(&response.id);
  let Some(req) = entry else {
    tracing::debug!(id = response.id, "ignoring worker response for unknown or timed-out id");
    return;
  };
  redact_response(&req.secrets, &mut response);
  let _ = req.response.send(Ok(response));
}

fn fail_all_pending(pending: &Mutex<FxHashMap<u64, PendingRequest>>, error: &ClientError) {
  let drained: Vec<_> = pending.lock().drain().collect();
  for (_, req) in drained {
    let _ = req.response.send(Err(error.clone()));
  }
}

fn record_close(alive: &AtomicBool, close_reason: &Mutex<Option<String>>, reason: String) {
  alive.store(false, Ordering::Release);
  let mut guard = close_reason.lock();
  if guard.is_none() {
    *guard = Some(reason);
  }
}

fn format_stderr_note(stderr_tail: &Mutex<VecDeque<String>>) -> String {
  let guard = stderr_tail.lock();
  if guard.is_empty() {
    return String::new();
  }
  let joined: Vec<&str> = guard.iter().map(String::as_str).collect();
  format!(": {}", joined.join(" | "))
}

/// Encodes `value` as a single NUL-terminated JSON frame enforcing `max_bytes`.
pub fn encode_nul_frame<T: Serialize>(value: &T, max_bytes: usize) -> Result<Vec<u8>, ClientError> {
  let mut bytes =
    serde_json::to_vec(value).map_err(|err| ClientError::Protocol(format!("serializing worker command: {err}")))?;
  if bytes.len() > max_bytes {
    return Err(ClientError::FrameTooLarge {
      len: bytes.len(),
      limit: max_bytes,
    });
  }
  bytes.push(0);
  Ok(bytes)
}

/// Reads a single NUL-terminated frame from `reader` without ever buffering more
/// than `max_bytes` of payload. Returns `Ok(None)` on clean EOF between frames.
pub async fn read_nul_frame<R: AsyncBufRead + Unpin>(
  reader: &mut R,
  max_bytes: usize,
) -> Result<Option<Vec<u8>>, ClientError> {
  let mut buf = Vec::new();
  loop {
    let available = reader
      .fill_buf()
      .await
      .map_err(|err| ClientError::WorkerExited(format!("reading worker stdout: {err}")))?;
    if available.is_empty() {
      if buf.is_empty() {
        return Ok(None);
      }
      return Err(ClientError::Protocol(
        "unexpected EOF before NUL frame terminator".to_owned(),
      ));
    }
    if let Some(pos) = available.iter().position(|&byte| byte == 0) {
      let total = buf.len().saturating_add(pos);
      if total > max_bytes {
        reader.consume(pos + 1);
        return Err(ClientError::FrameTooLarge {
          len: total,
          limit: max_bytes,
        });
      }
      buf.extend_from_slice(&available[..pos]);
      reader.consume(pos + 1);
      return Ok(Some(buf));
    }
    let chunk_len = available.len();
    let total = buf.len().saturating_add(chunk_len);
    if total > max_bytes {
      reader.consume(chunk_len);
      return Err(ClientError::FrameTooLarge {
        len: total,
        limit: max_bytes,
      });
    }
    buf.extend_from_slice(available);
    reader.consume(chunk_len);
  }
}

/// Recursively scrubs every string value and object key inside `value` through `secrets`.
pub fn redact_json_value(secrets: &Secrets, value: &mut serde_json::Value) {
  if !secrets.hides_anything() {
    return;
  }
  match value {
    serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {},
    serde_json::Value::String(text) => secrets.redact_in_place(text),
    serde_json::Value::Array(items) => {
      for item in items {
        redact_json_value(secrets, item);
      }
    },
    serde_json::Value::Object(map) => {
      let keys_need_redaction = map
        .keys()
        .any(|key| matches!(secrets.redact_cow(key), std::borrow::Cow::Owned(_)));
      if keys_need_redaction {
        let taken = std::mem::take(map);
        for (key, mut val) in taken {
          let clean_key = secrets.redact(&key);
          redact_json_value(secrets, &mut val);
          map.insert(clean_key, val);
        }
      } else {
        for val in map.values_mut() {
          redact_json_value(secrets, val);
        }
      }
    },
  }
}

/// Scrubs all secret values from a streamed [`WorkerEvent`].
pub fn redact_event(secrets: &Secrets, event: &mut WorkerEvent) {
  if !secrets.hides_anything() {
    return;
  }
  match &mut event.payload {
    WorkerEventPayload::Console { level, message, .. } => {
      secrets.redact_in_place(level);
      secrets.redact_in_place(message);
    },
    WorkerEventPayload::Action {
      phase, title, error, ..
    } => {
      secrets.redact_in_place(phase);
      secrets.redact_in_place(title);
      if let Some(err) = error {
        secrets.redact_in_place(err);
      }
    },
    WorkerEventPayload::Reporter { data } => redact_json_value(secrets, data),
  }
}

/// Scrubs all secret values from a final [`WorkerResponse`].
pub fn redact_response(secrets: &Secrets, response: &mut WorkerResponse) {
  if !secrets.hides_anything() {
    return;
  }
  if let Some(result) = &mut response.result {
    redact_json_value(secrets, result);
  }
  if let Some(error) = &mut response.error {
    secrets.redact_in_place(&mut error.message);
  }
}

#[cfg(test)]
mod tests {
  use ferricheck_core::protocol::EnvVar;
  use tokio::io::BufReader;

  use super::*;

  fn test_secrets() -> Arc<Secrets> {
    Arc::new(Secrets::new(vec![EnvVar {
      name: "API_TOKEN".into(),
      value: "super-secret-token-42".into(),
      secret: true,
    }]))
  }

  #[test]
  fn spawn_config_builds_exact_ferridriver_v090_worker_argv() {
    let mut cfg = WorkerSpawnConfig::new("/usr/local/bin/ferridriver", "/tmp/work");
    cfg.max_browsers = 6;
    cfg.max_runs = 50;
    cfg.max_rss_mb = 2048;
    cfg.idle_timeout_secs = 600;
    cfg.config_path = Some(PathBuf::from("/tmp/work/ferridriver.toml"));

    let argv: Vec<String> = cfg
      .build_args()
      .into_iter()
      .map(|arg| arg.to_string_lossy().into_owned())
      .collect();

    assert_eq!(
      argv,
      vec![
        "worker",
        "--no-inherit",
        "--config",
        "/tmp/work/ferridriver.toml",
        "--stdio",
        "--exit-with-stdin",
        "--max-browsers",
        "6",
        "--max-runs",
        "50",
        "--max-rss-mb",
        "2048",
        "--idle-timeout",
        "600",
      ]
    );
    // Ensure legacy/unknown flags from older drafts are never emitted.
    for forbidden in [
      "--browsers",
      "--max-contexts",
      "--max-age-secs",
      "--bytecode-cache-dir",
      "--bytecode-cache-mb",
    ] {
      assert!(
        !argv.iter().any(|arg| arg == forbidden),
        "must not emit unknown flag {forbidden}: {argv:?}"
      );
    }
  }

  #[test]
  fn wire_protocol_types_match_ferridriver_v090_json() {
    let cmd = WorkerCommand {
      id: 7,
      verb: WorkerVerb::RunScript,
      args: serde_json::to_value(&JobRunScriptArgs {
        code: Some("return 1 + 1;".into()),
        is_typescript: true,
        args: vec![serde_json::json!(1), serde_json::json!("a")],
        browser: Some("chromium".into()),
        headless: Some(true),
        timeout_ms: Some(5000),
        open_page: true,
        ..JobRunScriptArgs::default()
      })
      .unwrap(),
    };
    let encoded = serde_json::to_string(&cmd).unwrap();
    assert!(encoded.contains("\"verb\":\"worker.run_script\""), "{encoded}");
    assert!(encoded.contains("\"isTypeScript\":true"), "{encoded}");
    assert!(encoded.contains("\"openPage\":true"), "{encoded}");
    let decoded: WorkerCommand = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, cmd);

    // Console event wire shape from ferridriver v0.9.0.
    let console_raw = r#"{"type":"event","id":7,"event":"console","level":"log","message":"hello","ts_ms":1234}"#;
    let decoded_console: WorkerFrame = serde_json::from_str(console_raw).unwrap();
    assert_eq!(
      decoded_console,
      WorkerFrame::Event(WorkerEvent {
        id: 7,
        payload: WorkerEventPayload::Console {
          level: "log".into(),
          message: "hello".into(),
          ts_ms: 1234,
        },
      })
    );

    // Action event wire shape from ferridriver v0.9.0.
    let action_raw = r#"{"type":"event","id":7,"event":"action","phase":"end","title":"page.goto","duration_ms":15}"#;
    let decoded_action: WorkerFrame = serde_json::from_str(action_raw).unwrap();
    assert_eq!(
      decoded_action,
      WorkerFrame::Event(WorkerEvent {
        id: 7,
        payload: WorkerEventPayload::Action {
          phase: "end".into(),
          title: "page.goto".into(),
          duration_ms: Some(15),
          error: None,
        },
      })
    );

    // UnknownVerb response from ferridriver v0.9.0 when job.run_test is unsupported.
    let unknown_raw = r#"{"type":"response","id":8,"ok":false,"error":{"code":"unknown_verb","message":"unknown verb \"job.run_test\""}}"#;
    let decoded_unknown: WorkerFrame = serde_json::from_str(unknown_raw).unwrap();
    assert_eq!(
      decoded_unknown,
      WorkerFrame::Response(WorkerResponse {
        id: 8,
        ok: false,
        result: None,
        error: Some(WorkerError {
          code: WorkerErrorCode::UnknownVerb,
          message: "unknown verb \"job.run_test\"".into(),
        }),
      })
    );

    // StatsPayload wire shape from ferridriver v0.9.0 (snake_case top-level, camelCase BrowserSlotStats).
    let stats_raw = serde_json::json!({
      "browsers": [{
        "instanceId": 1,
        "browser": "chromium",
        "headless": true,
        "activeContexts": 0,
        "totalRuns": 5,
        "ageMs": 90000,
        "idleMs": 1200,
        "rssMb": 220,
        "tainted": false,
        "state": "active",
        "connected": true,
      }],
      "total_runs": 5,
      "cache_hits": 4,
      "cache_misses": 1,
      "cache_evictions": 0,
      "cache_entries": 2,
      "cache_bytes": 16384,
      "uptime_ms": 95000,
    });
    let stats: WorkerStatsResponse = serde_json::from_value(stats_raw).unwrap();
    assert_eq!(stats.total_runs, 5);
    assert_eq!(stats.cache_hits, 4);
    assert_eq!(stats.cache_entries, 2);
    assert_eq!(stats.browsers.len(), 1);
    assert_eq!(stats.browsers[0].state, BrowserSlotState::Active);
    assert_eq!(stats.browsers[0].rss_mb, Some(220));
  }

  #[tokio::test]
  async fn nul_framing_reads_multiple_frames_and_enforces_cap() {
    let payload = b"{\"a\":1}\0{\"b\":2}\0";
    let mut reader = BufReader::new(&payload[..]);
    assert_eq!(
      read_nul_frame(&mut reader, MAX_FRAME_BYTES).await.unwrap(),
      Some(b"{\"a\":1}".to_vec())
    );
    assert_eq!(
      read_nul_frame(&mut reader, MAX_FRAME_BYTES).await.unwrap(),
      Some(b"{\"b\":2}".to_vec())
    );
    assert_eq!(read_nul_frame(&mut reader, MAX_FRAME_BYTES).await.unwrap(), None);

    // Oversized frame is rejected cleanly without reading past the limit.
    let big = vec![b'x'; 256];
    let mut big_reader = BufReader::new(&big[..]);
    let err = read_nul_frame(&mut big_reader, 128).await.unwrap_err();
    assert!(
      matches!(err, ClientError::FrameTooLarge { limit: 128, .. }),
      "unexpected error: {err:?}"
    );

    // Outbound frame cap check.
    let large_cmd = WorkerCommand {
      id: 1,
      verb: WorkerVerb::Ping,
      args: serde_json::json!({ "pad": "a".repeat(256) }),
    };
    let encode_err = encode_nul_frame(&large_cmd, 64).unwrap_err();
    assert!(matches!(encode_err, ClientError::FrameTooLarge { limit: 64, .. }));

    // Truncated trailing bytes without NUL terminator fail cleanly.
    let truncated = b"{\"incomplete\":true";
    let mut trunc_reader = BufReader::new(&truncated[..]);
    let trunc_err = read_nul_frame(&mut trunc_reader, MAX_FRAME_BYTES).await.unwrap_err();
    assert!(matches!(trunc_err, ClientError::Protocol(_)));
  }

  fn ok_frame(id: u64, result: serde_json::Value) -> WorkerFrame {
    WorkerFrame::Response(WorkerResponse {
      id,
      ok: true,
      result: Some(result),
      error: None,
    })
  }

  fn mock_reply_frames(cmd: &WorkerCommand) -> Vec<WorkerFrame> {
    match cmd.verb {
      WorkerVerb::Ping => vec![ok_frame(
        cmd.id,
        serde_json::json!({
          "ok": true,
          "version": "0.9.0",
          "pid": 4242,
          "protocol": WORKER_PROTOCOL_VERSION,
        }),
      )],
      WorkerVerb::Stats => vec![ok_frame(
        cmd.id,
        serde_json::json!({
          "browsers": [{
            "instanceId": 1,
            "browser": "chromium",
            "headless": true,
            "activeContexts": 0,
            "totalRuns": 5,
            "ageMs": 90000,
            "idleMs": 1000,
            "rssMb": 220,
            "tainted": false,
            "state": "active",
            "connected": true,
          }],
          "total_runs": 5,
          "cache_hits": 4,
          "cache_misses": 1,
          "cache_evictions": 0,
          "cache_entries": 2,
          "cache_bytes": 16384,
          "uptime_ms": 90000,
        }),
      )],
      WorkerVerb::RunScript => vec![
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Console {
            level: "log".into(),
            message: "token=super-secret-token-42".into(),
            ts_ms: 1234,
          },
        }),
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Action {
            phase: "end".into(),
            title: "Bearer super-secret-token-42".into(),
            duration_ms: Some(15),
            error: Some("failed with super-secret-token-42".into()),
          },
        }),
        ok_frame(cmd.id, serde_json::json!({ "output": "logged super-secret-token-42" })),
      ],
      WorkerVerb::Audit => vec![WorkerFrame::Response(WorkerResponse {
        id: cmd.id,
        ok: false,
        result: None,
        error: Some(WorkerError {
          code: WorkerErrorCode::ExecutionError,
          message: "leaked header super-secret-token-42".into(),
        }),
      })],
      WorkerVerb::HeapCheck => vec![ok_frame(cmd.id, serde_json::json!({ "verb": cmd.verb.as_str() }))],
      WorkerVerb::Recycle => vec![ok_frame(
        cmd.id,
        serde_json::json!({ "recycled": 1, "idleOnly": cmd.args["idleOnly"] }),
      )],
      WorkerVerb::Shutdown | WorkerVerb::Auth => vec![ok_frame(cmd.id, serde_json::json!({ "ok": true }))],
      WorkerVerb::RunTest => vec![WorkerFrame::Response(WorkerResponse {
        id: cmd.id,
        ok: false,
        result: None,
        error: Some(WorkerError {
          code: WorkerErrorCode::UnknownVerb,
          message: "unknown verb \"job.run_test\"".into(),
        }),
      })],
    }
  }

  fn spawn_mock_worker_server(
    server_read: tokio::io::ReadHalf<tokio::io::DuplexStream>,
    mut server_write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
  ) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
      let mut reader = BufReader::new(server_read);
      while let Ok(Some(raw)) = read_nul_frame(&mut reader, MAX_FRAME_BYTES).await {
        let cmd: WorkerCommand = serde_json::from_slice(&raw).unwrap();
        for frame in mock_reply_frames(&cmd) {
          server_write
            .write_all(&encode_nul_frame(&frame, MAX_FRAME_BYTES).unwrap())
            .await
            .unwrap();
        }
        if cmd.verb == WorkerVerb::Shutdown {
          break;
        }
      }
    })
  }

  #[tokio::test]
  async fn client_multiplexes_verbs_streams_events_and_redacts_secrets() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, server_write) = tokio::io::split(server_io);
    let server_task = spawn_mock_worker_server(server_read, server_write);

    let client = WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES);
    let ping = client.ping(Duration::from_secs(2)).await.unwrap();
    assert!(ping.ok);
    assert_eq!(ping.version, "0.9.0");
    assert_eq!(ping.pid, 4242);
    assert_eq!(ping.protocol, WORKER_PROTOCOL_VERSION);

    let stats = client.stats(Duration::from_secs(2)).await.unwrap();
    assert_eq!(stats.cache_hits, 4);
    assert_eq!(stats.total_runs, 5);
    assert_eq!(stats.browsers.len(), 1);
    assert_eq!(stats.browsers[0].total_runs, 5);

    // Run script with secret redaction verified across console/action events and final result.
    let (tx, mut rx) = mpsc::channel(8);
    let result = client
      .run_script(
        &JobRunScriptArgs {
          work_dir: Some(PathBuf::from("/tmp")),
          code: Some("return 1".into()),
          timeout_ms: Some(5000),
          ..JobRunScriptArgs::default()
        },
        test_secrets(),
        Some(tx),
        Duration::from_secs(2),
        None,
      )
      .await
      .unwrap();
    let result_text = result.to_string();
    assert!(!result_text.contains("super-secret-token-42"), "{result_text}");
    assert!(result_text.contains("<secret>API_TOKEN</secret>"), "{result_text}");

    let ev1 = rx.recv().await.unwrap();
    let ev1_json = serde_json::to_string(&ev1).unwrap();
    assert!(ev1_json.contains("\"event\":\"console\""), "{ev1_json}");
    assert!(!ev1_json.contains("super-secret-token-42"), "{ev1_json}");
    assert!(ev1_json.contains("<secret>API_TOKEN</secret>"), "{ev1_json}");

    let ev2 = rx.recv().await.unwrap();
    let ev2_json = serde_json::to_string(&ev2).unwrap();
    assert!(ev2_json.contains("\"event\":\"action\""), "{ev2_json}");
    assert!(!ev2_json.contains("super-secret-token-42"), "{ev2_json}");
    assert!(ev2_json.contains("<secret>API_TOKEN</secret>"), "{ev2_json}");

    // Audit remote error message must also be redacted.
    let audit_err = client
      .audit(
        &JobAuditArgs {
          url: "https://example.com".into(),
          timeout_ms: Some(5000),
          ..JobAuditArgs::default()
        },
        test_secrets(),
        None,
        Duration::from_secs(2),
        None,
      )
      .await
      .unwrap_err();
    let audit_err_msg = audit_err.to_string();
    assert!(!audit_err_msg.contains("super-secret-token-42"), "{audit_err_msg}");
    assert!(audit_err_msg.contains("<secret>API_TOKEN</secret>"), "{audit_err_msg}");

    // Heap check and recycle.
    let heap = client
      .heap_check(
        &JobHeapCheckArgs {
          url: "https://example.com".into(),
          action_script: "await page.reload()".into(),
          timeout_ms: Some(5000),
          ..JobHeapCheckArgs::default()
        },
        Arc::new(Secrets::default()),
        None,
        Duration::from_secs(2),
        None,
      )
      .await
      .unwrap();
    assert_eq!(heap["verb"], "worker.heap_check");

    let recycled = client
      .recycle(&RecycleArgs { idle_only: true }, Duration::from_secs(2))
      .await
      .unwrap();
    assert_eq!(recycled["recycled"], 1);
    assert_eq!(recycled["idleOnly"], true);

    client.shutdown(Duration::from_secs(2)).await.unwrap();
    server_task.await.unwrap();
  }

  #[tokio::test]
  async fn deadline_timeout_clears_pending_request() {
    let (client_io, server_io) = tokio::io::duplex(16 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (_server_read, _server_write) = tokio::io::split(server_io);

    let client = WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES);
    let err = client
      .run_script(
        &JobRunScriptArgs {
          work_dir: Some(PathBuf::from("/tmp")),
          timeout_ms: Some(100),
          ..JobRunScriptArgs::default()
        },
        Arc::new(Secrets::default()),
        None,
        Duration::from_millis(60),
        None,
      )
      .await
      .unwrap_err();
    assert!(matches!(
      err,
      ClientError::Timeout {
        verb: "worker.run_script",
        ..
      }
    ));
    assert_eq!(client.in_flight(), 0);
  }

  #[tokio::test]
  async fn worker_eof_immediately_fails_in_flight_requests() {
    let (client_io, server_io) = tokio::io::duplex(16 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, server_write) = tokio::io::split(server_io);

    let client = WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES);
    let wait_client = client.clone();
    let req = tokio::spawn(async move { wait_client.ping(Duration::from_secs(5)).await });

    // Read the incoming command and then abruptly drop the server side.
    let mut reader = BufReader::new(server_read);
    let _ = read_nul_frame(&mut reader, MAX_FRAME_BYTES).await;
    drop(reader);
    drop(server_write);

    let err = req.await.unwrap().unwrap_err();
    assert!(matches!(err, ClientError::WorkerExited(_)), "got {err:?}");
    assert!(!client.is_alive());
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn spawned_worker_process_uses_pipe_and_exits_on_stdin_close() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("ferricheck-worker-client-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-ferridriver");
    std::fs::write(
      &script,
      r#"#!/usr/bin/env python3
import json, os, sys

# Validate ferridriver v0.9.0 CLI flags strictly.
args = sys.argv[1:]
assert args[0] == "worker", f"unexpected argv: {args}"
assert "--stdio" in args and "--exit-with-stdin" in args, f"missing stdio flags: {args}"
for bad in ("--browsers", "--max-contexts", "--max-age-secs", "--bytecode-cache-dir", "--bytecode-cache-mb"):
    assert bad not in args, f"unexpected legacy flag {bad} in {args}"

buf = bytearray()
while True:
    ch = sys.stdin.buffer.read(1)
    if not ch:
        break
    if ch == b"\x00":
        cmd = json.loads(buf.decode("utf-8"))
        buf.clear()
        verb = cmd.get("verb")
        cid = cmd.get("id")
        if verb == "worker.ping":
            resp = {"type": "response", "id": cid, "ok": True, "result": {
                "ok": True, "version": "0.9.0-test", "pid": os.getpid(), "protocol": 1
            }}
        elif verb == "worker.shutdown":
            resp = {"type": "response", "id": cid, "ok": True, "result": {"ok": True}}
            sys.stdout.buffer.write(json.dumps(resp).encode("utf-8") + b"\x00")
            sys.stdout.buffer.flush()
            break
        else:
            resp = {"type": "response", "id": cid, "ok": True, "result": {"echo": verb}}
        sys.stdout.buffer.write(json.dumps(resp).encode("utf-8") + b"\x00")
        sys.stdout.buffer.flush()
    else:
        buf.extend(ch)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let cfg = WorkerSpawnConfig::new(&script, &dir);
    let client = WorkerClient::spawn(&cfg).await.unwrap();
    assert!(client.is_alive());
    assert!(client.pid().is_some());
    assert_eq!(client.ping_info().unwrap().version, "0.9.0-test");

    let pong = client.ping(Duration::from_secs(2)).await.unwrap();
    assert!(pong.ok);
    assert_eq!(pong.protocol, WORKER_PROTOCOL_VERSION);

    client.shutdown(Duration::from_secs(2)).await.unwrap();
    assert!(!client.is_alive());

    let _ = std::fs::remove_dir_all(&dir);
  }
}
