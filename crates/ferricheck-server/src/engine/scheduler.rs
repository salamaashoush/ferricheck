//! Due schedules become queued jobs; overdue heartbeats become failed runs;
//! jobs whose runner vanished, or whose offer went unanswered, go back to
//! the queue; work nothing can or will run in time is settled with why.

use std::time::Duration;

use chrono::Utc;
use ferricheck_core::detail::HeartbeatMiss;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::session::SessionEnd;
use ferricheck_core::{HeartbeatConfig, RunStatus, Trigger};
use uuid::Uuid;

use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_in, record_not_run};
use crate::events::EventKind;
use crate::events::{publish_soon, wake_location};
use crate::state::AppState;
use crate::sweep::{Pass, drain};

const BATCH: i64 = 1000;
/// Work is handed to a runner that starts it at most this many times; a
/// job whose runner stops renewing its lease after that is recorded as an
/// error.
const MAX_DELIVERIES: i16 = 3;
/// How long a due job may wait while the runners at its location all say
/// they cannot run it, before it is settled as unrunnable: time for a
/// runner that is restarting to advertise again.
const UNRUNNABLE_GRACE: Duration = Duration::from_secs(30);

pub async fn run_scheduler(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_millis(500));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    // A full batch means more are due right now; stop draining between batches on shutdown.
    loop {
      match schedule_due(&state).await {
        Ok(moved) if moved >= BATCH && !state.shutdown.is_cancelled() => {},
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
/// unless its location is paused or the previous one for that check and
/// location is still queued or running: a location with no runner must not
/// pile up work. A browser check on a public location also skips its turn
/// while its organization's browser allowance is used up. A retry
/// running at another location counts for the location it is judged for.
/// Each job must start within one interval of being queued; one that did
/// not is about to be recorded as not run and holds up nothing.
pub async fn schedule_due(state: &AppState) -> sqlx::Result<i64> {
  let require_verified_owner = state.quotas.requires_verified_owner();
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
         -- The first slot of the schedule's own phase after now: a stall
         -- longer than the interval skips the missed slots rather than
         -- landing every schedule on the same instant.
         SET next_run_at = due.next_run_at + make_interval(secs => (step.seconds
               * (floor(extract(epoch FROM now() - due.next_run_at) / step.seconds) + 1))::float8)
         FROM due JOIN checks c ON c.id = due.check_id JOIN projects p ON p.id = c.project_id
         -- Round robin: each location waits its turn among the others.
         CROSS JOIN LATERAL (SELECT c.interval_seconds * CASE
               WHEN c.run_strategy = 'round_robin'
               THEN greatest((SELECT count(*) FROM check_locations cl WHERE cl.check_id = c.id), 1)::int
               ELSE 1 END AS seconds) step
         WHERE s.check_id = due.check_id AND s.location_id = due.location_id
         RETURNING s.check_id, s.location_id, c.org_id, c.project_id, c.interval_seconds, due.next_run_at AS due_at,
                   c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp') AS browser,
                   c.enabled AND p.archived_at IS NULL AND p.deleted_at IS NULL AS live
       )
       INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, deadline)
       SELECT m.org_id, m.project_id, m.check_id, m.location_id, 'run', 'schedule',
              greatest(m.due_at, now()) + make_interval(secs => m.interval_seconds)
       FROM moved m
       -- A paused location skips its turn: nothing queued, nothing judged.
       -- A project archived or deleted runs nothing, even a check an edit
       -- racing the archive left enabled.
       WHERE m.live
         AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.id = m.location_id AND l.paused_at IS NOT NULL)
         -- An organization whose browser allowance is used up, or whose
         -- spend limit is reached, skips browser runs on public locations
         -- until the period ends; its other checks run.
         AND NOT (m.browser AND EXISTS (
           SELECT 1 FROM organization_billing b JOIN locations l ON l.id = m.location_id
           WHERE b.org_id = m.org_id AND b.browser_blocked_until > now() AND l.org_id IS NULL))
         -- On commercial plans with email enabled, require a verified owner
         -- email before scheduling browser jobs on public locations.
         AND NOT ($2 AND m.browser AND EXISTS (
           SELECT 1 FROM organizations o JOIN locations l ON l.id = m.location_id
           WHERE o.id = m.org_id AND l.org_id IS NULL
             AND NOT EXISTS (
               SELECT 1 FROM memberships mem JOIN users u ON u.id = mem.user_id
               WHERE mem.org_id = o.id AND mem.role = 'owner' AND mem.suspended_at IS NULL
                 AND u.email_verified_at IS NOT NULL)))
         AND NOT EXISTS (
         SELECT 1 FROM jobs j
         WHERE j.check_id = m.check_id AND coalesce(j.judged_location_id, j.location_id) = m.location_id
           AND j.status IN ('queued', 'offered', 'leased')
           AND (j.status <> 'queued' OR j.deadline IS NULL OR j.deadline > now())
       )
       RETURNING location_id"#,
    BATCH,
    require_verified_owner,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut locations: Vec<Uuid> = rows.iter().map(|row| row.location_id).collect();
  locations.sort_unstable();
  locations.dedup();
  crate::events::wake_locations(&mut *tx, &locations).await?;
  tx.commit().await?;
  let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
  if count > 0 {
    metrics::counter!("ferricheck_jobs_scheduled_total").increment(u64::try_from(count).unwrap_or(0));
  }
  Ok(count)
}

