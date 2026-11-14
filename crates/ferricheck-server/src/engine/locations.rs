//! Watches private locations: one whose runners have all been silent for
//! its alert delay is reported offline, and back online when one returns;
//! one with checks whose runners never connected is reported the same way
//! once the delay has passed since it was made; a runner older than the
//! control plane is reported once per version. It also closes the
//! connection of every runner silent for two minutes, which is when a
//! runner reads offline, and prunes registered runners long gone.

use std::time::Duration;

use ferricheck_core::protocol::is_outdated;
use ferricheck_core::session::SessionEnd;
use serde_json::json;
use uuid::Uuid;

use crate::events::EventKind;
use crate::events::publish;
use crate::notify::platform::{self, PlatformAlert, Subject};
use crate::state::AppState;

pub const CONTROL_PLANE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How to bring a runner up to date, wherever it runs.
pub const UPGRADE: &str = concat!(
  "Upgrade it to ",
  env!("CARGO_PKG_VERSION"),
  ": pull the new image or install the new binary, and start it again with the same work directory."
);

/// Why a runner reporting `version` is refused, when the operator set a
/// minimum (`FERRICHECK_MIN_RUNNER_VERSION`) it is older than.
#[must_use]
pub fn unsupported(version: &str, minimum: Option<&str>) -> Option<String> {
  let minimum = minimum.filter(|minimum| is_outdated(version, minimum))?;
  Some(format!(
    "this control plane accepts runners from ferricheck {minimum}, and this one runs {version}. {UPGRADE}"
  ))
}

/// After the control plane itself was down, every runner's last call is
/// old until it reconnects, which its backoff caps at 30 seconds; the first
/// pass waits longer than that so an outage of ours is not reported as one
/// of every location.
const STARTUP_GRACE: Duration = Duration::from_mins(2);

pub async fn run_location_health(state: AppState) {
  let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + STARTUP_GRACE, Duration::from_secs(30));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = check_locations(&state).await {
      tracing::error!(error = %format!("{error:#}"), "location health check failed");
    }
  }
}

/// One pass over every private location. Returns the alerts it queued.
pub async fn check_locations(state: &AppState) -> anyhow::Result<usize> {
  let mut tx = state.db.begin().await?;
  disconnected(&mut tx).await?;
  prune(&mut tx, state.config.runner_prune_days).await?;
  let queued = offline(&mut tx).await?
    + recovered(&mut tx).await?
    + outdated(&mut tx, state.config.min_runner_version.as_deref()).await?;
  tx.commit().await?;
  Ok(queued)
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

/// Opens a connection for a runner calling in after silence (`previous` is
/// when it was last heard from), closing a stale one the health loop had
/// not reached yet, and tells the web app.
pub async fn connected(
  state: &AppState,
  runner: Uuid,
  org: Option<Uuid>,
  location: Uuid,
  version: &str,
  previous: Option<chrono::DateTime<chrono::Utc>>,
) -> sqlx::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE runner_connections SET disconnected_at = coalesce($2, connected_at)
     WHERE runner_id = $1 AND disconnected_at IS NULL",
    runner,
    previous,
  )
  .execute(&mut *tx)
  .await?;
  let opened = sqlx::query!(
    "INSERT INTO runner_connections (runner_id, version) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    runner,
    version,
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  if opened > 0
    && let Some(org) = org
  {
    publish(
      &mut *tx,
      org,
      None,
      EventKind::RunnerUpdated,
      json!({ "locationId": location, "runnerId": runner, "change": "connected" }),
    )
    .await?;
  }
  tx.commit().await
}

