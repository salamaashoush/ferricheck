//! Housekeeping: run partitions ahead of time, retention, expired rows, and
//! the purge of organizations whose owners deleted them and of projects
//! deleted longer ago than they can be restored.

use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cloud::DataControls;
use crate::engine::history;
use crate::events::EventKind;
use crate::events::publish;
use crate::state::AppState;
use crate::storage::Storage;

/// Rows a delete takes at a time.
const BATCH: i64 = 1000;
/// How long dropping a runs partition waits for a query reading it before
/// it gives up until the next hour.
const DROP_LOCK_TIMEOUT: &str = "5s";
/// How long one pass compacts runs past the detail term; what is left goes
/// on next hour, so passes never overlap.
const COMPACTION_BUDGET: Duration = Duration::from_mins(20);
/// Deleting every run of a deleted project or organization is one
/// statement as long as their history.
const PURGE_TIMEOUT: &str = "30min";

/// Every replica looks each minute; the one that claims the hour runs it.
pub async fn run_maintenance(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_mins(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    match claim_maintenance(&state).await {
      Ok(true) => {
        if let Err(error) = maintain(&state).await {
          tracing::error!(error = %format!("{error:#}"), "maintenance failed");
        }
      },
      Ok(false) => {},
      Err(error) => tracing::error!(%error, "claiming maintenance failed"),
    }
  }
}

