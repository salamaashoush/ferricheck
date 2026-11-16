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

/// A finished suite run of `source` on `branch`, in the suite that source
/// names.
async fn suite_run(app: &TestApp, project: &str, source: &str, branch: &str, status: &str) {
  sqlx::query(
    "INSERT INTO suites (org_id, project_id, source, name) SELECT org_id, id, $2, $2 FROM projects WHERE id = $1
     ON CONFLICT (project_id, source) DO NOTHING",
  )
  .bind(project.parse::<Uuid>().unwrap())
  .bind(source)
  .execute(&app.state.db)
  .await
  .unwrap();
  sqlx::query(
    "INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, suite_id, branch, status, total)
     SELECT p.org_id, p.id, $2, 'test', 'm', 'l', s.id, $4, $5, 1
     FROM projects p JOIN suites s ON s.project_id = p.id AND s.source = $3 WHERE p.id = $1",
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

/// Checks passing are those whose latest run passed everywhere they ran:
/// never a check that has not run yet, one failing or degraded at any
/// location, or one paused.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_passing_counts_only_checks_whose_latest_runs_passed(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("passing@example.com", "Acme").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Storefront" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let office = app
    .post(
      &format!("/api/v1/orgs/{org}/locations"),
      &cookie,
      json!({ "name": "Office" }),
    )
    .await;
  assert_eq!(office.status, StatusCode::CREATED, "{}", office.body);
  let office: Uuid = office.body["id"].as_str().unwrap().parse().unwrap();

  heartbeat(&app, &cookie, &org, "storefront", "Never run").await;
  let passed = heartbeat(&app, &cookie, &org, "storefront", "Passed").await;
  state(&app, passed, "passed").await;
  let split = heartbeat(&app, &cookie, &org, "storefront", "Passed here, failed there").await;
  state(&app, split, "passed").await;
  sqlx::query(
    "INSERT INTO check_state (check_id, location_id, status, last_run_id, last_run_at, last_duration_ms)
     VALUES ($1, $2, 'failed', $3, now(), 10)",
  )
  .bind(split)
  .bind(office)
  .bind(Uuid::now_v7())
  .execute(&app.state.db)
  .await
  .unwrap();
  let degraded = heartbeat(&app, &cookie, &org, "storefront", "Degraded").await;
  state(&app, degraded, "degraded").await;
  let paused = heartbeat(&app, &cookie, &org, "storefront", "Paused").await;
  state(&app, paused, "passed").await;
  let patched = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/storefront/checks/{paused}"),
      Some(&cookie),
      Some(json!({ "enabled": false })),
    )
    .await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);

  let counts = project(&app, &cookie, &org, "storefront").await["counts"].clone();
  assert_eq!(counts["checks"], 5);
  assert_eq!(counts["passingChecks"], 1, "{counts}");
  assert_eq!(counts["failingChecks"], 1);
  assert_eq!(counts["degradedChecks"], 1);
  assert_eq!(counts["pausedChecks"], 1);
  let listed = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await;
  let storefront = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["slug"] == "storefront")
    .unwrap();
  assert_eq!(storefront["counts"]["passingChecks"], 1, "the list says the same");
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
  let storefront = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["slug"] == "storefront")
    .unwrap()
    .clone();
  assert_eq!(storefront["status"], open["status"]);
  assert_eq!(storefront["counts"], open["counts"]);
  let web = listed.body["items"]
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
  assert_eq!(listed.body["items"], json!([]));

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
    let n = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await.body["items"]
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
      let mut seen: Vec<(String, String)> = listed.body["items"]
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

// Lifecycle -----------------------------------------------------------------------

async fn create_project(app: &TestApp, cookie: &str, org: &str, name: &str, slug: &str) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      cookie,
      json!({ "name": name, "slug": slug }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

async fn check_of(app: &TestApp, cookie: &str, org: &str, project: &str, id: Uuid) -> Value {
  let found = app
    .get(&format!("/api/v1/orgs/{org}/projects/{project}/checks/{id}"), cookie)
    .await;
  assert_eq!(found.status, StatusCode::OK, "{}", found.body);
  found.body
}

async fn lifecycle(app: &TestApp, cookie: &str, org: &str, project: &str, action: &str) -> Value {
  let answer = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/{project}/{action}"),
      cookie,
      json!({}),
    )
    .await;
  assert_eq!(answer.status, StatusCode::OK, "{action}: {}", answer.body);
  answer.body
}

