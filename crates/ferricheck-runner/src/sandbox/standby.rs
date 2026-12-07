//! Single-tenant warm standby sandbox pool for `Isolation::Sandbox`.
//!
//! Pre-boots empty sandbox containers (zero customer files, zero secrets, zero
//! tenant identity, no egress attached) up to `FERRICHECK_SANDBOX_WARM_STANDBY`
//! (default `0`, preserving existing cold-start behavior unless enabled).
//!
//! **Multi-tenant isolation invariant:** containers are strictly single-use and
//! are **never** returned to the pool. Once [`StandbyPool::acquire`] hands a
//! [`StandbyLease`] to a job, that job owns the container exclusively and
//! unconditionally destroys it on completion, cancellation, failure, or drop.

use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Container, Runtime};

/// Default idle lifetime before an unclaimed standby sandbox is destroyed and recycled.
const DEFAULT_IDLE_TTL_SECS: u64 = 300;

/// Minimum interval for the default idle TTL reaper loop.
const MIN_REAP_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum interval for the default idle TTL reaper loop.
const MAX_REAP_INTERVAL: Duration = Duration::from_secs(30);

/// Initial backoff after a standby pre-boot failure.
const INITIAL_BOOT_BACKOFF: Duration = Duration::from_secs(1);

/// Maximum backoff after repeated standby pre-boot failures.
const MAX_BOOT_BACKOFF: Duration = Duration::from_secs(30);

/// Boxed `Send` future alias used by [`StandbySandbox`] and [`StandbySpawner`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Configuration for the warm standby sandbox pool.
#[derive(Debug, Clone, clap::Args)]
pub struct StandbyConfig {
  /// Number of pre-booted empty sandbox containers kept ready for single-use
  /// handoff. `0` disables pre-warming (default cold-start behavior).
  #[arg(
    long = "sandbox-warm-standby",
    env = "FERRICHECK_SANDBOX_WARM_STANDBY",
    default_value_t = 0
  )]
  pub warm_standby: usize,

  /// Maximum seconds an unclaimed empty standby container may wait before the
  /// idle TTL reaper destroys and replaces it.
  #[arg(
    long = "sandbox-standby-ttl-secs",
    env = "FERRICHECK_SANDBOX_STANDBY_TTL_SECS",
    default_value_t = DEFAULT_IDLE_TTL_SECS
  )]
  pub idle_ttl_secs: u64,
}

impl Default for StandbyConfig {
  fn default() -> Self {
    Self {
      warm_standby: 0,
      idle_ttl_secs: DEFAULT_IDLE_TTL_SECS,
    }
  }
}

impl StandbyConfig {
  /// Whether warm standby pre-booting is enabled.
  #[must_use]
  pub const fn is_enabled(&self) -> bool {
    self.warm_standby > 0
  }

  /// Idle TTL duration for unclaimed standby containers.
  #[must_use]
  pub const fn idle_ttl(&self) -> Duration {
    Duration::from_secs(self.idle_ttl_secs)
  }
}

/// Tuning parameters for [`StandbyPool`], separating sub-second test intervals
/// from production CLI flags.
#[derive(Debug, Clone)]
pub struct StandbyPoolOptions {
  pub warm_standby: usize,
  pub idle_ttl: Duration,
  pub reap_interval: Duration,
  pub initial_boot_backoff: Duration,
  pub max_boot_backoff: Duration,
}

impl From<&StandbyConfig> for StandbyPoolOptions {
  fn from(config: &StandbyConfig) -> Self {
    let idle_ttl = config.idle_ttl();
    let reap_interval = (idle_ttl / 4).clamp(MIN_REAP_INTERVAL, MAX_REAP_INTERVAL);
    Self {
      warm_standby: config.warm_standby,
      idle_ttl,
      reap_interval,
      initial_boot_backoff: INITIAL_BOOT_BACKOFF,
      max_boot_backoff: MAX_BOOT_BACKOFF,
    }
  }
}

/// A pre-booted empty sandbox container managed by [`StandbyPool`] while idle
/// and owned by a single job once handed out via [`StandbyLease`].
pub trait StandbySandbox: Send + Sync + 'static {
  /// Container or pod identifier for diagnostics.
  fn id(&self) -> &str;

  /// Host-side empty scratch directory mounted into the sandbox (`0700`).
  fn work_dir(&self) -> &Path;

  /// Non-blocking liveness check performed before handing the sandbox to a job.
  fn is_alive(&self) -> bool;

  /// Unconditionally destroys the sandbox container and removes its scratch dir.
  fn destroy(&self) -> BoxFuture<'_, ()>;
}

