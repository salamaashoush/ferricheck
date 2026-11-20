#![cfg(test)]

//! Sandbox isolation on pools: which work runs customer code, the pool's
//! rule for it, and the claim holding workers to that rule.

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use ferricheck_core::JobKind;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// What a current runner isolating as `isolation` says about itself.
fn capabilities(isolation: &str) -> Value {
  json!({
    "kinds": ["run", "trial", "suite", "session"],
    "browsers": [{ "name": "chromium", "version": "1.0" }],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": 16, "free": 16 }, "browser": { "total": 16, "free": 16 } },
    "labels": [],
    "isolation": isolation,
  })
}

/// The jobs offered to `runner` advertising `isolation`, sorted.
async fn offered(app: &TestApp, runner: &str, isolation: &str) -> Vec<Uuid> {
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 16, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": capabilities(isolation) }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let mut ids: Vec<Uuid> = claimed.body["offers"]
    .as_array()
    .cloned()
    .unwrap_or_default()
    .iter()
    .map(|offer| offer["id"].as_str().unwrap().parse().unwrap())
    .collect();
  ids.sort();
  ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
  ids.sort();
  ids
}

async fn org_id(app: &TestApp, slug: &str) -> Uuid {
  sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

/// A runner that joined the pool with a sandbox, as a public pool admits
/// only those; what it says when it calls in later is what is judged.
async fn new_runner(app: &TestApp, cookie: &str, org: &str, location: &str, name: &str) -> String {
  let key = app.location_key(cookie, org, location).await;
  app.register_as(&key, name, capabilities("sandbox")).await
}

/// A job of `kind` queued at `location` with `payload`, the way every path
/// that queues work does, leaving its requirements to the database.
async fn queue(app: &TestApp, org: Uuid, location: Uuid, kind: &str, payload: Value) -> Uuid {
  sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, scheduled_at)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, $3, 'manual', $4, now() - interval '1 second') RETURNING id",
  )
  .bind(org)
  .bind(location)
  .bind(kind)
  .bind(payload)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

fn trial(kind: &str, config: &Value) -> Value {
  json!({ "config": { "kind": kind, "config": config }, "timeoutMs": 10000 })
}

