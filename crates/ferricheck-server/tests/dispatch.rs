#![cfg(test)]

//! The dispatch path at volume: what a claim reads with a long queue, how
//! fast work past its deadline leaves it, and what the sweeps take at once.
//! Time is asserted loosely; what is asserted tightly is the shape of the
//! plans and the rows they read, which a slow machine does not change.

mod common;

use std::time::{Duration, Instant};

use common::TestApp;
use ferricheck_server::engine::record::record_late;
use ferricheck_server::engine::scheduler::reap;
use ferricheck_server::events::EventKind;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

const NOT_RUN: &str =
  "Not run: no runner at this location started it before the next run was due, so it was skipped rather than run late.";

/// Held by each test that fills the queue, so their timings are not taken
/// while another fills the same database server.
static HEAVY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A runner's room in one claim, as the claim's window sizes it.
const ROOM: i64 = 32;
const DEPTH: i64 = ROOM * 4 + 64;

struct Tenant {
  org: Uuid,
  project: Uuid,
  check: Uuid,
}

/// `count` organizations, each with a project and an HTTP check.
async fn tenants(db: &PgPool, count: u32) -> Vec<Tenant> {
  let mut made = Vec::new();
  for n in 0..count {
    let org: Uuid = sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
      .bind(format!("tenant-{n}"))
      .fetch_one(db)
      .await
      .unwrap();
    let project: Uuid =
      sqlx::query_scalar("INSERT INTO projects (org_id, slug, name) VALUES ($1, 'web', 'Web') RETURNING id")
        .bind(org)
        .fetch_one(db)
        .await
        .unwrap();
    let check: Uuid = sqlx::query_scalar(
      "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
       VALUES ($1, $2, 'health', 'http', '{\"url\": \"https://example.com/health\"}', 60, 10000) RETURNING id",
    )
    .bind(org)
    .bind(project)
    .fetch_one(db)
    .await
    .unwrap();
    made.push(Tenant { org, project, check });
  }
  made
}

/// A public location requiring a sandbox, as the operator declares one.
async fn public_location(db: &PgPool) -> Uuid {
  sqlx::query_scalar(
    "INSERT INTO locations (slug, name, isolation) VALUES ('eu-west', 'EU West', 'sandbox') RETURNING id",
  )
  .fetch_one(db)
  .await
  .unwrap()
}

/// `per_tenant` scheduled runs of each tenant's check queued at `location`,
/// due over the last minute; `deadline_from` and `deadline_to` (seconds from
/// now) spread their deadlines.
async fn queue_runs(
  db: &PgPool,
  location: Uuid,
  tenants: &[Tenant],
  per_tenant: i64,
  deadline_from: i64,
  deadline_to: i64,
) {
  let orgs: Vec<Uuid> = tenants.iter().map(|t| t.org).collect();
  let projects: Vec<Uuid> = tenants.iter().map(|t| t.project).collect();
  let checks: Vec<Uuid> = tenants.iter().map(|t| t.check).collect();
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, scheduled_at, deadline)
     SELECT t.org, t.project, t.check_id, $4, 'run', 'schedule', now() - make_interval(secs => g % 60),
            now() + make_interval(secs => ($6 + (g * 7919) % greatest($7 - $6, 1))::float8)
     FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS t(org, project, check_id), generate_series(1::bigint, $5) g",
  )
  .bind(&orgs)
  .bind(&projects)
  .bind(&checks)
  .bind(location)
  .bind(per_tenant)
  .bind(deadline_from)
  .bind(deadline_to)
  .execute(db)
  .await
  .unwrap();
}

/// `per_tenant` runs asked for through the API with no deadline of their
/// own, queued over the last ten minutes.
async fn queue_api_runs(db: &PgPool, location: Uuid, tenants: &[Tenant], per_tenant: i64) {
  let orgs: Vec<Uuid> = tenants.iter().map(|t| t.org).collect();
  let projects: Vec<Uuid> = tenants.iter().map(|t| t.project).collect();
  let checks: Vec<Uuid> = tenants.iter().map(|t| t.check).collect();
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, scheduled_at)
     SELECT t.org, t.project, t.check_id, $4, 'run', 'api', now() - make_interval(secs => (g % 600)::float8)
     FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS t(org, project, check_id), generate_series(1::bigint, $5) g",
  )
  .bind(&orgs)
  .bind(&projects)
  .bind(&checks)
  .bind(location)
  .bind(per_tenant)
  .execute(db)
  .await
  .unwrap();
}

/// A scan of `jobs` in a plan, with every loop's rows added up.
#[derive(Debug)]
struct Scan {
  node: String,
  index: Option<String>,
  /// Rows the scan returned and rows it read and threw away.
  examined: f64,
}

fn scans_of_jobs(plan: &Value, found: &mut Vec<Scan>) {
  if plan["Relation Name"] == "jobs" {
    let loops = plan["Actual Loops"].as_f64().unwrap_or(1.0);
    let rows = plan["Actual Rows"].as_f64().unwrap_or(0.0);
    let removed = plan["Rows Removed by Filter"].as_f64().unwrap_or(0.0)
      + plan["Rows Removed by Index Recheck"].as_f64().unwrap_or(0.0);
    found.push(Scan {
      node: plan["Node Type"].as_str().unwrap_or_default().to_owned(),
      index: plan["Index Name"].as_str().map(str::to_owned),
      examined: (rows + removed) * loops,
    });
  }
  for child in plan["Plans"].as_array().into_iter().flatten() {
    scans_of_jobs(child, found);
  }
}

