//! Housekeeping: run partitions ahead of time, retention, expired rows, and
//! the purge of organizations whose owners deleted them and of projects
//! deleted longer ago than they can be restored.

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use uuid::Uuid;

use crate::events::publish;
use crate::plans::{self, DataControls};
use crate::state::AppState;
use crate::storage::Storage;

pub async fn run_maintenance(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(3600));
  loop {
    tick.tick().await;
    if let Err(error) = maintain(&state).await {
      tracing::error!(%error, "maintenance failed");
    }
  }
}

/// Usage is kept as long as the hourly rollups; tokens CI exchanged and
/// hours already closed only until nobody will look them up.
async fn sweep_usage(state: &AppState) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM usage_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM usage_pool_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM usage_org_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM usage_hours WHERE closed_at IS NOT NULL AND hour < now() - interval '7 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM api_keys WHERE oidc_claims IS NOT NULL AND expires_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  Ok(())
}

pub async fn maintain(state: &AppState) -> anyhow::Result<()> {
  ensure_partitions(state).await?;
  drop_expired_partitions(state).await?;
  delete_expired_artifacts(state).await?;
  apply_org_retention(state).await?;
  crate::limiter::sweep(&state.db).await?;
  sweep_blobs(state).await?;
  let trials = sqlx::query!(
    "DELETE FROM jobs WHERE status IN ('done', 'cancelled') AND scheduled_at < now() - interval '2 days'
       AND (metered_at IS NOT NULL OR finished_at IS NULL OR scheduled_at < now() - interval '7 days')
     RETURNING id, org_id, check_id, kind"
  )
  .fetch_all(&state.db)
  .await?;
  // A test's evidence belongs to its job, so it goes with it. A suite unit's
  // belongs to its run, which outlives the job.
  for job in trials
    .into_iter()
    .filter(|job| job.check_id.is_none() && job.kind != "suite")
  {
    let prefix = crate::storage::Storage::artifact_key(job.org_id, None, job.id, "");
    if let Err(error) = state.storage.delete_prefix(&prefix).await {
      tracing::warn!(%error, prefix, "deleting a test's artifacts failed");
    }
  }
  // What a recording made is kept in the check saved from it; a replay goes
  // with its session, kept or not: a session whose runner went before
  // the end may have put some of it up.
  let sessions =
    sqlx::query!("DELETE FROM browser_sessions WHERE ended_at < now() - interval '30 days' RETURNING org_id, id")
      .fetch_all(&state.db)
      .await?;
  for session in &sessions {
    let prefix = crate::storage::Storage::session_prefix(session.org_id, session.id);
    if let Err(error) = state.storage.delete_prefix(&prefix).await {
      tracing::warn!(%error, prefix, "deleting a session's replay failed");
    }
  }
  sqlx::query!("DELETE FROM browser_session_tokens WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM sessions WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  // A replaced secret can be restored for 30 days; then only who set it
  // and when is kept.
  sqlx::query!(
    "UPDATE variable_versions SET ciphertext = NULL
     WHERE ciphertext IS NOT NULL AND superseded_at < now() - interval '30 days'"
  )
  .execute(&state.db)
  .await?;
  sqlx::query!("DELETE FROM email_tokens WHERE expires_at < now() - interval '7 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM sso_logins WHERE expires_at < now() - interval '1 day'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM mfa_challenges WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM respond_tokens WHERE expires_at < now()")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM mail_outbox WHERE status <> 'pending' AND created_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM notifications WHERE status <> 'pending' AND created_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  // A channel deleted 30 days ago is past restoring, and so are its
  // deliveries. Nothing references it: deleting it was refused while
  // anything did, and nothing can name a deleted channel since.
  sqlx::query!("DELETE FROM alert_channels WHERE deleted_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  // The same for a schedule: deleting one was refused while a policy paged it.
  sqlx::query!("DELETE FROM on_call_schedules WHERE deleted_at < now() - interval '30 days'")
    .execute(&state.db)
    .await?;
  // One span per run adds up, and a heartbeat a minute; once sent, neither
  // has anything left to show.
  sqlx::query!(
    "DELETE FROM notifications WHERE event IN ('otlp.span', 'operator.heartbeat') AND status <> 'pending'
       AND created_at < now() - interval '1 day'"
  )
  .execute(&state.db)
  .await?;
  sqlx::query!("DELETE FROM check_stats_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM check_metrics_hourly WHERE hour < now() - interval '400 days'")
    .execute(&state.db)
    .await?;
  sweep_usage(state).await?;
  crate::api::idempotency::sweep(state).await?;
  crate::api::authorize::sweep(state).await?;
  sweep_tunnels(state).await?;
  Ok(())
}

/// What tunnels leave behind: a week of streams, the rows of agents whose
/// replica died holding them, and ephemeral tunnels whose run's CLI went
/// away without closing them, closed after an hour without an agent and
/// deleted with their streams a week after.
async fn sweep_tunnels(state: &AppState) -> anyhow::Result<()> {
  sqlx::query!("DELETE FROM tunnel_streams WHERE last_at < now() - interval '7 days'")
    .execute(&state.db)
    .await?;
  sqlx::query!("DELETE FROM tunnel_agents WHERE seen_at < now() - interval '10 minutes'")
    .execute(&state.db)
    .await?;
  let mut tx = state.db.begin().await?;
  let abandoned = sqlx::query!(
    "UPDATE tunnels t SET closed_at = now()
     WHERE t.ephemeral AND t.closed_at IS NULL AND t.created_at < now() - interval '1 hour'
       AND NOT EXISTS (SELECT 1 FROM tunnel_agents a WHERE a.tunnel_id = t.id AND a.seen_at > now() - interval '1 hour')
       AND NOT EXISTS (SELECT 1 FROM tunnel_agent_sessions s WHERE s.tunnel_id = t.id
                       AND s.last_seen_at > now() - interval '1 hour')
     RETURNING t.id, t.org_id, t.project_id"
  )
  .fetch_all(&mut *tx)
  .await?;
  for tunnel in abandoned {
    sqlx::query!(
      "UPDATE tunnel_keys SET revoked_at = now() WHERE tunnel_id = $1 AND revoked_at IS NULL",
      tunnel.id
    )
    .execute(&mut *tx)
    .await?;
    publish(
      &mut *tx,
      tunnel.org_id,
      Some(tunnel.project_id),
      "tunnel.updated",
      serde_json::json!({ "tunnelId": tunnel.id, "change": "closed" }),
    )
    .await?;
  }
  tx.commit().await?;
  sqlx::query!("DELETE FROM tunnels WHERE closed_at < now() - interval '7 days'")
    .execute(&state.db)
    .await?;
  Ok(())
}

/// Each organization's retention for raw runs and its audit log: what its
/// plan allows, narrowed by its own data controls. Runs never outlive the
/// server's own retention, which drops whole partitions.
pub async fn apply_org_retention(state: &AppState) -> anyhow::Result<()> {
  let orgs = sqlx::query!(
    "SELECT id, plan, run_retention_days, audit_retention_days FROM organizations
     WHERE deletion_requested_at IS NULL"
  )
  .fetch_all(&state.db)
  .await?;
  let days = |value: Option<i32>| value.and_then(|days| u32::try_from(days).ok());
  for org in orgs {
    let limits = plans::limits(&org.plan).narrowed(&DataControls {
      run_retention_days: days(org.run_retention_days),
      audit_retention_days: days(org.audit_retention_days),
      ..DataControls::default()
    });
    if limits.retention_days < state.config.retention_days {
      delete_runs_before(
        state,
        org.id,
        Utc::now() - chrono::Days::new(u64::from(limits.retention_days)),
      )
      .await?;
    }
    let suite_days = limits.retention_days.min(state.config.retention_days);
    delete_suite_runs_before(state, org.id, Utc::now() - chrono::Days::new(u64::from(suite_days))).await?;
    delete_audit_before(
      state,
      org.id,
      Utc::now() - chrono::Days::new(u64::from(limits.audit_days)),
    )
    .await?;
  }
  Ok(())
}

/// Deletes an organization's runs from before `cutoff`, and the artifacts
/// they point at, a batch at a time.
pub async fn delete_runs_before(state: &AppState, org: Uuid, cutoff: DateTime<Utc>) -> anyhow::Result<usize> {
  let mut deleted = 0;
  loop {
    let mut tx = state.db.begin().await?;
    let runs = sqlx::query!(
      "DELETE FROM runs WHERE id IN (
         SELECT id FROM runs WHERE org_id = $1 AND id < uuid_floor($2) LIMIT 1000 FOR UPDATE SKIP LOCKED
       ) RETURNING id, artifacts",
      org,
      cutoff,
    )
    .fetch_all(&mut *tx)
    .await?;
    if runs.is_empty() {
      return Ok(deleted);
    }
    let ids: Vec<Uuid> = runs.iter().map(|run| run.id).collect();
    sqlx::query!("DELETE FROM test_results WHERE run_id = ANY($1)", &ids)
      .execute(&mut *tx)
      .await?;
    let keys: Vec<String> = runs
      .iter()
      .filter_map(|run| run.artifacts.as_array())
      .flatten()
      .filter_map(|artifact| artifact["key"].as_str().map(str::to_owned))
      .collect();
    for key in &keys {
      if let Err(error) = state.storage.delete(key).await {
        tracing::warn!(%error, key, "artifact delete failed");
      }
    }
    sqlx::query!("DELETE FROM artifact_expiry WHERE key = ANY($1)", &keys)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    deleted += runs.len();
  }
}

/// Deletes an organization's suite runs from before `cutoff`, their units,
/// results and events with them, and their artifacts.
pub async fn delete_suite_runs_before(state: &AppState, org: Uuid, cutoff: DateTime<Utc>) -> anyhow::Result<usize> {
  let mut deleted = 0;
  loop {
    let runs = sqlx::query_scalar!(
      "DELETE FROM suite_runs WHERE id IN (
         SELECT id FROM suite_runs WHERE org_id = $1 AND created_at < $2 AND status <> 'running'
         LIMIT 100 FOR UPDATE SKIP LOCKED
       ) RETURNING id",
      org,
      cutoff,
    )
    .fetch_all(&state.db)
    .await?;
    if runs.is_empty() {
      return Ok(deleted);
    }
    for run in &runs {
      let prefix = crate::storage::Storage::suite_prefix(org, *run);
      if let Err(error) = state.storage.delete_prefix(&prefix).await {
        tracing::warn!(%error, prefix, "deleting a suite run's artifacts failed");
      }
    }
    deleted += runs.len();
  }
}

