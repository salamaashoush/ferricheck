//! NUL-delimited JSON client for long-lived `ferridriver worker` processes.
//!
//! Speaks the Wave 2 worker wire protocol (`\x00`-terminated UTF-8 JSON frames,
//! capped at 64 MiB) over stdin/stdout pipes tied via `std::io::pipe()` and
//! `--exit-with-stdin` so worker processes terminate cleanly whenever the runner
//! exits or crashes. Every streamed event and final response is scrubbed through
//! the request's [`Secrets`] redactor before leaving this module.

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

/// Current worker wire protocol version negotiated via `worker.hello`.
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

/// Command sent from `ferricheck-runner` to `ferridriver worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCommand {
  pub id: u64,
  pub verb: WorkerVerb,
  #[serde(default)]
  pub args: serde_json::Value,
}

/// Supported worker wire protocol verbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkerVerb {
  #[serde(rename = "worker.hello")]
  Hello,
  #[serde(rename = "worker.ping")]
  Ping,
  #[serde(rename = "job.run_test")]
  RunTest,
  #[serde(rename = "job.run_script")]
  RunScript,
  #[serde(rename = "job.audit")]
  Audit,
  #[serde(rename = "job.heap_leak")]
  HeapLeak,
  #[serde(rename = "job.cancel")]
  Cancel,
  #[serde(rename = "pool.stats")]
  PoolStats,
  #[serde(rename = "pool.recycle")]
  PoolRecycle,
  #[serde(rename = "worker.drain")]
  Drain,
  #[serde(rename = "worker.shutdown")]
  Shutdown,
}

impl WorkerVerb {
  /// Whether this verb executes a cancellable job on the worker.
  #[must_use]
  pub const fn is_job(self) -> bool {
    matches!(self, Self::RunTest | Self::RunScript | Self::Audit | Self::HeapLeak)
  }

  /// Wire-level verb identifier for diagnostics.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Hello => "worker.hello",
      Self::Ping => "worker.ping",
      Self::RunTest => "job.run_test",
      Self::RunScript => "job.run_script",
      Self::Audit => "job.audit",
      Self::HeapLeak => "job.heap_leak",
      Self::Cancel => "job.cancel",
      Self::PoolStats => "pool.stats",
      Self::PoolRecycle => "pool.recycle",
      Self::Drain => "worker.drain",
      Self::Shutdown => "worker.shutdown",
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

/// Streaming event emitted while a command is in flight or when pool state changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEvent {
  pub id: u64,
  #[serde(flatten)]
  pub payload: WorkerEventPayload,
}

/// Payload variants carried by [`WorkerEvent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkerEventPayload {
  /// Mirrors a `ferridriver-test` `ReporterEvent` JSONL line verbatim.
  Reporter { data: serde_json::Value },
  /// Live action / step progress for monitor UI.
  Step {
    phase: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Browser instance recycled in the background.
  PoolRecycled {
    browser: String,
    instance_id: u64,
    reason: RecycleReason,
    rss_mb: u64,
    runs_completed: u64,
  },
}

/// Reason why a warm browser instance was recycled by `ferridriver worker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecycleReason {
  MaxRuns,
  MaxRss,
  MaxAge,
  ContextCloseTimeout,
  BrowserCrash,
  ConfigMismatch,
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

/// Typed worker error codes from the wire specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorCode {
  UnsupportedProtocol,
  InvalidArgs,
  JobNotFound,
  Cancelled,
  Draining,
  BrowserUnavailable,
  CompileError,
  ExecutionError,
  Internal,
}

/// Optional per-job browser navigation policy passed over the worker protocol.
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

/// Handshake response returned by `worker.hello`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HelloResponse {
  pub protocol: u32,
  pub ferridriver_version: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bytecode_abi: Option<String>,
  #[serde(default)]
  pub warm_browsers: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pid: Option<u32>,
}

/// Arguments for `job.run_test`.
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

/// Arguments for `job.run_script`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRunScriptArgs {
  pub work_dir: PathBuf,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub script_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source_digest: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub args: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<NavigationPolicy>,
  pub timeout_ms: u64,
}