/// Closes the connection of every runner silent for two minutes, or
/// revoked, at the time it was last heard from.
async fn disconnected(tx: &mut Tx<'_>) -> anyhow::Result<()> {
  let closed = sqlx::query!(
    r#"WITH silent AS (
         SELECT c.id FROM runner_connections c JOIN runners r ON r.id = c.runner_id
         WHERE c.disconnected_at IS NULL
           AND (r.revoked_at IS NOT NULL OR r.last_seen_at IS NULL OR r.last_seen_at <= now() - interval '2 minutes')
         FOR UPDATE OF c SKIP LOCKED
       )
       UPDATE runner_connections c SET disconnected_at = coalesce(r.last_seen_at, now())
       FROM silent s, runners r JOIN locations l ON l.id = r.location_id
       WHERE c.id = s.id AND r.id = c.runner_id
       RETURNING c.runner_id, r.location_id, l.org_id"#,
  )
  .fetch_all(&mut **tx)
  .await?;
  for runner in closed {
    if let Some(org) = runner.org_id {
      publish(
        &mut **tx,
        org,
        None,
        EventKind::RunnerUpdated,
        json!({ "locationId": runner.location_id, "runnerId": runner.runner_id, "change": "disconnected" }),
      )
      .await?;
    }
  }
  Ok(())
}

/// Removes runners that registered with a key and have been offline for
/// `days`, and those removed more than 30 days ago: pods come and go, and
/// each was a runner of its own. Runners added with their own token are
/// kept, since someone made each by hand. Their runs keep the runner's name.
async fn prune(tx: &mut Tx<'_>, days: u32) -> anyhow::Result<()> {
  let pruned = sqlx::query!(
    r#"WITH stale AS (
         SELECT r.id FROM runners r
         WHERE r.instance IS NOT NULL
           AND ((r.revoked_at IS NULL AND coalesce(r.last_seen_at, r.created_at) < now() - make_interval(days => $1))
                OR r.revoked_at < now() - interval '30 days')
         FOR UPDATE OF r SKIP LOCKED
       )
       DELETE FROM runners r USING stale s, locations l
       WHERE r.id = s.id AND l.id = r.location_id
       RETURNING r.id, r.location_id, l.org_id"#,
    i32::try_from(days).unwrap_or(i32::MAX),
  )
  .fetch_all(&mut **tx)
  .await?;
  for runner in pruned {
    if let Some(org) = runner.org_id {
      publish(
        &mut **tx,
        org,
        None,
        EventKind::RunnerUpdated,
        json!({ "locationId": runner.location_id, "runnerId": runner.id, "change": "pruned" }),
      )
      .await?;
    }
  }
  Ok(())
}

async fn offline(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let mut queued = 0;
  // A location whose runners never connected is still being set up, so it
  // is reported only once checks run there and the delay has passed since
  // it was made. A paused location is not expected to run anything.
  let offline = sqlx::query!(
    r#"SELECT l.id, l.org_id AS "org_id!", l.name, l.offline_alert_minutes AS "minutes!",
              NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.last_seen_at IS NOT NULL)
                AND NOT EXISTS (SELECT 1 FROM location_keys k WHERE k.location_id = l.id
                                AND k.last_used_at IS NOT NULL) AS "never!",
              (SELECT count(*) FROM check_locations cl WHERE cl.location_id = l.id) AS "checks!"
       FROM locations l
       WHERE l.org_id IS NOT NULL AND l.offline_alert_minutes IS NOT NULL AND l.offline_alerted_at IS NULL
         AND l.paused_at IS NULL AND l.deleted_at IS NULL
         AND NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                         AND r.last_seen_at > now() - make_interval(mins => l.offline_alert_minutes))
         AND (EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                      AND r.last_seen_at IS NOT NULL)
              OR (NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.last_seen_at IS NOT NULL)
                  AND NOT EXISTS (SELECT 1 FROM location_keys k WHERE k.location_id = l.id
                                  AND k.last_used_at IS NOT NULL)
                  AND EXISTS (SELECT 1 FROM check_locations cl WHERE cl.location_id = l.id)
                  AND l.created_at < now() - make_interval(mins => l.offline_alert_minutes)))
       FOR UPDATE OF l SKIP LOCKED"#,
  )
  .fetch_all(&mut **tx)
  .await?;
  for location in offline {
    sqlx::query!(
      "UPDATE locations SET offline_alerted_at = now() WHERE id = $1",
      location.id
    )
    .execute(&mut **tx)
    .await?;
    let title = if location.never {
      format!(
        "No runner has ever connected to {}, so the {} {} there {} never run.",
        location.name,
        location.checks,
        if location.checks == 1 { "check" } else { "checks" },
        if location.checks == 1 { "has" } else { "have" },
      )
    } else {
      format!(
        "No runner has been online at {} for {} minutes, so the checks that run there are not running.",
        location.name, location.minutes
      )
    };
    let alert = PlatformAlert {
      subject: Subject::Location {
        id: location.id,
        name: location.name.clone(),
      },
      title,
      severity: "major".to_owned(),
      dedup_key: format!("location-{}", location.id),
    };
    platform::enqueue(tx, location.org_id, platform::OFFLINE, &alert).await?;
    publish(
      &mut **tx,
      location.org_id,
      None,
      EventKind::LocationUpdated,
      json!({ "locationId": location.id, "change": "offline" }),
    )
    .await?;
    queued += 1;
  }
  Ok(queued)
}

