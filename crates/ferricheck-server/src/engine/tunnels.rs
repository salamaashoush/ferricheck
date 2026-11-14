//! Watches tunnels: one whose checks have had no agent for its alert delay
//! is reported offline, and back online when an agent returns; one with
//! checks whose agents never connected is reported the same way once the
//! delay has passed since it was made. It also marks lost the agents whose
//! sockets went away with a replica, and forgets agents gone 30 days.

use std::time::Duration;

use serde_json::json;

use crate::api::tunnels::LIVE;
use crate::events::EventKind;
use crate::events::publish;
use crate::notify::platform::{self, PlatformAlert, Subject};
use crate::state::AppState;

/// Agents reconnect within their 30 second backoff after the control plane
/// was down; the first pass waits longer, so an outage of ours is not
/// reported as one of every tunnel.
const STARTUP_GRACE: Duration = Duration::from_mins(2);

pub async fn run_tunnel_health(state: AppState) {
  let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + STARTUP_GRACE, Duration::from_secs(30));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = check_tunnels(&state).await {
      tracing::error!(error = %format!("{error:#}"), "tunnel health check failed");
    }
  }
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

/// One pass over every tunnel. Returns the alerts it queued.
pub async fn check_tunnels(state: &AppState) -> anyhow::Result<usize> {
  let mut tx = state.db.begin().await?;
  lost(&mut tx).await?;
  sqlx::query!("DELETE FROM tunnel_agent_sessions WHERE disconnected_at < now() - interval '30 days'")
    .execute(&mut *tx)
    .await?;
  let queued = offline(&mut tx).await? + recovered(&mut tx).await?;
  tx.commit().await?;
  Ok(queued)
}

/// Marks lost, at the time they were last seen, the agents whose every
/// socket stopped being renewed: the replica holding them went away
/// without closing them.
async fn lost(tx: &mut Tx<'_>) -> anyhow::Result<()> {
  let lost = sqlx::query!(
    r#"WITH gone AS (
         SELECT s.id FROM tunnel_agent_sessions s
         WHERE s.disconnected_at IS NULL AND s.last_seen_at < now() - $1::text::interval
           AND NOT EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = s.tunnel_id AND a.agent_id = s.agent_id
                           AND a.seen_at > now() - $1::text::interval)
         FOR UPDATE OF s SKIP LOCKED
       )
       UPDATE tunnel_agent_sessions s SET disconnected_at = s.last_seen_at, reason = 'lost'
       FROM gone, tunnels t
       WHERE s.id = gone.id AND t.id = s.tunnel_id
       RETURNING s.tunnel_id, s.agent_id, t.org_id, t.project_id"#,
    LIVE,
  )
  .fetch_all(&mut **tx)
  .await?;
  for agent in lost {
    publish(
      &mut **tx,
      agent.org_id,
      Some(agent.project_id),
      EventKind::TunnelUpdated,
      json!({ "tunnelId": agent.tunnel_id, "agentId": agent.agent_id, "change": "agent_lost" }),
    )
    .await?;
  }
  Ok(())
}

fn checks_through(count: i64) -> String {
  if count == 1 {
    "the check through it is".to_owned()
  } else {
    format!("the {count} checks through it are")
  }
}

