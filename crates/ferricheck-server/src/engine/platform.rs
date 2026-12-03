//! ferricheck watching itself. Every replica says what it runs every 30
//! seconds (`replicas`); one replica at a time, whichever claims the
//! conditions, reads the platform's health from the database and, when a
//! condition has held long enough, alerts the operator's organization
//! (`FERRICHECK_OPERATOR_ORG`) through its infrastructure routes, and again
//! when it clears. `/metrics` exports the same readings from any replica.

use std::fmt::Write as _;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::notify::platform::{self, PLATFORM_DEGRADED, PLATFORM_RECOVERED, PlatformAlert, Subject};
use crate::state::AppState;

const EVERY: Duration = Duration::from_secs(30);
/// A replica that has not said anything for this long is gone.
const LIVE_SECONDS: f64 = 120.0;

/// What the platform alerts on, how long it must hold first, and how bad
/// it is when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
  SchedulerBehind,
  QueueGrowing,
  PoolWithoutRunners,
  DeliveriesFailing,
  MailStuck,
  ResealStuck,
  DatabaseConnections,
  ReplicasDisagree,
  UsageReportsStuck,
}

impl Condition {
  pub const ALL: [Self; 9] = [
    Self::SchedulerBehind,
    Self::QueueGrowing,
    Self::PoolWithoutRunners,
    Self::DeliveriesFailing,
    Self::MailStuck,
    Self::ResealStuck,
    Self::DatabaseConnections,
    Self::ReplicasDisagree,
    Self::UsageReportsStuck,
  ];

  #[must_use]
  pub const fn name(self) -> &'static str {
    match self {
      Self::SchedulerBehind => "scheduler_behind",
      Self::QueueGrowing => "queue_growing",
      Self::PoolWithoutRunners => "pool_without_runners",
      Self::DeliveriesFailing => "deliveries_failing",
      Self::MailStuck => "mail_stuck",
      Self::ResealStuck => "reseal_stuck",
      Self::DatabaseConnections => "database_connections",
      Self::ReplicasDisagree => "replicas_disagree",
      Self::UsageReportsStuck => "usage_reports_stuck",
    }
  }

  fn named(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|condition| condition.name() == name)
  }

  /// How long a reading must stay bad before it alerts, so a burst or a
  /// rolling deploy does not page anyone.
  const fn hold(self) -> chrono::TimeDelta {
    match self {
      Self::SchedulerBehind => chrono::TimeDelta::minutes(2),
      Self::QueueGrowing
      | Self::PoolWithoutRunners
      | Self::DeliveriesFailing
      | Self::MailStuck
      | Self::UsageReportsStuck
      | Self::DatabaseConnections => chrono::TimeDelta::minutes(5),
      // Judged over its own window of no progress.
      Self::ResealStuck => chrono::TimeDelta::zero(),
      Self::ReplicasDisagree => chrono::TimeDelta::minutes(10),
    }
  }
}

/// The scheduler is behind once a due schedule has waited this long.
const SCHEDULER_LAG: f64 = 60.0;
/// Work runners can take that has waited this long means too few of them.
const QUEUE_WAIT: f64 = 300.0;
const DELIVERIES_FAILED: i64 = 5;
/// Sign-up, invitation and reset emails retry for minutes on their own;
/// one still unsent after this has met more than a blip.
const MAIL_WAIT: f64 = 600.0;
/// Rewrapping that has moved nothing for this long is stuck.
const RESEAL_STALL: chrono::TimeDelta = chrono::TimeDelta::minutes(10);
const CONNECTIONS_PERCENT: i64 = 80;
/// A usage report is sent within seconds of its hour closing, and Stripe
/// draws up an invoice an hour after its period ends unless the account
/// allows longer; one waiting this long is at risk of missing it.
const USAGE_REPORT_WAIT: f64 = 1800.0;
/// A deleted organization's subscription is cancelled once its last
/// reports are out, or after six hours whatever they did; one still
/// waiting after this has met a failing Stripe.
const CANCELLATION_WAIT: f64 = 7.0 * 3600.0;
const CLOCK_SKEW_MS: i32 = 2000;