async fn recovered(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let mut queued = 0;
  let recovered = sqlx::query!(
    r#"SELECT l.id, l.org_id AS "org_id!", l.name, l.offline_alert_minutes,
              l.paused_at IS NOT NULL OR l.deleted_at IS NOT NULL AS "quiet!",
              -- The alert went out once the delay had passed with no runner.
              (extract(epoch FROM now() - l.offline_alerted_at)::bigint
               + coalesce(l.offline_alert_minutes, 0) * 60) AS "seconds!"
       FROM locations l
       WHERE l.org_id IS NOT NULL AND l.offline_alerted_at IS NOT NULL
         AND (l.offline_alert_minutes IS NULL OR l.paused_at IS NOT NULL OR l.deleted_at IS NOT NULL
              OR EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                         AND r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL))
       FOR UPDATE OF l SKIP LOCKED"#,
  )
  .fetch_all(&mut **tx)
  .await?;
  for location in recovered {
    sqlx::query!(
      "UPDATE locations SET offline_alerted_at = NULL WHERE id = $1",
      location.id
    )
    .execute(&mut **tx)
    .await?;
    // Turning the alert off, or pausing the location, clears the standing
    // one without telling anyone.
    if location.offline_alert_minutes.is_some() && !location.quiet {
      let alert = PlatformAlert {
        subject: Subject::Location {
          id: location.id,
          name: location.name.clone(),
        },
        title: format!(
          "A runner is back online at {} after {} minutes without one.",
          location.name,
          location.seconds / 60
        ),
        severity: "major".to_owned(),
        dedup_key: format!("location-{}", location.id),
      };
      platform::enqueue(tx, location.org_id, platform::RECOVERED, &alert).await?;
      queued += 1;
    }
    publish(
      &mut **tx,
      location.org_id,
      None,
      EventKind::LocationUpdated,
      json!({ "locationId": location.id, "change": "recovered" }),
    )
    .await?;
  }
  Ok(queued)
}