pub async fn run_heartbeats(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(2));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    if let Err(error) = missed_heartbeats(&state).await {
      tracing::error!(%error, "heartbeat sweep failed");
    }
  }
}

/// Each overdue heartbeat fails once, then again every period it stays
/// silent. Each miss moves its deadline in the transaction that records it,
/// so one that cannot be recorded stays due for the next sweep.
pub async fn missed_heartbeats(state: &AppState) -> anyhow::Result<usize> {
  let due = sqlx::query_scalar!(
    "SELECT d.check_id FROM heartbeat_deadlines d
       JOIN checks c ON c.id = d.check_id JOIN projects p ON p.id = c.project_id
     WHERE d.deadline_at <= now() AND c.enabled AND p.archived_at IS NULL AND p.deleted_at IS NULL
     ORDER BY d.deadline_at
     LIMIT 500",
  )
  .fetch_all(&state.db)
  .await?;
  let mut recorded = 0;
  for check in due {
    match miss_heartbeat(state, check).await {
      Ok(true) => recorded += 1,
      Ok(false) => {},
      Err(error) => tracing::error!(%check, error = %format!("{error:#}"), "recording a missed heartbeat failed"),
    }
  }
  Ok(recorded)
}

async fn miss_heartbeat(state: &AppState, check: Uuid) -> anyhow::Result<bool> {
  let mut tx = state.db.begin().await?;
  // The check before its deadline, in the order recording and deleting a
  // check take them.
  sqlx::query!("SELECT id FROM checks WHERE id = $1 FOR SHARE", check)
    .fetch_optional(&mut *tx)
    .await?;
  let Some(row) = sqlx::query!(
    r#"WITH due AS (
         SELECT check_id FROM heartbeat_deadlines WHERE check_id = $1 AND deadline_at <= now()
         FOR UPDATE SKIP LOCKED
       )
       UPDATE heartbeat_deadlines d
       SET deadline_at = now() + make_interval(secs => (c.config->>'periodSeconds')::int)
       FROM due JOIN checks c ON c.id = due.check_id
       WHERE d.check_id = due.check_id
       RETURNING c.id, c.org_id, c.config, d.last_ping_at, old.deadline_at AS "overdue_since!""#,
    check,
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(false);
  };
  let error = match row.last_ping_at {
    Some(at) => format!("No ping since {}", at.format("%Y-%m-%d %H:%M:%S UTC")),
    None => "No ping received yet".to_owned(),
  };
  let outcome = record_in(
    &mut tx,
    state,
    RunInput {
      org_id: row.org_id,
      check_id: row.id,
      location_id: CONTROL_PLANE_LOCATION,
      runner_id: None,
      job: None,
      trigger: Trigger::Schedule,
      attempt: 0,
      delivery: 0,
      retry_of: None,
      judged_location_id: None,
      report: RunReport {
        status: RunStatus::Failed,
        started_at: Utc::now(),
        duration_ms: 0,
        error: Some(error),
        cause: None,
        detail: RunDetail {
          heartbeat: <HeartbeatConfig as serde::Deserialize>::deserialize(&row.config)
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
        results: None,
      },
    },
  )
  .await?;
  tx.commit().await?;
  outcome.count();
  Ok(true)
}

