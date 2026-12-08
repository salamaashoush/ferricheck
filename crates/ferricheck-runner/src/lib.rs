//! The ferricheck runner: claims jobs from the control plane for its
//! location, runs them, uploads what they produced and reports the result.
//! It only ever makes outbound requests, so it can sit behind any firewall.

pub mod client;
pub mod egress;
pub mod environment;
pub mod exec;
pub mod groups;
pub mod health;
pub mod mobile;
pub mod sandbox;
pub mod session;
pub mod worker;

pub use ferricheck_exec::secrets;
pub use ferricheck_tunnel as tunnel;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::protocol::{
  Artifact, BrowserBuild, Capabilities, ClaimRequest, ClaimResponse, HeartbeatRequest, Job, Offer, PROTOCOL_VERSION,
  RegisterRequest, ResourceSlots, RunReport, Slot, Task, valid_label,
};
use ferricheck_core::session::{SessionEnd, SessionOutcome};
use ferricheck_core::suite::{AttachedArtifact, UnitResults};
use ferricheck_core::{BrowserName, CheckConfig, ErrorCause, Isolation, JobKind, Resource, RunStatus};
use futures::StreamExt as _;
use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::{ControlPlane, Refused, UploadError};
use crate::environment::Environment;
use crate::exec::{Context, LocalFile, Outcome, Policy};
use crate::health::{Health, Slots};
use crate::sandbox::Mount;
use crate::secrets::Secrets;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Probes a running runner's HTTP health endpoint (such as `/readyz`),
/// returning `Ok(status)` on a 2xx response and an error otherwise.
pub async fn healthcheck(url: &url::Url, timeout: Duration) -> anyhow::Result<u16> {
  let client = reqwest::Client::builder()
    .user_agent(concat!("ferricheck-runner/", env!("CARGO_PKG_VERSION")))
    .timeout(timeout)
    .build()
    .context("building HTTP client")?;
  let response = client
    .get(url.clone())
    .send()
    .await
    .with_context(|| format!("requesting {url}"))?;
  let status = response.status();
  if status.is_success() {
    Ok(status.as_u16())
  } else {
    anyhow::bail!("{url} returned HTTP {}", status.as_u16());
  }
}

#[derive(Debug, Clone, clap::Args)]
pub struct RunnerConfig {
  /// The control plane's base URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  pub url: url::Url,

  /// The location key from the location's Runners page. Each process
  /// started with it registers as a runner of its own, kept across
  /// restarts by an id in the work directory.
  #[arg(
    long,
    env = "FERRICHECK_LOCATION_KEY",
    hide_env_values = true,
    conflicts_with = "token"
  )]
  pub location_key: Option<String>,

  /// A runner token (`fcr_`) from before location keys, which every
  /// process started with it shares.
  #[arg(
    long,
    env = "FERRICHECK_RUNNER_TOKEN",
    hide_env_values = true,
    required_unless_present = "location_key"
  )]
  pub token: Option<String>,

  /// What a runner that registers with a location key is called when it
  /// is new; its hostname when unset.
  #[arg(long, env = "FERRICHECK_RUNNER_NAME")]
  pub name: Option<String>,

  /// Jobs run at once.
  #[arg(long, env = "FERRICHECK_RUNNER_CONCURRENCY", default_value_t = 16)]
  pub concurrency: u32,

  /// Browser checks run at once; each holds a browser.
  #[arg(long, env = "FERRICHECK_RUNNER_BROWSERS", default_value_t = 2)]
  pub browsers: u32,

  /// The `ferridriver` binary for browser checks.
  #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
  pub ferridriver: PathBuf,

  #[arg(long, env = "FERRICHECK_RUNNER_WORK_DIR")]
  pub work_dir: Option<PathBuf>,

  /// Let checks reach private and loopback addresses. Set it for a runner in
  /// a private location, whose whole point is reaching an internal network;
  /// leave it off for a public one.
  #[arg(long, env = "FERRICHECK_ALLOW_PRIVATE_TARGETS", default_value_t = false)]
  pub allow_private_targets: bool,

  /// PEM certificates trusted beside the public roots, by the connection to
  /// the control plane and by HTTP, multistep and SSL checks: the CA of a
  /// proxy that inspects TLS, or of a company's internal services.
  #[arg(long, env = "FERRICHECK_CA_FILE")]
  pub ca_file: Option<PathBuf>,

  /// Where to serve `/healthz`, `/readyz` and `/metrics`, such as
  /// `0.0.0.0:9465`. Nothing is served without it.
  #[arg(long, env = "FERRICHECK_RUNNER_LISTEN")]
  pub listen: Option<SocketAddr>,

  /// What this runner offers beyond its browsers, comma-separated
  /// (`gpu,region:eu,network:corp`). Work that asks for labels goes only to
  /// runners carrying all of them.
  #[arg(long, env = "FERRICHECK_RUNNER_LABELS", value_delimiter = ',')]
  pub labels: Vec<String>,

  /// Send every browser job's connections through a proxy of the job's
  /// own that refuses private, loopback and link-local addresses (unless
  /// `FERRICHECK_ALLOW_PRIVATE_TARGETS` is set), so a page cannot reach
  /// the runner's network by name or by address. Jobs naming a tunnel
  /// always leave through the tunnel instead.
  #[arg(long, env = "FERRICHECK_EGRESS_PROXY", default_value_t = false)]
  pub egress_proxy: bool,

  #[command(flatten)]
  pub sessions: session::SessionConfig,

  #[command(flatten)]
  pub sandbox: sandbox::SandboxConfig,
}

/// How often the runner asks ferridriver and its browsers for their
/// versions again, so an upgrade in place shows up on later runs.
const REPROBE: Duration = Duration::from_hours(1);
/// How soon a browser that would not launch is asked again, twice as long
/// each time it fails again, up to `REPROBE`. A launch can fail only
/// because the machine was busy, and the control plane settles work no
/// runner can run 30 seconds after a runner last said what it can do.
const BROWSER_RETRY: Duration = Duration::from_secs(5);
/// How long a claim or heartbeat may be held open by the control plane.
const LONG_POLL_MS: u32 = 20_000;
/// How long a job taken away may take to stop before the runner abandons
/// it, killing whatever it left running.
const STOP_BOUND: Duration = Duration::from_secs(10);
/// How long the sandbox that finds ferridriver and its browsers may live.
const PROBE_LIMIT: Duration = Duration::from_mins(5);
/// How soon a probe that could not start a sandbox is tried again.
const PROBE_RETRY: Duration = Duration::from_mins(1);

/// When each browser was last asked for its version, one lock per browser
/// so a job never waits on another browser's launch.
#[derive(Default)]
struct Probed([tokio::sync::Mutex<Asked>; BrowserName::ALL.len()]);

impl Probed {
  fn of(&self, name: BrowserName) -> &tokio::sync::Mutex<Asked> {
    let at = BrowserName::ALL.iter().position(|b| *b == name).unwrap_or(0);
    &self.0[at]
  }

  /// How long until a browser's answer no longer stands.
  async fn next(&self) -> Duration {
    let mut next = REPROBE;
    for asked in &self.0 {
      next = next.min(asked.lock().await.left());
    }
    next
  }
}

#[derive(Debug, Default, Clone, Copy)]
struct Asked {
  at: Option<std::time::Instant>,
  /// Launches that failed since the browser last launched.
  failures: u32,
}

impl Asked {
  fn answered(&mut self, launched: bool) {
    self.at = Some(std::time::Instant::now());
    self.failures = if launched { 0 } else { self.failures.saturating_add(1) };
  }

  fn stands(self) -> Duration {
    match self.failures {
      0 => REPROBE,
      failures => BROWSER_RETRY.saturating_mul(1 << (failures - 1).min(16)).min(REPROBE),
    }
  }

  fn left(self) -> Duration {
    self
      .at
      .map_or(Duration::ZERO, |at| self.stands().saturating_sub(at.elapsed()))
  }
}

/// Jobs being run, each with the token that stops it.
#[derive(Default)]
struct InFlight(Mutex<FxHashMap<Uuid, CancellationToken>>);

impl InFlight {
  fn insert(&self, id: Uuid, token: CancellationToken) {
    self.0.lock().insert(id, token);
  }

  fn remove(&self, id: Uuid) {
    self.0.lock().remove(&id);
  }

  fn ids(&self) -> Vec<Uuid> {
    self.0.lock().keys().copied().collect()
  }

  fn cancel(&self, id: Uuid) {
    if let Some(token) = self.0.lock().get(&id) {
      tracing::info!(job = %id, "job taken away by the control plane");
      token.cancel();
    }
  }

  fn cancel_all(&self) {
    for token in self.0.lock().values() {
      token.cancel();
    }
  }
}

/// What the control plane last said about the runner.
#[derive(Default)]
struct Control {
  paused: AtomicBool,
  /// Once asked to drain, the runner stops for good.
  draining: AtomicBool,
  /// Why the control plane turned the runner away for good.
  gone: Mutex<Option<String>>,
  /// Why the control plane refuses this runner's version: it finishes what
  /// it holds, then stops.
  unsupported: Mutex<Option<String>>,
  /// Any of the above changed. Only the claim loop waits on it.
  changed: Notify,
}

impl Control {
  fn apply(&self, paused: bool, drain: bool) {
    let was_paused = self.paused.swap(paused, Ordering::SeqCst);
    let was_draining = self.draining.fetch_or(drain, Ordering::SeqCst);
    if was_paused != paused {
      tracing::info!(
        paused,
        "{}",
        if paused {
          "paused by an admin; taking no work"
        } else {
          "resumed"
        }
      );
    }
    if drain && !was_draining {
      tracing::info!("asked to drain: finishing the jobs in flight, then stopping");
    }
    if was_paused != paused || drain != was_draining {
      self.changed.notify_one();
    }
  }

