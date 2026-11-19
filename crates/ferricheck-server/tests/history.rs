#![cfg(test)]
//! A run's full row for the detail term, its check's history after it.
//!
//! Runs are recorded through the engine as they always are, with times
//! in the past; their ids are then moved back by the same days, into a
//! week partition made for them, so the week is past the detail term as it
//! would be had they been recorded then.

mod common;

use std::collections::BTreeSet;
use std::time::Duration as Elapsed;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, DurationRound, Utc};
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport, WebVitals};
use ferricheck_core::stats::{BUCKETS, bucket_of, quantile};
use ferricheck_core::{ErrorCause, RunStatus, Trigger};
use ferricheck_server::engine::history::{self, Backfill};
use ferricheck_server::engine::record::{RunInput, record_run};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// How far back the runs are moved.
const AGO: i64 = 66;

struct Setup {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  check: Uuid,
  locations: [Uuid; 2],
}

async fn setup(pool: PgPool, plan: &str, tweak: impl FnOnce(&mut ferricheck_server::config::ServerConfig)) -> Setup {
  let app = TestApp::with(pool, tweak);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = $2 WHERE slug = $1")
    .bind(&slug)
    .bind(plan)
    .execute(&app.state.db)
    .await
    .unwrap();
  let (office, _) = app.location(&cookie, &slug).await;
  let branch = app
    .post(
      &format!("/api/v1/orgs/{slug}/locations"),
      &cookie,
      json!({ "name": "Branch office" }),
    )
    .await;
  assert_eq!(branch.status, StatusCode::CREATED, "{}", branch.body);
  let branch = branch.body["id"].as_str().unwrap().to_owned();
  let check = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/checks"),
      &cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 60, "retries": 1, "degradedMs": 1000,
              "failureThreshold": 10, "config": { "url": "https://example.com/health" },
              "locations": [office, branch] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Setup {
    org,
    check: check.body["id"].as_str().unwrap().parse().unwrap(),
    locations: [office.parse().unwrap(), branch.parse().unwrap()],
    app,
    cookie,
    slug,
  }
}

/// One attempt of the check.
struct Attempt {
  location: Uuid,
  hour: i64,
  status: RunStatus,
  duration: u32,
  number: u16,
  retry_of: Option<Uuid>,
  cause: Option<ErrorCause>,
  vitals: Option<WebVitals>,
}

impl Attempt {
  fn new(location: Uuid, hour: i64, status: RunStatus, duration: u32) -> Self {
    Self {
      location,
      hour,
      status,
      duration,
      number: 0,
      retry_of: None,
      cause: None,
      vitals: None,
    }
  }
}

/// The start of the hours the runs are in, `AGO` days back.
fn base() -> DateTime<Utc> {
  (Utc::now() - Duration::days(AGO))
    .duration_trunc(Duration::days(1))
    .unwrap()
    + Duration::hours(2)
}

async fn record(setup: &Setup, attempt: Attempt) -> Uuid {
  record_on(setup, setup.check, attempt).await
}

async fn record_on(setup: &Setup, check: Uuid, attempt: Attempt) -> Uuid {
  let outcome = record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: check,
      location_id: attempt.location,
      runner_id: None,
      job: None,
      trigger: if attempt.retry_of.is_some() {
        Trigger::Retry
      } else {
        Trigger::Schedule
      },
      attempt: attempt.number,
      delivery: 0,
      retry_of: attempt.retry_of,
      judged_location_id: None,
      missed_deadline: false,
      report: RunReport {
        status: attempt.status,
        started_at: base() + Duration::hours(attempt.hour) + Duration::minutes(i64::from(attempt.duration % 50)),
        duration_ms: attempt.duration,
        error: attempt
          .status
          .is_failure()
          .then(|| "Expected status 200, got 503".to_owned()),
        cause: attempt.cause,
        detail: RunDetail {
          web_vitals: attempt.vitals,
          ..RunDetail::default()
        },
        artifacts: Vec::new(),
        trace: None,
        browser: None,
        results: None,
      },
    },
  )
  .await
  .unwrap();
  assert!(!outcome.run_id.is_nil());
  outcome.run_id
}

fn vitals(lcp: f64, fcp: f64) -> WebVitals {
  WebVitals {
    lcp_ms: Some(lcp),
    fcp_ms: Some(fcp),
    cls: Some(0.02),
    ttfb_ms: None,
    load_ms: Some(lcp + 200.0),
    requests: 31,
    transfer_bytes: 412_000,
  }
}

/// Passes, a slow pass, flakes, failures retried and not, a platform error
/// and Web Vitals at two locations, so every figure has something to count.
async fn record_history(setup: &Setup) {
  use RunStatus::{Error, Failed, Passed};
  let [office, branch] = setup.locations;
  record(setup, Attempt::new(office, 0, Passed, 120)).await;
  record(
    setup,
    Attempt {
      vitals: Some(vitals(1830.0, 640.0)),
      ..Attempt::new(office, 0, Passed, 340)
    },
  )
  .await;
  record(
    setup,
    Attempt {
      vitals: Some(vitals(2410.0, 910.0)),
      ..Attempt::new(office, 0, Passed, 95)
    },
  )
  .await;
  let flaked = record(setup, Attempt::new(office, 1, Failed, 3000)).await;
  record(
    setup,
    Attempt {
      number: 1,
      retry_of: Some(flaked),
      ..Attempt::new(office, 1, Passed, 88)
    },
  )
  .await;
  record(setup, Attempt::new(office, 1, Passed, 1500)).await;
  let failed = record(setup, Attempt::new(office, 2, Failed, 10_000)).await;
  record(
    setup,
    Attempt {
      number: 1,
      retry_of: Some(failed),
      ..Attempt::new(office, 2, Failed, 9_800)
    },
  )
  .await;
  record(setup, Attempt::new(office, 2, Passed, 140)).await;
  record(setup, Attempt::new(office, 3, Passed, 133)).await;
  record(
    setup,
    Attempt {
      cause: Some(ErrorCause::Platform),
      ..Attempt::new(branch, 0, Error, 0)
    },
  )
  .await;
  for (hour, duration) in [(0, 61), (0, 72), (1, 64), (3, 2500), (3, 80), (3, 77)] {
    record(setup, Attempt::new(branch, hour, Passed, duration)).await;
  }
}