/// Arguments for `job.audit`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobAuditArgs {
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub categories: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub budget: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub extra_headers: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub storage_state: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<NavigationPolicy>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_dir: Option<PathBuf>,
  pub timeout_ms: u64,
}

/// Arguments for `job.heap_leak`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobHeapCheckArgs {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  pub action_script: String,
  #[serde(default = "default_heap_iterations")]
  pub iterations: u8,
  #[serde(default = "default_true")]
  pub gc_before_snapshot: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub leak_options: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<NavigationPolicy>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_dir: Option<PathBuf>,
  pub timeout_ms: u64,
}

const fn default_heap_iterations() -> u8 {
  3
}

const fn default_true() -> bool {
  true
}

/// Arguments for `pool.recycle`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolRecycleArgs {
  /// Optional browser kind to recycle (all warm browsers when omitted).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  /// Force recycle even if contexts are active.
  #[serde(default)]
  pub force: bool,
}

/// Per-browser pool metrics returned inside [`PoolStats`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserPoolStats {
  pub browser: String,
  pub instance_id: u64,
  pub active_contexts: u32,
  pub runs_completed: u64,
  pub rss_mb: u64,
  pub uptime_secs: u64,
}

/// Aggregate worker daemon metrics returned by `pool.stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PoolStats {
  pub browsers: Vec<BrowserPoolStats>,
  pub bytecode_cache_hits: u64,
  pub bytecode_cache_misses: u64,
  pub bytecode_cache_bytes: u64,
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
  pub browsers: Vec<String>,
  pub max_contexts: u32,
  pub max_rss_mb: u64,
  pub max_runs: u64,
  pub max_age_secs: u64,
  pub bytecode_cache_dir: Option<PathBuf>,
  pub bytecode_cache_mb: u64,
  pub extra_args: Vec<OsString>,
  pub extra_env: Vec<(OsString, OsString)>,
  /// Whether `spawn` runs the `worker.hello` handshake before returning.
  pub perform_hello: bool,
  pub hello_timeout: Duration,
  pub max_frame_bytes: usize,
}

impl WorkerSpawnConfig {
  /// Default spawn configuration for `ferridriver` running from `work_dir`.
  #[must_use]
  pub fn new(program: impl Into<PathBuf>, work_dir: impl Into<PathBuf>) -> Self {
    let work_dir = work_dir.into();
    let bytecode_cache_dir = Some(work_dir.join("bytecode-cache"));
    Self {
      program: program.into(),
      work_dir,
      browsers: vec!["chromium".to_owned()],
      max_contexts: 8,
      max_rss_mb: 1536,
      max_runs: 100,
      max_age_secs: 1800,
      bytecode_cache_dir,
      bytecode_cache_mb: 256,
      extra_args: Vec::new(),
      extra_env: Vec::new(),
      perform_hello: true,
      hello_timeout: Duration::from_secs(10),
      max_frame_bytes: MAX_FRAME_BYTES,
    }
  }

