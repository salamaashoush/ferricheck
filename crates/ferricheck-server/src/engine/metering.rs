//! Usage, accrued from each job's lifecycle rather than a tracker of its
//! own. Two loops, both safe in every replica:
//!
//! - The job meter claims finished jobs not yet counted, adds their worker
//!   time (from the lease that ran them to their end, split across the
//!   hours it spans) and their count to `usage_hourly`, and marks them, in
//!   one statement. A job is counted once whichever replica claims it.
//! - Closing an hour, once it is over and late commits have landed, writes
//!   the hour's concurrency per pool (the peak and the time-weighted slots
//!   held), the organization's peak of open sessions, and its results, and
//!   replaces whatever an earlier close of the same hour wrote.
//!
//! Closing an hour also hands billing the browser time on public locations
//! not yet reported (`billing::report`).
//!
//! Work the platform lost is never billed: a lease that lapsed is requeued
//! with its start forgotten, so only the delivery that ran the job to its
//! end is timed, and a job settled as the platform's failure counts only as
//! a platform job.

use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::state::AppState;

const BATCH: i64 = 1000;
/// How long after an hour ends it is closed: a job that finished inside it
/// is stamped with its transaction's start, which may commit a little later.
const CLOSE_LAG_SECONDS: f64 = 300.0;

pub async fn run_meter(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(30));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = meter(&state).await {
      tracing::error!(%error, "metering failed");
    }
  }
}

/// Counts every finished job not yet counted, then closes every hour due.
pub async fn meter(state: &AppState) -> sqlx::Result<()> {
  while accrue_jobs(state).await? >= BATCH {}
  while close_hour(state).await?.is_some() {}
  Ok(())
}

/// Counts one batch of finished jobs; returns how many it claimed. Each
/// organization whose browser time on a public location grew has its
/// allowance and spend limit judged again.
pub async fn accrue_jobs(state: &AppState) -> sqlx::Result<i64> {
  let (claimed, metered) = accrue(&state.db, BATCH, None).await?;
  if state.billing.configured() {
    for org in metered {
      if let Err(error) = crate::billing::meter::recompute(state, org).await {
        tracing::error!(%org, error = %format!("{error:#}"), "judging an organization's usage failed");
      }
    }
  }
  Ok(claimed)
}

/// Counts every finished job of `org` not yet counted, in the transaction
/// that deletes it, so its final report has the time of a job that ended
/// moments before. Jobs another replica's meter is counting are waited
/// for, so their time is in the rollup before the report reads it.
pub async fn accrue_org(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: uuid::Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "SELECT id FROM jobs WHERE org_id = $1 AND finished_at IS NOT NULL AND metered_at IS NULL FOR UPDATE",
    org
  )
  .fetch_all(&mut **tx)
  .await?;
  accrue(&mut **tx, i64::MAX, Some(org)).await?;
  Ok(())
}

