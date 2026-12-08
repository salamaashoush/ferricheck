//! Warm pool of `ferridriver worker` processes for `Isolation::Process`.
//!
//! Manages `1..N` long-lived [`WorkerClient`] processes with periodic
//! `worker.ping` health checks, automatic crash recovery with exponential
//! backoff, capability probing (`supports_worker()`) for transparent fallback
//! to cold CLI execution on older `ferridriver` binaries, and graceful shutdown.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::{Notify, OnceCell};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::client::{ClientError, WorkerClient, WorkerSpawnConfig};

/// Timeout for probing whether the installed `ferridriver` supports `worker`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Boxed `Send` future alias used by [`WorkerFactory`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Configuration for [`ProcessWorkerPool`].
#[derive(Debug, Clone)]
pub struct WorkerPoolConfig {
  /// Enable warm worker pooling (env `FERRICHECK_WORKER_POOL`, default `true`).
  pub enabled: bool,
  /// Number of warm `ferridriver worker` processes to maintain (`1..N`, default `1`).
  pub size: usize,
  /// Maximum warm browser processes kept alive per worker (`--max-browsers`, default `4`).
  pub max_browsers: usize,
  /// Recycle a warm browser when sampled RSS exceeds this value in MiB (`--max-rss-mb`, default `1536`).
  pub max_rss_mb: u64,
  /// Recycle a warm browser after this many completed runs (`--max-runs`, default `100`).
  pub max_runs: u64,
  /// Close idle warm browsers unused for longer than this many seconds (`--idle-timeout`, default `300`).
  pub idle_timeout_secs: u64,
  pub health_check_interval: Duration,
  pub health_check_timeout: Duration,
  pub initial_backoff: Duration,
  pub max_backoff: Duration,
  pub shutdown_timeout: Duration,
}

impl Default for WorkerPoolConfig {
  fn default() -> Self {
    Self {
      enabled: true,
      size: 1,
      max_browsers: 4,
      max_rss_mb: 1536,
      max_runs: 100,
      idle_timeout_secs: 300,
      health_check_interval: Duration::from_secs(30),
      health_check_timeout: Duration::from_secs(5),
      initial_backoff: Duration::from_millis(500),
      max_backoff: Duration::from_secs(30),
      shutdown_timeout: Duration::from_secs(10),
    }
  }
}

impl WorkerPoolConfig {
  /// Reads overrides from `FERRICHECK_WORKER_POOL*` environment variables.
  #[must_use]
  pub fn from_env() -> Self {
    let mut cfg = Self::default();
    if let Ok(raw) = std::env::var("FERRICHECK_WORKER_POOL") {
      let trimmed = raw.trim();
      cfg.enabled = !matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off");
    }
    if let Ok(raw) = std::env::var("FERRICHECK_WORKER_POOL_SIZE")
      && let Ok(parsed) = raw.trim().parse::<usize>()
    {
      cfg.size = parsed;
    }
    if let Ok(raw) = std::env::var("FERRICHECK_WORKER_MAX_BROWSERS")
      && let Ok(parsed) = raw.trim().parse::<usize>()
      && parsed > 0
    {
      cfg.max_browsers = parsed;
    }
    if let Ok(raw) = std::env::var("FERRICHECK_WORKER_MAX_RSS_MB")
      && let Ok(parsed) = raw.trim().parse::<u64>()
    {
      cfg.max_rss_mb = parsed;
    }
    if let Ok(raw) = std::env::var("FERRICHECK_WORKER_MAX_RUNS")
      && let Ok(parsed) = raw.trim().parse::<u64>()
    {
      cfg.max_runs = parsed;
    }
    if let Ok(raw) =
      std::env::var("FERRICHECK_WORKER_IDLE_TIMEOUT_SECS").or_else(|_| std::env::var("FERRICHECK_WORKER_IDLE_TIMEOUT"))
      && let Ok(parsed) = raw.trim().parse::<u64>()
    {
      cfg.idle_timeout_secs = parsed;
    }
    cfg
  }
}

