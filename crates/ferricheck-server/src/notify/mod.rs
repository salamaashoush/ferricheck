//! Delivers the notification outbox: claims due rows, sends each through its
//! channel, records what the far end answered, and retries failures with
//! exponential backoff. Webhook events (check changes, run failures, the
//! audit stream) ride the same outbox as incident alerts.

pub mod alerts;
pub mod channels;
pub mod deliver;
pub mod otlp;
pub mod phone;
pub mod platform;
pub mod push;

use std::time::Duration;

use futures::StreamExt;
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use sqlx::Postgres;
use uuid::Uuid;

use crate::api::audit;
use crate::events::EventKind;
use crate::state::AppState;
use channels::{ChannelConfig, Message, WebhookEvent};
use deliver::{Envelope, Failure, Outbound, Payload, Receipt};

const BATCH: i64 = 50;
const MAX_ATTEMPTS: i16 = 8;
/// Deliveries the notifier holds at once.
const CONCURRENCY: usize = 16;
/// Deliveries one endpoint holds at once in a replica: a slow or hanging
/// endpoint takes a quarter of the notifier, never all of it.
const PER_ENDPOINT: i64 = 4;
/// The operator's dead-man's switch, pinged for a passing run of the
/// operator's organization (`engine::record`).
pub const HEARTBEAT: &str = "operator.heartbeat";

/// Keeps up to `CONCURRENCY` deliveries going, claiming more as they end
/// rather than once a whole batch has, so a slow endpoint delays only its
/// own messages. On shutdown, stops claiming new rows and drains every
/// in-flight delivery cleanly before returning.
pub async fn run_notifier(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  let mut sending = tokio::task::JoinSet::new();
  let mut endpoints: FxHashMap<tokio::task::Id, Uuid> = FxHashMap::default();
  let mut held: FxHashMap<Uuid, i64> = FxHashMap::default();
  loop {
    let ticked = tokio::select! {
      biased;
      () = state.shutdown.cancelled() => break,
      _ = tick.tick() => true,
      Some(done) = sending.join_next_with_id() => {
        release(&mut endpoints, &mut held, &done);
        false
      },
    };
    while let Some(done) = sending.try_join_next_with_id() {
      release(&mut endpoints, &mut held, &done);
    }
    if state.shutdown.is_cancelled() {
      break;
    }
    let room = CONCURRENCY - sending.len();
    // A freed slot alone waits for company, so a busy outbox claims in
    // batches rather than once per delivery.
    if room == 0 || (!ticked && room < CONCURRENCY / 4) {
      continue;
    }
    let claimed = match claim(&state, i64::try_from(room).unwrap_or(BATCH), &held, PER_ENDPOINT).await {
      Ok(claimed) => claimed,
      Err(error) => {
        tracing::error!(%error, "notifier failed");
        continue;
      },
    };
    for row in claimed {
      let endpoint = row.endpoint;
      let state = state.clone();
      let task = sending.spawn(async move { deliver(&state, &row).await });
      if let Some(endpoint) = endpoint {
        *held.entry(endpoint).or_default() += 1;
        endpoints.insert(task.id(), endpoint);
      }
    }
  }
  while let Some(done) = sending.join_next_with_id().await {
    release(&mut endpoints, &mut held, &done);
  }
}