/// Counts up to `limit` finished jobs, of `org` alone when given: how many
/// it claimed, and the organizations whose browser time on a public
/// location grew.
async fn accrue<'e, E>(executor: E, limit: i64, org: Option<uuid::Uuid>) -> sqlx::Result<(i64, Vec<uuid::Uuid>)>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let counted = sqlx::query!(
    r#"WITH claimed AS (
         SELECT id FROM jobs
         WHERE finished_at IS NOT NULL AND metered_at IS NULL AND ($2::uuid IS NULL OR org_id = $2)
         ORDER BY finished_at
         LIMIT $1
         FOR UPDATE SKIP LOCKED
       ),
       marked AS (
         UPDATE jobs j SET metered_at = now() FROM claimed c WHERE j.id = c.id
         RETURNING j.org_id, j.location_id, j.kind, coalesce(j.browser, '') AS browser, j.leased_at, j.finished_at,
                   j.platform_error
       ),
       counted AS (
         SELECT org_id, location_id, kind, browser, date_trunc('hour', finished_at) AS hour,
                count(*) FILTER (WHERE NOT platform_error) AS jobs, 0::numeric AS worker_ms,
                count(*) FILTER (WHERE platform_error) AS platform_jobs
         FROM marked WHERE leased_at IS NOT NULL
         GROUP BY 1, 2, 3, 4, 5
         UNION ALL
         SELECT m.org_id, m.location_id, m.kind, m.browser, h.hour, 0, sum(
                  extract(epoch FROM least(m.finished_at, h.hour + interval '1 hour') - greatest(m.leased_at, h.hour))
                  * 1000),
                0
         FROM marked m
         CROSS JOIN LATERAL generate_series(date_trunc('hour', m.leased_at), date_trunc('hour', m.finished_at),
                                            interval '1 hour') AS h(hour)
         WHERE m.leased_at IS NOT NULL AND NOT m.platform_error AND m.finished_at > m.leased_at
         GROUP BY 1, 2, 3, 4, 5
       ),
       summed AS (
         SELECT org_id, location_id, kind, browser, hour, sum(jobs) AS jobs, sum(worker_ms) AS worker_ms,
                sum(platform_jobs) AS platform_jobs
         FROM counted GROUP BY 1, 2, 3, 4, 5
       ),
       added AS (
         INSERT INTO usage_hourly (org_id, hour, location_id, public, kind, browser, jobs, worker_ms, platform_jobs)
         SELECT s.org_id, s.hour, s.location_id, l.org_id IS NULL, s.kind, s.browser, s.jobs::int,
                round(s.worker_ms)::bigint, s.platform_jobs::int
         FROM summed s JOIN locations l ON l.id = s.location_id
         -- Rows in key order, so two meters whose batches share hours take
         -- them in one order: in any other, each could hold a row the other
         -- waits for.
         ORDER BY s.org_id, s.hour, s.location_id, s.kind, s.browser
         ON CONFLICT (org_id, hour, location_id, kind, browser) DO UPDATE SET
           jobs = usage_hourly.jobs + EXCLUDED.jobs,
           worker_ms = usage_hourly.worker_ms + EXCLUDED.worker_ms,
           platform_jobs = usage_hourly.platform_jobs + EXCLUDED.platform_jobs
         RETURNING 1
       )
       SELECT (SELECT count(*) FROM marked) AS "claimed!",
              (SELECT array_agg(DISTINCT m.org_id) FROM marked m JOIN locations l ON l.id = m.location_id
               WHERE m.browser <> '' AND l.org_id IS NULL AND NOT m.platform_error) AS metered"#,
    limit,
    org,
  )
  .fetch_one(executor)
  .await?;
  Ok((counted.claimed, counted.metered.unwrap_or_default()))
}

/// Closes the oldest hour that is due and not closed; returns it.
pub async fn close_hour(state: &AppState) -> sqlx::Result<Option<DateTime<Utc>>> {
  open_hours(state).await?;
  let mut tx = state.db.begin().await?;
  let Some(hour) = sqlx::query_scalar!(
    "SELECT hour FROM usage_hours
     WHERE closed_at IS NULL AND hour + interval '1 hour' + make_interval(secs => $1) <= now()
     ORDER BY hour LIMIT 1
     FOR UPDATE SKIP LOCKED",
    CLOSE_LAG_SECONDS,
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(None);
  };
  write_hour(&mut tx, hour).await?;
  if state.billing.configured() {
    crate::billing::report::enqueue(&mut tx, hour, None).await?;
  }
  sqlx::query!("UPDATE usage_hours SET closed_at = now() WHERE hour = $1", hour)
    .execute(&mut *tx)
    .await?;
  tx.commit().await?;
  Ok(Some(hour))
}

/// Adds a row for every hour since the last one up to the last that is
/// over. Starting from nothing, from the previous hour: jobs are kept two
/// days, so older hours have nothing left to read.
async fn open_hours(state: &AppState) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO usage_hours (hour)
     SELECT generate_series(
       coalesce((SELECT max(hour) + interval '1 hour' FROM usage_hours),
                date_trunc('hour', now() - make_interval(secs => $1)) - interval '1 hour'),
       date_trunc('hour', now() - make_interval(secs => $1)) - interval '1 hour',
       interval '1 hour')
     ON CONFLICT (hour) DO NOTHING",
    CLOSE_LAG_SECONDS,
  )
  .execute(&state.db)
  .await?;
  Ok(())
}

