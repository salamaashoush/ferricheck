//! Who hears about an incident, and when. An incident's routes are its
//! project's and the organization's, each covering every check in its
//! reach, those with its tags, or (a project's) one check; a route sends to
//! a channel or starts an escalation policy. Escalation steps and reminders that come due later
//! are paged by `run_escalations`.

use std::time::Duration;

use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::events::publish;
use crate::state::AppState;

const BATCH: i64 = 100;

struct Matched {
  id: Uuid,
  policy_id: Option<Uuid>,
  remind_minutes: Option<i32>,
}

/// Queues `event` for every channel the incident's routes reach. An opened
/// incident also starts each matching route's escalation and reminders;
/// acknowledgement and resolution go to the channels already paged, not to
/// steps never reached.
pub async fn enqueue(tx: &mut Transaction<'_, Postgres>, incident: Uuid, event: &str) -> sqlx::Result<usize> {
  let routes = sqlx::query_as!(
    Matched,
    r#"SELECT r.id AS "id!", r.policy_id, r.remind_minutes
       FROM incidents i
       JOIN alert_routes r ON r.org_id = i.org_id
       LEFT JOIN checks c ON c.id = i.check_id
       WHERE i.id = $1 AND $2 = ANY(r.events)
         AND (r.project_id IS NULL OR r.project_id = i.project_id)
         AND (r.check_id IS NULL OR r.check_id = c.id)
         AND (cardinality(r.tags) = 0 OR r.tags && c.tags)"#,
    incident,
    event,
  )
  .fetch_all(&mut **tx)
  .await?;
  if event == "opened" {
    for route in routes
      .iter()
      .filter(|r| r.policy_id.is_some() || r.remind_minutes.is_some())
    {
      sqlx::query!(
        r#"INSERT INTO incident_alerts (incident_id, route_id, step_at, remind_at)
           SELECT i.id, $2,
                  (SELECT i.opened_at + make_interval(mins => s.delay_minutes)
                   FROM escalation_steps s WHERE s.policy_id = $3 AND s.position = 0),
                  now() + make_interval(mins => $4)
           FROM incidents i WHERE i.id = $1
           ON CONFLICT DO NOTHING"#,
        incident,
        route.id,
        route.policy_id,
        route.remind_minutes,
      )
      .execute(&mut **tx)
      .await?;
      if route.policy_id.is_some() {
        advance(tx, incident, route.id).await?;
      }
    }
  }
  // Webhooks subscribed to the incident event hear about every check's,
  // as a route covering the organization would send it.
  let mut channels: Vec<Uuid> = sqlx::query_scalar!(
    r#"SELECT ch.id FROM incidents i
       JOIN alert_channels ch ON ch.org_id = i.org_id AND ch.enabled AND ch.kind = 'webhook'
       WHERE i.id = $1 AND ('incident.' || $2) = ANY(ch.events)"#,
    incident,
    event,
  )
  .fetch_all(&mut **tx)
  .await?;
  for route in &routes {
    let reached = reached_steps(tx, incident, route.id).await?;
    channels.extend(
      channels_of(tx, route.id, 0, reached)
        .await?
        .into_iter()
        .map(|(id, _)| id),
    );
  }
  channels.sort_unstable();
  channels.dedup();
  notify(tx, incident, &channels, event).await?;
  Ok(channels.len())
}