fn release(
  endpoints: &mut FxHashMap<tokio::task::Id, Uuid>,
  held: &mut FxHashMap<Uuid, i64>,
  done: &Result<(tokio::task::Id, ()), tokio::task::JoinError>,
) {
  let id = match done {
    Ok((id, ())) => *id,
    Err(error) => error.id(),
  };
  if let Some(endpoint) = endpoints.remove(&id)
    && let Some(count) = held.get_mut(&endpoint)
  {
    *count -= 1;
    if *count <= 0 {
      held.remove(&endpoint);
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
       WHERE ch.org_id = $1 AND ch.enabled AND ch.deleted_at IS NULL AND ch.kind = 'webhook' AND $2 = ANY(ch.events)"#,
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
  /// A person paged, and how: by `email`, `push`, `sms` or `voice`.
  user_id: Option<Uuid>,
  method: Option<String>,
  event: String,
  payload: Value,
  attempts: i16,
  message_id: Uuid,
  created_at: chrono::DateTime<chrono::Utc>,
  /// Where it goes that a slow answer could hold up: its channel, or the
  /// organization's collector for a span. None for mail and push, which go
  /// through the platform's own senders.
  endpoint: Option<Uuid>,
  urgency: i16,
}

/// Delivers every notification due now, `BATCH` at a time, and says how
/// many it took.
pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  let claimed = claim(state, BATCH, &FxHashMap::default(), BATCH).await?;
  let count = claimed.len();
  futures::stream::iter(claimed)
    .for_each_concurrent(CONCURRENCY, |row| async move { deliver(state, &row).await })
    .await;
  Ok(count)
}

async fn deliver(state: &AppState, row: &Claimed) {
  let (request, result) = send_one(state, row).await;
  if let Err(error) = settle(state, row, request, result).await {
    tracing::error!(%error, "recording a delivery failed");
  }
}

/// Claims up to `room` due notifications, fairly between organizations:
/// each organization's most urgent first (`notification_urgency`: a page
/// before an acknowledgement, a recovery notice or a webhook event), then
/// the organizations taking turns, so one organization's backlog never
/// stands between another's page and its channel. An endpoint already
/// holding `per_endpoint` deliveries here (`held`) is given no more.
///
/// Claiming pushes `next_attempt_at` out, which is the lease: a replica that
/// dies mid-delivery leaves the row to be retried after it. An incident's
/// events go to a channel one at a time and in order, so a resolve never
/// overtakes the open it closes (JSM, for one, queues both and would
/// otherwise leave an alert open).
async fn claim(
  state: &AppState,
  room: i64,
  held: &FxHashMap<Uuid, i64>,
  per_endpoint: i64,
) -> sqlx::Result<Vec<Claimed>> {
  let (endpoints, holding): (Vec<Uuid>, Vec<i64>) = held.iter().map(|(endpoint, n)| (*endpoint, *n)).unzip();
  let full: Vec<Uuid> = held
    .iter()
    .filter(|(_, n)| **n >= per_endpoint)
    .map(|(endpoint, _)| *endpoint)
    .collect();
  sqlx::query_as!(
    Claimed,
    r#"WITH RECURSIVE orgs AS (
         (SELECT org_id FROM notifications WHERE status = 'pending' ORDER BY org_id LIMIT 1)
         UNION ALL
         SELECT (SELECT n.org_id FROM notifications n
                 WHERE n.status = 'pending' AND n.org_id > o.org_id ORDER BY n.org_id LIMIT 1)
         FROM orgs o WHERE o.org_id IS NOT NULL
       ),
       due AS (
         SELECT c.*, row_number() OVER (PARTITION BY c.org_id ORDER BY c.urgency, c.next_attempt_at, c.id) AS turn,
                row_number() OVER (PARTITION BY c.endpoint ORDER BY c.urgency, c.next_attempt_at, c.id) AS nth
         FROM orgs o CROSS JOIN LATERAL (
           SELECT n.id, n.org_id, notification_urgency(n.event) AS urgency, n.next_attempt_at,
                  coalesce(n.channel_id, CASE WHEN n.event IN ('otlp.span', 'otlp.metrics') THEN n.org_id END) AS endpoint
           FROM notifications n
           WHERE n.org_id = o.org_id AND n.status = 'pending' AND n.next_attempt_at <= now()
             AND NOT coalesce(coalesce(n.channel_id, CASE WHEN n.event IN ('otlp.span', 'otlp.metrics') THEN n.org_id END) = ANY($4), false)
             AND NOT EXISTS (SELECT 1 FROM notifications e
                             WHERE e.channel_id = n.channel_id AND e.incident_id = n.incident_id
                               AND e.status = 'pending' AND e.id < n.id)
           ORDER BY notification_urgency(n.event), n.next_attempt_at, n.id LIMIT $1
         ) c
         WHERE o.org_id IS NOT NULL
       ),
       ranked AS (
         SELECT d.id, row_number() OVER (ORDER BY d.urgency, d.turn, d.next_attempt_at, d.id) AS place
         FROM due d LEFT JOIN unnest($2::uuid[], $3::int8[]) AS h(endpoint, held) ON h.endpoint = d.endpoint
         WHERE d.endpoint IS NULL OR d.nth <= $5 - coalesce(h.held, 0)
       ),
       picked AS (
         SELECT n.id FROM ranked r JOIN notifications n ON n.id = r.id
         WHERE n.status = 'pending'
         ORDER BY r.place LIMIT $1
         FOR UPDATE OF n SKIP LOCKED
       )
       UPDATE notifications SET next_attempt_at = now() + interval '2 minutes', attempts = attempts + 1
       WHERE id IN (SELECT id FROM picked)
       RETURNING id, org_id, channel_id, incident_id, user_id, method, event, payload, attempts,
                 coalesce(replay_of, id) AS "message_id!", created_at,
                 coalesce(channel_id, CASE WHEN event IN ('otlp.span', 'otlp.metrics') THEN org_id END) AS endpoint,
                 notification_urgency(event) AS "urgency!""#,
    room,
    &endpoints,
    &holding,
    &full,
    per_endpoint,
  )
  .fetch_all(&state.db)
  .await
}