/// What the database says about the platform's health, read at once.
#[derive(Debug, Clone, Default)]
pub struct Measurements {
  /// How long the most overdue schedule has been due.
  pub scheduler_lag_seconds: f64,
  /// How long the oldest due job a runner could take, under its
  /// location's cap, has waited, and how many such jobs wait.
  pub queue_oldest_seconds: f64,
  pub queue_waiting: i64,
  /// Public pools with work and no runner online.
  pub pools_without_runners: Vec<String>,
  /// Alert deliveries of the last 15 minutes.
  pub deliveries_sent: i64,
  pub deliveries_failed: i64,
  /// Emails queued and not yet sent, and how long the oldest has waited.
  pub mail_pending: i64,
  pub mail_oldest_seconds: f64,
  /// Data keys, TOTP secrets and push keys under an earlier operator key,
  /// and values on a retired data key.
  pub reseal_pending: i64,
  pub database_connections: i64,
  pub database_max_connections: i64,
  pub replicas: Vec<Replica>,
  /// Hours of browser time not yet delivered to Stripe, or refused by it.
  pub usage_reports: crate::billing::report::Backlog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replica {
  pub id: Uuid,
  pub version: String,
  pub operator_key: String,
  pub internal_url: Option<String>,
  pub clock_skew_ms: i32,
  pub runs_jobs: bool,
}

pub async fn measure(state: &AppState) -> anyhow::Result<Measurements> {
  let db = &state.db;
  let lag = sqlx::query_scalar!(
    r#"SELECT extract(epoch FROM now() - min(next_run_at))::float8 AS "lag" FROM schedules WHERE next_run_at <= now()"#
  )
  .fetch_one(db)
  .await?
  .unwrap_or(0.0);
  let now = sqlx::query_scalar!(r#"SELECT now() AS "now!""#).fetch_one(db).await?;
  let mut queue_oldest_seconds: f64 = 0.0;
  let mut queue_waiting = 0;
  for row in crate::api::locations::queue_depth(db, None, None).await? {
    if !row.satisfiable || row.capped {
      continue;
    }
    queue_waiting += row.queued;
    if let Some(oldest) = row.oldest_due_at {
      queue_oldest_seconds = queue_oldest_seconds.max(seconds(now - oldest));
    }
  }
  let pools_without_runners = crate::api::signals::signals(db, None)
    .await?
    .into_iter()
    .filter(|pool| pool.public && pool.workers == 0 && (pool.queued > 0 || pool.desired_minimum > 0))
    .map(|pool| pool.name)
    .collect();
  let deliveries = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE status = 'sent') AS "sent!",
              count(*) FILTER (WHERE status = 'failed' OR (status = 'pending' AND attempts > 0)) AS "failed!"
       FROM notifications WHERE id >= uuidv7(interval '-15 minutes') AND event <> 'operator.heartbeat'"#
  )
  .fetch_one(db)
  .await?;
  let mail = sqlx::query!(
    r#"SELECT count(*) AS "pending!", coalesce(extract(epoch FROM now() - min(created_at)), 0)::float8 AS "oldest!"
       FROM mail_outbox WHERE status = 'pending'"#
  )
  .fetch_one(db)
  .await?;
  let keys = crate::engine::encryption::status(db, &state.crypto).await?;
  let reseal_pending = keys
    .data_keys
    .iter()
    .filter(|(id, _)| *id != keys.active)
    .map(|(_, count)| count)
    .sum::<i64>()
    + keys.stale_totp_secrets
    + keys.stale_push_keys
    + keys.rotations.iter().map(|(_, left)| left).sum::<i64>();
  let connections = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE backend_type = 'client backend') AS "used!",
              current_setting('max_connections')::bigint AS "max!"
       FROM pg_stat_activity"#
  )
  .fetch_one(db)
  .await?;
  let replicas = sqlx::query!(
    r#"SELECT id, version, operator_key, internal_url, clock_skew_ms, runs_jobs FROM replicas
       WHERE seen_at > now() - make_interval(secs => $1) ORDER BY started_at, id"#,
    LIVE_SECONDS
  )
  .fetch_all(db)
  .await?
  .into_iter()
  .map(|row| Replica {
    id: row.id,
    version: row.version,
    operator_key: row.operator_key,
    internal_url: row.internal_url,
    clock_skew_ms: row.clock_skew_ms,
    runs_jobs: row.runs_jobs,
  })
  .collect();
  let usage_reports = if state.billing.configured() {
    crate::billing::report::backlog(db).await?
  } else {
    crate::billing::report::Backlog::default()
  };
  Ok(Measurements {
    scheduler_lag_seconds: lag.max(0.0),
    queue_oldest_seconds,
    queue_waiting,
    pools_without_runners,
    deliveries_sent: deliveries.sent,
    deliveries_failed: deliveries.failed,
    mail_pending: mail.pending,
    mail_oldest_seconds: mail.oldest.max(0.0),
    reseal_pending,
    database_connections: connections.used,
    database_max_connections: connections.max,
    replicas,
    usage_reports,
  })
}

