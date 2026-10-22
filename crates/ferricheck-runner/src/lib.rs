//! The ferricheck runner: claims jobs from the control plane for its
//! location, runs them, uploads what they produced and reports the result.
//! It only ever makes outbound requests, so it can sit behind any firewall.

pub mod client;
pub mod exec;
pub mod secrets;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::protocol::{ClaimRequest, Job, RunReport, Task};
use ferricheck_core::{CheckConfig, JobKind};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::exec::{Context, Policy};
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
}

pub async fn run(config: RunnerConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
  let work_dir = config
    .work_dir
    .clone()
    .unwrap_or_else(|| std::env::temp_dir().join("ferricheck-runner"));
  tokio::fs::create_dir_all(&work_dir)
    .await
    .with_context(|| format!("creating {}", work_dir.display()))?;
  let runner = Arc::new(Runner {
    plane: ControlPlane::new(config.url.clone(), &config.token)?,
    ctx: Context {
      policy: Policy {
        allow_private: config.allow_private_targets,
      },
      tls: exec::http::TlsConfigs::new()?,
      ferridriver: config.ferridriver.clone(),
      work_dir,
    },
    slots: Arc::new(Semaphore::new(config.concurrency.max(1) as usize)),
    browsers: Arc::new(Semaphore::new(config.browsers.max(1) as usize)),
    in_flight: InFlight::default(),
    freed: Notify::new(),
    concurrency: config.concurrency.max(1),
  });
  tracing::info!(url = %config.url, concurrency = config.concurrency, "runner started");

  let mut backoff = Duration::from_secs(1);
  while !shutdown.is_cancelled() {
    let free = u32::try_from(runner.slots.available_permits()).unwrap_or(0);
    let request = ClaimRequest {
      capacity: free,
      // Busy runners still call in, to renew their leases.
      wait_ms: if free > 0 { 20_000 } else { 0 },
      version: VERSION.to_owned(),
      in_flight: runner.in_flight.ids(),
    };
    let response = tokio::select! {
      response = runner.plane.claim(&request) => response,
      () = shutdown.cancelled() => break,
    };
    match response {
      Ok(response) => {
        backoff = Duration::from_secs(1);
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
      || matches!(job.task, Task::Explore { .. });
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
  let outcome = exec::execute(&job.task, &secrets, &runner.ctx, job.id, job.capture, live).await;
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
  };
  tracing::info!(job = %job.id, status = %report.status, duration_ms = report.duration_ms, "finished");
  if let Err(error) = runner.plane.report(job.id, &report).await {
    tracing::error!(job = %job.id, error = %format!("{error:#}"), "report failed; the lease will expire and the job rerun");
  }
}