async fn settle(
  state: &AppState,
  row: &Claimed,
  request: Option<Value>,
  result: Result<Receipt, Failure>,
) -> sqlx::Result<()> {
  let mut tx = state.db.begin().await?;
  let (receipt, error) = match &result {
    Ok(receipt) => (receipt, None),
    Err(failure) => (&failure.receipt, Some(failure.message.as_str())),
  };
  sqlx::query!(
    "INSERT INTO notification_attempts (notification_id, attempt, response_status, latency_ms, response_excerpt, error)
     VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
    row.id,
    row.attempts,
    receipt.status.and_then(|s| i16::try_from(s).ok()),
    receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
    receipt.excerpt,
    error,
  )
  .execute(&mut *tx)
  .await?;
  let finished = match result {
    Ok(receipt) => {
      metrics::counter!("ferricheck_notifications_total", "result" => "sent").increment(1);
      sqlx::query!(
        "UPDATE notifications SET status = $2, sent_at = now(), last_error = NULL, attempted_at = now(),
                response_status = $3, latency_ms = $4, response_excerpt = $5, request = coalesce(request, $6)
         WHERE id = $1",
        row.id,
        if receipt.skipped { "not_sent" } else { "sent" },
        receipt.status.and_then(|s| i16::try_from(s).ok()),
        receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
        receipt.excerpt,
        request,
      )
      .execute(&mut *tx)
      .await?;
      if !receipt.skipped {
        recovered(&mut tx, row).await?;
        let urgency = match row.urgency {
          0 => "page",
          1 => "acknowledgement",
          2 => "recovery",
          _ => "event",
        };
        let delay = (chrono::Utc::now() - row.created_at).as_seconds_f64();
        metrics::histogram!("ferricheck_notification_delay_seconds", "urgency" => urgency).record(delay.max(0.0));
      }
      true
    },
    Err(failure) => {
      tracing::warn!(notification = %row.id, error = %failure.message, "delivery failed");
      metrics::counter!("ferricheck_notifications_total", "result" => "failed").increment(1);
      // A heartbeat sent late would vouch for a platform that may have
      // stopped since; the next passing run sends a fresh one.
      let give_up = failure.gone || row.attempts >= MAX_ATTEMPTS || row.event == HEARTBEAT;
      let wait = deliver::backoff(row.attempts, failure.retry_after);
      sqlx::query!(
        r#"UPDATE notifications SET
             status = CASE WHEN $2 THEN 'failed' ELSE 'pending' END,
             last_error = $3,
             next_attempt_at = now() + make_interval(secs => $4),
             attempted_at = now(), response_status = $5, latency_ms = $6, response_excerpt = $7,
             request = coalesce(request, $8)
           WHERE id = $1"#,
        row.id,
        give_up,
        failure.message,
        wait.as_secs_f64(),
        failure.receipt.status.and_then(|s| i16::try_from(s).ok()),
        failure.receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
        failure.receipt.excerpt,
        request,
      )
      .execute(&mut *tx)
      .await?;
      if failure.gone {
        disable_gone(&mut tx, row).await?;
      }
      if give_up {
        gave_up(&mut tx, row, &failure.message).await?;
      }
      give_up
    },
  };
  if finished && let Some(incident) = row.incident_id {
    // The incident's Paging section shows each delivery's outcome.
    let project = sqlx::query_scalar!("SELECT project_id FROM incidents WHERE id = $1", incident)
      .fetch_one(&mut *tx)
      .await?;
    crate::events::publish(
      &mut *tx,
      row.org_id,
      Some(project),
      EventKind::IncidentUpdated,
      json!({ "incidentId": incident }),
    )
    .await?;
  }
  tx.commit().await
}

