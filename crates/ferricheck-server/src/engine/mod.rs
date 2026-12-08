//! The control plane's background work. Every loop is safe to run in every
//! replica: each claims its rows with `FOR UPDATE SKIP LOCKED`.

pub mod digest;
pub mod encryption;
pub mod history;
pub mod locations;
pub mod maintenance;
pub mod metering;
pub mod operator;
pub mod platform;
pub mod public_locations;
pub mod record;
pub mod results;
pub mod scheduler;
pub mod slos;
pub mod suites;
pub mod tunnels;
pub mod visual;

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

/// Maximum time the server waits for in-flight background loop iterations to
/// finish cleanly on shutdown before aborting stragglers.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(20);

/// Summary of draining spawned background tasks on shutdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrainReport {
  pub completed: usize,
  pub panicked: usize,
  pub timed_out: usize,
}

/// Handles to spawned background loops. Dropping without calling
/// [`Self::drain`] detaches the tasks (preserving existing test ergonomics);
/// production entrypoints call [`Self::drain`] on shutdown so every in-flight
/// transaction and delivery finishes cleanly within a bounded timeout.
#[derive(Default)]
pub struct BackgroundTasks {
  tasks: Vec<(&'static str, JoinHandle<()>)>,
}

impl BackgroundTasks {
  #[must_use]
  pub const fn new() -> Self {
    Self { tasks: Vec::new() }
  }

  pub fn spawn(&mut self, name: &'static str, task: impl Future<Output = ()> + Send + 'static) {
    self.tasks.push((name, tokio::spawn(task)));
  }

  pub fn track(&mut self, name: &'static str, handle: JoinHandle<()>) {
    self.tasks.push((name, handle));
  }

  pub fn extend(&mut self, other: Self) {
    self.tasks.extend(other.tasks);
  }

  #[must_use]
  pub fn len(&self) -> usize {
    self.tasks.len()
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.tasks.is_empty()
  }

  /// Waits up to `timeout` for all spawned tasks to finish cooperatively. Any
  /// task still running when the deadline elapses is aborted so shutdown stays
  /// bounded.
  pub async fn drain(mut self, timeout: Duration) -> DrainReport {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut report = DrainReport::default();
    let mut pending = std::mem::take(&mut self.tasks);
    while let Some((name, mut handle)) = pending.pop() {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      if remaining.is_zero() {
        handle.abort();
        report.timed_out += 1;
        tracing::warn!(task = name, "aborted background task after drain timeout");
        continue;
      }
      match tokio::time::timeout(remaining, &mut handle).await {
        Ok(Ok(())) => report.completed += 1,
        Ok(Err(error)) => {
          report.panicked += 1;
          tracing::error!(task = name, %error, "background task exited with error during drain");
        },
        Err(_) => {
          handle.abort();
          report.timed_out += 1;
          tracing::warn!(task = name, "aborted background task after drain timeout");
        },
      }
    }
    report
  }
}

/// Runs `step` on a cooperative schedule: waits for either cancellation or the
/// next tick, and once a tick begins lets `step` finish its current iteration
/// (and any in-flight DB transaction) before checking cancellation again.
pub async fn run_interval<F, Fut>(cancel: CancellationToken, delay: Duration, period: Duration, mut step: F)
where
  F: FnMut() -> Fut,
  Fut: Future<Output = ()>,
{
  let mut tick = if delay.is_zero() {
    tokio::time::interval(period)
  } else {
    tokio::time::interval_at(tokio::time::Instant::now() + delay, period)
  };
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = cancel.cancelled() => return,
      _ = tick.tick() => {},
    }
    step().await;
  }
}

fn spawn_periodic<F, Fut>(
  tasks: &mut BackgroundTasks,
  name: &'static str,
  state: &AppState,
  delay: Duration,
  period: Duration,
  mut step: F,
) where
  F: FnMut(AppState) -> Fut + Send + 'static,
  Fut: Future<Output = ()> + Send,
{
  let state = state.clone();
  let cancel = state.shutdown.clone();
  tasks.spawn(name, async move {
    run_interval(cancel, delay, period, || step(state.clone())).await;
  });
}

