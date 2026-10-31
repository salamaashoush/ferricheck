//! Delivers the notification outbox: claims due rows, sends each through its
//! channel, records what the far end answered, and retries failures with
//! exponential backoff. Webhook events (check changes, run failures, the
//! audit stream) ride the same outbox as incident alerts.

pub mod alerts;
pub mod channels;
pub mod deliver;
pub mod otlp;
pub mod platform;

use std::time::Duration;

use futures::StreamExt;
use serde_json::{Value, json};
use sqlx::Postgres;
use uuid::Uuid;

use crate::api::audit;
use crate::state::AppState;
use channels::{ChannelConfig, Message, WebhookEvent};
use deliver::{Envelope, Failure, Outbound, Payload, Receipt};

const BATCH: i64 = 50;
const MAX_ATTEMPTS: i16 = 8;

pub async fn run_notifier(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    // A full batch means more are waiting, as when a busy organization's
    // run spans queue up; take them without waiting for the next tick.
    loop {
      match deliver_due(&state).await {
        Ok(count) if i64::try_from(count) == Ok(BATCH) => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(%error, "notifier failed");
          break;
        },
      }
    }
  }
}

/// Queues `event` for every enabled webhook subscribed to it, as a body of
/// `{ type, timestamp, data }`.
pub async fn emit<'e, E>(executor: E, org: Uuid, event: WebhookEvent, data: Value) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query!(
    r#"INSERT INTO notifications (org_id, channel_id, event, payload)
       SELECT $1, ch.id, $2, jsonb_build_object('type', $2::text, 'timestamp', now(), 'data', $3::jsonb)
       FROM alert_channels ch
       WHERE ch.org_id = $1 AND ch.enabled AND ch.kind = 'webhook' AND $2 = ANY(ch.events)"#,
    org,
    event.as_str(),
    data,
  )
  .execute(executor)
  .await?;
  Ok(())
}