/// The candidates a public-pool runner with `ROOM` free CPU slots ranks,
/// analysed: the scans of `jobs` it made, and how long ranking took
/// without the analysis, in milliseconds.
async fn explain_candidates(db: &PgPool, location: Uuid) -> (Vec<Scan>, f64) {
  let mut db = without_jit(db).await;
  let plan: Value = sqlx::query_scalar(
    "EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON)
     SELECT * FROM claim_candidates($1, NULL, ARRAY['run', 'trial'], '{}', '{}', 'sandbox', false, 0, $2, $3, 120)",
  )
  .bind(location)
  .bind(ROOM)
  .bind(DEPTH)
  .fetch_one(&mut *db)
  .await
  .unwrap();
  let mut scans = Vec::new();
  scans_of_jobs(&plan[0]["Plan"], &mut scans);
  let started = std::time::Instant::now();
  sqlx::query(
    "SELECT count(*) FROM claim_candidates($1, NULL, ARRAY['run', 'trial'], '{}', '{}', 'sandbox', false, 0, $2, $3, 120)",
  )
  .bind(location)
  .bind(ROOM)
  .bind(DEPTH)
  .execute(&mut *db)
  .await
  .unwrap();
  (scans, started.elapsed().as_secs_f64() * 1000.0)
}

/// A connection with JIT off, as the server's pools run.
async fn without_jit(db: &PgPool) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
  let mut connection = db.acquire().await.unwrap();
  sqlx::query("SET jit = off").execute(&mut *connection).await.unwrap();
  connection
}

/// What a claim may read: each organization's two head windows, as wide as
/// the claim's room or its share of the depth, and the probes that found
/// it; and the location's window of its oldest work.
fn read_bound(orgs: u32) -> f64 {
  let (room, depth) = (u32::try_from(ROOM).unwrap(), u32::try_from(DEPTH).unwrap());
  let window = (depth / orgs).clamp(room, depth);
  f64::from(orgs) * f64::from(2 * window + 4) + f64::from(depth + 4)
}

fn assert_reads_head_windows(scans: &[Scan], orgs: u32, when: &str) {
  for scan in scans {
    assert!(
      scan.node == "Index Scan" || scan.node == "Index Only Scan",
      "{when}: the claim scans jobs with a {} rather than reading index order: {scans:?}",
      scan.node
    );
    assert!(
      matches!(
        scan.index.as_deref(),
        Some("jobs_queue_open" | "jobs_queue_live" | "jobs_queue_aging")
      ),
      "{when}: the claim reads jobs through {:?}: {scans:?}",
      scan.index
    );
  }
  let examined: f64 = scans.iter().map(|scan| scan.examined).sum();
  assert!(
    examined <= read_bound(orgs),
    "{when}: the claim read {examined} rows of jobs, more than its windows hold ({}): {scans:?}",
    read_bound(orgs)
  );
}

/// The fastest of three runs, so one stall of a shared machine does not
/// decide it.
async fn fastest(db: &PgPool, location: Uuid) -> (Vec<Scan>, f64) {
  let mut best = explain_candidates(db, location).await;
  for _ in 0..2 {
    let next = explain_candidates(db, location).await;
    if next.1 < best.1 {
      best = next;
    }
  }
  best
}