/// The hour's concurrency and results, replacing any written before. Spans
/// are the jobs that held a slot during the hour, cut to it: finished ones
/// from their finish index, running ones from the active index.
async fn write_hour(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, hour: DateTime<Utc>) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM usage_pool_hourly WHERE hour = $1", hour)
    .execute(&mut **tx)
    .await?;
  sqlx::query!("DELETE FROM usage_org_hourly WHERE hour = $1", hour)
    .execute(&mut **tx)
    .await?;
  sqlx::query!(
    r#"WITH bounds AS (SELECT $1::timestamptz AS start, $1::timestamptz + interval '1 hour' AS stop),
       held AS (
         SELECT j.org_id, j.location_id, greatest(j.leased_at, b.start) AS s, least(j.finished_at, b.stop) AS e
         FROM jobs j, bounds b
         WHERE j.finished_at > b.start AND j.leased_at IS NOT NULL AND j.leased_at < b.stop
         UNION ALL
         SELECT j.org_id, j.location_id, greatest(j.leased_at, b.start), least(now(), b.stop)
         FROM jobs j, bounds b
         WHERE j.status IN ('offered', 'leased') AND j.leased_at IS NOT NULL AND j.leased_at < b.stop
       ),
       spans AS (SELECT * FROM held WHERE e > s),
       edges AS (
         SELECT org_id, location_id, s AS at, 1 AS delta FROM spans
         UNION ALL
         SELECT org_id, location_id, e, -1 FROM spans
       ),
       running AS (
         SELECT org_id, location_id,
                sum(delta) OVER (PARTITION BY org_id, location_id ORDER BY at, delta ROWS UNBOUNDED PRECEDING) AS n
         FROM edges
       ),
       peaks AS (SELECT org_id, location_id, max(n) AS peak FROM running GROUP BY 1, 2),
       totals AS (
         SELECT org_id, location_id, sum(extract(epoch FROM e - s) * 1000) AS slot_ms FROM spans GROUP BY 1, 2
       )
       INSERT INTO usage_pool_hourly (org_id, hour, location_id, public, peak_slots, slot_ms)
       SELECT t.org_id, $1, t.location_id, l.org_id IS NULL, p.peak::int, round(t.slot_ms)::bigint
       FROM totals t JOIN peaks p USING (org_id, location_id) JOIN locations l ON l.id = t.location_id"#,
    hour,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    r#"WITH bounds AS (SELECT $1::timestamptz AS start, $1::timestamptz + interval '1 hour' AS stop),
       sessions AS (
         SELECT j.org_id, greatest(j.leased_at, b.start) AS s, least(coalesce(j.finished_at, now()), b.stop) AS e
         FROM jobs j, bounds b
         WHERE j.kind = 'session' AND j.leased_at IS NOT NULL AND j.leased_at < b.stop
           AND (j.finished_at > b.start OR (j.finished_at IS NULL AND j.status IN ('offered', 'leased')))
       ),
       edges AS (
         SELECT org_id, s AS at, 1 AS delta FROM sessions WHERE e > s
         UNION ALL
         SELECT org_id, e, -1 FROM sessions WHERE e > s
       ),
       peaks AS (
         SELECT org_id, max(n) AS peak FROM (
           SELECT org_id, sum(delta) OVER (PARTITION BY org_id ORDER BY at, delta ROWS UNBOUNDED PRECEDING) AS n
           FROM edges) r
         GROUP BY org_id
       ),
       run_counts AS (
         SELECT org_id, count(*) AS n FROM runs, bounds b
         WHERE id >= uuid_floor(b.start) AND id < uuid_floor(b.stop) GROUP BY org_id
       ),
       result_counts AS (
         SELECT org_id, count(*) AS n FROM test_results, bounds b
         WHERE id >= uuid_floor(b.start) AND id < uuid_floor(b.stop) GROUP BY org_id
       ),
       orgs AS (SELECT org_id FROM peaks UNION SELECT org_id FROM run_counts UNION SELECT org_id FROM result_counts)
       INSERT INTO usage_org_hourly (org_id, hour, runs, test_results, peak_sessions)
       SELECT o.org_id, $1, coalesce(r.n, 0)::int, coalesce(t.n, 0)::int, coalesce(p.peak, 0)::int
       FROM orgs o JOIN organizations org ON org.id = o.org_id
       LEFT JOIN run_counts r USING (org_id) LEFT JOIN result_counts t USING (org_id)
       LEFT JOIN peaks p USING (org_id)"#,
    hour,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use uuid::Uuid;

  use super::accrue;

  /// Two meters whose batches share an organization's hour at forty
  /// locations, as two replicas' do: the first holds one location's row,
  /// the second's batch needs every row, and then the first needs the rest.
  /// Taken in one order the second waits at the row the first holds before
  /// it holds any; taken in another it holds rows the first then waits for.
  #[sqlx::test(migrator = "crate::MIGRATOR")]
  async fn two_meters_counting_the_same_hour_never_deadlock(pool: sqlx::PgPool) {
    // Fixed ids, so the order the rows would be written in without one is
    // the same on every run.
    let org = Uuid::from_u128(0x0002_0000_0000_0000_0000_0000_0001);
    sqlx::query("INSERT INTO organizations (id, slug, name) VALUES ($1, 'acme', 'Acme')")
      .bind(org)
      .execute(&pool)
      .await
      .unwrap();
    let project: Uuid =
      sqlx::query_scalar("INSERT INTO projects (org_id, slug, name) VALUES ($1, 'web', 'Web') RETURNING id")
        .bind(org)
        .fetch_one(&pool)
        .await
        .unwrap();
    let locations: Vec<Uuid> = (1..=40u128).map(|n| Uuid::from_u128((1 << 64) | n)).collect();
    sqlx::query(
      "INSERT INTO locations (id, org_id, slug, name) SELECT l, $2, 'l' || n, 'L' || n FROM unnest($1::uuid[]) WITH ORDINALITY AS t(l, n)",
    )
    .bind(&locations)
    .bind(org)
    .execute(&pool)
    .await
    .unwrap();
    // One job at the first location, then one at each, then one at each
    // but the first, finished in that order within one hour.
    let at: Vec<Uuid> = std::iter::once(locations[0])
      .chain(locations.iter().copied())
      .chain(locations[1..].iter().copied())
      .collect();
    sqlx::query(
      "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, status, leased_at, finished_at)
       SELECT $2, $3, l, 'trial', 'manual', '{}', 'done',
              date_trunc('hour', now()) - interval '2 hours' + make_interval(secs => n::float8),
              date_trunc('hour', now()) - interval '2 hours' + make_interval(secs => n::float8 + 0.5)
       FROM unnest($1::uuid[]) WITH ORDINALITY AS t(l, n)",
    )
    .bind(&at)
    .bind(org)
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();

    let mut first = pool.begin().await.unwrap();
    assert_eq!(accrue(&mut *first, 1, Some(org)).await.unwrap().0, 1);
    let second = tokio::spawn({
      let pool = pool.clone();
      async move {
        let mut tx = pool.begin().await?;
        let (claimed, _) = accrue(&mut *tx, 40, Some(org)).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(claimed)
      }
    });
    loop {
      let waiting: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                        WHERE datname = current_database() AND wait_event_type = 'Lock')",
      )
      .fetch_one(&pool)
      .await
      .unwrap();
      if waiting {
        break;
      }
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rest = accrue(&mut *first, 100, Some(org)).await;
    first.commit().await.unwrap();
    assert_eq!(rest.unwrap().0, 39, "the first meter counts the rest");
    assert_eq!(
      second.await.unwrap().unwrap(),
      40,
      "the second counts its batch once the first commits"
    );
    let jobs: i64 = sqlx::query_scalar("SELECT sum(jobs) FROM usage_hourly")
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(jobs, 80);
  }
}