/// Whether this replica runs this hour's maintenance: whichever moves it
/// on to the next hour does.
pub async fn claim_maintenance(state: &AppState) -> sqlx::Result<bool> {
  let claimed = sqlx::query_scalar!(
    "UPDATE periodic_work SET due_at = now() + interval '1 hour'
     WHERE name = 'maintenance' AND due_at <= now()
     RETURNING name"
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(claimed.is_some())
}

/// Notes a step's failure, which leaves the steps after it to run.
fn step<T, E: Into<anyhow::Error>>(failed: &mut Vec<&'static str>, name: &'static str, outcome: Result<T, E>) {
  if let Err(error) = outcome {
    let error: anyhow::Error = error.into();
    tracing::error!(step = name, error = %format!("{error:#}"), "a maintenance step failed");
    metrics::counter!("ferricheck_maintenance_failures_total", "step" => name).increment(1);
    failed.push(name);
  }
}

/// Usage is kept as long as the hourly rollups; tokens CI exchanged and
/// hours already closed only until nobody will look them up.
async fn sweep_usage(state: &AppState, failed: &mut Vec<&'static str>) {
  step(
    failed,
    "usage",
    sqlx::query!("DELETE FROM usage_hourly WHERE hour < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "pool usage",
    sqlx::query!("DELETE FROM usage_pool_hourly WHERE hour < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "organization usage",
    sqlx::query!("DELETE FROM usage_org_hourly WHERE hour < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "model calls",
    sqlx::query!("DELETE FROM ai_calls WHERE at < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "usage hours",
    sqlx::query!("DELETE FROM usage_hours WHERE closed_at IS NOT NULL AND hour < now() - interval '7 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "usage reports",
    sqlx::query!("DELETE FROM billing_usage_reports WHERE status = 'sent' AND hour < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "billing notices",
    sqlx::query!("DELETE FROM billing_notices WHERE period_start < now() - interval '400 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "exchanged CI tokens",
    sqlx::query!("DELETE FROM api_keys WHERE oidc_claims IS NOT NULL AND expires_at < now() - interval '30 days'")
      .execute(&state.db)
      .await,
  );
}

/// Runs every step, each whatever became of the others, and fails naming
/// the ones that failed. Exits early between steps when shutdown is requested.
pub async fn maintain(state: &AppState) -> anyhow::Result<()> {
  let failed = &mut Vec::new();
  let finish = |failed: &Vec<&'static str>| {
    if failed.is_empty() {
      Ok(())
    } else {
      anyhow::bail!("maintenance steps failed: {}", failed.join(", "))
    }
  };
  step(failed, "partitions", ensure_partitions(state).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  step(failed, "expired partitions", drop_expired_partitions(state).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  step(failed, "run history", history::compact(state, COMPACTION_BUDGET).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  step(failed, "organization retention", apply_org_retention(state).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  step(failed, "expired artifacts", delete_expired_artifacts(state).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  step(failed, "rate limits", crate::limiter::sweep(&state.db).await);
  step(failed, "blobs", sweep_blobs(state).await);
  step(failed, "finished jobs", delete_finished_jobs(state).await);
  step(failed, "browser sessions", delete_ended_sessions(state).await);
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  sweep_credentials(state, failed).await;
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  sweep_history(state, failed).await;
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  sweep_usage(state, failed).await;
  if state.shutdown.is_cancelled() {
    return finish(failed);
  }
  sweep_growth_tables(state, failed).await;
  step(failed, "idempotency keys", crate::api::idempotency::sweep(state).await);
  step(failed, "authorizations", crate::api::authorize::sweep(state).await);
  sweep_tunnels(state, failed).await;
  finish(failed)
}

/// Sign-ins, tokens and challenges past their use, and secrets past
/// restoring.
async fn sweep_credentials(state: &AppState, failed: &mut Vec<&'static str>) {
  step(
    failed,
    "browser session tokens",
    sqlx::query!("DELETE FROM browser_session_tokens WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "sign-in sessions",
    sqlx::query!("DELETE FROM sessions WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  // A replaced secret can be restored for 30 days; then only who set it
  // and when is kept.
  step(
    failed,
    "replaced secrets",
    sqlx::query!(
      "UPDATE variable_versions SET ciphertext = NULL
       WHERE ciphertext IS NOT NULL AND superseded_at < now() - interval '30 days'"
    )
    .execute(&state.db)
    .await,
  );
  step(
    failed,
    "email tokens",
    sqlx::query!("DELETE FROM email_tokens WHERE expires_at < now() - interval '7 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "SSO logins",
    sqlx::query!("DELETE FROM sso_logins WHERE expires_at < now() - interval '1 day'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "SAML replay marks",
    sqlx::query!("DELETE FROM saml_replay WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "MFA challenges",
    sqlx::query!("DELETE FROM mfa_challenges WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "respond tokens",
    sqlx::query!("DELETE FROM respond_tokens WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "passkey ceremonies",
    sqlx::query!("DELETE FROM passkey_ceremonies WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "spent passkey sign-ins",
    // A replica judges a sign-in's expiry by its own clock and this by the
    // database's, so a spent challenge stays ten minutes past its expiry: a
    // replica running slow cannot take a replay for a first use.
    sqlx::query!("DELETE FROM passkey_sign_ins_spent WHERE expires_at < now() - interval '10 minutes'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "network recovery passes",
    sqlx::query!("DELETE FROM network_recovery_passes WHERE expires_at < now()")
      .execute(&state.db)
      .await,
  );
  sweep_audit(state, failed).await;
}

/// The audit outbox: batches long delivered, destinations stuck for days or
/// over their cap paused, what they and removed ones will never be sent
/// deleted a batch at a time, and refusals past the allowlist's budget
/// written up once their hour is over.
async fn sweep_audit(state: &AppState, failed: &mut Vec<&'static str>) {
  step(
    failed,
    "delivered audit batches",
    sqlx::query!("DELETE FROM audit_batches WHERE delivered_at < now() - interval '30 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "stuck audit destinations",
    crate::audit_stream::pause_stuck(state).await,
  );
  step(
    failed,
    "dropped audit entries",
    crate::sweep::drain(5_000, || crate::audit_stream::purge(state)).await,
  );
  step(
    failed,
    "emptied audit batches and destinations",
    crate::audit_stream::forget_emptied(state).await,
  );
  step(
    failed,
    "suppressed network refusals",
    crate::network::summarize_suppressed(state).await,
  );
}

/// Sent mail and notifications, deleted channels and schedules, and
/// rollups past keeping.
async fn sweep_history(state: &AppState, failed: &mut Vec<&'static str>) {
  step(
    failed,
    "mail outbox",
    sqlx::query!("DELETE FROM mail_outbox WHERE status <> 'pending' AND created_at < now() - interval '30 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "notifications",
    in_batches(&state.shutdown, || async {
      sqlx::query!(
        "DELETE FROM notifications WHERE id IN (
           SELECT id FROM notifications WHERE status <> 'pending' AND created_at < now() - interval '30 days'
           LIMIT $1 FOR UPDATE SKIP LOCKED)",
        BATCH,
      )
      .execute(&state.db)
      .await
    })
    .await,
  );
  // A channel deleted 30 days ago is past restoring, and so are its
  // deliveries. Nothing references it: deleting it was refused while
  // anything did, and nothing can name a deleted channel since.
  step(
    failed,
    "deleted channels",
    sqlx::query!("DELETE FROM alert_channels WHERE deleted_at < now() - interval '30 days'")
      .execute(&state.db)
      .await,
  );
  // The same for a schedule: deleting one was refused while a policy paged it.
  step(
    failed,
    "deleted schedules",
    sqlx::query!("DELETE FROM on_call_schedules WHERE deleted_at < now() - interval '30 days'")
      .execute(&state.db)
      .await,
  );
  // One span per run adds up, and a heartbeat a minute; once sent, neither
  // has anything left to show.
  step(
    failed,
    "sent spans and heartbeats",
    in_batches(&state.shutdown, || async {
      sqlx::query!(
        "DELETE FROM notifications WHERE id IN (
           SELECT id FROM notifications WHERE event IN ('otlp.span', 'operator.heartbeat') AND status <> 'pending'
             AND created_at < now() - interval '1 day'
           LIMIT $1 FOR UPDATE SKIP LOCKED)",
        BATCH,
      )
      .execute(&state.db)
      .await
    })
    .await,
  );
  step(
    failed,
    "hourly stats",
    in_batches(&state.shutdown, || async {
      sqlx::query!(
        "DELETE FROM check_stats_hourly WHERE (check_id, hour, location_id) IN (
           SELECT check_id, hour, location_id FROM check_stats_hourly WHERE hour < now() - interval '400 days'
           LIMIT $1 FOR UPDATE SKIP LOCKED)",
        BATCH,
      )
      .execute(&state.db)
      .await
    })
    .await,
  );
  step(
    failed,
    "hourly metrics",
    in_batches(&state.shutdown, || async {
      sqlx::query!(
        "DELETE FROM check_metrics_hourly WHERE (check_id, name, hour, location_id) IN (
           SELECT check_id, name, hour, location_id FROM check_metrics_hourly WHERE hour < now() - interval '400 days'
           LIMIT $1 FOR UPDATE SKIP LOCKED)",
        BATCH,
      )
      .execute(&state.db)
      .await
    })
    .await,
  );
}

/// Batched retention pruning (`LIMIT 1000`, cooperative on shutdown) for
/// growth tables: status deliveries, closed runner connections, phone pages,
/// finished agent runs, expired/revoked share links, and expired invitations.
async fn sweep_growth_tables(state: &AppState, failed: &mut Vec<&'static str>) {
  // Static SQL with bound batch size (`BATCH = 1000`); no user input.
  let static_prunes: [(&'static str, &'static str); 5] = [
    (
      "status deliveries",
      "DELETE FROM status_deliveries WHERE id IN (
         SELECT id FROM status_deliveries
         WHERE status <> 'pending' AND created_at < now() - interval '30 days'
         LIMIT $1 FOR UPDATE SKIP LOCKED)",
    ),
    (
      "runner connections",
      "DELETE FROM runner_connections WHERE id IN (
         SELECT id FROM runner_connections
         WHERE disconnected_at < now() - interval '90 days'
         LIMIT $1 FOR UPDATE SKIP LOCKED)",
    ),
    (
      "phone pages",
      "DELETE FROM phone_pages WHERE id IN (
         SELECT id FROM phone_pages
         WHERE created_at < now() - interval '90 days'
         LIMIT $1 FOR UPDATE SKIP LOCKED)",
    ),
    (
      "share links",
      "DELETE FROM share_links WHERE id IN (
         SELECT id FROM share_links
         WHERE expires_at < now() - interval '30 days' OR revoked_at < now() - interval '30 days'
         LIMIT $1 FOR UPDATE SKIP LOCKED)",
    ),
    (
      "invitations",
      "DELETE FROM invitations WHERE id IN (
         SELECT id FROM invitations
         WHERE expires_at < now() - interval '30 days'
         LIMIT $1 FOR UPDATE SKIP LOCKED)",
    ),
  ];
  for (name, sql) in static_prunes {
    step(
      failed,
      name,
      in_batches(&state.shutdown, || async {
        sqlx::query(sql).bind(BATCH).execute(&state.db).await
      })
      .await,
    );
  }
  let retention_days = i32::try_from(state.config.retention_days).unwrap_or(i32::MAX);
  step(
    failed,
    "agent runs",
    in_batches(&state.shutdown, || async {
      sqlx::query!(
        "DELETE FROM agent_runs WHERE id IN (
           SELECT id FROM agent_runs
           WHERE status IN ('succeeded', 'failed', 'stopped', 'cancelled')
             AND coalesce(finished_at, updated_at) < now() - make_interval(days => $2)
           LIMIT $1 FOR UPDATE SKIP LOCKED)",
        BATCH,
        retention_days,
      )
      .execute(&state.db)
      .await
    })
    .await,
  );
}

/// Runs `delete`, which takes at most [`BATCH`] rows, until it takes fewer or
/// `cancel` is triggered between batches: one row per run or per check and
/// hour adds up to millions of rows, which one statement would hold locked
/// and in its snapshot together.
async fn in_batches<F, Fut>(cancel: &CancellationToken, mut delete: F) -> sqlx::Result<()>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = sqlx::Result<sqlx::postgres::PgQueryResult>>,
{
  let batch = u64::try_from(BATCH).unwrap_or(u64::MAX);
  loop {
    if cancel.is_cancelled() {
      return Ok(());
    }
    let deleted = delete().await?.rows_affected();
    if deleted < batch {
      return Ok(());
    }
  }
}

/// Finished jobs two days on, a batch at a time. A test's evidence belongs
/// to its job, so it goes with it; a suite unit's belongs to its run, which
/// outlives the job.
async fn delete_finished_jobs(state: &AppState) -> anyhow::Result<()> {
  loop {
    let jobs = sqlx::query!(
      "DELETE FROM jobs WHERE id IN (
         SELECT id FROM jobs WHERE status IN ('done', 'cancelled') AND scheduled_at < now() - interval '2 days'
           AND (metered_at IS NOT NULL OR finished_at IS NULL OR scheduled_at < now() - interval '7 days')
         LIMIT $1 FOR UPDATE SKIP LOCKED
       )
       RETURNING id, org_id, check_id, kind",
      BATCH,
    )
    .fetch_all(&state.db)
    .await?;
    for job in jobs.iter().filter(|job| job.check_id.is_none() && job.kind != "suite") {
      let prefix = Storage::artifact_key(job.org_id, None, job.id, "");
      if let Err(error) = state.storage.delete_prefix(&prefix).await {
        tracing::warn!(%error, prefix, "deleting a test's artifacts failed");
      }
    }
    if i64::try_from(jobs.len()).unwrap_or(i64::MAX) < BATCH {
      return Ok(());
    }
  }
}

/// What a recording made is kept in the check saved from it; a replay goes
/// with its session, kept or not: a session whose runner went before the
/// end may have put some of it up.
async fn delete_ended_sessions(state: &AppState) -> anyhow::Result<()> {
  let sessions =
    sqlx::query!("DELETE FROM browser_sessions WHERE ended_at < now() - interval '30 days' RETURNING org_id, id")
      .fetch_all(&state.db)
      .await?;
  for session in &sessions {
    let prefix = Storage::session_prefix(session.org_id, session.id);
    if let Err(error) = state.storage.delete_prefix(&prefix).await {
      tracing::warn!(%error, prefix, "deleting a session's replay failed");
    }
  }
  Ok(())
}

/// What tunnels leave behind: a week of streams, the rows of agents whose
/// replica died holding them, and ephemeral tunnels whose run's CLI went
/// away without closing them, closed after an hour without an agent and
/// deleted with their streams a week after.
async fn sweep_tunnels(state: &AppState, failed: &mut Vec<&'static str>) {
  step(
    failed,
    "tunnel streams",
    sqlx::query!("DELETE FROM tunnel_streams WHERE last_at < now() - interval '7 days'")
      .execute(&state.db)
      .await,
  );
  step(
    failed,
    "tunnel agents",
    sqlx::query!("DELETE FROM tunnel_agents WHERE seen_at < now() - interval '10 minutes'")
      .execute(&state.db)
      .await,
  );
  step(failed, "abandoned tunnels", close_abandoned_tunnels(state).await);
  step(
    failed,
    "closed tunnels",
    sqlx::query!("DELETE FROM tunnels WHERE closed_at < now() - interval '7 days'")
      .execute(&state.db)
      .await,
  );
}

async fn close_abandoned_tunnels(state: &AppState) -> anyhow::Result<()> {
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
      EventKind::TunnelUpdated,
      serde_json::json!({ "tunnelId": tunnel.id, "change": "closed" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// Each organization's retention for raw runs and its audit log: what its
/// plan allows, narrowed by its own data controls. Runs never outlive the
/// server's own retention, which drops whole partitions.
pub async fn apply_org_retention(state: &AppState) -> anyhow::Result<()> {
  trim_history(state).await?;
  let orgs = sqlx::query!(
    r#"SELECT o.id, coalesce(b.plan, 'free') AS "plan!", o.run_retention_days, o.audit_retention_days
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.deletion_requested_at IS NULL"#
  )
  .fetch_all(&state.db)
  .await?;
  let days = |value: Option<i32>| value.and_then(|days| u32::try_from(days).ok());
  for org in orgs {
    let limits = state.effective_limits(&org.plan).narrowed(&DataControls {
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
    let retention_cutoff = Utc::now() - chrono::Days::new(u64::from(suite_days));
    delete_suite_runs_before(state, org.id, retention_cutoff).await?;
    delete_change_events_before(state, org.id, retention_cutoff).await?;
    delete_audit_before(
      state,
      org.id,
      Utc::now() - chrono::Days::new(u64::from(limits.audit_days)),
    )
    .await?;
  }
  Ok(())
}

/// The hourly rollups a check's history is read from, which go with the
/// history at its organization's retention.
const ROLLUPS: [&str; 4] = [
  "check_stats_hourly",
  "check_metrics_hourly",
  "check_unjudged_hourly",
  "check_vitals_hourly",
];

/// Deletes each organization's hourly rollups past its run retention a
/// batch at a time, check by check through their keys.
async fn trim_history(state: &AppState) -> anyhow::Result<()> {
  let (plans, days) = history::retentions_for(state);
  let server = i32::try_from(state.config.retention_days).unwrap_or(i32::MAX);
  for table in ROLLUPS {
    loop {
      // The table is one of four names above.
      let deleted = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {table} WHERE (check_id, hour, location_id) IN (
           SELECT h.check_id, h.hour, h.location_id
           FROM checks c
           JOIN organizations o ON o.id = c.org_id
           LEFT JOIN organization_billing b ON b.org_id = o.id
           CROSS JOIN LATERAL (
             SELECT h.check_id, h.hour, h.location_id FROM {table} h
             WHERE h.check_id = c.id AND h.hour < now() - make_interval(days => least(
               coalesce((SELECT p.days FROM unnest($1::text[], $2::int[]) AS p(plan, days) WHERE p.plan = coalesce(b.plan, 'free')),
                        (SELECT p.days FROM unnest($1::text[], $2::int[]) AS p(plan, days) WHERE p.plan = 'free')),
               coalesce(o.run_retention_days, 2147483647), $3))
             LIMIT $4
           ) h
           LIMIT $4
         )"
      )))
      .bind(&plans)
      .bind(&days)
      .bind(server)
      .bind(BATCH)
      .execute(&state.db)
      .await?
      .rows_affected();
      if deleted < u64::try_from(BATCH).unwrap_or(u64::MAX) {
        break;
      }
    }
  }
  Ok(())
}

/// Deletes an organization's runs from before `cutoff` a batch at a time,
/// and queues the artifacts they point at for [`delete_expired_artifacts`],
/// which deletes them from the store outside any transaction.
pub async fn delete_runs_before(state: &AppState, org: Uuid, cutoff: DateTime<Utc>) -> anyhow::Result<usize> {
  let mut deleted = 0;
  loop {
    let mut tx = state.db.begin().await?;
    let runs = sqlx::query!(
      "DELETE FROM runs WHERE id IN (
         SELECT id FROM runs WHERE org_id = $1 AND id < uuid_floor($2) LIMIT $3 FOR UPDATE SKIP LOCKED
       ) RETURNING id, artifacts",
      org,
      cutoff,
      BATCH,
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
    expire_now(&mut tx, &keys).await?;
    tx.commit().await?;
    deleted += runs.len();
  }
}

/// Queues artifacts for deletion from the store at once.
async fn expire_now(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, keys: &[String]) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO artifact_expiry (key, expires_at) SELECT DISTINCT key, now() FROM unnest($1::text[]) AS key
     ON CONFLICT (key) DO UPDATE SET expires_at = least(artifact_expiry.expires_at, now())",
    keys,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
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
      let prefix = Storage::suite_prefix(org, *run);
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
      let key = Storage::blob_key(blob.org_id, &blob.digest);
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
    let key = Storage::manifest_key(manifest.org_id, &manifest.digest);
    if let Err(error) = state.storage.delete(&key).await {
      tracing::warn!(%error, key, "deleting a manifest failed");
    }
  }
  Ok(())
}

async fn delete_change_events_before(state: &AppState, org: Uuid, cutoff: DateTime<Utc>) -> sqlx::Result<u64> {
  let mut deleted = 0;
  loop {
    if state.shutdown.is_cancelled() {
      return Ok(deleted);
    }
    let batch = sqlx::query!(
      "DELETE FROM change_events WHERE id IN (
         SELECT id FROM change_events WHERE org_id = $1 AND occurred_at < $2
         LIMIT $3 FOR UPDATE SKIP LOCKED
       )",
      org,
      cutoff,
      BATCH,
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    deleted += batch;
    if batch < u64::try_from(BATCH).unwrap_or(u64::MAX) {
      return Ok(deleted);
    }
  }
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
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    if let Err(error) = purge_deleted_orgs(&state).await {
      tracing::error!(%error, "purging deleted organizations failed");
    }
    if state.shutdown.is_cancelled() {
      return;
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
/// by digest, and go once nothing names them (`sweep_blobs`). The store is
/// cleared before the transaction that deletes the rows begins, so no
/// transaction waits on it; a project past restoring gains nothing
/// meanwhile, and another replica clearing it too deletes nothing twice.
pub async fn purge_deleted_projects(state: &AppState) -> anyhow::Result<usize> {
  let restore_days = i32::try_from(crate::api::lifecycle::RESTORE_DAYS).unwrap_or(i32::MAX);
  let mut purged = 0;
  loop {
    let Some(project) = sqlx::query!(
      "SELECT id, org_id FROM projects WHERE deleted_at < now() - make_interval(days => $1)
       ORDER BY deleted_at LIMIT 1",
      restore_days,
    )
    .fetch_optional(&state.db)
    .await?
    else {
      return Ok(purged);
    };
    let (id, org) = (project.id, project.org_id);
    let checks = sqlx::query_scalar!("SELECT id FROM checks WHERE project_id = $1", id)
      .fetch_all(&state.db)
      .await?;
    let suite_runs = sqlx::query_scalar!("SELECT id FROM suite_runs WHERE project_id = $1", id)
      .fetch_all(&state.db)
      .await?;
    let sessions = sqlx::query_scalar!(
      "SELECT id FROM browser_sessions WHERE project_id = $1 AND evidence IS NOT NULL",
      id
    )
    .fetch_all(&state.db)
    .await?;
    let trials = sqlx::query_scalar!(
      "SELECT j.id FROM jobs j WHERE j.org_id = $1 AND j.check_id IS NULL AND j.kind <> 'suite' AND j.project_id = $2",
      org,
      id,
    )
    .fetch_all(&state.db)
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
    let mut tx = state.db.begin().await?;
    crate::allow_long(&mut *tx, PURGE_TIMEOUT).await?;
    let held = sqlx::query_scalar!(
      "SELECT id FROM projects WHERE id = $1 AND deleted_at < now() - make_interval(days => $2)
       FOR UPDATE SKIP LOCKED",
      id,
      restore_days,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if held.is_none() {
      // Another replica is deleting its rows.
      return Ok(purged);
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
/// next pass. As for a project, the store is cleared before the
/// transaction that deletes the rows begins.
pub async fn purge_deleted_orgs(state: &AppState) -> anyhow::Result<usize> {
  let mut purged = 0;
  loop {
    let Some(org) = sqlx::query_scalar!(
      "SELECT o.id FROM organizations o
       WHERE o.deletion_requested_at IS NOT NULL
         AND (o.deletion_requested_at < now() - interval '1 hour'
              OR (NOT EXISTS (SELECT 1 FROM notifications n WHERE n.org_id = o.id AND n.status = 'pending')
                  AND NOT EXISTS (SELECT 1 FROM audit_deliveries x JOIN audit_destinations d ON d.id = x.destination_id
                                  WHERE d.org_id = o.id AND d.enabled AND d.deleted_at IS NULL)))
       ORDER BY o.deletion_requested_at LIMIT 1"
    )
    .fetch_optional(&state.db)
    .await?
    else {
      return Ok(purged);
    };
    let prefix = format!("orgs/{org}");
    state.storage.delete_prefix(&prefix).await?;
    let mut tx = state.db.begin().await?;
    crate::allow_long(&mut *tx, PURGE_TIMEOUT).await?;
    let held = sqlx::query_scalar!(
      "SELECT id FROM organizations WHERE id = $1 AND deletion_requested_at IS NOT NULL FOR UPDATE SKIP LOCKED",
      org
    )
    .fetch_optional(&mut *tx)
    .await?;
    if held.is_none() {
      // Another replica is deleting its rows.
      return Ok(purged);
    }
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

/// The current week and the next eight always exist, so an insert never
/// finds no partition even if maintenance stalls for weeks.
pub async fn ensure_partitions(state: &AppState) -> anyhow::Result<()> {
  history::ensure_partitions(state).await
}

/// Drops whole partitions past the retention period, queueing the
/// artifacts their runs point at for deletion in the same transaction. A
/// partition a query is still reading is left for the next hour rather than
/// queueing every query on the table behind the drop.
async fn drop_expired_partitions(state: &AppState) -> anyhow::Result<()> {
  let cutoff = Utc::now() - chrono::Days::new(u64::from(state.config.retention_days));
  for partition in history::partitions(&state.db).await? {
    // The whole range must be past the cutoff, not just its start.
    if partition.ends > cutoff {
      continue;
    }
    if !history::retire(state, &partition.name).await? {
      tracing::warn!(
        partition = partition.name,
        "the sources a compaction detached for this partition are in use; dropping it next hour"
      );
      continue;
    }
    match drop_partition(state, &partition).await {
      Ok(()) => tracing::info!(partition = partition.name, "dropped expired runs partition"),
      Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(LOCK_NOT_AVAILABLE) => {
        tracing::warn!(
          partition = partition.name,
          "an expired runs partition is in use; dropping it next hour"
        );
      },
      Err(error) => return Err(error.into()),
    }
  }
  Ok(())
}

const LOCK_NOT_AVAILABLE: &str = "55P03";

async fn drop_partition(state: &AppState, partition: &history::Partition) -> sqlx::Result<()> {
  let (from, to) = (
    history::uuid_floor(partition.starts),
    history::uuid_floor(partition.ends),
  );
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT FROM set_config('lock_timeout', $1, true)", DROP_LOCK_TIMEOUT)
    .execute(&mut *tx)
    .await?;
  sqlx::query!(
    r#"INSERT INTO artifact_expiry (key, expires_at)
       SELECT DISTINCT a->>'key', now() FROM runs, jsonb_array_elements(artifacts) AS a
       WHERE id >= $1 AND id < $2 AND a ? 'key'
       ON CONFLICT (key) DO UPDATE SET expires_at = least(artifact_expiry.expires_at, now())"#,
    from,
    to,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!("DELETE FROM test_results WHERE run_id >= $1 AND run_id < $2", from, to)
    .execute(&mut *tx)
    .await?;
  // A table name cannot be bound; `partitions` read it from the catalog and
  // checked it names a runs partition.
  sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {}", partition.name)))
    .execute(&mut *tx)
    .await?;
  tx.commit().await
}

/// Traces, videos and screenshots past their plan's expiry, and whatever
/// else was queued for deletion. Their runs keep the manifest, marked
/// expired, so the page can say what was there. Each batch is claimed for
/// an hour and deleted from the store outside any transaction; a key the
/// store would not delete, or a replica that died holding the batch, comes
/// round again then.
pub async fn delete_expired_artifacts(state: &AppState) -> anyhow::Result<usize> {
  let mut deleted = 0;
  loop {
    let keys = sqlx::query_scalar!(
      "UPDATE artifact_expiry SET expires_at = now() + interval '1 hour'
       WHERE key IN (
         SELECT key FROM artifact_expiry WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED
       )
       RETURNING key"
    )
    .fetch_all(&state.db)
    .await?;
    if keys.is_empty() {
      return Ok(deleted);
    }
    let mut gone = Vec::with_capacity(keys.len());
    for key in keys {
      match state.storage.delete(&key).await {
        Ok(()) => gone.push(key),
        Err(error) => tracing::warn!(%error, key, "artifact delete failed; trying again in an hour"),
      }
    }
    sqlx::query!("DELETE FROM artifact_expiry WHERE key = ANY($1)", &gone)
      .execute(&state.db)
      .await?;
    deleted += gone.len();
  }
}