async fn a_claim_reads_head_windows_however_long_the_queue(db: &PgPool, orgs: u32) {
  let _heavy = HEAVY.lock().await;
  let location = public_location(db).await;
  let tenants = tenants(db, orgs).await;
  // Statistics taken while nothing is queued, as after a quiet night: the
  // planner then expects every organization's queue to be empty.
  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();
  // A connection keeps the plan claim_candidates_kept makes, which may be
  // generic: this one is made now, as on a connection opened that night.
  let mut kept = without_jit(db).await;
  for setting in [
    "SET enable_seqscan = off",
    "SET plan_cache_mode = force_generic_plan",
    "PREPARE kept(uuid, bigint, bigint) AS
       SELECT * FROM claim_candidates($1, NULL, ARRAY['run', 'trial'], '{}', '{}', 'sandbox', false, 0, $2, $3, 120)",
  ] {
    sqlx::raw_sql(setting).execute(&mut *kept).await.unwrap();
  }
  // The values are this test's own, never input.
  let explain_kept = format!("EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) EXECUTE kept('{location}', {ROOM}, {DEPTH})");
  let _: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(explain_kept.clone()))
    .fetch_one(&mut *kept)
    .await
    .unwrap();
  let per_tenant = 100_000 / i64::from(orgs);
  queue_runs(db, location, &tenants, per_tenant * 9 / 10, 1, 120).await;
  queue_api_runs(db, location, &tenants, per_tenant / 10).await;
  let (scans, _) = fastest(db, location).await;
  assert_reads_head_windows(&scans, orgs, "statistics of an empty queue");
  let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(explain_kept))
    .fetch_one(&mut *kept)
    .await
    .unwrap();
  let mut scans = Vec::new();
  scans_of_jobs(&plan[0]["Plan"], &mut scans);
  assert_reads_head_windows(&scans, orgs, "a generic plan kept from an empty queue");

  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();
  let (scans, took) = fastest(db, location).await;
  assert_reads_head_windows(&scans, orgs, "statistics of the full queue");
  assert!(took < 30.0, "ranking {orgs} organizations' queues took {took} ms");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_claim_reads_ten_organizations_head_windows_of_100_000_jobs(pool: PgPool) {
  a_claim_reads_head_windows_however_long_the_queue(&pool, 10).await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_claim_reads_a_hundred_organizations_head_windows_of_100_000_jobs(pool: PgPool) {
  a_claim_reads_head_windows_however_long_the_queue(&pool, 100).await;
}

async fn scalar(db: &PgPool, sql: &'static str) -> i64 {
  sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn fifty_thousand_late_runs_leave_in_batches_and_no_claim_reads_them(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 10).await;
  queue_runs(db, location, &tenants, 5_000, -60, -1).await;
  queue_runs(db, location, &tenants, 500, 600, 900).await;
  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();

  let (scans, took) = fastest(db, location).await;
  assert_reads_head_windows(&scans, 10, "beside 50,000 late jobs");
  assert!(took < 30.0, "ranking beside 50,000 late jobs took {took} ms");

  let batch = record_late(&app.state, 2000, NOT_RUN).await.unwrap();
  assert_eq!(
    (batch.recorded, batch.taken),
    (2000, 2000),
    "a batch takes its limit, no more"
  );
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM jobs WHERE status = 'queued' AND deadline <= now()"
    )
    .await,
    48_000
  );

  let started = Instant::now();
  reap(&app.state).await.unwrap();
  let took = started.elapsed();
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM jobs WHERE status = 'queued' AND deadline <= now()"
    )
    .await,
    0,
    "one pass of the reaper settles every late run"
  );
  assert!(
    took < Duration::from_secs(30),
    "settling 48,000 late runs took {took:?}"
  );
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM runs WHERE error_cause = 'platform' AND status = 'error'"
    )
    .await,
    50_000
  );
  assert_eq!(
    scalar(db, "SELECT sum(runs) FROM check_unjudged_hourly").await,
    50_000,
    "every late run counts in the history"
  );
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM jobs WHERE status = 'queued' AND deadline > now()"
    )
    .await,
    5_000,
    "work still in time stays queued"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn replicas_record_each_late_run_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 4).await;
  queue_runs(db, location, &tenants, 500, -60, -1).await;
  let (first, second) = tokio::join!(
    record_late(&app.state, 1500, NOT_RUN),
    record_late(&app.state, 1500, NOT_RUN)
  );
  let (first, second) = (first.unwrap(), second.unwrap());
  assert_eq!(first.recorded + second.recorded, 2000, "{first:?} {second:?}");
  assert_eq!(scalar(db, "SELECT count(*) FROM runs").await, 2000);
  assert_eq!(scalar(db, "SELECT count(DISTINCT job_id) FROM runs").await, 2000);
}