/// Moves every run of the check `AGO` days back, into a partition of its
/// own: its ids and the ids that name it.
async fn age(pool: &PgPool) -> String {
  let starts = (Utc::now() - Duration::days(AGO + 1))
    .duration_trunc(Duration::days(1))
    .unwrap();
  let ends = starts + Duration::days(3);
  let name = format!("runs_{}_{}", starts.format("%Y%m%d"), ends.format("%Y%m%d"));
  sqlx::query(sqlx::AssertSqlSafe(format!(
    "CREATE TABLE {name} PARTITION OF runs FOR VALUES FROM ('{}') TO ('{}')",
    history::uuid_floor(starts),
    history::uuid_floor(ends)
  )))
  .execute(pool)
  .await
  .unwrap();
  for statement in [
    "CREATE FUNCTION aged(id uuid) RETURNS uuid LANGUAGE sql IMMUTABLE AS $$
       SELECT (lpad(to_hex(('x' || substr(h, 1, 12))::bit(48)::bigint - 66::bigint * 86400000), 12, '0')
               || substr(h, 13))::uuid
       FROM (SELECT replace(id::text, '-', '') AS h) AS t
     $$",
    "UPDATE runs SET id = aged(id), retry_of = aged(retry_of)",
    "UPDATE check_state SET last_run_id = aged(last_run_id)",
  ] {
    sqlx::query(statement).execute(pool).await.unwrap();
  }
  name
}

/// The figures a check's page, reports and usage show, computed from the
/// runs themselves: what a rollup must carry to answer as they did.
#[derive(Debug, PartialEq)]
struct Figures {
  runs: i64,
  failures: i64,
  degraded: i64,
  flaky: i64,
  uptime: Option<f64>,
  avg_ms: Option<f64>,
  p50_ms: Option<f64>,
  p95_ms: Option<f64>,
  p99_ms: Option<f64>,
  every_run: i64,
  run_seconds: i64,
}

/// From the runs: judged runs are those neither the platform's errors nor
/// an attempt a retry judged (one the next attempt of its chain follows).
async fn from_runs(pool: &PgPool, check: Uuid, location: Option<Uuid>) -> Figures {
  let rows: Vec<(String, i32, bool)> = sqlx::query_as(
    "SELECT r.status, r.duration_ms, r.flaky FROM runs r
     WHERE r.check_id = $1 AND ($2::uuid IS NULL OR r.location_id = $2)
       AND r.error_cause IS DISTINCT FROM 'platform'
       AND NOT EXISTS (SELECT 1 FROM runs n WHERE n.retry_of = r.id AND n.attempt = r.attempt + 1)",
  )
  .bind(check)
  .bind(location)
  .fetch_all(pool)
  .await
  .unwrap();
  let (every_run, run_ms): (i64, i64) = sqlx::query_as(
    "SELECT count(*), coalesce(sum(duration_ms), 0)::bigint FROM runs WHERE check_id = $1
       AND ($2::uuid IS NULL OR location_id = $2)",
  )
  .bind(check)
  .bind(location)
  .fetch_one(pool)
  .await
  .unwrap();
  let mut histogram = [0_u32; BUCKETS];
  let mut sum = 0_i64;
  for (_, duration, _) in &rows {
    histogram[bucket_of(u32::try_from(*duration).unwrap())] += 1;
    sum += i64::from(*duration);
  }
  let runs = u32::try_from(rows.len()).unwrap();
  let failures = rows
    .iter()
    .filter(|(status, ..)| status == "failed" || status == "error")
    .count();
  let failures = u32::try_from(failures).unwrap();
  Figures {
    runs: i64::from(runs),
    failures: i64::from(failures),
    degraded: i64::try_from(rows.iter().filter(|(status, ..)| status == "degraded").count()).unwrap(),
    flaky: i64::try_from(rows.iter().filter(|(_, _, flaky)| *flaky).count()).unwrap(),
    uptime: (runs > 0).then(|| 100.0 * f64::from(runs - failures) / f64::from(runs)),
    avg_ms: (runs > 0).then(|| f64::from(u32::try_from(sum / i64::from(runs)).unwrap())),
    p50_ms: quantile(&histogram, 0.5),
    p95_ms: quantile(&histogram, 0.95),
    p99_ms: quantile(&histogram, 0.99),
    every_run,
    run_seconds: run_ms / 1000,
  }
}