  fn stop(&self, reason: &str) {
    let mut gone = self.gone.lock();
    if gone.is_none() {
      tracing::error!(reason, "the control plane turned this runner away; stopping");
      *gone = Some(reason.to_owned());
      self.changed.notify_one();
    }
  }

  fn refuse_version(&self, reason: &str) {
    let mut unsupported = self.unsupported.lock();
    if unsupported.is_none() {
      tracing::error!(
        "the control plane no longer accepts this runner's version; finishing its jobs, then stopping: {reason}"
      );
      *unsupported = Some(reason.to_owned());
      self.draining.store(true, Ordering::SeqCst);
      self.changed.notify_one();
    }
  }

  fn unsupported(&self) -> Option<String> {
    self.unsupported.lock().clone()
  }

  fn paused(&self) -> bool {
    self.paused.load(Ordering::SeqCst)
  }

  fn draining(&self) -> bool {
    self.draining.load(Ordering::SeqCst)
  }

  fn gone(&self) -> Option<String> {
    self.gone.lock().clone()
  }
}

/// How a runner started with a location key registers, at start and
/// whenever its session has expired.
struct Registration {
  key: String,
  instance: Uuid,
  name: Option<String>,
  hostname: String,
  /// Held while registering, so a claim and a heartbeat refused together
  /// register once.
  lock: tokio::sync::Mutex<()>,
}

struct Runner {
  plane: ControlPlane,
  ctx: Context,
  slots: Arc<Semaphore>,
  browsers: Arc<Semaphore>,
  in_flight: InFlight,
  freed: Notify,
  /// Something the runner advertises changed (a browser found), so a
  /// claim in progress is asked again with the new capabilities.
  advertised: Notify,
  /// A job ended. A claim made while every browser slot was busy is asked
  /// again, or browser work queued meanwhile would wait out its long poll.
  ended: Notify,
  concurrency: u32,
  browser_slots: u32,
  labels: Vec<String>,
  environment: Arc<RwLock<Environment>>,
  probed: Probed,
  health: Arc<Health>,
  suites: exec::suite::Cache,
  egress_proxy: bool,
  /// Set when browser jobs run each in a sandbox of their own.
  sandbox: Option<Arc<sandbox::Runtime>>,
  /// Warm `ferridriver worker` process pool when running under `Isolation::Process`.
  worker_pool: Option<Arc<worker::ProcessWorkerPool>>,
  /// Pre-booted empty single-use standby sandboxes when running under `Isolation::Sandbox`
  /// with `FERRICHECK_SANDBOX_WARM_STANDBY > 0`.
  standby_pool: Option<Arc<sandbox::StandbyPool<sandbox::RuntimeStandbySandbox>>>,
  /// Managed mobile emulators/simulators discovered once on the runner host.
  mobile_devices: Arc<RwLock<Vec<ferricheck_core::mobile::DeviceCapability>>>,
  control: Control,
  /// Absent for a runner started with a runner token.
  registration: Option<Registration>,
}

impl Runner {
  fn capabilities(&self) -> Capabilities {
    let environment = self.environment.read();
    let free = |pool: &Semaphore| u32::try_from(pool.available_permits()).unwrap_or(0);
    let worker_pool = self.worker_pool.as_ref().is_some_and(|pool| pool.is_available());
    let standby_sandboxes = self
      .standby_pool
      .as_ref()
      .map_or(0, |pool| u32::try_from(pool.stats().ready).unwrap_or(u32::MAX));
    let mobile_devices = self.mobile_devices.read().clone();
    Capabilities {
      kinds: JobKind::CURRENT.to_vec(),
      browsers: environment.browsers.clone(),
      browsers_probed: environment.probed,
      ferridriver: environment.ferridriver.clone(),
      wlandr: environment.wlandr.clone(),
      os: std::env::consts::OS.to_owned(),
      arch: std::env::consts::ARCH.to_owned(),
      slots: ResourceSlots {
        cpu: Slot {
          total: self.concurrency,
          free: free(&self.slots),
        },
        browser: Slot {
          total: self.browser_slots,
          free: free(&self.browsers),
        },
      },
      labels: self.labels.clone(),
      isolation: if self.sandbox.is_some() {
        Isolation::Sandbox
      } else {
        Isolation::Process
      },
      worker_pool,
      standby_sandboxes,
      mobile_devices,
    }
  }
}

/// The certificates in the runner's CA file.
fn extra_roots(path: Option<&Path>) -> anyhow::Result<Vec<CertificateDer<'static>>> {
  let Some(path) = path else {
    return Ok(Vec::new());
  };
  let pem = std::fs::read(path).with_context(|| format!("reading the CA file {}", path.display()))?;
  let certs = CertificateDer::pem_slice_iter(&pem)
    .collect::<Result<Vec<_>, _>>()
    .with_context(|| format!("{} is not PEM certificates", path.display()))?;
  if certs.is_empty() {
    anyhow::bail!("{} holds no PEM certificate", path.display());
  }
  Ok(certs)
}

/// The operator's labels, checked, without repeats.
fn labels(given: &[String]) -> anyhow::Result<Vec<String>> {
  let mut labels: Vec<String> = given
    .iter()
    .map(|label| label.trim().to_owned())
    .filter(|label| !label.is_empty())
    .collect();
  if let Some(bad) = labels.iter().find(|label| !valid_label(label)) {
    anyhow::bail!(
      "{bad} is not a valid label: use lowercase letters, digits and :._-/, starting with a letter or digit"
    );
  }
  labels.sort();
  labels.dedup();
  if labels.len() > ferricheck_core::protocol::MAX_LABELS {
    anyhow::bail!(
      "a runner carries at most {} labels",
      ferricheck_core::protocol::MAX_LABELS
    );
  }
  Ok(labels)
}

/// The id that makes a restarted process the same runner, kept in the work
/// directory and made on the first start. Two processes sharing a work
/// directory are one runner, so each needs its own.
pub fn instance(work_dir: &Path) -> anyhow::Result<Uuid> {
  let path = work_dir.join("instance");
  match std::fs::read_to_string(&path) {
    Ok(text) => {
      if let Ok(id) = text.trim().parse() {
        return Ok(id);
      }
      tracing::warn!(path = %path.display(), "the runner's instance file is not an id; starting as a new runner");
    },
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
    Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
  }
  let id = Uuid::now_v7();
  // Written whole or not at all, so a crash cannot leave half an id.
  let temp = work_dir.join(format!("instance.{id}.tmp"));
  std::fs::write(&temp, id.to_string()).with_context(|| format!("writing {}", temp.display()))?;
  std::fs::rename(&temp, &path).with_context(|| format!("writing {}", path.display()))?;
  Ok(id)
}

fn hostname() -> String {
  #[cfg(unix)]
  if let Some(name) = nix::unistd::gethostname().ok().and_then(|name| name.into_string().ok()) {
    return name;
  }
  std::env::var("HOSTNAME")
    .or_else(|_| std::env::var("COMPUTERNAME"))
    .unwrap_or_else(|_| "runner".to_owned())
}

type SandboxStandbyPool = sandbox::StandbyPool<sandbox::RuntimeStandbySandbox>;

fn init_pools(
  config: &RunnerConfig,
  sandbox: Option<&Arc<sandbox::Runtime>>,
  work_dir: &Path,
) -> (Option<Arc<worker::ProcessWorkerPool>>, Option<Arc<SandboxStandbyPool>>) {
  let worker_pool = sandbox.is_none().then(|| {
    worker::ProcessWorkerPool::new(
      worker::WorkerPoolConfig::from_env(),
      config.ferridriver.clone(),
      work_dir.to_path_buf(),
    )
  });
  let standby_pool = sandbox.filter(|_| config.sandbox.standby.is_enabled()).map(|runtime| {
    sandbox::StandbyPool::for_runtime(&config.sandbox.standby, runtime.clone(), work_dir.join("standby"))
  });
  (worker_pool, standby_pool)
}

fn resolve_credential(config: &RunnerConfig, work_dir: &Path) -> anyhow::Result<(String, Option<Registration>)> {
  match (&config.token, &config.location_key) {
    (Some(_), Some(_)) => anyhow::bail!("give a location key or a runner token, not both"),
    (None, None) => anyhow::bail!("give the location key (FERRICHECK_LOCATION_KEY) the runner joins with"),
    (Some(token), None) => Ok((token.clone(), None)),
    (None, Some(key)) => Ok((
      String::new(),
      Some(Registration {
        key: key.clone(),
        instance: instance(work_dir)?,
        name: config.name.clone(),
        hostname: hostname(),
        lock: tokio::sync::Mutex::new(()),
      }),
    )),
  }
}