/// A delivery that arrived ends its channel's failing streak.
async fn recovered(tx: &mut sqlx::Transaction<'_, Postgres>, row: &Claimed) -> sqlx::Result<()> {
  let Some(channel) = row.channel_id else {
    return Ok(());
  };
  let cleared = sqlx::query!(
    "UPDATE alert_channels SET failing_since = NULL WHERE id = $1 AND failing_since IS NOT NULL",
    channel
  )
  .execute(&mut **tx)
  .await?;
  if cleared.rows_affected() > 0 {
    crate::events::publish(
      &mut **tx,
      row.org_id,
      None,
      EventKind::AlertingUpdated,
      json!({ "channelId": channel }),
    )
    .await?;
  }
  Ok(())
}

/// A delivery that gave up starts its channel's failing streak, which
/// admins hear about once, and a page that never arrived goes on the
/// incident's timeline.
async fn gave_up(tx: &mut sqlx::Transaction<'_, Postgres>, row: &Claimed, error: &str) -> sqlx::Result<()> {
  if let (Some(user), Some(incident)) = (row.user_id, row.incident_id) {
    let name = sqlx::query_scalar!("SELECT name FROM users WHERE id = $1", user)
      .fetch_one(&mut **tx)
      .await?;
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, 'page_failed', $2)",
      incident,
      format!(
        "{name} did not get the {} message by {}: {error}",
        row.event,
        row.method.as_deref().unwrap_or("email")
      ),
    )
    .execute(&mut **tx)
    .await?;
  }
  let Some(channel) = row.channel_id else {
    return Ok(());
  };
  let started = sqlx::query!(
    "UPDATE alert_channels SET failing_since = now() WHERE id = $1 AND failing_since IS NULL",
    channel
  )
  .execute(&mut **tx)
  .await?;
  if started.rows_affected() > 0 {
    platform::channel_failing(tx, row.org_id, channel, error)
      .await
      .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    crate::events::publish(
      &mut **tx,
      row.org_id,
      None,
      EventKind::AlertingUpdated,
      json!({ "channelId": channel }),
    )
    .await?;
  }
  if let Some(incident) = row.incident_id {
    let name = sqlx::query_scalar!("SELECT name FROM alert_channels WHERE id = $1", channel)
      .fetch_one(&mut **tx)
      .await?;
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, 'page_failed', $2)",
      incident,
      format!("{name} did not take the {} message: {error}", row.event),
    )
    .execute(&mut **tx)
    .await?;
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
    EventKind::AlertingUpdated,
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

/// Sends the row, returning what was sent (credentials never are) beside
/// the outcome.
async fn send_one(state: &AppState, row: &Claimed) -> (Option<Value>, Result<Receipt, Failure>) {
  if row.event == "otlp.span" {
    return (
      None,
      export_otlp(state, row.org_id, &row.payload, OtlpSignal::Traces).await,
    );
  }
  if row.event == "otlp.metrics" {
    return (
      None,
      export_otlp(state, row.org_id, &row.payload, OtlpSignal::Metrics).await,
    );
  }
  if row.event == HEARTBEAT {
    return (None, ping_operator(state).await);
  }
  let mut request = None;
  let result = deliver_row(state, row, &mut request).await;
  (request, result)
}