/// From the rollups, through the API a person or an integration reads.
async fn from_rollups(setup: &Setup, location: Option<Uuid>) -> Figures {
  let base = format!("/api/v1/orgs/{}/projects/web/checks/{}", setup.slug, setup.check);
  let stats = setup.app.get(&format!("{base}/stats?window=90d"), &setup.cookie).await;
  assert_eq!(stats.status, StatusCode::OK, "{}", stats.body);
  let figures: Value = match location {
    None => stats.body["total"].clone(),
    Some(location) => stats.body["locations"]
      .as_array()
      .unwrap()
      .iter()
      .find(|l| l["locationId"] == location.to_string())
      .cloned()
      .unwrap(),
  };
  let day = |at: DateTime<Utc>| at.format("%Y-%m-%d").to_string();
  let usage = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/usage/projects?from={}&to={}",
        setup.slug,
        day(base_day() - Duration::days(2)),
        day(base_day() + Duration::days(2))
      ),
      &setup.cookie,
    )
    .await;
  assert_eq!(usage.status, StatusCode::OK, "{}", usage.body);
  let (every_run, run_seconds) = match location {
    None => (
      usage.body["items"][0]["runs"].as_i64().unwrap(),
      usage.body["items"][0]["runSeconds"].as_i64().unwrap(),
    ),
    Some(location) => {
      let (stats, unjudged): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(sum(runs), 0) FROM check_stats_hourly WHERE check_id = $1 AND location_id = $2)::bigint,
                (SELECT coalesce(sum(runs), 0) FROM check_unjudged_hourly WHERE check_id = $1 AND location_id = $2)::bigint",
      )
      .bind(setup.check)
      .bind(location)
      .fetch_one(&setup.app.state.db)
      .await
      .unwrap();
      (stats + unjudged, -1)
    },
  };
  Figures {
    runs: figures["runs"].as_i64().unwrap(),
    failures: figures["failures"].as_i64().unwrap(),
    degraded: figures["degraded"].as_i64().unwrap(),
    flaky: figures["flaky"].as_i64().unwrap(),
    uptime: figures["uptime"].as_f64(),
    avg_ms: figures["avgMs"].as_f64(),
    p50_ms: figures["p50Ms"].as_f64(),
    p95_ms: figures["p95Ms"].as_f64(),
    p99_ms: figures["p99Ms"].as_f64(),
    every_run,
    run_seconds,
  }
}

fn base_day() -> DateTime<Utc> {
  base().duration_trunc(Duration::days(1)).unwrap()
}

/// The hourly Web Vitals means the check page charts past the detail term,
/// from the runs.
async fn vitals_from_runs(pool: &PgPool, check: Uuid) -> Vec<(DateTime<Utc>, Uuid, f64, f64, i64)> {
  sqlx::query_as(
    "SELECT date_trunc('hour', started_at), location_id, avg((detail->'webVitals'->>'lcpMs')::float8),
            avg((detail->'webVitals'->>'fcpMs')::float8), count(*)
     FROM runs WHERE check_id = $1 AND jsonb_typeof(detail->'webVitals') = 'object'
     GROUP BY 1, 2 ORDER BY 1, 2",
  )
  .bind(check)
  .fetch_all(pool)
  .await
  .unwrap()
}

async fn vitals_from_api(setup: &Setup) -> Vec<(DateTime<Utc>, Uuid, f64, f64, i64)> {
  let points = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/checks/{}/vitals?window=90d",
        setup.slug, setup.check
      ),
      &setup.cookie,
    )
    .await;
  assert_eq!(points.status, StatusCode::OK, "{}", points.body);
  points.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|point| {
      assert!(point["runId"].is_null(), "past the detail term each point is an hour");
      (
        point["at"].as_str().unwrap().parse().unwrap(),
        point["locationId"].as_str().unwrap().parse().unwrap(),
        point["vitals"]["lcpMs"].as_f64().unwrap(),
        point["vitals"]["fcpMs"].as_f64().unwrap(),
        point["runs"].as_i64().unwrap(),
      )
    })
    .collect()
}

/// The runs a compaction keeps: failures but the platform's, flaky passes,
/// and those either side of a change of status.
async fn kept(pool: &PgPool, check: Uuid) -> BTreeSet<Uuid> {
  sqlx::query_scalar(
    "SELECT id FROM runs WHERE check_id = $1
       AND (keep OR flaky OR status = 'failed' OR (status = 'error' AND error_cause IS DISTINCT FROM 'platform'))",
  )
  .bind(check)
  .fetch_all(pool)
  .await
  .unwrap()
  .into_iter()
  .collect()
}

