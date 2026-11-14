//! Due schedules become queued jobs; overdue heartbeats become failed runs;
//! jobs whose runner vanished, or whose offer went unanswered, go back to
//! the queue; work nothing can or will run in time is settled with why.

use std::time::Duration;

use chrono::Utc;
use ferricheck_core::detail::HeartbeatMiss;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::session::SessionEnd;
use ferricheck_core::{ErrorCause, HeartbeatConfig, RunStatus, Trigger};
use uuid::Uuid;

use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_run};
use crate::events::{publish, wake_location};
use crate::state::AppState;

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
/// unless its location is paused or the previous one for that check and
/// location is still queued or running: a location with no runner must not
/// pile up work. A retry
/// running at another location counts for the location it is judged for.
/// Each job must start within one interval of being queued; one that did
/// not is about to be recorded as not run and holds up nothing.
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
         AND NOT EXISTS (
         SELECT 1 FROM jobs j
         WHERE j.check_id = m.check_id AND coalesce(j.judged_location_id, j.location_id) = m.location_id
           AND j.status IN ('queued', 'offered', 'leased')
           AND (j.status <> 'queued' OR j.deadline IS NULL OR j.deadline > now())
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
       FROM due JOIN checks c ON c.id = due.check_id JOIN projects p ON p.id = c.project_id
       WHERE d.check_id = due.check_id AND c.enabled AND p.archived_at IS NULL AND p.deleted_at IS NULL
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
        delivery: 0,
        retry_of: None,
        judged_location_id: None,
        missed_deadline: false,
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
          results: None,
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
    r#"UPDATE jobs SET status = 'cancelled', lease_until = NULL, result = $2, payload = payload - $3::text,
                       platform_error = true
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now()
           AND (delivery >= $1 OR kind = 'session') AND kind NOT IN ('run', 'suite')
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, draft_id, browser_session_id, project_id"#,
    MAX_DELIVERIES,
    crate::api::jobs::not_run(LOST_RUNNER),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_all(&mut *tx)
  .await?;
  let unclaimed = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'queued' AND kind NOT IN ('run', 'suite')
           AND scheduled_at < now() - make_interval(secs => $1)
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, draft_id, browser_session_id, project_id"#,
    TRIAL_WAIT.as_secs_f64(),
    crate::api::jobs::not_run(NO_RUNNER),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_all(&mut *tx)
  .await?;
  // A session is wanted now or not at all: one no runner started by its
  // deadline ends rather than waiting for a slot.
  let unstarted = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', lease_until = NULL, result = $1
       WHERE id IN (
         SELECT id FROM jobs WHERE status IN ('queued', 'offered') AND kind = 'session' AND deadline <= now()
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, browser_session_id, project_id"#,
    crate::api::jobs::not_run(UNSTARTED_SESSION),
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
  let ended: Vec<_> = lost
    .into_iter()
    .map(|job| (job.id, job.org_id, job.project_id, job.draft_id, LOST_RUNNER))
    .chain(
      unclaimed
        .into_iter()
        .map(|job| (job.id, job.org_id, job.project_id, job.draft_id, NO_RUNNER)),
    )
    .chain(
      unstarted
        .into_iter()
        .map(|job| (job.id, job.org_id, job.project_id, None, UNSTARTED_SESSION)),
    )
    .collect();
  for (id, org, project, _, _) in &ended {
    publish(
      &mut *tx,
      *org,
      Some(*project),
      "job.completed",
      serde_json::json!({ "jobId": id, "status": "cancelled" }),
    )
    .await?;
  }
  tx.commit().await?;

  for (_, _, _, draft, reason) in ended {
    if let Some(draft) = draft {
      crate::api::drafts::fail(state, draft, reason).await?;
    }
  }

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
  fail_stranded_drafts(state).await
}

/// A draft whose session ended without a word to it (the request saying
/// how went with its replica) stops waiting.
async fn fail_stranded_drafts(state: &AppState) -> anyhow::Result<()> {
  let stranded = sqlx::query_scalar!(
    "SELECT d.id FROM check_drafts d JOIN browser_sessions s ON s.id = d.session_id
     WHERE d.status = 'exploring' AND s.ended_at < now() - interval '1 minute'"
  )
  .fetch_all(&state.db)
  .await?;
  for draft in stranded {
    crate::api::drafts::fail(state, draft, STRANDED_DRAFT).await?;
  }
  Ok(())
}

const STRANDED_DRAFT: &str = "could not explore the page: its browser session ended before it was read";

/// How long a test or draft step waits for a runner before it is called off.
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
  loop {
    tick.tick().await;
    if let Err(error) = expire_offers(&state).await {
      tracing::error!(%error, "offer sweep failed");
    }
  }
}

