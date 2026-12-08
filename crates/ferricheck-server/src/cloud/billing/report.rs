//! Reporting usage to Stripe as meter events, exactly once: browser time on
//! the browser meter and the agent's model cost past its credit on the
//! agent's.
//!
//! Closing an hour hands billing every browser second on a public location
//! not handed over before (`usage_hourly.reported_ms` marks how far each
//! row got), and every model call whose cost fell past the agent's credit
//! (`ai_calls.overage_reported`), as one outbox row per organization, hour
//! and meter. Time a long job
//! adds to an hour that already closed is above the mark and goes out with
//! the next hour. Only hours wholly inside a subscription and after its
//! trial are billable, so nothing accrued before one existed, during a
//! trial, on the Free plan or on a plan an operator assigned is ever
//! reported.
//!
//! Every replica sends: each claims one row with `FOR UPDATE SKIP LOCKED`,
//! holding a lock on its organization so that two replicas never call
//! Stripe for one customer at once, which Stripe refuses. The event carries
//! an identifier made of the organization and the hour, which Stripe holds
//! unique for at least a day, so a send whose answer was lost does not
//! count twice when it is sent again. Only a 2xx answer is a delivery. What
//! Stripe answers to an identifier it already has is not documented, so
//! nothing here depends on recognizing it: before a row is sent a second
//! time, Stripe's own summary of that customer's hour is read, and a row
//! whose minutes are already there is delivered without another send. A
//! row is retried with backoff until Stripe takes or refuses it; a refused
//! row stays, marked, for an operator.
//!
//! Deleting an organization cancels its subscription through the same
//! loop (`billing_cancellations`), after the reports of its closed hours
//! have gone, so the final invoice Stripe draws up carries them.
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

use super::catalogue::{Catalogue, Meter};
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
/// Attempts after which a row Stripe keeps refusing, and whose minutes its
/// summary still lacks, is given up on. With the backoff that is about six
/// hours, inside the day Stripe holds an identifier unique for.
const UNCERTAIN_ATTEMPTS: i32 = 12;
/// How long a deleted organization's subscription waits for its last
/// reports before it is cancelled regardless.
const CANCEL_WAIT_SECONDS: f64 = 6.0 * 3600.0;

/// Hands billing the browser time on public locations that no close has
/// handed over yet, up to and including `hour`, in the transaction that
/// closes it. With `org`, only that organization's, as when it is deleted.
pub async fn enqueue(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  hour: DateTime<Utc>,
  org: Option<Uuid>,
) -> sqlx::Result<u64> {
  let queued = sqlx::query!(
    r#"WITH due AS (
         SELECT u.org_id, u.hour, u.location_id, u.kind, u.browser, u.worker_ms - u.reported_ms AS delta
         FROM usage_hourly u
         WHERE u.hour <= $1 AND u.public AND u.browser <> '' AND u.worker_ms > u.reported_ms
           AND ($2::uuid IS NULL OR u.org_id = $2)
           -- An hour closed again whose report already went: its time waits for the next hour.
           AND NOT EXISTS (SELECT 1 FROM billing_usage_reports r
                           WHERE r.org_id = u.org_id AND r.hour = $1 AND r.meter = 'browser' AND r.status <> 'pending')
         FOR UPDATE OF u
       ),
       marked AS (
         UPDATE usage_hourly u SET reported_ms = u.reported_ms + d.delta
         FROM due d
         WHERE u.org_id = d.org_id AND u.hour = d.hour AND u.location_id = d.location_id AND u.kind = d.kind
           AND u.browser = d.browser
       ),
       billable AS (
         SELECT d.org_id, b.stripe_customer_id AS customer, round(sum(d.delta) / 1000.0)::bigint AS seconds
         FROM due d JOIN organization_billing b ON b.org_id = d.org_id
         WHERE b.assigned_plan IS NULL AND b.stripe_customer_id IS NOT NULL
           AND d.hour >= b.billing_billable_from
           AND (b.billing_usage_until IS NULL OR d.hour + interval '1 hour' <= b.billing_usage_until)
         GROUP BY d.org_id, b.stripe_customer_id
       )
       INSERT INTO billing_usage_reports (org_id, hour, meter, seconds, customer)
       SELECT org_id, $1, 'browser', seconds, customer FROM billable WHERE seconds > 0
       ON CONFLICT (org_id, hour, meter) DO UPDATE SET seconds = billing_usage_reports.seconds + EXCLUDED.seconds"#,
    hour,
    org,
  )
  .execute(&mut **tx)
  .await?;
  let agent = enqueue_agent(tx, hour, org).await?;
  Ok(queued.rows_affected() + agent)
}