fn spawn_batch_loop<F, Fut>(
  tasks: &mut BackgroundTasks,
  name: &'static str,
  state: &AppState,
  period: Duration,
  batch: usize,
  step: F,
) where
  F: Fn(AppState) -> Fut + Send + Sync + 'static,
  Fut: Future<Output = Result<usize, anyhow::Error>> + Send,
{
  let state = state.clone();
  let cancel = state.shutdown.clone();
  let step = std::sync::Arc::new(step);
  tasks.spawn(name, async move {
    run_interval(cancel.clone(), Duration::ZERO, period, || {
      let state = state.clone();
      let cancel = cancel.clone();
      let step = step.clone();
      async move {
        while !cancel.is_cancelled() {
          match step(state.clone()).await {
            Ok(count) if count >= batch => {},
            Ok(_) => break,
            Err(error) => {
              tracing::error!(task = name, error = %format!("{error:#}"), "background batch loop failed");
              break;
            },
          }
        }
      }
    })
    .await;
  });
}

fn spawn_billing_reporter(tasks: &mut BackgroundTasks, state: &AppState) {
  let state = state.clone();
  let cancel = state.shutdown.clone();
  tasks.spawn("billing_reporter", async move {
    run_interval(cancel.clone(), Duration::ZERO, Duration::from_secs(5), || {
      let state = state.clone();
      let cancel = cancel.clone();
      async move {
        while !cancel.is_cancelled() {
          match crate::billing::report::deliver_next(&state).await {
            Ok(true) => {},
            Ok(false) => break,
            Err(error) => {
              tracing::error!(error = %format!("{error:#}"), "reporting usage to Stripe failed");
              break;
            },
          }
        }
        while !cancel.is_cancelled() {
          match crate::billing::report::cancel_next(&state).await {
            Ok(true) => {},
            Ok(false) => break,
            Err(error) => {
              tracing::error!(
                error = %format!("{error:#}"),
                "cancelling a deleted organization's subscription failed"
              );
              break;
            },
          }
        }
      }
    })
    .await;
  });
}

fn spawn_platform_checks(tasks: &mut BackgroundTasks, state: &AppState) {
  let state = state.clone();
  let cancel = state.shutdown.clone();
  tasks.spawn("platform_checks", async move {
    if let Err(error) = platform::prepare(&state.db).await {
      tracing::error!(%error, "could not set up the platform's conditions");
    }
    run_interval(cancel, Duration::ZERO, Duration::from_secs(30), || async {
      if let Err(error) = platform::check(&state).await {
        tracing::error!(error = %format!("{error:#}"), "judging the platform's health failed");
      }
    })
    .await;
  });
}

/// Starts every background loop. Loops honour `state.shutdown` cooperatively so
/// an in-flight transaction or delivery finishes cleanly before the task exits.
#[expect(
  clippy::must_use_candidate,
  reason = "tests and callers intentionally drop BackgroundTasks when shutdown is driven via state.shutdown"
)]
pub fn spawn_all(state: &AppState) -> BackgroundTasks {
  let mut tasks = BackgroundTasks::new();
  tasks.spawn("scheduler", scheduler::run_scheduler(state.clone()));
  tasks.spawn("heartbeats", scheduler::run_heartbeats(state.clone()));
  tasks.spawn("reaper", scheduler::run_reaper(state.clone()));
  tasks.spawn("offers", scheduler::run_offers(state.clone()));
  tasks.spawn("maintenance", maintenance::run_maintenance(state.clone()));
  tasks.spawn("purges", maintenance::run_purges(state.clone()));
  tasks.spawn("backfill", history::run_backfill(state.clone()));
  spawn_delivery_loops(&mut tasks, state);
  spawn_health_and_ops_loops(&mut tasks, state);
  if state.billing.configured() {
    spawn_billing_reporter(&mut tasks, state);
  }
  spawn_platform_checks(&mut tasks, state);
  spawn_periodic(
    &mut tasks,
    "slos",
    state,
    Duration::from_secs(15),
    Duration::from_secs(60),
    |s| async move {
      match slos::evaluate_all_slos(&s.db, chrono::Utc::now()).await {
        Ok(alerts) if !alerts.is_empty() => {
          tracing::info!(
            transitions = alerts.len(),
            "evaluated SLOs and enqueued burn-rate alerts"
          );
        },
        Ok(_) => {},
        Err(error) => {
          tracing::error!(%error, "evaluating SLOs failed");
        },
      }
    },
  );
  tasks.spawn("notifier", crate::notify::run_notifier(state.clone()));
  tasks.track("agent", crate::agent::spawn(state));
  tasks
}