async fn scheduled(app: &TestApp, checks: &[Uuid]) -> (i64, i64) {
  let schedules: i64 = sqlx::query_scalar("SELECT count(*) FROM schedules WHERE check_id = ANY($1)")
    .bind(checks)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let deadlines: i64 = sqlx::query_scalar("SELECT count(*) FROM heartbeat_deadlines WHERE check_id = ANY($1)")
    .bind(checks)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  (schedules, deadlines)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn archive_pauses_exactly_the_enabled_checks_and_unarchive_restores_them(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("archive@example.com", "Acme").await;
  create_project(&app, &cookie, &org, "Storefront", "storefront").await;
  let (location, _) = app.location(&cookie, &org).await;
  let http = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/checks"),
      &cookie,
      json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(http.status, StatusCode::CREATED, "{}", http.body);
  let http: Uuid = http.body["id"].as_str().unwrap().parse().unwrap();
  let checkout = heartbeat(&app, &cookie, &org, "storefront", "Checkout").await;
  let paused_by_hand = heartbeat(&app, &cookie, &org, "storefront", "Nightly").await;
  let paused = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/storefront/checks/{paused_by_hand}"),
      Some(&cookie),
      Some(json!({ "enabled": false })),
    )
    .await;
  assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  let all = [http, checkout, paused_by_hand];
  assert_eq!(scheduled(&app, &all).await, (1, 1));

  let archived = lifecycle(&app, &cookie, &org, "storefront", "archive").await;
  assert!(archived["archivedAt"].is_string(), "{archived}");
  assert_eq!(archived["archivedBy"], "Salama");
  assert_eq!(
    archived["can"],
    json!(["project.archive", "project.delete", "audit.read"]),
    "an archived project reads only"
  );
  for check in all {
    assert_eq!(
      check_of(&app, &cookie, &org, "storefront", check).await["enabled"],
      false
    );
  }
  assert_eq!(scheduled(&app, &all).await, (0, 0), "nothing is scheduled");
  let listed = app.get(&format!("/api/v1/orgs/{org}/projects"), &cookie).await;
  let shown = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["slug"] == "storefront")
    .unwrap();
  assert!(shown["archivedAt"].is_string(), "archived projects stay in the list");

  // Every change is refused, saying why.
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/checks"),
      &cookie,
      json!({ "name": "Search", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CONFLICT, "{}", created.body);
  assert_eq!(created.body["error"]["message"], "project storefront is archived");
  let resumed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/storefront/checks/{checkout}"),
      Some(&cookie),
      Some(json!({ "enabled": true })),
    )
    .await;
  assert_eq!(resumed.status, StatusCode::CONFLICT, "{}", resumed.body);
  let run = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/checks/{http}/run"),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(run.status, StatusCode::CONFLICT, "{}", run.body);

  let unarchived = lifecycle(&app, &cookie, &org, "storefront", "unarchive").await;
  assert!(unarchived["archivedAt"].is_null(), "{unarchived}");
  assert!(
    unarchived["can"].as_array().unwrap().iter().any(|a| a == "checks.edit"),
    "{unarchived}"
  );
  for (check, enabled) in [(http, true), (checkout, true), (paused_by_hand, false)] {
    assert_eq!(
      check_of(&app, &cookie, &org, "storefront", check).await["enabled"],
      enabled,
      "only the checks archiving paused resume"
    );
  }
  assert_eq!(scheduled(&app, &all).await, (1, 1));
}

/// The app on a real socket, as a tunnel agent reaches it.
async fn serve(app: &TestApp) -> std::net::SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let router = app.router.clone();
  tokio::spawn(async move {
    axum::serve(
      listener,
      router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .unwrap();
  });
  address
}