async fn all_runs(pool: &PgPool, check: Uuid) -> BTreeSet<Uuid> {
  sqlx::query_scalar("SELECT id FROM runs WHERE check_id = $1")
    .bind(check)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

async fn partition_names(pool: &PgPool) -> Vec<String> {
  history::partitions(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|p| p.name)
    .collect()
}

async fn compact(setup: &Setup) {
  history::compact(&setup.app.state, Elapsed::from_secs(120))
    .await
    .unwrap();
}

/// Every figure read past the detail term (counts, uptime, latency
/// percentiles, every run's count and time, Web Vitals) is computed from
/// the runs and from the rollups over the same data, before the runs that
/// are not kept go; the two agree, and still agree once they have gone.
/// The failures and the runs either side of each change of status survive.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn rollups_answer_as_the_runs_did_before_and_after_they_go(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let week = age(&pool).await;
  let [office, branch] = setup.locations;

  let raw = from_runs(&pool, setup.check, None).await;
  assert_eq!(
    (raw.runs, raw.failures, raw.degraded, raw.flaky, raw.every_run),
    (14, 1, 2, 1, 17),
    "the scenario counts what it means to: {raw:?}"
  );
  let rolled = from_rollups(&setup, None).await;
  assert_eq!(rolled, raw, "the whole check");
  for location in [office, branch] {
    let mut raw = from_runs(&pool, setup.check, Some(location)).await;
    raw.run_seconds = -1;
    assert_eq!(from_rollups(&setup, Some(location)).await, raw, "at {location}");
  }
  let raw_vitals = vitals_from_runs(&pool, setup.check).await;
  assert_eq!(raw_vitals.len(), 1);
  assert_eq!(vitals_from_api(&setup).await, raw_vitals);

  let keep = kept(&pool, setup.check).await;
  let before = all_runs(&pool, setup.check).await;
  compact(&setup).await;
  let names = partition_names(&pool).await;
  assert!(!names.contains(&week), "the week went: {names:?}");
  let kept_week = week.replacen("runs_", "runs_kept_", 1);
  assert!(names.contains(&kept_week), "its kept runs took its place: {names:?}");

  let after = all_runs(&pool, setup.check).await;
  assert_eq!(after, keep, "exactly the kept runs are left");
  assert!(after.len() < before.len(), "passing runs past the detail term went");
  let changes: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE check_id = $1 AND keep AND status = 'passed'")
    .bind(setup.check)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(changes, 4, "passes either side of a change of status are kept");

  assert_eq!(
    from_rollups(&setup, None).await,
    raw,
    "the same figures once the runs went"
  );
  assert_eq!(vitals_from_api(&setup).await, raw_vitals);
  let history = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/checks/{}/history",
        setup.slug, setup.check
      ),
      &setup.cookie,
    )
    .await;
  assert_eq!(history.status, StatusCode::OK, "{}", history.body);
  let hours = history.body["items"].as_array().unwrap();
  assert_eq!(hours.len(), 4, "{}", history.body);
  let judged: i64 = hours.iter().map(|hour| hour["runs"].as_i64().unwrap()).sum();
  let not_judged: i64 = hours.iter().map(|hour| hour["notJudged"].as_i64().unwrap()).sum();
  assert_eq!((judged, not_judged), (raw.runs, raw.every_run - raw.runs));
}

/// Until the runs from before this release are backfilled nothing is
/// compacted; a backfill stopped part way resumes where it stopped, not
/// from the start; and a rollup short of its runs is completed before the
/// runs go.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_interrupted_backfill_resumes_and_compaction_waits_for_it(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let second = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", setup.slug),
      &setup.cookie,
      json!({ "name": "Login", "kind": "http", "intervalSeconds": 60,
              "config": { "url": "https://example.com/login" }, "locations": [setup.locations[0]] }),
    )
    .await;
  assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
  let week = age(&pool).await;
  let raw = from_runs(&pool, setup.check, None).await;
  let recorded_keep = kept(&pool, setup.check).await;
  let unjudged: Vec<(Uuid, DateTime<Utc>, i32, i64)> = sqlx::query_as(
    "SELECT location_id, hour, runs, duration_sum FROM check_unjudged_hourly WHERE check_id = $1 ORDER BY 1, 2",
  )
  .bind(setup.check)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_ne!(unjudged.len(), 0);

  // As a database from before this release holds them: no rollup of the
  // runs not judged nor of Web Vitals, and no change of status marked.
  for statement in [
    "DELETE FROM check_unjudged_hourly",
    "DELETE FROM check_vitals_hourly",
    "UPDATE runs SET keep = false",
    "UPDATE run_history SET completed_at = NULL, legacy_before = now() - interval '2 days'",
  ] {
    sqlx::query(statement).execute(&pool).await.unwrap();
  }
  compact(&setup).await;
  assert!(
    partition_names(&pool).await.contains(&week),
    "nothing is compacted first"
  );
  let usage = from_rollups(&setup, None).await;
  assert_eq!(
    (usage.every_run, usage.run_seconds),
    (raw.every_run, raw.run_seconds),
    "usage counts the runs themselves meanwhile"
  );

  assert_eq!(history::backfill_step(&setup.app.state).await.unwrap(), Backfill::More);
  let cursor = || async {
    sqlx::query_as::<_, (Option<Uuid>, Option<DateTime<Utc>>)>("SELECT backfill_check, backfill_from FROM run_history")
      .fetch_one(&pool)
      .await
      .unwrap()
  };
  let (first_check, first_from) = cursor().await;
  assert_eq!(first_check, Some(setup.check), "checks are backfilled in id order");
  // Stopped here, as a replica going away would, and taken up again.
  assert_eq!(history::backfill_step(&setup.app.state).await.unwrap(), Backfill::More);
  let (check, from) = cursor().await;
  assert_eq!(check, first_check, "the same check");
  assert!(
    from > first_from,
    "from where it stopped: {from:?} after {first_from:?}"
  );
  compact(&setup).await;
  assert!(partition_names(&pool).await.contains(&week), "nor while it runs");

  let mut steps = 0;
  while history::backfill_step(&setup.app.state).await.unwrap() == Backfill::More {
    steps += 1;
    assert!(steps < 100, "the backfill ends");
  }
  assert!(history::backfilled(&pool).await.unwrap());
  let restored: Vec<(Uuid, DateTime<Utc>, i32, i64)> = sqlx::query_as(
    "SELECT location_id, hour, runs, duration_sum FROM check_unjudged_hourly WHERE check_id = $1 ORDER BY 1, 2",
  )
  .bind(setup.check)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(restored, unjudged, "the backfill counts what recording counted");
  let marked = kept(&pool, setup.check).await;
  assert!(
    marked.is_superset(&recorded_keep),
    "every run kept when recorded is kept when backfilled"
  );

  // A rollup short of its runs, as one written by a replica of the release
  // before would be, is completed before they go.
  sqlx::query("DELETE FROM check_unjudged_hourly WHERE check_id = $1")
    .bind(setup.check)
    .execute(&pool)
    .await
    .unwrap();
  compact(&setup).await;
  assert!(
    !partition_names(&pool).await.contains(&week),
    "compacted once backfilled"
  );
  let completed: Vec<(Uuid, DateTime<Utc>, i32, i64)> = sqlx::query_as(
    "SELECT location_id, hour, runs, duration_sum FROM check_unjudged_hourly WHERE check_id = $1 ORDER BY 1, 2",
  )
  .bind(setup.check)
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(completed, unjudged);
  let after = from_rollups(&setup, None).await;
  assert_eq!(after, raw, "the figures stand once the runs went");
  assert_eq!(all_runs(&pool, setup.check).await, marked);
}