/// Ends what the incident's routes still owe it. Acknowledging stops further
/// steps and reminders but remembers which steps were paged, for the
/// resolution; resolving forgets everything.
pub async fn stop(tx: &mut Transaction<'_, Postgres>, incident: Uuid, resolved: bool) -> sqlx::Result<()> {
  if resolved {
    sqlx::query!("DELETE FROM incident_alerts WHERE incident_id = $1", incident)
      .execute(&mut **tx)
      .await?;
  } else {
    sqlx::query!(
      "UPDATE incident_alerts SET step_at = NULL, remind_at = NULL WHERE incident_id = $1",
      incident
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

async fn reached_steps(tx: &mut Transaction<'_, Postgres>, incident: Uuid, route: Uuid) -> sqlx::Result<i16> {
  Ok(
    sqlx::query_scalar!(
      "SELECT next_step FROM incident_alerts WHERE incident_id = $1 AND route_id = $2",
      incident,
      route
    )
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(0),
  )
}

/// The enabled channels a route pages for its steps `from..to`: a channel
/// route's own channel counts as the start of its escalation.
async fn channels_of(
  tx: &mut Transaction<'_, Postgres>,
  route: Uuid,
  from: i16,
  to: i16,
) -> sqlx::Result<Vec<(Uuid, String)>> {
  let rows = sqlx::query!(
    r#"SELECT ch.id, ch.name FROM alert_routes r
       JOIN alert_channels ch ON ch.org_id = r.org_id AND ch.enabled
       WHERE r.id = $1
         AND ((ch.id = r.channel_id AND $2::smallint = 0)
              OR ch.id IN (SELECT unnest(s.channel_ids) FROM escalation_steps s
                           WHERE s.policy_id = r.policy_id AND s.position >= $2 AND s.position < $3))
       ORDER BY ch.name, ch.id"#,
    route,
    from,
    to,
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(rows.into_iter().map(|row| (row.id, row.name)).collect())
}

/// One outbox row per channel; the notifier assembles the message when it
/// delivers, so the row carries only ids.
async fn notify(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  channels: &[Uuid],
  event: &str,
) -> sqlx::Result<()> {
  if channels.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    r#"INSERT INTO notifications (org_id, channel_id, incident_id, event, payload)
       SELECT i.org_id, channel, i.id, $3, '{}'::jsonb FROM incidents i, unnest($2::uuid[]) AS channel
       WHERE i.id = $1"#,
    incident,
    channels,
    event,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Moves the route's escalation past every step now due and schedules the
/// next one. Returns the steps passed, as `from..to`.
async fn advance(tx: &mut Transaction<'_, Postgres>, incident: Uuid, route: Uuid) -> sqlx::Result<(i16, i16)> {
  let due = sqlx::query!(
    r#"SELECT a.next_step AS "from!", coalesce(max(s.position) + 1, a.next_step)::smallint AS "to!"
       FROM incident_alerts a
       JOIN alert_routes r ON r.id = a.route_id
       JOIN incidents i ON i.id = a.incident_id
       LEFT JOIN escalation_steps s ON s.policy_id = r.policy_id AND s.position >= a.next_step
            AND i.opened_at + make_interval(mins => s.delay_minutes) <= now()
       WHERE a.incident_id = $1 AND a.route_id = $2
       GROUP BY a.next_step"#,
    incident,
    route,
  )
  .fetch_optional(&mut **tx)
  .await?;
  let Some(due) = due else {
    return Ok((0, 0));
  };
  // Rescheduled even when nothing was due, so a step whose delay grew since
  // it was scheduled waits for its new time instead of coming due forever.
  sqlx::query!(
    r#"UPDATE incident_alerts a SET next_step = $3,
         step_at = (SELECT i.opened_at + make_interval(mins => s.delay_minutes)
                    FROM alert_routes r
                    JOIN escalation_steps s ON s.policy_id = r.policy_id
                    JOIN incidents i ON i.id = a.incident_id
                    WHERE r.id = a.route_id AND s.position = $3)
       WHERE a.incident_id = $1 AND a.route_id = $2"#,
    incident,
    route,
    due.to,
  )
  .execute(&mut **tx)
  .await?;
  Ok((due.from, due.to))
}

pub async fn run_escalations(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(10));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = escalate_due(&state).await {
      tracing::error!(%error, "escalation failed");
    }
  }
}

/// Pages the escalation steps and reminders that are due. Returns how many
/// routes it looked at.
pub async fn escalate_due(state: &AppState) -> anyhow::Result<usize> {
  let mut tx = state.db.begin().await?;
  let due = sqlx::query!(
    r#"SELECT a.incident_id, a.route_id, i.org_id, i.project_id, i.status, r.remind_minutes,
              coalesce(a.step_at <= now(), false) AS "step_due!",
              coalesce(a.remind_at <= now(), false) AS "remind_due!",
              (coalesce(c.muted_until > now(), false) OR EXISTS (
                 SELECT 1 FROM maintenance_windows w
                 WHERE w.org_id = i.org_id AND w.starts_at <= now() AND maintenance_active(w, now())
                   AND maintenance_covers(w, i.project_id, c.id, c.tags))) AS "silenced!"
       FROM incident_alerts a
       JOIN incidents i ON i.id = a.incident_id
       JOIN alert_routes r ON r.id = a.route_id
       LEFT JOIN checks c ON c.id = i.check_id
       WHERE least(a.step_at, a.remind_at) <= now()
       ORDER BY least(a.step_at, a.remind_at)
       LIMIT $1
       FOR UPDATE OF a SKIP LOCKED"#,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  let count = due.len();
  for row in due {
    if row.status != "open" {
      stop(&mut tx, row.incident_id, row.status == "resolved").await?;
      continue;
    }
    if row.silenced {
      // Maintenance and mutes hold pages back; they go out once it ends.
      sqlx::query!(
        r#"UPDATE incident_alerts SET
             step_at = CASE WHEN step_at <= now() THEN now() + interval '1 minute' ELSE step_at END,
             remind_at = CASE WHEN remind_at <= now() THEN now() + interval '1 minute' ELSE remind_at END
           WHERE incident_id = $1 AND route_id = $2"#,
        row.incident_id,
        row.route_id,
      )
      .execute(&mut *tx)
      .await?;
      continue;
    }
    let mut paged = false;
    if row.step_due {
      let (from, to) = advance(&mut tx, row.incident_id, row.route_id).await?;
      if to > from {
        let channels = channels_of(&mut tx, row.route_id, from, to).await?;
        paged |= page(&mut tx, row.incident_id, &channels, "escalated").await?;
      }
    }
    if row.remind_due {
      let reached = reached_steps(&mut tx, row.incident_id, row.route_id).await?;
      let channels = channels_of(&mut tx, row.route_id, 0, reached).await?;
      paged |= page(&mut tx, row.incident_id, &channels, "reminder").await?;
      sqlx::query!(
        "UPDATE incident_alerts SET remind_at = now() + make_interval(mins => $3) WHERE incident_id = $1 AND route_id = $2",
        row.incident_id,
        row.route_id,
        row.remind_minutes,
      )
      .execute(&mut *tx)
      .await?;
    }
    if paged {
      publish(
        &mut *tx,
        row.org_id,
        Some(row.project_id),
        "incident.updated",
        json!({ "incidentId": row.incident_id }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  Ok(count)
}

/// Queues the event for the channels and notes on the incident's timeline
/// whom it went to. False when there was no one to page.
async fn page(
  tx: &mut Transaction<'_, Postgres>,
  incident: Uuid,
  channels: &[(Uuid, String)],
  event: &str,
) -> sqlx::Result<bool> {
  if channels.is_empty() {
    return Ok(false);
  }
  let ids: Vec<Uuid> = channels.iter().map(|(id, _)| *id).collect();
  notify(tx, incident, &ids, event).await?;
  let names = channels
    .iter()
    .map(|(_, name)| name.as_str())
    .collect::<Vec<_>>()
    .join(", ");
  let (kind, body) = if event == "escalated" {
    ("escalated", format!("Paged {names}"))
  } else {
    ("reminded", format!("Reminded {names}"))
  };
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, $2, $3)",
    incident,
    kind,
    body,
  )
  .execute(&mut **tx)
  .await?;
  Ok(true)
}
