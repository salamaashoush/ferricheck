//! What a run costs in Postgres: records HTTP runs of one check through the
//! engine's own path (`record_run`, the transaction a runner's report goes
//! through) on a database of its own, then prints the bytes each run takes
//! in its table and indexes, with and without the values it read. The
//! pricing model's storage figures come from here.
//!
//! `cargo run --release -p ferricheck-server --example storage -- [runs]`
//! with `FERRICHECK_STORAGE_DATABASE_URL` naming a Postgres server; a
//! million runs by default. The database is dropped after.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use chrono::Utc;
use clap::Parser;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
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

/// Writers at once: enough to keep a small Postgres busy.
const WRITERS: usize = 12;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
  let runs: usize = std::env::args().nth(1).map_or(Ok(1_000_000), |n| n.parse())?;
  let Ok(server) = std::env::var("FERRICHECK_STORAGE_DATABASE_URL") else {
    bail!("set FERRICHECK_STORAGE_DATABASE_URL to a Postgres server; a database is made there and dropped after");
  };
  let name = format!("ferricheck_storage_{}", Uuid::now_v7().simple());
  let admin = PgPool::connect(&server).await?;
  // Identifiers cannot be bound; the name is made above from a UUID.
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
    .execute(&admin)
    .await?;
  let mut url: url::Url = server.parse()?;
  url.set_path(&name);
  let pool = PgPoolOptions::new()
    .max_connections(u32::try_from(WRITERS + 4)?)
    .connect(url.as_str())
    .await?;
  let outcome = async {
    ferricheck_server::MIGRATOR.run(&pool).await?;
    measure(pool.clone(), runs).await
  }
  .await;
  pool.close().await;
  sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE {name} WITH (FORCE)")))
    .execute(&admin)
    .await?;
  outcome
}

async fn measure(pool: PgPool, runs: usize) -> anyhow::Result<()> {
  let args = Args::try_parse_from([
    "storage",
    "--database-url",
    "postgres://unused",
    "--secret-key",
    "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
    "--storage",
    "file:///tmp/ferricheck-storage-unused",
    "--email",
    "off",
  ])?;
  let state = AppState::new(pool.clone(), args.server)?;
  let (org, check, location) = seed(&pool).await?;
  let detail: RunDetail = serde_json::from_value(detail())?;
  let started = Instant::now();
  let mut writers = tokio::task::JoinSet::new();
  for writer in 0..WRITERS {
    let (state, detail) = (state.clone(), detail.clone());
    let share = runs / WRITERS + usize::from(writer < runs % WRITERS);
    writers.spawn(async move {
      for n in 0..share {
        // One run in two hundred fails, as a monitored API's do now and then.
        let status = if (n * WRITERS + writer) % 200 == 199 {
          RunStatus::Failed
        } else {
          RunStatus::Passed
        };
        record_run(&state, input(org, check, location, status, &detail)).await?;
      }
      anyhow::Ok(())
    });
  }
  let mut last = Instant::now();
  while let Some(done) = writers.join_next().await {
    done??;
    if last.elapsed() > Duration::from_secs(30) {
      println!(
        "{} writers left after {:.0} s",
        writers.len(),
        started.elapsed().as_secs_f64()
      );
      last = Instant::now();
    }
  }
  let seconds = started.elapsed().as_secs_f64();
  sqlx::raw_sql("VACUUM (FULL, ANALYZE) runs").execute(&pool).await?;
  let without = sizes(&pool).await?;
  sqlx::query("UPDATE runs SET readings = $1")
    .bind(readings())
    .execute(&pool)
    .await?;
  sqlx::raw_sql("VACUUM (FULL, ANALYZE) runs").execute(&pool).await?;
  let with = sizes(&pool).await?;
  let count: i64 = sqlx::query_scalar("SELECT count(*) FROM runs").fetch_one(&pool).await?;
  let per = |bytes: i64| bytes / count.max(1);
  println!(
    "{count} HTTP runs recorded in {seconds:.0} s ({:.0} a second)",
    f64::from(u32::try_from(count)?) / seconds
  );
  println!("| | table | indexes | total | bytes a run |");
  println!("|---|---|---|---|---|");
  for (label, size) in [("without readings", without), ("with readings", with)] {
    println!(
      "| {label} | {} | {} | {} | {} |",
      size.table,
      size.indexes,
      size.table + size.indexes,
      per(size.table + size.indexes)
    );
  }
  Ok(())
}