/// A server that keeps every run for its whole retention deletes nothing
/// before it: the week stays as it is.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_server_keeping_every_run_for_its_retention_compacts_nothing(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |config| config.run_detail_days = 90).await;
  record_history(&setup).await;
  let week = age(&pool).await;
  let before = all_runs(&pool, setup.check).await;
  compact(&setup).await;
  ferricheck_server::engine::maintenance::maintain(&setup.app.state)
    .await
    .unwrap();
  assert!(partition_names(&pool).await.contains(&week));
  assert_eq!(all_runs(&pool, setup.check).await, before, "every run is kept");
  let catalogue = setup.app.get("/api/v1/public/plans", &setup.cookie).await;
  let free = &catalogue.body["plans"][0]["limits"];
  assert_eq!(
    (free["retentionDays"].as_i64(), free["runDetailDays"].as_i64()),
    (Some(30), Some(30)),
    "never past a plan's retention"
  );
  let team = &catalogue.body["plans"][2]["limits"];
  assert_eq!(team["runDetailDays"], 90);
}

/// A partition made before the kept runs' index, as every month of a
/// database from before this release is, gets its share of it, built
/// without blocking its writes, and is compacted like any week.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_partition_from_before_the_kept_index_is_indexed_then_compacted(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let index = "CREATE INDEX runs_kept ON ONLY runs (id) WHERE keep OR status IN ('failed', 'error') OR flaky";
  sqlx::query("DROP INDEX runs_kept").execute(&pool).await.unwrap();
  let week = age(&pool).await;
  sqlx::query(index).execute(&pool).await.unwrap();
  let indexed = || async {
    sqlx::query_scalar::<_, bool>(
      "SELECT EXISTS (SELECT 1 FROM pg_index x JOIN pg_inherits i ON i.inhrelid = x.indexrelid
                      WHERE i.inhparent = 'runs_kept'::regclass AND x.indisvalid)",
    )
    .fetch_one(&pool)
    .await
    .unwrap()
  };
  assert!(!indexed().await, "the aged week has no share of the index");
  let keep = kept(&pool, setup.check).await;
  compact(&setup).await;
  assert!(!partition_names(&pool).await.contains(&week));
  assert_eq!(all_runs(&pool, setup.check).await, keep);
}

/// An organization whose history ends with the detail term keeps nothing
/// past it, failures included.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_history_no_longer_than_the_detail_term_keeps_nothing_past_it(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  sqlx::query("UPDATE organizations SET run_retention_days = 30 WHERE id = $1")
    .bind(setup.org)
    .execute(&pool)
    .await
    .unwrap();
  age(&pool).await;
  compact(&setup).await;
  assert!(all_runs(&pool, setup.check).await.is_empty());
}

/// Kept weeks of one 28-day block become one partition once the block is
/// past the detail term, with every run they held.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn kept_weeks_are_merged_into_one_partition(pool: PgPool) {
  let setup = setup(pool.clone(), "enterprise", |config| config.retention_days = 400).await;
  let (block, weeks) = two_weeks(&setup, &pool).await;
  compact(&setup).await;
  compact(&setup).await;
  let names = partition_names(&pool).await;
  let merged = format!(
    "runs_kept_{}_{}",
    block.format("%Y%m%d"),
    (block + Duration::days(14)).format("%Y%m%d")
  );
  assert!(names.contains(&merged), "{names:?}");
  for week in &weeks {
    assert!(
      !names.iter().any(|name| name.ends_with(&week["runs_".len()..])),
      "{names:?}"
    );
  }
  let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE check_id = $1")
    .bind(setup.check)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(failures, 4, "the failures of both weeks");
}

/// Two adjacent weeks at the start of a 28-day block four months back, each
/// with two failures and a pass of the check. Returns the block's start and
/// the weeks' names.
async fn two_weeks(setup: &Setup, pool: &PgPool) -> (DateTime<Utc>, Vec<String>) {
  let block = {
    let epoch = DateTime::parse_from_rfc3339("1970-01-05T00:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let at = Utc::now() - Duration::days(120);
    epoch + Duration::days((at - epoch).num_days().div_euclid(28) * 28)
  };
  let mut weeks = Vec::new();
  for week in 0..2 {
    let starts = block + Duration::days(7 * week);
    let ends = starts + Duration::days(7);
    let name = format!("runs_{}_{}", starts.format("%Y%m%d"), ends.format("%Y%m%d"));
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "CREATE TABLE {name} PARTITION OF runs FOR VALUES FROM ('{}') TO ('{}')",
      history::uuid_floor(starts),
      history::uuid_floor(ends)
    )))
    .execute(pool)
    .await
    .unwrap();
    for (offset, status) in [(1, "failed"), (2, "passed"), (3, "failed")] {
      sqlx::query(
        "INSERT INTO runs (id, org_id, check_id, location_id, trigger, status, started_at, duration_ms)
         VALUES (uuid_floor($1), $2, $3, $4, 'schedule', $5, $1, 10)",
      )
      .bind(starts + Duration::days(offset))
      .bind(setup.org)
      .bind(setup.check)
      .bind(setup.locations[0])
      .bind(status)
      .execute(pool)
      .await
      .unwrap();
    }
    weeks.push(name);
  }
  (block, weeks)
}

