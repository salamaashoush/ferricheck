//! What keeping a run's full row for the detail term costs to enforce:
//! seeds a week of HTTP runs past the detail term into a database of its
//! own, as runs recorded before the hourly history existed, then times the
//! backfill of their history and the week's compaction, how long a reader
//! of `runs` waited meanwhile, and the bytes before and after. The pricing
//! model's figures for compaction come from here.
//!
//! `cargo run --release -p ferricheck-server --example history -- [runs] [checks]`
//! with `FERRICHECK_STORAGE_DATABASE_URL` naming a Postgres server; a
//! million runs of 500 checks by default. The database is dropped after.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration as Elapsed, Instant};

use anyhow::{Context, bail};
use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};
use clap::Parser;
use ferricheck_server::engine::history::{self, Backfill};
use ferricheck_server::{AppState, ServerConfig};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[derive(Parser)]
struct Args {
  #[command(flatten)]
  server: ServerConfig,
}

/// Runs written by one statement while seeding.
const SEED_BATCH: i64 = 250_000;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
  let runs: i64 = std::env::args().nth(1).map_or(Ok(1_000_000), |n| n.parse())?;
  let checks: i64 = std::env::args().nth(2).map_or(Ok(500), |n| n.parse())?;
  let Ok(server) = std::env::var("FERRICHECK_STORAGE_DATABASE_URL") else {
    bail!("set FERRICHECK_STORAGE_DATABASE_URL to a Postgres server; a database is made there and dropped after");
  };
  let name = format!("ferricheck_history_{}", Uuid::now_v7().simple());
  let admin = PgPool::connect(&server).await?;
  // Identifiers cannot be bound; the name is made above from a UUID.
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
    .execute(&admin)
    .await?;
  let mut url: url::Url = server.parse()?;
  url.set_path(&name);
  let pool = PgPoolOptions::new().max_connections(8).connect(url.as_str()).await?;
  let outcome = async {
    ferricheck_server::MIGRATOR.run(&pool).await?;
    measure(pool.clone(), runs, checks).await
  }
  .await;
  pool.close().await;
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE {name} WITH (FORCE)")))
    .execute(&admin)
    .await?;
  outcome
}

async fn measure(pool: PgPool, runs: i64, checks: i64) -> anyhow::Result<()> {
  let args = Args::try_parse_from([
    "history",
    "--database-url",
    "postgres://unused",
    "--secret-key",
    "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
    "--storage",
    "file:///tmp/ferricheck-history-unused",
    "--email",
    "off",
  ])?;
  let state = AppState::new(pool.clone(), args.server)?;
  let week = seed(&pool, runs, checks).await?;

  let before = sizes(&pool, &week).await?;
  let started = Instant::now();
  let mut steps = 0;
  loop {
    match history::backfill_step(&state).await? {
      Backfill::More => steps += 1,
      Backfill::Done => break,
      other => bail!("the backfill stopped: {other:?}"),
    }
  }
  let backfill = started.elapsed().as_secs_f64();
  let marked: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE keep")
    .fetch_one(&pool)
    .await?;

  // A reader of runs throughout, as a run list would be, to see how long
  // the swap holds it up.
  let stop = Arc::new(AtomicBool::new(false));
  let slowest = Arc::new(AtomicU64::new(0));
  let reader = tokio::spawn(read_runs(pool.clone(), stop.clone(), slowest.clone()));
  let phases = tokio::spawn(watch(pool.clone()));
  let started = Instant::now();
  history::compact(&state, Elapsed::from_hours(4)).await?;
  let compaction = started.elapsed().as_secs_f64();
  stop.store(true, Ordering::Relaxed);
  reader.await??;
  let (row, ended) = phases.await??;
  let (created, verified, swapped) = row.context("the compaction was never seen")?;
  let kept_name = week.replacen("runs_", "runs_kept_", 1);
  let after = sizes(&pool, &kept_name).await?;
  let rollups: (i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM check_stats_hourly) + (SELECT count(*) FROM check_unjudged_hourly),
            (pg_total_relation_size('check_stats_hourly') + pg_total_relation_size('check_unjudged_hourly'))::bigint",
  )
  .fetch_one(&pool)
  .await?;

  let secs = |from: DateTime<Utc>, to: Option<DateTime<Utc>>| to.map(|to| (to - from).as_seconds_f64());
  let mb = |bytes: i64| bytes / 1_000_000;
  println!("{runs} runs of {checks} checks at two locations, a week past the detail term");
  println!(
    "| backfill | {backfill:.1} s in {steps} steps, {:.0} runs a second, {marked} runs marked either side of a change |",
    f64::from(u32::try_from(runs)?) / backfill
  );
  println!(
    "| compaction | {compaction:.1} s: copy and verify {:.1} s, swap {:.2} s, clear and drop {:.1} s |",
    secs(created, verified).unwrap_or_default(),
    verified
      .and_then(|verified| secs(verified, swapped))
      .unwrap_or_default(),
    swapped
      .map(|swapped| (ended - swapped).as_seconds_f64())
      .unwrap_or_default(),
  );
  println!(
    "| slowest run list read meanwhile | {:.1} ms |",
    f64::from(u32::try_from(slowest.load(Ordering::Relaxed))?) / 1000.0
  );
  println!(
    "| week partition | {} rows, {} MB table, {} MB indexes |",
    before.rows,
    mb(before.table),
    mb(before.indexes)
  );
  println!(
    "| kept partition | {} rows, {} MB table, {} MB indexes |",
    after.rows,
    mb(after.table),
    mb(after.indexes)
  );
  println!(
    "| hourly rollups | {} rows, {} MB, {} bytes a row |",
    rollups.0,
    mb(rollups.1),
    rollups.1 / rollups.0.max(1)
  );
  Ok(())
}

