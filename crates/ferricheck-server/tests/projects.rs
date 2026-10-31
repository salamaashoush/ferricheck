#![cfg(test)]
//! Projects as the web's navigation reads them: the status and counts each
//! one answers, and the projects a person opened most recently.

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const PUBLIC_LOCATION: &str = "00000000-0000-0000-0000-000000000001";

async fn project(app: &TestApp, cookie: &str, org: &str, slug: &str) -> Value {
  let found = app.get(&format!("/api/v1/orgs/{org}/projects/{slug}"), cookie).await;
  assert_eq!(found.status, StatusCode::OK, "{}", found.body);
  found.body
}

async fn heartbeat(app: &TestApp, cookie: &str, org: &str, project: &str, name: &str) -> Uuid {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/{project}/checks"),
      cookie,
      json!({ "name": name, "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().parse().unwrap()
}

/// What the check's latest run said at the public location.
async fn state(app: &TestApp, check: Uuid, status: &str) {
  sqlx::query(
    "INSERT INTO check_state (check_id, location_id, status, last_run_id, last_run_at, last_duration_ms)
     VALUES ($1, $2, $3, $4, now(), 10)
     ON CONFLICT (check_id, location_id) DO UPDATE SET status = EXCLUDED.status",
  )
  .bind(check)
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .bind(status)
  .bind(Uuid::now_v7())
  .execute(&app.state.db)
  .await
  .unwrap();
}

/// A finished suite run of `source` on `branch`.
async fn suite_run(app: &TestApp, project: &str, source: &str, branch: &str, status: &str) {
  sqlx::query(
    "INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, source, branch, status, total)
     SELECT org_id, id, $2, 'test', 'm', 'l', $3, $4, $5, 1 FROM projects WHERE id = $1",
  )
  .bind(project.parse::<Uuid>().unwrap())
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .bind(source)
  .bind(branch)
  .bind(status)
  .execute(&app.state.db)
  .await
  .unwrap();
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn status_follows_checks_suites_and_incidents(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("status@example.com", "Acme").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Storefront" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["status"], "empty");
  let id = created.body["id"].as_str().unwrap().to_owned();
  let now = || project(&app, &cookie, &org, "storefront");

  let checkout = heartbeat(&app, &cookie, &org, "storefront", "Checkout").await;
  let search = heartbeat(&app, &cookie, &org, "storefront", "Search").await;
  let fresh = now().await;
  assert_eq!(fresh["status"], "passing", "checks with no run yet are quiet");
  assert_eq!(fresh["counts"]["checks"], 2);

  state(&app, search, "degraded").await;
  let degraded = now().await;
  assert_eq!(degraded["status"], "degraded");
  assert_eq!(degraded["counts"]["degradedChecks"], 1);

  state(&app, checkout, "failed").await;
  let failing = now().await;
  assert_eq!(failing["status"], "failing");
  assert_eq!(failing["counts"]["failingChecks"], 1);
  assert_eq!(
    failing["counts"]["degradedChecks"], 1,
    "a failing check is not also degraded"
  );

  for check in [checkout, search] {
    let paused = app
      .request(
        Method::PATCH,
        &format!("/api/v1/orgs/{org}/projects/storefront/checks/{check}"),
        Some(&cookie),
        Some(json!({ "enabled": false })),
      )
      .await;
    assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  }
  let paused = now().await;
  assert_eq!(paused["status"], "paused", "a paused check's failure does not count");
  assert_eq!(paused["counts"]["pausedChecks"], 2);
  assert_eq!(paused["counts"]["failingChecks"], 0);

  // Suites count by their latest run on the project's default branch.
  suite_run(&app, &id, "web/e2e", "feature", "failed").await;
  assert_eq!(
    now().await["status"],
    "paused",
    "another branch's runs are not the project's"
  );
  suite_run(&app, &id, "web/e2e", "main", "failed").await;
  let suite_failing = now().await;
  assert_eq!(suite_failing["status"], "failing");
  assert_eq!(suite_failing["counts"]["suites"], 1);
  assert_eq!(suite_failing["counts"]["failingSuites"], 1);
  suite_run(&app, &id, "web/e2e", "main", "passed").await;
  suite_run(&app, &id, "api/tests", "main", "passed").await;
  let suites_pass = now().await;
  assert_eq!(suites_pass["status"], "passing");
  assert_eq!(suites_pass["counts"]["suites"], 2);
  assert_eq!(suites_pass["counts"]["failingSuites"], 0);

  let incident = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/incidents"),
      &cookie,
      json!({ "title": "Payments provider slow" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  let open = now().await;
  assert_eq!(open["status"], "degraded", "an open incident needs a look");
  assert_eq!(open["counts"]["openIncidents"], 1);

  // The list answers the same as the project.
  let listed = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await;
  let storefront = listed
    .body
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["slug"] == "storefront")
    .unwrap()
    .clone();
  assert_eq!(storefront["status"], open["status"]);
  assert_eq!(storefront["counts"], open["counts"]);
  let web = listed
    .body
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["slug"] == common::PROJECT)
    .unwrap()
    .clone();
  assert_eq!(web["status"], "empty");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_new_organization_has_no_project(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, _) = app.signup("first@example.com", "Acme").await;
  let created = app.post("/api/v1/orgs", &cookie, json!({ "name": "Globex" })).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let org = created.body["slug"].as_str().unwrap();
  let listed = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await;
  assert_eq!(listed.body, json!([]));

  let first = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Storefront", "slug": "shop" }),
    )
    .await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  assert_eq!(first.body["slug"], "shop");
  assert_eq!(first.body["role"], "admin");

  // A taken slug names the next free one.
  for _ in 0..2 {
    let n = app
      .get(&format!("/api/v1/orgs/{org}/projects"), &cookie)
      .await
      .body
      .as_array()
      .unwrap()
      .len();
    let free = format!("shop-{}", n + 1);
    let again = app
      .post(
        &format!("/api/v1/orgs/{org}/projects"),
        &cookie,
        json!({ "name": "Shop", "slug": "shop" }),
      )
      .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
    assert_eq!(again.body["error"]["field"], "slug", "{}", again.body);
    let message = again.body["error"]["message"].as_str().unwrap();
    assert!(message.contains(&free), "{message}");
    let taken = app
      .post(
        &format!("/api/v1/orgs/{org}/projects"),
        &cookie,
        json!({ "name": "Shop", "slug": free }),
      )
      .await;
    assert_eq!(taken.status, StatusCode::CREATED, "{}", taken.body);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recent_projects_belong_to_each_person(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("owner@example.com", "Acme").await;
  for name in ["Payments", "Storefront"] {
    let created = app
      .post(&format!("/api/v1/orgs/{org}/projects"), &owner, json!({ "name": name }))
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }
  let visited = |cookie: String| {
    let (app, org) = (&app, org.clone());
    async move {
      let listed = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await;
      let mut seen: Vec<(String, String)> = listed
        .body
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| Some((p["visitedAt"].as_str()?.to_owned(), p["slug"].as_str()?.to_owned())))
        .collect();
      seen.sort();
      seen.into_iter().rev().map(|(_, slug)| slug).collect::<Vec<_>>()
    }
  };
  let visit = |cookie: String, slug: &'static str| {
    let (app, org) = (&app, org.clone());
    async move {
      let answer = app
        .request(
          Method::PUT,
          &format!("/api/v1/orgs/{org}/projects/{slug}/visit"),
          Some(&cookie),
          None,
        )
        .await;
      assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
    }
  };
  assert_eq!(visited(owner.clone()).await, Vec::<String>::new());
  visit(owner.clone(), "payments").await;
  visit(owner.clone(), "storefront").await;
  visit(owner.clone(), "payments").await;
  assert_eq!(visited(owner.clone()).await, ["payments", "storefront"]);

  // Another session of the same person sees the same, a colleague their own.
  let signed_in = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "owner@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(signed_in.status, StatusCode::OK, "{}", signed_in.body);
  let again = signed_in.set_cookie.unwrap();
  assert_eq!(visited(again).await, ["payments", "storefront"]);

  let (colleague, _) = app.signup("colleague@example.com", "Colleague's own").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'member' FROM organizations o, users u
     WHERE o.slug = $1 AND u.email = 'colleague@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  assert_eq!(visited(colleague.clone()).await, Vec::<String>::new());
  visit(colleague.clone(), "storefront").await;
  assert_eq!(visited(colleague).await, ["storefront"]);
  assert_eq!(visited(owner.clone()).await, ["payments", "storefront"]);

  // A key has no person, so no Recent list.
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "ci", "role": "admin" }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let token = key.body["token"].as_str().unwrap();
  let refused = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/projects/payments/visit"),
      Some(token),
      None,
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
}
