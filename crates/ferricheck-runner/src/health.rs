//! `/healthz`, `/readyz` and `/metrics` for the platform the runner is
//! deployed on: liveness and readiness probes, and the gauges an
//! autoscaler reads.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use parking_lot::{Mutex, RwLock};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::environment::Environment;

/// The claim loop comes round at least this often, long poll and backoff
/// included; longer means it is stuck.
const LOOP_STALL: Duration = Duration::from_secs(90);
/// No successful claim for this long means the control plane cannot be
/// reached, and the runner takes no work.
const POLL_STALE: Duration = Duration::from_secs(120);

pub struct Health {
  started: Instant,
  /// The claim loop's last turn, whatever came of it.
  last_turn: Mutex<Instant>,
  /// The last claim the control plane answered, and when in wall-clock time.
  last_poll: Mutex<Option<(Instant, chrono::DateTime<chrono::Utc>)>>,
  queued: AtomicU32,
  claim_failures: AtomicU64,
  slots: Slots,
  browsers: Slots,
  environment: Arc<RwLock<Environment>>,
}

/// A pool of permits and how many it started with.
pub struct Slots {
  pub pool: Arc<Semaphore>,
  pub total: u32,
}

impl Slots {
  fn busy(&self) -> u32 {
    self
      .total
      .saturating_sub(u32::try_from(self.pool.available_permits()).unwrap_or(u32::MAX))
  }
}

impl Health {
  #[must_use]
  pub fn new(slots: Slots, browsers: Slots, environment: Arc<RwLock<Environment>>) -> Self {
    let now = Instant::now();
    Self {
      started: now,
      last_turn: Mutex::new(now),
      last_poll: Mutex::new(None),
      queued: AtomicU32::new(0),
      claim_failures: AtomicU64::new(0),
      slots,
      browsers,
      environment,
    }
  }

  pub fn turned(&self) {
    *self.last_turn.lock() = Instant::now();
  }

  pub fn polled(&self, queued: u32) {
    self.answered();
    self.queued.store(queued, Ordering::Relaxed);
  }

  /// The control plane answered a heartbeat: a runner too busy to claim is
  /// still in touch.
  pub fn answered(&self) {
    *self.last_poll.lock() = Some((Instant::now(), chrono::Utc::now()));
  }

  pub fn claim_failed(&self) {
    self.claim_failures.fetch_add(1, Ordering::Relaxed);
  }

  fn alive(&self) -> bool {
    self.last_turn.lock().elapsed() < LOOP_STALL
  }

  fn ready(&self) -> Result<(), &'static str> {
    match *self.last_poll.lock() {
      Some((at, _)) if at.elapsed() < POLL_STALE => Ok(()),
      Some(_) => Err("the control plane has not answered for two minutes"),
      None if self.started.elapsed() < POLL_STALE => Err("not connected to the control plane yet"),
      None => Err("the control plane has never answered"),
    }
  }

  /// The Prometheus text exposition of the runner's gauges.
  #[must_use]
  pub fn metrics(&self) -> String {
    let mut out = String::new();
    let mut gauge = |name: &str, help: &str, kind: &str, value: String| {
      let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {value}");
    };
    gauge(
      "ferricheck_runner_queued_jobs",
      "Jobs due at this runner's location that no runner has taken yet, up to 1,000, as of the last claim.",
      "gauge",
      self.queued.load(Ordering::Relaxed).to_string(),
    );
    gauge(
      "ferricheck_runner_running_jobs",
      "Jobs this runner is running.",
      "gauge",
      self.slots.busy().to_string(),
    );
    gauge(
      "ferricheck_runner_slots",
      "Jobs this runner runs at once.",
      "gauge",
      self.slots.total.to_string(),
    );
    gauge(
      "ferricheck_runner_running_browsers",
      "Browser checks this runner is running.",
      "gauge",
      self.browsers.busy().to_string(),
    );
    gauge(
      "ferricheck_runner_browser_slots",
      "Browser checks this runner runs at once.",
      "gauge",
      self.browsers.total.to_string(),
    );
    gauge(
      "ferricheck_runner_last_poll_timestamp_seconds",
      "When the control plane last answered a claim or heartbeat, in Unix seconds; 0 before the first.",
      "gauge",
      self.last_poll.lock().map_or(0, |(_, at)| at.timestamp()).to_string(),
    );
    gauge(
      "ferricheck_runner_claim_failures_total",
      "Claims the control plane did not answer.",
      "counter",
      self.claim_failures.load(Ordering::Relaxed).to_string(),
    );
    let environment = self.environment.read().clone();
    let _ = writeln!(
      out,
      "# HELP ferricheck_runner_info The runner's build, ferridriver, and wlandr versions.\n# TYPE ferricheck_runner_info gauge\nferricheck_runner_info{{version=\"{}\",ferridriver=\"{}\",wlandr=\"{}\"}} 1",
      label(crate::VERSION),
      label(environment.ferridriver.as_deref().unwrap_or("")),
      label(environment.wlandr.as_deref().unwrap_or("")),
    );
    if !environment.browsers.is_empty() {
      let _ = writeln!(
        out,
        "# HELP ferricheck_runner_browser_info The browsers ferridriver can launch here.\n# TYPE ferricheck_runner_browser_info gauge"
      );
      for build in &environment.browsers {
        let _ = writeln!(
          out,
          "ferricheck_runner_browser_info{{browser=\"{}\",version=\"{}\"}} 1",
          build.name.as_str(),
          label(&build.version)
        );
      }
    }
    out
  }
}