async fn isolation_of(app: &TestApp, job: Uuid) -> String {
  sqlx::query_scalar("SELECT isolation FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

/// One job of every kind, at `location`: the HTTP check first, the work
/// that runs customer code after it.
async fn every_kind(app: &TestApp, org: Uuid, location: Uuid) -> (Uuid, Vec<Uuid>) {
  let http = queue(
    app,
    org,
    location,
    "trial",
    trial("http", &json!({ "url": "https://example.com/health" })),
  )
  .await;
  let customer = vec![
    queue(
      app,
      org,
      location,
      "trial",
      trial("browser", &json!({ "script": "test('x', async () => {})" })),
    )
    .await,
    queue(
      app,
      org,
      location,
      "trial",
      trial("accessibility", &json!({ "url": "https://example.com" })),
    )
    .await,
    queue(
      app,
      org,
      location,
      "trial",
      trial("performance", &json!({ "url": "https://example.com" })),
    )
    .await,
    queue(app, org, location, "suite", json!({ "browser": "chromium" })).await,
    queue(app, org, location, "session", json!({})).await,
  ];
  (http, customer)
}

/// A public pool serves every organization, so it takes only workers that
/// run each job in a sandbox: one that would not is refused on every call,
/// and stops.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_public_pool_takes_only_sandboxed_workers(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  app.make_staff(&cookie).await;
  let org = org_id(&app, &slug).await;
  // A plan that runs more browser jobs at once on a shared pool than this
  // queues, so the claim is limited by isolation alone.
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE id = $1")
    .bind(org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let locations = format!("/api/v1/orgs/{slug}/locations");
  let public = app
    .post(&locations, &cookie, json!({ "name": "EU West", "public": true }))
    .await;
  assert_eq!(
    public.status,
    StatusCode::CREATED,
    "staff add public pools: {}",
    public.body
  );
  assert_eq!(public.body["isolation"], "sandbox", "{}", public.body);
  let refused = app
    .post(
      &locations,
      &cookie,
      json!({ "name": "Shared", "public": true, "isolation": "process" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  let id = public.body["id"].as_str().unwrap();
  let relaxed = app
    .request(
      Method::PATCH,
      &format!("{locations}/{id}"),
      Some(&cookie),
      Some(json!({ "isolation": "process" })),
    )
    .await;
  assert_eq!(relaxed.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", relaxed.body);

  let at: Uuid = id.parse().unwrap();
  let process = new_runner(&app, &cookie, &slug, id, "process-1").await;
  let sandbox = new_runner(&app, &cookie, &slug, id, "sandbox-1").await;
  let (http, customer) = every_kind(&app, org, at).await;
  assert_eq!(isolation_of(&app, http).await, "process");
  for job in &customer {
    assert_eq!(isolation_of(&app, *job).await, "sandbox", "{job}");
  }

  let refused = app
    .post(
      "/runner/v1/claim",
      &process,
      json!({ "capacity": 16, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": capabilities("process") }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("start this runner with FERRICHECK_SANDBOX"),
    "{}",
    refused.body
  );
  let mut every = customer;
  every.push(http);
  assert_eq!(
    offered(&app, &sandbox, "sandbox").await,
    sorted(every),
    "a sandboxed worker takes all of it"
  );
}

/// The platform's runners join a public pool with its keys, which staff
/// make, and only with a sandbox.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_public_pool_registers_only_sandboxed_runners(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  app.make_staff(&cookie).await;
  let public = app
    .post(
      &format!("/api/v1/orgs/{slug}/locations"),
      &cookie,
      json!({ "name": "EU West", "public": true }),
    )
    .await;
  assert_eq!(public.status, StatusCode::CREATED, "{}", public.body);
  let id = public.body["id"].as_str().unwrap();
  let key = app
    .post(
      &format!("/api/v1/orgs/{slug}/locations/{id}/keys"),
      &cookie,
      json!({ "name": "fleet" }),
    )
    .await;
  assert_eq!(
    key.status,
    StatusCode::CREATED,
    "staff keys a public pool: {}",
    key.body
  );
  let key = key.body["token"].as_str().unwrap();
  let register = |isolation: &str| {
    json!({ "instance": Uuid::now_v7(), "hostname": "worker-1", "version": "0.1.0", "protocol": 5,
            "capabilities": capabilities(isolation) })
  };
  let refused = app.post("/runner/v1/register", key, register("process")).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let runners: i64 = sqlx::query_scalar("SELECT count(*) FROM runners WHERE location_id = $1::uuid")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(runners, 0, "a refused runner is not made");
  let joined = app.post("/runner/v1/register", key, register("sandbox")).await;
  assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);

  let (other, other_slug) = app.signup("bob@example.com", "Globex").await;
  let forbidden = app
    .post(
      &format!("/api/v1/orgs/{other_slug}/locations/{id}/keys"),
      &other,
      json!({ "name": "mine" }),
    )
    .await;
  assert_eq!(forbidden.status, StatusCode::FORBIDDEN, "{}", forbidden.body);
}

/// Nothing writes a public pool that requires less than a sandbox, except
/// the embedded runner's `local` and the control plane's own location.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_database_keeps_public_pools_sandboxed(pool: PgPool) {
  let insert = |slug: &'static str| {
    sqlx::query("INSERT INTO locations (slug, name, region) VALUES ($1, $1, '') RETURNING id").bind(slug)
  };
  let shared: Uuid = insert("shared")
    .fetch_one(&pool)
    .await
    .map(|row| sqlx::Row::get(&row, 0))
    .unwrap();
  let relaxed = sqlx::query("UPDATE locations SET isolation = 'process' WHERE id = $1")
    .bind(shared)
    .execute(&pool)
    .await;
  assert!(relaxed.is_err(), "a public pool cannot require less than a sandbox");
  let local: Uuid = insert("local")
    .fetch_one(&pool)
    .await
    .map(|row| sqlx::Row::get(&row, 0))
    .unwrap();
  sqlx::query("UPDATE locations SET isolation = 'process' WHERE id = $1")
    .bind(local)
    .execute(&pool)
    .await
    .expect("the embedded runner's pool takes what its runner gives");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_private_pool_chooses_its_isolation(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let org = org_id(&app, &slug).await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let at: Uuid = location.parse().unwrap();
  let listed = app.get(&format!("/api/v1/orgs/{slug}/locations"), &cookie).await;
  let mine = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|pool| pool["id"] == location.as_str())
    .unwrap();
  assert_eq!(mine["isolation"], "process", "a private pool trusts its own machines");

  let (http, customer) = every_kind(&app, org, at).await;
  let mut everything = customer.clone();
  everything.push(http);
  assert_eq!(
    offered(&app, &runner, "process").await,
    sorted(everything),
    "a private pool's process workers take everything"
  );

  let script = queue(
    &app,
    org,
    at,
    "trial",
    trial("browser", &json!({ "script": "test('x', async () => {})" })),
  )
  .await;
  let tightened = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{slug}/locations/{location}"),
      Some(&cookie),
      Some(json!({ "isolation": "sandbox" })),
    )
    .await;
  assert_eq!(tightened.status, StatusCode::OK, "{}", tightened.body);
  assert_eq!(tightened.body["isolation"], "sandbox");
  assert_eq!(
    isolation_of(&app, script).await,
    "sandbox",
    "work already waiting takes the new rule"
  );
  assert_eq!(offered(&app, &runner, "process").await, Vec::<Uuid>::new());
  assert_eq!(offered(&app, &runner, "sandbox").await, [script]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_claim_holds_work_queued_before_a_pool_tightened_to_its_rule(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let org = org_id(&app, &slug).await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let at: Uuid = location.parse().unwrap();
  let script = queue(
    &app,
    org,
    at,
    "trial",
    trial("browser", &json!({ "script": "test('x', async () => {})" })),
  )
  .await;
  assert_eq!(isolation_of(&app, script).await, "process");
  sqlx::query("UPDATE locations SET isolation = 'sandbox' WHERE id = $1")
    .bind(at)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    offered(&app, &runner, "process").await,
    Vec::<Uuid>::new(),
    "the pool's rule as it stands, not the job's stale copy"
  );
  assert_eq!(offered(&app, &runner, "sandbox").await, [script]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_database_and_the_runner_agree_on_what_runs_customer_code(pool: PgPool) {
  for kind in JobKind::ALL {
    for browser in [None, Some("chromium")] {
      let in_sql: bool = sqlx::query_scalar("SELECT job_runs_customer_code($1, $2)")
        .bind(kind.as_str())
        .bind(browser)
        .fetch_one(&pool)
        .await
        .unwrap();
      assert_eq!(
        in_sql,
        kind.runs_customer_code(browser.is_some()),
        "{kind} with browser {browser:?}"
      );
    }
  }
}

/// The embedded runner runs jobs in its own process only in a single-binary
/// install: other replicas calling in lately refuse it, a crashed run of
/// its own does not.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_embedded_runner_counts_the_replicas_beside_it(pool: PgPool) {
  let replica = |runs_jobs: bool, seen: &'static str| {
    sqlx::query(
      "INSERT INTO replicas (id, version, operator_key, started_at, runs_jobs, seen_at)
       VALUES ($1, '0.1.0', 'aa', now(), $2, now() - $3::interval)",
    )
    .bind(Uuid::now_v7())
    .bind(runs_jobs)
    .bind(seen)
  };
  let others = || ferricheck_server::engine::platform::other_replicas(&pool);
  assert_eq!(others().await.unwrap(), 0);
  replica(true, "10 seconds").execute(&pool).await.unwrap();
  assert_eq!(others().await.unwrap(), 0, "its own last run, crashed");
  replica(false, "10 minutes").execute(&pool).await.unwrap();
  assert_eq!(others().await.unwrap(), 0, "a replica long gone");
  replica(false, "5 seconds").execute(&pool).await.unwrap();
  assert_eq!(others().await.unwrap(), 1);
}