/// A pool of the test's own: the event listener holds a connection.
async fn listening(connect: PgConnectOptions) -> PgPool {
  PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_late_run_is_recorded_as_any_platform_error(_: PgPoolOptions, connect: PgConnectOptions) {
  let app = TestApp::new(listening(connect).await);
  let db = &app.state.db;
  ferricheck_server::engine::spawn_hub(&app.state);
  let location = public_location(db).await;
  let tenants = tenants(db, 1).await;
  let tenant = &tenants[0];
  // The listener is up once an event makes the round trip.
  let mut events = app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(db, tenant.org, None, EventKind::ConfigUpdated, serde_json::json!({}))
      .await
      .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  sqlx::query("UPDATE checks SET retries = 2, retry_elsewhere = true WHERE id = $1")
    .bind(tenant.check)
    .execute(db)
    .await
    .unwrap();
  sqlx::query("INSERT INTO org_observability (org_id, otlp_endpoint) VALUES ($1, 'https://collector.example.com')")
    .bind(tenant.org)
    .execute(db)
    .await
    .unwrap();
  queue_runs(db, location, &tenants, 1, -30, -1).await;
  let job: Uuid = sqlx::query_scalar("SELECT id FROM jobs").fetch_one(db).await.unwrap();

  reap(&app.state).await.unwrap();

  let (status, platform): (String, bool) = sqlx::query_as("SELECT status, platform_error FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(db)
    .await
    .unwrap();
  assert_eq!((status.as_str(), platform), ("done", true), "settled, never billed");
  let run: (Uuid, String, Option<String>, Option<String>, String, i16, i32, i32) = sqlx::query_as(
    "SELECT r.id, r.status, r.error_cause, r.error, r.trigger, r.attempt, r.duration_ms, r.check_version
     FROM runs r WHERE r.job_id = $1",
  )
  .bind(job)
  .fetch_one(db)
  .await
  .unwrap();
  assert_eq!(
    (
      run.1.as_str(),
      run.2.as_deref(),
      run.3.as_deref(),
      run.4.as_str(),
      run.5,
      run.6,
      run.7
    ),
    ("error", Some("platform"), Some(NOT_RUN), "schedule", 0, 0, 1)
  );
  assert_eq!(
    scalar(db, "SELECT sum(runs) FROM check_unjudged_hourly").await,
    1,
    "counted in the history"
  );
  assert_eq!(
    scalar(db, "SELECT count(*) FROM check_stats_hourly").await,
    0,
    "never judged"
  );
  assert_eq!(
    scalar(db, "SELECT count(*) FROM check_state").await,
    0,
    "moves no state"
  );
  assert_eq!(
    scalar(db, "SELECT count(*) FROM jobs WHERE trigger = 'retry'").await,
    0,
    "a retry would start later still"
  );
  assert_eq!(
    scalar(db, "SELECT count(*) FROM notifications WHERE event = 'otlp.span'").await,
    1,
    "its span goes to the organization's collector"
  );
  let completed = loop {
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
      .await
      .expect("the run's event")
      .unwrap();
    if event.kind == EventKind::RunCompleted {
      break event;
    }
  };
  assert_eq!(completed.org_id, tenant.org);
  assert_eq!(completed.project_id, Some(tenant.project));
  assert_eq!(completed.data["runId"], run.0.to_string());
  assert_eq!(completed.data["jobId"], job.to_string());
  assert_eq!(completed.data["checkId"], tenant.check.to_string());
  assert_eq!(completed.data["locationId"], location.to_string());
  assert_eq!(completed.data["status"], "error");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_claim_answer_counts_no_further_than_it_shows(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let location: Uuid = location.parse().unwrap();
  let (org, project): (Uuid, Uuid) =
    sqlx::query_as("SELECT o.id, p.id FROM organizations o JOIN projects p ON p.org_id = o.id")
      .fetch_one(db)
      .await
      .unwrap();
  let check: Uuid = sqlx::query_scalar(
    "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
     VALUES ($1, $2, 'health', 'http', '{\"url\": \"https://example.com/health\"}', 60, 10000) RETURNING id",
  )
  .bind(org)
  .bind(project)
  .fetch_one(db)
  .await
  .unwrap();
  let tenants = [Tenant { org, project, check }];
  queue_runs(db, location, &tenants, 50_000, -60, -1).await;
  queue_runs(db, location, &tenants, 100_000, 1, 120).await;
  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();

  let mut connection = without_jit(db).await;
  let plan: Value =
    sqlx::query_scalar("EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) SELECT queued FROM queue_waiting($1, $2, 1000)")
      .bind(location)
      .bind(org)
      .fetch_one(&mut *connection)
      .await
      .unwrap();
  let mut scans = Vec::new();
  scans_of_jobs(&plan[0]["Plan"], &mut scans);
  assert!(
    !scans.is_empty()
      && scans.iter().all(|scan| {
        scan.node.starts_with("Index")
          && scan
            .index
            .as_deref()
            .is_some_and(|index| index.starts_with("jobs_queue_"))
      }),
    "the count reads the queue's own indexes: {scans:?}"
  );
  let examined: f64 = scans.iter().map(|scan| scan.examined).sum();
  assert!(examined <= 2000.0, "the count read {examined} rows: {scans:?}");
  let mut fastest = Duration::MAX;
  for _ in 0..3 {
    let started = Instant::now();
    let counted: i64 = sqlx::query_scalar("SELECT queued FROM queue_waiting($1, $2, 1000)")
      .bind(location)
      .bind(org)
      .fetch_one(&mut *connection)
      .await
      .unwrap();
    fastest = fastest.min(started.elapsed());
    assert_eq!(counted, 1000);
  }
  assert!(
    fastest < Duration::from_millis(2),
    "counting 150,000 queued jobs took {fastest:?}"
  );

  let answer = app
    .post(
      "/runner/v1/claim",
      &runner,
      serde_json::json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
                          "capabilities": common::every_job(1) }),
    )
    .await;
  assert_eq!(answer.status, axum::http::StatusCode::OK, "{}", answer.body);
  assert_eq!(
    answer.body["queued"], 1000,
    "late work is not counted, the rest up to 1,000"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runners_joining_at_once_with_one_key_all_register(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, key) = app.location_with_key(&cookie, &slug).await;
  let names: Vec<String> = (0..16).map(|n| format!("runner-{n}")).collect();
  futures::future::join_all(names.iter().map(|name| app.register(&key, name))).await;
  let registered: i64 = sqlx::query_scalar("SELECT count(*) FROM runners WHERE location_id = $1::uuid")
    .bind(&location)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(registered, 16);
}

/// Counts the rows each statement changes in `table`, into `statement_rows`.
async fn count_rows_per_statement(db: &PgPool, table: &str) {
  sqlx::query("CREATE TABLE IF NOT EXISTS statement_rows (tbl text, rows bigint)")
    .execute(db)
    .await
    .unwrap();
  sqlx::query(
    "CREATE OR REPLACE FUNCTION note_statement_rows() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN
       INSERT INTO statement_rows SELECT TG_TABLE_NAME, count(*) FROM changed;
       RETURN NULL;
     END $$",
  )
  .execute(db)
  .await
  .unwrap();
  for (event, transition) in [("UPDATE", "NEW TABLE"), ("DELETE", "OLD TABLE")] {
    // Names from this test's own list, never from input.
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "CREATE TRIGGER note_{table}_{event} AFTER {event} ON {table} REFERENCING {transition} AS changed
       FOR EACH STATEMENT EXECUTE FUNCTION note_statement_rows()"
    )))
    .execute(db)
    .await
    .unwrap();
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_sweep_of_a_hundred_thousand_stuck_jobs_holds_a_batch_at_a_time(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 4).await;
  // Runs asked for an hour ago with no deadline, at a location no runner
  // has taken them from.
  queue_api_runs(db, location, &tenants, 12_500).await;
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '1 hour'")
    .execute(db)
    .await
    .unwrap();
  // Tests nothing at the location can run: they need a label no runner has.
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, labels, scheduled_at)
     SELECT t.org, t.project, $3, 'trial', 'manual', '{\"config\": {\"kind\": \"http\", \"config\": {\"url\": \"https://example.com/health\"}}}', '{gpu}', now() - interval '1 minute'
     FROM unnest($1::uuid[], $2::uuid[]) AS t(org, project), generate_series(1, 12500)",
  )
  .bind(tenants.iter().map(|t| t.org).collect::<Vec<_>>())
  .bind(tenants.iter().map(|t| t.project).collect::<Vec<_>>())
  .bind(location)
  .execute(db)
  .await
  .unwrap();
  sqlx::query(
    "INSERT INTO runners (location_id, name, token_hash, capabilities, capabilities_changed_at)
     VALUES ($1, 'shared-1', $3, $2, now() - interval '1 hour')",
  )
  .bind(location)
  .bind(common::every_job(4))
  .bind(ferricheck_server::crypto::hash_token(
    &ferricheck_server::crypto::new_token("fcr"),
  ))
  .execute(db)
  .await
  .unwrap();
  count_rows_per_statement(db, "jobs").await;

  reap(&app.state).await.unwrap();

  assert_eq!(
    scalar(db, "SELECT count(*) FROM jobs WHERE status = 'queued'").await,
    0,
    "one pass of the reaper settles every stuck job"
  );
  assert_eq!(
    scalar(db, "SELECT count(*) FROM jobs WHERE status = 'cancelled'").await,
    100_000
  );
  let most: i64 = scalar(db, "SELECT max(rows) FROM statement_rows").await;
  assert!(most <= 1000, "one statement changed {most} jobs");
}