/// Hands billing the model calls made before the end of `hour` whose cost
/// fell past the agent's credit and that no close has handed over yet.
async fn enqueue_agent(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  hour: DateTime<Utc>,
  org: Option<Uuid>,
) -> sqlx::Result<u64> {
  let queued = sqlx::query!(
    r#"WITH due AS (
         SELECT a.id, a.org_id, a.overage_micros
         FROM ai_calls a
         WHERE a.overage_micros > 0 AND NOT a.overage_reported AND a.at < $1::timestamptz + interval '1 hour'
           AND ($2::uuid IS NULL OR a.org_id = $2)
           -- As for browser time: an hour whose report already went leaves these for the next.
           AND NOT EXISTS (SELECT 1 FROM billing_usage_reports r
                           WHERE r.org_id = a.org_id AND r.hour = $1 AND r.meter = 'agent' AND r.status <> 'pending')
         FOR UPDATE OF a
       ),
       marked AS (
         UPDATE ai_calls a SET overage_reported = true FROM due d WHERE a.id = d.id
       ),
       billable AS (
         SELECT d.org_id, b.stripe_customer_id AS customer, sum(d.overage_micros)::bigint AS micros
         FROM due d JOIN organization_billing b ON b.org_id = d.org_id
         WHERE b.assigned_plan IS NULL AND b.stripe_customer_id IS NOT NULL
         GROUP BY d.org_id, b.stripe_customer_id
       )
       INSERT INTO billing_usage_reports (org_id, hour, meter, micros, customer)
       SELECT org_id, $1, 'agent', micros, customer FROM billable WHERE micros > 0
       ON CONFLICT (org_id, hour, meter) DO UPDATE SET micros = billing_usage_reports.micros + EXCLUDED.micros"#,
    hour,
    org,
  )
  .execute(&mut **tx)
  .await?;
  Ok(queued.rows_affected())
}

/// Ends a deleted organization's subscription, in the transaction that
/// deletes it: its jobs not yet counted are counted, its browser time up to
/// the last full hour is handed to billing, the subscription is queued for cancelling in Stripe, and the
/// organization stops being a subscriber. Returns the subscription, if it
/// had one.
pub async fn end_subscription(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
) -> sqlx::Result<Option<String>> {
  let Some(subscription) = sqlx::query_scalar!(
    "SELECT stripe_subscription_id FROM organization_billing WHERE org_id = $1 FOR UPDATE",
    org
  )
  .fetch_optional(&mut **tx)
  .await?
  .flatten() else {
    return Ok(None);
  };
  let last_full_hour = sqlx::query_scalar!(r#"SELECT date_trunc('hour', now()) - interval '1 hour' AS "hour!""#)
    .fetch_one(&mut **tx)
    .await?;
  crate::engine::metering::accrue_org(tx, org).await?;
  enqueue(tx, last_full_hour, Some(org)).await?;
  // The agent's calls up to now go too: none comes after the organization.
  enqueue_agent(tx, last_full_hour + chrono::Duration::hours(1), Some(org)).await?;
  sqlx::query!(
    "INSERT INTO billing_cancellations (subscription, org_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    subscription,
    org,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE organization_billing SET billing_plan = NULL, stripe_subscription_id = NULL, billing_status = 'canceled',
       billing_period_start = NULL, billing_period_end = NULL, billing_trial_end = NULL, billing_cancel_at = NULL,
       billing_past_due_since = NULL, billing_usage_until = coalesce(billing_usage_until, now())
     WHERE org_id = $1",
    org,
  )
  .execute(&mut **tx)
  .await?;
  Ok(Some(subscription))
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
    loop {
      match cancel_next(&state).await {
        Ok(true) => {},
        Ok(false) => break,
        Err(error) => {
          tracing::error!(error = %format!("{error:#}"), "cancelling a deleted organization's subscription failed");
          break;
        },
      }
    }
  }
}

