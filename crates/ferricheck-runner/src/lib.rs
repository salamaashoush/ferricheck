//! The ferricheck runner: claims jobs from the control plane for its
//! location, runs them, uploads what they produced and reports the result.
//! It only ever makes outbound requests, so it can sit behind any firewall.

pub mod client;
pub mod egress;
pub mod environment;
pub mod exec;
pub mod health;
pub mod sandbox;
pub mod secrets;
pub mod session;
pub mod tunnel;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::protocol::{
  Artifact, BrowserBuild, Capabilities, ClaimRequest, ClaimResponse, HeartbeatRequest, Job, Offer, PROTOCOL_VERSION,
  ResourceSlots, RunReport, Slot, Task, valid_label,
};
use ferricheck_core::session::{SessionEnd, SessionOutcome};
use ferricheck_core::suite::{AttachedArtifact, UnitResults};
use ferricheck_core::{BrowserName, CheckConfig, ErrorCause, Isolation, JobKind, Resource};
use futures::StreamExt as _;
use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::{ControlPlane, UploadError};
use crate::environment::Environment;
use crate::exec::{Context, LocalFile, Outcome, Policy};
use crate::health::{Health, Slots};
use crate::sandbox::Mount;
use crate::secrets::Secrets;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, clap::Args)]
pub struct RunnerConfig {
  /// The control plane's base URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  pub url: url::Url,

  /// The runner token from the location's settings page.
  #[arg(long, env = "FERRICHECK_RUNNER_TOKEN", hide_env_values = true)]
  pub token: String,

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
  pub sandbox: sandbox::SandboxConfig,
}

/// How often the runner asks ferridriver and its browsers for their
/// versions again, so an upgrade in place shows up on later runs.
const REPROBE: Duration = Duration::from_hours(1);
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
struct Probed([tokio::sync::Mutex<Option<std::time::Instant>>; 3]);

