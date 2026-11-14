//! Reporting browser time to Stripe as meter events, exactly once.
//!
//! Closing an hour hands billing every browser second on a public location
//! not handed over before (`usage_hourly.reported_ms` marks how far each
//! row got), as one outbox row per organization and hour. Time a long job
//! adds to an hour that already closed is above the mark and goes out with
//! the next hour. Only hours wholly inside a subscription are billable, so
//! nothing accrued before one existed, on the Free plan or on a plan an
//! operator assigned is ever reported.
//!
//! Every replica sends: each claims one row with `FOR UPDATE SKIP LOCKED`,
//! holding a lock on its organization so that two replicas never call
//! Stripe for one customer at once, which Stripe refuses. The event carries
//! an identifier made of the organization and the hour, which Stripe holds
//! unique, so a send whose answer was lost is retried without counting
//! twice. A row is retried with backoff until Stripe takes or refuses it;
//! a refused row stays, marked, for an operator.
//!
//! Stripe publishes limits but no header saying how much of them is left;
//! it answers 429 with `Stripe-Rate-Limited-Reason` and sometimes
//! `Retry-After`. The pace is therefore one row in the database every
//! replica takes its turn from: it halves its rate when Stripe limits any
//! of them, waits as long as Stripe asked, and recovers slowly afterwards.

use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::RngExt as _;
use uuid::Uuid;

use super::catalogue::Meter;
use super::stripe::{Failure, Stripe};
use crate::state::AppState;

/// The fastest the reporters send, all replicas together: 50 a second,
/// where Stripe allows 1,000 meter events a second live and 25 requests a
/// second in a sandbox, which a 429 slows it to.
const FASTEST_MS: i32 = 20;
const SLOWEST_MS: i32 = 10_000;
const BACKOFF_BASE: f64 = 30.0;
const BACKOFF_MAX: f64 = 3600.0;
/// Meter events are refused when older than 35 days; a call that takes
/// longer than this is abandoned and retried.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);

/// Hands billing the browser time on public locations that no close has
/// handed over yet, up to and including `hour`, in the transaction that
/// closes it.
pub async fn enqueue(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, hour: DateTime<Utc>) -> sqlx::Result<u64> {
  let queued = sqlx::query!(
    r#"WITH due AS (
         SELECT u.org_id, u.hour, u.location_id, u.kind, u.browser, u.worker_ms - u.reported_ms AS delta
         FROM usage_hourly u
         WHERE u.hour <= $1 AND u.public AND u.browser <> '' AND u.worker_ms > u.reported_ms
           -- An hour closed again whose report already went: its time waits for the next hour.
           AND NOT EXISTS (SELECT 1 FROM billing_usage_reports r
                           WHERE r.org_id = u.org_id AND r.hour = $1 AND r.status <> 'pending')
         FOR UPDATE OF u
       ),
       marked AS (
         UPDATE usage_hourly u SET reported_ms = u.reported_ms + d.delta
         FROM due d
         WHERE u.org_id = d.org_id AND u.hour = d.hour AND u.location_id = d.location_id AND u.kind = d.kind
           AND u.browser = d.browser
       ),
       billable AS (
         SELECT d.org_id, o.stripe_customer_id AS customer, round(sum(d.delta) / 1000.0)::bigint AS seconds
         FROM due d JOIN organizations o ON o.id = d.org_id
         WHERE o.assigned_plan IS NULL AND o.stripe_customer_id IS NOT NULL
           AND d.hour >= o.billing_usage_from
           AND (o.billing_usage_until IS NULL OR d.hour + interval '1 hour' <= o.billing_usage_until)
         GROUP BY d.org_id, o.stripe_customer_id
       )
       INSERT INTO billing_usage_reports (org_id, hour, seconds, customer)
       SELECT org_id, $1, seconds, customer FROM billable WHERE seconds > 0
       ON CONFLICT (org_id, hour) DO UPDATE SET seconds = billing_usage_reports.seconds + EXCLUDED.seconds"#,
    hour,
  )
  .execute(&mut **tx)
  .await?;
  Ok(queued.rows_affected())
}

pub async fn run_reporter(state: AppState) {
  if !state.billing.configured() {
    return;
  }
  let mut tick = tokio::time::interval(Duration::from_secs(5));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    loop {
      match deliver_next(&state).await {
        Ok(true) => {},
        Ok(false) => break,
        Err(error) => {
          tracing::error!(error = %format!("{error:#}"), "reporting usage to Stripe failed");
          break;
        },
      }
    }
  }
}

/// What a meter event says for one organization's hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeterEvent {
  pub identifier: String,
  pub timestamp: i64,
  pub minutes: String,
}

impl MeterEvent {
  /// The identifier is the organization and the hour, so every attempt to
  /// report that hour is the same event to Stripe. The timestamp is the
  /// hour's last second: an hour that straddles the end of a billing
  /// period belongs to the period it ends in, and can still be sent after
  /// the earlier one's invoice was drawn up. The value is browser minutes,
  /// the unit the price is in, to four decimal places.
  #[must_use]
  pub fn new(org: Uuid, hour: DateTime<Utc>, seconds: i64) -> Self {
    let fraction = (seconds % 60) * 10_000 / 60;
    Self {
      identifier: format!("ferricheck-{}-{}", org.simple(), hour.timestamp()),
      timestamp: hour.timestamp() + 3599,
      minutes: format!("{}.{fraction:04}", seconds / 60),
    }
  }
}