/// A second location each tenant's check runs from, with a runner online,
/// for a run the platform could not run to be retried at.
async fn second_location(db: &PgPool, first: Uuid, tenants: &[Tenant]) -> Uuid {
  let second: Uuid = sqlx::query_scalar(
    "INSERT INTO locations (slug, name, isolation) VALUES ('us-east', 'US East', 'sandbox') RETURNING id",
  )
  .fetch_one(db)
  .await
  .unwrap();
  sqlx::query("INSERT INTO runners (location_id, name, token_hash, last_seen_at) VALUES ($1, 'east-1', $2, now())")
    .bind(second)
    .bind(ferricheck_server::crypto::hash_token(
      &ferricheck_server::crypto::new_token("fcr"),
    ))
    .execute(db)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO check_locations (check_id, location_id) SELECT c, l FROM unnest($1::uuid[]) c, unnest($2::uuid[]) l",
  )
  .bind(tenants.iter().map(|t| t.check).collect::<Vec<_>>())
  .bind([first, second])
  .execute(db)
  .await
  .unwrap();
  second
}

/// `per_tenant` scheduled runs of each tenant's check, due a minute ago,
/// needing a label no runner at `location` has.
async fn queue_unrunnable_runs(db: &PgPool, location: Uuid, tenants: &[Tenant], per_tenant: i64) {
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, labels, scheduled_at)
     SELECT t.org, t.project, t.check_id, $4, 'run', 'schedule', '{gpu}', now() - interval '1 minute'
     FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS t(org, project, check_id), generate_series(1::bigint, $5)",
  )
  .bind(tenants.iter().map(|t| t.org).collect::<Vec<_>>())
  .bind(tenants.iter().map(|t| t.project).collect::<Vec<_>>())
  .bind(tenants.iter().map(|t| t.check).collect::<Vec<_>>())
  .bind(location)
  .bind(per_tenant)
  .execute(db)
  .await
  .unwrap();
}