  /// CLI arguments passed to `ferridriver`.
  #[must_use]
  pub fn build_args(&self) -> Vec<OsString> {
    let mut args = vec![
      OsString::from("worker"),
      OsString::from("--stdio"),
      OsString::from("--exit-with-stdin"),
    ];
    if !self.browsers.is_empty() {
      args.push(OsString::from("--browsers"));
      args.push(OsString::from(self.browsers.join(",")));
    }
    args.push(OsString::from("--max-contexts"));
    args.push(OsString::from(self.max_contexts.to_string()));
    args.push(OsString::from("--max-rss-mb"));
    args.push(OsString::from(self.max_rss_mb.to_string()));
    args.push(OsString::from("--max-runs"));
    args.push(OsString::from(self.max_runs.to_string()));
    args.push(OsString::from("--max-age-secs"));
    args.push(OsString::from(self.max_age_secs.to_string()));
    if let Some(dir) = &self.bytecode_cache_dir {
      args.push(OsString::from("--bytecode-cache-dir"));
      args.push(dir.as_os_str().to_owned());
    }
    args.push(OsString::from("--bytecode-cache-mb"));
    args.push(OsString::from(self.bytecode_cache_mb.to_string()));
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
  hello: Mutex<Option<HelloResponse>>,
}

impl WorkerClient {
  /// Spawns a `ferridriver worker --stdio --exit-with-stdin` child process whose
  /// stdin is tied via `std::io::pipe()` so the child drains and exits whenever
  /// the runner exits.
  pub async fn spawn(config: &WorkerSpawnConfig) -> Result<Arc<Self>, ClientError> {
    if let Some(dir) = &config.bytecode_cache_dir {
      let _ = tokio::fs::create_dir_all(dir).await;
    }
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
      hello: Mutex::new(None),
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

    if config.perform_hello {
      match client.hello(config.hello_timeout).await {
        Ok(info) => {
          *client.hello.lock() = Some(info);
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
      hello: Mutex::new(None),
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

  /// Handshake details captured during `worker.hello`, if performed.
  #[must_use]
  pub fn hello_info(&self) -> Option<HelloResponse> {
    self.hello.lock().clone()
  }

  /// Recent stderr lines captured from the worker process.
  #[must_use]
  pub fn recent_stderr(&self) -> Vec<String> {
    self.stderr_tail.lock().iter().cloned().collect()
  }

  /// Performs the `worker.hello` protocol version handshake.
  pub async fn hello(&self, deadline: Duration) -> Result<HelloResponse, ClientError> {
    let value = self
      .call_ok(
        WorkerVerb::Hello,
        serde_json::json!({ "protocol": WORKER_PROTOCOL_VERSION }),
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    let info: HelloResponse = serde_json::from_value(value)
      .map_err(|err| ClientError::Protocol(format!("invalid worker.hello response: {err}")))?;
    if info.protocol != 0 && info.protocol != WORKER_PROTOCOL_VERSION {
      return Err(ClientError::Protocol(format!(
        "unsupported worker protocol version {} (expected {WORKER_PROTOCOL_VERSION})",
        info.protocol
      )));
    }
    Ok(info)
  }

  /// Sends a `worker.ping` liveness probe.
  pub async fn ping(&self, deadline: Duration) -> Result<serde_json::Value, ClientError> {
    self
      .call_ok(
        WorkerVerb::Ping,
        serde_json::json!({}),
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await
  }

  /// Queries `pool.stats` from the worker daemon.
  pub async fn stats(&self, deadline: Duration) -> Result<PoolStats, ClientError> {
    let value = self
      .call_ok(
        WorkerVerb::PoolStats,
        serde_json::json!({}),
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    serde_json::from_value(value).map_err(|err| ClientError::Protocol(format!("invalid pool.stats response: {err}")))
  }

  /// Executes `job.run_test`, redacting all streamed events and the final response.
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

  /// Executes `job.run_script`, redacting all streamed events and the final response.
  pub async fn run_script(
    &self,
    args: &JobRunScriptArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing job.run_script args: {err}")))?;
    self
      .call_ok(WorkerVerb::RunScript, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Executes `job.audit`, redacting all streamed events and the final response.
  pub async fn audit(
    &self,
    args: &JobAuditArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded =
      serde_json::to_value(args).map_err(|err| ClientError::Protocol(format!("serializing job.audit args: {err}")))?;
    self
      .call_ok(WorkerVerb::Audit, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Executes `job.heap_leak`, redacting all streamed events and the final response.
  pub async fn heap_check(
    &self,
    args: &JobHeapCheckArgs,
    secrets: Arc<Secrets>,
    events: Option<mpsc::Sender<WorkerEvent>>,
    deadline: Duration,
    cancel: Option<CancellationToken>,
  ) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing job.heap_leak args: {err}")))?;
    self
      .call_ok(WorkerVerb::HeapLeak, encoded, secrets, events, deadline, cancel)
      .await
  }

  /// Requests cancellation of an in-flight command by its wire `target_id`.
  pub async fn cancel_job(&self, target_id: u64, deadline: Duration) -> Result<(), ClientError> {
    let _ = self
      .call_ok(
        WorkerVerb::Cancel,
        serde_json::json!({ "targetId": target_id }),
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    Ok(())
  }

  /// Requests browser recycling inside the worker daemon (`pool.recycle`).
  pub async fn recycle(&self, args: &PoolRecycleArgs, deadline: Duration) -> Result<serde_json::Value, ClientError> {
    let encoded = serde_json::to_value(args)
      .map_err(|err| ClientError::Protocol(format!("serializing pool.recycle args: {err}")))?;
    self
      .call_ok(
        WorkerVerb::PoolRecycle,
        encoded,
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await
  }

  /// Stops accepting new jobs on the worker and waits for active jobs to finish.
  pub async fn drain(&self, deadline: Duration) -> Result<(), ClientError> {
    let _ = self
      .call_ok(
        WorkerVerb::Drain,
        serde_json::json!({}),
        Arc::new(Secrets::default()),
        None,
        deadline,
        None,
      )
      .await?;
    Ok(())
  }

  /// Gracefully shuts down the worker: sends `worker.shutdown`, closes stdin
  /// (triggering `--exit-with-stdin`), and waits for the child process to exit
  /// before falling back to process-group termination.
  pub async fn shutdown(&self, deadline: Duration) -> Result<(), ClientError> {
    let rpc_result = if self.is_alive() {
      self
        .call_ok(
          WorkerVerb::Shutdown,
          serde_json::json!({}),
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
        if verb.is_job() {
          self.send_best_effort_cancel(id);
        }
        Err(ClientError::Timeout {
          verb: verb.as_str(),
          deadline,
        })
      },
      () = cancelled => {
        self.pending.lock().remove(&id);
        if verb.is_job() {
          self.send_best_effort_cancel(id);
        }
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

  fn send_best_effort_cancel(&self, target_id: u64) {
    let Some(sender) = self.writer_tx.lock().clone() else {
      return;
    };
    let cancel_cmd = WorkerCommand {
      id: self.next_id.fetch_add(1, Ordering::Relaxed),
      verb: WorkerVerb::Cancel,
      args: serde_json::json!({ "targetId": target_id }),
    };
    if let Ok(frame) = encode_nul_frame(&cancel_cmd, self.max_frame_bytes) {
      let _ = sender.try_send(frame);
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
    if let WorkerEventPayload::PoolRecycled {
      browser,
      instance_id,
      reason,
      rss_mb,
      runs_completed,
    } = &event.payload
    {
      tracing::info!(
        browser,
        instance_id,
        ?reason,
        rss_mb,
        runs_completed,
        "ferridriver worker recycled warm browser"
      );
    }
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

/// Encodes `command` as a single NUL-terminated JSON frame enforcing `max_bytes`.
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
    WorkerEventPayload::Reporter { data } => redact_json_value(secrets, data),
    WorkerEventPayload::Step {
      phase, title, error, ..
    } => {
      secrets.redact_in_place(phase);
      secrets.redact_in_place(title);
      if let Some(err) = error {
        secrets.redact_in_place(err);
      }
    },
    WorkerEventPayload::PoolRecycled { browser, .. } => {
      secrets.redact_in_place(browser);
    },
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
  fn wire_protocol_types_roundtrip_json() {
    let cmd = WorkerCommand {
      id: 7,
      verb: WorkerVerb::RunScript,
      args: serde_json::json!({ "timeoutMs": 5000 }),
    };
    let encoded = serde_json::to_string(&cmd).unwrap();
    assert!(encoded.contains("\"verb\":\"job.run_script\""), "{encoded}");
    let decoded: WorkerCommand = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, cmd);

    let event = WorkerFrame::Event(WorkerEvent {
      id: 7,
      payload: WorkerEventPayload::Step {
        phase: "run".into(),
        title: "goto /".into(),
        duration_ms: Some(120),
        error: None,
      },
    });
    let event_json = serde_json::to_string(&event).unwrap();
    assert!(event_json.contains("\"type\":\"event\""), "{event_json}");
    assert!(event_json.contains("\"event\":\"step\""), "{event_json}");
    let decoded_event: WorkerFrame = serde_json::from_str(&event_json).unwrap();
    assert_eq!(decoded_event, event);

    let recycle_event = WorkerFrame::Event(WorkerEvent {
      id: 0,
      payload: WorkerEventPayload::PoolRecycled {
        browser: "chromium".into(),
        instance_id: 3,
        reason: RecycleReason::MaxRss,
        rss_mb: 1600,
        runs_completed: 42,
      },
    });
    let decoded_recycle: WorkerFrame = serde_json::from_str(&serde_json::to_string(&recycle_event).unwrap()).unwrap();
    assert_eq!(decoded_recycle, recycle_event);

    let resp = WorkerFrame::Response(WorkerResponse {
      id: 7,
      ok: false,
      result: None,
      error: Some(WorkerError {
        code: WorkerErrorCode::CompileError,
        message: "syntax error".into(),
      }),
    });
    let resp_json = serde_json::to_string(&resp).unwrap();
    assert!(resp_json.contains("\"type\":\"response\""), "{resp_json}");
    let decoded_resp: WorkerFrame = serde_json::from_str(&resp_json).unwrap();
    assert_eq!(decoded_resp, resp);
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
      WorkerVerb::Hello => vec![ok_frame(
        cmd.id,
        serde_json::json!({
          "protocol": WORKER_PROTOCOL_VERSION,
          "ferridriverVersion": "0.9.0",
          "warmBrowsers": ["chromium"],
          "pid": 4242,
        }),
      )],
      WorkerVerb::Ping => vec![ok_frame(cmd.id, serde_json::json!({ "pong": true }))],
      WorkerVerb::PoolStats => vec![ok_frame(
        cmd.id,
        serde_json::json!({
          "browsers": [{
            "browser": "chromium",
            "instanceId": 1,
            "activeContexts": 0,
            "runsCompleted": 5,
            "rssMb": 220,
            "uptimeSecs": 90,
          }],
          "bytecodeCacheHits": 4,
          "bytecodeCacheMisses": 1,
          "bytecodeCacheBytes": 16384,
        }),
      )],
      WorkerVerb::RunScript => vec![
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Step {
            phase: "auth".into(),
            title: "Bearer super-secret-token-42".into(),
            duration_ms: Some(15),
            error: Some("failed with super-secret-token-42".into()),
          },
        }),
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Reporter {
            data: serde_json::json!({
              "nested": ["ok", "token=super-secret-token-42"],
              "super-secret-token-42": "value",
            }),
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
      WorkerVerb::HeapLeak | WorkerVerb::PoolRecycle => {
        vec![ok_frame(cmd.id, serde_json::json!({ "verb": cmd.verb.as_str() }))]
      },
      WorkerVerb::Shutdown => vec![ok_frame(cmd.id, serde_json::json!({ "bye": true }))],
      _ => Vec::new(),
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
    let hello = client.hello(Duration::from_secs(2)).await.unwrap();
    assert_eq!(hello.ferridriver_version, "0.9.0");
    assert_eq!(hello.warm_browsers, vec!["chromium"]);

    assert_eq!(
      client.ping(Duration::from_secs(2)).await.unwrap(),
      serde_json::json!({ "pong": true })
    );

    let stats = client.stats(Duration::from_secs(2)).await.unwrap();
    assert_eq!(stats.bytecode_cache_hits, 4);
    assert_eq!(stats.browsers.len(), 1);
    assert_eq!(stats.browsers[0].runs_completed, 5);

    // Run script with secret redaction verified across events and final result.
    let (tx, mut rx) = mpsc::channel(8);
    let result = client
      .run_script(
        &JobRunScriptArgs {
          work_dir: PathBuf::from("/tmp"),
          code: Some("return 1".into()),
          timeout_ms: 5000,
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
    assert!(!ev1_json.contains("super-secret-token-42"), "{ev1_json}");
    assert!(ev1_json.contains("<secret>API_TOKEN</secret>"), "{ev1_json}");

    let ev2 = rx.recv().await.unwrap();
    let ev2_json = serde_json::to_string(&ev2).unwrap();
    assert!(!ev2_json.contains("super-secret-token-42"), "{ev2_json}");
    assert!(ev2_json.contains("<secret>API_TOKEN</secret>"), "{ev2_json}");

    // Audit remote error message must also be redacted.
    let audit_err = client
      .audit(
        &JobAuditArgs {
          url: "https://example.com".into(),
          timeout_ms: 5000,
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
          action_script: "await page.reload()".into(),
          timeout_ms: 5000,
          ..JobHeapCheckArgs::default()
        },
        Arc::new(Secrets::default()),
        None,
        Duration::from_secs(2),
        None,
      )
      .await
      .unwrap();
    assert_eq!(heap["verb"], "job.heap_leak");

    let recycled = client
      .recycle(&PoolRecycleArgs::default(), Duration::from_secs(2))
      .await
      .unwrap();
    assert_eq!(recycled["verb"], "pool.recycle");

    client.shutdown(Duration::from_secs(2)).await.unwrap();
    server_task.await.unwrap();
  }

  #[tokio::test]
  async fn deadline_timeout_sends_cancel_and_clears_pending() {
    let (client_io, server_io) = tokio::io::duplex(16 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, _server_write) = tokio::io::split(server_io);

    let (cancel_tx, cancel_rx) = oneshot::channel();
    tokio::spawn(async move {
      let mut reader = BufReader::new(server_read);
      let mut cancel_tx = Some(cancel_tx);
      while let Ok(Some(raw)) = read_nul_frame(&mut reader, MAX_FRAME_BYTES).await {
        let cmd: WorkerCommand = serde_json::from_slice(&raw).unwrap();
        if cmd.verb == WorkerVerb::Cancel
          && let Some(tx) = cancel_tx.take()
        {
          let _ = tx.send(cmd.args["targetId"].as_u64());
        }
      }
    });

    let client = WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES);
    let err = client
      .run_script(
        &JobRunScriptArgs {
          work_dir: PathBuf::from("/tmp"),
          timeout_ms: 100,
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
        verb: "job.run_script",
        ..
      }
    ));
    assert_eq!(client.in_flight(), 0);
    let cancelled_target = tokio::time::timeout(Duration::from_secs(1), cancel_rx)
      .await
      .unwrap()
      .unwrap();
    assert_eq!(cancelled_target, Some(1));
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
    // Minimal POSIX + Python/perl-free? Use python3 if available, else skip? No,
    // macOS/Linux have /bin/sh + python3, or even simpler: pure /bin/sh with dd/awk
    // or python3. Let's check with pure awk or python3; python3 is standard on macOS
    // and Linux, or pure sh using `tr`? `tr` buffers! Let's write a tiny python3
    // script or check! Actually `/usr/bin/env python3` is tiny and unbuffered.
    std::fs::write(
      &script,
      r#"#!/usr/bin/env python3
import json, os, sys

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
        if verb == "worker.hello":
            resp = {"type": "response", "id": cid, "ok": True, "result": {
                "protocol": 1, "ferridriverVersion": "0.9.0-test",
                "warmBrowsers": ["chromium"], "pid": os.getpid()
            }}
        elif verb == "worker.ping":
            resp = {"type": "response", "id": cid, "ok": True, "result": {"ok": True}}
        elif verb == "worker.shutdown":
            resp = {"type": "response", "id": cid, "ok": True, "result": {"shutdown": True}}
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

    let mut cfg = WorkerSpawnConfig::new(&script, &dir);
    cfg.bytecode_cache_dir = None;
    let client = WorkerClient::spawn(&cfg).await.unwrap();
    assert!(client.is_alive());
    assert!(client.pid().is_some());
    assert_eq!(client.hello_info().unwrap().ferridriver_version, "0.9.0-test");

    let pong = client.ping(Duration::from_secs(2)).await.unwrap();
    assert_eq!(pong, serde_json::json!({ "ok": true }));

    client.shutdown(Duration::from_secs(2)).await.unwrap();
    assert!(!client.is_alive());

    let _ = std::fs::remove_dir_all(&dir);
  }
}
