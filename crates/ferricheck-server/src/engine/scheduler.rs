//! Due schedules become queued jobs; overdue heartbeats become failed runs;
//! jobs whose runner vanished go back to the queue.

use std::time::Duration;

use chrono::Utc;
use ferricheck_core::detail::HeartbeatMiss;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::recording::RecordingEnd;
use ferricheck_core::{ErrorCause, HeartbeatConfig, RunStatus, Trigger};
use uuid::Uuid;

use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_run};
use crate::events::{publish, wake_location};
use crate::state::AppState;

const BATCH: i64 = 1000;
/// A leased job whose runner stopped renewing it is retried this many times
/// before the run is recorded as an error.
const MAX_LEASE_LOSSES: i16 = 2;

pub async fn run_scheduler(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_millis(500));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    // Drain: a full batch means more are due right now.
    loop {
      match schedule_due(&state).await {
        Ok(count) if count >= BATCH => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(%error, "scheduling failed");
          break;
        },
      }
    }
  }
}

/// Moves each due schedule forward by its interval and queues a job for it,
/// unless the previous one for that check and location is still queued or
/// running: a location with no runner must not pile up work. A retry
/// running at another location counts for the location it is judged for.
pub async fn schedule_due(state: &AppState) -> sqlx::Result<i64> {
  let mut tx = state.db.begin().await?;
  let rows = sqlx::query!(
    r#"WITH due AS (
         SELECT s.check_id, s.location_id, s.next_run_at
         FROM schedules s
         WHERE s.next_run_at <= now()
         ORDER BY s.next_run_at
         LIMIT $1
         FOR UPDATE SKIP LOCKED
       ),
       moved AS (
         UPDATE schedules s
         -- Round robin: each location waits its turn among the others.
         SET next_run_at = greatest(due.next_run_at + make_interval(secs => c.interval_seconds * CASE
               WHEN c.run_strategy = 'round_robin'
               THEN greatest((SELECT count(*) FROM check_locations cl WHERE cl.check_id = c.id), 1)::int
               ELSE 1 END), now())
         FROM due JOIN checks c ON c.id = due.check_id
         WHERE s.check_id = due.check_id AND s.location_id = due.location_id
         RETURNING s.check_id, s.location_id, c.org_id, c.enabled
       )
       INSERT INTO jobs (org_id, check_id, location_id, kind, trigger)
       SELECT m.org_id, m.check_id, m.location_id, 'run', 'schedule'
       FROM moved m
       WHERE m.enabled AND NOT EXISTS (
         SELECT 1 FROM jobs j
         WHERE j.check_id = m.check_id AND coalesce(j.judged_location_id, j.location_id) = m.location_id
           AND j.status IN ('queued', 'leased')
       )
       RETURNING location_id"#,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut locations: Vec<Uuid> = rows.iter().map(|row| row.location_id).collect();
  locations.sort_unstable();
  locations.dedup();
  for location in locations {
    wake_location(&mut *tx, location).await?;
  }
  tx.commit().await?;
  let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
  if count > 0 {
    metrics::counter!("ferricheck_jobs_scheduled_total").increment(u64::try_from(count).unwrap_or(0));
  }
  Ok(count)
}

pub async fn run_heartbeats(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(2));
  loop {
    tick.tick().await;
    if let Err(error) = missed_heartbeats(&state).await {
      tracing::error!(%error, "heartbeat sweep failed");
    }
  }
}

/// Each overdue heartbeat fails once, then again every period it stays silent.
pub async fn missed_heartbeats(state: &AppState) -> anyhow::Result<usize> {
  let overdue = sqlx::query!(
    r#"WITH due AS (
         SELECT d.check_id, d.deadline_at FROM heartbeat_deadlines d
         WHERE d.deadline_at <= now()
         LIMIT 500
         FOR UPDATE SKIP LOCKED
       )
       UPDATE heartbeat_deadlines d
       SET deadline_at = now() + make_interval(secs => (c.config->>'periodSeconds')::int)
       FROM due JOIN checks c ON c.id = due.check_id
       WHERE d.check_id = due.check_id AND c.enabled
       RETURNING c.id, c.org_id, c.config, d.last_ping_at, due.deadline_at AS overdue_since"#,
  )
  .fetch_all(&state.db)
  .await?;
  for row in &overdue {
    let error = match row.last_ping_at {
      Some(at) => format!("No ping since {}", at.format("%Y-%m-%d %H:%M:%S UTC")),
      None => "No ping received yet".to_owned(),
    };
    record_run(
      state,
      RunInput {
        org_id: row.org_id,
        check_id: row.id,
        location_id: CONTROL_PLANE_LOCATION,
        runner_id: None,
        job_id: None,
        trigger: Trigger::Schedule,
        attempt: 0,
        retry_of: None,
        judged_location_id: None,
        report: RunReport {
          status: RunStatus::Failed,
          started_at: Utc::now(),
          duration_ms: 0,
          error: Some(error),
          cause: None,
          detail: RunDetail {
            heartbeat: serde_json::from_value::<HeartbeatConfig>(row.config.clone())
              .ok()
              .map(|config| HeartbeatMiss {
                last_ping_at: row.last_ping_at,
                period_seconds: config.period_seconds,
                grace_seconds: config.grace_seconds,
                overdue_since: row.overdue_since,
              }),
            ..RunDetail::default()
          },
          artifacts: Vec::new(),
          trace: None,
          browser: None,
        },
      },
    )
    .await?;
  }
  Ok(overdue.len())
}