/// Factory that pre-boots empty standby sandboxes containing zero tenant files,
/// zero secrets, and zero tenant identity.
pub trait StandbySpawner: Send + Sync + 'static {
  type Sandbox: StandbySandbox;

  /// Boots one fresh empty standby sandbox.
  fn boot_empty(&self) -> BoxFuture<'_, anyhow::Result<Self::Sandbox>>;
}

/// Real [`StandbySandbox`] backed by [`Container`] and an empty `0700` host directory.
pub struct RuntimeStandbySandbox {
  container: Arc<Container>,
  work_dir: PathBuf,
  created_at: Instant,
  deadline: Duration,
  destroyed: AtomicBool,
}

impl RuntimeStandbySandbox {
  /// Returns the underlying sandbox [`Container`] for single-job execution.
  #[must_use]
  pub fn container(&self) -> &Arc<Container> {
    &self.container
  }
}

impl StandbySandbox for RuntimeStandbySandbox {
  fn id(&self) -> &str {
    self.container.name()
  }

  fn work_dir(&self) -> &Path {
    &self.work_dir
  }

  fn is_alive(&self) -> bool {
    !self.destroyed.load(Ordering::Acquire) && self.created_at.elapsed() < self.deadline
  }

  fn destroy(&self) -> BoxFuture<'_, ()> {
    Box::pin(async move {
      if self.destroyed.swap(true, Ordering::AcqRel) {
        return;
      }
      self.container.destroy().await;
      let _ = tokio::fs::remove_dir_all(&self.work_dir).await;
    })
  }
}

/// Real [`StandbySpawner`] that boots empty containers via [`Runtime::start_standby`].
pub struct RuntimeStandbySpawner {
  runtime: Arc<Runtime>,
  standby_root: PathBuf,
  idle_ttl: Duration,
}

impl RuntimeStandbySpawner {
  #[must_use]
  pub const fn new(runtime: Arc<Runtime>, standby_root: PathBuf, idle_ttl: Duration) -> Self {
    Self {
      runtime,
      standby_root,
      idle_ttl,
    }
  }
}

impl StandbySpawner for RuntimeStandbySpawner {
  type Sandbox = RuntimeStandbySandbox;

  fn boot_empty(&self) -> BoxFuture<'_, anyhow::Result<Self::Sandbox>> {
    Box::pin(async move {
      let dir = self.standby_root.join(format!("standby-{}", Uuid::now_v7()));
      create_private_dir(&dir).await?;
      let created_at = Instant::now();
      match self.runtime.start_standby(&dir, self.idle_ttl).await {
        Ok(container) => Ok(RuntimeStandbySandbox {
          container,
          work_dir: dir,
          created_at,
          deadline: self.idle_ttl,
          destroyed: AtomicBool::new(false),
        }),
        Err(error) => {
          let _ = tokio::fs::remove_dir_all(&dir).await;
          Err(error)
        },
      }
    })
  }
}

async fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  tokio::fs::create_dir_all(dir).await?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
  }
  Ok(())
}

/// Single-use ownership handle for an acquired standby sandbox.
///
/// There is intentionally no method to return a [`StandbyLease`] back to
/// [`StandbyPool`]. Call [`Self::destroy`] when the job finishes; dropping the
/// lease without calling [`Self::destroy`] triggers an asynchronous best-effort
/// teardown as a safety net so containers cannot leak.
pub struct StandbyLease<S: StandbySandbox> {
  sandbox: Option<Arc<S>>,
  idle_duration: Duration,
}

impl<S: StandbySandbox> StandbyLease<S> {
  /// The exclusively owned sandbox container.
  #[must_use]
  pub fn sandbox(&self) -> &S {
    // Invariant: `self.sandbox` is always `Some` until `destroy(self)` consumes
    // the lease by value or `Drop` runs.
    match &self.sandbox {
      Some(sandbox) => sandbox,
      None => unreachable!("StandbyLease::sandbox called after consumption"),
    }
  }

  /// Container or pod identifier.
  #[must_use]
  pub fn id(&self) -> &str {
    self.sandbox().id()
  }

  /// Empty host scratch directory mounted inside the container.
  #[must_use]
  pub fn work_dir(&self) -> &Path {
    self.sandbox().work_dir()
  }

  /// How long this container waited idle in the standby pool before handoff.
  #[must_use]
  pub const fn idle_duration(&self) -> Duration {
    self.idle_duration
  }