/// Checks whether the installed `ferridriver` binary supports the `worker --stdio`
/// subcommand. Older binaries return non-zero and yield `false` cleanly so the
/// runner falls back to cold CLI execution without errors.
pub async fn probe_worker_support(program: &Path) -> bool {
  let mut command = tokio::process::Command::new(program);
  command.env_clear();
  if let Some(path) = std::env::var_os("PATH") {
    command.env("PATH", path);
  }
  command
    .args(["worker", "--help"])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

  let Ok(Ok(output)) = tokio::time::timeout(PROBE_TIMEOUT, command.output()).await else {
    return false;
  };
  if !output.status.success() {
    return false;
  }
  let stdout = String::from_utf8_lossy(&output.stdout);
  stdout.contains("--stdio")
}

/// Abstraction for probing and spawning worker clients, enabling deterministic
/// unit tests without requiring a live `ferridriver 0.9+` binary.
pub trait WorkerFactory: Send + Sync + 'static {
  /// Probes whether the underlying worker runtime is supported.
  fn probe_support(&self) -> BoxFuture<'_, bool>;

  /// Spawns a fresh warm worker client for `slot`.
  fn spawn(&self, slot: usize) -> BoxFuture<'_, Result<Arc<WorkerClient>, ClientError>>;
}

/// Default [`WorkerFactory`] that spawns real `ferridriver worker` OS processes.
#[derive(Debug, Clone)]
pub struct ProcessWorkerFactory {
  spawn_config: WorkerSpawnConfig,
}

impl ProcessWorkerFactory {
  #[must_use]
  pub fn new(config: &WorkerPoolConfig, ferridriver: PathBuf, work_dir: PathBuf) -> Self {
    let mut spawn_config = WorkerSpawnConfig::new(ferridriver, work_dir);
    spawn_config.max_browsers = config.max_browsers;
    spawn_config.max_rss_mb = config.max_rss_mb;
    spawn_config.max_runs = config.max_runs;
    spawn_config.idle_timeout_secs = config.idle_timeout_secs;
    Self { spawn_config }
  }
}

impl WorkerFactory for ProcessWorkerFactory {
  fn probe_support(&self) -> BoxFuture<'_, bool> {
    Box::pin(async move { probe_worker_support(&self.spawn_config.program).await })
  }

  fn spawn(&self, _slot: usize) -> BoxFuture<'_, Result<Arc<WorkerClient>, ClientError>> {
    Box::pin(async move { WorkerClient::spawn(&self.spawn_config).await })
  }
}

/// Point-in-time health snapshot of one slot in [`ProcessWorkerPool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSnapshot {
  pub slot: usize,
  pub healthy: bool,
  pub pid: Option<u32>,
  pub in_flight: usize,
  pub restarts: u64,
  pub consecutive_failures: u32,
}

struct SlotInner {
  client: Option<Arc<WorkerClient>>,
  started_once: bool,
  restarts: u64,
  consecutive_failures: u32,
  next_retry_at: Option<Instant>,
}

struct WorkerSlot {
  index: usize,
  inner: Mutex<SlotInner>,
  /// Serializes spawn/replace operations on this slot so concurrent health
  /// checks and crash notifications never double-spawn a worker.
  lifecycle: tokio::sync::Mutex<()>,
}

impl WorkerSlot {
  fn new(index: usize) -> Self {
    Self {
      index,
      inner: Mutex::new(SlotInner {
        client: None,
        started_once: false,
        restarts: 0,
        consecutive_failures: 0,
        next_retry_at: None,
      }),
      lifecycle: tokio::sync::Mutex::new(()),
    }
  }
}