/// A runner at `location` that said an hour ago what it runs: everything
/// but work needing a label.
async fn settled_runner(db: &PgPool, location: Uuid) {
  sqlx::query(
    "INSERT INTO runners (location_id, name, token_hash, capabilities, capabilities_changed_at)
     VALUES ($1, 'shared-1', $3, $2, now() - interval '1 hour')",
  )
  .bind(location)
  .bind(common::every_job(4))
  .bind(ferricheck_server::crypto::hash_token(
    &ferricheck_server::crypto::new_token("fcr"),
  ))
  .execute(db)
  .await
  .unwrap();
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn fifty_thousand_unrunnable_runs_are_recorded_a_batch_at_a_time(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 10).await;
  let elsewhere = second_location(db, location, &tenants).await;
  queue_unrunnable_runs(db, location, &tenants, 5_000).await;
  settled_runner(db, location).await;
  count_rows_per_statement(db, "jobs").await;

  let started = Instant::now();
  reap(&app.state).await.unwrap();
  let took = started.elapsed();

  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM jobs WHERE status = 'queued' AND trigger = 'schedule'"
    )
    .await,
    0,
    "one pass of the reaper settles every unrunnable run"
  );
  assert!(
    took < Duration::from_secs(30),
    "settling 50,000 unrunnable runs took {took:?}"
  );
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM runs r JOIN jobs j ON j.run_id = r.id
       WHERE r.error_cause = 'platform' AND r.error LIKE '%the labels gpu%' AND j.platform_error"
    )
    .await,
    50_000,
    "each recorded with why, on its job"
  );
  assert_eq!(scalar(db, "SELECT sum(runs) FROM check_unjudged_hourly").await, 50_000);
  let retries: (i64, i64) = sqlx::query_as(
    "SELECT count(*) FILTER (WHERE location_id = $1 AND judged_location_id = $2
                               AND retry_of IN (SELECT id FROM runs)),
            count(*)
     FROM jobs WHERE trigger = 'retry'",
  )
  .bind(elsewhere)
  .bind(location)
  .fetch_one(db)
  .await
  .unwrap();
  assert_eq!(retries, (50_000, 50_000), "each retried at the check's other location");
  let most: i64 = scalar(db, "SELECT max(rows) FROM statement_rows").await;
  assert!(most <= 1000, "one statement changed {most} jobs");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_sweep_that_can_settle_nothing_ends_and_the_sweeps_after_it_run(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 2).await;
  let (locked, other) = (&tenants[0], &tenants[1]);
  queue_unrunnable_runs(db, location, std::slice::from_ref(locked), 1_500).await;
  queue_runs(db, location, std::slice::from_ref(locked), 2_500, -60, -1).await;
  settled_runner(db, location).await;
  let abandoned: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, status, delivery, lease_until)
     VALUES ($1, $2, $3, $4, 'run', 'schedule', 'leased', 3, now() - interval '1 minute') RETURNING id",
  )
  .bind(other.org)
  .bind(other.project)
  .bind(other.check)
  .bind(location)
  .fetch_one(db)
  .await
  .unwrap();
  // Being changed, so every job of it is left for later rather than waited for.
  let mut change = db.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM checks WHERE id = $1 FOR UPDATE")
    .bind(locked.check)
    .execute(&mut *change)
    .await
    .unwrap();

  tokio::time::timeout(Duration::from_secs(30), reap(&app.state))
    .await
    .expect("the reaper ends while it can settle nothing")
    .unwrap();
  assert_eq!(
    scalar(db, "SELECT count(*) FROM jobs WHERE status = 'queued'").await,
    4_000,
    "nothing of the check being changed is settled"
  );
  let settled: (String, bool) = sqlx::query_as(
    "SELECT j.status, EXISTS (SELECT 1 FROM runs r WHERE r.id = j.run_id AND r.error_cause = 'platform')
     FROM jobs j WHERE j.id = $1",
  )
  .bind(abandoned)
  .fetch_one(db)
  .await
  .unwrap();
  assert_eq!(settled, ("done".to_owned(), true), "the sweeps after it ran");

  change.rollback().await.unwrap();
  reap(&app.state).await.unwrap();
  assert_eq!(
    scalar(
      db,
      "SELECT count(*) FROM jobs WHERE status = 'queued' AND trigger <> 'retry'"
    )
    .await,
    0,
    "once the change ends, the next pass settles them"
  );
}

