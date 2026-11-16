#![cfg(test)]

//! A private location limited to chosen projects: the projects it does not
//! run are refused it everywhere work picks a location, its runners are
//! never offered their work, narrowing it is refused while their checks use
//! it, moves into a project it does not run are refused, and a deleted
//! project's grant comes back with its restore.

mod common;

use axum::http::{Method, StatusCode};
use common::{Response, TestApp};
use ferricheck_server::engine::scheduler::{reap, schedule_due};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  /// Office, a private location with one runner.
  location: Uuid,
  runner: String,
  /// A shared location every project may use.
  shared: Uuid,
}

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  // Checks here run from two locations, past Free's one.
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&slug)
    .execute(&app.state.db)
    .await
    .unwrap();
  let payments = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects"),
      &cookie,
      json!({ "name": "Payments", "slug": "payments" }),
    )
    .await;
  assert_eq!(payments.status, StatusCode::CREATED, "{}", payments.body);
  let (location, runner) = app.location(&cookie, &slug).await;
  let org = sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let shared = sqlx::query_scalar!("INSERT INTO locations (slug, name) VALUES ('shared', 'Shared') RETURNING id")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Place {
    app,
    cookie,
    slug,
    org,
    location: location.parse().unwrap(),
    runner,
    shared,
  }
}

impl Place {
  fn org_path(&self, rest: &str) -> String {
    format!("/api/v1/orgs/{}/{rest}", self.slug)
  }

  fn in_project(&self, project: &str, rest: &str) -> String {
    format!("/api/v1/orgs/{}/projects/{project}/{rest}", self.slug)
  }

  async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Response {
    self.app.request(method, path, Some(&self.cookie), body).await
  }

  async fn grant(&self, body: Value) -> Response {
    self
      .send(
        Method::PUT,
        &self.org_path(&format!("locations/{}/grant", self.location)),
        Some(body),
      )
      .await
  }

  async fn limit_to(&self, projects: &[&str]) {
    let granted = self.grant(json!({ "allProjects": false, "projects": projects })).await;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);
  }

  async fn check(&self, project: &str, name: &str, locations: &[Uuid]) -> Response {
    self
      .send(
        Method::POST,
        &self.in_project(project, "checks"),
        Some(json!({ "name": name, "kind": "http", "intervalSeconds": 300,
                     "config": { "url": "https://example.com/health" }, "locations": locations })),
      )
      .await
  }

  async fn created_check(&self, project: &str, name: &str, locations: &[Uuid]) -> Uuid {
    let check = self.check(project, name, locations).await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    check.body["id"].as_str().unwrap().parse().unwrap()
  }

  async fn project_id(&self, slug: &str) -> Uuid {
    sqlx::query_scalar!(
      "SELECT id FROM projects WHERE org_id = $1 AND slug = $2",
      self.org,
      slug
    )
    .fetch_one(&self.app.state.db)
    .await
    .unwrap()
  }

  /// A test queued at the office for `project`, due a minute ago, as the
  /// API queues one, without the API's refusal in front of it.
  async fn trial(&self, project: &str) -> Uuid {
    sqlx::query_scalar(
      "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, scheduled_at)
       VALUES ($1, $2, $3, 'trial', 'manual', jsonb_build_object('config', $4::jsonb, 'timeoutMs', 10000),
               now() - interval '1 minute')
       RETURNING id",
    )
    .bind(self.org)
    .bind(self.project_id(project).await)
    .bind(self.location)
    .bind(json!({ "kind": "http", "config": { "url": "https://example.com/health" } }))
    .fetch_one(&self.app.state.db)
    .await
    .unwrap()
  }

  async fn claim(&self) -> Vec<Uuid> {
    let claimed = self
      .app
      .post(
        "/runner/v1/claim",
        &self.runner,
        json!({ "capacity": 8, "waitMs": 0, "version": "0.1.0", "protocol": 5, "capabilities": capabilities() }),
      )
      .await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    let mut ids: Vec<Uuid> = claimed.body["offers"]
      .as_array()
      .into_iter()
      .flatten()
      .map(|offer| offer["id"].as_str().unwrap().parse().unwrap())
      .collect();
    ids.sort();
    ids
  }

  async fn job(&self, id: Uuid) -> (String, Option<Value>) {
    let row = sqlx::query!("SELECT status, result FROM jobs WHERE id = $1", id)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap();
    (row.status, row.result)
  }

  async fn location_slugs(&self, project: &str) -> Vec<String> {
    let listed = self
      .send(Method::GET, &self.in_project(project, "locations"), None)
      .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    listed.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|location| location["slug"].as_str().unwrap().to_owned())
      .collect()
  }
}