/// Offers the runner did not acknowledge in time go back to the queue for
/// any runner to take. Nothing started, so no delivery is counted.
pub async fn expire_offers(state: &AppState) -> sqlx::Result<usize> {
  let mut tx = state.db.begin().await?;
  let mut locations = sqlx::query_scalar!(
    r#"UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'offered' AND lease_until < now()
         FOR UPDATE SKIP LOCKED
       )
       RETURNING location_id"#,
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
  loop {
    tick.tick().await;
    if let Err(error) = reap(&state).await {
      tracing::error!(%error, "lease reaper failed");
    }
  }
}

/// Requeues jobs whose lease ran out, records an error once a job has lost
/// its runner too often, records scheduled runs that missed their deadline
/// as not run, settles work no runner at its location can run, and drops
/// queued work no runner took in time. A lost lease hands the same attempt
/// out again: it counts a delivery, never one of the check's retries.
pub async fn reap(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let requeued = sqlx::query!(
    r#"UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL, leased_at = NULL,
                       scheduled_at = now()
       WHERE id IN (
         -- A session's browser and everything done in it went with its
         -- runner, so it ends rather than starting over elsewhere. A suite
         -- unit's finished tests stay finished: only the rest go out again,
         -- as a new unit.
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND delivery < $1
           AND kind NOT IN ('session', 'suite')
         FOR UPDATE SKIP LOCKED
       )
       RETURNING location_id"#,
    MAX_DELIVERIES,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in &requeued {
    wake_location(&mut *tx, row.location_id).await?;
  }
  let abandoned = sqlx::query!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'leased' AND lease_until < now() AND delivery >= $1 AND kind = 'run'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, check_id AS "check_id!", location_id, trigger, attempt, delivery, retry_of,
                 judged_location_id, runner_id"#,
    MAX_DELIVERIES,
  )
  .fetch_all(&mut *tx)
  .await?;
  let late = sqlx::query!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE status = 'queued' AND deadline <= now() AND kind = 'run'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, check_id AS "check_id!", location_id, trigger, attempt, delivery, retry_of,
                 judged_location_id"#,
  )
  .fetch_all(&mut *tx)
  .await?;
  // Queued past twice the check's interval (at least five minutes) with no
  // deadline of its own: the location has no live runner.
  sqlx::query!(
    r#"UPDATE jobs j SET status = 'cancelled'
       FROM checks c
       WHERE j.check_id = c.id AND j.status = 'queued' AND j.kind = 'run' AND j.deadline IS NULL
         AND j.scheduled_at < now() - greatest(make_interval(secs => c.interval_seconds * 2), interval '5 minutes')"#,
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  call_off_trials(state).await?;
  settle_unrunnable(state).await?;
  crate::engine::suites::reap(state).await?;

  for job in late {
    record_run(
      state,
      RunInput {
        org_id: job.org_id,
        check_id: job.check_id,
        location_id: job.location_id,
        runner_id: None,
        job_id: Some(job.id),
        trigger: job.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(job.attempt).unwrap_or(0),
        delivery: u16::try_from(job.delivery).unwrap_or(0),
        retry_of: job.retry_of,
        judged_location_id: job.judged_location_id,
        missed_deadline: true,
        report: platform_error(NOT_STARTED_IN_TIME.to_owned()),
      },
    )
    .await?;
  }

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
        delivery: u16::try_from(job.delivery).unwrap_or(0),
        retry_of: job.retry_of,
        judged_location_id: job.judged_location_id,
        missed_deadline: false,
        report: platform_error("The runner stopped responding while running this check".to_owned()),
      },
    )
    .await?;
  }
  Ok(())
}

const NOT_STARTED_IN_TIME: &str =
  "Not run: no runner at this location started it before the next run was due, so it was skipped rather than run late.";

