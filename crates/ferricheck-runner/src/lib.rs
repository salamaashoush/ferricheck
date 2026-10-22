//! The ferricheck runner: claims jobs from the control plane for its
//! location, runs them, uploads what they produced and reports the result.
//! It only ever makes outbound requests, so it can sit behind any firewall.

pub mod client;
pub mod environment;
pub mod exec;
pub mod health;
pub mod recorder;
pub mod secrets;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::protocol::{BrowserBuild, ClaimRequest, Job, RunReport, Task};
use ferricheck_core::{BrowserName, CheckConfig, JobKind};
use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::environment::Environment;
use crate::exec::{Context, Outcome, Policy};
use crate::health::{Health, Slots};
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
}

/// How often the runner asks ferridriver and its browsers for their
/// versions again, so an upgrade in place shows up on later runs.
const REPROBE: Duration = Duration::from_hours(1);

/// When each browser was last asked for its version.
#[derive(Default)]
struct Probed(tokio::sync::Mutex<Vec<(BrowserName, std::time::Instant)>>);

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
  concurrency: u32,
  environment: Arc<RwLock<Environment>>,
  probed: Probed,
  health: Arc<Health>,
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

async fn start(config: &RunnerConfig) -> anyhow::Result<Runner> {
  let work_dir = config
    .work_dir
    .clone()
    .unwrap_or_else(|| std::env::temp_dir().join("ferricheck-runner"));
  tokio::fs::create_dir_all(&work_dir)
    .await
    .with_context(|| format!("creating {}", work_dir.display()))?;
  let roots = extra_roots(config.ca_file.as_deref())?;
  let concurrency = config.concurrency.max(1);
  let slots = Arc::new(Semaphore::new(concurrency as usize));
  let browsers = Arc::new(Semaphore::new(config.browsers.max(1) as usize));
  let environment = Arc::new(RwLock::new(Environment::default()));
  let health = Arc::new(Health::new(
    Slots {
      pool: slots.clone(),
      total: concurrency,
    },
    Slots {
      pool: browsers.clone(),
      total: config.browsers.max(1),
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
      work_dir,
    },
    slots,
    browsers,
    in_flight: InFlight::default(),
    freed: Notify::new(),
    concurrency,
    environment,
    probed: Probed::default(),
    health,
  };
  tracing::info!(
    url = %config.url,
    concurrency = config.concurrency,
    proxies = ?runner.ctx.proxies,
    extra_roots = roots.len(),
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
    async move { recorder::sweep(&runner.ctx).await }
  });

  let mut backoff = Duration::from_secs(1);
  while !shutdown.is_cancelled() {
    runner.health.turned();
    let free = u32::try_from(runner.slots.available_permits()).unwrap_or(0);
    let environment = runner.environment.read().clone();
    let request = ClaimRequest {
      capacity: free,
      // Busy runners still call in, to renew their leases.
      wait_ms: if free > 0 { 20_000 } else { 0 },
      version: VERSION.to_owned(),
      in_flight: runner.in_flight.ids(),
      slots: runner.concurrency,
      ferridriver: environment.ferridriver,
      browsers: environment.browsers,
    };
    let response = tokio::select! {
      response = runner.plane.claim(&request) => response,
      () = shutdown.cancelled() => break,
    };
    match response {
      Ok(response) => {
        backoff = Duration::from_secs(1);
        runner.health.polled(response.queued);
        for id in response.cancelled {
          tracing::info!(job = %id, "job cancelled by the control plane");
          runner.in_flight.cancel(id);
        }
        for job in response.jobs {
          spawn_job(&runner, job).await;
        }
        if free == 0 {
          // Full: wake when a slot frees, or in time to renew leases.
          tokio::select! {
            () = runner.freed.notified() => {},
            () = tokio::time::sleep(Duration::from_secs(20)) => {},
            () = shutdown.cancelled() => break,
          }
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
  Ok(())
}

/// Learns the ferridriver build in the background, so the runner takes
/// work at once.
async fn probe_environment(runner: Arc<Runner>, shutdown: CancellationToken) {
  loop {
    let found = environment::ferridriver_version(&runner.ctx).await;
    tracing::info!(ferridriver = found.as_deref().unwrap_or("not found"), "environment");
    runner.environment.write().ferridriver = found;
    tokio::select! {
      () = tokio::time::sleep(REPROBE) => {},
      () = shutdown.cancelled() => return,
    }
  }
}

/// The build of a browser a job is about to use, asking the browser when
/// it has not been asked within the hour. Jobs for the same browser wait
/// for one answer rather than each starting a browser to ask.
async fn browser_build(runner: &Runner, name: BrowserName) -> Option<BrowserBuild> {
  let mut probed = runner.probed.0.lock().await;
  let last = probed.iter().find(|(browser, _)| *browser == name).map(|(_, at)| *at);
  if last.is_none_or(|at| at.elapsed() > REPROBE) {
    let version = environment::browser_version(&runner.ctx, name).await;
    tracing::info!(
      browser = name.as_str(),
      version = version.as_deref().unwrap_or("not available"),
      "browser"
    );
    runner.environment.write().set_browser(name, version);
    probed.retain(|(browser, _)| *browser != name);
    probed.push((name, std::time::Instant::now()));
  }
  drop(probed);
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
    Task::Record(_) => None,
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
    Task::Explore { .. } | Task::Record(_) => false,
  }
}

async fn spawn_job(runner: &Arc<Runner>, job: Job) {
  let Ok(slot) = runner.slots.clone().acquire_owned().await else {
    return;
  };
  let token = CancellationToken::new();
  runner.in_flight.insert(job.id, token.clone());
  let runner = runner.clone();
  tokio::spawn(async move {
    let id = job.id;
    let is_browser = matches!(&job.task, Task::Check { spec } if spec.config.kind().uses_browser())
      || matches!(job.task, Task::Explore { .. } | Task::Record(_));
    let browser_slot = if is_browser {
      runner.browsers.clone().acquire_owned().await.ok()
    } else {
      None
    };
    tokio::select! {
      () = handle(&runner, &job) => {},
      () = token.cancelled() => tracing::info!(job = %id, "stopped"),
    }
    drop(browser_slot);
    let _ = tokio::fs::remove_dir_all(exec::browser::job_dir(&runner.ctx, id)).await;
    runner.in_flight.remove(id);
    drop(slot);
    runner.freed.notify_one();
  });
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

async fn handle(runner: &Runner, job: &Job) {
  if let Task::Record(task) = &job.task {
    recorder::record(&runner.ctx, &runner.plane, job.id, task).await;
    return;
  }
  let browser = match browser_of(&job.task) {
    Some(name) => browser_build(runner, name).await,
    None => None,
  };
  let secrets = Secrets::new(job.env.clone());
  let started_at = chrono::Utc::now();
  let watched = job.kind == JobKind::Trial
    && matches!(&job.task, Task::Check { spec } if matches!(spec.config, CheckConfig::Browser(_)));
  let (live, poster) = if watched {
    let (sender, receiver) = tokio::sync::watch::channel(Vec::new());
    (
      Some(sender),
      Some(tokio::spawn(post_progress(runner.plane.clone(), job.id, receiver))),
    )
  } else {
    (None, None)
  };
  let outcome = exec::execute(
    &job.task,
    &secrets,
    &runner.ctx,
    job.id,
    job.capture,
    live,
    job.trace.as_ref(),
  )
  .await;
  let trace = job.trace.clone().filter(|_| carried_trace(&job.task, &outcome));
  if let Some(poster) = poster {
    poster.abort();
  }
  let mut artifacts = Vec::new();
  for file in &outcome.files {
    match tokio::fs::read(&file.path).await {
      Ok(bytes) => match runner.plane.upload(job.id, &file.name, file.content_type, bytes).await {
        Ok(mut artifact) => {
          artifact.kind = Some(file.kind);
          artifacts.push(artifact);
        },
        Err(error) => tracing::warn!(job = %job.id, file = file.name, error = %format!("{error:#}"), "upload failed"),
      },
      Err(error) => tracing::warn!(job = %job.id, file = file.name, %error, "could not read artifact"),
    }
  }
  let report = RunReport {
    status: outcome.status,
    started_at,
    duration_ms: outcome.duration_ms,
    error: outcome.error,
    cause: outcome.cause,
    detail: outcome.detail,
    artifacts,
    trace,
    browser,
  };
  tracing::info!(job = %job.id, status = %report.status, duration_ms = report.duration_ms, "finished");
  if let Err(error) = runner.plane.report(job.id, &report).await {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "report failed; the lease will expire and the job rerun");
  }
}