fn capabilities() -> Value {
  json!({
    "kinds": ["run", "trial", "session", "suite"],
    "browsers": [{ "name": "chromium", "version": "1.0" }],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } },
    "labels": [],
    "isolation": "process",
  })
}

fn refused(response: &Response, field: &str) {
  assert_eq!(
    response.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{field}: {}",
    response.body
  );
  let message = response.body["error"]["message"]
    .as_str()
    .unwrap_or_else(|| panic!("{field}: {}", response.body));
  assert!(
    message.contains("Office is not granted to Web"),
    "names the location and the project: {message}"
  );
  if field != "deploy" {
    assert_eq!(response.body["error"]["field"], field, "{}", response.body);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_project_a_location_does_not_run_is_refused_it_wherever_work_picks_one(pool: PgPool) {
  let p = place(pool).await;
  let fresh = p
    .send(Method::GET, &p.org_path(&format!("locations/{}", p.location)), None)
    .await;
  assert_eq!(
    fresh.body["grant"],
    json!({ "allProjects": true, "projects": [], "hiddenProjects": 0 })
  );
  let health = p.created_check("web", "Health", &[p.shared]).await;
  p.limit_to(&["payments"]).await;

  let location = p
    .send(Method::GET, &p.org_path(&format!("locations/{}", p.location)), None)
    .await;
  assert_eq!(location.body["grant"]["allProjects"], false);
  assert_eq!(location.body["grant"]["projects"][0]["slug"], "payments");
  let grant = p
    .send(
      Method::GET,
      &p.org_path(&format!("locations/{}/grant", p.location)),
      None,
    )
    .await;
  assert_eq!(grant.body, location.body["grant"]);
  assert_eq!(p.location_slugs("web").await, ["shared"]);
  assert_eq!(p.location_slugs("payments").await, ["shared", "office"]);

  refused(&p.check("web", "Intranet", &[p.location]).await, "locations");
  let edited = p
    .send(
      Method::PATCH,
      &p.in_project("web", &format!("checks/{health}")),
      Some(json!({ "locations": [p.shared, p.location] })),
    )
    .await;
  refused(&edited, "locations");
  let test = p
    .send(
      Method::POST,
      &p.in_project("web", "checks/test"),
      Some(json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": p.location })),
    )
    .await;
  refused(&test, "locationId");
  let run = p
    .send(
      Method::POST,
      &p.in_project("web", &format!("checks/{health}/run")),
      Some(json!({ "locations": [p.location] })),
    )
    .await;
  refused(&run, "locations");
  let batch = p
    .send(
      Method::POST,
      &p.in_project("web", "batches"),
      Some(json!({ "checks": [health], "locations": ["office"] })),
    )
    .await;
  refused(&batch, "locations");
  let digest = "a".repeat(64);
  let suite = p
    .send(
      Method::POST,
      &p.in_project("web", "suite-runs"),
      Some(json!({ "manifest": digest, "listing": digest, "location": "office" })),
    )
    .await;
  refused(&suite, "location");
  let session = p
    .send(
      Method::POST,
      &p.in_project("web", "sessions"),
      Some(json!({ "locationId": p.location, "kind": "mcp" })),
    )
    .await;
  refused(&session, "locationId");
  let deploy = p
    .send(
      Method::POST,
      &p.in_project("web", "deploy"),
      Some(
        json!({ "checks": [{ "key": "intranet", "name": "Intranet", "kind": "http",
                                "config": { "url": "https://example.com" }, "intervalSeconds": 300,
                                "locations": ["office"] }] }),
      ),
    )
    .await;
  refused(&deploy, "deploy");
  let checks: i64 = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM check_locations WHERE location_id = $1"#,
    p.location
  )
  .fetch_one(&p.app.state.db)
  .await
  .unwrap();
  assert_eq!(checks, 0, "nothing refused was saved");

  p.created_check("payments", "Card gateway", &[p.location]).await;
  let tested = p
    .send(
      Method::POST,
      &p.in_project("payments", "checks/test"),
      Some(json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": p.location })),
    )
    .await;
  assert_eq!(tested.status, StatusCode::ACCEPTED, "{}", tested.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_runner_at_a_limited_location_is_never_handed_another_projects_work(pool: PgPool) {
  let p = place(pool).await;
  let intranet = p.created_check("web", "Intranet", &[p.location]).await;
  let gateway = p.created_check("payments", "Card gateway", &[p.location]).await;
  sqlx::query!("DELETE FROM check_locations WHERE check_id = $1", intranet)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  p.limit_to(&["payments"]).await;
  // Rows the API refuses, written past it: a test of Web's queued at the
  // office, and Web's check running there again.
  let theirs = p.trial("web").await;
  let ours = p.trial("payments").await;
  sqlx::query!(
    "INSERT INTO check_locations (check_id, location_id) VALUES ($1, $2)",
    intranet,
    p.location
  )
  .execute(&p.app.state.db)
  .await
  .unwrap();
  sqlx::query!(
    "INSERT INTO schedules (check_id, location_id, next_run_at) VALUES ($1, $2, now() - interval '1 minute')
     ON CONFLICT (check_id, location_id) DO UPDATE SET next_run_at = excluded.next_run_at",
    intranet,
    p.location
  )
  .execute(&p.app.state.db)
  .await
  .unwrap();
  sqlx::query!(
    "UPDATE schedules SET next_run_at = now() - interval '1 minute' WHERE check_id = $1",
    gateway
  )
  .execute(&p.app.state.db)
  .await
  .unwrap();
  schedule_due(&p.app.state).await.unwrap();
  let scheduled = sqlx::query!(
    "SELECT id, check_id FROM jobs WHERE kind = 'run' AND status = 'queued' AND location_id = $1",
    p.location
  )
  .fetch_all(&p.app.state.db)
  .await
  .unwrap();
  let theirs_run = scheduled.iter().find(|job| job.check_id == Some(intranet)).unwrap().id;
  let ours_run = scheduled.iter().find(|job| job.check_id == Some(gateway)).unwrap().id;

  let mut expected = vec![ours, ours_run];
  expected.sort();
  assert_eq!(p.claim().await, expected, "only Payments' work is offered");
  assert!(p.claim().await.is_empty(), "and Web's never is");

  // Settled with why, once the grace for a grant changing back is over.
  sqlx::query!(
    "UPDATE jobs SET scheduled_at = now() - interval '1 minute' WHERE id = ANY($1)",
    &[theirs, theirs_run]
  )
  .execute(&p.app.state.db)
  .await
  .unwrap();
  reap(&p.app.state).await.unwrap();
  let (status, result) = p.job(theirs).await;
  assert_eq!(status, "cancelled");
  let reason = result.unwrap()["error"].as_str().unwrap().to_owned();
  assert!(reason.contains("Office is not granted to Web"), "{reason}");
  let run = sqlx::query!("SELECT status, error FROM runs WHERE job_id = $1", theirs_run)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(run.status, "error");
  assert!(
    run.error.unwrap().contains("Office is not granted to Web"),
    "the run says why it did not run"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn narrowing_a_grant_is_refused_while_checks_of_projects_left_out_use_it(pool: PgPool) {
  let p = place(pool).await;
  let intranet = p.created_check("web", "Intranet", &[p.location]).await;
  let vpn = p.created_check("web", "VPN", &[p.location, p.shared]).await;
  p.created_check("payments", "Card gateway", &[p.location]).await;

  let narrowed = p.grant(json!({ "allProjects": false, "projects": ["payments"] })).await;
  assert_eq!(narrowed.status, StatusCode::CONFLICT, "{}", narrowed.body);
  let message = narrowed.body["error"]["message"].as_str().unwrap();
  assert!(message.contains("Web (2 checks)"), "{message}");
  assert!(!message.contains("Payments"), "{message}");
  let none = p.grant(json!({ "allProjects": false, "projects": [] })).await;
  assert_eq!(none.status, StatusCode::CONFLICT, "{}", none.body);
  let message = none.body["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("Payments (1 check)") && message.contains("Web (2 checks)"),
    "{message}"
  );
  let still = p
    .send(
      Method::GET,
      &p.org_path(&format!("locations/{}/grant", p.location)),
      None,
    )
    .await;
  assert_eq!(still.body["allProjects"], true, "a refused change changes nothing");
  let both = p.grant(json!({ "allProjects": true, "projects": ["web"] })).await;
  assert_eq!(both.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", both.body);

  for check in [intranet, vpn] {
    let moved = p
      .send(
        Method::PATCH,
        &p.in_project("web", &format!("checks/{check}")),
        Some(json!({ "locations": [p.shared] })),
      )
      .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  }
  let waiting = p.trial("web").await;
  let kept = p.trial("payments").await;
  let narrowed = p.grant(json!({ "allProjects": false, "projects": ["payments"] })).await;
  assert_eq!(narrowed.status, StatusCode::OK, "{}", narrowed.body);
  assert_eq!(narrowed.body["projects"][0]["slug"], "payments");
  assert_eq!(p.job(waiting).await.0, "cancelled", "Web's waiting work is called off");
  assert_eq!(p.job(kept).await.0, "queued");

  let shared = p
    .send(
      Method::PUT,
      &p.org_path(&format!("locations/{}/grant", p.shared)),
      Some(json!({ "allProjects": false, "projects": ["web"] })),
    )
    .await;
  assert_ne!(
    shared.status,
    StatusCode::OK,
    "a shared location runs every project's work"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_move_into_a_project_a_location_does_not_run_is_refused_in_the_dry_run(pool: PgPool) {
  let p = place(pool).await;
  let intranet = p.created_check("web", "Intranet", &[p.location, p.shared]).await;
  p.limit_to(&["web"]).await;
  let request = |dry_run: bool| json!({ "checks": [intranet], "to": "payments", "dryRun": dry_run });

  let plan = p
    .send(Method::POST, &p.in_project("web", "checks/move"), Some(request(true)))
    .await;
  assert_eq!(plan.status, StatusCode::OK, "{}", plan.body);
  assert_eq!(plan.body["checks"][0]["outcome"], "refused");
  let why = plan.body["checks"][0]["refused"].as_str().unwrap();
  assert!(why.contains("Office") && why.contains("Payments"), "{why}");
  let moved = p
    .send(Method::POST, &p.in_project("web", "checks/move"), Some(request(false)))
    .await;
  assert_eq!(moved.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", moved.body);
  let project: Uuid = sqlx::query_scalar!("SELECT project_id FROM checks WHERE id = $1", intranet)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(project, p.project_id("web").await, "nothing moved");

  // Granted, it moves, and its jobs go with it.
  let run = p
    .send(
      Method::POST,
      &p.in_project("web", &format!("checks/{intranet}/run")),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  p.limit_to(&["web", "payments"]).await;
  let plan = p
    .send(Method::POST, &p.in_project("web", "checks/move"), Some(request(true)))
    .await;
  assert_eq!(plan.body["checks"][0]["outcome"], "moves", "{}", plan.body);
  let moved = p
    .send(Method::POST, &p.in_project("web", "checks/move"), Some(request(false)))
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  let jobs: Vec<Uuid> = sqlx::query_scalar!("SELECT project_id FROM jobs WHERE check_id = $1", intranet)
    .fetch_all(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(jobs, [p.project_id("payments").await; 2], "its jobs follow it");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_deleted_projects_grant_waits_for_its_restore(pool: PgPool) {
  let p = place(pool).await;
  let payments = p.project_id("payments").await;
  p.created_check("payments", "Card gateway", &[p.location]).await;
  p.limit_to(&["web", "payments"]).await;

  let deleted = p.send(Method::DELETE, &p.org_path("projects/payments"), None).await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  let grant = p
    .send(
      Method::GET,
      &p.org_path(&format!("locations/{}/grant", p.location)),
      None,
    )
    .await;
  let slugs: Vec<&str> = grant.body["projects"]
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, ["web"], "a deleted project leaves the grant");
  assert_eq!(grant.body["hiddenProjects"], 0);
  // Set while it is deleted, the grant keeps its row: it was not offered
  // to whoever set it.
  p.limit_to(&["web"]).await;

  let restored = p
    .send(
      Method::POST,
      &p.org_path(&format!("deleted-projects/{payments}/restore")),
      Some(json!({})),
    )
    .await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  let grant = p
    .send(
      Method::GET,
      &p.org_path(&format!("locations/{}/grant", p.location)),
      None,
    )
    .await;
  let slugs: Vec<&str> = grant.body["projects"]
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, ["payments", "web"], "the restore brings its grant back");
  assert_eq!(p.location_slugs("payments").await, ["shared", "office"]);

  // A project deleted while every project may use the location has no row
  // to keep: limiting the location then is refused while its checks would
  // come back to it, and it does not come back granted otherwise.
  p.grant(json!({ "allProjects": true })).await;
  let deleted = p.send(Method::DELETE, &p.org_path("projects/payments"), None).await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  let narrowed = p.grant(json!({ "allProjects": false, "projects": ["web"] })).await;
  assert_eq!(narrowed.status, StatusCode::CONFLICT, "{}", narrowed.body);
  let message = narrowed.body["error"]["message"].as_str().unwrap();
  assert!(message.contains("Payments (deleted, 1 check)"), "{message}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_project_restored_after_its_location_was_limited_without_it_is_not_granted(pool: PgPool) {
  let p = place(pool).await;
  let payments = p.project_id("payments").await;
  let deleted = p.send(Method::DELETE, &p.org_path("projects/payments"), None).await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  p.limit_to(&["web"]).await;
  let restored = p
    .send(
      Method::POST,
      &p.org_path(&format!("deleted-projects/{payments}/restore")),
      Some(json!({})),
    )
    .await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  assert_eq!(p.location_slugs("payments").await, ["shared"]);
  assert_eq!(p.location_slugs("web").await, ["shared", "office"]);
}