async fn start(config: &RunnerConfig) -> anyhow::Result<Runner> {
  let labels = labels(&config.labels)?;
  let session_switches = session::operator_switches(&config.sessions.browser_args)?;
  let work_dir = config
    .work_dir
    .clone()
    .unwrap_or_else(|| std::env::temp_dir().join("ferricheck-runner"));
  tokio::fs::create_dir_all(&work_dir)
    .await
    .with_context(|| format!("creating {}", work_dir.display()))?;
  // A sandbox shares each job's directory at the same path, which must be
  // absolute and free of links the runtime would resolve differently.
  let work_dir = if config.sandbox.runtime.is_some() {
    tokio::fs::canonicalize(&work_dir)
      .await
      .with_context(|| format!("resolving {}", work_dir.display()))?
  } else {
    work_dir
  };
  let (credential, registration) = resolve_credential(config, &work_dir)?;
  let sandbox = sandbox::Runtime::new(&config.sandbox, &work_dir).await?;
  let (worker_pool, standby_pool) = init_pools(config, sandbox.as_ref(), &work_dir);
  let roots = extra_roots(config.ca_file.as_deref())?;
  let concurrency = config.concurrency.max(1);
  let browser_slots = config.browsers.max(1);
  let slots = Arc::new(Semaphore::new(concurrency as usize));
  let browsers = Arc::new(Semaphore::new(browser_slots as usize));
  let environment = Arc::new(RwLock::new(Environment::default()));
  let health = Arc::new(Health::new(
    Slots {
      pool: slots.clone(),
      total: concurrency,
    },
    Slots {
      pool: browsers.clone(),
      total: browser_slots,
    },
    environment.clone(),
  ));
  let runner = Runner {
    plane: ControlPlane::new(config.url.clone(), &credential, &roots)?,
    ctx: Context {
      policy: Policy {
        allow_private: config.allow_private_targets,
      },
      tls: exec::http::TlsConfigs::new(&roots)?,
      proxies: Arc::new(exec::net::Proxies::from_env()),
      ferridriver: config.ferridriver.clone(),
      wlandr: config.sessions.wlandr.clone(),
      work_dir: work_dir.clone(),
      egress: None,
      sandbox: None,
      session_switches: session_switches.into(),
      worker_pool: worker_pool
        .clone()
        .map(|pool| -> Arc<dyn ferricheck_exec::worker::WarmWorkerPool> { pool }),
      process_tracker: Some(Arc::new(groups::GroupTracker)),
      file_opener: Arc::new(exec::NixFileOpener),
      bot_auth: None,
    },
    slots,
    browsers,
    in_flight: InFlight::default(),
    freed: Notify::new(),
    advertised: Notify::new(),
    ended: Notify::new(),
    concurrency,
    browser_slots,
    labels,
    environment,
    probed: Probed::default(),
    health,
    suites: exec::suite::Cache::new(&work_dir),
    egress_proxy: config.egress_proxy,
    sandbox,
    worker_pool,
    standby_pool,
    mobile_devices: Arc::new(RwLock::new(Vec::new())),
    control: Control::default(),
    registration,
  };
  tracing::info!(
    url = %config.url,
    concurrency = config.concurrency,
    labels = ?runner.labels,
    proxies = ?runner.ctx.proxies,
    extra_roots = roots.len(),
    egress_proxy = config.egress_proxy,
    sandbox = runner.sandbox.as_ref().map(|runtime| runtime.image()),
    "runner started"
  );
  Ok(runner)
}

pub async fn run(config: RunnerConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
  let runner = Arc::new(start(&config).await?);
  if let Some(address) = config.listen {
    let (health, shutdown) = (runner.health.clone(), shutdown.clone());
    tokio::spawn(async move {
      if let Err(error) = health::serve(address, health, shutdown).await {
        tracing::error!(error = %format!("{error:#}"), "health endpoints stopped");
      }
    });
  }
  tokio::spawn(probe_environment(runner.clone(), shutdown.clone()));
  tokio::spawn({
    let runner = runner.clone();
    async move {
      let devices = mobile::probe_mobile_capabilities().await;
      if !devices.is_empty() {
        tracing::info!(devices = devices.len(), "mobile device capabilities discovered");
        *runner.mobile_devices.write() = devices;
        runner.advertised.notify_one();
      }
    }
  });
  if let Some(pool) = &runner.worker_pool {
    let pool = pool.clone();
    let runner = runner.clone();
    tokio::spawn(async move {
      if pool.start().await {
        runner.advertised.notify_one();
      }
    });
  }
  if let Some(pool) = &runner.standby_pool {
    pool.start().await;
  }
  // A sandbox's processes end with its container, which a crash takes with
  // it, so only sessions run as processes can be left behind.
  if runner.sandbox.is_none() {
    let runner = runner.clone();
    tokio::spawn(async move {
      groups::sweep().await;
      session::sweep(&runner.ctx).await;
    });
  }
  tokio::spawn({
    let runner = runner.clone();
    async move { runner.suites.sweep().await }
  });
  if runner.registration.is_some() && !register_at_start(&runner, &shutdown).await {
    shutdown_pools(&runner).await;
    return match runner.control.gone().or_else(|| runner.control.unsupported()) {
      Some(reason) => Err(anyhow::anyhow!("{reason}")),
      None => Ok(()),
    };
  }
  // Leases are renewed until the last job drains, not until shutdown starts.
  let drained = CancellationToken::new();
  let heartbeat = tokio::spawn(heartbeats(runner.clone(), drained.clone()));
  claims(&runner, &shutdown).await;

  if let Some(reason) = runner.control.gone() {
    // The control plane will not take this runner's reports, and its jobs
    // go to other runners once their leases lapse.
    runner.in_flight.cancel_all();
    let _ = tokio::time::timeout(STOP_BOUND, runner.slots.acquire_many(runner.concurrency)).await;
    shutdown_pools(&runner).await;
    drained.cancel();
    let _ = heartbeat.await;
    return Err(anyhow::anyhow!("{reason}"));
  }
  if runner.control.draining() && !shutdown.is_cancelled() {
    // Asked to stop: every job finishes, however long it takes, unless
    // the process is told to stop sooner.
    tokio::select! {
      _ = runner.slots.acquire_many(runner.concurrency) => {},
      () = shutdown.cancelled() => drain(&runner).await,
    }
  } else {
    drain(&runner).await;
  }
  shutdown_pools(&runner).await;
  drained.cancel();
  let _ = heartbeat.await;
  if let Err(error) = runner.plane.goodbye().await {
    tracing::warn!(error = %format!("{error:#}"), "could not say goodbye to the control plane");
  }
  if let Some(reason) = runner.control.unsupported() {
    return Err(anyhow::anyhow!("{reason}"));
  }
  tracing::info!("stopped");
  Ok(())
}

/// Claims work until the runner is told to stop, asked to drain or turned
/// away, waiting while it is paused.
async fn claims(runner: &Arc<Runner>, shutdown: &CancellationToken) {
  let mut backoff = Duration::from_secs(1);
  while !shutdown.is_cancelled() && !runner.control.draining() && runner.control.gone().is_none() {
    runner.health.turned();
    if runner.control.paused() {
      tokio::select! {
        () = runner.control.changed.notified() => {},
        () = shutdown.cancelled() => break,
      }
      continue;
    }
    let free = u32::try_from(runner.slots.available_permits()).unwrap_or(0);
    if free == 0 {
      // Full: claiming is pointless until a slot frees. Heartbeats keep
      // the leases.
      tokio::select! {
        () = runner.freed.notified() => {},
        () = runner.control.changed.notified() => {},
        () = tokio::time::sleep(Duration::from_secs(20)) => {},
        () = shutdown.cancelled() => break,
      }
      continue;
    }
    let capabilities = runner.capabilities();
    let browsers_busy = capabilities.free(Resource::Browser) == 0;
    let request = ClaimRequest {
      capacity: free,
      wait_ms: LONG_POLL_MS,
      version: VERSION.to_owned(),
      protocol: PROTOCOL_VERSION,
      capabilities,
    };
    let credential = runner.plane.credential();
    let Some(response) = claim(runner, request, browsers_busy, shutdown).await else {
      if shutdown.is_cancelled() {
        break;
      }
      continue;
    };
    match response {
      Ok(response) => {
        backoff = Duration::from_secs(1);
        runner.health.polled(response.queued);
        runner.control.apply(response.paused, response.drain);
        for offer in response.offers {
          take_offer(runner, &offer);
        }
      },
      Err(error) => {
        if turned_away(runner, &error, &credential).await {
          continue;
        }
        if runner.control.gone().is_some() || runner.control.unsupported().is_some() {
          break;
        }
        runner.health.claim_failed();
        tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "claim failed");
        tokio::select! {
          () = tokio::time::sleep(jittered(backoff)) => {},
          () = shutdown.cancelled() => break,
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
      },
    }
  }
}

async fn drain(runner: &Runner) {
  tracing::info!("draining jobs in flight");
  let _ = tokio::time::timeout(Duration::from_secs(120), runner.slots.acquire_many(runner.concurrency)).await;
}

async fn shutdown_pools(runner: &Runner) {
  if let Some(pool) = &runner.worker_pool {
    pool.shutdown().await;
  }
  if let Some(pool) = &runner.standby_pool {
    pool.shutdown().await;
  }
}

fn registration_request(runner: &Runner, registration: &Registration) -> RegisterRequest {
  RegisterRequest {
    instance: registration.instance,
    name: registration.name.clone(),
    hostname: registration.hostname.clone(),
    version: VERSION.to_owned(),
    protocol: PROTOCOL_VERSION,
    capabilities: runner.capabilities(),
  }
}

/// Registers with the location key, retrying while the control plane
/// cannot be reached. False when the runner must not go on: it was turned
/// away, or told to stop first.
async fn register_at_start(runner: &Runner, shutdown: &CancellationToken) -> bool {
  let Some(registration) = &runner.registration else {
    return true;
  };
  let mut backoff = Duration::from_secs(1);
  loop {
    let request = registration_request(runner, registration);
    let registered = tokio::select! {
      registered = runner.plane.register(&registration.key, &request) => registered,
      () = shutdown.cancelled() => return false,
    };
    match registered {
      Ok(registered) => {
        tracing::info!(runner = %registered.runner_id, instance = %registration.instance, "registered");
        return true;
      },
      Err(error) => {
        match error.downcast_ref::<Refused>() {
          Some(Refused::Gone(reason)) => {
            runner.control.stop(reason);
            return false;
          },
          Some(Refused::Unsupported(reason)) => {
            runner.control.refuse_version(reason);
            return false;
          },
          _ => {},
        }
        tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "registering failed");
        tokio::select! {
          () = tokio::time::sleep(jittered(backoff)) => {},
          () = shutdown.cancelled() => return false,
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
      },
    }
  }
}