/// Shipped files and trees nobody has named for 30 days: a suite pushed
/// again names them, which keeps them. A baseline's image, and every image
/// a recorded comparison shows, stays as long as they do.
async fn sweep_blobs(state: &AppState) -> anyhow::Result<()> {
  loop {
    let blobs = sqlx::query!(
      "DELETE FROM blobs WHERE (org_id, digest) IN (
         SELECT b.org_id, b.digest FROM blobs b
         WHERE b.used_at < now() - interval '30 days'
           AND NOT EXISTS (SELECT 1 FROM visual_baselines v WHERE v.org_id = b.org_id AND v.digest = b.digest)
           AND NOT EXISTS (SELECT 1 FROM visual_comparisons c
                           WHERE c.org_id = b.org_id AND c.actual_digest = b.digest)
           AND NOT EXISTS (SELECT 1 FROM visual_comparisons c
                           WHERE c.org_id = b.org_id AND c.expected_digest = b.digest AND c.status <> 'passed')
           AND NOT EXISTS (SELECT 1 FROM visual_comparisons c WHERE c.org_id = b.org_id AND c.diff_digest = b.digest)
         LIMIT 1000 FOR UPDATE OF b SKIP LOCKED
       ) RETURNING org_id, digest"
    )
    .fetch_all(&state.db)
    .await?;
    for blob in &blobs {
      let key = crate::storage::Storage::blob_key(blob.org_id, &blob.digest);
      if let Err(error) = state.storage.delete(&key).await {
        tracing::warn!(%error, key, "deleting a blob failed");
      }
    }
    if blobs.len() < 1000 {
      break;
    }
  }
  let manifests =
    sqlx::query!("DELETE FROM manifests WHERE used_at < now() - interval '30 days' RETURNING org_id, digest")
      .fetch_all(&state.db)
      .await?;
  for manifest in manifests {
    let key = crate::storage::Storage::manifest_key(manifest.org_id, &manifest.digest);
    if let Err(error) = state.storage.delete(&key).await {
      tracing::warn!(%error, key, "deleting a manifest failed");
    }
  }
  Ok(())
}