/// Sends the report that has waited longest, if one is due; returns
/// whether it tried one.
pub async fn deliver_next(state: &AppState) -> anyhow::Result<bool> {
  let Some(stripe) = state.billing.stripe() else {
    return Ok(false);
  };
  let due = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM billing_usage_reports WHERE status = 'pending' AND next_attempt_at <= now())
         AS "due!""#
  )
  .fetch_one(&state.db)
  .await?;
  if !due {
    return Ok(false);
  }
  let Some(catalogue) = state.billing.catalogue().await else {
    return Ok(false);
  };
  tokio::time::sleep(take_turn(&state.db).await?).await;
  let mut tx = state.db.begin().await?;
  let Some(row) = sqlx::query!(
    "SELECT org_id, hour, seconds, customer, attempts, key_generation FROM billing_usage_reports
     WHERE status = 'pending' AND next_attempt_at <= now()
       AND pg_try_advisory_xact_lock(hashtextextended('billing-report:' || org_id::text, 0))
     ORDER BY next_attempt_at
     LIMIT 1
     FOR UPDATE SKIP LOCKED"
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(false);
  };
  let event = MeterEvent::new(row.org_id, row.hour, row.seconds);
  let outcome = send(
    stripe,
    &catalogue.meter,
    &event,
    &row.customer,
    row.attempts,
    row.key_generation,
  )
  .await;
  metrics::counter!("ferricheck_billing_reports_total", "outcome" => outcome.name()).increment(1);
  match outcome {
    Outcome::Sent => {
      sqlx::query!(
        "UPDATE billing_usage_reports SET status = 'sent', sent_at = now(), last_error = NULL
         WHERE org_id = $1 AND hour = $2",
        row.org_id,
        row.hour,
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
      speed_up(&state.db).await?;
    },
    Outcome::Limited { reason, retry_after } => {
      sqlx::query!(
        "UPDATE billing_usage_reports SET last_error = $3 WHERE org_id = $1 AND hour = $2",
        row.org_id,
        row.hour,
        format!("Stripe limited the request: {reason}"),
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
      slow_down(&state.db, &reason, retry_after).await?;
    },
    Outcome::Retry { message, replayed } => {
      let wait = (BACKOFF_BASE * 2f64.powi(row.attempts.min(10))).min(BACKOFF_MAX) * rand::rng().random_range(0.8..1.2);
      sqlx::query!(
        "UPDATE billing_usage_reports
         SET attempts = attempts + 1, next_attempt_at = now() + make_interval(secs => $3), last_error = $4,
             key_generation = key_generation + $5
         WHERE org_id = $1 AND hour = $2",
        row.org_id,
        row.hour,
        wait,
        message,
        i32::from(replayed),
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
    },
    Outcome::Rejected { status, message } => {
      tracing::error!(org = %row.org_id, hour = %row.hour, status, message, "Stripe refused a usage report");
      sqlx::query!(
        "UPDATE billing_usage_reports SET status = 'rejected', attempts = attempts + 1, last_error = $3
         WHERE org_id = $1 AND hour = $2",
        row.org_id,
        row.hour,
        message,
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
    },
  }
  Ok(true)
}

/// What became of one attempt to send a report.
enum Outcome {
  Sent,
  Limited {
    reason: String,
    retry_after: Option<Duration>,
  },
  Retry {
    message: String,
    replayed: bool,
  },
  Rejected {
    status: u16,
    message: String,
  },
}

impl Outcome {
  const fn name(&self) -> &'static str {
    match self {
      Self::Sent => "sent",
      Self::Limited { .. } => "limited",
      Self::Retry { .. } => "retried",
      Self::Rejected { .. } => "rejected",
    }
  }
}

async fn send(
  stripe: &Stripe,
  meter: &Meter,
  event: &MeterEvent,
  customer: &str,
  attempts: i32,
  key_generation: i32,
) -> Outcome {
  let customer_field = format!("payload[{}]", meter.customer_key);
  let value_field = format!("payload[{}]", meter.value_key);
  let form = [
    ("event_name", meter.event_name.clone()),
    ("identifier", event.identifier.clone()),
    ("timestamp", event.timestamp.to_string()),
    (customer_field.as_str(), customer.to_owned()),
    (value_field.as_str(), event.minutes.clone()),
  ];
  // Stripe answers a key it has seen with what it answered then, a 500
  // included, so once it has replayed a failure the key moves on and the
  // event's identifier alone keeps the retry from counting twice.
  let key = match key_generation {
    0 => event.identifier.clone(),
    generation => format!("{}-{generation}", event.identifier),
  };
  match tokio::time::timeout(SEND_TIMEOUT, stripe.post("billing/meter_events", &form, Some(&key))).await {
    Ok(Ok(_)) => Outcome::Sent,
    Ok(Err(Failure::Refused { code, message, .. })) if attempts > 0 && duplicate(code.as_deref(), &message) => {
      Outcome::Sent
    },
    Ok(Err(Failure::Refused { status, message, .. })) => Outcome::Rejected { status, message },
    Ok(Err(Failure::Limited { reason, retry_after })) => Outcome::Limited {
      reason: reason.unwrap_or_else(|| "lock-timeout".to_owned()),
      retry_after,
    },
    Ok(Err(Failure::Transient { message, replayed })) => Outcome::Retry { message, replayed },
    Err(_) => Outcome::Retry {
      message: "Stripe did not answer in time".to_owned(),
      replayed: false,
    },
  }
}

/// Stripe refusing an identifier because it already has the event: an
/// earlier attempt landed and its answer was lost.
fn duplicate(code: Option<&str>, message: &str) -> bool {
  code.is_some_and(|code| code.contains("already_exists") || code.contains("duplicate"))
    || (message.contains("identifier") && message.contains("already"))
}

/// Takes the next turn at the shared pace; returns how long to wait for it.
async fn take_turn(db: &sqlx::PgPool) -> sqlx::Result<Duration> {
  let wait = sqlx::query_scalar!(
    r#"UPDATE billing_pacing
       SET next_send_at = greatest(next_send_at, now()) + make_interval(secs => interval_ms / 1000.0)
       RETURNING greatest(extract(epoch FROM next_send_at - now()) - interval_ms / 1000.0, 0)::float8 AS "wait!""#
  )
  .fetch_one(db)
  .await?;
  Ok(Duration::from_secs_f64(wait))
}

/// Stripe limited a request: every replica sends half as fast, and none
/// before the time Stripe asked for.
async fn slow_down(db: &sqlx::PgPool, reason: &str, retry_after: Option<Duration>) -> sqlx::Result<()> {
  tracing::warn!(reason, ?retry_after, "Stripe is limiting usage reports; slowing down");
  sqlx::query!(
    "UPDATE billing_pacing
     SET interval_ms = least(interval_ms * 2, $1),
         next_send_at = greatest(next_send_at, now() + make_interval(secs => $2)),
         limited_at = now(), limited_reason = $3",
    SLOWEST_MS,
    retry_after.map_or(0.0, |wait| wait.as_secs_f64()),
    reason,
  )
  .execute(db)
  .await?;
  Ok(())
}

async fn speed_up(db: &sqlx::PgPool) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE billing_pacing SET interval_ms = greatest($1, interval_ms - greatest(interval_ms / 20, 1))
     WHERE interval_ms > $1",
    FASTEST_MS,
  )
  .execute(db)
  .await?;
  Ok(())
}