/// What a public pool's runner with `slots` CPU and browser slots, `free`
/// of each, says about itself.
fn pool_runner(slots: u32, free: u32) -> Value {
  serde_json::json!({
    "kinds": ["run", "trial"],
    "browsers": [{ "name": "chromium", "version": "1.0" }],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": slots, "free": free }, "browser": { "total": slots, "free": free } },
    "labels": [],
    "isolation": "sandbox",
  })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn one_organization_s_burst_leaves_a_shared_pool_room_for_the_others(pool: PgPool) {
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenants = tenants(db, 2).await;
  let (busy, other) = (&tenants[0], &tenants[1]);
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE id = $1")
    .bind(busy.org)
    .execute(db)
    .await
    .unwrap();
  let team = ferricheck_server::plans::limits("team");
  // A thousand tests in a browser, waiting long enough to rank with
  // scheduled runs.
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, scheduled_at)
     SELECT $1, $2, $3, 'trial', 'manual',
            jsonb_build_object('config', jsonb_build_object('kind', 'browser', 'config',
              jsonb_build_object('script', 'test(''x'', async () => {})', 'browser', 'chromium'))),
            now() - interval '10 minutes'
     FROM generate_series(1, 1000)",
  )
  .bind(busy.org)
  .bind(busy.project)
  .bind(location)
  .execute(db)
  .await
  .unwrap();
  let mut runners = Vec::new();
  for n in 0..4 {
    let token = ferricheck_server::crypto::new_token("fcr");
    sqlx::query("INSERT INTO runners (location_id, name, token_hash) VALUES ($1, $2, $3)")
      .bind(location)
      .bind(format!("shared-{n}"))
      .bind(ferricheck_server::crypto::hash_token(&token))
      .execute(db)
      .await
      .unwrap();
    runners.push((token, 0u32));
  }
  let claim = |token: String, free: u32| {
    let app = &app;
    async move {
      let answer = app
        .post(
          "/runner/v1/claim",
          &token,
          serde_json::json!({ "capacity": free, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
                              "capabilities": pool_runner(32, free) }),
        )
        .await;
      assert_eq!(answer.status, axum::http::StatusCode::OK, "{}", answer.body);
      answer.body["offers"]
        .as_array()
        .map(|offers| {
          offers
            .iter()
            .map(|offer| offer["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    }
  };
  let held = |org: Uuid| async move {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs WHERE org_id = $1 AND status = 'offered'")
      .bind(org)
      .fetch_one(db)
      .await
      .unwrap()
  };
  // Every runner takes what it is given until nothing more is.
  loop {
    let mut offered = 0;
    for (token, holding) in &mut runners {
      let taken = claim(token.clone(), 32 - *holding).await;
      *holding += u32::try_from(taken.len()).unwrap();
      offered += taken.len();
      assert!(held(busy.org).await <= team.max_concurrent_browser_jobs);
    }
    if offered == 0 {
      break;
    }
  }
  assert_eq!(
    held(busy.org).await,
    team.max_concurrent_browser_jobs,
    "the burst holds its plan's browser jobs, no more"
  );

  let check: Uuid = sqlx::query_scalar(
    "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
     VALUES ($1, $2, 'checkout', 'browser',
             '{\"script\": \"test(''x'', async () => {})\", \"browser\": \"chromium\"}', 300, 60000)
     RETURNING id",
  )
  .bind(other.org)
  .bind(other.project)
  .fetch_one(db)
  .await
  .unwrap();
  let due: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, deadline)
     VALUES ($1, $2, $3, $4, 'run', 'schedule', now() + interval '300 seconds') RETURNING id",
  )
  .bind(other.org)
  .bind(other.project)
  .bind(check)
  .bind(location)
  .fetch_one(db)
  .await
  .unwrap();
  let mut started = false;
  for (token, holding) in &runners {
    if claim(token.clone(), 32 - holding).await.contains(&due) {
      started = true;
      break;
    }
  }
  assert!(
    started,
    "the other organization's browser check starts while the burst waits"
  );
}

/// The jobs a runner is offered when it claims with `free` slots.
async fn claim_as(app: &TestApp, token: &str, free: u32, capabilities: Value) -> Vec<Uuid> {
  let answer = app
    .post(
      "/runner/v1/claim",
      token,
      serde_json::json!({ "capacity": free, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
                          "capabilities": capabilities }),
    )
    .await;
  assert_eq!(answer.status, axum::http::StatusCode::OK, "{}", answer.body);
  answer.body["offers"]
    .as_array()
    .map(|offers| {
      offers
        .iter()
        .map(|offer| offer["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .collect()
    })
    .unwrap_or_default()
}

/// A runner at `location` that has said what it runs, and its token.
async fn runner_at(db: &PgPool, location: Uuid, name: &str, capabilities: &Value) -> String {
  let token = ferricheck_server::crypto::new_token("fcr");
  sqlx::query(
    "INSERT INTO runners (location_id, name, token_hash, capabilities, capabilities_changed_at)
     VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
  )
  .bind(location)
  .bind(name)
  .bind(ferricheck_server::crypto::hash_token(&token))
  .bind(capabilities)
  .execute(db)
  .await
  .unwrap();
  token
}

/// What a private location's runner carrying `label` says about itself.
fn labelled_runner(label: &str, free: u32) -> Value {
  serde_json::json!({
    "kinds": ["run", "trial"],
    "browsers": [],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": free, "free": free }, "browser": { "total": 0, "free": 0 } },
    "labels": [label],
    "isolation": "process",
  })
}

/// `count` scheduled runs of a check queued at `location`, due now and to
/// start within `deadline_from` to `deadline_from + 30` seconds.
async fn queue_check_runs(db: &PgPool, tenant: &Tenant, check: Uuid, location: Uuid, count: i64, deadline_from: i64) {
  sqlx::query(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, deadline)
     SELECT $1, $2, $3, $4, 'run', 'schedule', now() + make_interval(secs => ($6 + g % 30)::float8)
     FROM generate_series(1::bigint, $5) g",
  )
  .bind(tenant.org)
  .bind(tenant.project)
  .bind(check)
  .bind(location)
  .bind(count)
  .bind(deadline_from)
  .execute(db)
  .await
  .unwrap();
}

/// A private location whose runners carry `a` or `b`, with the `b` runner
/// down: `on_b` runs that need it, due first, and a hundred that need `a`
/// behind them. Returns the app, the location, the organization and the
/// `a` runner's token and check.
async fn behind_a_runner_that_is_down(pool: PgPool, on_b: i64) -> (TestApp, Uuid, Uuid, String, Uuid) {
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let tenant = tenants(db, 1).await.remove(0);
  let location: Uuid =
    sqlx::query_scalar("INSERT INTO locations (org_id, slug, name) VALUES ($1, 'office', 'Office') RETURNING id")
      .bind(tenant.org)
      .fetch_one(db)
      .await
      .unwrap();
  let labelled = |label: &'static str| {
    sqlx::query_scalar::<_, Uuid>(
      "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms, runner_labels)
       VALUES ($1, $2, $3, 'http', '{\"url\": \"https://example.com/health\"}', 60, 10000, ARRAY[$3]) RETURNING id",
    )
    .bind(tenant.org)
    .bind(tenant.project)
    .bind(label)
    .fetch_one(db)
  };
  let (needs_a, needs_b) = (labelled("a").await.unwrap(), labelled("b").await.unwrap());
  queue_check_runs(db, &tenant, needs_b, location, on_b, 10).await;
  queue_check_runs(db, &tenant, needs_a, location, 100, 60).await;
  runner_at(db, location, "office-b", &labelled_runner("b", 8)).await;
  let a = runner_at(db, location, "office-a", &labelled_runner("a", 8)).await;
  (app, location, tenant.org, a, needs_a)
}

async fn checks_of(db: &PgPool, jobs: &[Uuid]) -> Vec<Uuid> {
  sqlx::query_scalar("SELECT check_id FROM jobs WHERE id = ANY($1)")
    .bind(jobs)
    .fetch_all(db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_runner_is_given_its_label_s_work_while_another_label_s_runner_is_down(pool: PgPool) {
  let (app, _, _, a, on_a) = behind_a_runner_that_is_down(pool, 100).await;
  let offered = claim_as(&app, &a, 8, labelled_runner("a", 8)).await;
  assert_eq!(offered.len(), 8, "the a runner fills its room");
  assert!(
    checks_of(&app.state.db, &offered)
      .await
      .iter()
      .all(|check| *check == on_a),
    "only work needing a"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn work_a_runner_can_run_behind_fifty_thousand_it_cannot_is_found_in_bounded_reads(pool: PgPool) {
  let _heavy = HEAVY.lock().await;
  let (app, location, org, a, on_a) = behind_a_runner_that_is_down(pool, 50_000).await;
  let db = &app.state.db;
  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();
  let candidates =
    "SELECT * FROM claim_candidates($1, $2, ARRAY['run', 'trial'], '{}', '{a}', 'process', false, 0, $3, $4, 120)";
  let mut connection = without_jit(db).await;
  let plan: Value = sqlx::query_scalar(
    "EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON)
     SELECT * FROM claim_candidates($1, $2, ARRAY['run', 'trial'], '{}', '{a}', 'process', false, 0, $3, $4, 120)",
  )
  .bind(location)
  .bind(org)
  .bind(ROOM)
  .bind(DEPTH)
  .fetch_one(&mut *connection)
  .await
  .unwrap();
  let mut scans = Vec::new();
  scans_of_jobs(&plan[0]["Plan"], &mut scans);
  assert_reads_head_windows(&scans, 1, "a head of work no runner here can run");
  let mut took = f64::MAX;
  for _ in 0..3 {
    let started = Instant::now();
    sqlx::query(candidates)
      .bind(location)
      .bind(org)
      .bind(ROOM)
      .bind(DEPTH)
      .execute(&mut *connection)
      .await
      .unwrap();
    took = took.min(started.elapsed().as_secs_f64() * 1000.0);
  }
  assert!(took < 30.0, "ranking took {took} ms");
  drop(connection);

  let offered = claim_as(&app, &a, 8, labelled_runner("a", 8)).await;
  assert_eq!(offered.len(), 8, "the a runner fills its room");
  assert!(checks_of(db, &offered).await.iter().all(|check| *check == on_a));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_pool_runner_is_given_its_browser_s_work_behind_another_browser_s(pool: PgPool) {
  let app = TestApp::new(pool);
  let db = &app.state.db;
  let location = public_location(db).await;
  let tenant = tenants(db, 1).await.remove(0);
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE id = $1")
    .bind(tenant.org)
    .execute(db)
    .await
    .unwrap();
  let in_browser = |browser: &'static str| {
    sqlx::query_scalar::<_, Uuid>(
      "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
       VALUES ($1, $2, $3, 'browser', jsonb_build_object('script', 'test(''x'', async () => {})', 'browser', $3),
               60, 60000)
       RETURNING id",
    )
    .bind(tenant.org)
    .bind(tenant.project)
    .bind(browser)
    .fetch_one(db)
  };
  let (firefox, chromium) = (
    in_browser("firefox").await.unwrap(),
    in_browser("chromium").await.unwrap(),
  );
  queue_check_runs(db, &tenant, firefox, location, 100, 10).await;
  queue_check_runs(db, &tenant, chromium, location, 100, 60).await;
  let runner = runner_at(db, location, "shared-1", &pool_runner(32, 8)).await;

  let offered = claim_as(&app, &runner, 8, pool_runner(32, 8)).await;
  assert_eq!(offered.len(), 8, "the chromium runner fills its room");
  assert!(checks_of(db, &offered).await.iter().all(|check| *check == chromium));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn queued_events_go_out_after_their_commit_and_never_after_a_rollback(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  let app = TestApp::new(listening(connect).await);
  let db = &app.state.db;
  ferricheck_server::engine::spawn_hub(&app.state);
  let tenants = tenants(db, 1).await;
  let org = tenants[0].org;
  let mut events = app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(db, org, None, EventKind::ConfigUpdated, serde_json::json!({}))
      .await
      .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  let event = |n: i32| (org, None, EventKind::RunCompleted, serde_json::json!({ "n": n }));

  let mut tx = db.begin().await.unwrap();
  ferricheck_server::events::publish_soon(&mut *tx, [event(0)])
    .await
    .unwrap();
  tx.rollback().await.unwrap();
  let mut tx = db.begin().await.unwrap();
  ferricheck_server::events::publish_soon(&mut *tx, (1..=3).map(event))
    .await
    .unwrap();
  assert!(
    tokio::time::timeout(Duration::from_millis(500), events.recv())
      .await
      .is_err(),
    "nothing goes out before the commit"
  );
  tx.commit().await.unwrap();
  let mut seen = Vec::new();
  while seen.len() < 3 {
    let next = tokio::time::timeout(Duration::from_secs(5), events.recv())
      .await
      .expect("the committed events")
      .unwrap();
    seen.push(next.data["n"].as_i64().unwrap());
  }
  assert_eq!(seen, [1, 2, 3], "in the order they were written, and none rolled back");
  assert_eq!(scalar(db, "SELECT count(*) FROM event_outbox").await, 0);
}