/// Reads a check's latest runs every 20 ms until `stop`, keeping the
/// slowest read in microseconds.
async fn read_runs(pool: PgPool, stop: Arc<AtomicBool>, slowest: Arc<AtomicU64>) -> anyhow::Result<()> {
  while !stop.load(Ordering::Relaxed) {
    let started = Instant::now();
    sqlx::query("SELECT id FROM runs WHERE check_id = (SELECT id FROM checks LIMIT 1) ORDER BY id DESC LIMIT 50")
      .fetch_all(&pool)
      .await?;
    let waited = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    slowest.fetch_max(waited, Ordering::Relaxed);
    tokio::time::sleep(Elapsed::from_millis(20)).await;
  }
  Ok(())
}

/// When the compaction was planned, verified and swapped in.
type Phases = (DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// The compaction's phases as last seen before its row went, and when it went.
async fn watch(pool: PgPool) -> anyhow::Result<(Option<Phases>, DateTime<Utc>)> {
  let mut last = None;
  loop {
    let row: Option<Phases> = sqlx::query_as("SELECT created_at, verified_at, swapped_at FROM run_compactions")
      .fetch_optional(&pool)
      .await?;
    match row {
      Some(row) => last = Some(row),
      None if last.is_some() => return Ok((last, Utc::now())),
      None => {},
    }
    tokio::time::sleep(Elapsed::from_millis(100)).await;
  }
}

struct Sizes {
  rows: i64,
  table: i64,
  indexes: i64,
}

async fn sizes(pool: &PgPool, table: &str) -> anyhow::Result<Sizes> {
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("ANALYZE {table}")))
    .execute(pool)
    .await?;
  let (rows, table, indexes): (i64, i64, i64) = sqlx::query_as(
    "SELECT (SELECT reltuples::bigint FROM pg_class WHERE oid = to_regclass($1)),
            pg_table_size(to_regclass($1))::bigint, pg_indexes_size(to_regclass($1))::bigint",
  )
  .bind(table)
  .fetch_one(pool)
  .await?;
  Ok(Sizes { rows, table, indexes })
}