/// Acts on the control plane turning the runner away: a registered runner
/// whose session expired registers again, unless another call already did
/// since `credential` was sent; one removed stops. True when the call can
/// be made again at once.
async fn turned_away(runner: &Runner, error: &anyhow::Error, credential: &str) -> bool {
  match error.downcast_ref::<Refused>() {
    Some(Refused::Gone(reason)) => {
      runner.control.stop(reason);
      false
    },
    Some(Refused::Unsupported(reason)) => {
      runner.control.refuse_version(reason);
      false
    },
    Some(Refused::Unauthorized) => {
      let Some(registration) = &runner.registration else {
        return false;
      };
      let _registering = registration.lock.lock().await;
      if runner.plane.credential() != credential {
        return true;
      }
      let request = registration_request(runner, registration);
      match runner.plane.register(&registration.key, &request).await {
        Ok(registered) => {
          tracing::info!(runner = %registered.runner_id, "the session expired; registered again");
          true
        },
        Err(error) => {
          match error.downcast_ref::<Refused>() {
            Some(Refused::Gone(reason)) => runner.control.stop(reason),
            Some(Refused::Unsupported(reason)) => runner.control.refuse_version(reason),
            _ => {},
          }
          false
        },
      }
    },
    None => false,
  }
}

/// One claim, or `None` to ask again (or stop) because what the runner
/// can take changed while it was out.
async fn claim(
  runner: &Arc<Runner>,
  request: ClaimRequest,
  browsers_busy: bool,
  shutdown: &CancellationToken,
) -> Option<anyhow::Result<ClaimResponse>> {
  let mut claim = {
    let plane = runner.plane.clone();
    Box::pin(async move { plane.claim(&request).await })
  };
  loop {
    tokio::select! {
      response = &mut claim => return Some(response),
      () = runner.advertised.notified() => break,
      // Paused, draining or turned away, which the heartbeat learned.
      () = runner.control.changed.notified() => break,
      // A browser slot freed while the claim said there was none: ask
      // again with it. Jobs without a browser ending change nothing the
      // claim said, so it is left to answer.
      () = runner.ended.notified(), if browsers_busy => {
        if runner.capabilities().free(Resource::Browser) > 0 {
          break;
        }
      },
      () = shutdown.cancelled() => return None,
    }
  }
  // Its answer may already hold offers, which the control plane keeps for
  // this runner until they expire; dropped, their jobs would wait that
  // long, past a monitor's next run. So it is still read, and its offers
  // taken, while the runner asks again.
  let orphan = runner.clone();
  tokio::spawn(async move {
    match claim.await {
      Ok(response) => {
        orphan.health.polled(response.queued);
        for offer in response.offers {
          take_offer(&orphan, &offer);
        }
      },
      Err(_) => orphan.health.claim_failed(),
    }
  });
  None
}

/// Renews the leases of the jobs in flight and stops any the control plane
/// takes away. The control plane answers at once when it does, so a cancel
/// reaches the job within a round trip; likewise when an admin pauses,
/// resumes, drains or removes the runner.
async fn heartbeats(runner: Arc<Runner>, stop: CancellationToken) {
  let mut backoff = Duration::from_secs(1);
  while !stop.is_cancelled() && runner.control.gone().is_none() {
    let request = HeartbeatRequest {
      version: VERSION.to_owned(),
      protocol: PROTOCOL_VERSION,
      running: runner.in_flight.ids(),
      capabilities: runner.capabilities(),
      wait_ms: LONG_POLL_MS,
    };
    let credential = runner.plane.credential();
    let response = tokio::select! {
      response = runner.plane.heartbeat(&request) => response,
      () = stop.cancelled() => break,
    };
    match response {
      Ok(response) => {
        backoff = Duration::from_secs(1);
        runner.health.answered();
        if let Some(session) = response.session {
          runner.plane.set_credential(session.token);
        }
        runner.control.apply(response.paused, response.drain);
        for id in response.cancelled {
          runner.in_flight.cancel(id);
        }
      },
      Err(error) => {
        if turned_away(&runner, &error, &credential).await {
          continue;
        }
        if runner.control.gone().is_some() {
          break;
        }
        tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "heartbeat failed");
        tokio::select! {
          () = tokio::time::sleep(jittered(backoff)) => {},
          () = stop.cancelled() => break,
        }
        backoff = (backoff * 2).min(Duration::from_secs(10));
      },
    }
  }
}

/// Learns the ferridriver build and which browsers launch in the
/// background, so the runner takes work at once and is offered browser
/// work as each browser turns up.
async fn probe_environment(runner: Arc<Runner>, shutdown: CancellationToken) {
  loop {
    let again = match probe_context(&runner).await {
      Ok((ctx, container)) => {
        let found = probe_with(&runner, &ctx).await;
        if let Some(container) = container {
          container.destroy().await;
        }
        if found { runner.probed.next().await } else { REPROBE }
      },
      Err(error) => {
        tracing::error!(error = %format!("{error:#}"), "could not start a sandbox to find ferridriver and its browsers");
        PROBE_RETRY
      },
    };
    tokio::select! {
      () = tokio::time::sleep(again) => {},
      () = shutdown.cancelled() => return,
    }
  }
}

/// Where the runner asks ferridriver about itself: as a process of its own,
/// or in a sandbox with no network, run from a directory of its own.
async fn probe_context(runner: &Runner) -> anyhow::Result<(Context, Option<Arc<sandbox::Container>>)> {
  let Some(runtime) = &runner.sandbox else {
    return Ok((runner.ctx.clone(), None));
  };
  let dir = runner.ctx.work_dir.join("probe");
  tokio::fs::create_dir_all(&dir).await?;
  let plan = sandbox::Plan {
    runtime: runtime.clone(),
    job: Uuid::now_v7(),
    egress: None,
    limit: PROBE_LIMIT,
    workers: 1,
  };
  let container = plan
    .start(&[Mount {
      path: dir.clone(),
      writable: true,
    }])
    .await?;
  let ctx = Context {
    work_dir: dir,
    ..runner.ctx.in_sandbox(container.clone())
  };
  Ok((ctx, Some(container)))
}

/// Asks ferridriver, `wlandr`, and each browser whose answer no longer stands;
/// false when ferridriver itself cannot be run.
async fn probe_with(runner: &Arc<Runner>, ctx: &Context) -> bool {
  let (found, wlandr) = tokio::join!(
    environment::ferridriver_version(ctx, &ctx.work_dir),
    environment::wlandr_version(ctx, &ctx.work_dir),
  );
  tracing::info!(
    ferridriver = found.as_deref().unwrap_or("not found"),
    wlandr = wlandr.as_deref().unwrap_or("not available"),
    "environment"
  );
  let present = found.is_some();
  {
    let mut environment = runner.environment.write();
    environment.ferridriver = found;
    environment.wlandr = wlandr;
  }
  runner.advertised.notify_one();
  if present {
    futures::future::join_all(BrowserName::ALL.map(|name| async move {
      browser_build(runner, ctx, &ctx.work_dir, name).await;
      runner.advertised.notify_one();
    }))
    .await;
  } else {
    for name in BrowserName::ALL {
      runner.environment.write().set_browser(name, None);
    }
  }
  if !runner.environment.read().probed {
    runner.environment.write().probed = true;
    runner.advertised.notify_one();
  }
  present
}

/// The build of a browser a job is about to use, asking the browser (run
/// from `dir` with `ctx`) when its last answer no longer stands. Jobs for
/// the same browser wait for one answer rather than each starting a
/// browser to ask.
async fn browser_build(runner: &Runner, ctx: &Context, dir: &Path, name: BrowserName) -> Option<BrowserBuild> {
  let mut asked = runner.probed.of(name).lock().await;
  if asked.left().is_zero() {
    let version = environment::browser_version(ctx, dir, name).await;
    tracing::info!(
      browser = name.as_str(),
      version = version.as_deref().unwrap_or("not available"),
      "browser"
    );
    asked.answered(version.is_some());
    runner.environment.write().set_browser(name, version);
  }
  drop(asked);
  runner.environment.read().browser(name).cloned()
}

/// The browser a task runs on, for the kinds that use one.
fn browser_of(task: &Task) -> Option<BrowserName> {
  match task {
    Task::Check { spec } => match &spec.config {
      CheckConfig::Browser(config) => Some(config.browser),
      CheckConfig::Performance(_) | CheckConfig::Accessibility(_) => Some(BrowserName::Chromium),
      _ => None,
    },
    Task::Suite(task) => Some(task.browser),
    Task::Session(_) | Task::Listing(_) => None,
  }
}

/// Whether the run sent at least one request, which then carried the job's
/// trace context. A request is under way once its connection is up.
fn carried_trace(task: &Task, outcome: &Outcome) -> bool {
  let sent = |exchange: &Option<ferricheck_core::detail::HttpExchange>| {
    exchange
      .as_ref()
      .is_some_and(|exchange| exchange.hops.iter().any(|hop| hop.http_version.is_some()))
  };
  match task {
    Task::Check { spec } => match &spec.config {
      CheckConfig::Http(_) => sent(&outcome.detail.exchange),
      CheckConfig::Multistep(_) => outcome.detail.api_steps.iter().any(|step| sent(&step.exchange)),
      // The extension sends the context with every request to a trace host
      // once a test has run.
      CheckConfig::Browser(config) => !config.trace_hosts.is_empty() && !outcome.detail.tests.is_empty(),
      _ => false,
    },
    Task::Session(_) | Task::Suite(_) | Task::Listing(_) => false,
  }
}

/// Takes the slots an offer needs before acknowledging it, so a job is
/// never leased while it waits for room; one the runner has no room for
/// after all goes straight back.
fn take_offer(runner: &Arc<Runner>, offer: &Offer) {
  let plane = runner.plane.for_job(&offer.token);
  let cpu = runner.slots.clone().try_acquire_owned().ok();
  let browser = match offer.requirements.resource {
    Resource::Browser => runner.browsers.clone().try_acquire_owned().ok().map(Some),
    Resource::Cpu => Some(None),
  };
  let (runner, id) = (runner.clone(), offer.id);
  tokio::spawn(async move {
    let (Some(cpu), Some(browser)) = (cpu, browser) else {
      tracing::warn!(job = %id, "no room for an offered job; handing it back");
      if let Err(error) = plane.release(id).await {
        tracing::debug!(job = %id, error = %format!("{error:#}"), "handing an offer back failed");
      }
      return;
    };
    match plane.ack(id).await {
      Ok(job) => Box::pin(run_job(&runner, plane, job, cpu, browser)).await,
      Err(error) => {
        tracing::warn!(job = %id, error = %format!("{error:#}"), "offer not taken");
        drop((cpu, browser));
      },
    }
    runner.freed.notify_one();
    runner.ended.notify_waiters();
  });
}