/// The compaction rows as they stand: target, swapped, whether every row
/// is copied.
async fn compactions(pool: &PgPool) -> Vec<(String, bool, bool)> {
  sqlx::query_as(
    "SELECT target, swapped_at IS NOT NULL, copied_to >= uuid_floor(ends_at) FROM run_compactions ORDER BY target",
  )
  .fetch_all(pool)
  .await
  .unwrap()
}

/// Compacts while a reader holds `runs`, so the swap gives up at its lock
/// timeout: every run is copied and nothing is swapped in.
async fn copy_without_swapping(setup: &Setup, pool: &PgPool) {
  let mut reader = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM runs LIMIT 1")
    .execute(&mut *reader)
    .await
    .unwrap();
  compact(setup).await;
  reader.commit().await.unwrap();
  let pending = compactions(pool).await;
  assert!(!pending.is_empty(), "a compaction is under way");
  assert!(
    pending.iter().all(|(_, swapped, copied)| !swapped && *copied),
    "copied and waiting to swap: {pending:?}"
  );
}

async fn delete_check(setup: &Setup, check: Uuid) {
  let deleted = setup
    .app
    .request(
      axum::http::Method::DELETE,
      &format!("/api/v1/orgs/{}/projects/web/checks/{check}", setup.slug),
      Some(&setup.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
}

/// Changes noted for compactions, and the triggers noting them.
async fn noted(pool: &PgPool) -> (i64, i64) {
  sqlx::query_as(
    "SELECT (SELECT count(*) FROM run_compaction_changes),
            (SELECT count(*) FROM pg_trigger WHERE tgname = 'run_compaction_noted')",
  )
  .fetch_one(pool)
  .await
  .unwrap()
}

async fn count_runs(pool: &PgPool, check: Uuid) -> i64 {
  sqlx::query_scalar("SELECT count(*) FROM runs WHERE check_id = $1")
    .bind(check)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A check deleted after its week's kept runs were copied, and before they
/// were swapped in, leaves none of them behind.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_deleted_while_its_week_is_compacted_keeps_no_runs(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let week = age(&pool).await;
  copy_without_swapping(&setup, &pool).await;
  delete_check(&setup, setup.check).await;
  compact(&setup).await;
  assert!(!partition_names(&pool).await.contains(&week), "swapped in");
  assert_eq!(compactions(&pool).await, Vec::new(), "and finished");
  assert_eq!(count_runs(&pool, setup.check).await, 0);
  assert_eq!(noted(&pool).await, (0, 0), "the changes noted for the swap go with it");
}

/// The same for kept weeks being merged.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_deleted_while_its_weeks_are_merged_keeps_no_runs(pool: PgPool) {
  let setup = setup(pool.clone(), "enterprise", |config| config.retention_days = 400).await;
  let (block, _) = two_weeks(&setup, &pool).await;
  compact(&setup).await;
  assert_eq!(count_runs(&pool, setup.check).await, 4, "each week kept its failures");
  copy_without_swapping(&setup, &pool).await;
  delete_check(&setup, setup.check).await;
  compact(&setup).await;
  let merged = format!(
    "runs_kept_{}_{}",
    block.format("%Y%m%d"),
    (block + Duration::days(14)).format("%Y%m%d")
  );
  assert!(partition_names(&pool).await.contains(&merged), "merged");
  assert_eq!(count_runs(&pool, setup.check).await, 0);
  assert_eq!(noted(&pool).await, (0, 0), "the changes noted for the swap go with it");
}

/// An organization's retention applied after its week's kept runs were
/// copied, and before they were swapped in, leaves none of the runs it
/// deleted behind.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organization_s_retention_applied_while_its_week_is_compacted_holds(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  age(&pool).await;
  copy_without_swapping(&setup, &pool).await;
  // Still past the detail term, so the week's runs are still kept, but no
  // longer as far back as the week.
  sqlx::query("UPDATE organizations SET run_retention_days = 45 WHERE id = $1")
    .bind(setup.org)
    .execute(&pool)
    .await
    .unwrap();
  ferricheck_server::engine::maintenance::apply_org_retention(&setup.app.state)
    .await
    .unwrap();
  compact(&setup).await;
  assert_eq!(compactions(&pool).await, Vec::new());
  assert_eq!(count_runs(&pool, setup.check).await, 0);
}

/// A history shortened to the detail term after the copy keeps nothing of
/// the week either: the swap holds what the week keeps when it swaps.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_history_shortened_while_its_week_is_compacted_keeps_nothing(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  age(&pool).await;
  copy_without_swapping(&setup, &pool).await;
  sqlx::query("UPDATE organizations SET run_retention_days = 30 WHERE id = $1")
    .bind(setup.org)
    .execute(&pool)
    .await
    .unwrap();
  compact(&setup).await;
  assert_eq!(compactions(&pool).await, Vec::new());
  assert_eq!(count_runs(&pool, setup.check).await, 0);
}

/// Every kept run of the check, as JSON, by id.
async fn kept_rows(pool: &PgPool, check: Uuid) -> Vec<(Uuid, Value)> {
  sqlx::query_as(
    "SELECT id, to_jsonb(r) FROM runs r WHERE check_id = $1
       AND (keep OR flaky OR status = 'failed' OR (status = 'error' AND error_cause IS DISTINCT FROM 'platform'))
     ORDER BY id",
  )
  .bind(check)
  .fetch_all(pool)
  .await
  .unwrap()
}