async fn outdated(tx: &mut Tx<'_>, minimum: Option<&str>) -> anyhow::Result<usize> {
  let mut queued = 0;
  let runners = sqlx::query!(
    r#"SELECT r.id, r.name, r.version AS "version!", l.id AS location_id, l.org_id AS "org_id!",
              l.name AS location
       FROM runners r JOIN locations l ON l.id = r.location_id
       WHERE l.org_id IS NOT NULL AND l.deleted_at IS NULL AND r.revoked_at IS NULL AND r.version IS NOT NULL
         AND r.last_seen_at > now() - interval '2 minutes'
         AND r.version_checked IS DISTINCT FROM (r.version || ' for ' || $1)
       FOR UPDATE OF r SKIP LOCKED"#,
    CONTROL_PLANE_VERSION,
  )
  .fetch_all(&mut **tx)
  .await?;
  for runner in runners {
    sqlx::query!(
      "UPDATE runners SET version_checked = version || ' for ' || $2 WHERE id = $1",
      runner.id,
      CONTROL_PLANE_VERSION,
    )
    .execute(&mut **tx)
    .await?;
    if !is_outdated(&runner.version, CONTROL_PLANE_VERSION) {
      continue;
    }
    let alert = PlatformAlert {
      subject: Subject::Location {
        id: runner.location_id,
        name: runner.location.clone(),
      },
      title: match minimum.filter(|minimum| is_outdated(&runner.version, minimum)) {
        Some(minimum) => format!(
          "Runner {} at {} runs ferricheck {}, older than the {minimum} this control plane accepts, so it takes no work. {UPGRADE}",
          runner.name, runner.location, runner.version
        ),
        None => format!(
          "Runner {} at {} runs ferricheck {}, older than the control plane's {CONTROL_PLANE_VERSION}. Upgrade it so its checks run the way the rest do.",
          runner.name, runner.location, runner.version
        ),
      },
      severity: "minor".to_owned(),
      dedup_key: format!("runner-{}-{}", runner.id, runner.version),
    };
    platform::enqueue(tx, runner.org_id, platform::OUTDATED, &alert).await?;
    queued += 1;
  }
  Ok(queued)
}

/// What called-off work leaves to settle once its transaction commits:
/// drafts to fail, sessions to end, suite units to give up on.
#[derive(Debug, Default)]
#[must_use]
pub struct CalledOff {
  drafts: Vec<Uuid>,
  sessions: Vec<Uuid>,
  units: Vec<Uuid>,
  reason: String,
}

impl CalledOff {
  pub async fn settle(self, state: &AppState) -> anyhow::Result<()> {
    for draft in &self.drafts {
      crate::api::drafts::fail(state, *draft, &self.reason).await?;
    }
    let sessions: Vec<_> = self
      .sessions
      .iter()
      .map(|id| (*id, SessionEnd::Cancelled, self.reason.as_str()))
      .collect();
    crate::api::sessions::end_all(state, &sessions).await?;
    let units: Vec<_> = self.units.iter().map(|unit| (*unit, self.reason.clone())).collect();
    crate::engine::suites::give_up(state, &units).await
  }
}

/// Which work at a location to call off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
  /// Jobs no runner took yet.
  Queued,
  /// Those, and the ones offered or leased to its runners, whose runners
  /// are told to stop.
  Held,
  /// Queued and held jobs of the projects the location no longer runs.
  Ungranted,
}

/// Calls off the work at a location that will not run there now. A
/// scheduled run is dropped without recording one, since there is nothing
/// to judge; anything else ends with `reason`.
pub async fn call_off(tx: &mut Tx<'_>, location: Uuid, waiting: Waiting, reason: &str) -> sqlx::Result<CalledOff> {
  let jobs = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled', result = CASE WHEN kind = 'run' THEN result ELSE $4 END
       WHERE id IN (SELECT id FROM jobs
                    WHERE location_id = $1 AND (status = 'queued' OR ($2 AND status IN ('offered', 'leased')))
                      AND (NOT $3 OR NOT location_grants(location_id, project_id))
                    FOR UPDATE SKIP LOCKED)
       RETURNING id, org_id, project_id, draft_id, browser_session_id, suite_unit_id"#,
    location,
    waiting != Waiting::Queued,
    waiting == Waiting::Ungranted,
    crate::api::jobs::not_run(reason),
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut called_off = CalledOff {
    reason: reason.to_owned(),
    ..CalledOff::default()
  };
  for job in jobs {
    publish(
      &mut **tx,
      job.org_id,
      Some(job.project_id),
      EventKind::JobCompleted,
      json!({ "jobId": job.id, "status": "cancelled" }),
    )
    .await?;
    called_off.drafts.extend(job.draft_id);
    called_off.sessions.extend(job.browser_session_id);
    called_off.units.extend(job.suite_unit_id);
  }
  Ok(called_off)
}