fn seconds(delta: chrono::TimeDelta) -> f64 {
  delta.as_seconds_f64()
}

/// A condition that holds: what the alert says, and how bad it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bad {
  pub title: String,
  pub severity: &'static str,
}

/// Whether `condition` holds on `m`, and what it remembers for next time.
#[must_use]
pub fn judge(condition: Condition, m: &Measurements, memory: &Value, now: DateTime<Utc>) -> (Option<Bad>, Value) {
  let major = |title: String| {
    Some(Bad {
      title,
      severity: "major",
    })
  };
  match condition {
    Condition::SchedulerBehind => {
      let bad = (m.scheduler_lag_seconds > SCHEDULER_LAG).then(|| {
        format!(
          "The scheduler is {:.0} seconds behind, so checks start late.",
          m.scheduler_lag_seconds
        )
      });
      (bad.and_then(major), Value::Null)
    },
    Condition::QueueGrowing => {
      let bad = (m.queue_oldest_seconds > QUEUE_WAIT).then(|| {
        format!(
          "{} jobs that runners could take are waiting, the oldest for {:.0} minutes: pools need more runners.",
          m.queue_waiting,
          m.queue_oldest_seconds / 60.0
        )
      });
      (bad.and_then(major), Value::Null)
    },
    Condition::PoolWithoutRunners => {
      let bad = (!m.pools_without_runners.is_empty()).then(|| {
        format!(
          "Public pools with work have no runner online: {}.",
          m.pools_without_runners.join(", ")
        )
      });
      (bad.and_then(major), Value::Null)
    },
    Condition::DeliveriesFailing => {
      let total = m.deliveries_sent + m.deliveries_failed;
      let bad = (m.deliveries_failed >= DELIVERIES_FAILED && m.deliveries_failed * 2 >= total).then(|| {
        format!(
          "{} of {total} alert deliveries in the last 15 minutes failed.",
          m.deliveries_failed
        )
      });
      (bad.and_then(major), Value::Null)
    },
    Condition::MailStuck => {
      let bad = (m.mail_oldest_seconds > MAIL_WAIT).then(|| {
        format!(
          "{} emails are waiting to be sent, the oldest for {:.0} minutes: check the SMTP server.",
          m.mail_pending,
          m.mail_oldest_seconds / 60.0
        )
      });
      (bad.and_then(major), Value::Null)
    },
    Condition::ResealStuck => {
      if m.reseal_pending == 0 {
        return (None, Value::Null);
      }
      let before = memory["pending"].as_i64();
      let progress_at = memory["progressAt"]
        .as_str()
        .and_then(|at| at.parse::<DateTime<Utc>>().ok())
        .filter(|_| before.is_some_and(|before| m.reseal_pending >= before))
        .unwrap_or(now);
      let remembered = json!({ "pending": m.reseal_pending, "progressAt": progress_at });
      let bad = (now - progress_at >= RESEAL_STALL).then(|| {
        format!(
          "{} sealed values are still under an earlier operator key and none has moved in {} minutes: \
           check that every replica has the new key.",
          m.reseal_pending,
          (now - progress_at).num_minutes()
        )
      });
      (bad.and_then(major), remembered)
    },
    Condition::DatabaseConnections => {
      let bad = (m.database_max_connections > 0
        && m.database_connections * 100 >= m.database_max_connections * CONNECTIONS_PERCENT)
        .then(|| Bad {
          title: format!(
            "The database has {} of its {} connections in use.",
            m.database_connections, m.database_max_connections
          ),
          severity: "critical",
        });
      (bad, Value::Null)
    },
    Condition::ReplicasDisagree => (disagreement(&m.replicas), Value::Null),
    Condition::UsageReportsStuck => (usage_reports(&m.usage_reports), Value::Null),
  }
}