/// Someone is waiting on a test, so one no runner can take
/// ends quickly with the reason rather than spinning forever. Takes up to
/// [`BATCH`] jobs of each kind; returns the most it took of one.
async fn call_off_trials(state: &AppState) -> anyhow::Result<Pass> {
  let mut tx = state.db.begin().await?;
  let lost = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', lease_until = NULL, result = $2, payload = payload - $3::text,
                       platform_error = true
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now()
           AND (delivery >= $1 OR kind = 'session') AND kind NOT IN ('run', 'suite')
         LIMIT $4
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, browser_session_id, project_id"#,
    MAX_DELIVERIES,
    crate::api::jobs::not_run(LOST_RUNNER),
    crate::api::checks::TRIAL_ENV,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let unclaimed = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'queued' AND kind NOT IN ('run', 'suite')
           AND scheduled_at < now() - make_interval(secs => $1)
         LIMIT $4
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, browser_session_id, project_id"#,
    TRIAL_WAIT.as_secs_f64(),
    crate::api::jobs::not_run(NO_RUNNER),
    crate::api::checks::TRIAL_ENV,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  // A session is wanted now or not at all: one no runner started by its
  // deadline ends rather than waiting for a slot.
  let unstarted = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', lease_until = NULL, result = $1
       WHERE id IN (
         SELECT id FROM jobs WHERE status IN ('queued', 'offered') AND kind = 'session' AND deadline <= now()
         LIMIT $2
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, browser_session_id, project_id"#,
    crate::api::jobs::not_run(UNSTARTED_SESSION),
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut sessions: Vec<(Uuid, SessionEnd, &str)> = lost
    .iter()
    .filter_map(|job| Some((job.browser_session_id?, SessionEnd::RunnerLost, LOST_SESSION_RUNNER)))
    .chain(
      unclaimed
        .iter()
        .filter_map(|job| Some((job.browser_session_id?, SessionEnd::NoRunner, NO_SESSION_RUNNER))),
    )
    .chain(
      unstarted
        .iter()
        .filter_map(|job| Some((job.browser_session_id?, SessionEnd::NoRunner, UNSTARTED_SESSION))),
    )
    .collect();
  let took = lost.len().max(unclaimed.len()).max(unstarted.len());
  let ended = lost
    .into_iter()
    .map(|job| (job.id, job.org_id, job.project_id))
    .chain(unclaimed.into_iter().map(|job| (job.id, job.org_id, job.project_id)))
    .chain(unstarted.into_iter().map(|job| (job.id, job.org_id, job.project_id)));
  publish_soon(
    &mut *tx,
    ended.map(|(id, org, project)| {
      (
        org,
        Some(project),
        EventKind::JobCompleted,
        serde_json::json!({ "jobId": id, "status": "cancelled" }),
      )
    }),
  )
  .await?;
  tx.commit().await?;

  // The runner enforces a session's limits; this is for one that did not.
  let overdue = sqlx::query_scalar!(
    "SELECT id FROM browser_sessions WHERE status IN ('starting', 'active')
       AND coalesce(started_at, created_at) < now() - make_interval(secs => max_seconds + $1)",
    SESSION_GRACE,
  )
  .fetch_all(&state.db)
  .await?;
  sessions.extend(overdue.into_iter().map(|id| (id, SessionEnd::Error, OVERDUE_SESSION)));
  crate::api::sessions::end_all(state, &sessions).await?;
  Ok(Pass::moved(took))
}

/// How long a test waits for a runner before it is called off.
const TRIAL_WAIT: Duration = Duration::from_secs(120);
const NO_RUNNER: &str =
  "No runner at this location picked the test up within two minutes. Check that the location has a runner online.";
const LOST_RUNNER: &str = "The runner stopped responding while running this test.";
const NO_SESSION_RUNNER: &str =
  "No runner at this location picked the session up within two minutes. Check that the location has a runner online.";
const UNSTARTED_SESSION: &str =
  "No runner at this location started the session in time; its browser slots were taken. Try again shortly.";
const LOST_SESSION_RUNNER: &str = "The runner stopped responding during the session.";
const OVERDUE_SESSION: &str = "The runner did not end the session at its time limit.";
/// How far past its time limit, in seconds, a session may run before the
/// control plane ends it: time to start the browser and to report a spec.
const SESSION_GRACE: i32 = 5 * 60;

pub async fn run_offers(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(2));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    loop {
      match expire_offers(&state).await {
        Ok(moved) if i64::try_from(moved).unwrap_or(i64::MAX) >= BATCH && !state.shutdown.is_cancelled() => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(%error, "offer sweep failed");
          break;
        },
      }
    }
  }
}