  /// Unconditionally destroys the container and removes its scratch directory.
  pub async fn destroy(mut self) {
    if let Some(sandbox) = self.sandbox.take() {
      sandbox.destroy().await;
    }
  }
}

impl<S: StandbySandbox> Drop for StandbyLease<S> {
  fn drop(&mut self) {
    if let Some(sandbox) = self.sandbox.take()
      && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
      handle.spawn(async move {
        sandbox.destroy().await;
      });
    }
  }
}

/// Point-in-time counters for [`StandbyPool`] observability and testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandbyStats {
  pub target: usize,
  pub ready: usize,
  pub booting: usize,
  pub hits: u64,
  pub misses: u64,
  pub booted: u64,
  pub boot_failures: u64,
  pub reaped_idle: u64,
  pub reaped_dead: u64,
  pub shutdown_destroyed: u64,
}

struct StandbyEntry<S: StandbySandbox> {
  sandbox: Arc<S>,
  created_at: Instant,
}

struct Metrics {
  booting: AtomicUsize,
  hits: AtomicU64,
  misses: AtomicU64,
  booted: AtomicU64,
  boot_failures: AtomicU64,
  reaped_idle: AtomicU64,
  reaped_dead: AtomicU64,
  shutdown_destroyed: AtomicU64,
}

impl Default for Metrics {
  fn default() -> Self {
    Self {
      booting: AtomicUsize::new(0),
      hits: AtomicU64::new(0),
      misses: AtomicU64::new(0),
      booted: AtomicU64::new(0),
      boot_failures: AtomicU64::new(0),
      reaped_idle: AtomicU64::new(0),
      reaped_dead: AtomicU64::new(0),
      shutdown_destroyed: AtomicU64::new(0),
    }
  }
}

struct BackgroundTasks {
  replenisher: Option<JoinHandle<()>>,
  reaper: Option<JoinHandle<()>>,
}

/// Pool of pre-booted empty single-use sandbox containers.
pub struct StandbyPool<S: StandbySandbox> {
  options: StandbyPoolOptions,
  spawner: Arc<dyn StandbySpawner<Sandbox = S>>,
  ready: Mutex<VecDeque<StandbyEntry<S>>>,
  metrics: Metrics,
  started: AtomicBool,
  shutting_down: AtomicBool,
  stop: CancellationToken,
  replenish: Arc<Notify>,
  tasks: tokio::sync::Mutex<BackgroundTasks>,
}

impl StandbyPool<RuntimeStandbySandbox> {
  /// Creates a standby pool backed by [`Runtime`] containers under `standby_root`.
  #[must_use]
  pub fn for_runtime(config: &StandbyConfig, runtime: Arc<Runtime>, standby_root: PathBuf) -> Arc<Self> {
    let options = StandbyPoolOptions::from(config);
    let spawner = Arc::new(RuntimeStandbySpawner::new(runtime, standby_root, options.idle_ttl));
    Self::with_spawner(options, spawner)
  }
}

impl<S: StandbySandbox> StandbyPool<S> {
  /// Creates a standby pool with a custom [`StandbySpawner`].
  #[must_use]
  pub fn with_spawner(options: StandbyPoolOptions, spawner: Arc<dyn StandbySpawner<Sandbox = S>>) -> Arc<Self> {
    Arc::new(Self {
      ready: Mutex::new(VecDeque::with_capacity(options.warm_standby)),
      options,
      spawner,
      metrics: Metrics::default(),
      started: AtomicBool::new(false),
      shutting_down: AtomicBool::new(false),
      stop: CancellationToken::new(),
      replenish: Arc::new(Notify::new()),
      tasks: tokio::sync::Mutex::new(BackgroundTasks {
        replenisher: None,
        reaper: None,
      }),
    })
  }

  /// Starts the background replenisher and idle TTL reaper tasks when
  /// `warm_standby > 0`. No-op when disabled or already started.
  pub async fn start(self: &Arc<Self>) {
    if self.options.warm_standby == 0 || self.shutting_down.load(Ordering::Acquire) {
      return;
    }
    if self.started.swap(true, Ordering::AcqRel) {
      return;
    }

    let replenisher_pool = self.clone();
    let replenisher = tokio::spawn(async move {
      replenisher_pool.replenish_loop().await;
    });

    let reaper_pool = self.clone();
    let reaper = tokio::spawn(async move {
      reaper_pool.reaper_loop().await;
    });

    let mut tasks = self.tasks.lock().await;
    tasks.replenisher = Some(replenisher);
    tasks.reaper = Some(reaper);
    drop(tasks);

    self.replenish.notify_one();
  }