/// Pool managing `1..N` warm `ferridriver worker` processes with health checks,
/// crash recovery backoff, capability probing, and graceful shutdown.
pub struct ProcessWorkerPool {
  config: WorkerPoolConfig,
  factory: Arc<dyn WorkerFactory>,
  supported: OnceCell<bool>,
  slots: Vec<Arc<WorkerSlot>>,
  cursor: AtomicUsize,
  started: AtomicBool,
  shutting_down: AtomicBool,
  stop: CancellationToken,
  wake: Arc<Notify>,
  supervisor: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl ProcessWorkerPool {
  /// Creates a pool backed by real `ferridriver worker` child processes.
  #[must_use]
  pub fn new(config: WorkerPoolConfig, ferridriver: PathBuf, work_dir: PathBuf) -> Arc<Self> {
    let factory = Arc::new(ProcessWorkerFactory::new(&config, ferridriver, work_dir));
    Self::with_factory(config, factory)
  }

  /// Creates a pool with a custom [`WorkerFactory`] (for testing or alternate transports).
  #[must_use]
  pub fn with_factory(config: WorkerPoolConfig, factory: Arc<dyn WorkerFactory>) -> Arc<Self> {
    let slot_count = if config.enabled { config.size } else { 0 };
    let slots = (0..slot_count).map(|idx| Arc::new(WorkerSlot::new(idx))).collect();
    Arc::new(Self {
      config,
      factory,
      supported: OnceCell::new(),
      slots,
      cursor: AtomicUsize::new(0),
      started: AtomicBool::new(false),
      shutting_down: AtomicBool::new(false),
      stop: CancellationToken::new(),
      wake: Arc::new(Notify::new()),
      supervisor: tokio::sync::Mutex::new(None),
    })
  }

  /// Probes (once and caches) whether the configured `ferridriver` binary
  /// supports the `worker` subcommand.
  pub async fn supports_worker(&self) -> bool {
    if !self.config.enabled || self.slots.is_empty() {
      return false;
    }
    *self
      .supported
      .get_or_init(|| async { self.factory.probe_support().await })
      .await
  }

  /// Starts the worker pool if enabled and supported by `ferridriver`.
  /// Returns `true` if warm workers are active, or `false` when disabled or
  /// unsupported (caller falls back transparently to cold CLI execution).
  pub async fn start(self: &Arc<Self>) -> bool {
    if self.shutting_down.load(Ordering::Acquire) {
      return false;
    }
    if !self.supports_worker().await {
      tracing::info!(
        enabled = self.config.enabled,
        size = self.config.size,
        "ferridriver worker pool unavailable; falling back to cold CLI execution"
      );
      return false;
    }
    if self.started.swap(true, Ordering::AcqRel) {
      return true;
    }

    // Spawn all initial slots concurrently so startup latency is bounded by one worker.
    let initial: Vec<_> = self.slots.iter().map(|slot| self.ensure_slot_running(slot)).collect();
    let _ = futures::future::join_all(initial).await;

    let pool = self.clone();
    let handle = tokio::spawn(async move {
      pool.supervisor_loop().await;
    });
    *self.supervisor.lock().await = Some(handle);
    true
  }

  /// Fast check whether the pool currently has at least one healthy live worker.
  #[must_use]
  pub fn is_available(&self) -> bool {
    if self.shutting_down.load(Ordering::Acquire) || !self.started.load(Ordering::Acquire) {
      return false;
    }
    self.slots.iter().any(|slot| {
      slot
        .inner
        .lock()
        .client
        .as_ref()
        .is_some_and(|client| client.is_alive())
    })
  }

  /// Acquires the least-loaded healthy [`WorkerClient`], or returns `None` when
  /// the pool is disabled, unsupported, shutting down, or temporarily recovering
  /// so callers fall back cleanly to cold CLI execution.
  #[must_use]
  pub fn acquire(&self) -> Option<Arc<WorkerClient>> {
    if self.shutting_down.load(Ordering::Acquire) || self.slots.is_empty() {
      return None;
    }
    if !self.supported.get().copied().unwrap_or(false) {
      return None;
    }
    let count = self.slots.len();
    let start = self.cursor.fetch_add(1, Ordering::Relaxed) % count;

    let mut best: Option<(usize, Arc<WorkerClient>)> = None;
    let mut saw_dead = false;
    for offset in 0..count {
      let slot = &self.slots[(start + offset) % count];
      let guard = slot.inner.lock();
      if let Some(client) = &guard.client {
        if client.is_alive() {
          let load = client.in_flight();
          if best.as_ref().is_none_or(|(best_load, _)| load < *best_load) {
            best = Some((load, client.clone()));
          }
        } else {
          saw_dead = true;
        }
      } else {
        saw_dead = true;
      }
    }
    if saw_dead {
      self.wake.notify_one();
    }
    best.map(|(_, client)| client)
  }

  /// Runs an immediate `worker.ping` health check across all slots, terminating
  /// and scheduling recovery for any unresponsive or exited worker.
  pub async fn health_check_now(&self) {
    if self.shutting_down.load(Ordering::Acquire) {
      return;
    }
    let checks: Vec<_> = self.slots.iter().map(|slot| self.check_slot_health(slot)).collect();
    let _ = futures::future::join_all(checks).await;
  }

  /// Point-in-time status of every slot in the pool.
  #[must_use]
  pub fn slot_snapshots(&self) -> Vec<SlotSnapshot> {
    self
      .slots
      .iter()
      .map(|slot| {
        let guard = slot.inner.lock();
        let (healthy, pid, in_flight) = guard.client.as_ref().map_or((false, None, 0), |client| {
          (client.is_alive(), client.pid(), client.in_flight())
        });
        SlotSnapshot {
          slot: slot.index,
          healthy,
          pid,
          in_flight,
          restarts: guard.restarts,
          consecutive_failures: guard.consecutive_failures,
        }
      })
      .collect()
  }

  /// Gracefully shuts down the supervisor and every active worker process.
  /// Idempotent; safe to call even if `start()` was never invoked.
  pub async fn shutdown(&self) {
    if self.shutting_down.swap(true, Ordering::AcqRel) {
      return;
    }
    self.stop.cancel();
    self.wake.notify_waiters();

    if let Some(handle) = self.supervisor.lock().await.take() {
      let _ = handle.await;
    }

    let mut clients = Vec::with_capacity(self.slots.len());
    for slot in &self.slots {
      let _guard = slot.lifecycle.lock().await;
      if let Some(client) = slot.inner.lock().client.take() {
        clients.push(client);
      }
    }
    let timeout = self.config.shutdown_timeout;
    let shutdowns = clients.into_iter().map(|client| async move {
      if let Err(err) = client.shutdown(timeout).await {
        tracing::debug!(error = %err, "worker shutdown reported error during pool teardown");
      }
    });
    let _ = futures::future::join_all(shutdowns).await;
  }

  async fn supervisor_loop(self: Arc<Self>) {
    let mut last_health_check = Instant::now();
    loop {
      let now = Instant::now();
      let next_health_in = self
        .config
        .health_check_interval
        .saturating_sub(now.saturating_duration_since(last_health_check));
      let next_retry_in = self.earliest_retry_delay(now);
      let sleep_for = next_retry_in.map_or(next_health_in, |retry| retry.min(next_health_in));

      tokio::select! {
        () = self.stop.cancelled() => return,
        () = self.wake.notified() => {},
        () = tokio::time::sleep(sleep_for) => {},
      }
      if self.stop.is_cancelled() {
        return;
      }

      let health_due = last_health_check.elapsed() >= self.config.health_check_interval;
      if health_due {
        last_health_check = Instant::now();
        self.health_check_now().await;
      } else {
        let recoveries: Vec<_> = self.slots.iter().map(|slot| self.recover_slot_if_due(slot)).collect();
        let _ = futures::future::join_all(recoveries).await;
      }
    }
  }

  fn earliest_retry_delay(&self, now: Instant) -> Option<Duration> {
    let mut earliest: Option<Duration> = None;
    for slot in &self.slots {
      let guard = slot.inner.lock();
      let dead_or_missing = guard.client.as_ref().is_none_or(|client| !client.is_alive());
      if !dead_or_missing {
        continue;
      }
      let wait = guard
        .next_retry_at
        .map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
      earliest = Some(earliest.map_or(wait, |current| current.min(wait)));
    }
    earliest
  }

  async fn check_slot_health(&self, slot: &Arc<WorkerSlot>) {
    let client = slot.inner.lock().client.clone();
    if let Some(client) = client {
      let healthy = if client.is_alive() {
        client.ping(self.config.health_check_timeout).await.is_ok()
      } else {
        false
      };
      if healthy {
        return;
      }
      tracing::warn!(
        slot = slot.index,
        pid = ?client.pid(),
        "ferridriver worker failed health check; restarting"
      );
      self.mark_slot_failed(slot, &client).await;
    }
    self.recover_slot_if_due(slot).await;
  }

  async fn recover_slot_if_due(&self, slot: &Arc<WorkerSlot>) {
    if self.shutting_down.load(Ordering::Acquire) {
      return;
    }
    let stale_client = {
      let guard = slot.inner.lock();
      guard.client.as_ref().filter(|client| !client.is_alive()).cloned()
    };
    if let Some(client) = stale_client {
      self.mark_slot_failed(slot, &client).await;
    }
    let due = {
      let guard = slot.inner.lock();
      guard.client.is_none() && guard.next_retry_at.is_none_or(|at| Instant::now() >= at)
    };
    if due {
      self.ensure_slot_running(slot).await;
    }
  }

  async fn mark_slot_failed(&self, slot: &Arc<WorkerSlot>, failed: &Arc<WorkerClient>) {
    let should_terminate = {
      let _guard = slot.lifecycle.lock().await;
      let mut inner = slot.inner.lock();
      let matches = inner
        .client
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, failed));
      if matches {
        inner.client = None;
        inner.consecutive_failures = inner.consecutive_failures.saturating_add(1);
        let delay = self.backoff_for(inner.consecutive_failures);
        inner.next_retry_at = Some(Instant::now() + delay);
        true
      } else {
        false
      }
    };
    if should_terminate {
      failed.terminate().await;
      self.wake.notify_one();
    }
  }

  async fn ensure_slot_running(&self, slot: &Arc<WorkerSlot>) {
    let _guard = slot.lifecycle.lock().await;
    if self.shutting_down.load(Ordering::Acquire) {
      return;
    }
    {
      let inner = slot.inner.lock();
      if inner.client.as_ref().is_some_and(|client| client.is_alive()) {
        return;
      }
    }

    match self.factory.spawn(slot.index).await {
      Ok(client) => {
        if self.shutting_down.load(Ordering::Acquire) {
          client.terminate().await;
          return;
        }
        let exit_notify = client.exit_notify();
        let wake = self.wake.clone();
        let stop = self.stop.clone();
        tokio::spawn(async move {
          tokio::select! {
            () = exit_notify.notified() => wake.notify_one(),
            () = stop.cancelled() => {},
          }
        });

        let mut inner = slot.inner.lock();
        if inner.started_once {
          inner.restarts = inner.restarts.saturating_add(1);
        } else {
          inner.started_once = true;
        }
        inner.consecutive_failures = 0;
        inner.next_retry_at = None;
        let pid = client.pid();
        let restarts = inner.restarts;
        inner.client = Some(client);
        tracing::info!(slot = slot.index, pid = ?pid, restarts, "ferridriver worker ready");
      },
      Err(err) => {
        let (failures, delay) = {
          let mut inner = slot.inner.lock();
          inner.consecutive_failures = inner.consecutive_failures.saturating_add(1);
          let delay = self.backoff_for(inner.consecutive_failures);
          inner.next_retry_at = Some(Instant::now() + delay);
          (inner.consecutive_failures, delay)
        };
        tracing::warn!(
          slot = slot.index,
          failures,
          retry_ms = delay.as_millis(),
          error = %err,
          "failed to spawn ferridriver worker; backing off"
        );
      },
    }
  }

  fn backoff_for(&self, consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(16);
    self
      .config
      .initial_backoff
      .saturating_mul(1u32 << shift)
      .min(self.config.max_backoff)
  }
}