impl Probed {
  fn of(&self, name: BrowserName) -> &tokio::sync::Mutex<Option<std::time::Instant>> {
    let at = BrowserName::ALL.iter().position(|b| *b == name).unwrap_or(0);
    &self.0[at]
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
}

impl Runner {
  fn capabilities(&self) -> Capabilities {
    let environment = self.environment.read();
    let free = |pool: &Semaphore| u32::try_from(pool.available_permits()).unwrap_or(0);
    Capabilities {
      kinds: JobKind::CURRENT.to_vec(),
      browsers: environment.browsers.clone(),
      browsers_probed: environment.probed,
      ferridriver: environment.ferridriver.clone(),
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
      tunnels: true,
      plain_scripts: true,
    }
  }
}

/// The certificates in the runner's CA file.
fn extra_roots(path: Option<&std::path::Path>) -> anyhow::Result<Vec<CertificateDer<'static>>> {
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
      "`{bad}` is not a valid label: use lowercase letters, digits and `:._-/`, starting with a letter or digit"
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

async fn start(config: &RunnerConfig) -> anyhow::Result<Runner> {
  let labels = labels(&config.labels)?;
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
  let sandbox = sandbox::Runtime::new(&config.sandbox, &work_dir).await?;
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
    plane: ControlPlane::new(config.url.clone(), &config.token, &roots)?,
    ctx: Context {
      policy: Policy {
        allow_private: config.allow_private_targets,
      },
      tls: exec::http::TlsConfigs::new(&roots)?,
      proxies: Arc::new(exec::net::Proxies::from_env()),
      ferridriver: config.ferridriver.clone(),
      work_dir: work_dir.clone(),
      egress: None,
      sandbox: None,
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
  // A sandbox's processes end with its container, which a crash takes with
  // it, so only sessions run as processes can be left behind.
  if runner.sandbox.is_none() {
    let runner = runner.clone();
    tokio::spawn(async move { session::sweep(&runner.ctx).await });
  }
  tokio::spawn({
    let runner = runner.clone();
    async move { runner.suites.sweep().await }
  });
  // Leases are renewed until the last job drains, not until shutdown starts.
  let drained = CancellationToken::new();
  let heartbeat = tokio::spawn(heartbeats(runner.clone(), drained.clone()));

  let mut backoff = Duration::from_secs(1);
  while !shutdown.is_cancelled() {
    runner.health.turned();
    let free = u32::try_from(runner.slots.available_permits()).unwrap_or(0);
    if free == 0 {
      // Full: claiming is pointless until a slot frees. Heartbeats keep
      // the leases.
      tokio::select! {
        () = runner.freed.notified() => {},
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
      in_flight: Vec::new(),
      slots: runner.concurrency,
      ferridriver: capabilities.ferridriver.clone(),
      browsers: capabilities.browsers.clone(),
      protocol: PROTOCOL_VERSION,
      capabilities: Some(capabilities),
    };
    let Some(response) = claim(&runner, request, browsers_busy, &shutdown).await else {
      if shutdown.is_cancelled() {
        break;
      }
      continue;
    };
    match response {
      Ok(response) if response.protocol < 2 => {
        tracing::error!(
          "the control plane is older than this runner and does not offer jobs; upgrade it before its runners"
        );
        tokio::select! {
          () = tokio::time::sleep(Duration::from_secs(30)) => {},
          () = shutdown.cancelled() => break,
        }
      },
      Ok(response) => {
        backoff = Duration::from_secs(1);
        runner.health.polled(response.queued);
        for offer in response.offers {
          take_offer(&runner, &offer);
        }
      },
      Err(error) => {
        runner.health.claim_failed();
        tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "claim failed");
        tokio::select! {
          () = tokio::time::sleep(backoff) => {},
          () = shutdown.cancelled() => break,
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
      },
    }
  }

  tracing::info!("draining jobs in flight");
  let _ = tokio::time::timeout(Duration::from_secs(120), runner.slots.acquire_many(runner.concurrency)).await;
  drained.cancel();
  let _ = heartbeat.await;
  Ok(())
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
/// reaches the job within a round trip.
async fn heartbeats(runner: Arc<Runner>, stop: CancellationToken) {
  let mut backoff = Duration::from_secs(1);
  while !stop.is_cancelled() {
    let request = HeartbeatRequest {
      version: VERSION.to_owned(),
      running: runner.in_flight.ids(),
      capabilities: runner.capabilities(),
      wait_ms: LONG_POLL_MS,
    };
    let response = tokio::select! {
      response = runner.plane.heartbeat(&request) => response,
      () = stop.cancelled() => break,
    };
    match response {
      Ok(response) => {
        backoff = Duration::from_secs(1);
        runner.health.answered();
        for id in response.cancelled {
          runner.in_flight.cancel(id);
        }
      },
      Err(error) => {
        tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "heartbeat failed");
        tokio::select! {
          () = tokio::time::sleep(backoff) => {},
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
        probe_with(&runner, &ctx).await;
        if let Some(container) = container {
          container.destroy().await;
        }
        REPROBE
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

async fn probe_with(runner: &Arc<Runner>, ctx: &Context) {
  let found = environment::ferridriver_version(ctx, &ctx.work_dir).await;
  tracing::info!(ferridriver = found.as_deref().unwrap_or("not found"), "environment");
  let present = found.is_some();
  runner.environment.write().ferridriver = found;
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
}

/// The build of a browser a job is about to use, asking the browser (run
/// from `dir` with `ctx`) when it has not been asked within the hour. Jobs
/// for the same browser wait for one answer rather than each starting a
/// browser to ask.
async fn browser_build(
  runner: &Runner,
  ctx: &Context,
  dir: &std::path::Path,
  name: BrowserName,
) -> Option<BrowserBuild> {
  let mut asked = runner.probed.of(name).lock().await;
  if asked.is_none_or(|at| at.elapsed() > REPROBE) {
    let version = environment::browser_version(ctx, dir, name).await;
    tracing::info!(
      browser = name.as_str(),
      version = version.as_deref().unwrap_or("not available"),
      "browser"
    );
    runner.environment.write().set_browser(name, version);
    *asked = Some(std::time::Instant::now());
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
    Task::Explore { browser, .. } => Some(*browser),
    Task::Suite(task) => Some(task.browser),
    Task::Session(_) => None,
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
    Task::Explore { .. } | Task::Session(_) | Task::Suite(_) => false,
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
      Ok(job) => run_job(&runner, plane, job, cpu, browser).await,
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
    || matches!(task, Task::Explore { .. } | Task::Session(_) | Task::Suite(_))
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
  runner.in_flight.remove(id);
}

/// Sends the steps of a test someone is watching, at most a few times a
/// second; a lost update is replaced by the next one, so none is retried.
async fn post_progress(
  plane: ControlPlane,
  job: uuid::Uuid,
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
/// tunnel it names, or the runner's policy for a browser job on a runner
/// that enforces it there or runs it in a sandbox, whose only way out the
/// proxy is.
async fn egress_for(runner: &Runner, plane: &ControlPlane, job: &Job) -> std::io::Result<Option<egress::Egress>> {
  let upstream = if job.tunnel.is_some() {
    egress::Upstream::Tunnel(egress::TunnelSocket::new(plane.clone(), job.id))
  } else if (runner.egress_proxy || runner.sandbox.is_some()) && needs_browser(&job.task) {
    egress::Upstream::Direct(runner.ctx.clone())
  } else {
    return Ok(None);
  };
  egress::Egress::start(upstream).await.map(Some)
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
    .map_or_else(|| runner.ctx.clone(), |egress| runner.ctx.through(egress.settings()));
  if let Some(tunnel) = &job.tunnel {
    tracing::info!(job = %job.id, tunnel = %tunnel.name, "the job's connections leave through its tunnel");
  }
  // A suite unit starts its own, once its files are in place.
  let sandbox = if runner.sandbox.is_some() && needs_browser(&job.task) && !matches!(job.task, Task::Suite(_)) {
    match start_sandbox(runner, &ctx, job).await {
      Ok(container) => {
        ctx = ctx.in_sandbox(container.clone());
        Some(container)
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
    Task::Session(task) => tokio::select! {
      () = session::host(&ctx, plane, job.id, task) => {},
      () = stop.cancelled() => tracing::info!(job = %job.id, "session stopped"),
    },
    Task::Suite(task) => run_unit(runner, &ctx, plane, job, task, stop).await,
    Task::Check { .. } | Task::Explore { .. } => run_check(runner, &ctx, plane, job, stop).await,
  }
  if let Some(container) = sandbox {
    container.destroy().await;
  }
}

/// A job's sandbox, sharing its directory and, for a session, the
/// session's bookkeeping.
async fn start_sandbox(runner: &Runner, ctx: &Context, job: &Job) -> anyhow::Result<Arc<sandbox::Container>> {
  let dir = exec::browser::job_dir(ctx, job.id);
  tokio::fs::create_dir_all(&dir).await?;
  let mut mounts = vec![Mount {
    path: dir,
    writable: true,
  }];
  if matches!(job.task, Task::Session(_)) {
    let registry = session::registry_dir(ctx, job.id);
    tokio::fs::create_dir_all(&registry).await?;
    mounts.push(Mount {
      path: registry,
      writable: true,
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
          },
        )
        .await
    },
    Task::Suite(_) | Task::Check { .. } | Task::Explore { .. } => {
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
  ctx: &exec::Context,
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
  job: &Job,
  visual: Option<&exec::visual::Prepared>,
  results: &mut UnitResults,
) {
  let Some(visual) = visual.filter(|_| job.kind != JobKind::Trial) else {
    return;
  };
  for event in &mut results.finished {
    event.visual = exec::visual::forward(plane, job.id, visual, &event.event["outcome"])
      .await
      .0;
  }
}

async fn run_check(runner: &Runner, ctx: &exec::Context, plane: &ControlPlane, job: &Job, stop: &CancellationToken) {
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
  let Some(outcome) = outcome.filter(|_| !stop.is_cancelled()) else {
    tracing::info!(job = %job.id, "stopped");
    return;
  };
  let trace = job.trace.clone().filter(|_| carried_trace(&job.task, &outcome));
  let (uploaded, missing) = upload_all(plane, job.id, &outcome.files).await;
  // A run the platform spoiled says nothing about its tests either.
  let mut results = outcome.results.filter(|_| outcome.cause != Some(ErrorCause::Platform));
  if let Some(results) = results.as_mut() {
    attach(results, &uploaded);
    keep_screenshots(plane, job, visual.as_ref(), results).await;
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
  ctx: &exec::Context,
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

#[cfg(test)]
mod tests {
  use super::labels;

  #[test]
  fn labels_are_checked_and_deduplicated() {
    let given = ["region:eu", " gpu ", "gpu", ""].map(str::to_owned);
    assert_eq!(labels(&given).unwrap(), ["gpu", "region:eu"]);
    assert!(labels(&["GPU".to_owned()]).is_err());
  }
}