fn needs_browser(task: &Task) -> bool {
  matches!(task, Task::Check { spec } if spec.config.kind().uses_browser())
    || matches!(task, Task::Session(_) | Task::Suite(_))
}

async fn run_job(
  runner: &Arc<Runner>,
  plane: ControlPlane,
  job: Job,
  _cpu: OwnedSemaphorePermit,
  browser: Option<OwnedSemaphorePermit>,
) {
  let id = job.id;
  let token = CancellationToken::new();
  runner.in_flight.insert(id, token.clone());
  // The offer said what the job needed when it was queued; the check may
  // have changed since.
  let _browser = match browser {
    Some(permit) => Some(permit),
    None if needs_browser(&job.task) => runner.browsers.clone().acquire_owned().await.ok(),
    None => None,
  };
  let work = exec::STOP.scope(token.clone(), handle(runner, &plane, &job, &token));
  tokio::pin!(work);
  tokio::select! {
    () = &mut work => {},
    () = async {
      token.cancelled().await;
      tokio::time::sleep(STOP_BOUND).await;
    } => tracing::warn!(job = %id, "the job did not stop in time; abandoning it"),
  }
  let _ = tokio::fs::remove_dir_all(exec::browser::job_dir(&runner.ctx, id)).await;
  let _ = tokio::fs::remove_dir_all(exec::browser::secrets_dir(&runner.ctx, id)).await;
  let _ = tokio::fs::remove_dir_all(exec::files::private_dir(&runner.ctx.work_dir, id)).await;
  runner.in_flight.remove(id);
}

/// Sends the steps of a test someone is watching, at most a few times a
/// second; a lost update is replaced by the next one, so none is retried.
async fn post_progress(
  plane: ControlPlane,
  job: Uuid,
  mut steps: tokio::sync::watch::Receiver<Vec<ferricheck_core::protocol::LiveStep>>,
) {
  while steps.changed().await.is_ok() {
    let latest = steps.borrow_and_update().clone();
    if let Err(error) = plane.progress(job, &latest).await {
      tracing::debug!(%job, error = %format!("{error:#}"), "progress update failed");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
  }
}

/// Uploads a job's files side by side, each streamed from disk, and returns
/// each with the test attempt it was kept for. A file the control plane
/// refuses, or that will not go up, is named in the note returned with the
/// artifacts, so the run says why it is missing.
async fn upload_all(
  plane: &ControlPlane,
  job: Uuid,
  files: &[LocalFile],
) -> (Vec<(Artifact, Option<exec::Owner>)>, Vec<String>) {
  const AT_ONCE: usize = 4;
  // Each upload owns what it uses: a stream of futures borrowing `files`
  // would not be `Send` across the spawn this runs in.
  let uploads: Vec<_> = files
    .iter()
    .map(|file| {
      let (plane, name, path, content_type) = (plane.clone(), file.name.clone(), file.path.clone(), file.content_type);
      async move { plane.upload(job, &name, content_type, &path).await }
    })
    .collect();
  let results: Vec<_> = files
    .iter()
    .zip(
      futures::stream::iter(uploads)
        .buffered(AT_ONCE)
        .collect::<Vec<_>>()
        .await,
    )
    .collect();
  let mut artifacts = Vec::new();
  let mut missing = Vec::new();
  for (file, uploaded) in results {
    match uploaded {
      Ok(mut artifact) => {
        artifact.kind = Some(file.kind);
        artifacts.push((artifact, file.owner));
      },
      Err(UploadError::Refused(reason)) => {
        tracing::warn!(%job, file = file.name, %reason, "artifact refused");
        missing.push(format!("{reason}, so it was not kept"));
      },
      Err(UploadError::Failed(error)) => {
        tracing::warn!(%job, file = file.name, error = %format!("{error:#}"), "upload failed");
        missing.push(format!("{} could not be uploaded", file.name));
      },
    }
  }
  (artifacts, missing)
}

/// Names each uploaded file on the finished test attempt it was kept for.
fn attach(results: &mut UnitResults, uploaded: &[(Artifact, Option<exec::Owner>)]) {
  for (artifact, owner) in uploaded {
    if let Some(owner) = owner
      && let Some(event) = results.finished.get_mut(owner.event)
    {
      event.artifacts.push(AttachedArtifact {
        attachment: owner.attachment,
        artifact: artifact.clone(),
      });
    }
  }
}

/// The job's egress proxy, when its connections leave through one: the
/// tunnel it names, or the runner's policy for a session (always wired so a
/// tunnel can be attached or detached live mid-session) or a browser job on a
/// runner that enforces it there or runs it in a sandbox, whose only way out
/// the proxy is.
async fn egress_for(runner: &Runner, plane: &ControlPlane, job: &Job) -> std::io::Result<Option<Arc<egress::Egress>>> {
  let proxy = match &job.task {
    Task::Session(task) => task.proxy.clone(),
    _ => None,
  };
  let upstream = if let Some(proxy) = proxy {
    let credentials = proxy
      .credentials
      .as_ref()
      .and_then(|name| job.env.iter().find(|var| &var.name == name))
      .map(|var| var.value.clone());
    egress::Upstream::Proxy(Box::new(egress::Chained {
      ctx: runner.ctx.clone(),
      proxy,
      credentials,
    }))
  } else if job.tunnel.is_some() {
    egress::Upstream::Tunnel(egress::TunnelSocket::new(plane.clone(), job.id))
  } else if matches!(job.task, Task::Session(_))
    || ((runner.egress_proxy || runner.sandbox.is_some()) && needs_browser(&job.task))
  {
    egress::Upstream::Direct(Box::new(runner.ctx.clone()))
  } else {
    return Ok(None);
  };
  egress::Egress::start(upstream)
    .await
    .map(|egress| Some(Arc::new(egress)))
}

async fn handle(runner: &Runner, plane: &ControlPlane, job: &Job, stop: &CancellationToken) {
  let egress = match egress_for(runner, plane, job).await {
    Ok(egress) => egress,
    Err(error) => {
      // A loopback port that cannot be bound is the machine's trouble: the
      // lease lapses and another delivery runs the job.
      tracing::error!(job = %job.id, %error, "could not start the job's egress proxy");
      return;
    },
  };
  let mut ctx = egress
    .as_ref()
    .map_or_else(|| runner.ctx.clone(), |egress| runner.ctx.through(egress.settings()))
    .with_bot_auth(job.bot_auth.clone());
  if let Some(tunnel) = &job.tunnel {
    tracing::info!(job = %job.id, tunnel = %tunnel.name, "the job's connections leave through its tunnel");
  }
  // A suite unit starts its own, once its files are in place.
  let sandbox = if runner.sandbox.is_some() && needs_browser(&job.task) && !matches!(job.task, Task::Suite(_)) {
    let eligible = can_use_standby(&job.task);
    match acquire_sandbox_or_cold(runner.standby_pool.as_deref(), eligible, || {
      start_sandbox(runner, &ctx, job)
    })
    .await
    {
      Ok(AcquiredSandbox::Standby(lease)) => {
        let container = lease.sandbox().container().clone();
        if let Some(egress_settings) = ctx.egress.as_ref() {
          container.attach_egress(Some(egress_settings.address));
          let mut container_egress = egress_settings.clone();
          container_egress.address = SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, container.proxy_port()));
          ctx = ctx.through(&container_egress);
        }
        ctx = ctx.in_sandbox(container);
        if let Err(error) = tokio::fs::create_dir_all(exec::browser::job_dir(&ctx, job.id)).await {
          lease.destroy().await;
          unstarted(plane, job, &format!("could not prepare the standby sandbox: {error:#}")).await;
          return;
        }
        tracing::info!(
          job = %job.id,
          container = lease.id(),
          idle_ms = lease.idle_duration().as_millis(),
          "acquired warm standby sandbox"
        );
        Some(JobSandbox::Standby(lease))
      },
      Ok(AcquiredSandbox::Cold(container)) => {
        ctx = ctx.in_sandbox(container.clone());
        Some(JobSandbox::Cold(container))
      },
      Err(error) => {
        unstarted(plane, job, &format!("could not start the job's sandbox: {error:#}")).await;
        return;
      },
    }
  } else {
    None
  };
  match &job.task {
    // A session that is taken away ends at once; its socket and browser go
    // with it.
    Task::Session(task) => {
      let wlandr_available = session_wlandr_available(runner, &ctx, job.id, task).await;
      tokio::select! {
        () = session::host(&ctx, &runner.ctx, egress.clone(), plane, job.id, task, &job.env, wlandr_available) => {},
        () = stop.cancelled() => tracing::info!(job = %job.id, "session stopped"),
      }
    },
    Task::Suite(task) => run_unit(runner, &ctx, plane, job, task, stop).await,
    Task::Listing(task) => run_listing(runner, &ctx, plane, job, task).await,
    Task::Check { .. } => run_check(runner, &ctx, plane, job, egress.as_deref(), stop).await,
  }
  if let Some(sandbox) = sandbox {
    sandbox.destroy().await;
  }
}

/// Ownership of a single job's sandbox: either a pre-booted single-use standby
/// lease (never returned to the pool) or a freshly cold-started container.
enum AcquiredSandbox<S: sandbox::StandbySandbox, T> {
  Standby(sandbox::StandbyLease<S>),
  Cold(T),
}

type JobSandbox = AcquiredSandbox<sandbox::RuntimeStandbySandbox, Arc<sandbox::Container>>;

