//! Delivers the notification outbox: claims due rows, sends each through its
//! channel, and retries failures with exponential backoff.

pub mod alerts;
pub mod channels;

use std::time::Duration;

use futures::StreamExt;
use uuid::Uuid;

use crate::state::AppState;
use channels::{ChannelConfig, Message, deliver};

const BATCH: i64 = 50;
const MAX_ATTEMPTS: i16 = 8;

pub async fn run_notifier(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = deliver_due(&state).await {
      tracing::error!(%error, "notifier failed");
    }
  }
}

struct Claimed {
  id: Uuid,
  channel_id: Uuid,
  incident_id: Option<Uuid>,
  event: String,
  attempts: i16,
}

pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  // Claiming pushes next_attempt_at out, which is the lease: a replica that
  // dies mid-delivery leaves the row to be retried after it.
  let claimed = sqlx::query_as!(
    Claimed,
    r#"UPDATE notifications SET next_attempt_at = now() + interval '2 minutes', attempts = attempts + 1
       WHERE id IN (
         SELECT id FROM notifications WHERE status = 'pending' AND next_attempt_at <= now()
         ORDER BY next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED
       )
       RETURNING id, channel_id, incident_id, event, attempts"#,
    BATCH,
  )
  .fetch_all(&state.db)
  .await?;
  let count = claimed.len();
  futures::stream::iter(claimed)
    .for_each_concurrent(16, |row| async move {
      let result = send_one(state, row.channel_id, row.incident_id, &row.event).await;
      if let Err(error) = settle(state, &row, result).await {
        tracing::error!(%error, "recording a delivery failed");
      }
    })
    .await;
  Ok(count)
}

async fn settle(state: &AppState, row: &Claimed, result: anyhow::Result<()>) -> sqlx::Result<()> {
  match result {
    Ok(()) => {
      metrics::counter!("ferricheck_notifications_total", "result" => "sent").increment(1);
      sqlx::query!(
        "UPDATE notifications SET status = 'sent', sent_at = now(), last_error = NULL WHERE id = $1",
        row.id
      )
      .execute(&state.db)
      .await?;
    },
    Err(error) => {
      let message = format!("{error:#}");
      tracing::warn!(notification = %row.id, error = %message, "delivery failed");
      metrics::counter!("ferricheck_notifications_total", "result" => "failed").increment(1);
      let give_up = row.attempts >= MAX_ATTEMPTS;
      // 30s, 1m, 2m, 4m ... about two hours in total.
      let backoff = 30_i32 * (1_i32 << (row.attempts.clamp(1, 8) - 1));
      sqlx::query!(
        r#"UPDATE notifications SET
             status = CASE WHEN $2 THEN 'failed' ELSE 'pending' END,
             last_error = $3,
             next_attempt_at = now() + make_interval(secs => $4)
           WHERE id = $1"#,
        row.id,
        give_up,
        message,
        f64::from(backoff),
      )
      .execute(&state.db)
      .await?;
    },
  }
  Ok(())
}

async fn send_one(state: &AppState, channel_id: Uuid, incident_id: Option<Uuid>, event: &str) -> anyhow::Result<()> {
  let channel = sqlx::query!("SELECT config, enabled FROM alert_channels WHERE id = $1", channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| anyhow::anyhow!("channel deleted"))?;
  if !channel.enabled {
    return Ok(());
  }
  let config: ChannelConfig = state.crypto.open_json(&channel.config)?;
  let incident = incident_id.ok_or_else(|| anyhow::anyhow!("notification without an incident"))?;
  let message = build_message(state, incident, event).await?;
  send_checked(state, &config, &message).await
}

pub async fn send_checked(state: &AppState, config: &ChannelConfig, message: &Message) -> anyhow::Result<()> {
  let url = match config {
    ChannelConfig::Slack { webhook_url }
    | ChannelConfig::Discord { webhook_url }
    | ChannelConfig::Teams { webhook_url } => Some(webhook_url.as_str()),
    ChannelConfig::Webhook { url, .. } => Some(url.as_str()),
    ChannelConfig::Email { .. } | ChannelConfig::Pagerduty { .. } => None,
  };
  if let Some(url) = url {
    crate::egress::check_url(url, state.config.allow_private_egress).map_err(|e| anyhow::anyhow!(e))?;
  }
  deliver(&state.egress, &state.mailer, config, message).await
}

pub async fn build_message(state: &AppState, incident_id: Uuid, event: &str) -> anyhow::Result<Message> {
  let row = sqlx::query!(
    r#"SELECT i.id, i.title, i.severity, i.cause, i.opened_at, i.resolved_at, i.check_id, c.name AS "check_name?",
              p.name AS "project?", o.name AS organization, o.slug, r.error AS "error?"
       FROM incidents i
       JOIN organizations o ON o.id = i.org_id
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN projects p ON p.id = c.project_id
       LEFT JOIN runs r ON r.id = i.last_run_id
       WHERE i.id = $1"#,
    incident_id,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Message {
    event: event.to_owned(),
    incident_id: row.id,
    title: row.title,
    severity: row.severity,
    check_name: row.check_name,
    check_id: row.check_id,
    project: row.project,
    organization: row.organization,
    error: row.error,
    cause: row.cause,
    opened_at: row.opened_at,
    resolved_at: row.resolved_at,
    url: state.config.link(&format!("/{}/incidents/{}", row.slug, row.id)),
  })
}
