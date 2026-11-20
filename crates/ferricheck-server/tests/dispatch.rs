#![cfg(test)]

//! The dispatch path at volume: what a claim reads with a long queue, how
//! fast work past its deadline leaves it, and what the sweeps take at once.
//! Time is asserted loosely; what is asserted tightly is the shape of the
//! plans and the rows they read, which a slow machine does not change.

mod common;

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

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
  let plan: Value = sqlx::query_scalar(
    "EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON)
     SELECT * FROM claim_candidates($1, NULL, ARRAY['run', 'trial'], '{}', '{}', 'sandbox', false, 0, $2, $3, 120)",
  )
  .bind(location)
  .bind(ROOM)
  .bind(DEPTH)
  .fetch_one(db)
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
  .execute(db)
  .await
  .unwrap();
  (scans, started.elapsed().as_secs_f64() * 1000.0)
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
  let location = public_location(db).await;
  let tenants = tenants(db, orgs).await;
  // Statistics taken while nothing is queued, as after a quiet night: the
  // planner then expects every organization's queue to be empty.
  sqlx::query("ANALYZE jobs").execute(db).await.unwrap();
  let per_tenant = 100_000 / i64::from(orgs);
  queue_runs(db, location, &tenants, per_tenant * 9 / 10, 1, 120).await;
  queue_api_runs(db, location, &tenants, per_tenant / 10).await;
  let (scans, _) = fastest(db, location).await;
  assert_reads_head_windows(&scans, orgs, "statistics of an empty queue");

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
