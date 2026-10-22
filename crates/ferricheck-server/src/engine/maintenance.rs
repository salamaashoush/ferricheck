//! Housekeeping: run partitions ahead of time, retention, expired rows.

use std::time::Duration;

use chrono::{Datelike, NaiveDate, Utc};

use crate::state::AppState;

pub async fn run_maintenance(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(3600));
  loop {
    tick.tick().await;
    if let Err(error) = maintain(&state).await {
      tracing::error!(%error, "maintenance failed");
    }
  }
}

pub async fn maintain(state: &AppState) -> anyhow::Result<()> {
  ensure_partitions(state).await?;
  drop_expired_partitions(state).await?;
  delete_expired_artifacts(state).await?;
  let trials = sqlx::query!(
    "DELETE FROM jobs WHERE status IN ('done', 'cancelled') AND scheduled_at < now() - interval '2 days'
     RETURNING id, org_id, check_id"
  )
  .fetch_all(&state.db)
  .await?;
  // A test's evidence belongs to its job, so it goes with it.
  for job in trials.into_iter().filter(|job| job.check_id.is_none()) {
    let prefix = crate::storage::Storage::artifact_key(job.org_id, None, job.id, "");
    if let Err(error) = state.storage.delete_prefix(&prefix).await {
      tracing::warn!(%error, prefix, "deleting a test's artifacts failed");
    }
  }
  sqlx::query!("DELETE FROM sessions WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM email_tokens WHERE expires_at < now() - interval '7 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM notifications WHERE status <> 'pending' AND created_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  // One span per run adds up; a delivered span has nothing left to show.
  sqlx::query!(
    "DELETE FROM notifications WHERE event = 'otlp.span' AND status <> 'pending' AND created_at < now() - interval '1 day'"
  )
  .execute(&state.db)
  .await?;
  sqlx::query!("DELETE FROM check_stats_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  crate::api::idempotency::sweep(state).await?;
  Ok(())
}

/// The current month and the next two always exist, so an insert never
/// finds no partition even if maintenance stalls for weeks.
pub async fn ensure_partitions(state: &AppState) -> sqlx::Result<()> {
  let today = Utc::now().date_naive();
  for ahead in 0..3 {
    let month = add_months(first_of_month(today), ahead);
    sqlx::query!("SELECT ensure_runs_partition($1)", month)
      .execute(&state.db)
      .await?;
  }
  Ok(())
}

/// Drops whole months older than the retention period, after deleting the
/// artifacts their runs point at.
async fn drop_expired_partitions(state: &AppState) -> anyhow::Result<()> {
  let cutoff = Utc::now().date_naive() - chrono::Days::new(u64::from(state.config.retention_days));
  let partitions = sqlx::query_scalar!(
    r#"SELECT c.relname AS "name!" FROM pg_inherits i
       JOIN pg_class c ON c.oid = i.inhrelid
       JOIN pg_class p ON p.oid = i.inhparent
       WHERE p.relname = 'runs'"#
  )
  .fetch_all(&state.db)
  .await?;
  for name in partitions {
    let Some(month) = partition_month(&name) else { continue };
    // The whole month must be past the cutoff, not just its first day.
    if add_months(month, 1) > cutoff {
      continue;
    }
    let keys = sqlx::query_scalar!(
      r#"SELECT a->>'key' AS "key!" FROM runs, jsonb_array_elements(artifacts) AS a
         WHERE id >= uuid_floor($1::date) AND id < uuid_floor($2::date) AND a ? 'key'"#,
      month,
      add_months(month, 1),
    )
    .fetch_all(&state.db)
    .await?;
    for key in keys {
      if let Err(error) = state.storage.delete(&key).await {
        tracing::warn!(%error, key, "artifact delete failed");
      }
    }
    // Rebuilt from the parsed date rather than the catalog string, so the
    // statement can only ever name a runs partition.
    let table = format!("runs_{:04}_{:02}", month.year(), month.month());
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
      .execute(&state.db)
      .await?;
    tracing::info!(partition = table, "dropped expired runs partition");
  }
  Ok(())
}

/// Traces, videos and screenshots past their plan's expiry. Their runs keep
/// the manifest, marked expired, so the page can say what was there.
pub async fn delete_expired_artifacts(state: &AppState) -> anyhow::Result<usize> {
  let mut deleted = 0;
  loop {
    let mut tx = state.db.begin().await?;
    let keys = sqlx::query_scalar!(
      "SELECT key FROM artifact_expiry WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED"
    )
    .fetch_all(&mut *tx)
    .await?;
    if keys.is_empty() {
      return Ok(deleted);
    }
    for key in &keys {
      if let Err(error) = state.storage.delete(key).await {
        tracing::warn!(%error, key, "artifact delete failed");
      }
    }
    sqlx::query!("DELETE FROM artifact_expiry WHERE key = ANY($1)", &keys)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    deleted += keys.len();
  }
}

fn first_of_month(date: NaiveDate) -> NaiveDate {
  date.with_day(1).unwrap_or(date)
}

fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
  date.checked_add_months(chrono::Months::new(months)).unwrap_or(date)
}

/// `runs_2026_10` is October 2026.
fn partition_month(name: &str) -> Option<NaiveDate> {
  let rest = name.strip_prefix("runs_")?;
  let (year, month) = rest.split_once('_')?;
  NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, 1)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_partition_names() {
    assert_eq!(partition_month("runs_2026_10"), NaiveDate::from_ymd_opt(2026, 10, 1));
    assert_eq!(partition_month("runs_check"), None);
    assert_eq!(partition_month("other"), None);
  }
}