/// Puts off every due cancellation still waiting on its organization's
/// reports.
async fn put_off_waiting(state: &AppState) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE billing_cancellations c SET next_attempt_at = now() + interval '15 seconds'
     WHERE c.status = 'pending' AND c.next_attempt_at <= now()
       AND c.requested_at > now() - make_interval(secs => $1)
       AND EXISTS (SELECT 1 FROM billing_usage_reports r WHERE r.org_id = c.org_id AND r.status = 'pending')",
    CANCEL_WAIT_SECONDS,
  )
  .execute(&state.db)
  .await?;
  Ok(())
}

/// Cancels the subscription of a deleted organization that has waited
/// longest, if one is due; returns whether it tried one. It waits for the
/// organization's reports to go first, since the final invoice Stripe
/// draws up on cancelling carries only usage it has by then. Those still
/// waiting are put off first, so one waiting holds up none behind it.
pub async fn cancel_next(state: &AppState) -> anyhow::Result<bool> {
  let Some(stripe) = state.billing.stripe() else {
    return Ok(false);
  };
  put_off_waiting(state).await?;
  let mut tx = state.db.begin().await?;
  let Some(row) = sqlx::query!(
    r#"SELECT c.subscription, c.org_id, c.attempts,
              c.requested_at > now() - make_interval(secs => $1)
                AND EXISTS (SELECT 1 FROM billing_usage_reports r WHERE r.org_id = c.org_id AND r.status = 'pending')
                AS "waiting!"
       FROM billing_cancellations c
       WHERE c.status = 'pending' AND c.next_attempt_at <= now()
       ORDER BY c.next_attempt_at
       LIMIT 1
       FOR UPDATE OF c SKIP LOCKED"#,
    CANCEL_WAIT_SECONDS,
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(false);
  };
  if row.waiting {
    sqlx::query!(
      "UPDATE billing_cancellations SET next_attempt_at = now() + interval '15 seconds' WHERE subscription = $1",
      row.subscription
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    return Ok(false);
  }
  let cancelled = tokio::time::timeout(
    SEND_TIMEOUT,
    stripe.delete(&format!("subscriptions/{}?invoice_now=true", row.subscription)),
  )
  .await
  .unwrap_or_else(|_| {
    Err(Failure::Transient {
      message: "Stripe did not answer in time".to_owned(),
      replayed: false,
    })
  });
  let failure = match cancelled {
    // A subscription Stripe no longer has is cancelled already.
    Ok(_) | Err(Failure::Refused { status: 404, .. }) => None,
    Err(failure) => Some(failure),
  };
  match failure {
    None => {
      sqlx::query!(
        "UPDATE billing_cancellations SET status = 'done', done_at = now(), last_error = NULL WHERE subscription = $1",
        row.subscription
      )
      .execute(&mut *tx)
      .await?;
      // Recorded while the organization's rows are still there to hold it.
      sqlx::query!(
        "INSERT INTO audit_log (org_id, action, target, data)
         SELECT o.id, 'billing.subscription_cancelled', $2, jsonb_build_object('reason', 'organization deleted')
         FROM organizations o WHERE o.id = $1",
        row.org_id,
        row.subscription,
      )
      .execute(&mut *tx)
      .await?;
      tracing::info!(org = %row.org_id, subscription = row.subscription, "cancelled a deleted organization's subscription");
    },
    Some(Failure::Refused { status, message, .. }) => {
      tracing::error!(org = %row.org_id, subscription = row.subscription, status, message, "Stripe refused to cancel a subscription");
      sqlx::query!(
        "UPDATE billing_cancellations SET status = 'rejected', attempts = attempts + 1, last_error = $2
         WHERE subscription = $1",
        row.subscription,
        message,
      )
      .execute(&mut *tx)
      .await?;
    },
    Some(failure) => {
      let wait = (BACKOFF_BASE * 2f64.powi(row.attempts.min(10))).min(BACKOFF_MAX) * rand::rng().random_range(0.8..1.2);
      sqlx::query!(
        "UPDATE billing_cancellations
         SET attempts = attempts + 1, next_attempt_at = now() + make_interval(secs => $2), last_error = $3
         WHERE subscription = $1",
        row.subscription,
        wait,
        failure.to_string(),
      )
      .execute(&mut *tx)
      .await?;
    },
  }
  tx.commit().await?;
  Ok(true)
}

/// What a meter event says for one organization's hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeterEvent {
  pub identifier: String,
  pub timestamp: i64,
  pub value: String,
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
      value: format!("{}.{fraction:04}", seconds / 60),
    }
  }

  /// The agent's hour, alike but for its own identifier, in cents of
  /// model cost to four decimal places: a millionth of a dollar is a
  /// ten-thousandth of a cent, so nothing is rounded away.
  #[must_use]
  pub fn agent(org: Uuid, hour: DateTime<Utc>, micros: i64) -> Self {
    Self {
      identifier: format!("ferricheck-agent-{}-{}", org.simple(), hour.timestamp()),
      timestamp: hour.timestamp() + 3599,
      value: format!("{}.{:04}", micros / 10_000, micros % 10_000),
    }
  }
}