fn build_slo_message(
  organization: (String, String),
  project: Option<(String, String)>,
  event: &str,
  created_at: chrono::DateTime<chrono::Utc>,
  payload: &Value,
  link: impl Fn(&str) -> String,
) -> Message {
  let data = payload.get("data").unwrap_or(payload);
  let slo_id = data.get("sloId").and_then(Value::as_str).unwrap_or("unknown");
  let slo_name = data.get("sloName").and_then(Value::as_str).unwrap_or("SLO");
  let target_pct = data.get("targetPct").and_then(Value::as_f64).unwrap_or(99.9);
  let burn_rate = data.get("burnRate").and_then(Value::as_f64).unwrap_or(0.0);
  let budget_remaining = data.get("budgetRemainingPct").and_then(Value::as_f64).unwrap_or(0.0);
  let severity = match data.get("severity").and_then(Value::as_str) {
    Some("page" | "critical") => "critical",
    Some("ticket" | "major") => "major",
    _ => "minor",
  };
  let resolved = channels::is_resolved_event(event);
  let title = if resolved {
    format!("SLO burn rate recovered: {slo_name}")
  } else {
    format!("SLO burn rate alert: {slo_name} ({burn_rate:.1}x burn)")
  };
  let cause = Some(format!(
    "Target {target_pct:.3}%, burn rate {burn_rate:.2}x, error budget remaining {budget_remaining:.1}%"
  ));
  let path = match project.as_ref() {
    Some((_, project_slug)) => format!("/{}/{project_slug}/slos", organization.1),
    None => format!("/{}", organization.1),
  };
  Message {
    event: event.to_owned(),
    incident_id: None,
    title,
    severity: severity.to_owned(),
    check_name: Some(slo_name.to_owned()),
    check_id: None,
    project: project.map(|(name, _)| name),
    organization: organization.0,
    error: None,
    cause,
    opened_at: created_at,
    resolved_at: resolved.then(chrono::Utc::now),
    url: link(&path),
    location: None,
    tunnel: None,
    suite: None,
    dedup_key: Some(format!("slo:{slo_id}")),
    respond_url: None,
  }
}

async fn slo_message(
  state: &AppState,
  org: Uuid,
  event: &str,
  created_at: chrono::DateTime<chrono::Utc>,
  payload: &Value,
) -> anyhow::Result<Message> {
  let organization: (String, String) = sqlx::query_as("SELECT name, slug FROM organizations WHERE id = $1")
    .bind(org)
    .fetch_one(&state.db)
    .await?;
  let data = payload.get("data").unwrap_or(payload);
  let project_id = data
    .get("projectId")
    .and_then(Value::as_str)
    .and_then(|s| Uuid::parse_str(s).ok());
  let project: Option<(String, String)> = match project_id {
    Some(id) => {
      sqlx::query_as("SELECT name, slug FROM projects WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
    },
    None => None,
  };
  Ok(build_slo_message(
    organization,
    project,
    event,
    created_at,
    payload,
    |path| state.config.link(path),
  ))
}

async fn build_row_payload(state: &AppState, row: &Claimed) -> Result<Payload, Failure> {
  Ok(match (row.incident_id, row.event.as_str()) {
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
      | platform::CHANNEL_FAILING
      | platform::SCHEDULE_LEFT
      | platform::PLATFORM_DEGRADED
      | platform::PLATFORM_RECOVERED
      | crate::engine::suites::FAILED
      | crate::engine::suites::RECOVERED,
    ) => Payload::Incident(Box::new(
      platform::message(state, row.org_id, &row.event, row.created_at, row.payload.clone())
        .await
        .map_err(|e| failed(&e))?,
    )),
    (None, "slo.burn_rate.firing" | "slo.burn_rate.resolved") => Payload::Incident(Box::new(
      slo_message(state, row.org_id, &row.event, row.created_at, &row.payload)
        .await
        .map_err(|e| failed(&e))?,
    )),
    (None, "test") => Payload::Incident(Box::new(
      <Message as serde::Deserialize>::deserialize(&row.payload).map_err(|e| failed(&e))?,
    )),
    (None, _) => Payload::Event(row.payload.clone()),
  })
}