/// Offers the runner did not acknowledge in time go back to the queue for
/// any runner to take, up to [`BATCH`] at a time. Nothing started, so no
/// delivery is counted.
pub async fn expire_offers(state: &AppState) -> sqlx::Result<usize> {
  let mut tx = state.db.begin().await?;
  let mut locations = sqlx::query_scalar!(
    r#"UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'offered' AND lease_until < now()
         LIMIT $1
         FOR UPDATE SKIP LOCKED
       )
       RETURNING location_id"#,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let expired = locations.len();
  locations.sort_unstable();
  locations.dedup();
  for location in locations {
    wake_location(&mut *tx, location).await?;
  }
  tx.commit().await?;
  if expired > 0 {
    metrics::counter!("ferricheck_offers_expired_total").increment(expired as u64);
  }
  Ok(expired)
}

pub async fn run_reaper(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(10));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    if let Err(error) = reap(&state).await {
      tracing::error!(%error, "lease reaper failed");
    }
  }
}

/// Requeues jobs whose lease ran out, records an error once a job has lost
/// its runner too often, records scheduled runs that missed their deadline
/// as not run, settles work no runner at its location can run, and drops
/// queued work no runner took in time. A lost lease hands the same attempt
/// out again: it counts a delivery, never one of the check's retries. Each
/// sweep takes a batch at a time and goes on while a full batch moved
/// something, so no statement holds more than a batch however much there
/// is, and a batch that can move nothing (its checks locked, say) ends its
/// sweep rather than being taken again. Runs that cannot be recorded are
/// logged and left for the next pass. A sweep that fails leaves the ones
/// after it to run; the first error is returned once all have.
pub async fn reap(state: &AppState) -> anyhow::Result<()> {
  let mut failed = None;
  let sweeps: [(&str, Result<(), anyhow::Error>); 7] = [
    (
      "requeue lost",
      drain(BATCH, || requeue_lost(state)).await.map_err(Into::into),
    ),
    (
      "cancel stale",
      drain(BATCH, || cancel_stale(state)).await.map_err(Into::into),
    ),
    ("call off trials", drain(BATCH, || call_off_trials(state)).await),
    ("settle unrunnable", drain(BATCH, || settle_unrunnable(state)).await),
    ("suites", crate::engine::suites::reap(state).await),
    ("late runs", drain(LATE_BATCH, || record_late_runs(state)).await),
    ("abandoned runs", drain(BATCH, || settle_abandoned(state)).await),
  ];
  for (sweep, outcome) in sweeps {
    if let Err(error) = outcome {
      tracing::error!(sweep, error = %format!("{error:#}"), "a reaper sweep failed");
      failed.get_or_insert(error);
    }
  }
  failed.map_or(Ok(()), Err)
}

