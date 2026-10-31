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
    "kinds": ["run", "trial", "explore", "suite", "session"],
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
      json!({ "capacity": 16, "waitMs": 0, "version": "test", "protocol": 2, "capabilities": capabilities(isolation) }),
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

async fn new_runner(app: &TestApp, cookie: &str, org: &str, location: &str, name: &str) -> String {
  let runner = app
    .post(
      &format!("/api/v1/orgs/{org}/locations/{location}/runners"),
      cookie,
      json!({ "name": name }),
    )
    .await;
  assert_eq!(runner.status, StatusCode::CREATED, "{}", runner.body);
  runner.body["token"].as_str().unwrap().to_owned()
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
      "explore",
      json!({ "url": "https://example.com", "browser": "chromium" }),
    )
    .await,
    queue(app, org, location, "suite", json!({ "browser": "chromium" })).await,
    queue(app, org, location, "session", json!({})).await,
  ];
  (http, customer)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_public_pool_offers_customer_code_only_to_sandboxed_workers(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let org = org_id(&app, &slug).await;
  let locations = format!("/api/v1/orgs/{slug}/locations");
  let public = app
    .post(&locations, &cookie, json!({ "name": "EU West", "public": true }))
    .await;
  assert_eq!(
    public.status,
    StatusCode::CREATED,
    "the first account is staff: {}",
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

  assert_eq!(
    offered(&app, &process, "process").await,
    [http],
    "a process worker takes only what runs no customer code"
  );
  let first_protocol = app
    .post(
      "/runner/v1/claim",
      &process,
      json!({ "capacity": 8, "waitMs": 0, "version": "0.1.0", "slots": 8 }),
    )
    .await;
  assert_eq!(first_protocol.status, StatusCode::OK, "{}", first_protocol.body);
  assert_eq!(
    first_protocol.body["jobs"],
    json!([]),
    "a runner advertising nothing isolates nothing"
  );
  assert_eq!(offered(&app, &sandbox, "sandbox").await, sorted(customer));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_private_pool_chooses_its_isolation(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let org = org_id(&app, &slug).await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let at: Uuid = location.parse().unwrap();
  let listed = app.get(&format!("/api/v1/orgs/{slug}/locations"), &cookie).await;
  let mine = listed
    .body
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