async fn deliver_row(state: &AppState, row: &Claimed, request: &mut Option<Value>) -> Result<Receipt, Failure> {
  let config: ChannelConfig = match row.channel_id {
    Some(channel_id) => {
      let channel = sqlx::query!(
        "SELECT config, enabled AND deleted_at IS NULL AS \"enabled!\" FROM alert_channels WHERE id = $1",
        channel_id
      )
      .fetch_optional(&state.db)
      .await
      .map_err(|e| failed(&e))?
      .ok_or_else(|| failed(&"channel deleted"))?;
      if !channel.enabled {
        return Ok(Receipt::skipped("the channel is off"));
      }
      state
        .keys
        .open_json(row.org_id, crate::crypto::Purpose::Channel, &channel.config)
        .await
        .map_err(|e| failed(&e))?
    },
    None => match row.user_id {
      Some(user) => {
        let email = sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
          .fetch_one(&state.db)
          .await
          .map_err(|e| failed(&e))?;
        ChannelConfig::Email { to: vec![email] }
      },
      None => platform::admins(state, row.org_id).await.map_err(|e| failed(&e))?,
    },
  };
  let payload = build_row_payload(state, row).await?;
  let payload = with_respond_link(state, row, &config, payload).await?;
  *request = Some(logged(state, &payload));
  let emailed_instead = match personal(state, row, &payload).await {
    Personal::Done(result) => return result,
    Personal::Email { instead } => instead,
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
  let mut receipt = send_checked(state, &config, &envelope).await?;
  if emailed_instead {
    receipt.excerpt =
      Some("the organization's texts and calls for the month are used up, so this went by email".to_owned());
  }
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

/// How a page to a person goes when not by email.
enum Personal {
  Done(Result<Receipt, Failure>),
  /// By email after all; `instead` of a text or call over the allowance.
  Email {
    instead: bool,
  },
}

async fn personal(state: &AppState, row: &Claimed, payload: &Payload) -> Personal {
  let (Some(user), Payload::Incident(message)) = (row.user_id, payload) else {
    return Personal::Email { instead: false };
  };
  match (row.method.as_deref(), row.incident_id) {
    (Some("push"), _) => Personal::Done(push_person(state, user, message).await),
    (Some(kind @ ("sms" | "voice")), Some(incident)) => {
      let page = phone::Page {
        notification: row.id,
        org: row.org_id,
        incident,
        user,
        kind,
      };
      match phone::page(state, &page, message).await {
        phone::Outcome::Sent(result) => Personal::Done(result),
        phone::Outcome::OverAllowance => Personal::Email { instead: true },
      }
    },
    _ => Personal::Email { instead: false },
  }
}

/// Whom a message's respond link acts as.
enum Responder {
  /// The person a page goes to.
  Person(Uuid),
  /// Nobody: an email to the admins or a chat room, whose readers sign in.
  SignedIn,
}

/// Whether a message carries a respond link, and whom it acts as. Incident
/// tools and webhooks have their own ways, and a resolved incident needs
/// none.
fn responds_as(row: &Claimed, config: &ChannelConfig, message: &Message) -> Option<Responder> {
  if message.resolved_at.is_some()
    || !matches!(
      message.event.as_str(),
      "opened" | "escalated" | "reminder" | "acknowledged"
    )
  {
    return None;
  }
  match (row.channel_id, row.user_id, config) {
    (None, Some(user), _) => Some(Responder::Person(user)),
    (None, None, _)
    | (
      Some(_),
      _,
      ChannelConfig::Email { .. }
      | ChannelConfig::Slack { .. }
      | ChannelConfig::Discord { .. }
      | ChannelConfig::Teams { .. },
    ) => Some(Responder::SignedIn),
    _ => None,
  }
}

async fn with_respond_link(
  state: &AppState,
  row: &Claimed,
  config: &ChannelConfig,
  mut payload: Payload,
) -> Result<Payload, Failure> {
  if let (Payload::Incident(message), Some(incident)) = (&mut payload, row.incident_id)
    && let Some(responder) = responds_as(row, config, message)
  {
    let person = match responder {
      Responder::Person(user) => Some(user),
      Responder::SignedIn => None,
    };
    message.respond_url = Some(
      crate::api::respond::issue(&state.db, state, incident, person)
        .await
        .map_err(|e| failed(&e))?,
    );
  }
  Ok(payload)
}

/// What the delivery log keeps of a message. A respond link is a credential
/// for the person paged, and others read the log, so it keeps only that
/// there was one.
fn logged(state: &AppState, payload: &Payload) -> Value {
  match payload {
    Payload::Incident(message) => {
      let mut kept = (**message).clone();
      if kept.respond_url.is_some() {
        kept.respond_url = Some(state.config.link("/respond/(withheld)"));
      }
      serde_json::to_value(kept).unwrap_or(Value::Null)
    },
    Payload::Event(body) => body.clone(),
  }
}

#[derive(Clone, Copy)]
enum OtlpSignal {
  Traces,
  Metrics,
}

/// Sends a run's span or metrics to the organization's collector as it is
/// configured now; one removed (or metrics export disabled) since the row was
/// queued drops it. A collector that refuses the payload outright is not asked
/// again.
async fn export_otlp(state: &AppState, org: Uuid, body: &Value, signal: OtlpSignal) -> Result<Receipt, Failure> {
  let row = sqlx::query!(
    "SELECT otlp_endpoint, otlp_headers, otlp_export_metrics FROM org_observability WHERE org_id = $1",
    org
  )
  .fetch_optional(&state.db)
  .await
  .map_err(|e| failed(&e))?;
  let Some(row) = row else {
    return Ok(Receipt::skipped("no collector is configured"));
  };
  let Some(endpoint) = row.otlp_endpoint else {
    return Ok(Receipt::skipped("no collector is configured"));
  };
  if matches!(signal, OtlpSignal::Metrics) && !row.otlp_export_metrics {
    return Ok(Receipt::skipped("metrics export is disabled"));
  }
  let headers: std::collections::BTreeMap<String, String> = match row.otlp_headers {
    Some(sealed) => state
      .keys
      .open_json(org, crate::crypto::Purpose::OtlpHeaders, &sealed)
      .await
      .map_err(|e| failed(&e))?,
    None => std::collections::BTreeMap::new(),
  };
  let url = match signal {
    OtlpSignal::Traces => otlp::traces_url(&endpoint),
    OtlpSignal::Metrics => otlp::metrics_url(&endpoint),
  };
  crate::egress::check_url(&url, state.config.allow_private_egress).map_err(|e| failed(&e))?;
  let send_result = match signal {
    OtlpSignal::Traces => otlp::send(&state.egress, &endpoint, &headers, body).await,
    OtlpSignal::Metrics => otlp::send_metrics(&state.egress, &endpoint, &headers, body).await,
  };
  send_result.map(|()| Receipt::default()).map_err(|error| Failure {
    gone: error.downcast_ref::<otlp::Rejected>().is_some(),
    ..failed(&error)
  })
}

/// Fetches `FERRICHECK_OPERATOR_HEARTBEAT_URL`, which a dead-man's switch
/// such as healthchecks.io takes as the platform saying it is alive.
async fn ping_operator(state: &AppState) -> Result<Receipt, Failure> {
  let Some(url) = &state.config.operator_heartbeat_url else {
    return Ok(Receipt::skipped("FERRICHECK_OPERATOR_HEARTBEAT_URL is not set"));
  };
  crate::egress::check_url(url.as_str(), state.config.allow_private_egress).map_err(|e| failed(&e))?;
  let started = std::time::Instant::now();
  let response = state.egress.get(url.clone()).send().await.map_err(|e| failed(&e))?;
  let status = response.status();
  let body = crate::egress::Egress::read_limited_lossy_utf8(response, 16 * 1024)
    .await
    .map_or_default(|(text, _)| text);
  let receipt = Receipt {
    status: Some(status.as_u16()),
    latency_ms: u32::try_from(started.elapsed().as_millis()).ok(),
    excerpt: Some(body.chars().take(200).collect()),
    ..Receipt::default()
  };
  if status.is_success() {
    Ok(receipt)
  } else {
    Err(Failure {
      receipt,
      message: format!("the heartbeat URL answered {status}"),
      gone: false,
      retry_after: None,
    })
  }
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
    respond_url: None,
  })
}