/// Jobs whose runner stopped renewing their lease go back to the queue, a
/// batch at a time.
async fn requeue_lost(state: &AppState) -> sqlx::Result<Pass> {
  let mut tx = state.db.begin().await?;
  let mut locations = sqlx::query_scalar!(
    r#"UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL, leased_at = NULL,
                       scheduled_at = now()
       WHERE id IN (
         -- A session's browser and everything done in it went with its
         -- runner, so it ends rather than starting over elsewhere. A suite
         -- unit's finished tests stay finished: only the rest go out again,
         -- as a new unit.
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND delivery < $1
           AND kind NOT IN ('session', 'suite')
         LIMIT $2
         FOR UPDATE SKIP LOCKED
       )
       RETURNING location_id"#,
    MAX_DELIVERIES,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let requeued = i64::try_from(locations.len()).unwrap_or(i64::MAX);
  locations.sort_unstable();
  locations.dedup();
  for location in locations {
    wake_location(&mut *tx, location).await?;
  }
  tx.commit().await?;
  Ok(Pass::moved(requeued))
}

/// Runs queued past twice the check's interval (at least five minutes) with
/// no deadline of its own are dropped, a batch at a time: the location has
/// no live runner.
async fn cancel_stale(state: &AppState) -> sqlx::Result<Pass> {
  let cancelled = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled'
       WHERE id IN (
         SELECT j.id FROM jobs j JOIN checks c ON c.id = j.check_id
         WHERE j.status = 'queued' AND j.kind = 'run' AND j.deadline IS NULL
           AND j.scheduled_at < now() - greatest(make_interval(secs => c.interval_seconds * 2), interval '5 minutes')
         LIMIT $1
         FOR UPDATE OF j SKIP LOCKED
       )"#,
    BATCH,
  )
  .execute(&state.db)
  .await?
  .rows_affected();
  Ok(Pass::moved(cancelled))
}

/// Scheduled runs nothing started before their deadline are recorded as not
/// run, a batch per transaction. A batch that fails leaves its jobs queued
/// for the next pass.
async fn record_late_runs(state: &AppState) -> anyhow::Result<Pass> {
  match crate::engine::record::record_late(state, LATE_BATCH, NOT_STARTED_IN_TIME).await {
    Ok(late) => Ok(Pass {
      taken: i64::try_from(late.taken).unwrap_or(i64::MAX),
      moved: i64::try_from(late.recorded).unwrap_or(i64::MAX),
    }),
    Err(error) => {
      tracing::error!(error = %format!("{error:#}"), "recording late runs failed");
      Ok(Pass { taken: 0, moved: 0 })
    },
  }
}

/// Late runs recorded in one transaction.
const LATE_BATCH: i64 = 2000;

