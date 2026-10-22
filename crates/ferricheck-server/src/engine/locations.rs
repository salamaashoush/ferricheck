//! Watches private locations: one whose runners have all been silent for
//! its alert delay is reported offline, and back online when one returns;
//! a runner older than the control plane is reported once per version.

use std::time::Duration;

use ferricheck_core::protocol::is_outdated;
use serde_json::json;

use crate::events::publish;
use crate::notify::platform::{self, PlatformAlert};
use crate::state::AppState;

pub const CONTROL_PLANE_VERSION: &str = env!("CARGO_PKG_VERSION");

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
  let queued = offline(&mut tx).await? + recovered(&mut tx).await? + outdated(&mut tx).await?;
  tx.commit().await?;
  Ok(queued)
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

async fn offline(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let mut queued = 0;
  // A location whose runners never connected is still being set up, so
  // only one that had a runner online can go offline.
  let offline = sqlx::query!(
    r#"SELECT l.id, l.org_id AS "org_id!", l.name, l.offline_alert_minutes AS "minutes!"
       FROM locations l
       WHERE l.org_id IS NOT NULL AND l.offline_alert_minutes IS NOT NULL AND l.offline_alerted_at IS NULL
         AND EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                     AND r.last_seen_at IS NOT NULL)
         AND NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                         AND r.last_seen_at > now() - make_interval(mins => l.offline_alert_minutes))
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
    let alert = PlatformAlert {
      location_id: location.id,
      location: location.name.clone(),
      title: format!(
        "No runner has been online at {} for {} minutes, so the checks that run there are not running.",
        location.name, location.minutes
      ),
      severity: "major".to_owned(),
      dedup_key: format!("location-{}", location.id),
    };
    platform::enqueue(tx, location.org_id, platform::OFFLINE, &alert).await?;
    publish(
      &mut **tx,
      location.org_id,
      "location.updated",
      json!({ "locationId": location.id }),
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
              -- The alert went out once the delay had passed with no runner.
              (extract(epoch FROM now() - l.offline_alerted_at)::bigint
               + coalesce(l.offline_alert_minutes, 0) * 60) AS "seconds!"
       FROM locations l
       WHERE l.org_id IS NOT NULL AND l.offline_alerted_at IS NOT NULL
         AND (l.offline_alert_minutes IS NULL
              OR EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                         AND r.last_seen_at > now() - interval '2 minutes'))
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
    // Turning the alert off clears the standing one without telling anyone.
    if location.offline_alert_minutes.is_some() {
      let alert = PlatformAlert {
        location_id: location.id,
        location: location.name.clone(),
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
      "location.updated",
      json!({ "locationId": location.id }),
    )
    .await?;
  }
  Ok(queued)
}

async fn outdated(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let mut queued = 0;
  let runners = sqlx::query!(
    r#"SELECT r.id, r.name, r.version AS "version!", l.id AS location_id, l.org_id AS "org_id!",
              l.name AS location
       FROM runners r JOIN locations l ON l.id = r.location_id
       WHERE l.org_id IS NOT NULL AND r.revoked_at IS NULL AND r.version IS NOT NULL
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
      location_id: runner.location_id,
      location: runner.location.clone(),
      title: format!(
        "Runner {} at {} runs ferricheck {}, older than the control plane's {CONTROL_PLANE_VERSION}. Upgrade it so its checks run the way the rest do.",
        runner.name, runner.location, runner.version
      ),
      severity: "minor".to_owned(),
      dedup_key: format!("runner-{}-{}", runner.id, runner.version),
    };
    platform::enqueue(tx, runner.org_id, platform::OUTDATED, &alert).await?;
    queued += 1;
  }
  Ok(queued)
}