fn spawn_delivery_loops(tasks: &mut BackgroundTasks, state: &AppState) {
  spawn_periodic(
    tasks,
    "digests",
    state,
    Duration::ZERO,
    Duration::from_secs(3600),
    |s| async move {
      if let Err(error) = digest::send_due(&s).await {
        tracing::error!(error = %format!("{error:#}"), "weekly digest failed");
      }
    },
  );
  spawn_batch_loop(
    tasks,
    "audit_delivery",
    state,
    Duration::from_secs(5),
    8,
    |s| async move { crate::audit_stream::deliver_due(&s).await },
  );
  spawn_batch_loop(
    tasks,
    "mail_outbox",
    state,
    Duration::from_secs(1),
    20,
    |s| async move { crate::mail::deliver_due(&s).await },
  );
  spawn_periodic(
    tasks,
    "escalations",
    state,
    Duration::ZERO,
    Duration::from_secs(10),
    |s| async move {
      if let Err(error) = crate::notify::alerts::escalate_due(&s).await {
        tracing::error!(%error, "escalation failed");
      }
    },
  );
  spawn_batch_loop(
    tasks,
    "status_deliveries",
    state,
    Duration::from_secs(2),
    50,
    |s| async move { crate::api::status::deliver::deliver_due(&s).await },
  );
  spawn_periodic(
    tasks,
    "status_announcements",
    state,
    Duration::ZERO,
    Duration::from_secs(30),
    |s| async move {
      if let Err(error) = crate::api::status::announcements::advance_all(&s).await {
        tracing::error!(%error, "announcing maintenance failed");
      }
    },
  );
}

fn spawn_health_and_ops_loops(tasks: &mut BackgroundTasks, state: &AppState) {
  spawn_periodic(
    tasks,
    "location_health",
    state,
    Duration::from_mins(2),
    Duration::from_secs(30),
    |s| async move {
      if let Err(error) = locations::check_locations(&s).await {
        tracing::error!(error = %format!("{error:#}"), "location health check failed");
      }
    },
  );
  spawn_periodic(
    tasks,
    "tunnel_health",
    state,
    Duration::from_mins(2),
    Duration::from_secs(30),
    |s| async move {
      if let Err(error) = tunnels::check_tunnels(&s).await {
        tracing::error!(error = %format!("{error:#}"), "tunnel health check failed");
      }
    },
  );
  spawn_periodic(
    tasks,
    "metering",
    state,
    Duration::ZERO,
    Duration::from_secs(30),
    |s| async move {
      if let Err(error) = metering::meter(&s).await {
        tracing::error!(%error, "metering failed");
      }
    },
  );
  spawn_periodic(
    tasks,
    "encryption_rotation",
    state,
    Duration::ZERO,
    Duration::from_secs(15),
    |s| async move {
      if let Err(error) = encryption::rotate(&s).await {
        tracing::error!(%error, "moving sealed values to current keys failed");
      }
    },
  );
}