/// Someone is waiting on a test or a draft step, so one no runner can take
/// ends quickly with the reason rather than spinning forever.
async fn call_off_trials(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let lost = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', lease_until = NULL, result = $2, payload = payload - $3::text
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now()
           AND (attempt >= $1 OR kind = 'recording') AND kind <> 'run'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, draft_id, recording_id"#,
    MAX_LEASE_LOSSES,
    crate::api::jobs::not_run(LOST_RUNNER),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_all(&mut *tx)
  .await?;
  let unclaimed = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'queued' AND kind <> 'run'
           AND scheduled_at < now() - make_interval(secs => $1)
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, draft_id, recording_id"#,
    TRIAL_WAIT.as_secs_f64(),
    crate::api::jobs::not_run(NO_RUNNER),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut recordings: Vec<(Uuid, RecordingEnd, &str)> = lost
    .iter()
    .filter_map(|job| Some((job.recording_id?, RecordingEnd::RunnerLost, LOST_RECORDING_RUNNER)))
    .chain(
      unclaimed
        .iter()
        .filter_map(|job| Some((job.recording_id?, RecordingEnd::NoRunner, NO_RECORDING_RUNNER))),
    )
    .collect();
  let ended: Vec<_> = lost
    .into_iter()
    .map(|job| (job.id, job.org_id, job.draft_id, LOST_RUNNER))
    .chain(
      unclaimed
        .into_iter()
        .map(|job| (job.id, job.org_id, job.draft_id, NO_RUNNER)),
    )
    .collect();
  for (id, org, _, _) in &ended {
    publish(
      &mut *tx,
      *org,
      "job.completed",
      serde_json::json!({ "jobId": id, "status": "cancelled" }),
    )
    .await?;
  }
  tx.commit().await?;

  for (_, _, draft, reason) in ended {
    if let Some(draft) = draft {
      crate::api::drafts::fail(state, draft, reason).await?;
    }
  }

  // The runner enforces a recording's limits; this is for one that did not.
  let overdue = sqlx::query_scalar!(
    "SELECT id FROM recordings WHERE status IN ('starting', 'recording')
       AND coalesce(started_at, created_at) < now() - make_interval(secs => max_seconds + $1)",
    RECORDING_GRACE,
  )
  .fetch_all(&state.db)
  .await?;
  recordings.extend(
    overdue
      .into_iter()
      .map(|id| (id, RecordingEnd::Error, OVERDUE_RECORDING)),
  );
  crate::api::recordings::end_all(state, &recordings).await?;
  Ok(())
}

/// How long a test or draft step waits for a runner before it is called off.
const TRIAL_WAIT: Duration = Duration::from_secs(120);
const NO_RUNNER: &str =
  "No runner at this location picked the test up within two minutes. Check that the location has a runner online.";
const LOST_RUNNER: &str = "The runner stopped responding while running this test.";
const NO_RECORDING_RUNNER: &str =
  "No runner at this location picked the recording up within two minutes. Check that the location has a runner online.";
const LOST_RECORDING_RUNNER: &str = "The runner stopped responding during the recording.";
const OVERDUE_RECORDING: &str = "The runner did not end the recording at its time limit.";
/// How far past its time limit, in seconds, a recording may run before the
/// control plane ends it: time to start the browser and to report the spec.
const RECORDING_GRACE: i32 = 5 * 60;

pub async fn run_reaper(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(10));
  loop {
    tick.tick().await;
    if let Err(error) = reap(&state).await {
      tracing::error!(%error, "lease reaper failed");
    }
  }
}

/// Requeues jobs whose lease ran out, records an error once a job has lost
/// its runner too often, and drops queued work no runner took in time.
pub async fn reap(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let requeued = sqlx::query!(
    r#"UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL, leased_at = NULL,
                       attempt = attempt + 1, scheduled_at = now()
       WHERE id IN (
         -- A recording's browser and everything done in it went with its
         -- runner, so it ends rather than starting over elsewhere.
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND attempt < $1 AND kind <> 'recording'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING location_id"#,
    MAX_LEASE_LOSSES,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in &requeued {
    wake_location(&mut *tx, row.location_id).await?;
  }
  let abandoned = sqlx::query!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND attempt >= $1 AND kind = 'run'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, check_id AS "check_id!", location_id, trigger, attempt, retry_of, judged_location_id,
                 runner_id"#,
    MAX_LEASE_LOSSES,
  )
  .fetch_all(&mut *tx)
  .await?;
  // Queued past twice the check's interval (at least five minutes): the
  // location has no live runner. The schedule queues the next one anyway.
  sqlx::query!(
    r#"UPDATE jobs j SET status = 'cancelled'
       FROM checks c
       WHERE j.check_id = c.id AND j.status = 'queued' AND j.kind = 'run'
         AND j.scheduled_at < now() - greatest(make_interval(secs => c.interval_seconds * 2), interval '5 minutes')"#,
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  call_off_trials(state).await?;

  for job in abandoned {
    record_run(
      state,
      RunInput {
        org_id: job.org_id,
        check_id: job.check_id,
        location_id: job.location_id,
        runner_id: job.runner_id,
        job_id: Some(job.id),
        trigger: job.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(job.attempt).unwrap_or(0),
        retry_of: job.retry_of,
        judged_location_id: job.judged_location_id,
        report: RunReport {
          status: RunStatus::Error,
          started_at: Utc::now(),
          duration_ms: 0,
          error: Some("The runner stopped responding while running this check".to_owned()),
          cause: Some(ErrorCause::Platform),
          detail: RunDetail::default(),
          artifacts: Vec::new(),
          trace: None,
          browser: None,
        },
      },
    )
    .await?;
  }
  Ok(())
}