/// Pushes a page to every browser the person turned push on in. It
/// arrived when any took it; a push service that has forgotten a
/// subscription (404 or 410) has it deleted.
async fn push_person(state: &AppState, user: Uuid, message: &Message) -> Result<Receipt, Failure> {
  let subscriptions = sqlx::query!(
    "SELECT id, endpoint, keys FROM push_subscriptions WHERE user_id = $1 ORDER BY created_at",
    user
  )
  .fetch_all(&state.db)
  .await
  .map_err(|e| failed(&e))?;
  if subscriptions.is_empty() {
    return Ok(Receipt::skipped("no browser has push on"));
  }
  let body = serde_json::to_vec(&json!({
    "title": message.title,
    "body": message.project.as_deref().map_or_else(|| message.organization.clone(), |p| format!("{p}, {}", message.organization)),
    "url": message.url,
    "tag": message.incident_id,
    "event": message.event,
    "respond": message.respond_url,
  }))
  .map_err(|e| failed(&e))?;
  let contact = state.config.public_url.to_string();
  let signer = state.push.key(state).await.map_err(|e| failed(&e))?;
  let mut last = Err(failed(&"no push was sent"));
  for subscription in subscriptions {
    let attempt = async {
      crate::egress::check_url(&subscription.endpoint, state.config.allow_private_egress).map_err(|m| failed(&m))?;
      let keys: push::Keys = state
        .crypto
        .open_json(crate::crypto::Purpose::PushSubscription, &subscription.keys)
        .map_err(|e| failed(&e))?;
      let encrypted = push::encrypt(&keys, &body).map_err(|e| failed(&e))?;
      let authorization = push::authorization(signer, &subscription.endpoint, &contact).map_err(|e| failed(&e))?;
      deliver::send(
        state
          .egress
          .post(&subscription.endpoint)
          .header("TTL", "3600")
          .header("Urgency", "high")
          .header("Content-Encoding", "aes128gcm")
          .header("Content-Type", "application/octet-stream")
          .header("Authorization", authorization)
          .body(encrypted),
      )
      .await
    }
    .await;
    match &attempt {
      Ok(_) => {
        let _ = sqlx::query!(
          "UPDATE push_subscriptions SET last_used_at = now() WHERE id = $1",
          subscription.id
        )
        .execute(&state.db)
        .await;
      },
      Err(failure) if matches!(failure.receipt.status, Some(404 | 410)) => {
        let _ = sqlx::query!("DELETE FROM push_subscriptions WHERE id = $1", subscription.id)
          .execute(&state.db)
          .await;
      },
      Err(_) => {},
    }
    if attempt.is_ok() || last.is_err() {
      last = attempt;
    }
  }
  last
}