impl JobSandbox {
  async fn destroy(self) {
    match self {
      Self::Standby(lease) => lease.destroy().await,
      Self::Cold(container) => container.destroy().await,
    }
  }
}

/// Returns `true` when `task` uses the default single-mount, single-worker
/// sandbox configuration compatible with a pre-booted empty standby container
/// AND its maximum job duration fits within [`sandbox::STANDBY_MAX_JOB_DURATION`].
/// Browser checks and short browser sessions qualify (sandboxed `ferridriver`
/// sessions use `/tmp/ferridriver-sessions`, requiring no extra bind mount),
/// while longer sessions (>5 minutes) cold-start with their full `max_seconds`
/// deadline; suites manage multi-worker mounts, and non-browser checks never
/// start a sandbox.
fn can_use_standby(task: &Task) -> bool {
  matches!(task, Task::Check { .. } | Task::Session(_))
    && needs_browser(task)
    && sandbox::job_limit(task) <= sandbox::STANDBY_MAX_JOB_DURATION
}

/// Claims a pre-booted single-use standby sandbox in O(1) when eligible and
/// available, transparently falling back to `cold_start` when the standby pool
/// is disabled, empty, or incompatible with the job.
async fn acquire_sandbox_or_cold<S, F, Fut, T>(
  standby_pool: Option<&sandbox::StandbyPool<S>>,
  eligible: bool,
  cold_start: F,
) -> anyhow::Result<AcquiredSandbox<S, T>>
where
  S: sandbox::StandbySandbox,
  F: FnOnce() -> Fut,
  Fut: Future<Output = anyhow::Result<T>>,
{
  if eligible
    && let Some(pool) = standby_pool
    && let Some(lease) = pool.try_acquire()
  {
    return Ok(AcquiredSandbox::Standby(lease));
  }
  cold_start().await.map(AcquiredSandbox::Cold)
}

/// Returns whether `wlandr` is available for `task`, reusing the cached
/// startup probe or probing on-demand if a session arrives before the initial
/// background probe completes.
async fn session_wlandr_available(
  runner: &Runner,
  ctx: &Context,
  job: Uuid,
  task: &ferricheck_core::session::SessionTask,
) -> bool {
  if task.browser == BrowserName::Lightpanda || task.display == ferricheck_core::session::SessionDisplay::Screencast {
    return false;
  }
  let (known, probed) = {
    let env = runner.environment.read();
    (env.wlandr.is_some(), env.probed)
  };
  if known {
    return true;
  }
  if probed {
    return false;
  }
  let (probe_ctx, dir) = probe_place(runner, ctx, job);
  let version = environment::wlandr_version(probe_ctx, &dir).await;
  let available = version.is_some();
  if available {
    runner.environment.write().wlandr = version;
    runner.advertised.notify_one();
  }
  available
}

/// A job's sandbox, sharing its directory and, for a check, its read-only
/// secrets mount. Host-side session PID bookkeeping stays outside `job_dir`
/// under `<work_dir>/sessions/<job>` and is never bind-mounted into the
/// container.
async fn start_sandbox(runner: &Runner, ctx: &Context, job: &Job) -> anyhow::Result<Arc<sandbox::Container>> {
  let dir = exec::browser::job_dir(ctx, job.id);
  tokio::fs::create_dir_all(&dir).await?;
  let mut mounts = vec![Mount {
    path: dir,
    writable: true,
  }];
  if matches!(job.task, Task::Check { .. }) {
    let secrets = exec::browser::secrets_dir(ctx, job.id);
    exec::browser::create_secrets_dir(&secrets).await?;
    mounts.push(Mount {
      path: secrets,
      writable: false,
    });
  }
  plan(runner, ctx, job, 1)
    .context("this runner has no sandbox")?
    .start(&mounts)
    .await
}

/// What a job's sandbox is started from, on a runner that has them.
fn plan(runner: &Runner, ctx: &Context, job: &Job, workers: u32) -> Option<sandbox::Plan> {
  runner.sandbox.as_ref().map(|runtime| sandbox::Plan {
    runtime: runtime.clone(),
    job: job.id,
    egress: ctx.egress.as_ref().map(|egress| egress.address),
    limit: sandbox::job_limit(&job.task),
    workers,
  })
}

/// Says a job could not be started on this machine, as a platform error,
/// so the control plane runs it elsewhere rather than waiting out its lease.
async fn unstarted(plane: &ControlPlane, job: &Job, error: &str) {
  tracing::error!(job = %job.id, error, "job not started");
  let sent = match &job.task {
    Task::Session(_) => {
      plane
        .finish_session(
          job.id,
          &SessionOutcome {
            end: SessionEnd::Error,
            spec: None,
            actions: Vec::new(),
            error: Some(error.to_owned()),
            evidence: None,
            secrets: Vec::new(),
            profile_state: None,
            profile_error: None,
          },
        )
        .await
    },
    Task::Listing(_) => {
      plane
        .listing(
          job.id,
          &ferricheck_core::suite::ListingOutcome {
            cause: Some(ErrorCause::Platform),
            error: Some(error.to_owned()),
            ..Default::default()
          },
        )
        .await
    },
    Task::Suite(_) | Task::Check { .. } => {
      let outcome = Outcome::platform_error(0, error.to_owned());
      let report = RunReport {
        status: outcome.status,
        started_at: chrono::Utc::now(),
        duration_ms: 0,
        error: outcome.error,
        cause: outcome.cause,
        detail: outcome.detail,
        artifacts: Vec::new(),
        trace: None,
        browser: None,
        results: None,
      };
      plane.report(job.id, &report).await
    },
  };
  if let Err(error) = sent {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "could not say the job did not start; its lease will expire");
  }
}

/// Where a job asks a browser for its build: in its sandbox from its own
/// directory, or as a process of the runner's from the work directory.
fn probe_place<'a>(runner: &'a Runner, ctx: &'a Context, job: Uuid) -> (&'a Context, PathBuf) {
  if ctx.sandbox.is_some() {
    (ctx, exec::browser::job_dir(ctx, job))
  } else {
    (&runner.ctx, runner.ctx.work_dir.clone())
  }
}

/// The check's baselines put in place, `Some(None)` for a job that compares
/// no screenshots; `None` when they could not be, which is reported.
async fn baselines(
  runner: &Runner,
  ctx: &Context,
  plane: &ControlPlane,
  job: &Job,
) -> Option<Option<exec::visual::Prepared>> {
  let dir = exec::browser::job_dir(ctx, job.id);
  match exec::visual::prepare(job, plane, &runner.suites, &dir, exec::visual::platform(ctx)).await {
    Ok(visual) => Some(visual),
    Err(error) => {
      let reason = format!("could not put the check's baselines in place: {error:#}");
      unstarted(plane, job, &reason).await;
      None
    },
  }
}

/// Keeps each finished test's screenshots and names them on its event. A
/// trial's tests are not recorded, so its screenshots are not kept.
async fn keep_screenshots(
  plane: &ControlPlane,
  ctx: &Context,
  job: &Job,
  visual: Option<&exec::visual::Prepared>,
  results: &mut UnitResults,
) {
  let Some(visual) = visual.filter(|_| job.kind != JobKind::Trial) else {
    return;
  };
  let private = exec::files::private_dir(&ctx.work_dir, job.id);
  for event in &mut results.finished {
    event.visual = exec::visual::forward(plane, job.id, visual, &private, &event.event["outcome"])
      .await
      .0;
  }
}

/// A failed run through a tunnel that had no agent for a connection it
/// tried says the agent was gone, not that the target was down: it is
/// reported not judged, naming the tunnel. A run that failed otherwise, or
/// the platform already spoiled, stays as it was.
fn tunnel_verdict(job: &Job, egress: Option<&egress::Egress>, outcome: &mut Outcome) {
  let Some(tunnel) = &job.tunnel else {
    return;
  };
  if !outcome.status.is_failure()
    || outcome.cause == Some(ErrorCause::Platform)
    || !egress.is_some_and(egress::Egress::missed_agent)
  {
    return;
  }
  outcome.status = RunStatus::Error;
  outcome.cause = Some(ErrorCause::TunnelOffline);
  outcome.error = Some(match outcome.error.take() {
    Some(error) => format!("the tunnel {} had no agent connected, so: {error}", tunnel.name),
    None => format!("the tunnel {} had no agent connected", tunnel.name),
  });
}