struct Claimed {
  id: Uuid,
  org_id: Uuid,
  /// Absent on a run's span for the organization's collector and on an
  /// alert about a location that names no channel, which goes to admins.
  channel_id: Option<Uuid>,
  incident_id: Option<Uuid>,
  event: String,
  payload: Value,
  attempts: i16,
  message_id: Uuid,
  created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  // Claiming pushes next_attempt_at out, which is the lease: a replica that
  // dies mid-delivery leaves the row to be retried after it. An incident's
  // events go to a channel one at a time and in order, so a resolve never
  // overtakes the open it closes (JSM, for one, queues both and would
  // otherwise leave an alert open).
  let claimed = sqlx::query_as!(
    Claimed,
    r#"UPDATE notifications SET next_attempt_at = now() + interval '2 minutes', attempts = attempts + 1
       WHERE id IN (
         SELECT n.id FROM notifications n
         WHERE n.status = 'pending' AND n.next_attempt_at <= now()
           AND NOT EXISTS (SELECT 1 FROM notifications e
                           WHERE e.channel_id = n.channel_id AND e.incident_id = n.incident_id
                             AND e.status = 'pending' AND e.id < n.id)
         ORDER BY n.next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, channel_id, incident_id, event, payload, attempts,
                 coalesce(replay_of, id) AS "message_id!", created_at"#,
    BATCH,
  )
  .fetch_all(&state.db)
  .await?;
  let count = claimed.len();
  futures::stream::iter(claimed)
    .for_each_concurrent(16, |row| async move {
      let result = send_one(state, &row).await;
      if let Err(error) = settle(state, &row, result).await {
        tracing::error!(%error, "recording a delivery failed");
      }
    })
    .await;
  Ok(count)
}

async fn settle(state: &AppState, row: &Claimed, result: Result<Receipt, Failure>) -> sqlx::Result<()> {
  match result {
    Ok(receipt) => {
      metrics::counter!("ferricheck_notifications_total", "result" => "sent").increment(1);
      sqlx::query!(
        "UPDATE notifications SET status = 'sent', sent_at = now(), last_error = NULL, attempted_at = now(),
                response_status = $2, latency_ms = $3, response_excerpt = $4
         WHERE id = $1",
        row.id,
        receipt.status.and_then(|s| i16::try_from(s).ok()),
        receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
        receipt.excerpt,
      )
      .execute(&state.db)
      .await?;
    },
    Err(failure) => {
      tracing::warn!(notification = %row.id, error = %failure.message, "delivery failed");
      metrics::counter!("ferricheck_notifications_total", "result" => "failed").increment(1);
      let give_up = failure.gone || row.attempts >= MAX_ATTEMPTS;
      let wait = deliver::backoff(row.attempts, failure.retry_after);
      let mut tx = state.db.begin().await?;
      sqlx::query!(
        r#"UPDATE notifications SET
             status = CASE WHEN $2 THEN 'failed' ELSE 'pending' END,
             last_error = $3,
             next_attempt_at = now() + make_interval(secs => $4),
             attempted_at = now(), response_status = $5, latency_ms = $6, response_excerpt = $7
           WHERE id = $1"#,
        row.id,
        give_up,
        failure.message,
        wait.as_secs_f64(),
        failure.receipt.status.and_then(|s| i16::try_from(s).ok()),
        failure.receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
        failure.receipt.excerpt,
      )
      .execute(&mut *tx)
      .await?;
      if failure.gone {
        disable_gone(&mut tx, row).await?;
      }
      tx.commit().await?;
    },
  }
  Ok(())
}

/// An endpoint that answers `410 Gone` asked to hear nothing more: the
/// channel is switched off, saying why, and what it still owed is dropped.
async fn disable_gone(tx: &mut sqlx::Transaction<'_, Postgres>, row: &Claimed) -> sqlx::Result<()> {
  let Some(channel_id) = row.channel_id else {
    return Ok(());
  };
  let reason = "the endpoint answered 410 Gone";
  let disabled = sqlx::query!(
    "UPDATE alert_channels SET enabled = false, disabled_reason = $2 WHERE id = $1 AND enabled",
    channel_id,
    reason,
  )
  .execute(&mut **tx)
  .await?;
  if disabled.rows_affected() == 0 {
    return Ok(());
  }
  sqlx::query!(
    "UPDATE notifications SET status = 'failed', last_error = $2 WHERE channel_id = $1 AND status = 'pending'",
    channel_id,
    reason,
  )
  .execute(&mut **tx)
  .await?;
  audit::write(
    &mut **tx,
    audit::Scope::Org(row.org_id),
    audit::Actor::SYSTEM,
    "channel.disabled",
    channel_id,
    json!({ "reason": reason }),
  )
  .await?;
  crate::events::publish(
    &mut **tx,
    row.org_id,
    None,
    "channel.updated",
    json!({ "channelId": channel_id }),
  )
  .await
}

fn failed(error: &dyn std::fmt::Display) -> Failure {
  Failure {
    receipt: Receipt::default(),
    message: error.to_string(),
    gone: false,
    retry_after: None,
  }
}

async fn send_one(state: &AppState, row: &Claimed) -> Result<Receipt, Failure> {
  if row.event == "otlp.span" {
    return export(state, row.org_id, &row.payload).await;
  }
  let config: ChannelConfig = match row.channel_id {
    Some(channel_id) => {
      let channel = sqlx::query!("SELECT config, enabled FROM alert_channels WHERE id = $1", channel_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| failed(&e))?
        .ok_or_else(|| failed(&"channel deleted"))?;
      if !channel.enabled {
        return Ok(Receipt {
          excerpt: Some("not sent: the channel is off".to_owned()),
          ..Receipt::default()
        });
      }
      state
        .keys
        .open_json(row.org_id, crate::crypto::Purpose::Channel, &channel.config)
        .await
        .map_err(|e| failed(&e))?
    },
    None => platform::admins(state, row.org_id).await.map_err(|e| failed(&e))?,
  };
  let payload = match (row.incident_id, row.event.as_str()) {
    (Some(incident), _) => Payload::Incident(Box::new(
      build_message(state, incident, &row.event)
        .await
        .map_err(|e| failed(&e))?,
    )),
    (
      None,
      platform::OFFLINE
      | platform::RECOVERED
      | platform::OUTDATED
      | platform::TUNNEL_OFFLINE
      | platform::TUNNEL_RECOVERED
      | crate::engine::suites::FAILED
      | crate::engine::suites::RECOVERED,
    ) => Payload::Incident(Box::new(
      platform::message(state, row.org_id, &row.event, row.created_at, row.payload.clone())
        .await
        .map_err(|e| failed(&e))?,
    )),
    (None, "test") => Payload::Incident(Box::new(
      serde_json::from_value::<Message>(row.payload.clone()).map_err(|e| failed(&e))?,
    )),
    (None, _) => Payload::Event(row.payload.clone()),
  };
  let link = match (row.incident_id, row.channel_id) {
    (Some(incident), Some(channel)) => sqlx::query_scalar!(
      "SELECT external_key FROM incident_links WHERE incident_id = $1 AND channel_id = $2",
      incident,
      channel,
    )
    .fetch_optional(&state.db)
    .await
    .map_err(|e| failed(&e))?,
    _ => None,
  };
  let envelope = Envelope {
    id: row.message_id,
    payload,
    link,
  };
  let receipt = send_checked(state, &config, &envelope).await?;
  if let (Some(key), Some(incident), Some(channel)) = (&receipt.link, row.incident_id, row.channel_id) {
    sqlx::query!(
      "INSERT INTO incident_links (incident_id, channel_id, external_key) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
      incident,
      channel,
      key,
    )
    .execute(&state.db)
    .await
    .map_err(|e| failed(&e))?;
  }
  Ok(receipt)
}

/// Sends a run's span to the organization's collector as it is configured
/// now; one removed since the span was queued drops it. A collector that
/// refuses the span outright is not asked again.
async fn export(state: &AppState, org: Uuid, body: &Value) -> Result<Receipt, Failure> {
  let row = sqlx::query!(
    "SELECT otlp_endpoint, otlp_headers FROM org_observability WHERE org_id = $1",
    org
  )
  .fetch_optional(&state.db)
  .await
  .map_err(|e| failed(&e))?;
  let Some(endpoint) = row.as_ref().and_then(|row| row.otlp_endpoint.clone()) else {
    return Ok(Receipt {
      excerpt: Some("not sent: no collector is configured".to_owned()),
      ..Receipt::default()
    });
  };
  let headers: std::collections::BTreeMap<String, String> = match row.and_then(|row| row.otlp_headers) {
    Some(sealed) => state
      .keys
      .open_json(org, crate::crypto::Purpose::OtlpHeaders, &sealed)
      .await
      .map_err(|e| failed(&e))?,
    None => std::collections::BTreeMap::new(),
  };
  let url = otlp::traces_url(&endpoint);
  crate::egress::check_url(&url, state.config.allow_private_egress).map_err(|e| failed(&e))?;
  otlp::send(&state.egress, &endpoint, &headers, body)
    .await
    .map(|()| Receipt::default())
    .map_err(|error| Failure {
      gone: error.downcast_ref::<otlp::Rejected>().is_some(),
      ..failed(&error)
    })
}

/// Delivers after checking a customer-supplied URL against egress rules.
pub async fn send_checked(state: &AppState, config: &ChannelConfig, envelope: &Envelope) -> Result<Receipt, Failure> {
  if let Some(url) = config.url() {
    crate::egress::check_url(url, state.config.allow_private_egress).map_err(|message| Failure {
      receipt: Receipt::default(),
      message,
      gone: false,
      retry_after: None,
    })?;
  }
  let out = Outbound {
    http: &state.egress,
    mailer: &state.mailer,
    vendor_base: state.config.vendor_test_base.as_ref(),
  };
  deliver::deliver(out, config, envelope).await
}

pub async fn build_message(state: &AppState, incident_id: Uuid, event: &str) -> anyhow::Result<Message> {
  let row = sqlx::query!(
    // Spelled out: through the left joins sqlx infers nullability from the
    // query plan, which changes with the data.
    r#"SELECT i.id AS "id!", i.title AS "title!", i.severity AS "severity!", i.cause, i.opened_at AS "opened_at!",
              i.resolved_at, i.check_id, c.name AS "check_name?", p.name AS "project?",
              p.slug AS "project_slug!", o.name AS "organization!", o.slug AS "slug!", r.error AS "error?"
       FROM incidents i
       JOIN organizations o ON o.id = i.org_id
       JOIN projects p ON p.id = i.project_id
       LEFT JOIN checks c ON c.id = i.check_id
       LEFT JOIN runs r ON r.id = i.last_run_id
       WHERE i.id = $1"#,
    incident_id,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Message {
    event: event.to_owned(),
    incident_id: Some(row.id),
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
    url: state
      .config
      .link(&format!("/{}/{}/incidents/{}", row.slug, row.project_slug, row.id)),
    location: None,
    tunnel: None,
    suite: None,
    dedup_key: None,
  })
}