/// What operators watch: reports not yet delivered, how long the oldest
/// has waited, and reports Stripe refused.
#[derive(Debug, Clone, Default)]
pub struct Backlog {
  pub pending: i64,
  pub oldest_seconds: f64,
  pub rejected: i64,
  pub last_error: Option<String>,
}

pub async fn backlog(db: &sqlx::PgPool) -> sqlx::Result<Backlog> {
  let row = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE status = 'pending') AS "pending!",
              coalesce(extract(epoch FROM now() - min(created_at) FILTER (WHERE status = 'pending')), 0)::float8
                AS "oldest!",
              count(*) FILTER (WHERE status = 'rejected') AS "rejected!",
              (array_agg(last_error ORDER BY hour DESC) FILTER (WHERE last_error IS NOT NULL))[1] AS last_error
       FROM billing_usage_reports WHERE status <> 'sent'"#
  )
  .fetch_one(db)
  .await?;
  Ok(Backlog {
    pending: row.pending,
    oldest_seconds: row.oldest.max(0.0),
    rejected: row.rejected,
    last_error: row.last_error,
  })
}

#[cfg(test)]
mod tests {
  use chrono::TimeZone as _;

  use super::*;

  #[test]
  fn an_hour_is_one_event_whoever_sends_it() {
    let org = Uuid::from_u128(7);
    let hour = Utc.with_ymd_and_hms(2026, 11, 14, 9, 0, 0).unwrap();
    let event = MeterEvent::new(org, hour, 754);
    assert_eq!(event, MeterEvent::new(org, hour, 754));
    assert_eq!(
      event.identifier,
      format!("ferricheck-00000000000000000000000000000007-{}", hour.timestamp())
    );
    assert!(event.identifier.len() <= 100, "Stripe's limit");
    assert_eq!(event.timestamp, hour.timestamp() + 3599);
    assert_eq!(event.minutes, "12.5666");
    assert_eq!(MeterEvent::new(org, hour, 3600).minutes, "60.0000");
    assert_eq!(MeterEvent::new(org, hour, 1).minutes, "0.0166");
  }

  #[test]
  fn a_refusal_for_an_identifier_stripe_has_is_a_delivery() {
    assert!(duplicate(Some("resource_already_exists"), ""));
    assert!(duplicate(
      None,
      "A meter event with identifier ferricheck-1 already exists"
    ));
    assert!(!duplicate(Some("resource_missing"), "No such customer"));
  }
}