/// Runs that changed after they were copied are swapped in as they are
/// now: one an explanation was written on, and the last pass before a
/// change of status that a new failure marked, which was not kept when the
/// week was copied.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_changed_while_their_week_is_compacted_are_kept_as_they_are(pool: PgPool) {
  use RunStatus::Failed;
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  age(&pool).await;
  let last_pass: Uuid = sqlx::query_scalar(
    "SELECT r.id FROM runs r JOIN check_state s ON s.last_run_id = r.id WHERE s.check_id = $1 AND s.location_id = $2",
  )
  .bind(setup.check)
  .bind(setup.locations[0])
  .fetch_one(&pool)
  .await
  .unwrap();
  assert!(
    !kept(&pool, setup.check).await.contains(&last_pass),
    "not kept when copied"
  );
  copy_without_swapping(&setup, &pool).await;
  // What explaining a failure writes on its run.
  sqlx::query(
    "UPDATE runs SET diagnosis = '{\"summary\": \"The API answered 503\"}'
     WHERE id = (SELECT id FROM runs WHERE check_id = $1 AND status = 'failed' ORDER BY id LIMIT 1)",
  )
  .bind(setup.check)
  .execute(&pool)
  .await
  .unwrap();
  // The check's last attempt, so it is judged and changes the status.
  let now = record(
    &setup,
    Attempt {
      number: 1,
      ..Attempt::new(setup.locations[0], 0, Failed, 120)
    },
  )
  .await;
  let expected: Vec<(Uuid, Value)> = kept_rows(&pool, setup.check)
    .await
    .into_iter()
    .filter(|(id, _)| *id != now)
    .collect();
  assert!(expected.iter().any(|(id, _)| *id == last_pass), "marked by the change");
  compact(&setup).await;
  assert_eq!(compactions(&pool).await, Vec::new());
  let after: Vec<(Uuid, Value)> = kept_rows(&pool, setup.check)
    .await
    .into_iter()
    .filter(|(id, _)| *id != now)
    .collect();
  assert_eq!(after, expected);
  let all: BTreeSet<Uuid> = all_runs(&pool, setup.check).await;
  let kept_ids: BTreeSet<Uuid> = after.iter().map(|(id, _)| *id).chain([now]).collect();
  assert_eq!(all, kept_ids, "and nothing else");
}

/// A server set to keep every run for its retention while a week was being
/// compacted gives the compaction up: the week stays whole.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keeping_every_run_gives_up_a_compaction_not_swapped_in(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let week = age(&pool).await;
  let before = all_runs(&pool, setup.check).await;
  copy_without_swapping(&setup, &pool).await;
  let target = week.replacen("runs_", "runs_kept_", 1);
  let whole = TestApp::with(pool.clone(), |config| config.run_detail_days = 90);
  history::compact(&whole.state, Elapsed::from_secs(120)).await.unwrap();
  assert_eq!(compactions(&pool).await, Vec::new());
  assert!(partition_names(&pool).await.contains(&week));
  assert_eq!(all_runs(&pool, setup.check).await, before);
  let copy: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
    .bind(&target)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(!copy, "its copy is dropped");
  assert_eq!(noted(&pool).await, (0, 0), "and the week notes nothing more");
}

/// An artifact and a test result for every run, as a browser check's
/// runs have them.
async fn give_evidence(pool: &PgPool) {
  for statement in [
    "UPDATE runs SET artifacts = jsonb_build_array(jsonb_build_object('name', 'trace.zip', 'key', 'evidence/' || id))",
    "INSERT INTO tests (org_id, project_id, source, stable_id, title_path, file, check_id)
     SELECT org_id, project_id, 'check:' || id, 'pays', '{pays}', 'check.test.ts', id FROM checks",
    "INSERT INTO test_results (org_id, test_id, seq, attempt, final, status, duration_ms, run_id)
     SELECT r.org_id, t.id, 0, 0, true, 'passed', 1, r.id FROM runs r JOIN tests t ON t.check_id = r.check_id",
  ] {
    sqlx::query(statement).execute(pool).await.unwrap();
  }
}

/// Of `runs`: those whose artifact is queued for deletion, and those with a
/// test result left.
async fn evidence(pool: &PgPool, runs: &BTreeSet<Uuid>) -> (BTreeSet<Uuid>, BTreeSet<Uuid>) {
  let ids: Vec<Uuid> = runs.iter().copied().collect();
  let queued: Vec<Uuid> = sqlx::query_scalar(
    "SELECT id FROM unnest($1::uuid[]) AS id WHERE EXISTS (SELECT 1 FROM artifact_expiry WHERE key = 'evidence/' || id)",
  )
  .bind(&ids)
  .fetch_all(pool)
  .await
  .unwrap();
  let results: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT run_id FROM test_results WHERE run_id = ANY($1)")
    .bind(&ids)
    .fetch_all(pool)
    .await
    .unwrap();
  (queued.into_iter().collect(), results.into_iter().collect())
}

/// A compaction under way, stopped in its first clear, after the swap, on
/// a lock `holder` keeps on the artifacts' queue.
struct Stopped {
  holder: sqlx::Transaction<'static, sqlx::Postgres>,
  compaction: tokio::task::JoinHandle<anyhow::Result<()>>,
}