  /// Non-blocking alias for [`Self::acquire`]: claims one pre-booted single-use
  /// standby sandbox in O(1) time (<1ms), or returns `None` when disabled or empty.
  #[must_use]
  pub fn try_acquire(&self) -> Option<StandbyLease<S>> {
    self.acquire()
  }

  /// Pops one ready, healthy, non-expired empty container in O(1) time (<1ms)
  /// and triggers background replenishment. Returns `None` when disabled,
  /// shutting down, or empty so the caller falls back transparently to cold start.
  ///
  /// The returned [`StandbyLease`] is single-use and can never be returned.
  #[must_use]
  pub fn acquire(&self) -> Option<StandbyLease<S>> {
    if self.options.warm_standby == 0 || self.shutting_down.load(Ordering::Acquire) {
      self.metrics.misses.fetch_add(1, Ordering::Relaxed);
      return None;
    }

    let mut expired = Vec::new();
    let mut dead = Vec::new();
    let mut chosen = None;

    {
      let mut ready = self.ready.lock();
      while let Some(entry) = ready.pop_front() {
        let idle_duration = entry.created_at.elapsed();
        if idle_duration >= self.options.idle_ttl {
          expired.push(entry.sandbox);
          continue;
        }
        if !entry.sandbox.is_alive() {
          dead.push(entry.sandbox);
          continue;
        }
        chosen = Some(StandbyLease {
          sandbox: Some(entry.sandbox),
          idle_duration,
        });
        break;
      }
    }

    if !expired.is_empty() {
      self
        .metrics
        .reaped_idle
        .fetch_add(expired.len() as u64, Ordering::Relaxed);
      spawn_destroy_all(expired);
    }
    if !dead.is_empty() {
      self.metrics.reaped_dead.fetch_add(dead.len() as u64, Ordering::Relaxed);
      spawn_destroy_all(dead);
    }

    if chosen.is_some() {
      self.metrics.hits.fetch_add(1, Ordering::Relaxed);
      self.replenish.notify_one();
    } else {
      self.metrics.misses.fetch_add(1, Ordering::Relaxed);
      self.replenish.notify_one();
    }
    chosen
  }

  /// Reaps all expired or unhealthy containers currently sitting in the standby
  /// queue and triggers background replenishment.
  pub async fn reap_idle_now(&self) -> usize {
    let mut to_destroy = Vec::new();
    let mut expired_count = 0u64;
    let mut dead_count = 0u64;
    {
      let mut ready = self.ready.lock();
      let mut kept = VecDeque::with_capacity(ready.len());
      while let Some(entry) = ready.pop_front() {
        if entry.created_at.elapsed() >= self.options.idle_ttl {
          expired_count += 1;
          to_destroy.push(entry.sandbox);
        } else if !entry.sandbox.is_alive() {
          dead_count += 1;
          to_destroy.push(entry.sandbox);
        } else {
          kept.push_back(entry);
        }
      }
      *ready = kept;
    }

    let removed = to_destroy.len();
    if expired_count > 0 {
      self.metrics.reaped_idle.fetch_add(expired_count, Ordering::Relaxed);
    }
    if dead_count > 0 {
      self.metrics.reaped_dead.fetch_add(dead_count, Ordering::Relaxed);
    }
    if removed > 0 {
      tracing::debug!(
        expired = expired_count,
        dead = dead_count,
        "reaping aged or unhealthy standby sandboxes"
      );
      destroy_all(to_destroy).await;
      if !self.shutting_down.load(Ordering::Acquire) {
        self.replenish.notify_one();
      }
    }
    removed
  }

  /// Point-in-time pool metrics.
  #[must_use]
  pub fn stats(&self) -> StandbyStats {
    StandbyStats {
      target: self.options.warm_standby,
      ready: self.ready.lock().len(),
      booting: self.metrics.booting.load(Ordering::Relaxed),
      hits: self.metrics.hits.load(Ordering::Relaxed),
      misses: self.metrics.misses.load(Ordering::Relaxed),
      booted: self.metrics.booted.load(Ordering::Relaxed),
      boot_failures: self.metrics.boot_failures.load(Ordering::Relaxed),
      reaped_idle: self.metrics.reaped_idle.load(Ordering::Relaxed),
      reaped_dead: self.metrics.reaped_dead.load(Ordering::Relaxed),
      shutdown_destroyed: self.metrics.shutdown_destroyed.load(Ordering::Relaxed),
    }
  }