#[derive(Clone, Copy)]
struct Sizes {
  table: i64,
  indexes: i64,
}

/// Every partition of `runs`, heap and TOAST apart from indexes.
async fn sizes(pool: &PgPool) -> anyhow::Result<Sizes> {
  let (table, indexes): (i64, i64) = sqlx::query_as(
    "SELECT coalesce(sum(pg_table_size(inhrelid)), 0)::bigint, coalesce(sum(pg_indexes_size(inhrelid)), 0)::bigint
     FROM pg_inherits WHERE inhparent = 'runs'::regclass",
  )
  .fetch_one(pool)
  .await?;
  Ok(Sizes { table, indexes })
}

/// An organization with a project, a location and an HTTP check, written
/// as the API would leave them.
async fn seed(pool: &PgPool) -> anyhow::Result<(Uuid, Uuid, Uuid)> {
  let org: Uuid = sqlx::query_scalar("INSERT INTO organizations (name, slug) VALUES ('Acme', 'acme') RETURNING id")
    .fetch_one(pool)
    .await
    .context("an organization")?;
  let project: Uuid =
    sqlx::query_scalar("INSERT INTO projects (org_id, name, slug) VALUES ($1, 'Web', 'web') RETURNING id")
      .bind(org)
      .fetch_one(pool)
      .await
      .context("a project")?;
  let location: Uuid =
    sqlx::query_scalar("INSERT INTO locations (org_id, name, slug) VALUES ($1, 'EU West', 'eu-west') RETURNING id")
      .bind(org)
      .fetch_one(pool)
      .await
      .context("a location")?;
  let check: Uuid = sqlx::query_scalar(
    "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
     VALUES ($1, $2, 'API health', 'http', $3, 60, 10000) RETURNING id",
  )
  .bind(org)
  .bind(project)
  .bind(json!({ "url": "https://api.example.com/health",
                "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200" },
                               { "source": "response_time", "comparison": "less_than", "target": "1000" }] }))
  .fetch_one(pool)
  .await
  .context("a check")?;
  sqlx::query("INSERT INTO check_locations (check_id, location_id) VALUES ($1, $2)")
    .bind(check)
    .bind(location)
    .execute(pool)
    .await?;
  Ok((org, check, location))
}

fn input(org: Uuid, check: Uuid, location: Uuid, status: RunStatus, detail: &RunDetail) -> RunInput {
  RunInput {
    org_id: org,
    check_id: check,
    location_id: location,
    runner_id: None,
    job: None,
    trigger: Trigger::Schedule,
    attempt: 0,
    delivery: 0,
    retry_of: None,
    judged_location_id: None,
    missed_deadline: false,
    report: RunReport {
      status,
      started_at: Utc::now(),
      duration_ms: 182,
      error: status
        .is_failure()
        .then(|| "Expected status code equals 200, got 503".to_owned()),
      cause: None,
      detail: detail.clone(),
      artifacts: Vec::new(),
      trace: None,
      browser: None,
      results: None,
    },
  }
}

/// What an HTTP check's runner reports for an API's health endpoint: two
/// assertions, the phases' timings, the response's headers and its small
/// JSON body, and the exchange with its TLS certificate.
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

/// What a run that reads two values keeps of them: a secret's provenance,
/// never its value, and a plain value.
fn readings() -> serde_json::Value {
  json!({ "environment": "production", "values": [
    { "name": "API_TOKEN", "source": "project", "kind": "secret", "variableId": "0196f1a0-0000-7000-8000-000000000011",
      "version": 3, "setAt": "2026-10-01T09:00:00Z" },
    { "name": "BASE_URL", "source": "environment", "kind": "plain", "variableId": "0196f1a0-0000-7000-8000-000000000012",
      "version": 1, "setAt": "2026-09-14T12:00:00Z", "value": "https://api.example.com" },
  ] })
}