async fn run_check(
  runner: &Runner,
  ctx: &Context,
  plane: &ControlPlane,
  job: &Job,
  egress: Option<&egress::Egress>,
  stop: &CancellationToken,
) {
  let browser = match browser_of(&job.task) {
    Some(name) => {
      let (probe_ctx, dir) = probe_place(runner, ctx, job.id);
      browser_build(runner, probe_ctx, &dir, name).await
    },
    None => None,
  };
  let signed_in = job
    .files
    .iter()
    .filter(|file| file.kind == ferricheck_core::browser::BrowserFileKind::StorageState)
    .flat_map(|file| ferricheck_core::browser::storage_state_values(&file.content))
    .collect();
  let secrets = Secrets::new(job.env.clone()).redacting("STORAGE_STATE", signed_in);
  let started_at = chrono::Utc::now();
  let watched = job.kind == JobKind::Trial
    && matches!(&job.task, Task::Check { spec } if matches!(spec.config, CheckConfig::Browser(_)));
  let (live, poster) = if watched {
    let (sender, receiver) = tokio::sync::watch::channel(Vec::new());
    (
      Some(sender),
      Some(tokio::spawn(post_progress(plane.clone(), job.id, receiver))),
    )
  } else {
    (None, None)
  };
  let Some(visual) = baselines(runner, ctx, plane, job).await else {
    return;
  };
  let outcome = tokio::select! {
    outcome = exec::execute(
      &job.task,
      &secrets,
      ctx,
      job.id,
      exec::browser::Extras {
        run: exec::browser::RunFacts {
          check_id: match &job.task {
            Task::Check { spec } => spec.check_id,
            _ => None,
          },
          attempt: job.attempt,
          trial: job.kind == JobKind::Trial,
        },
        capture: job.capture,
        visual: visual.as_ref(),
        live,
        trace: job.trace.as_ref(),
        files: &job.files,
      },
    ) => Some(outcome),
    // Executors without a child to stop end here; the others stop it and
    // return first.
    () = async {
      stop.cancelled().await;
      tokio::time::sleep(exec::STOP_GRACE + Duration::from_secs(1)).await;
    } => None,
  };
  if let Some(poster) = poster {
    poster.abort();
  }
  let Some(mut outcome) = outcome.filter(|_| !stop.is_cancelled()) else {
    tracing::info!(job = %job.id, "stopped");
    return;
  };
  tunnel_verdict(job, egress, &mut outcome);
  let trace = job.trace.clone().filter(|_| carried_trace(&job.task, &outcome));
  let (uploaded, missing) = upload_all(plane, job.id, &outcome.files).await;
  // A run the platform or a missing agent spoiled says nothing about its
  // tests either.
  let mut results = outcome
    .results
    .filter(|_| !outcome.cause.is_some_and(ErrorCause::is_unjudged));
  if let Some(results) = results.as_mut() {
    attach(results, &uploaded);
    keep_screenshots(plane, ctx, job, visual.as_ref(), results).await;
  }
  let artifacts = uploaded.into_iter().map(|(artifact, _)| artifact).collect();
  let mut detail = outcome.detail;
  if !missing.is_empty() {
    let note = format!("{}.", missing.join("; "));
    detail.capture_note = Some(match detail.capture_note.take() {
      Some(previous) => format!("{previous} {note}"),
      None => note,
    });
  }
  let report = RunReport {
    status: outcome.status,
    started_at,
    duration_ms: outcome.duration_ms,
    error: outcome.error,
    cause: outcome.cause,
    detail,
    artifacts,
    trace,
    browser,
    results,
  };
  tracing::info!(job = %job.id, status = %report.status, duration_ms = report.duration_ms, "finished");
  if let Err(error) = plane.report(job.id, &report).await {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "report failed; the lease will expire and the job rerun");
  }
}

/// Runs a suite unit and says how it ended. Beyond the browser slot every
/// job of its kind holds, it takes one more for each further ferridriver
/// worker the run asked for, as far as the runner has them free.
async fn run_unit(
  runner: &Runner,
  ctx: &Context,
  plane: &ControlPlane,
  job: &Job,
  task: &ferricheck_core::suite::SuiteTask,
  stop: &CancellationToken,
) {
  let mut extra = Vec::new();
  for _ in 1..task.workers {
    match runner.browsers.clone().try_acquire_owned() {
      Ok(permit) => extra.push(permit),
      Err(_) => break,
    }
  }
  let workers = u16::try_from(extra.len() + 1).unwrap_or(1);
  // A sandboxed unit's browsers are asked hourly by the probe; the unit's
  // own sandbox starts only once its files are in place.
  if runner.sandbox.is_none()
    && let Some(name) = browser_of(&job.task)
  {
    browser_build(runner, &runner.ctx, &runner.ctx.work_dir, name).await;
  }
  let secrets = Secrets::new(job.env.clone());
  let plan = plan(runner, ctx, job, u32::from(workers));
  let outcome = exec::suite::run(exec::suite::Unit {
    ctx,
    cache: &runner.suites,
    plane,
    job,
    task,
    secrets: &secrets,
    workers,
    stop,
    sandbox: plan.as_ref(),
  })
  .await;
  drop(extra);
  let Some(outcome) = outcome else {
    tracing::info!(job = %job.id, "unit stopped");
    return;
  };
  tracing::info!(job = %job.id, exit = ?outcome.exit_code, cause = ?outcome.cause, "unit finished");
  if let Err(error) = plane.outcome(job.id, &outcome).await {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "reporting the unit failed; its lease will expire and its tests go out again");
  }
}

/// Lists a suite from its shipped files, in its sandbox where the runner
/// has one, and reports the listing.
async fn run_listing(
  runner: &Runner,
  ctx: &Context,
  plane: &ControlPlane,
  job: &Job,
  task: &ferricheck_core::suite::ListingTask,
) {
  let plan = plan(runner, ctx, job, 1);
  let outcome = exec::suite::list(ctx, &runner.suites, plane, job, task, plan.as_ref()).await;
  tracing::info!(job = %job.id, tests = outcome.tests, cause = ?outcome.cause, "suite listed");
  if let Err(error) = plane.listing(job.id, &outcome).await {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "reporting the listing failed");
  }
}