/// A Prometheus label value, escaped.
fn label(value: &str) -> String {
  value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

pub fn router(health: Arc<Health>) -> Router {
  Router::new()
    .route(
      "/healthz",
      get(|State(health): State<Arc<Health>>| async move {
        if health.alive() {
          (StatusCode::OK, "ok")
        } else {
          (StatusCode::SERVICE_UNAVAILABLE, "the claim loop has stalled")
        }
      }),
    )
    .route(
      "/readyz",
      get(|State(health): State<Arc<Health>>| async move {
        match health.ready() {
          Ok(()) => (StatusCode::OK, "ready"),
          Err(reason) => (StatusCode::SERVICE_UNAVAILABLE, reason),
        }
      }),
    )
    .route(
      "/metrics",
      get(|State(health): State<Arc<Health>>| async move {
        ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], health.metrics()).into_response()
      }),
    )
    .with_state(health)
}

pub async fn serve(address: SocketAddr, health: Arc<Health>, shutdown: CancellationToken) -> anyhow::Result<()> {
  let listener = tokio::net::TcpListener::bind(address)
    .await
    .map_err(|e| anyhow::anyhow!("binding {address} for /healthz and /metrics: {e}"))?;
  tracing::info!(%address, "serving /healthz, /readyz and /metrics");
  axum::serve(listener, router(health))
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn metrics_carry_the_gauges_and_the_build() {
    let environment = Arc::new(RwLock::new(Environment {
      ferridriver: Some("0.5.0 (abc, stable)".into()),
      wlandr: Some("0.1.0-261125-0023837".into()),
      browsers: vec![ferricheck_core::protocol::BrowserBuild {
        name: ferricheck_core::BrowserName::Chromium,
        version: "155.0.8059.85".into(),
      }],
      probed: true,
    }));
    let pool = Arc::new(Semaphore::new(16));
    let _running = pool.clone().try_acquire_many_owned(3).unwrap();
    let health = Health::new(
      Slots { pool, total: 16 },
      Slots {
        pool: Arc::new(Semaphore::new(2)),
        total: 2,
      },
      environment,
    );
    assert!(health.ready().is_err());
    health.polled(7);
    assert!(health.ready().is_ok());
    let text = health.metrics();
    assert!(text.contains("ferricheck_runner_queued_jobs 7\n"), "{text}");
    assert!(text.contains("ferricheck_runner_running_jobs 3\n"));
    assert!(text.contains("ferricheck_runner_slots 16\n"));
    assert!(text.contains("ferridriver=\"0.5.0 (abc, stable)\""));
    assert!(text.contains("wlandr=\"0.1.0-261125-0023837\""));
    assert!(text.contains("ferricheck_runner_browser_info{browser=\"chromium\",version=\"155.0.8059.85\"} 1"));
    assert_eq!(label("a\"b\\c"), "a\\\"b\\\\c");
  }
}