/// Usage reports Stripe refused, or that have waited long enough to miss
/// an invoice.
fn usage_reports(reports: &crate::billing::report::Backlog) -> Option<Bad> {
  let why = reports
    .last_error
    .as_deref()
    .map_or_else(String::new, |error| format!(" The latest answer: {error}"));
  if reports.cancellations_rejected > 0 {
    Some(Bad {
      title: format!(
        "Stripe refused to cancel {} subscriptions of deleted organizations, which are still being charged: \
         cancel them in Stripe.",
        reports.cancellations_rejected
      ),
      severity: "critical",
    })
  } else if reports.cancellations_oldest_seconds > CANCELLATION_WAIT {
    Some(Bad {
      title: format!(
        "{} subscriptions of deleted organizations have waited {:.0} hours to be cancelled in Stripe.",
        reports.cancellations_pending,
        reports.cancellations_oldest_seconds / 3600.0
      ),
      severity: "major",
    })
  } else if reports.rejected > 0 {
    Some(Bad {
      title: format!(
        "Stripe refused {} usage reports, so that browser time is on no invoice: \
         fix what it names and send them again.{why}",
        reports.rejected
      ),
      severity: "critical",
    })
  } else if reports.oldest_seconds > USAGE_REPORT_WAIT {
    Some(Bad {
      title: format!(
        "{} usage reports for Stripe are waiting, the oldest for {:.0} minutes: \
         usage reported after an invoice is drawn up is not billed.{why}",
        reports.pending,
        reports.oldest_seconds / 60.0
      ),
      severity: "major",
    })
  } else {
    None
  }
}

/// What live replicas disagree on: the operator key they seal under, the
/// release they run, their clocks, or whether another replica can reach
/// them to relay a browser session.
fn disagreement(replicas: &[Replica]) -> Option<Bad> {
  let mut found = Vec::new();
  let mut keys: Vec<&str> = replicas.iter().map(|replica| replica.operator_key.as_str()).collect();
  keys.sort_unstable();
  keys.dedup();
  if keys.len() > 1 {
    found.push(format!("they seal under different operator keys ({})", keys.join(", ")));
  }
  let mut versions: Vec<&str> = replicas.iter().map(|replica| replica.version.as_str()).collect();
  versions.sort_unstable();
  versions.dedup();
  if versions.len() > 1 {
    found.push(format!("they run different releases ({})", versions.join(", ")));
  }
  if let Some(skew) = replicas
    .iter()
    .map(|replica| replica.clock_skew_ms.abs())
    .max()
    .filter(|skew| *skew > CLOCK_SKEW_MS)
  {
    let mut text = String::new();
    let _ = write!(
      text,
      "a clock is {:.1} seconds off the database's",
      f64::from(skew) / 1000.0
    );
    found.push(text);
  }
  let shares_process = replicas.len() > 1 && replicas.iter().any(|replica| replica.runs_jobs);
  if shares_process {
    found.push(
      "a replica runs every organization's jobs in its own process beside other replicas; give its embedded runner a sandbox"
        .to_owned(),
    );
  }
  if replicas.len() > 1 && replicas.iter().any(|replica| replica.internal_url.is_none()) {
    found.push("a replica has no FERRICHECK_INTERNAL_URL, so browser sessions cannot be relayed to it".to_owned());
  }
  (!found.is_empty()).then(|| Bad {
    title: format!("Replicas disagree: {}.", found.join("; ")),
    severity: if keys.len() > 1 || shares_process {
      "critical"
    } else {
      "major"
    },
  })
}

/// Whether a control plane other than one whose embedded runner runs jobs
/// in its own process has called in lately: such a runner is for a
/// single-binary install only, and a crashed one's row is still there for
/// two minutes after it.
pub async fn other_replicas(db: &sqlx::PgPool) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM replicas WHERE NOT runs_jobs AND seen_at > now() - make_interval(secs => $1)"#,
    LIVE_SECONDS
  )
  .fetch_one(db)
  .await
}