  /// Stops replenishment and reaping, waits for any in-flight boots to settle
  /// and clean up, and unconditionally destroys every standby container held
  /// by the pool. Idempotent.
  pub async fn shutdown(&self) {
    if self.shutting_down.swap(true, Ordering::AcqRel) {
      return;
    }
    self.stop.cancel();
    self.replenish.notify_waiters();

    // Immediately drain and destroy currently ready containers so runner exit
    // doesn't wait on slow in-flight boots before reclaiming them.
    let initial_ready = self.drain_ready();
    let initial_count = initial_ready.len() as u64;
    if !initial_ready.is_empty() {
      self
        .metrics
        .shutdown_destroyed
        .fetch_add(initial_count, Ordering::Relaxed);
      destroy_all(initial_ready).await;
    }

    let (replenisher, reaper) = {
      let mut tasks = self.tasks.lock().await;
      (tasks.replenisher.take(), tasks.reaper.take())
    };
    if let Some(handle) = replenisher {
      let _ = handle.await;
    }
    if let Some(handle) = reaper {
      let _ = handle.await;
    }

    // Drain any container pushed right as shutdown raced with replenishment.
    let leftover = self.drain_ready();
    if !leftover.is_empty() {
      self
        .metrics
        .shutdown_destroyed
        .fetch_add(leftover.len() as u64, Ordering::Relaxed);
      destroy_all(leftover).await;
    }
  }

  fn drain_ready(&self) -> Vec<Arc<S>> {
    let mut ready = self.ready.lock();
    ready.drain(..).map(|entry| entry.sandbox).collect()
  }

  async fn replenish_loop(self: Arc<Self>) {
    let mut in_flight: JoinSet<Result<S, anyhow::Error>> = JoinSet::new();
    let mut consecutive_failures: u32 = 0;
    let mut next_boot_allowed = Instant::now();

    loop {
      if self.stop.is_cancelled() {
        break;
      }

      // Launch boots up to `warm_standby` target if not in failure backoff.
      let now = Instant::now();
      if now >= next_boot_allowed {
        let ready_len = self.ready.lock().len();
        let deficit = self
          .options
          .warm_standby
          .saturating_sub(ready_len.saturating_add(in_flight.len()));
        for _ in 0..deficit {
          let spawner = self.spawner.clone();
          self.metrics.booting.fetch_add(1, Ordering::Relaxed);
          in_flight.spawn(async move { spawner.boot_empty().await });
        }
      }

      let backoff_sleep = next_boot_allowed.checked_duration_since(Instant::now());
      tokio::select! {
        () = self.stop.cancelled() => break,
        Some(outcome) = in_flight.join_next(), if !in_flight.is_empty() => {
          self.metrics.booting.fetch_sub(1, Ordering::Relaxed);
          self.handle_boot_outcome(outcome, &mut consecutive_failures, &mut next_boot_allowed).await;
        },
        () = self.replenish.notified() => {},
        () = async {
          if let Some(wait) = backoff_sleep {
            tokio::time::sleep(wait).await;
          } else {
            std::future::pending::<()>().await;
          }
        } => {},
      }
    }

    // Shutdown drain: wait for any in-flight boot and destroy whatever it produced
    // so zero containers leak when the runner stops mid-boot.
    while let Some(outcome) = in_flight.join_next().await {
      self.metrics.booting.fetch_sub(1, Ordering::Relaxed);
      if let Ok(Ok(sandbox)) = outcome {
        self.metrics.booted.fetch_add(1, Ordering::Relaxed);
        self.metrics.shutdown_destroyed.fetch_add(1, Ordering::Relaxed);
        sandbox.destroy().await;
      }
    }
  }