/// The meter a report row goes to and the event it is.
fn event_of(
  catalogue: &Catalogue,
  meter: &str,
  org: Uuid,
  hour: DateTime<Utc>,
  seconds: i64,
  micros: i64,
) -> Option<(Meter, MeterEvent)> {
  match meter {
    "agent" => catalogue
      .agent
      .as_ref()
      .map(|agent| (agent.meter.clone(), MeterEvent::agent(org, hour, micros))),
    _ => Some((catalogue.meter.clone(), MeterEvent::new(org, hour, seconds))),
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
    "SELECT org_id, hour, meter, seconds, micros, customer, attempts, key_generation FROM billing_usage_reports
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
  let outcome = match event_of(&catalogue, &row.meter, row.org_id, row.hour, row.seconds, row.micros) {
    Some((meter, event)) => send(stripe, &meter, &event, &row.customer, row.attempts, row.key_generation).await,
    None => Outcome::agent_unpriced(),
  };
  metrics::counter!("ferricheck_billing_reports_total", "outcome" => outcome.name()).increment(1);
  match outcome {
    Outcome::Sent => {
      sqlx::query!(
        "UPDATE billing_usage_reports SET status = 'sent', sent_at = now(), last_error = NULL
         WHERE org_id = $1 AND hour = $2 AND meter = $3",
        row.org_id,
        row.hour,
        row.meter,
      )
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
      speed_up(&state.db).await?;
    },
    Outcome::Limited { reason, retry_after } => {
      sqlx::query!(
        "UPDATE billing_usage_reports SET last_error = $4 WHERE org_id = $1 AND hour = $2 AND meter = $3",
        row.org_id,
        row.hour,
        row.meter,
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
         SET attempts = attempts + 1, next_attempt_at = now() + make_interval(secs => $4), last_error = $5,
             key_generation = key_generation + $6
         WHERE org_id = $1 AND hour = $2 AND meter = $3",
        row.org_id,
        row.hour,
        row.meter,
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
        "UPDATE billing_usage_reports SET status = 'rejected', attempts = attempts + 1, last_error = $4
         WHERE org_id = $1 AND hour = $2 AND meter = $3",
        row.org_id,
        row.hour,
        row.meter,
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
  /// The agent's price was taken out of the configuration: its rows wait
  /// for it, and an operator sees why.
  fn agent_unpriced() -> Self {
    Self::Retry {
      message: "the agent's usage price is not configured (STRIPE_AGENT_PRICE)".to_owned(),
      replayed: false,
    }
  }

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
  let limited = |reason: Option<String>, retry_after| Outcome::Limited {
    reason: reason.unwrap_or_else(|| "lock-timeout".to_owned()),
    retry_after,
  };
  // An earlier attempt may have landed with its answer lost. Stripe's
  // summary of the hour says so, whatever it would answer to the
  // identifier sent again.
  if attempts > 0 {
    match landed(stripe, meter, event, customer).await {
      Ok(true) => return Outcome::Sent,
      Ok(false) => {},
      Err(Failure::Limited { reason, retry_after }) => return limited(reason, retry_after),
      Err(failure) => {
        return Outcome::Retry {
          message: failure.to_string(),
          replayed: false,
        };
      },
    }
  }
  let customer_field = format!("payload[{}]", meter.customer_key);
  let value_field = format!("payload[{}]", meter.value_key);
  let form = [
    ("event_name", meter.event_name.clone()),
    ("identifier", event.identifier.clone()),
    ("timestamp", event.timestamp.to_string()),
    (customer_field.as_str(), customer.to_owned()),
    (value_field.as_str(), event.value.clone()),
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
    // Refused after an attempt whose outcome is unknown: the refusal may
    // be for the identifier Stripe already holds, and its summary, which
    // lags, will show the minutes. Until it does or the attempts run out,
    // this is not a rejection.
    Ok(Err(Failure::Refused { message, .. })) if (1..UNCERTAIN_ATTEMPTS).contains(&attempts) => Outcome::Retry {
      message: format!("{message} (after an attempt whose answer was lost; waiting for Stripe's summary of the hour)"),
      replayed: false,
    },
    Ok(Err(Failure::Refused { status, message, .. })) => Outcome::Rejected { status, message },
    Ok(Err(Failure::Limited { reason, retry_after })) => limited(reason, retry_after),
    Ok(Err(Failure::Transient { message, replayed })) => Outcome::Retry { message, replayed },
    Err(_) => Outcome::Retry {
      message: "Stripe did not answer in time".to_owned(),
      replayed: false,
    },
  }
}

/// Whether Stripe's summary of the event's hour for the customer already
/// holds its value. Each hour of a customer is one event on each meter, so
/// the hour's sum is that event's value or nothing.
async fn landed(stripe: &Stripe, meter: &Meter, event: &MeterEvent, customer: &str) -> Result<bool, Failure> {
  let hour = event.timestamp - 3599;
  let summaries = stripe
    .get(&format!(
      "billing/meters/{}/event_summaries?customer={customer}&start_time={hour}&end_time={}&value_grouping_window=hour",
      meter.id,
      hour + 3600,
    ))
    .await?;
  let sent: f64 = event.value.parse().unwrap_or(f64::INFINITY);
  Ok(summaries["data"].as_array().is_some_and(|hours| {
    hours.iter().any(|summary| {
      summary["aggregated_value"]
        .as_f64()
        .is_some_and(|value| value + 0.0001 >= sent)
    })
  }))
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
/// has waited, reports Stripe refused, and the same for the subscriptions
/// of deleted organizations still to cancel.
#[derive(Debug, Clone, Default)]
pub struct Backlog {
  pub pending: i64,
  pub oldest_seconds: f64,
  pub rejected: i64,
  pub last_error: Option<String>,
  pub cancellations_pending: i64,
  pub cancellations_oldest_seconds: f64,
  pub cancellations_rejected: i64,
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
  let cancellations = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE status = 'pending') AS "pending!",
              coalesce(extract(epoch FROM now() - min(requested_at) FILTER (WHERE status = 'pending')), 0)::float8
                AS "oldest!",
              count(*) FILTER (WHERE status = 'rejected') AS "rejected!"
       FROM billing_cancellations WHERE status <> 'done'"#
  )
  .fetch_one(db)
  .await?;
  Ok(Backlog {
    pending: row.pending,
    oldest_seconds: row.oldest.max(0.0),
    rejected: row.rejected,
    last_error: row.last_error,
    cancellations_pending: cancellations.pending,
    cancellations_oldest_seconds: cancellations.oldest.max(0.0),
    cancellations_rejected: cancellations.rejected,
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
    assert_eq!(event.value, "12.5666");
    assert_eq!(MeterEvent::new(org, hour, 3600).value, "60.0000");
    assert_eq!(MeterEvent::new(org, hour, 1).value, "0.0166");
  }

  #[test]
  fn the_agent_s_hour_is_its_own_event_in_cents() {
    let org = Uuid::from_u128(7);
    let hour = Utc.with_ymd_and_hms(2026, 11, 14, 9, 0, 0).unwrap();
    let event = MeterEvent::agent(org, hour, 1_234_567);
    assert_ne!(event.identifier, MeterEvent::new(org, hour, 60).identifier);
    assert!(event.identifier.len() <= 100, "Stripe's limit");
    assert_eq!(event.timestamp, hour.timestamp() + 3599);
    assert_eq!(event.value, "123.4567", "1.234567 dollars is 123.4567 cents");
    assert_eq!(MeterEvent::agent(org, hour, 7).value, "0.0007");
  }
}