async fn delete_audit_before(state: &AppState, org: Uuid, cutoff: DateTime<Utc>) -> sqlx::Result<u64> {
  let mut deleted = 0;
  loop {
    let batch = sqlx::query!(
      "DELETE FROM audit_log WHERE id IN (
         SELECT id FROM audit_log WHERE org_id = $1 AND id < uuid_floor($2) LIMIT 5000 FOR UPDATE SKIP LOCKED
       )",
      org,
      cutoff,
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    if batch == 0 {
      return Ok(deleted);
    }
    deleted += batch;
  }
}

pub async fn run_purges(state: AppState) {
  // The first pass waits a period too: a deletion is never urgent, and a
  // replica starting up has enough to do.
  let period = Duration::from_mins(1);
  let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = purge_deleted_orgs(&state).await {
      tracing::error!(%error, "purging deleted organizations failed");
    }
    if let Err(error) = purge_deleted_projects(&state).await {
      tracing::error!(%error, "purging deleted projects failed");
    }
  }
}

/// Removes projects deleted longer ago than they can be restored: the
/// artifacts of their checks, suite runs, tests and session replays from
/// storage first, then
/// their rows. Storage that cannot be cleared leaves the project for the
/// next pass. Shipped files and screenshots are the organization's, shared
/// by digest, and go once nothing names them (`sweep_blobs`).
pub async fn purge_deleted_projects(state: &AppState) -> anyhow::Result<usize> {
  let mut purged = 0;
  loop {
    let mut tx = state.db.begin().await?;
    let Some(project) = sqlx::query!(
      "SELECT id, org_id FROM projects WHERE deleted_at < now() - make_interval(days => $1)
       ORDER BY deleted_at LIMIT 1 FOR UPDATE SKIP LOCKED",
      i32::try_from(crate::api::lifecycle::RESTORE_DAYS).unwrap_or(i32::MAX),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(purged);
    };
    let (id, org) = (project.id, project.org_id);
    let checks = sqlx::query_scalar!("SELECT id FROM checks WHERE project_id = $1", id)
      .fetch_all(&mut *tx)
      .await?;
    let suite_runs = sqlx::query_scalar!("SELECT id FROM suite_runs WHERE project_id = $1", id)
      .fetch_all(&mut *tx)
      .await?;
    let sessions = sqlx::query_scalar!(
      "SELECT id FROM browser_sessions WHERE project_id = $1 AND evidence IS NOT NULL",
      id
    )
    .fetch_all(&mut *tx)
    .await?;
    let trials = sqlx::query_scalar!(
      "SELECT j.id FROM jobs j WHERE j.org_id = $1 AND j.check_id IS NULL AND j.kind <> 'suite' AND j.project_id = $2",
      org,
      id,
    )
    .fetch_all(&mut *tx)
    .await?;
    let prefixes: Vec<String> = checks
      .iter()
      .map(|check| Storage::check_prefix(org, *check))
      .chain(suite_runs.iter().map(|run| Storage::suite_prefix(org, *run)))
      .chain(sessions.iter().map(|session| Storage::session_prefix(org, *session)))
      .chain(trials.iter().map(|job| Storage::artifact_key(org, None, *job, "")))
      .collect();
    for prefix in &prefixes {
      state.storage.delete_prefix(prefix).await?;
    }
    sqlx::query!(
      "DELETE FROM artifact_expiry e USING unnest($1::text[]) p WHERE starts_with(e.key, p)",
      &prefixes,
    )
    .execute(&mut *tx)
    .await?;
    // runs carry no foreign key (partitioned), so they and their tests go explicitly.
    sqlx::query!(
      "DELETE FROM test_results WHERE run_id IN (SELECT id FROM runs WHERE check_id = ANY($1))",
      &checks
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM runs WHERE check_id = ANY($1)", &checks)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM jobs WHERE id = ANY($1)", &trials)
      .execute(&mut *tx)
      .await?;
    // A store reached through one of the project's tunnels served only the
    // project's secrets, so it goes with them.
    let stores = sqlx::query_scalar!(
      "SELECT s.id FROM secret_stores s JOIN tunnels t ON t.id = s.tunnel_id WHERE t.project_id = $1",
      id
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM variables WHERE store_id = ANY($1)", &stores)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM secret_stores WHERE id = ANY($1)", &stores)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM projects WHERE id = $1", id)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    tracing::info!(%org, project = %id, "purged a deleted project");
    purged += 1;
  }
}