  async fn handle_boot_outcome(
    &self,
    outcome: Result<Result<S, anyhow::Error>, tokio::task::JoinError>,
    consecutive_failures: &mut u32,
    next_boot_allowed: &mut Instant,
  ) {
    match outcome {
      Ok(Ok(sandbox)) => {
        *consecutive_failures = 0;
        *next_boot_allowed = Instant::now();
        self.metrics.booted.fetch_add(1, Ordering::Relaxed);
        let sandbox = Arc::new(sandbox);
        if self.shutting_down.load(Ordering::Acquire) {
          self.metrics.shutdown_destroyed.fetch_add(1, Ordering::Relaxed);
          sandbox.destroy().await;
          return;
        }
        let overflow = {
          let mut ready = self.ready.lock();
          if ready.len() >= self.options.warm_standby {
            true
          } else {
            tracing::debug!(
              container = sandbox.id(),
              ready = ready.len() + 1,
              "standby sandbox ready"
            );
            ready.push_back(StandbyEntry {
              sandbox: sandbox.clone(),
              created_at: Instant::now(),
            });
            false
          }
        };
        if overflow {
          sandbox.destroy().await;
        }
      },
      Ok(Err(error)) => {
        self.metrics.boot_failures.fetch_add(1, Ordering::Relaxed);
        *consecutive_failures = consecutive_failures.saturating_add(1);
        let shift = consecutive_failures.saturating_sub(1).min(16);
        let delay = self
          .options
          .initial_boot_backoff
          .saturating_mul(1u32 << shift)
          .min(self.options.max_boot_backoff);
        *next_boot_allowed = Instant::now() + delay;
        tracing::warn!(
          failures = *consecutive_failures,
          retry_ms = delay.as_millis(),
          error = %format!("{error:#}"),
          "pre-booting empty standby sandbox failed"
        );
      },
      Err(join_err) => {
        self.metrics.boot_failures.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(error = %join_err, "standby sandbox boot task failed");
      },
    }
  }

  async fn reaper_loop(self: Arc<Self>) {
    loop {
      tokio::select! {
        () = self.stop.cancelled() => return,
        () = tokio::time::sleep(self.options.reap_interval) => {},
      }
      if self.stop.is_cancelled() {
        return;
      }
      let _ = self.reap_idle_now().await;
    }
  }
}

async fn destroy_all<S: StandbySandbox>(sandboxes: Vec<Arc<S>>) {
  let futures = sandboxes.into_iter().map(|sandbox| async move {
    sandbox.destroy().await;
  });
  let _ = futures::future::join_all(futures).await;
}