/// A tunnel whose checks have had no agent for its delay. One that never
/// had an agent is being set up, so it is reported only once the delay has
/// passed since it was made. A tunnel no check uses alerts nobody.
async fn offline(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let offline = sqlx::query!(
    r#"SELECT t.id, t.org_id, t.project_id, t.name, t.offline_alert_minutes AS "minutes!", p.slug AS project,
              p.name AS project_name,
              t.last_connected_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM tunnel_agent_sessions s WHERE s.tunnel_id = t.id) AS "never!",
              (SELECT count(*) FROM checks c WHERE c.tunnel_id = t.id) AS "checks!"
       FROM tunnels t JOIN projects p ON p.id = t.project_id AND p.deleted_at IS NULL AND p.archived_at IS NULL
       WHERE NOT t.ephemeral AND t.closed_at IS NULL AND t.offline_alert_minutes IS NOT NULL
         AND t.offline_alerted_at IS NULL
         AND EXISTS (SELECT 1 FROM checks c WHERE c.tunnel_id = t.id)
         AND NOT EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = t.id
                         AND a.seen_at > now() - $1::text::interval)
         AND coalesce((SELECT max(coalesce(s.disconnected_at, s.last_seen_at)) FROM tunnel_agent_sessions s
                       WHERE s.tunnel_id = t.id), t.last_connected_at, t.created_at)
             < now() - make_interval(mins => t.offline_alert_minutes)
       FOR UPDATE OF t SKIP LOCKED"#,
    LIVE,
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut queued = 0;
  for tunnel in offline {
    sqlx::query!("UPDATE tunnels SET offline_alerted_at = now() WHERE id = $1", tunnel.id)
      .execute(&mut **tx)
      .await?;
    let title = if tunnel.never {
      format!(
        "No agent has ever connected to the tunnel {}, so {} not judged.",
        tunnel.name,
        checks_through(tunnel.checks)
      )
    } else {
      format!(
        "The tunnel {} has had no agent for {} minutes, so {} not judged.",
        tunnel.name,
        tunnel.minutes,
        checks_through(tunnel.checks)
      )
    };
    let alert = PlatformAlert {
      subject: Subject::Tunnel {
        id: tunnel.id,
        name: tunnel.name.clone(),
        project: tunnel.project.clone(),
        project_name: tunnel.project_name.clone(),
      },
      title,
      severity: "major".to_owned(),
      dedup_key: format!("tunnel-{}", tunnel.id),
    };
    platform::enqueue(tx, tunnel.org_id, platform::TUNNEL_OFFLINE, &alert).await?;
    publish(
      &mut **tx,
      tunnel.org_id,
      Some(tunnel.project_id),
      EventKind::TunnelUpdated,
      json!({ "tunnelId": tunnel.id, "change": "offline" }),
    )
    .await?;
    queued += 1;
  }
  Ok(queued)
}

/// A tunnel reported offline that has an agent again. Turning the alert
/// off, moving its checks off it, or archiving its project clears the
/// standing alert without telling anyone.
async fn recovered(tx: &mut Tx<'_>) -> anyhow::Result<usize> {
  let recovered = sqlx::query!(
    r#"SELECT t.id, t.org_id, t.project_id, t.name, t.offline_alert_minutes, p.slug AS project,
              p.name AS project_name,
              EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = t.id
                      AND a.seen_at > now() - $1::text::interval) AS "back!",
              p.archived_at IS NOT NULL OR p.deleted_at IS NOT NULL
                OR NOT EXISTS (SELECT 1 FROM checks c WHERE c.tunnel_id = t.id) AS "quiet!",
              (extract(epoch FROM now() - t.offline_alerted_at)::bigint
               + coalesce(t.offline_alert_minutes, 0) * 60) AS "seconds!"
       FROM tunnels t JOIN projects p ON p.id = t.project_id
       WHERE t.offline_alerted_at IS NOT NULL
         AND (t.offline_alert_minutes IS NULL OR p.archived_at IS NOT NULL OR p.deleted_at IS NOT NULL
              OR NOT EXISTS (SELECT 1 FROM checks c WHERE c.tunnel_id = t.id)
              OR EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = t.id
                         AND a.seen_at > now() - $1::text::interval))
       FOR UPDATE OF t SKIP LOCKED"#,
    LIVE,
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut queued = 0;
  for tunnel in recovered {
    sqlx::query!("UPDATE tunnels SET offline_alerted_at = NULL WHERE id = $1", tunnel.id)
      .execute(&mut **tx)
      .await?;
    if tunnel.back && tunnel.offline_alert_minutes.is_some() && !tunnel.quiet {
      let alert = PlatformAlert {
        subject: Subject::Tunnel {
          id: tunnel.id,
          name: tunnel.name.clone(),
          project: tunnel.project.clone(),
          project_name: tunnel.project_name.clone(),
        },
        title: format!(
          "An agent is back on the tunnel {} after {} minutes without one.",
          tunnel.name,
          tunnel.seconds / 60
        ),
        severity: "major".to_owned(),
        dedup_key: format!("tunnel-{}", tunnel.id),
      };
      platform::enqueue(tx, tunnel.org_id, platform::TUNNEL_RECOVERED, &alert).await?;
      queued += 1;
    }
    publish(
      &mut **tx,
      tunnel.org_id,
      Some(tunnel.project_id),
      EventKind::TunnelUpdated,
      json!({ "tunnelId": tunnel.id, "change": "recovered" }),
    )
    .await?;
  }
  Ok(queued)
}