/// The status a tunnel agent's handshake gets, and the reason the body gives.
async fn handshake(plane: std::net::SocketAddr, name: &str, token: &str) -> (u16, String) {
  let request = reqwest::Client::builder()
    .http1_only()
    .build()
    .unwrap()
    .get(format!(
      "http://{plane}/tunnel/v1/socket?name={name}&agent={}&connection=0&protocol=2",
      Uuid::now_v7()
    ))
    .bearer_auth(token);
  match ferricheck_core::recording::websocket(request).await {
    Ok(_) => (101, String::new()),
    Err(error) => {
      let refused = error
        .downcast_ref::<ferricheck_core::recording::Refused>()
        .expect("a refusal");
      (refused.status, refused.body.clone())
    },
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deploys_and_tunnel_keys_are_refused_while_archived(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("refused@example.com", "Acme").await;
  create_project(&app, &cookie, &org, "Storefront", "storefront").await;
  let tunnel = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/tunnels"),
      &cookie,
      json!({ "name": "office", "allowlist": ["localhost:3000"] }),
    )
    .await;
  assert_eq!(tunnel.status, StatusCode::CREATED, "{}", tunnel.body);
  let token = tunnel.body["key"]["token"].as_str().unwrap().to_owned();
  let plane = serve(&app).await;
  let deploy = json!({ "checks": [{ "key": "nightly", "name": "Nightly", "kind": "heartbeat",
                                     "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }] });
  let deployed = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/deploy"),
      &cookie,
      deploy.clone(),
    )
    .await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);

  lifecycle(&app, &cookie, &org, "storefront", "archive").await;
  let refused = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/deploy"),
      &cookie,
      deploy.clone(),
    )
    .await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert_eq!(refused.body["error"]["message"], "project storefront is archived");
  let (status, body) = handshake(plane, "office", &token).await;
  assert_eq!(status, 409, "{body}");
  assert!(body.contains("project storefront is archived"), "{body}");

  lifecycle(&app, &cookie, &org, "storefront", "unarchive").await;
  let deployed = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/storefront/deploy"),
      &cookie,
      deploy,
    )
    .await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
  let (status, body) = handshake(plane, "office", &token).await;
  assert_eq!(status, 101, "{body}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn delete_hides_the_project_frees_its_slug_and_restore_brings_it_back(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("delete@example.com", "Acme").await;
  let id = create_project(&app, &cookie, &org, "Storefront", "storefront").await;
  let check = heartbeat(&app, &cookie, &org, "storefront", "Checkout").await;
  let (member, _) = app.signup("member@example.com", "Member's own").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'member' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'member@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let base = format!("/api/v1/orgs/{org}");

  // The impact names what goes.
  let impact = app.get(&format!("{base}/projects/storefront/impact"), &cookie).await;
  assert_eq!(impact.status, StatusCode::OK, "{}", impact.body);
  assert_eq!(impact.body["checks"], 1);
  assert_eq!(impact.body["restoreDays"], 30);
  let refused = app.get(&format!("{base}/projects/storefront/impact"), &member).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "a member does not delete");

  let deleted = app
    .request(
      Method::DELETE,
      &format!("{base}/projects/storefront"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  assert_eq!(deleted.body["slug"], "storefront");
  assert!(deleted.body["purgeAt"].is_string(), "{}", deleted.body);

  // It leaves every list and URL at once, and nothing in it runs.
  for path in [
    format!("{base}/projects/storefront"),
    format!("{base}/projects/{id}"),
    format!("{base}/projects/storefront/checks/{check}"),
  ] {
    let gone = app.get(&path, &cookie).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{path}: {}", gone.body);
  }
  let listed = app.get(&format!("{base}/projects"), &cookie).await;
  assert!(
    listed.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .all(|p| p["slug"] != "storefront"),
    "{}",
    listed.body
  );
  let resolved = app.get(&format!("{base}/resolve?kind=check&id={check}"), &cookie).await;
  assert_eq!(resolved.status, StatusCode::NOT_FOUND, "{}", resolved.body);
  assert_eq!(scheduled(&app, &[check]).await, (0, 0));

  // Its admins see it under Recently deleted; a member does not.
  let recent = app.get(&format!("{base}/deleted-projects"), &cookie).await;
  assert_eq!(recent.status, StatusCode::OK, "{}", recent.body);
  assert_eq!(recent.body["items"][0]["id"], id.as_str());
  assert_eq!(recent.body["items"][0]["slugTaken"], false);
  let theirs = app.get(&format!("{base}/deleted-projects"), &member).await;
  assert_eq!(theirs.body["items"], json!([]), "a member restores nothing");
  let not_theirs = app
    .post(&format!("{base}/deleted-projects/{id}/restore"), &member, json!({}))
    .await;
  assert_eq!(not_theirs.status, StatusCode::FORBIDDEN, "{}", not_theirs.body);

  // Restored within 30 days, it comes back as it was, its check running.
  let restored = app
    .post(&format!("{base}/deleted-projects/{id}/restore"), &cookie, json!({}))
    .await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  assert_eq!(restored.body["slug"], "storefront");
  assert_eq!(
    check_of(&app, &cookie, &org, "storefront", check).await["enabled"],
    true
  );
  assert_eq!(scheduled(&app, &[check]).await, (0, 1));

  // Deleted again, its slug is free for another project...
  let deleted = app
    .request(
      Method::DELETE,
      &format!("{base}/projects/storefront"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  create_project(&app, &cookie, &org, "New storefront", "storefront").await;
  let recent = app.get(&format!("{base}/deleted-projects"), &cookie).await;
  assert_eq!(recent.body["items"][0]["slugTaken"], true);

  // ...so restoring it asks for another.
  let taken = app
    .post(&format!("{base}/deleted-projects/{id}/restore"), &cookie, json!({}))
    .await;
  assert_eq!(taken.status, StatusCode::CONFLICT, "{}", taken.body);
  assert_eq!(taken.body["error"]["field"], "slug");
  let message = taken.body["error"]["message"].as_str().unwrap();
  assert!(message.contains("storefront-2"), "{message}");
  let elsewhere = app
    .post(
      &format!("{base}/deleted-projects/{id}/restore"),
      &cookie,
      json!({ "slug": "storefront-old" }),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::OK, "{}", elsewhere.body);
  assert_eq!(elsewhere.body["slug"], "storefront-old");
  assert_eq!(
    check_of(&app, &cookie, &org, "storefront-old", check).await["name"],
    "Checkout"
  );

  // The last project can go too.
  for slug in ["storefront", "storefront-old", common::PROJECT] {
    let deleted = app
      .request(Method::DELETE, &format!("{base}/projects/{slug}"), Some(&cookie), None)
      .await;
    assert_eq!(deleted.status, StatusCode::OK, "{slug}: {}", deleted.body);
  }
  assert_eq!(
    app.get(&format!("{base}/projects"), &cookie).await.body["items"],
    json!([])
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn purge_after_30_days_deletes_rows_and_stored_artifacts(pool: PgPool) {
  use ferricheck_server::storage::Storage;
  let app = TestApp::with(pool, |config| config.storage = "memory://".to_owned());
  let (cookie, org) = app.signup("purge@example.com", "Acme").await;
  let doomed = create_project(&app, &cookie, &org, "Storefront", "storefront").await;
  let kept = create_project(&app, &cookie, &org, "Payments", "payments").await;
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let check = heartbeat(&app, &cookie, &org, "storefront", "Checkout").await;
  let other = heartbeat(&app, &cookie, &org, "payments", "Charge").await;
  suite_run(&app, &doomed, "web/e2e", "main", "passed").await;
  let run: Uuid = sqlx::query_scalar("SELECT id FROM suite_runs WHERE project_id = $1")
    .bind(doomed.parse::<Uuid>().unwrap())
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let job = Uuid::now_v7();
  let stored = [
    Storage::artifact_key(org_id, Some(check), job, "trace.zip"),
    Storage::suite_artifact_key(org_id, run, job, "video.webm"),
  ];
  let survivor = Storage::artifact_key(org_id, Some(other), job, "trace.zip");
  for key in stored.iter().chain([&survivor]) {
    app
      .state
      .storage
      .put(key, bytes::Bytes::from_static(b"evidence"))
      .await
      .unwrap();
    sqlx::query("INSERT INTO artifact_expiry (key, expires_at) VALUES ($1, now() + interval '30 days')")
      .bind(key)
      .execute(&app.state.db)
      .await
      .unwrap();
  }
  let deleted = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/projects/storefront"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);

  let age = |days: i32| {
    let app = &app;
    let id = doomed.parse::<Uuid>().unwrap();
    async move {
      sqlx::query("UPDATE projects SET deleted_at = now() - make_interval(days => $2) WHERE id = $1")
        .bind(id)
        .bind(days)
        .execute(&app.state.db)
        .await
        .unwrap();
    }
  };
  age(29).await;
  let purged = ferricheck_server::engine::maintenance::purge_deleted_projects(&app.state)
    .await
    .unwrap();
  assert_eq!(purged, 0, "restorable for 30 days");
  assert_eq!(
    app.state.storage.list(&format!("orgs/{org_id}")).await.unwrap().len(),
    3
  );

  age(31).await;
  let purged = ferricheck_server::engine::maintenance::purge_deleted_projects(&app.state)
    .await
    .unwrap();
  assert_eq!(purged, 1);
  let remaining = app.state.storage.list(&format!("orgs/{org_id}")).await.unwrap();
  assert_eq!(
    remaining,
    std::slice::from_ref(&survivor),
    "only the other project's artifacts stay"
  );
  let rows: (i64, i64, i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM projects WHERE id = $1), (SELECT count(*) FROM checks WHERE id = $2),
            (SELECT count(*) FROM suite_runs WHERE id = $3), (SELECT count(*) FROM artifact_expiry)",
  )
  .bind(doomed.parse::<Uuid>().unwrap())
  .bind(check)
  .bind(run)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(rows, (0, 0, 0, 1), "its rows are gone, the other project's stay");
  let still = app.get(&format!("/api/v1/orgs/{org}/projects/{kept}"), &cookie).await;
  assert_eq!(still.status, StatusCode::OK, "{}", still.body);
  let recent = app.get(&format!("/api/v1/orgs/{org}/deleted-projects"), &cookie).await;
  assert_eq!(recent.body["items"], json!([]));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_old_slug_resolves_with_a_warning_until_released(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("alias@example.com", "Acme").await;
  create_project(&app, &cookie, &org, "Shop", "shop").await;
  let base = format!("/api/v1/orgs/{org}");
  let renamed = app
    .request(
      Method::PATCH,
      &format!("{base}/projects/shop"),
      Some(&cookie),
      Some(json!({ "name": "Storefront", "slug": "storefront" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["slug"], "storefront");
  assert_eq!(renamed.body["aliases"][0]["slug"], "shop");

  let warning = "project shop is now storefront; update ferricheck.toml";
  let found = app.get(&format!("{base}/projects/shop"), &cookie).await;
  assert_eq!(found.status, StatusCode::OK, "{}", found.body);
  assert_eq!(found.body["slug"], "storefront");
  assert_eq!(found.headers["ferricheck-warning"], warning);
  let current = app.get(&format!("{base}/projects/storefront"), &cookie).await;
  assert!(current.headers.get("ferricheck-warning").is_none());
  let deployed = app
    .post(
      &format!("{base}/projects/shop/deploy"),
      &cookie,
      json!({ "checks": [{ "key": "nightly", "name": "Nightly", "kind": "heartbeat",
                           "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }] }),
    )
    .await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
  assert_eq!(deployed.headers["ferricheck-warning"], warning);
  assert_eq!(deployed.body["created"], json!(["nightly"]));

  // The old slug stays the project's: no other project takes it.
  for body in [json!({ "name": "Shop", "slug": "shop" }), json!({ "name": "Shop" })] {
    let refused = app.post(&format!("{base}/projects"), &cookie, body).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    let message = refused.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("until its admins release it"), "{message}");
  }
  let renamed_onto = app
    .request(
      Method::PATCH,
      &format!("{base}/projects/{}", common::PROJECT),
      Some(&cookie),
      Some(json!({ "slug": "shop" })),
    )
    .await;
  assert_eq!(renamed_onto.status, StatusCode::CONFLICT, "{}", renamed_onto.body);

  // Released, it reaches nothing and another project may have it.
  let released = app
    .request(
      Method::DELETE,
      &format!("{base}/projects/storefront/slugs/shop"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(released.status, StatusCode::NO_CONTENT, "{}", released.body);
  let gone = app.get(&format!("{base}/projects/shop"), &cookie).await;
  assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);
  let current = app.get(&format!("{base}/projects/storefront"), &cookie).await;
  assert_eq!(current.body["aliases"], json!([]));
  create_project(&app, &cookie, &org, "Shop", "shop").await;
  let own = app
    .request(
      Method::DELETE,
      &format!("{base}/projects/storefront/slugs/storefront"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(
    own.status,
    StatusCode::NOT_FOUND,
    "a project's own slug is not released"
  );
}

async fn ping_token(app: &TestApp, cookie: &str, org: &str, project: &str, check: Uuid) -> String {
  let check = check_of(app, cookie, org, project, check).await;
  check["pingUrl"]
    .as_str()
    .unwrap()
    .rsplit('/')
    .next()
    .unwrap()
    .to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_move_with_their_history_or_are_refused_with_why(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("move@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let payments = create_project(&app, &cookie, &org, "Payments", "payments").await;
  let (location, _) = app.location(&cookie, &org).await;
  let project = |slug: &str| format!("{base}/projects/{slug}");
  let made = |path: &str, body: Value| {
    let (app, cookie, path) = (&app, &cookie, path.to_owned());
    async move {
      let created = app.post(&path, cookie, body).await;
      assert!(created.status.is_success(), "{path}: {}", created.body);
      created.body
    }
  };
  made(
    &format!("{}/variables", project("web")),
    json!({ "kind": "plain", "name": "PATH_PART", "value": "health" }),
  )
  .await;
  made(
    &format!("{}/environments", project("web")),
    json!({ "name": "production" }),
  )
  .await;
  made(
    &format!("{}/environments", project("payments")),
    json!({ "name": "production" }),
  )
  .await;
  made(
    &format!("{}/browser-files", project("web")),
    json!({ "kind": "storage_state", "name": "signed-in",
            "content": "{\"cookies\": [], \"origins\": []}" }),
  )
  .await;
  let heartbeat_id = heartbeat(&app, &cookie, &org, "web", "Nightly").await;
  let http: Uuid = made(
    &format!("{}/checks", project("web")),
    json!({ "name": "Health", "kind": "http", "config": { "url": "https://example.com/{{PATH_PART}}" },
            "intervalSeconds": 300, "locations": [location] }),
  )
  .await["id"]
    .as_str()
    .unwrap()
    .parse()
    .unwrap();
  let browser: Uuid = made(
    &format!("{}/checks", project("web")),
    json!({ "name": "Signed in", "kind": "browser",
            "config": { "script": "await page.goto('https://example.com');", "context": { "storageState": "signed-in" } },
            "intervalSeconds": 900, "locations": [location] }),
  )
  .await["id"]
    .as_str()
    .unwrap()
    .parse()
    .unwrap();
  made(
    &format!("{}/deploy", project("web")),
    json!({ "checks": [{ "key": "managed", "name": "Managed", "kind": "heartbeat",
                         "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }] }),
  )
  .await;
  let managed: Uuid = app
    .get(&format!("{}/checks?q=Managed", project("web")), &cookie)
    .await
    .body["items"][0]["id"]
    .as_str()
    .unwrap()
    .parse()
    .unwrap();

  // A dry run says what would happen and writes nothing.
  let all = json!([heartbeat_id, http, browser, managed]);
  let plan = app
    .post(
      &format!("{}/checks/move", project("web")),
      &cookie,
      json!({ "checks": all, "to": "payments", "dryRun": true }),
    )
    .await;
  assert_eq!(plan.status, StatusCode::OK, "{}", plan.body);
  assert_eq!(plan.body["moved"], false);
  let outcome = |id: Uuid| {
    plan.body["checks"]
      .as_array()
      .unwrap()
      .iter()
      .find(|c| c["id"] == id.to_string())
      .unwrap()
      .clone()
  };
  assert_eq!(outcome(heartbeat_id)["outcome"], "moves");
  assert_eq!(outcome(http)["outcome"], "warns");
  let warning = outcome(http)["warnings"][0].as_str().unwrap().to_owned();
  assert!(warning.contains("PATH_PART"), "{warning}");
  assert_eq!(outcome(browser)["outcome"], "refused");
  assert!(
    outcome(browser)["refused"].as_str().unwrap().contains("signed-in"),
    "{}",
    outcome(browser)
  );
  assert_eq!(outcome(managed)["outcome"], "refused");
  assert!(
    outcome(managed)["refused"]
      .as_str()
      .unwrap()
      .contains("ferricheck.toml"),
    "{}",
    outcome(managed)
  );
  check_of(&app, &cookie, &org, "web", heartbeat_id).await;

  // One refused keeps the whole set where it is.
  let refused = app
    .post(
      &format!("{}/checks/move", project("web")),
      &cookie,
      json!({ "checks": all, "to": "payments" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  check_of(&app, &cookie, &org, "web", heartbeat_id).await;
  check_of(&app, &cookie, &org, "web", http).await;

  // A moved check keeps its runs and incidents, and its old URL resolves.
  let token = ping_token(&app, &cookie, &org, "web", heartbeat_id).await;
  let failed = app
    .request(Method::POST, &format!("/ping/{token}/fail"), None, None)
    .await;
  assert!(failed.status.is_success(), "{}", failed.body);
  let incident = check_of(&app, &cookie, &org, "web", heartbeat_id).await["openIncident"].clone();
  assert!(incident.is_string(), "the failed ping opened an incident");
  let moved = app
    .post(
      &format!("{}/checks/move", project("web")),
      &cookie,
      json!({ "checks": [heartbeat_id, http], "to": "payments" }),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(moved.body["moved"], true);
  let gone = app
    .get(&format!("{}/checks/{heartbeat_id}", project("web")), &cookie)
    .await;
  assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);
  let there = check_of(&app, &cookie, &org, "payments", heartbeat_id).await;
  assert_eq!(there["projectId"], payments.as_str());
  let runs = app
    .get(&format!("{}/checks/{heartbeat_id}/runs", project("payments")), &cookie)
    .await;
  assert_eq!(runs.status, StatusCode::OK, "{}", runs.body);
  assert_eq!(runs.body["items"].as_array().unwrap().len(), 1, "{}", runs.body);
  let incident_id = incident.as_str().unwrap();
  let followed = app
    .get(&format!("{}/incidents/{incident_id}", project("payments")), &cookie)
    .await;
  assert_eq!(followed.status, StatusCode::OK, "{}", followed.body);
  let resolved = app
    .get(&format!("{base}/resolve?kind=check&id={heartbeat_id}"), &cookie)
    .await;
  assert_eq!(resolved.body["projectSlug"], "payments", "{}", resolved.body);
  let http_there = check_of(&app, &cookie, &org, "payments", http).await;
  assert!(http_there["environmentId"].is_null());

  // Moving needs member in both projects.
  let (guest, _) = app.signup("guest@example.com", "Guest's own").await;
  sqlx::query(
    "WITH joined AS (
       INSERT INTO memberships (org_id, user_id, role)
       SELECT o.id, u.id, 'guest' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'guest@example.com'
       RETURNING org_id, user_id)
     INSERT INTO project_members (org_id, project_id, user_id, role)
     SELECT j.org_id, p.id, j.user_id, CASE WHEN p.slug = 'web' THEN 'member' ELSE 'viewer' END
     FROM joined j JOIN projects p ON p.org_id = j.org_id",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let viewer_there = app
    .post(
      &format!("{}/checks/move", project("web")),
      &guest,
      json!({ "checks": [browser], "to": "payments", "dryRun": true }),
    )
    .await;
  assert_eq!(viewer_there.status, StatusCode::FORBIDDEN, "{}", viewer_there.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_member_leaves_and_the_last_owner_cannot(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("owner@example.com", "Acme").await;
  let (member, _) = app.signup("member@example.com", "Member's own").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'member' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'member@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let base = format!("/api/v1/orgs/{org}");
  assert_eq!(app.get(&base, &member).await.status, StatusCode::OK);
  let left = app.post(&format!("{base}/leave"), &member, json!({})).await;
  assert_eq!(left.status, StatusCode::NO_CONTENT, "{}", left.body);
  assert_eq!(app.get(&base, &member).await.status, StatusCode::NOT_FOUND);
  let again = app.post(&format!("{base}/leave"), &member, json!({})).await;
  assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);

  let refused = app.post(&format!("{base}/leave"), &owner, json!({})).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  let message = refused.body["error"]["message"].as_str().unwrap();
  assert!(message.contains("make someone else an owner"), "{message}");
  assert_eq!(app.get(&base, &owner).await.status, StatusCode::OK);

  // With another owner, an owner may go.
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'owner' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'member@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let left = app.post(&format!("{base}/leave"), &owner, json!({})).await;
  assert_eq!(left.status, StatusCode::NO_CONTENT, "{}", left.body);
  let key = app
    .post(
      &format!("{base}/api-keys"),
      &member,
      json!({ "name": "ci", "role": "admin" }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let as_key = app
    .post(&format!("{base}/leave"), key.body["token"].as_str().unwrap(), json!({}))
    .await;
  assert_eq!(as_key.status, StatusCode::FORBIDDEN, "a key has nobody to remove");
}