fn should_fallback(err: &ClientError) -> bool {
  matches!(
    err,
    ClientError::Spawn(_)
      | ClientError::Protocol(_)
      | ClientError::WorkerExited(_)
      | ClientError::Remote {
        code: super::client::WorkerErrorCode::UnknownVerb | super::client::WorkerErrorCode::Draining,
        ..
      }
  )
}

fn map_worker_error(err: ClientError) -> ferricheck_exec::worker::WorkerCallError {
  use super::client::WorkerErrorCode;
  use ferricheck_exec::worker::WorkerCallError;
  match err {
    ClientError::Timeout { deadline, .. } => WorkerCallError::Timeout { deadline },
    ClientError::Cancelled { .. } => WorkerCallError::Cancelled,
    ClientError::Remote {
      code: WorkerErrorCode::CompileError,
      message,
      ..
    } => WorkerCallError::CompileError(message),
    ClientError::Remote {
      code: WorkerErrorCode::ExecutionError,
      message,
      ..
    } => WorkerCallError::ExecutionError(message),
    other => WorkerCallError::Platform(other.to_string()),
  }
}

impl ferricheck_exec::worker::WarmWorkerPool for ProcessWorkerPool {
  fn run_test<'a>(
    &'a self,
    args: ferricheck_exec::worker::JobRunTestArgs,
    secrets: &'a crate::secrets::Secrets,
    reporter_tx: tokio::sync::mpsc::Sender<serde_json::Value>,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> ferricheck_exec::worker::BoxFuture<'a, Option<Result<serde_json::Value, ferricheck_exec::worker::WorkerCallError>>>
  {
    Box::pin(async move {
      if !self.supports_worker().await {
        return None;
      }
      let worker = self.acquire()?;
      let (event_tx, mut event_rx) = tokio::sync::mpsc::channel::<super::client::WorkerEvent>(256);
      let forward = tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
          if let super::client::WorkerEventPayload::Reporter { data } = event.payload
            && reporter_tx.send(data).await.is_err()
          {
            break;
          }
        }
      });
      let result = worker
        .run_test(&args, Arc::new(secrets.clone()), Some(event_tx), timeout, stop)
        .await;
      let _ = forward.await;
      match result {
        Ok(value) => Some(Ok(value)),
        Err(err) if should_fallback(&err) => {
          tracing::debug!(error = %err, "warm worker run_test failed; falling back to cold CLI");
          None
        },
        Err(err) => Some(Err(map_worker_error(err))),
      }
    })
  }

  fn audit<'a>(
    &'a self,
    args: ferricheck_exec::worker::JobAuditArgs,
    secrets: &'a crate::secrets::Secrets,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> ferricheck_exec::worker::BoxFuture<'a, Option<Result<serde_json::Value, ferricheck_exec::worker::WorkerCallError>>>
  {
    Box::pin(async move {
      if !self.supports_worker().await {
        return None;
      }
      let worker = self.acquire()?;
      match worker
        .audit(&args, Arc::new(secrets.clone()), None, timeout, stop)
        .await
      {
        Ok(value) => Some(Ok(value)),
        Err(err) if should_fallback(&err) => {
          tracing::debug!(error = %err, "warm worker audit failed; falling back to cold CLI");
          None
        },
        Err(err) => Some(Err(map_worker_error(err))),
      }
    })
  }

  fn heap_check<'a>(
    &'a self,
    args: ferricheck_exec::worker::JobHeapCheckArgs,
    secrets: &'a crate::secrets::Secrets,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> ferricheck_exec::worker::BoxFuture<'a, Option<Result<serde_json::Value, ferricheck_exec::worker::WorkerCallError>>>
  {
    Box::pin(async move {
      if !self.supports_worker().await {
        return None;
      }
      let worker = self.acquire()?;
      match worker
        .heap_check(&args, Arc::new(secrets.clone()), None, timeout, stop)
        .await
      {
        Ok(value) => Some(Ok(value)),
        Err(err) if should_fallback(&err) => {
          tracing::debug!(error = %err, "warm worker heap_check failed; falling back to cold CLI");
          None
        },
        Err(err) => Some(Err(map_worker_error(err))),
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::AtomicU32;

  use tokio::io::{AsyncWriteExt as _, BufReader};

  use super::*;
  use crate::worker::client::{
    MAX_FRAME_BYTES, WorkerCommand, WorkerFrame, WorkerResponse, WorkerVerb, encode_nul_frame, read_nul_frame,
  };

  #[derive(Clone, Copy)]
  struct MockServerControl {
    drop_after_pings: Option<u32>,
    hang_pings: bool,
  }

  fn spawn_mock_client(ctrl: MockServerControl) -> (Arc<WorkerClient>, CancellationToken) {
    let (client_io, server_io) = tokio::io::duplex(32 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, mut server_write) = tokio::io::split(server_io);
    let kill = CancellationToken::new();
    let server_kill = kill.clone();

    tokio::spawn(async move {
      let mut reader = BufReader::new(server_read);
      let mut pings = 0u32;
      loop {
        let frame = tokio::select! {
          () = server_kill.cancelled() => break,
          read = read_nul_frame(&mut reader, MAX_FRAME_BYTES) => match read {
            Ok(Some(bytes)) => bytes,
            _ => break,
          },
        };
        let cmd: WorkerCommand = serde_json::from_slice(&frame).unwrap();
        match cmd.verb {
          WorkerVerb::Ping => {
            pings += 1;
            if ctrl.hang_pings {
              // Hang until cancelled so health check times out.
              server_kill.cancelled().await;
              break;
            }
            if ctrl.drop_after_pings.is_some_and(|limit| pings > limit) {
              break;
            }
            let resp = WorkerFrame::Response(WorkerResponse {
              id: cmd.id,
              ok: true,
              result: Some(serde_json::json!({
                "ok": true,
                "version": "0.9.0",
                "pid": 1234,
                "protocol": crate::worker::WORKER_PROTOCOL_VERSION,
              })),
              error: None,
            });
            let _ = server_write
              .write_all(&encode_nul_frame(&resp, MAX_FRAME_BYTES).unwrap())
              .await;
          },
          WorkerVerb::Shutdown => {
            let resp = WorkerFrame::Response(WorkerResponse {
              id: cmd.id,
              ok: true,
              result: Some(serde_json::json!({ "ok": true })),
              error: None,
            });
            let _ = server_write
              .write_all(&encode_nul_frame(&resp, MAX_FRAME_BYTES).unwrap())
              .await;
            break;
          },
          _ => {
            let resp = WorkerFrame::Response(WorkerResponse {
              id: cmd.id,
              ok: true,
              result: Some(serde_json::json!({ "ok": true })),
              error: None,
            });
            let _ = server_write
              .write_all(&encode_nul_frame(&resp, MAX_FRAME_BYTES).unwrap())
              .await;
          },
        }
      }
    });

    (
      WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES),
      kill,
    )
  }

  struct ScriptedFactory {
    supported: bool,
    spawns: AtomicU32,
    fail_spawns: AtomicU32,
    hang_first_worker: AtomicBool,
    kills: Mutex<Vec<CancellationToken>>,
  }

  impl ScriptedFactory {
    fn new(supported: bool) -> Arc<Self> {
      Arc::new(Self {
        supported,
        spawns: AtomicU32::new(0),
        fail_spawns: AtomicU32::new(0),
        hang_first_worker: AtomicBool::new(false),
        kills: Mutex::new(Vec::new()),
      })
    }
  }

  impl WorkerFactory for ScriptedFactory {
    fn probe_support(&self) -> BoxFuture<'_, bool> {
      Box::pin(async move { self.supported })
    }

    fn spawn(&self, _slot: usize) -> BoxFuture<'_, Result<Arc<WorkerClient>, ClientError>> {
      Box::pin(async move {
        let count = self.spawns.fetch_add(1, Ordering::SeqCst);
        let remaining_failures = self.fail_spawns.load(Ordering::SeqCst);
        if remaining_failures > 0 {
          self.fail_spawns.fetch_sub(1, Ordering::SeqCst);
          return Err(ClientError::Spawn("simulated boot failure".into()));
        }
        let hang = count == 0 && self.hang_first_worker.swap(false, Ordering::SeqCst);
        let (client, kill) = spawn_mock_client(MockServerControl {
          drop_after_pings: None,
          hang_pings: hang,
        });
        self.kills.lock().push(kill);
        Ok(client)
      })
    }
  }

  #[tokio::test]
  async fn unsupported_binary_falls_back_cleanly_without_spawning() {
    let factory = ScriptedFactory::new(false);
    let pool = ProcessWorkerPool::with_factory(WorkerPoolConfig::default(), factory.clone());

    assert!(!pool.supports_worker().await);
    assert!(!pool.start().await);
    assert!(!pool.is_available());
    assert!(pool.acquire().is_none());
    assert_eq!(factory.spawns.load(Ordering::SeqCst), 0);
    pool.shutdown().await;
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn probe_worker_support_distinguishes_old_and_new_binaries() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("ferricheck-worker-probe-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();

    let old_bin = dir.join("ferridriver-old");
    std::fs::write(
      &old_bin,
      "#!/bin/sh\necho 'error: unrecognized subcommand worker' >&2\nexit 2\n",
    )
    .unwrap();
    std::fs::set_permissions(&old_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let new_bin = dir.join("ferridriver-new");
    std::fs::write(
      &new_bin,
      "#!/bin/sh\nif [ \"$1\" = \"worker\" ] && [ \"$2\" = \"--help\" ]; then\n  echo 'Usage: ferridriver worker --stdio --exit-with-stdin'\n  exit 0\nfi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(!probe_worker_support(&old_bin).await);
    assert!(probe_worker_support(&new_bin).await);
    assert!(!probe_worker_support(&dir.join("missing-binary")).await);

    let _ = std::fs::remove_dir_all(&dir);
  }

  #[tokio::test]
  async fn pool_restarts_crashed_worker_with_backoff_and_shuts_down_cleanly() {
    let factory = ScriptedFactory::new(true);
    let config = WorkerPoolConfig {
      size: 2,
      health_check_interval: Duration::from_secs(60),
      health_check_timeout: Duration::from_millis(100),
      initial_backoff: Duration::from_millis(25),
      max_backoff: Duration::from_millis(200),
      shutdown_timeout: Duration::from_secs(2),
      ..WorkerPoolConfig::default()
    };
    let pool = ProcessWorkerPool::with_factory(config, factory.clone());
    assert!(pool.start().await);
    assert!(pool.is_available());
    assert_eq!(factory.spawns.load(Ordering::SeqCst), 2);

    // Simulate one failed respawn before recovery succeeds.
    factory.fail_spawns.store(1, Ordering::SeqCst);

    // Crash the first worker.
    factory.kills.lock()[0].cancel();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
      let snaps = pool.slot_snapshots();
      if snaps.iter().all(|snap| snap.healthy) && snaps.iter().any(|snap| snap.restarts >= 1) {
        break;
      }
      assert!(Instant::now() < deadline, "worker did not recover: {snaps:?}");
      tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Acquire must return a healthy worker that answers ping.
    let worker = pool.acquire().unwrap();
    let pong = worker.ping(Duration::from_secs(1)).await.unwrap();
    assert!(pong.ok);
    assert_eq!(pong.protocol, crate::worker::WORKER_PROTOCOL_VERSION);

    pool.shutdown().await;
    assert!(!pool.is_available());
    assert!(pool.acquire().is_none());
  }

  #[tokio::test]
  async fn failed_health_check_ping_recycles_hung_worker() {
    let factory = ScriptedFactory::new(true);
    factory.hang_first_worker.store(true, Ordering::SeqCst);
    let config = WorkerPoolConfig {
      size: 1,
      health_check_interval: Duration::from_secs(60),
      health_check_timeout: Duration::from_millis(60),
      initial_backoff: Duration::from_millis(20),
      max_backoff: Duration::from_millis(100),
      shutdown_timeout: Duration::from_secs(2),
      ..WorkerPoolConfig::default()
    };
    let pool = ProcessWorkerPool::with_factory(config, factory.clone());
    assert!(pool.start().await);
    assert_eq!(factory.spawns.load(Ordering::SeqCst), 1);

    // Explicit health check catches the hung worker and schedules replacement.
    pool.health_check_now().await;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
      let snaps = pool.slot_snapshots();
      if snaps[0].healthy && snaps[0].restarts >= 1 {
        break;
      }
      assert!(Instant::now() < deadline, "hung worker was not replaced: {snaps:?}");
      tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let fresh = pool.acquire().unwrap();
    assert!(fresh.ping(Duration::from_secs(1)).await.is_ok());
    pool.shutdown().await;
  }
}