async fn compact_until_cleared(setup: &Setup, pool: &PgPool) -> Stopped {
  let mut holder = pool.begin().await.unwrap();
  sqlx::query("LOCK TABLE artifact_expiry IN SHARE ROW EXCLUSIVE MODE")
    .execute(&mut *holder)
    .await
    .unwrap();
  let state = setup.app.state.clone();
  let compaction = tokio::spawn(async move { history::compact(&state, Elapsed::from_secs(120)).await });
  for _ in 0..400 {
    let waiting: bool = sqlx::query_scalar(
      "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                      AND wait_event_type = 'Lock' AND strpos(query, 'INSERT INTO artifact_expiry') > 0)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    if waiting {
      let state = compactions(pool).await;
      assert!(state.iter().all(|(_, swapped, _)| *swapped), "{state:?}");
      return Stopped { holder, compaction };
    }
    tokio::time::sleep(Elapsed::from_millis(50)).await;
  }
  panic!("the compaction never reached its clear");
}

/// Between the swap and the end of the clear, the week's runs are read
/// from the kept partition and its detached source still exists. A check
/// deleted then takes its runs out of the kept partition; the clear lets
/// go of the artifacts and results of every run not kept, the deleted
/// check's included, and of no run still kept.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_deleted_after_the_swap_go_and_kept_runs_keep_their_evidence(pool: PgPool) {
  use RunStatus::{Failed, Passed};
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let other = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", setup.slug),
      &setup.cookie,
      json!({ "name": "Login", "kind": "http", "intervalSeconds": 60, "failureThreshold": 10,
              "config": { "url": "https://example.com/login" }, "locations": [setup.locations[0]] }),
    )
    .await;
  assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
  let other: Uuid = other.body["id"].as_str().unwrap().parse().unwrap();
  for (hour, status) in [(0, Passed), (1, Failed), (2, Passed), (3, Passed)] {
    record_on(&setup, other, Attempt::new(setup.locations[0], hour, status, 90)).await;
  }
  age(&pool).await;
  give_evidence(&pool).await;
  let kept_here = kept(&pool, setup.check).await;
  let gone_here: BTreeSet<Uuid> = all_runs(&pool, setup.check)
    .await
    .difference(&kept_here)
    .copied()
    .collect();
  let others = all_runs(&pool, other).await;
  let others_kept = kept(&pool, other).await;
  assert!(
    !others_kept.is_empty() && others_kept.len() < others.len(),
    "{others_kept:?}"
  );

  let Stopped { holder, compaction } = compact_until_cleared(&setup, &pool).await;
  tokio::time::timeout(Elapsed::from_secs(30), delete_check(&setup, other))
    .await
    .expect("deleting the check waits on nothing the clear holds");
  assert_eq!(
    count_runs(&pool, other).await,
    0,
    "gone from the kept partition at once"
  );
  holder.commit().await.unwrap();
  compaction.await.unwrap().unwrap();

  assert_eq!(compactions(&pool).await, Vec::new());
  assert_eq!(all_runs(&pool, setup.check).await, kept_here);
  let (queued, results) = evidence(&pool, &kept_here).await;
  assert_eq!(queued, BTreeSet::new(), "no kept run's artifacts are let go");
  assert_eq!(results, kept_here, "every kept run keeps its results");
  let (queued, results) = evidence(&pool, &gone_here).await;
  assert_eq!(queued, gone_here, "every other run's artifacts are let go");
  assert_eq!(results, BTreeSet::new());
  let (queued, results) = evidence(&pool, &others).await;
  assert_eq!(queued, others, "the deleted check's runs leave nothing behind");
  assert_eq!(results, BTreeSet::new());
}

/// A compaction swapped in and stopped before it finished clearing, as a
/// replica dying would stop it, leaves its detached source and its row.
/// When the kept partition reaches the retention, both go with it, and so
/// do the artifacts and results of every run the source held.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_kept_partition_past_the_retention_takes_an_unfinished_compaction_with_it(pool: PgPool) {
  let setup = setup(pool.clone(), "team", |_| {}).await;
  record_history(&setup).await;
  let week = age(&pool).await;
  give_evidence(&pool).await;
  let every = all_runs(&pool, setup.check).await;

  let Stopped { holder, compaction } = compact_until_cleared(&setup, &pool).await;
  sqlx::query(
    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database()
       AND wait_event_type = 'Lock' AND strpos(query, 'INSERT INTO artifact_expiry') > 0",
  )
  .execute(&pool)
  .await
  .unwrap();
  assert!(compaction.await.unwrap().is_err(), "the compaction died clearing");
  holder.commit().await.unwrap();
  let source_exists = || async {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
      .bind(&week)
      .fetch_one(&pool)
      .await
      .unwrap()
  };
  assert!(source_exists().await, "the detached week is still there");
  assert_eq!(compactions(&pool).await.len(), 1);

  let later = TestApp::with(pool.clone(), |config| config.retention_days = 60);
  for run in &every {
    later
      .state
      .storage
      .put(&format!("evidence/{run}"), b"trace".to_vec().into())
      .await
      .unwrap();
  }
  ferricheck_server::engine::maintenance::maintain(&later.state)
    .await
    .unwrap();
  assert_eq!(compactions(&pool).await, Vec::new(), "no compaction is left behind");
  assert!(!source_exists().await, "nor its detached week");
  let kept_week = week.replacen("runs_", "runs_kept_", 1);
  assert!(!partition_names(&pool).await.contains(&kept_week), "the kept week went");
  assert_eq!(count_runs(&pool, setup.check).await, 0);
  // The same pass deleted from the store what the drop queued.
  let mut stored = BTreeSet::new();
  for run in &every {
    if later.state.storage.size(&format!("evidence/{run}")).await.is_ok() {
      stored.insert(*run);
    }
  }
  assert_eq!(stored, BTreeSet::new(), "every run's artifacts are let go");
  let (queued, results) = evidence(&pool, &every).await;
  assert_eq!(queued, BTreeSet::new(), "and their deletion done");
  assert_eq!(results, BTreeSet::new(), "and every run's results");
}