/// Says what this replica runs every 30 seconds, until it stops, and then
/// that it has gone.
pub async fn run_replica(state: AppState) {
  let id = Uuid::now_v7();
  let started = Utc::now();
  let mut tick = tokio::time::interval(EVERY);
  loop {
    tokio::select! {
      _ = tick.tick() => {
        if let Err(error) = heartbeat(&state, id, started).await {
          tracing::warn!(%error, "could not say what this replica runs");
        }
      },
      () = state.shutdown.cancelled() => {
        let _ = sqlx::query!("DELETE FROM replicas WHERE id = $1", id).execute(&state.db).await;
        return;
      },
    }
  }
}

async fn heartbeat(state: &AppState, id: Uuid, started: DateTime<Utc>) -> sqlx::Result<()> {
  let before = Utc::now();
  let database = sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
    .fetch_one(&state.db)
    .await?;
  let after = Utc::now();
  let local = before + (after - before) / 2;
  let skew = i32::try_from((database - local).num_milliseconds()).unwrap_or(i32::MAX);
  sqlx::query!(
    "INSERT INTO replicas (id, version, operator_key, internal_url, clock_skew_ms, started_at, runs_jobs, seen_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, now())
     ON CONFLICT (id) DO UPDATE SET version = EXCLUDED.version, operator_key = EXCLUDED.operator_key,
       internal_url = EXCLUDED.internal_url, clock_skew_ms = EXCLUDED.clock_skew_ms, runs_jobs = EXCLUDED.runs_jobs,
       seen_at = now()",
    id,
    env!("CARGO_PKG_VERSION"),
    hex::encode(state.crypto.active_id()),
    state.config.internal_url.as_ref().map(ToString::to_string),
    skew,
    started,
    state.config.runs_jobs,
  )
  .execute(&state.db)
  .await?;
  sqlx::query!("DELETE FROM replicas WHERE seen_at < now() - interval '1 day'")
    .execute(&state.db)
    .await?;
  Ok(())
}

/// Judges the platform's conditions every 30 seconds, in whichever replica
/// claims them.
pub async fn run_checks(state: AppState) {
  if let Err(error) = prepare(&state.db).await {
    tracing::error!(%error, "could not set up the platform's conditions");
  }
  let mut tick = tokio::time::interval(EVERY);
  loop {
    tick.tick().await;
    if let Err(error) = check(&state).await {
      tracing::error!(error = %format!("{error:#}"), "judging the platform's health failed");
    }
  }
}

/// Makes a row for every condition this release judges.
pub async fn prepare(db: &sqlx::PgPool) -> sqlx::Result<()> {
  let names: Vec<String> = Condition::ALL
    .iter()
    .map(|condition| condition.name().to_owned())
    .collect();
  sqlx::query!(
    "INSERT INTO platform_conditions (condition) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING",
    &names
  )
  .execute(db)
  .await?;
  Ok(())
}