/// A Team organization with `checks` HTTP checks at two locations, and a
/// week partition past the detail term holding `runs` of them evenly
/// spread, one in two hundred of each check and location failing, with the
/// judged rollup recording writes, as a database from before the history
/// kept the rest. Returns the week's name.
async fn seed(pool: &PgPool, runs: i64, checks: i64) -> anyhow::Result<String> {
  let org: Uuid = sqlx::query_scalar(
    "INSERT INTO organizations (name, slug, assigned_plan) VALUES ('Acme', 'acme', 'team') RETURNING id",
  )
  .fetch_one(pool)
  .await
  .context("an organization")?;
  let project: Uuid =
    sqlx::query_scalar("INSERT INTO projects (org_id, name, slug) VALUES ($1, 'Web', 'web') RETURNING id")
      .bind(org)
      .fetch_one(pool)
      .await?;
  let mut locations = Vec::new();
  for slug in ["eu-west", "us-east"] {
    let location: Uuid =
      sqlx::query_scalar("INSERT INTO locations (org_id, name, slug) VALUES ($1, $2, $2) RETURNING id")
        .bind(org)
        .bind(slug)
        .fetch_one(pool)
        .await?;
    locations.push(location);
  }
  sqlx::query(
    "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
     SELECT $1, $2, 'API ' || n, 'http', '{\"url\": \"https://api.example.com/health\"}', 30, 10000
     FROM generate_series(1, $3) AS n",
  )
  .bind(org)
  .bind(project)
  .bind(checks)
  .execute(pool)
  .await?;
  // The whole week before the first partition a new database has.
  let first = history::partitions(pool)
    .await?
    .first()
    .map_or_else(Utc::now, |partition| partition.starts)
    .date_naive()
    - Duration::days(7);
  let monday = first - Duration::days(i64::from(first.weekday().num_days_from_monday()));
  let starts = monday.and_time(NaiveTime::MIN).and_utc();
  let ends = starts + Duration::days(7);
  let week = format!("runs_{}_{}", starts.format("%Y%m%d"), ends.format("%Y%m%d"));
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
    "CREATE TABLE {week} PARTITION OF runs FOR VALUES FROM ('{}') TO ('{}')",
    history::uuid_floor(starts),
    history::uuid_floor(ends)
  )))
  .execute(pool)
  .await?;
  let step_ms = (ends - starts).num_milliseconds() / runs;
  let mut written = 0;
  let started = Instant::now();
  while written < runs {
    let batch = SEED_BATCH.min(runs - written);
    sqlx::query(
      "WITH c AS (SELECT array_agg(id ORDER BY id) AS ids FROM checks)
       INSERT INTO runs (id, org_id, check_id, location_id, trigger, status, started_at, duration_ms, error, detail,
                         readings)
       SELECT uuid_floor(at), $1, c.ids[(1 + n % array_length(c.ids, 1))::int], ($2::uuid[])[(1 + (n / array_length(c.ids, 1)) % 2)::int],
              'schedule', CASE WHEN (n / (2 * array_length(c.ids, 1))) % 200 = 199 THEN 'failed' ELSE 'passed' END, at - interval '182 milliseconds',
              182, CASE WHEN (n / (2 * array_length(c.ids, 1))) % 200 = 199 THEN 'Expected status code equals 200, got 503' END, $3, $4
       FROM c, generate_series($5::bigint, $6::bigint) AS n,
            LATERAL (SELECT $7::timestamptz + make_interval(secs => n * $8::float8 / 1000) AS at) t",
    )
    .bind(org)
    .bind(&locations)
    .bind(detail())
    .bind(readings())
    .bind(written)
    .bind(written + batch - 1)
    .bind(starts)
    .bind(step_ms)
    .execute(pool)
    .await?;
    written += batch;
    println!("seeded {written} runs in {:.0} s", started.elapsed().as_secs_f64());
  }
  // The judged rollup recording kept for them: every run judged.
  sqlx::query(
    "INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram)
     SELECT check_id, location_id, date_trunc('hour', started_at), count(*),
            count(*) FILTER (WHERE status = 'failed'), 0, sum(duration_ms),
            array_fill(0, ARRAY[8]) || count(*)::int || array_fill(0, ARRAY[16])
     FROM runs GROUP BY 1, 2, 3",
  )
  .execute(pool)
  .await?;
  sqlx::query("UPDATE run_history SET completed_at = NULL, legacy_before = now() - interval '2 days'")
    .execute(pool)
    .await?;
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("VACUUM ANALYZE {week}")))
    .execute(pool)
    .await?;
  Ok(week)
}

/// The run an HTTP check of an API's health endpoint reports, as the
/// storage example records it.
fn detail() -> serde_json::Value {
  let headers = json!([
    ["content-type", "application/json; charset=utf-8"],
    ["content-length", "86"],
    ["cache-control", "no-store"],
    ["date", "Sun, 15 Nov 2026 10:00:00 GMT"],
    ["server", "nginx"],
    ["strict-transport-security", "max-age=63072000; includeSubDomains"],
    ["x-request-id", "7f3c2a9e-4b1d-4c8a-9e2f-1a6b3c5d7e9f"],
    ["vary", "Accept-Encoding"],
  ]);
  let timings =
    json!({ "dnsMs": 4, "connectMs": 21, "tlsMs": 38, "firstByteMs": 112, "downloadMs": 2, "totalMs": 182 });
  json!({
    "assertions": [
      { "source": "status_code", "comparison": "equals", "target": "200", "actual": "200", "passed": true },
      { "source": "response_time", "comparison": "less_than", "target": "1000", "actual": "182", "passed": true },
    ],
    "timings": timings,
    "response": {
      "status": 200,
      "headers": headers,
      "bodyPreview": "{\"status\":\"ok\",\"version\":\"4.12.1\",\"database\":\"ok\",\"queue\":\"ok\",\"uptimeSeconds\":1284331}",
      "bodyBytes": 86,
      "certExpiresAt": "2027-02-01T00:00:00Z",
    },
    "exchange": {
      "request": { "method": "GET", "url": "https://api.example.com/health",
                   "headers": [["user-agent", "ferricheck/1.0"], ["accept", "*/*"]] },
      "hops": [{ "url": "https://api.example.com/health", "status": 200, "httpVersion": "HTTP/2",
                 "remoteAddress": "203.0.113.10:443", "timings": timings, "headers": headers }],
      "tls": { "protocol": "TLSv1.3", "cipher": "TLS_AES_128_GCM_SHA256", "subject": "CN=api.example.com",
               "issuer": "CN=R11, O=Let's Encrypt, C=US", "names": ["api.example.com"],
               "validFrom": "2026-11-03T00:00:00Z", "validTo": "2027-02-01T00:00:00Z" },
    },
  })
}

fn readings() -> serde_json::Value {
  json!({ "environment": "production", "values": [
    { "name": "API_TOKEN", "source": "project", "kind": "secret", "variableId": "0196f1a0-0000-7000-8000-000000000011",
      "version": 3, "setAt": "2026-10-01T09:00:00Z" },
    { "name": "BASE_URL", "source": "environment", "kind": "plain", "variableId": "0196f1a0-0000-7000-8000-000000000012",
      "version": 1, "setAt": "2026-09-14T12:00:00Z", "value": "https://api.example.com" },
  ] })
}