/// `backoff` and up to half again, so runners turned away together by a
/// control plane restarting do not all come back at the same instant.
pub(crate) fn jittered(backoff: Duration) -> Duration {
  let half = u64::try_from(backoff.as_millis() / 2).unwrap_or(u64::MAX);
  let bytes = Uuid::new_v4().into_bytes();
  let random = u64::from(u16::from_be_bytes([bytes[0], bytes[1]]));
  backoff + Duration::from_millis(random % (half + 1))
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use ferricheck_core::BrowserName;
  use tokio_util::sync::CancellationToken;

  use super::{Asked, BROWSER_RETRY, REPROBE, RunnerConfig, instance, jittered, labels, probe_environment, start};

  /// A ferridriver whose Chromium fails to launch the first time it is
  /// asked, as one does on a machine too busy to start it in time.
  #[cfg(unix)]
  fn flaky_ferridriver(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("ferridriver");
    std::fs::write(
      &path,
      r#"#!/bin/sh
case "$*" in
  *--version*) echo "ferridriver 0.8.1 (test)" ;;
  *chromium*)
    if [ -e chromium-failed ]; then echo '{"status":"ok","value":"Chrome/157.0.8103.78"}'
    else : > chromium-failed; echo "Timeout 30000ms exceeded" >&2; exit 1; fi ;;
  *firefox*) echo '{"status":"ok","value":"firefox/160.0"}' ;;
  *) echo '{"status":"ok","value":"webkit-playwright/2388"}' ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn a_browser_that_would_not_launch_is_asked_again_within_seconds() {
    let root = std::env::temp_dir().join(format!("ferricheck-probe-{}", uuid::Uuid::now_v7()));
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let runner = Arc::new(
      start(&RunnerConfig {
        url: "http://127.0.0.1:9".parse().unwrap(),
        location_key: Some("fcl_test".to_owned()),
        token: None,
        name: None,
        concurrency: 1,
        browsers: 1,
        ferridriver: flaky_ferridriver(&root),
        work_dir: Some(work),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: false,
        sessions: crate::session::SessionConfig::default(),
        sandbox: crate::sandbox::SandboxConfig::default(),
      })
      .await
      .unwrap(),
    );
    let shutdown = CancellationToken::new();
    tokio::spawn(probe_environment(runner.clone(), shutdown.clone()));
    if let Some(pool) = &runner.worker_pool {
      let pool = pool.clone();
      tokio::spawn(async move {
        let _ = pool.start().await;
      });
    }
    if let Some(pool) = &runner.standby_pool {
      pool.start().await;
    }

    let probed = tokio::time::Instant::now();
    while !runner.environment.read().probed {
      assert!(probed.elapsed() < Duration::from_secs(10), "the first probe ends");
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runner.environment.read().browser(BrowserName::Chromium).is_none());
    assert!(runner.environment.read().browser(BrowserName::Firefox).is_some());
    while runner.environment.read().browser(BrowserName::Chromium).is_none() {
      assert!(
        probed.elapsed() < BROWSER_RETRY * 3,
        "Chromium is asked again within seconds, not at the hourly probe"
      );
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
    shutdown.cancel();
    std::fs::remove_dir_all(&root).unwrap();
  }

  #[test]
  fn a_browser_failing_again_waits_longer_each_time() {
    let mut asked = Asked::default();
    assert!(asked.left().is_zero(), "never asked, it is asked at once");
    let mut waits = Vec::new();
    for _ in 0..12 {
      asked.answered(false);
      waits.push(asked.stands());
    }
    assert_eq!(
      waits[..4],
      [BROWSER_RETRY, BROWSER_RETRY * 2, BROWSER_RETRY * 4, BROWSER_RETRY * 8]
    );
    assert_eq!(waits.last(), Some(&REPROBE), "never longer than the hourly probe");
    asked.answered(true);
    assert_eq!(asked.stands(), REPROBE);
    asked.answered(false);
    assert_eq!(
      asked.stands(),
      BROWSER_RETRY,
      "a browser that launched since starts over"
    );
  }

  #[test]
  fn retries_spread_over_half_again_their_backoff() {
    let backoff = Duration::from_secs(2);
    let waits: std::collections::BTreeSet<Duration> = (0..50).map(|_| jittered(backoff)).collect();
    assert!(
      waits.iter().all(|wait| (backoff..=backoff * 3 / 2).contains(wait)),
      "{waits:?}"
    );
    assert!(waits.len() > 10, "runners retry at different moments: {waits:?}");
  }

  #[test]
  fn labels_are_checked_and_deduplicated() {
    let given = ["region:eu", " gpu ", "gpu", ""].map(str::to_owned);
    assert_eq!(labels(&given).unwrap(), ["gpu", "region:eu"]);
    assert!(labels(&["GPU".to_owned()]).is_err());
  }

  #[test]
  fn a_work_directory_keeps_its_runner_instance() {
    let root = std::env::temp_dir().join(format!("ferricheck-instance-{}", uuid::Uuid::now_v7()));
    let (one, two) = (root.join("one"), root.join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();

    let first = instance(&one).unwrap();
    assert_eq!(instance(&one).unwrap(), first, "a restart is the same runner");
    assert_ne!(
      instance(&two).unwrap(),
      first,
      "another work directory is another runner"
    );
    assert_eq!(
      std::fs::read_to_string(one.join("instance")).unwrap(),
      first.to_string()
    );

    std::fs::write(one.join("instance"), "not an id").unwrap();
    let fresh = instance(&one).unwrap();
    assert_ne!(fresh, first);
    assert_eq!(instance(&one).unwrap(), fresh, "a damaged file is replaced, once");
    std::fs::remove_dir_all(&root).unwrap();
  }

  struct FakeStandbySandbox {
    id: String,
    dir: std::path::PathBuf,
    destroyed: std::sync::atomic::AtomicBool,
    destroyed_log: Arc<parking_lot::Mutex<Vec<String>>>,
  }

  impl crate::sandbox::standby::StandbySandbox for FakeStandbySandbox {
    fn id(&self) -> &str {
      &self.id
    }
    fn work_dir(&self) -> &std::path::Path {
      &self.dir
    }
    fn is_alive(&self) -> bool {
      !self.destroyed.load(std::sync::atomic::Ordering::Acquire)
    }
    fn destroy(&self) -> crate::sandbox::standby::BoxFuture<'_, ()> {
      Box::pin(async move {
        if !self.destroyed.swap(true, std::sync::atomic::Ordering::AcqRel) {
          self.destroyed_log.lock().push(self.id.clone());
        }
      })
    }
  }

  struct FakeStandbySpawner {
    next: std::sync::atomic::AtomicU64,
    destroyed_log: Arc<parking_lot::Mutex<Vec<String>>>,
  }

  impl crate::sandbox::standby::StandbySpawner for FakeStandbySpawner {
    type Sandbox = FakeStandbySandbox;
    fn boot_empty(&self) -> crate::sandbox::standby::BoxFuture<'_, anyhow::Result<Self::Sandbox>> {
      Box::pin(async move {
        let n = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(FakeStandbySandbox {
          id: format!("standby-{n}"),
          dir: std::path::PathBuf::from(format!("/tmp/standby-{n}")),
          destroyed: std::sync::atomic::AtomicBool::new(false),
          destroyed_log: self.destroyed_log.clone(),
        })
      })
    }
  }

  #[test]
  fn standby_eligibility_includes_browser_checks_and_sessions() {
    use super::can_use_standby;

    let browser_check: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "check", "checkId": null, "kind": "browser", "config": { "script": "x" },
      "timeoutMs": 30000, "degradedMs": null,
    }))
    .unwrap();
    let http_check: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "check", "checkId": null, "kind": "http", "config": { "url": "https://example.com" },
      "timeoutMs": 10000, "degradedMs": null,
    }))
    .unwrap();
    let short_session_task: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "ferridriver",
      "url": "https://example.com", "maxSeconds": 120, "idleSeconds": 60,
    }))
    .unwrap();
    let long_session_task: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "ferridriver",
      "url": "https://example.com", "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let extendable_session_task: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "cdp",
      "url": "https://example.com", "maxSeconds": 120, "idleSeconds": 60, "extendableTo": 900,
    }))
    .unwrap();
    let mcp_session_task: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "mcp",
      "url": "https://example.com", "maxSeconds": 60, "idleSeconds": 30,
    }))
    .unwrap();
    let suite_task: ferricheck_core::protocol::Task = serde_json::from_value(serde_json::json!({
      "type": "suite", "runId": uuid::Uuid::nil(), "unitId": uuid::Uuid::nil(), "delivery": 1,
      "manifest": "abc", "workdir": "", "mode": "test", "tests": [], "workers": 2,
      "browser": "chromium", "timeoutMs": 120_000,
    }))
    .unwrap();
    assert!(can_use_standby(&browser_check));
    assert!(can_use_standby(&short_session_task));
    assert!(can_use_standby(&mcp_session_task));
    assert!(
      !can_use_standby(&long_session_task),
      "900s session exceeds standby max job duration and must cold-start"
    );
    assert!(
      !can_use_standby(&extendable_session_task),
      "session extendable past standby max job duration must cold-start"
    );
    assert!(!can_use_standby(&http_check));
    assert!(!can_use_standby(&suite_task));
  }

  #[tokio::test]
  async fn standby_or_cold_dispatch_claims_single_use_and_falls_back_when_empty_or_ineligible() {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use parking_lot::Mutex;

    use super::{AcquiredSandbox, acquire_sandbox_or_cold};
    use crate::sandbox::standby::{StandbyPool, StandbyPoolOptions};

    let destroyed_log = Arc::new(Mutex::new(Vec::new()));
    let spawner = Arc::new(FakeStandbySpawner {
      next: AtomicU64::new(1),
      destroyed_log: destroyed_log.clone(),
    });
    let pool = StandbyPool::with_spawner(
      StandbyPoolOptions {
        warm_standby: 1,
        idle_ttl: Duration::from_secs(60),
        reap_interval: Duration::from_secs(30),
        initial_boot_backoff: Duration::from_millis(10),
        max_boot_backoff: Duration::from_millis(50),
      },
      spawner,
    );
    pool.start().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while pool.stats().ready < 1 {
      assert!(tokio::time::Instant::now() < deadline, "standby container booted");
      tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let cold_calls = Arc::new(AtomicUsize::new(0));
    let first = acquire_sandbox_or_cold(Some(pool.as_ref()), true, || {
      let cold_calls = cold_calls.clone();
      async move {
        cold_calls.fetch_add(1, Ordering::SeqCst);
        Ok::<_, anyhow::Error>("cold")
      }
    })
    .await
    .unwrap();
    let AcquiredSandbox::Standby(lease) = first else {
      panic!("expected warm standby lease");
    };
    assert_eq!(cold_calls.load(Ordering::SeqCst), 0);
    let leased_id = lease.id().to_owned();
    lease.destroy().await;
    assert!(
      destroyed_log.lock().contains(&leased_id),
      "standby lease is unconditionally destroyed on completion"
    );

    let ineligible = acquire_sandbox_or_cold(Some(pool.as_ref()), false, || {
      let cold_calls = cold_calls.clone();
      async move {
        cold_calls.fetch_add(1, Ordering::SeqCst);
        Ok::<_, anyhow::Error>("cold-session")
      }
    })
    .await
    .unwrap();
    assert!(matches!(ineligible, AcquiredSandbox::Cold("cold-session")));
    assert_eq!(cold_calls.load(Ordering::SeqCst), 1);

    pool.shutdown().await;
    let after_shutdown = acquire_sandbox_or_cold(Some(pool.as_ref()), true, || {
      let cold_calls = cold_calls.clone();
      async move {
        cold_calls.fetch_add(1, Ordering::SeqCst);
        Ok::<_, anyhow::Error>("cold-after-empty")
      }
    })
    .await
    .unwrap();
    assert!(matches!(after_shutdown, AcquiredSandbox::Cold("cold-after-empty")));
    assert_eq!(cold_calls.load(Ordering::SeqCst), 2);

    let no_pool: Option<&StandbyPool<FakeStandbySandbox>> = None;
    let disabled = acquire_sandbox_or_cold(no_pool, true, || async { Ok::<_, anyhow::Error>("cold-none") })
      .await
      .unwrap();
    assert!(matches!(disabled, AcquiredSandbox::Cold("cold-none")));
  }

  #[test]
  fn session_registry_lives_outside_job_dir() {
    let work = std::env::temp_dir().join(format!("ferricheck-standby-reg-{}", uuid::Uuid::now_v7()));
    let job_id = uuid::Uuid::now_v7();
    let ctx = crate::exec::Context {
      policy: crate::exec::Policy { allow_private: false },
      tls: crate::exec::http::TlsConfigs::new(&[]).unwrap(),
      proxies: Arc::new(crate::exec::net::Proxies::none()),
      ferridriver: "ferridriver".into(),
      wlandr: "wlandr".into(),
      work_dir: work.clone(),
      egress: None,
      sandbox: None,
      session_switches: Arc::from([]),
      worker_pool: None,
      process_tracker: Some(Arc::new(crate::groups::GroupTracker)),
      file_opener: Arc::new(crate::exec::NixFileOpener),
      bot_auth: None,
    };
    let job_dir = crate::exec::browser::job_dir(&ctx, job_id);
    let registry_dir = crate::session::registry_dir(&ctx, job_id);
    assert_eq!(registry_dir, work.join("sessions").join(job_id.to_string()));
    assert!(
      !registry_dir.starts_with(&job_dir),
      "host PID registry must never live inside job_dir"
    );
    assert!(!job_dir.starts_with(&registry_dir));
  }

  #[tokio::test]
  async fn capabilities_advertise_worker_pool_standby_and_mobile_devices() {
    let root = std::env::temp_dir().join(format!("ferricheck-caps-{}", uuid::Uuid::now_v7()));
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let runner = start(&RunnerConfig {
      url: "http://127.0.0.1:9".parse().unwrap(),
      location_key: Some("fcl_test".to_owned()),
      token: None,
      name: None,
      concurrency: 2,
      browsers: 1,
      ferridriver: "ferridriver".into(),
      work_dir: Some(work),
      allow_private_targets: false,
      ca_file: None,
      listen: None,
      labels: Vec::new(),
      egress_proxy: false,
      sessions: crate::session::SessionConfig::default(),
      sandbox: crate::sandbox::SandboxConfig::default(),
    })
    .await
    .unwrap();

    let initial = runner.capabilities();
    assert!(!initial.worker_pool);
    assert_eq!(initial.standby_sandboxes, 0);
    assert_eq!(initial.mobile_devices, Vec::new());

    let device = ferricheck_core::mobile::DeviceCapability {
      platform: ferricheck_core::mobile::MobilePlatform::Ios,
      model: "iPhone 16".into(),
      os_version: "18.2".into(),
      max_slots: 2,
      available_slots: 2,
      emulator: true,
    };
    runner.mobile_devices.write().push(device.clone());
    let updated = runner.capabilities();
    assert_eq!(updated.mobile_devices, vec![device]);

    std::fs::remove_dir_all(&root).unwrap();
  }
}