fn spawn_destroy_all<S: StandbySandbox>(sandboxes: Vec<Arc<S>>) {
  if let Ok(handle) = tokio::runtime::Handle::try_current() {
    handle.spawn(async move {
      destroy_all(sandboxes).await;
    });
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashSet;

  use super::*;

  struct FakeSandbox {
    id: String,
    work_dir: PathBuf,
    alive: Arc<AtomicBool>,
    destroyed: AtomicBool,
    destroyed_ids: Arc<Mutex<Vec<String>>>,
  }

  impl StandbySandbox for FakeSandbox {
    fn id(&self) -> &str {
      &self.id
    }

    fn work_dir(&self) -> &Path {
      &self.work_dir
    }

    fn is_alive(&self) -> bool {
      self.alive.load(Ordering::Acquire) && !self.destroyed.load(Ordering::Acquire)
    }

    fn destroy(&self) -> BoxFuture<'_, ()> {
      Box::pin(async move {
        if !self.destroyed.swap(true, Ordering::AcqRel) {
          self.alive.store(false, Ordering::Release);
          self.destroyed_ids.lock().push(self.id.clone());
        }
      })
    }
  }

  type AliveFlags = Arc<Mutex<Vec<(String, Arc<AtomicBool>)>>>;

  struct FakeSpawner {
    next_id: AtomicU64,
    boot_delay: Duration,
    fail_next: AtomicUsize,
    destroyed_ids: Arc<Mutex<Vec<String>>>,
    alive_flags: AliveFlags,
  }

  impl FakeSpawner {
    fn new(boot_delay: Duration) -> Arc<Self> {
      Arc::new(Self {
        next_id: AtomicU64::new(1),
        boot_delay,
        fail_next: AtomicUsize::new(0),
        destroyed_ids: Arc::new(Mutex::new(Vec::new())),
        alive_flags: Arc::new(Mutex::new(Vec::new())),
      })
    }

    fn destroyed_count(&self) -> usize {
      self.destroyed_ids.lock().len()
    }

    fn kill_container(&self, index: usize) -> String {
      let flags = self.alive_flags.lock();
      let (id, flag) = &flags[index];
      flag.store(false, Ordering::Release);
      id.clone()
    }
  }

  impl StandbySpawner for FakeSpawner {
    type Sandbox = FakeSandbox;

    fn boot_empty(&self) -> BoxFuture<'_, anyhow::Result<Self::Sandbox>> {
      Box::pin(async move {
        if !self.boot_delay.is_zero() {
          tokio::time::sleep(self.boot_delay).await;
        }
        let failures = self.fail_next.load(Ordering::SeqCst);
        if failures > 0 {
          self.fail_next.fetch_sub(1, Ordering::SeqCst);
          anyhow::bail!("simulated runtime error");
        }
        let seq = self.next_id.fetch_add(1, Ordering::SeqCst);
        let id = format!("standby-fake-{seq}");
        let work_dir = PathBuf::from(format!("/tmp/{id}"));
        let alive = Arc::new(AtomicBool::new(true));
        self.alive_flags.lock().push((id.clone(), alive.clone()));
        Ok(FakeSandbox {
          id,
          work_dir,
          alive,
          destroyed: AtomicBool::new(false),
          destroyed_ids: self.destroyed_ids.clone(),
        })
      })
    }
  }

  async fn wait_for_ready<S: StandbySandbox>(pool: &StandbyPool<S>, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
      if pool.stats().ready == target {
        return;
      }
      assert!(
        Instant::now() < deadline,
        "timed out waiting for ready == {target}, stats={:?}",
        pool.stats()
      );
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  }

  #[tokio::test]
  async fn disabled_by_default_zero_warm_standby_never_preboots() {
    let cfg = StandbyConfig::default();
    assert_eq!(cfg.warm_standby, 0);
    assert!(!cfg.is_enabled());

    let spawner = FakeSpawner::new(Duration::ZERO);
    let pool = StandbyPool::with_spawner(StandbyPoolOptions::from(&cfg), spawner.clone());
    pool.start().await;
    tokio::time::sleep(Duration::from_millis(30)).await;

    assert!(pool.acquire().is_none());
    let stats = pool.stats();
    assert_eq!(stats.booted, 0);
    assert_eq!(stats.ready, 0);
    assert_eq!(stats.misses, 1);
    pool.shutdown().await;
  }

  #[tokio::test]
  async fn acquire_is_sub_millisecond_replenishes_and_never_reuses_containers() {
    let spawner = FakeSpawner::new(Duration::from_millis(5));
    let options = StandbyPoolOptions {
      warm_standby: 3,
      idle_ttl: Duration::from_secs(60),
      reap_interval: Duration::from_secs(10),
      initial_boot_backoff: Duration::from_millis(20),
      max_boot_backoff: Duration::from_millis(100),
    };
    let pool = StandbyPool::with_spawner(options, spawner.clone());
    pool.start().await;
    wait_for_ready(&pool, 3).await;

    let mut seen_ids = HashSet::new();
    for _ in 0..5 {
      wait_for_ready(&pool, 3).await;
      let started = Instant::now();
      let lease = pool.acquire().expect("standby container should be ready");
      assert!(
        started.elapsed() < Duration::from_millis(5),
        "acquire should be O(1) fast, took {:?}",
        started.elapsed()
      );
      assert!(
        seen_ids.insert(lease.id().to_owned()),
        "single-use invariant violated: container {} was reused",
        lease.id()
      );
      assert!(lease.work_dir().to_string_lossy().starts_with("/tmp/standby-fake-"));
      // Job owns and unconditionally destroys the container on completion.
      lease.destroy().await;
    }

    assert_eq!(seen_ids.len(), 5);
    assert_eq!(spawner.destroyed_count(), 5);
    // Pool replenishes back to target depth with brand-new containers.
    wait_for_ready(&pool, 3).await;
    let stats = pool.stats();
    assert_eq!(stats.hits, 5);
    assert_eq!(stats.ready, 3);
    assert_eq!(stats.booted, 8);

    // Shutdown destroys all remaining ready standby containers.
    pool.shutdown().await;
    assert_eq!(pool.stats().ready, 0);
    assert_eq!(spawner.destroyed_count(), 8);
  }

  #[tokio::test]
  async fn empty_pool_falls_back_to_none_without_blocking() {
    let spawner = FakeSpawner::new(Duration::from_millis(80));
    let options = StandbyPoolOptions {
      warm_standby: 1,
      idle_ttl: Duration::from_secs(60),
      reap_interval: Duration::from_secs(10),
      initial_boot_backoff: Duration::from_millis(20),
      max_boot_backoff: Duration::from_millis(100),
    };
    let pool = StandbyPool::with_spawner(options, spawner.clone());
    pool.start().await;

    // Immediately acquiring while first container is still booting returns None.
    assert!(pool.acquire().is_none());
    assert_eq!(pool.stats().misses, 1);

    // Once booted, acquire succeeds and dropping the lease without destroy()
    // still tears down the container via Drop safety net.
    wait_for_ready(&pool, 1).await;
    let lease = pool.acquire().unwrap();
    let dropped_id = lease.id().to_owned();
    drop(lease);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
      if spawner.destroyed_ids.lock().contains(&dropped_id) {
        break;
      }
      assert!(
        Instant::now() < deadline,
        "Drop safety net did not destroy {dropped_id}"
      );
      tokio::time::sleep(Duration::from_millis(10)).await;
    }

    pool.shutdown().await;
  }

  #[tokio::test]
  async fn idle_ttl_reaper_destroys_expired_standbys_and_replenishes() {
    let spawner = FakeSpawner::new(Duration::from_millis(5));
    let options = StandbyPoolOptions {
      warm_standby: 2,
      idle_ttl: Duration::from_millis(80),
      reap_interval: Duration::from_millis(25),
      initial_boot_backoff: Duration::from_millis(20),
      max_boot_backoff: Duration::from_millis(100),
    };
    let pool = StandbyPool::with_spawner(options, spawner.clone());
    pool.start().await;
    wait_for_ready(&pool, 2).await;

    // Wait for TTL reaper to destroy the aged pair and replenish fresh ones.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
      let stats = pool.stats();
      if stats.reaped_idle >= 2 && stats.booted >= 4 && stats.ready == 2 {
        break;
      }
      assert!(
        Instant::now() < deadline,
        "reaper did not recycle aged standbys: {stats:?}"
      );
      tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Acquired container must be one of the fresh replacements, not an expired one.
    let lease = pool.acquire().unwrap();
    assert!(lease.idle_duration() < Duration::from_millis(80));
    lease.destroy().await;

    pool.shutdown().await;
    let final_stats = pool.stats();
    assert_eq!(final_stats.ready, 0);
    assert_eq!(spawner.destroyed_count() as u64, final_stats.booted);
  }

  #[tokio::test]
  async fn shutdown_cleans_up_in_flight_boots_and_recovers_from_boot_failures() {
    let spawner = FakeSpawner::new(Duration::from_millis(60));
    spawner.fail_next.store(1, Ordering::SeqCst);
    let options = StandbyPoolOptions {
      warm_standby: 2,
      idle_ttl: Duration::from_secs(60),
      reap_interval: Duration::from_secs(10),
      initial_boot_backoff: Duration::from_millis(20),
      max_boot_backoff: Duration::from_millis(100),
    };
    let pool = StandbyPool::with_spawner(options, spawner.clone());
    pool.start().await;

    // Wait until boot failure was recorded and recovery brings pool to 2.
    wait_for_ready(&pool, 2).await;
    assert!(pool.stats().boot_failures >= 1);

    // Pop one to trigger an in-flight replacement boot, then shut down immediately.
    let lease = pool.acquire().unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    pool.shutdown().await;
    lease.destroy().await;

    let stats = pool.stats();
    assert_eq!(stats.ready, 0);
    assert_eq!(stats.booting, 0);
    // Every single container ever booted must be destroyed on shutdown + lease destroy.
    assert_eq!(
      spawner.destroyed_count() as u64,
      stats.booted,
      "leaked container: stats={stats:?}, destroyed={}",
      spawner.destroyed_count()
    );
  }

  #[tokio::test]
  async fn dead_standby_container_is_evicted_and_never_handed_out() {
    let spawner = FakeSpawner::new(Duration::from_millis(2));
    let options = StandbyPoolOptions {
      warm_standby: 2,
      idle_ttl: Duration::from_secs(60),
      reap_interval: Duration::from_secs(10),
      initial_boot_backoff: Duration::from_millis(20),
      max_boot_backoff: Duration::from_millis(100),
    };
    let pool = StandbyPool::with_spawner(options, spawner.clone());
    pool.start().await;
    wait_for_ready(&pool, 2).await;

    let dead_id = spawner.kill_container(0);
    let lease = pool.acquire().expect("second healthy standby should be returned");
    assert_ne!(lease.id(), dead_id, "dead container must never be handed out");
    assert_eq!(pool.stats().reaped_dead, 1);
    lease.destroy().await;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
      if spawner.destroyed_ids.lock().contains(&dead_id) {
        break;
      }
      assert!(Instant::now() < deadline, "dead standby {dead_id} was not destroyed");
      tokio::time::sleep(Duration::from_millis(10)).await;
    }

    pool.shutdown().await;
  }
}