fn platform_error(error: String) -> RunReport {
  RunReport {
    status: RunStatus::Error,
    started_at: Utc::now(),
    duration_ms: 0,
    error: Some(error),
    cause: Some(ErrorCause::Platform),
    detail: RunDetail::default(),
    artifacts: Vec::new(),
    trace: None,
    browser: None,
    results: None,
  }
}

/// What a job needs that no runner at its location has, in words. A check
/// on several browsers needs one runner with all of them.
fn unmet(browser: Option<&str>, browsers: &[String], labels: &[String], isolation: &str) -> String {
  let mut needs = Vec::new();
  let mut wanted: Vec<&str> = browser.into_iter().chain(browsers.iter().map(String::as_str)).collect();
  wanted.sort_unstable_by_key(|name| ["chromium", "firefox", "webkit"].iter().position(|known| known == name));
  wanted.dedup();
  let names: Vec<&str> = wanted
    .into_iter()
    .map(|browser| match browser {
      "firefox" => "Firefox",
      "webkit" => "WebKit",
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
  check_id: Option<Uuid>,
  location_id: Uuid,
  trigger: String,
  attempt: i16,
  delivery: i16,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
  draft_id: Option<Uuid>,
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
/// launch once, is not taken at its first word.
async fn settle_unrunnable(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let stuck = sqlx::query_as!(
    Stuck,
    r#"UPDATE jobs SET status = CASE WHEN kind = 'run' THEN 'done' ELSE 'cancelled' END,
                       payload = payload - $2::text
       WHERE id IN (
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
         FOR UPDATE OF j SKIP LOCKED
       )
       RETURNING id, org_id, project_id, kind, check_id, location_id, trigger, attempt, delivery, retry_of,
                 judged_location_id, draft_id, browser_session_id, suite_unit_id, browser, browsers, labels, isolation,
                 location_grants(location_id, project_id) AS "granted!",
                 (SELECT l.name FROM locations l WHERE l.id = jobs.location_id) AS "location_name!",
                 (SELECT p.name FROM projects p WHERE p.id = jobs.project_id) AS "project_name!""#,
    UNRUNNABLE_GRACE.as_secs_f64(),
    crate::api::checks::TRIAL_ENV,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut ended = Vec::new();
  let mut units = Vec::new();
  for job in &stuck {
    if job.kind == "run" {
      continue;
    }
    let reason = unrunnable_reason(job);
    if let Some(unit) = job.suite_unit_id {
      units.push((unit, reason.clone()));
    }
    sqlx::query!(
      "UPDATE jobs SET result = $2 WHERE id = $1",
      job.id,
      crate::api::jobs::not_run(&reason)
    )
    .execute(&mut *tx)
    .await?;
    publish(
      &mut *tx,
      job.org_id,
      Some(job.project_id),
      "job.completed",
      serde_json::json!({ "jobId": job.id, "status": "cancelled" }),
    )
    .await?;
    ended.push((job.draft_id, job.browser_session_id, reason));
  }
  tx.commit().await?;
  if !stuck.is_empty() {
    metrics::counter!("ferricheck_jobs_unrunnable_total").increment(stuck.len() as u64);
  }

  let mut sessions = Vec::new();
  for (draft, session, reason) in &ended {
    if let Some(draft) = draft {
      crate::api::drafts::fail(state, *draft, reason).await?;
    }
    if let Some(session) = session {
      sessions.push((*session, SessionEnd::NoRunner, reason.as_str()));
    }
  }
  crate::api::sessions::end_all(state, &sessions).await?;
  crate::engine::suites::give_up(state, &units).await?;

  for job in stuck {
    let Some(check_id) = job.check_id.filter(|_| job.kind == "run") else {
      continue;
    };
    record_run(
      state,
      RunInput {
        org_id: job.org_id,
        check_id,
        location_id: job.location_id,
        runner_id: None,
        job_id: Some(job.id),
        trigger: job.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(job.attempt).unwrap_or(0),
        delivery: u16::try_from(job.delivery).unwrap_or(0),
        retry_of: job.retry_of,
        judged_location_id: job.judged_location_id,
        missed_deadline: false,
        report: platform_error(unrunnable_reason(&job)),
      },
    )
    .await?;
  }
  Ok(())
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