/// Removes organizations whose deletion was requested: their artifacts from
/// storage first, then their rows. One waits until its pending deliveries
/// are out, so the audit stream carries the deletion request, for at most
/// an hour. Storage that cannot be cleared leaves the organization for the
/// next pass.
pub async fn purge_deleted_orgs(state: &AppState) -> anyhow::Result<usize> {
  let mut purged = 0;
  loop {
    let mut tx = state.db.begin().await?;
    let Some(org) = sqlx::query_scalar!(
      "SELECT o.id FROM organizations o
       WHERE o.deletion_requested_at IS NOT NULL
         AND (o.deletion_requested_at < now() - interval '1 hour'
              OR NOT EXISTS (SELECT 1 FROM notifications n WHERE n.org_id = o.id AND n.status = 'pending'))
       ORDER BY o.deletion_requested_at LIMIT 1 FOR UPDATE SKIP LOCKED"
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
      return Ok(purged);
    };
    let prefix = format!("orgs/{org}");
    state.storage.delete_prefix(&prefix).await?;
    sqlx::query!(
      "DELETE FROM artifact_expiry WHERE starts_with(key, $1)",
      format!("{prefix}/")
    )
    .execute(&mut *tx)
    .await?;
    // runs carry no foreign key (partitioned), so they go explicitly.
    sqlx::query!("DELETE FROM runs WHERE org_id = $1", org)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM organizations WHERE id = $1", org)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    tracing::info!(%org, "purged a deleted organization");
    purged += 1;
  }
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
    sqlx::query!(
      "DELETE FROM test_results WHERE run_id >= uuid_floor($1::date) AND run_id < uuid_floor($2::date)",
      month,
      add_months(month, 1),
    )
    .execute(&state.db)
    .await?;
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