#[cfg(test)]
mod tests {
  use chrono::Utc;
  use ferricheck_core::Severity;

  use super::*;
  use crate::engine::slos::{SloAlertEvent, SloAlertPayload};

  #[test]
  fn slo_alert_payload_round_trips_through_slo_message() {
    let now = Utc::now();
    let slo_id = Uuid::now_v7();
    let project_id = Uuid::now_v7();
    let firing = SloAlertPayload {
      event: SloAlertEvent::BurnRateFiring,
      slo_id,
      slo_name: "Checkout Availability".to_owned(),
      project_id,
      project: "payments".to_owned(),
      severity: Some(Severity::Critical),
      title: "[CRITICAL] SLO \"Checkout Availability\" burning error budget at 18.5x".to_owned(),
      summary: "Burning fast".to_owned(),
      target_pct: 99.95,
      attainment_pct: 98.1,
      burn_rate: 18.5,
      budget_remaining_pct: 42.3,
      budget_consumed_pct: 57.7,
      window_days: 28,
      exhaustion_eta_minutes: Some(90.0),
      firing_rules: Vec::new(),
      evaluated_at: now,
    };

    let body = firing.notification_body();
    let data = body.get("data").unwrap();
    assert_eq!(data["projectId"].as_str(), Some(project_id.to_string().as_str()));

    let msg = build_slo_message(
      ("Acme".to_owned(), "acme".to_owned()),
      Some(("Payments".to_owned(), "payments".to_owned())),
      firing.event.as_str(),
      now,
      &body,
      |path| format!("https://app.example.com{path}"),
    );
    assert_eq!(msg.dedup_key.as_deref(), Some(format!("slo:{slo_id}").as_str()));
    assert_eq!(msg.check_name.as_deref(), Some("Checkout Availability"));
    assert_eq!(msg.severity, "critical");
    assert_eq!(msg.title, "SLO burn rate alert: Checkout Availability (18.5x burn)");
    assert_eq!(
      msg.cause.as_deref(),
      Some("Target 99.950%, burn rate 18.50x, error budget remaining 42.3%")
    );
    assert_eq!(msg.url, "https://app.example.com/acme/payments/slos");
    assert_eq!(msg.resolved_at, None);

    let resolved = SloAlertPayload {
      event: SloAlertEvent::BurnRateResolved,
      severity: None,
      burn_rate: 0.0,
      ..firing
    };
    let resolved_msg = build_slo_message(
      ("Acme".to_owned(), "acme".to_owned()),
      Some(("Payments".to_owned(), "payments".to_owned())),
      resolved.event.as_str(),
      now,
      &resolved.notification_body(),
      |path| format!("https://app.example.com{path}"),
    );
    assert!(resolved_msg.is_resolved());
    assert!(resolved_msg.resolved_at.is_some());
    assert_eq!(
      resolved_msg.dedup_key.as_deref(),
      Some(format!("slo:{slo_id}").as_str())
    );
    assert_eq!(resolved_msg.url, "https://app.example.com/acme/payments/slos");
  }
}