/// Run jobs whose lease ran out with no delivery left are recorded as a
/// platform error, retried at another location, a batch per transaction.
async fn settle_abandoned(state: &AppState) -> anyhow::Result<Pass> {
  let mut tx = state.db.begin().await?;
  let jobs = sqlx::query_scalar!(
    "SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND delivery >= $1 AND kind = 'run'
     ORDER BY lease_until LIMIT $2
     FOR UPDATE SKIP LOCKED",
    MAX_DELIVERIES,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let errors = vec![ABANDONED.to_owned(); jobs.len()];
  let recorded = record_or_leave(&mut tx, state, &jobs, &errors).await?;
  tx.commit().await?;
  Ok(Pass {
    taken: i64::try_from(jobs.len()).unwrap_or(i64::MAX),
    moved: i64::try_from(recorded).unwrap_or(i64::MAX),
  })
}

const ABANDONED: &str = "The runner stopped responding while running this check";

/// Records run jobs the platform settles as not run, retried elsewhere, in
/// a savepoint of `tx`: a batch that cannot be recorded is logged and left
/// as it was for the next pass, as a runner's report that fails leaves its
/// job, and the rest of what `tx` did stands.
async fn record_or_leave(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  state: &AppState,
  jobs: &[Uuid],
  errors: &[String],
) -> sqlx::Result<usize> {
  if jobs.is_empty() {
    return Ok(0);
  }
  let mut savepoint = sqlx::Acquire::begin(&mut **tx).await?;
  match record_not_run(&mut savepoint, state, jobs, errors, true).await {
    Ok(recorded) => {
      savepoint.commit().await?;
      Ok(recorded)
    },
    Err(error) => {
      tracing::error!(error = %format!("{error:#}"), "recording runs nothing ran failed");
      savepoint.rollback().await?;
      Ok(0)
    },
  }
}

const NOT_STARTED_IN_TIME: &str =
  "Not run: no runner at this location started it before the next run was due, so it was skipped rather than run late.";

/// What a job needs that no runner at its location has, in words. A check
/// on several browsers needs one runner with all of them.
fn unmet(browser: Option<&str>, browsers: &[String], labels: &[String], isolation: &str) -> String {
  let mut needs = Vec::new();
  let mut wanted: Vec<&str> = browser.into_iter().chain(browsers.iter().map(String::as_str)).collect();
  wanted.sort_unstable_by_key(|name| {
    ["chromium", "firefox", "webkit", "lightpanda"]
      .iter()
      .position(|known| known == name)
  });
  wanted.dedup();
  let names: Vec<&str> = wanted
    .into_iter()
    .map(|browser| match browser {
      "firefox" => "Firefox",
      "webkit" => "WebKit",
      "lightpanda" => "Lightpanda",
      _ => "Chromium",
    })
    .collect();
  if let Some((last, rest)) = names.split_last() {
    let list = if rest.is_empty() {
      (*last).to_owned()
    } else {
      format!("{} and {last}", rest.join(", "))
    };
    needs.push(format!("a runner with {list}"));
  }
  if !labels.is_empty() {
    needs.push(format!("the labels {}", labels.join(", ")));
  }
  if isolation == "sandbox" {
    needs.push("sandbox isolation".to_owned());
  }
  if needs.is_empty() {
    needs.push("a runner that takes this kind of work".to_owned());
  }
  format!(
    "No runner at this location can run it: it needs {}, and none of the runners there has it.",
    needs.join(" and ")
  )
}

/// Why a job is settled without running: its location does not run its
/// project's work, or no runner there has what it needs.
fn unrunnable_reason(job: &Stuck) -> String {
  if job.granted {
    unmet(job.browser.as_deref(), &job.browsers, &job.labels, &job.isolation)
  } else {
    format!(
      "{} is not granted to {}, so no runner there takes its work; an organization admin can grant it in the location's settings.",
      job.location_name, job.project_name
    )
  }
}

struct Stuck {
  id: Uuid,
  org_id: Uuid,
  project_id: Uuid,
  kind: String,
  browser_session_id: Option<Uuid>,
  suite_unit_id: Option<Uuid>,
  browser: Option<String>,
  browsers: Vec<String>,
  labels: Vec<String>,
  isolation: String,
  granted: bool,
  location_name: String,
  project_name: String,
}

/// Due work that nothing at its location may or can run is settled with
/// why rather than left to expire, after a grace for runners restarting
/// and grants changing back: a run as a platform error (retried at another
/// location like any), anything else called off. That is work whose
/// project the location does not run, which no runner is ever offered, and
/// work every runner there has said it cannot run. A location with no
/// runner that has ever advertised holds work its project may have there,
/// and the grace also runs from the last time any runner there changed what
/// it says it can do: one starting again, or whose browser failed to
/// launch once, is not taken at its first word. A run is settled with its
/// record in the same transaction, so it is never done without one. Takes
/// up to [`BATCH`] jobs.
async fn settle_unrunnable(state: &AppState) -> anyhow::Result<Pass> {
  let mut tx = state.db.begin().await?;
  let stuck = sqlx::query_as!(
    Stuck,
    r#"WITH stuck AS (
         SELECT j.id FROM jobs j
         WHERE j.status = 'queued' AND j.scheduled_at < now() - make_interval(secs => $1)
           AND (NOT location_grants(j.location_id, j.project_id)
                OR (EXISTS (SELECT 1 FROM runners r
                            WHERE r.location_id = j.location_id AND r.revoked_at IS NULL AND r.capabilities IS NOT NULL)
                    AND NOT EXISTS (
                      SELECT 1 FROM runners r
                      WHERE r.location_id = j.location_id AND r.revoked_at IS NULL
                        AND r.capabilities IS NOT NULL
                        AND job_fits(r.capabilities, j.kind, j.resource, j.browser, j.browsers, j.labels,
                                     j.isolation, true))
                    AND NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = j.location_id
                                      AND r.revoked_at IS NULL
                                      AND r.capabilities_changed_at > now() - make_interval(secs => $1))))
         LIMIT $3
         FOR UPDATE OF j SKIP LOCKED
       ),
       called_off AS (
         UPDATE jobs SET status = 'cancelled', payload = payload - $2::text
         FROM stuck WHERE jobs.id = stuck.id AND jobs.kind <> 'run'
       )
       SELECT j.id, j.org_id, j.project_id, j.kind, j.browser_session_id, j.suite_unit_id, j.browser,
              j.browsers, j.labels, j.isolation,
              location_grants(j.location_id, j.project_id) AS "granted!",
              (SELECT l.name FROM locations l WHERE l.id = j.location_id) AS "location_name!",
              (SELECT p.name FROM projects p WHERE p.id = j.project_id) AS "project_name!"
       FROM jobs j JOIN stuck ON stuck.id = j.id"#,
    UNRUNNABLE_GRACE.as_secs_f64(),
    crate::api::checks::TRIAL_ENV,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut ended = Vec::new();
  let mut units = Vec::new();
  let mut called_off = Vec::new();
  let mut results = Vec::new();
  for job in stuck.iter().filter(|job| job.kind != "run") {
    let reason = unrunnable_reason(job);
    if let Some(unit) = job.suite_unit_id {
      units.push((unit, reason.clone()));
    }
    called_off.push(job.id);
    results.push(crate::api::jobs::not_run(&reason));
    ended.push((job.browser_session_id, reason));
  }
  sqlx::query!(
    "UPDATE jobs j SET result = r.result FROM unnest($1::uuid[], $2::jsonb[]) AS r(id, result) WHERE j.id = r.id",
    &called_off,
    &results,
  )
  .execute(&mut *tx)
  .await?;
  publish_soon(
    &mut *tx,
    stuck.iter().filter(|job| job.kind != "run").map(|job| {
      (
        job.org_id,
        Some(job.project_id),
        EventKind::JobCompleted,
        serde_json::json!({ "jobId": job.id, "status": "cancelled" }),
      )
    }),
  )
  .await?;
  let (runs, reasons): (Vec<Uuid>, Vec<String>) = stuck
    .iter()
    .filter(|job| job.kind == "run")
    .map(|job| (job.id, unrunnable_reason(job)))
    .unzip();
  let recorded = record_or_leave(&mut tx, state, &runs, &reasons).await?;
  tx.commit().await?;
  let moved = called_off.len() + recorded;
  if moved > 0 {
    metrics::counter!("ferricheck_jobs_unrunnable_total").increment(moved as u64);
  }

  let mut sessions = Vec::new();
  for (session, reason) in &ended {
    if let Some(session) = session {
      sessions.push((*session, SessionEnd::NoRunner, reason.as_str()));
    }
  }
  crate::api::sessions::end_all(state, &sessions).await?;
  crate::engine::suites::give_up(state, &units).await?;
  Ok(Pass {
    taken: i64::try_from(stuck.len()).unwrap_or(i64::MAX),
    moved: i64::try_from(moved).unwrap_or(i64::MAX),
  })
}

#[cfg(test)]
mod tests {
  use super::unmet;

  #[test]
  fn a_job_on_several_browsers_names_every_one_a_runner_needs() {
    let browsers = ["webkit", "chromium", "firefox"].map(String::from);
    assert_eq!(
      unmet(Some("chromium"), &browsers, &[], "process"),
      "No runner at this location can run it: it needs a runner with Chromium, Firefox and WebKit, and none of the runners there has it."
    );
    assert_eq!(
      unmet(Some("firefox"), &[], &["gpu".to_owned()], "sandbox"),
      "No runner at this location can run it: it needs a runner with Firefox and the labels gpu and sandbox isolation, and none of the runners there has it."
    );
  }
}