/// Starts the listener that turns database notifications into events for
/// this replica, until shutdown.
#[expect(
  clippy::must_use_candidate,
  reason = "tests and callers intentionally drop BackgroundTasks when shutdown is driven via state.shutdown"
)]
pub fn spawn_hub(state: &AppState) -> BackgroundTasks {
  let mut tasks = BackgroundTasks::new();
  spawn_until_shutdown(&mut tasks, "event_hub", state, state.hub.clone().run(state.db.clone()));
  {
    let db = state.db.clone();
    let cancel = state.shutdown.clone();
    tasks.spawn("event_outbox", async move {
      run_interval(cancel.clone(), Duration::ZERO, Duration::from_millis(100), || {
        let db = db.clone();
        let cancel = cancel.clone();
        async move {
          while !cancel.is_cancelled() {
            match crate::events::send_outbox(&db).await {
              Ok(sent) if sent >= 1000 => {},
              Ok(_) => break,
              Err(error) => {
                tracing::error!(%error, "sending queued events failed");
                break;
              },
            }
          }
        }
      })
      .await;
    });
  }
  spawn_until_shutdown(
    &mut tasks,
    "tunnel_replica",
    state,
    crate::tunnel::run_replica(state.clone()),
  );
  spawn_until_shutdown(
    &mut tasks,
    "status_cache_invalidation",
    state,
    crate::api::status::run_cache_invalidation(state.clone()),
  );
  {
    let state = state.clone();
    let cancel = state.shutdown.clone();
    tasks.spawn("pool_probe", async move {
      run_interval(cancel, Duration::ZERO, Duration::from_secs(1), || async {
        crate::api::health::probe_once(&state).await;
      })
      .await;
    });
  }
  // Cooperative: `platform::run_replica` listens on `state.shutdown` and
  // removes this replica's row before exiting.
  tasks.spawn("platform_replica", platform::run_replica(state.clone()));
  tasks
}

fn spawn_until_shutdown(
  tasks: &mut BackgroundTasks,
  name: &'static str,
  state: &AppState,
  task: impl Future<Output = ()> + Send + 'static,
) {
  let stop = state.shutdown.clone();
  tasks.spawn(name, async move {
    tokio::select! {
      () = stop.cancelled() => {},
      () = task => {},
    }
  });
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

  use super::*;

  #[tokio::test]
  async fn cooperative_interval_finishes_in_flight_iteration_before_exiting() {
    let cancel = CancellationToken::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let completed = Arc::new(AtomicBool::new(false));
    let iterations = Arc::new(AtomicUsize::new(0));

    let mut tasks = BackgroundTasks::new();
    {
      let cancel = cancel.clone();
      let started = started.clone();
      let release = release.clone();
      let completed = completed.clone();
      let iterations = iterations.clone();
      tasks.spawn("worker", async move {
        run_interval(cancel, Duration::ZERO, Duration::from_millis(5), || {
          let started = started.clone();
          let release = release.clone();
          let completed = completed.clone();
          let iterations = iterations.clone();
          async move {
            iterations.fetch_add(1, Ordering::SeqCst);
            started.notify_one();
            release.notified().await;
            completed.store(true, Ordering::SeqCst);
          }
        })
        .await;
      });
    }

    // Wait until the first iteration is mid-flight, then trigger shutdown.
    started.notified().await;
    cancel.cancel();

    // Release the in-flight work; the loop must finish it and then exit cleanly.
    tokio::spawn({
      let release = release.clone();
      async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        release.notify_one();
      }
    });

    let report = tasks.drain(Duration::from_secs(2)).await;
    assert_eq!(
      report,
      DrainReport {
        completed: 1,
        panicked: 0,
        timed_out: 0
      }
    );
    assert!(completed.load(Ordering::SeqCst), "in-flight iteration finished cleanly");
    assert_eq!(
      iterations.load(Ordering::SeqCst),
      1,
      "no new iteration started after cancel"
    );
  }

  #[tokio::test]
  async fn drain_enforces_bounded_timeout_on_stuck_tasks() {
    let mut tasks = BackgroundTasks::new();
    tasks.spawn("stuck", async {
      std::future::pending::<()>().await;
    });
    let report = tasks.drain(Duration::from_millis(40)).await;
    assert_eq!(
      report,
      DrainReport {
        completed: 0,
        panicked: 0,
        timed_out: 1
      }
    );
  }
}