/// Claims the conditions due a judgement, reads the platform once, and
/// alerts on each that started or stopped holding.
pub async fn check(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let due = sqlx::query!(
    r#"SELECT condition, bad_since, alerted_at, memory, now() AS "now!" FROM platform_conditions
       WHERE checked_at < now() - interval '25 seconds'
       FOR UPDATE SKIP LOCKED"#
  )
  .fetch_all(&mut *tx)
  .await?;
  if due.is_empty() {
    return Ok(());
  }
  let measured = measure(state).await?;
  let operator = match &state.config.operator_org {
    Some(slug) => {
      sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
        .fetch_optional(&mut *tx)
        .await?
    },
    None => None,
  };
  for row in due {
    let Some(condition) = Condition::named(&row.condition) else {
      continue;
    };
    if condition == Condition::UsageReportsStuck && !state.billing.configured() {
      continue;
    }
    let now = row.now;
    let (bad, memory) = judge(condition, &measured, &row.memory, now);
    let bad_since = bad.as_ref().map(|_| row.bad_since.unwrap_or(now));
    let mut alerted_at = row.alerted_at;
    let alert = |title: String, severity: &str| PlatformAlert {
      subject: Subject::Platform {
        condition: condition.name().to_owned(),
      },
      title,
      severity: severity.to_owned(),
      dedup_key: format!("platform:{}", condition.name()),
    };
    match (&bad, bad_since, row.alerted_at) {
      (Some(bad), Some(since), None) if now - since >= condition.hold() => {
        tracing::warn!(
          condition = condition.name(),
          title = bad.title,
          "the platform is degraded"
        );
        if let Some(org) = operator {
          platform::enqueue(&mut tx, org, PLATFORM_DEGRADED, &alert(bad.title.clone(), bad.severity)).await?;
        }
        alerted_at = Some(now);
      },
      (None, _, Some(_)) => {
        tracing::info!(condition = condition.name(), "the platform recovered");
        if let Some(org) = operator {
          let title = format!("{} is back to normal.", describe(condition));
          platform::enqueue(&mut tx, org, PLATFORM_RECOVERED, &alert(title, "major")).await?;
        }
        alerted_at = None;
      },
      _ => {},
    }
    sqlx::query!(
      "UPDATE platform_conditions SET bad_since = $2, alerted_at = $3, detail = $4, memory = $5, checked_at = now()
       WHERE condition = $1",
      row.condition,
      bad_since,
      alerted_at,
      bad.map(|bad| bad.title),
      memory,
    )
    .execute(&mut *tx)
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// The condition in words, for the alert saying it cleared.
const fn describe(condition: Condition) -> &'static str {
  match condition {
    Condition::SchedulerBehind => "The scheduler",
    Condition::QueueGrowing => "The queue",
    Condition::PoolWithoutRunners => "Every public pool's runners",
    Condition::DeliveriesFailing => "Alert delivery",
    Condition::MailStuck => "Email",
    Condition::ResealStuck => "Operator key rewrapping",
    Condition::DatabaseConnections => "The database's connections",
    Condition::ReplicasDisagree => "Agreement between replicas",
    Condition::UsageReportsStuck => "Reporting usage to Stripe",
  }
}

/// The readings and each condition's state as Prometheus text, for
/// `/metrics`.
pub async fn render(state: &AppState) -> anyhow::Result<String> {
  let m = measure(state).await?;
  let firing = sqlx::query!(
    r#"SELECT condition, alerted_at IS NOT NULL AS "firing!" FROM platform_conditions ORDER BY condition"#
  )
  .fetch_all(&state.db)
  .await?;
  let mut text = String::new();
  let mut gauge = |name: &str, help: &str, samples: &[(String, f64)]| {
    let _ = writeln!(text, "# HELP {name} {help}\n# TYPE {name} gauge");
    for (labels, value) in samples {
      let _ = writeln!(text, "{name}{labels} {value}");
    }
  };
  let count = |n: i64| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
  gauge(
    "ferricheck_scheduler_lag_seconds",
    "How long the most overdue schedule has been due.",
    &[(String::new(), m.scheduler_lag_seconds)],
  );
  gauge(
    "ferricheck_queue_oldest_seconds",
    "How long the oldest due job a runner could take has waited.",
    &[(String::new(), m.queue_oldest_seconds)],
  );
  gauge(
    "ferricheck_pools_without_runners",
    "Public pools with work and no runner online.",
    &[(
      String::new(),
      count(i64::try_from(m.pools_without_runners.len()).unwrap_or(i64::MAX)),
    )],
  );
  gauge(
    "ferricheck_deliveries_recent",
    "Alert deliveries of the last 15 minutes, by outcome.",
    &[
      ("{outcome=\"sent\"}".to_owned(), count(m.deliveries_sent)),
      ("{outcome=\"failed\"}".to_owned(), count(m.deliveries_failed)),
    ],
  );
  gauge(
    "ferricheck_mail_pending",
    "Emails (sign-up, invitations, resets, digests) queued and not yet sent.",
    &[(String::new(), count(m.mail_pending))],
  );
  gauge(
    "ferricheck_mail_oldest_seconds",
    "How long the oldest unsent email has waited.",
    &[(String::new(), m.mail_oldest_seconds)],
  );
  gauge(
    "ferricheck_reseal_pending",
    "Sealed keys and values still under an earlier operator key or a retired data key.",
    &[(String::new(), count(m.reseal_pending))],
  );
  gauge(
    "ferricheck_database_connections",
    "Client connections to the database, and its limit.",
    &[
      ("{state=\"used\"}".to_owned(), count(m.database_connections)),
      ("{state=\"max\"}".to_owned(), count(m.database_max_connections)),
    ],
  );
  gauge(
    "ferricheck_replicas",
    "Live control plane replicas, by release and operator key.",
    &replicas_by_release(&m.replicas),
  );
  gauge(
    "ferricheck_replica_clock_skew_seconds",
    "The largest difference between a replica's clock and the database's.",
    &[(
      String::new(),
      m.replicas
        .iter()
        .map(|replica| f64::from(replica.clock_skew_ms.abs()) / 1000.0)
        .fold(0.0, f64::max),
    )],
  );
  let conditions: Vec<(String, f64)> = firing
    .into_iter()
    .filter(|row| state.billing.configured() || row.condition != Condition::UsageReportsStuck.name())
    .map(|row| {
      (
        format!("{{condition=\"{}\"}}", row.condition),
        if row.firing { 1.0 } else { 0.0 },
      )
    })
    .collect();
  gauge(
    "ferricheck_platform_condition",
    "1 while a platform condition has alerted and not cleared.",
    &conditions,
  );
  if state.billing.configured() {
    render_usage_reports(&mut text, &m.usage_reports);
  }
  Ok(text)
}

fn render_usage_reports(text: &mut String, reports: &crate::billing::report::Backlog) {
  let count = |n: i64| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
  let _ = writeln!(
    text,
    "# HELP ferricheck_billing_reports Hours of browser time to report to Stripe: not yet delivered, and refused \
     by Stripe.\n# TYPE ferricheck_billing_reports gauge\n\
     ferricheck_billing_reports{{state=\"pending\"}} {}\n\
     ferricheck_billing_reports{{state=\"rejected\"}} {}\n\
     # HELP ferricheck_billing_reports_oldest_seconds How long the oldest undelivered usage report has waited.\n\
     # TYPE ferricheck_billing_reports_oldest_seconds gauge\n\
     ferricheck_billing_reports_oldest_seconds {}\n\
     # HELP ferricheck_billing_cancellations Subscriptions of deleted organizations to cancel in Stripe: not yet \
     cancelled, and refused by Stripe.\n# TYPE ferricheck_billing_cancellations gauge\n\
     ferricheck_billing_cancellations{{state=\"pending\"}} {}\n\
     ferricheck_billing_cancellations{{state=\"rejected\"}} {}",
    count(reports.pending),
    count(reports.rejected),
    reports.oldest_seconds,
    count(reports.cancellations_pending),
    count(reports.cancellations_rejected),
  );
}

/// How many live replicas run each release under each operator key.
fn replicas_by_release(replicas: &[Replica]) -> Vec<(String, f64)> {
  let mut versions: Vec<(String, f64)> = Vec::new();
  for replica in replicas {
    let labels = format!(
      "{{version=\"{}\",operator_key=\"{}\"}}",
      replica.version, replica.operator_key
    );
    match versions.iter_mut().find(|(seen, _)| *seen == labels) {
      Some((_, n)) => *n += 1.0,
      None => versions.push((labels, 1.0)),
    }
  }
  versions
}

#[cfg(test)]
mod tests {
  use super::*;

  fn at(minutes: i64) -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH + chrono::TimeDelta::minutes(minutes)
  }

  fn replica(version: &str, key: &str, url: Option<&str>, skew: i32) -> Replica {
    Replica {
      id: Uuid::now_v7(),
      version: version.to_owned(),
      operator_key: key.to_owned(),
      internal_url: url.map(str::to_owned),
      clock_skew_ms: skew,
      runs_jobs: false,
    }
  }

  #[test]
  fn readings_past_their_limits_hold() {
    let healthy = Measurements {
      scheduler_lag_seconds: 3.0,
      queue_oldest_seconds: 40.0,
      deliveries_sent: 100,
      deliveries_failed: 4,
      mail_pending: 2,
      mail_oldest_seconds: 120.0,
      database_connections: 50,
      database_max_connections: 200,
      ..Measurements::default()
    };
    for condition in Condition::ALL {
      assert_eq!(judge(condition, &healthy, &Value::Null, at(0)).0, None, "{condition:?}");
    }
    let sick = Measurements {
      scheduler_lag_seconds: 75.0,
      queue_oldest_seconds: 900.0,
      queue_waiting: 12,
      pools_without_runners: vec!["EU West".to_owned()],
      deliveries_sent: 3,
      deliveries_failed: 9,
      mail_pending: 3,
      mail_oldest_seconds: 1500.0,
      database_connections: 170,
      database_max_connections: 200,
      ..Measurements::default()
    };
    let title = |condition| judge(condition, &sick, &Value::Null, at(0)).0.unwrap().title;
    assert_eq!(
      title(Condition::SchedulerBehind),
      "The scheduler is 75 seconds behind, so checks start late."
    );
    assert_eq!(
      title(Condition::QueueGrowing),
      "12 jobs that runners could take are waiting, the oldest for 15 minutes: pools need more runners."
    );
    assert_eq!(
      title(Condition::PoolWithoutRunners),
      "Public pools with work have no runner online: EU West."
    );
    assert_eq!(
      title(Condition::DeliveriesFailing),
      "9 of 12 alert deliveries in the last 15 minutes failed."
    );
    assert_eq!(
      title(Condition::MailStuck),
      "3 emails are waiting to be sent, the oldest for 25 minutes: check the SMTP server."
    );
    let connections = judge(Condition::DatabaseConnections, &sick, &Value::Null, at(0))
      .0
      .unwrap();
    assert_eq!(connections.severity, "critical");
  }

  #[test]
  fn rewrapping_is_stuck_only_after_ten_minutes_without_progress() {
    let pending = |n| Measurements {
      reseal_pending: n,
      ..Measurements::default()
    };
    let (bad, memory) = judge(Condition::ResealStuck, &pending(40), &Value::Null, at(0));
    assert_eq!(bad, None, "the first reading starts the clock");
    let (bad, memory) = judge(Condition::ResealStuck, &pending(40), &memory, at(9));
    assert_eq!(bad, None);
    let (bad, moved) = judge(Condition::ResealStuck, &pending(39), &memory, at(9));
    assert_eq!(bad, None, "progress restarts the clock");
    assert_eq!(judge(Condition::ResealStuck, &pending(39), &moved, at(18)).0, None);
    let (bad, _) = judge(Condition::ResealStuck, &pending(40), &memory, at(10));
    assert!(
      bad
        .unwrap()
        .title
        .starts_with("40 sealed values are still under an earlier operator key")
    );
    assert_eq!(
      judge(Condition::ResealStuck, &pending(0), &memory, at(30)),
      (None, Value::Null)
    );
  }

  #[test]
  fn replicas_disagree_on_keys_releases_clocks_or_relaying() {
    let agreeing = [
      replica("0.2.0", "aa", Some("http://10.0.0.1:8080"), 40),
      replica("0.2.0", "aa", Some("http://10.0.0.2:8080"), -300),
    ];
    assert_eq!(disagreement(&agreeing), None);
    assert_eq!(
      disagreement(&[replica("0.2.0", "aa", None, 0)]),
      None,
      "one replica relays to nobody"
    );
    let keys = disagreement(&[
      replica("0.2.0", "aa", Some("a"), 0),
      replica("0.2.0", "bb", Some("b"), 0),
    ])
    .unwrap();
    assert_eq!(keys.severity, "critical");
    assert_eq!(
      keys.title,
      "Replicas disagree: they seal under different operator keys (aa, bb)."
    );
    let rest = disagreement(&[replica("0.2.0", "aa", Some("a"), 0), replica("0.3.0", "aa", None, 4500)]).unwrap();
    assert_eq!(rest.severity, "major");
    assert_eq!(
      rest.title,
      "Replicas disagree: they run different releases (0.2.0, 0.3.0); a clock is 4.5 seconds off the database's; \
       a replica has no FERRICHECK_INTERNAL_URL, so browser sessions cannot be relayed to it."
    );
    let embedded = Replica {
      runs_jobs: true,
      ..replica("0.2.0", "aa", Some("a"), 0)
    };
    assert_eq!(
      disagreement(std::slice::from_ref(&embedded)),
      None,
      "a single-binary install"
    );
    let shared = disagreement(&[embedded, replica("0.2.0", "aa", Some("b"), 0)]).unwrap();
    assert_eq!(shared.severity, "critical");
    assert!(
      shared.title.contains("in its own process beside other replicas"),
      "{}",
      shared.title
    );
  }
}
