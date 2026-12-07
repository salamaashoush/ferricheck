#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn signup_login_and_me(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  assert_eq!(org, "acme");

  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.status, StatusCode::OK);
  assert_eq!(me.body["user"]["email"], "salama@example.com");
  assert_eq!(
    me.body["user"]["isStaff"], false,
    "signing up never makes staff, the first account included"
  );
  assert_eq!(me.body["organizations"][0]["role"], "owner");

  let wrong = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "nope-nope-nope" })),
    )
    .await;
  assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
  let login = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "SALAMA@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(login.status, StatusCode::OK, "emails match case-insensitively");
  assert!(login.set_cookie.is_some());

  let taken = app
    .request(
      Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "x", "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(taken.status, StatusCode::CONFLICT);

  let logout = app
    .request(Method::POST, "/api/v1/auth/logout", Some(&cookie), None)
    .await;
  assert_eq!(logout.status, StatusCode::NO_CONTENT);
  assert_eq!(app.get("/api/v1/me", &cookie).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn cookie_writes_need_our_origin(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let request = axum::http::Request::builder()
    .method(Method::POST)
    .uri(format!("/api/v1/orgs/{org}/projects"))
    .header("cookie", &cookie)
    .header("origin", "https://evil.example.com")
    .header("content-type", "application/json")
    .body(axum::body::Body::from(json!({ "name": "x" }).to_string()))
    .unwrap();
  let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
  assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn organizations_cannot_see_each_other(pool: PgPool) {
  let app = TestApp::new(pool);
  let (alice, acme) = app.signup("alice@example.com", "Acme").await;
  let (bob, globex) = app.signup("bob@example.com", "Globex").await;
  let (location, _) = app.location(&alice, &acme).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{acme}/projects/web/checks"),
      &alice,
      json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();

  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{acme}/projects/web/checks"), &bob)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{globex}/projects/web/checks/{id}"), &bob)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
  // Bob's organization cannot schedule onto Alice's private location either.
  let bob_project = app.project(&bob, &globex).await;
  let stolen = app
    .post(
      &format!("/api/v1/orgs/{globex}/projects/web/checks"),
      &bob,
      json!({ "projectId": bob_project, "name": "x", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(stolen.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn roles_limit_what_keys_and_members_do(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let viewer = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "ci", "role": "viewer" }),
    )
    .await;
  assert_eq!(viewer.status, StatusCode::CREATED, "{}", viewer.body);
  let token = viewer.body["token"].as_str().unwrap().to_owned();

  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &token)
      .await
      .status,
    StatusCode::OK
  );
  let denied = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &token,
      json!({ "name": "x", "kind": "tcp", "config": { "host": "example.com", "port": 443 },
              "intervalSeconds": 300, "locations": [] }),
    )
    .await;
  assert_eq!(denied.status, StatusCode::FORBIDDEN);
  assert_eq!(
    app.get("/api/v1/me", &token).await.status,
    StatusCode::FORBIDDEN,
    "keys are not people"
  );

  let revoke = app
    .request(
      Method::DELETE,
      &format!(
        "/api/v1/orgs/{org}/api-keys/{}",
        viewer.body["key"]["id"].as_str().unwrap()
      ),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(revoke.status, StatusCode::NO_CONTENT);
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &token)
      .await
      .status,
    StatusCode::UNAUTHORIZED
  );

  let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["action"].as_str().unwrap())
    .collect();
  assert!(
    actions.contains(&"api_key.created") && actions.contains(&"api_key.revoked"),
    "{actions:?}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_validate_and_respect_the_plan(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let create = |body: serde_json::Value| app.post(&checks, &cookie, body);

  let too_often = create(
    json!({ "name": "x", "kind": "http", "config": { "url": "https://example.com" },
                                 "intervalSeconds": 10, "locations": [location] }),
  )
  .await;
  assert_eq!(too_often.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert!(
    too_often.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("every 300 seconds")
  );

  let bad_assertion = create(json!({ "name": "x", "kind": "http",
    "config": { "url": "https://example.com", "assertions": [{ "source": "json_body", "property": "$[?", "comparison": "equals", "target": "x" }] },
    "intervalSeconds": 300, "locations": [location] }))
  .await;
  assert_eq!(bad_assertion.status, StatusCode::UNPROCESSABLE_ENTITY);

  let created = create(json!({ "name": "API", "kind": "http", "tags": ["Prod", "prod", "api"],
    "config": { "url": "https://example.com/health", "method": "head" }, "intervalSeconds": 300, "locations": [location] }))
  .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["config"]["method"], "HEAD");
  assert_eq!(created.body["tags"], json!(["api", "prod"]));
  assert_eq!(created.body["status"], "pending");

  let id = created.body["id"].as_str().unwrap();
  let renamed = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/projects/web/checks/{id}"),
      Some(&cookie),
      Some(json!({ "name": "API v2", "kind": "http", "enabled": false,
                   "config": { "url": "https://example.com/health" }, "intervalSeconds": 300, "locations": [location] })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["status"], "paused");
  assert_eq!(renamed.body["version"], 2);
  let schedules: i64 = sqlx::query_scalar("SELECT count(*) FROM schedules WHERE check_id = $1::uuid")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(schedules, 0, "a paused check is not scheduled");

  let filtered = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/checks?status=paused&q=v2"),
      &cookie,
    )
    .await;
  assert_eq!(filtered.body["items"].as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn check_errors_name_their_field_and_edits_do_not_collide(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let check = |config: serde_json::Value| json!({ "name": "API", "intervalSeconds": 300, "locations": [location], "kind": "http", "config": config });

  let unknown = app
    .post(
      &checks,
      &cookie,
      check(json!({ "url": "https://example.com/{{API_TOKN}}" })),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(unknown.body["error"]["field"], "config.url");
  assert!(
    unknown.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("named API_TOKN;")
  );

  let secret = app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "s3cr3t-value" }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);

  let browser = app
    .post(&checks, &cookie, json!({ "name": "Journey", "intervalSeconds": 900, "locations": [location],
      "kind": "browser", "config": { "script": "const t = process.env.MISSING;", "context": { "device": "iPhone 15" } } }))
    .await;
  assert_eq!(browser.body["error"]["field"], "config.script", "{}", browser.body);
  let device = app
    .post(&checks, &cookie, json!({ "name": "Journey", "intervalSeconds": 900, "locations": [location],
      "kind": "browser", "config": { "script": "const t = process.env.API_TOKEN;", "context": { "device": "iPhone 99" } } }))
    .await;
  assert_eq!(
    device.body["error"]["field"], "config.context.device",
    "{}",
    device.body
  );

  let interval = app
    .post(
      &checks,
      &cookie,
      json!({ "name": "API", "intervalSeconds": 10, "locations": [location],
      "kind": "http", "config": { "url": "https://example.com" } }),
    )
    .await;
  assert_eq!(interval.body["error"]["field"], "intervalSeconds");

  let created = app
    .post(
      &checks,
      &cookie,
      check(json!({ "url": "https://example.com/{{API_TOKEN}}", "method": "GET", "body": "left over from POST" })),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert!(created.body["config"].get("body").is_none(), "a GET carries no body");
  assert!(created.body["deployKey"].is_null());

  let id = created.body["id"].as_str().unwrap();
  let path = format!("/api/v1/orgs/{org}/projects/web/checks/{id}");
  let mut edit = check(json!({ "url": "https://example.com/{{API_TOKEN}}/v2" }));
  edit["version"] = json!(1);
  let first = app.request(Method::PUT, &path, Some(&cookie), Some(edit.clone())).await;
  assert_eq!(first.status, StatusCode::OK, "{}", first.body);
  assert_eq!(first.body["version"], 2);
  let stale = app.request(Method::PUT, &path, Some(&cookie), Some(edit)).await;
  assert_eq!(
    stale.status,
    StatusCode::CONFLICT,
    "an edit from version 1 must not overwrite version 2"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tests_nobody_runs_end_with_a_reason(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let trial = |url: &str| json!({ "kind": "http", "config": { "url": url }, "locationId": location });

  let first = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &cookie,
      trial("https://example.com/a"),
    )
    .await;
  assert_eq!(first.status, StatusCode::ACCEPTED, "{}", first.body);
  let job = first.body["id"].as_str().unwrap().to_owned();
  let cancelled = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/projects/web/jobs/{job}/cancel"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(cancelled.status, StatusCode::NO_CONTENT);
  let view = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/jobs/{job}"), &cookie)
    .await;
  assert_eq!(view.body["status"], "cancelled");
  assert_eq!(view.body["result"]["status"], "error");
  let again = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/projects/web/jobs/{job}/cancel"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT);

  let second = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &cookie,
      trial("https://example.com/b"),
    )
    .await;
  let job = second.body["id"].as_str().unwrap().to_owned();
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '10 minutes' WHERE id = $1::uuid")
    .bind(&job)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::reap(&app.state).await.unwrap();
  let view = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/jobs/{job}"), &cookie)
    .await;
  assert_eq!(view.body["status"], "cancelled");
  assert!(
    view.body["result"]["error"].as_str().unwrap().contains("No runner"),
    "{}",
    view.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tests_take_their_own_values_for_secrets(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "stored-token-value" }),
    )
    .await;
  assert!(created.status.is_success(), "{}", created.body);
  let trial = |env: serde_json::Value| {
    json!({ "kind": "http", "locationId": location, "env": env,
      "config": { "url": "https://example.com/{{STAGING_HOST}}", "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }] } })
  };

  let unknown = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &cookie,
      trial(json!([])),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.body);
  let twice = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &cookie,
      trial(json!([{ "name": "STAGING_HOST", "value": "a" }, { "name": "STAGING_HOST", "value": "b" }])),
    )
    .await;
  assert_eq!(twice.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", twice.body);

  let queued = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &cookie,
      trial(json!([{ "name": "STAGING_HOST", "value": "staging.example.com" },
                   { "name": "API_TOKEN", "value": "ci-only-token" }])),
    )
    .await;
  assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
  let job = queued.body["id"].as_str().unwrap().to_owned();
  let stored: String = sqlx::query_scalar("SELECT payload::text FROM jobs WHERE id = $1::uuid")
    .bind(&job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(!stored.contains("ci-only-token"), "values are sealed at rest: {stored}");

  let started = app.start_jobs(&runner, 1).await;
  let env = &started[0].job["env"];
  let value = |name: &str| {
    env
      .as_array()
      .unwrap()
      .iter()
      .find(|var| var["name"] == name)
      .map(|var| var["value"].clone())
  };
  assert_eq!(
    value("API_TOKEN"),
    Some(json!("ci-only-token")),
    "the test's value wins: {env}"
  );
  assert_eq!(value("STAGING_HOST"), Some(json!("staging.example.com")));

  let reported = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &started[0].token,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80 }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let kept: bool = sqlx::query_scalar("SELECT payload ? 'env' FROM jobs WHERE id = $1::uuid")
    .bind(&job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(!kept, "the values go once the test ends");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_change_in_part_in_bulk_and_keep_their_history(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let mut ids = Vec::new();
  for name in ["Home", "Checkout"] {
    let created = app
      .post(
        &checks,
        &cookie,
        json!({ "name": name, "intervalSeconds": 300, "locations": [location],
        "kind": "http", "config": { "url": "https://example.com" }, "degradedMs": 800 }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    ids.push(created.body["id"].as_str().unwrap().to_owned());
  }
  let home = format!("{checks}/{}", ids[0]);

  let patched = app
    .request(
      Method::PATCH,
      &home,
      Some(&cookie),
      Some(json!({ "name": "Home page", "degradedMs": null })),
    )
    .await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
  assert_eq!(patched.body["name"], "Home page");
  assert!(patched.body["degradedMs"].is_null(), "null clears the threshold");
  assert_eq!(patched.body["intervalSeconds"], 300, "absent fields keep their value");
  let invalid = app
    .request(Method::PATCH, &home, Some(&cookie), Some(json!({ "timeoutMs": 10 })))
    .await;
  assert_eq!(invalid.body["error"]["field"], "timeoutMs");

  let paused = app
    .post(
      &format!("{checks}/bulk"),
      &cookie,
      json!({ "ids": ids, "action": "pause" }),
    )
    .await;
  assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  assert_eq!(paused.body["checks"].as_array().unwrap().len(), 2);
  let again = app
    .post(
      &format!("{checks}/bulk"),
      &cookie,
      json!({ "ids": ids, "action": "pause" }),
    )
    .await;
  assert!(
    again.body["checks"].as_array().unwrap().is_empty(),
    "paused checks are left alone"
  );
  let tagged = app
    .post(
      &format!("{checks}/bulk"),
      &cookie,
      json!({ "ids": ids, "action": "add_tags", "tags": ["Smoke"] }),
    )
    .await;
  assert_eq!(tagged.body["checks"].as_array().unwrap().len(), 2);
  let smoke = app.get(&format!("{checks}?tag=smoke"), &cookie).await;
  assert_eq!(smoke.body["items"].as_array().unwrap().len(), 2);
  let foreign = app
    .post(
      &format!("{checks}/bulk"),
      &cookie,
      json!({ "ids": [ids[0], "00000000-0000-0000-0000-00000000beef"], "action": "delete" }),
    )
    .await;
  assert_eq!(
    foreign.status,
    StatusCode::NOT_FOUND,
    "one unknown id refuses the whole action"
  );

  let copy = app
    .request(Method::POST, &format!("{home}/duplicate"), Some(&cookie), None)
    .await;
  assert_eq!(copy.status, StatusCode::CREATED, "{}", copy.body);
  assert_eq!(copy.body["name"], "Home page (copy)");
  assert_eq!(copy.body["enabled"], false);

  let history = app.get(&format!("{home}/versions"), &cookie).await;
  let versions: Vec<i64> = history.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|v| v["version"].as_i64().unwrap())
    .collect();
  assert_eq!(
    versions,
    [4, 3, 2, 1],
    "create, patch, pause and tag each leave a version"
  );
  assert_eq!(history.body["items"][3]["definition"]["name"], "Home");
  assert_eq!(history.body["items"][3]["definition"]["degradedMs"], 800);
  assert_eq!(history.body["items"][0]["actorName"], "Salama");

  let deleted = app
    .post(
      &format!("{checks}/bulk"),
      &cookie,
      json!({ "ids": ids, "action": "delete" }),
    )
    .await;
  assert_eq!(deleted.body["checks"].as_array().unwrap().len(), 2);
  assert_eq!(app.get(&home, &cookie).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn public_status_page_shows_only_published(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let page = app
    .post(
      &format!("/api/v1/orgs/{org}/status-pages"),
      &cookie,
      json!({ "title": "Acme Status", "published": false }),
    )
    .await;
  assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
  let slug = page.body["slug"].as_str().unwrap().to_owned();
  let hidden = app
    .request(Method::GET, &format!("/api/v1/public/status/{slug}"), None, None)
    .await;
  assert_eq!(hidden.status, StatusCode::NOT_FOUND);

  let id = page.body["id"].as_str().unwrap();
  let published = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/status-pages/{id}"),
      Some(&cookie),
      Some(json!({ "published": true })),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK);
  let report = app
    .post(
      &format!("/api/v1/orgs/{org}/status-pages/{id}/reports"),
      &cookie,
      json!({ "title": "Slow logins", "state": "investigating", "message": "Signing in takes a minute." }),
    )
    .await;
  assert_eq!(report.status, StatusCode::CREATED, "{}", report.body);
  let public = app
    .request(Method::GET, &format!("/api/v1/public/status/{slug}"), None, None)
    .await;
  assert_eq!(public.status, StatusCode::OK);
  assert_eq!(public.body["title"], "Acme Status");
  assert_eq!(public.body["reports"][0]["title"], "Slow logins");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn members_invite_and_keep_an_owner(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("owner@example.com", "Acme").await;
  let invite = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "dev@example.com", "role": "member" }),
    )
    .await;
  assert_eq!(invite.status, StatusCode::CREATED, "{}", invite.body);

  let members = app.get(&format!("/api/v1/orgs/{org}/members"), &owner).await;
  let owner_id = members.body["items"][0]["userId"].as_str().unwrap().to_owned();
  let demote = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/members/{owner_id}"),
      Some(&owner),
      Some(json!({ "role": "admin" })),
    )
    .await;
  assert_eq!(demote.status, StatusCode::CONFLICT, "the last owner cannot step down");
  let removed = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/members/{owner_id}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(removed.status, StatusCode::CONFLICT, "no one removes themselves");
  let members = app.get(&format!("/api/v1/orgs/{org}/members"), &owner).await;
  assert_eq!(members.body["items"].as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deploy_syncs_declared_checks(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  app.location(&cookie, &org).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "ci", "role": "member" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap().to_owned();
  let deploy = |checks: serde_json::Value, dry_run: bool| {
    let (app, token, org) = (&app, token.clone(), org.clone());
    async move {
      app
        .post(
          &format!("/api/v1/orgs/{org}/projects/web/deploy"),
          &token,
          json!({ "checks": checks, "dryRun": dry_run }),
        )
        .await
    }
  };
  let home = |url: &str| {
    json!({ "key": "home", "name": "Home", "kind": "http", "config": { "url": url },
            "intervalSeconds": 300, "locations": ["office"] })
  };
  let api = json!({ "key": "api", "name": "API", "kind": "tcp", "config": { "host": "example.com", "port": 443 },
                    "intervalSeconds": 300, "locations": ["office"] });

  let planned = deploy(json!([home("https://example.com/"), api.clone()]), true).await;
  assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
  assert_eq!(planned.body["created"], json!(["home", "api"]));
  let none = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie)
    .await;
  assert_eq!(
    none.body["items"].as_array().unwrap().len(),
    0,
    "a dry run changes nothing"
  );

  let first = deploy(json!([home("https://example.com/"), api.clone()]), false).await;
  assert_eq!(first.body["created"], json!(["home", "api"]));
  let again = deploy(json!([home("https://example.com/"), api.clone()]), false).await;
  assert_eq!(again.body["unchanged"], json!(["home", "api"]), "{}", again.body);

  // A check made by hand is not the declaration's to delete.
  let manual = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Manual", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(manual.status, StatusCode::CREATED);

  // Deleting a check with an API key takes the plan's token.
  let held = deploy(json!([home("https://example.com/v2")]), false).await;
  assert_eq!(held.status, StatusCode::PRECONDITION_REQUIRED, "{}", held.body);
  let confirmation = held.body["error"]["confirmation"]["token"].as_str().unwrap();
  let changed = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/deploy"),
      &token,
      json!({ "checks": [home("https://example.com/v2")], "confirmation": confirmation }),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["updated"], json!(["home"]));
  assert_eq!(changed.body["deleted"], json!(["api"]));
  let checks = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie)
    .await;
  let names: Vec<&str> = checks.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["Home", "Manual"]);
  assert_eq!(checks.body["items"][0]["version"], 2);

  let bad = deploy(
    json!([{ "key": "x", "name": "x", "kind": "http", "config": { "url": "https://example.com" },
                             "intervalSeconds": 300, "locations": ["mars"] }]),
    false,
  )
  .await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert!(bad.body["error"]["message"].as_str().unwrap().contains("mars"));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn export_round_trips_through_deploy(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "ci", "role": "member" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap().to_owned();
  let deployed = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/deploy"),
      &token,
      json!({ "checks": [{ "key": "home", "name": "Home", "kind": "http",
              "config": { "url": "https://example.com/" }, "intervalSeconds": 300, "locations": ["office"] }] }),
    )
    .await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
  app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "s3cr3t-value" }),
    )
    .await;
  for check in [
    json!({ "name": "Checkout API", "kind": "http", "intervalSeconds": 300, "locations": [location],
            "tags": ["checkout", "smoke"], "retries": 2, "degradedMs": 800, "failureThreshold": 3, "recoveryThreshold": 2,
            "config": { "url": "https://example.com/api/cart", "method": "POST", "body": "{\"sku\":1}",
                        "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }],
                        "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200" }] } }),
    json!({ "name": "Sign-up journey", "kind": "browser", "intervalSeconds": 900, "locations": [location], "enabled": false,
            "config": { "script": "test('signs up', async ({ page }) => {\n  await page.goto('https://example.com/');\n});\n",
                        "context": { "locale": "de-DE" } } }),
    json!({ "name": "Backups", "kind": "heartbeat", "intervalSeconds": 60, "config": { "periodSeconds": 3600, "graceSeconds": 300 } }),
    json!({ "name": "Home", "kind": "tcp", "intervalSeconds": 300, "locations": [location],
            "config": { "host": "example.com", "port": 443 } }),
  ] {
    let mut check = check;
    check["projectId"] = json!(project);
    let created = app
      .post(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie, check)
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }
  let versions = |body: &serde_json::Value| -> Vec<(String, i64)> {
    body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|c| (c["name"].as_str().unwrap().to_owned(), c["version"].as_i64().unwrap()))
      .collect()
  };
  let before = versions(
    &app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie)
      .await
      .body,
  );

  let export_path = format!("/api/v1/orgs/{org}/projects/web/export");
  let export = || app.post(&export_path, &token, json!({}));
  let exported = export().await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  assert_eq!(exported.body["project"], "web");
  let mut keys: Vec<&str> = exported.body["checks"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c["key"].as_str().unwrap())
    .collect();
  keys.sort_unstable();
  assert_eq!(
    keys,
    ["backups", "checkout-api", "home", "home-2", "sign-up-journey"],
    "a hand-made check named like a deployed one gets a free key"
  );
  let checkout = exported.body["checks"]
    .as_array()
    .unwrap()
    .iter()
    .find(|c| c["key"] == "checkout-api")
    .unwrap();
  assert_eq!(checkout["locations"], json!(["office"]));
  assert_eq!(checkout["config"]["headers"][0]["value"], "Bearer {{API_TOKEN}}");

  let mut declaration = exported.body.clone();
  declaration["dryRun"] = json!(false);
  let redeployed = app
    .post(&format!("/api/v1/orgs/{org}/projects/web/deploy"), &token, declaration)
    .await;
  assert_eq!(redeployed.status, StatusCode::OK, "{}", redeployed.body);
  assert_eq!(redeployed.body["created"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["updated"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["deleted"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["unchanged"].as_array().unwrap().len(), 5);
  let after = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie)
    .await;
  assert_eq!(versions(&after.body), before, "nothing was rewritten");
  assert!(
    after.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .all(|c| c["deployKey"].is_string())
  );
  assert_eq!(export().await.body, exported.body, "a second export is the same file");

  let viewer = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "read", "role": "viewer" }),
    )
    .await;
  let refused = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/export"),
      viewer.body["token"].as_str().unwrap(),
      json!({}),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "exporting adopts checks");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn batches_run_tagged_checks_and_settle_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "ci", "role": "member" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap().to_owned();
  let mut ids = std::collections::HashMap::new();
  for (name, tags, enabled) in [
    ("Home", json!(["smoke"]), true),
    ("Login", json!(["smoke", "auth"]), true),
    ("Docs", json!(["docs"]), true),
    ("Legacy", json!(["smoke"]), false),
  ] {
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": name, "kind": "http", "config": { "url": "https://example.com" },
                "intervalSeconds": 300, "locations": [location], "tags": tags, "enabled": enabled }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    ids.insert(name, created.body["id"].as_str().unwrap().to_owned());
  }
  let batches = format!("/api/v1/orgs/{org}/projects/web/batches");

  let queued = app.post(&batches, &token, json!({ "tags": ["Smoke"] })).await;
  assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
  assert_eq!(queued.body["status"], "pending");
  let names: Vec<&str> = queued.body["runs"]
    .as_array()
    .unwrap()
    .iter()
    .map(|r| r["checkName"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["Home", "Login"], "paused and untagged checks stay out");
  assert_eq!(queued.body["runs"][0]["location"], "office");
  let batch = queued.body["id"].as_str().unwrap().to_owned();
  let job_of = |name: &str| {
    queued.body["runs"]
      .as_array()
      .unwrap()
      .iter()
      .find(|r| r["checkName"] == name)
      .unwrap()["jobId"]
      .as_str()
      .unwrap()
      .to_owned()
  };

  let started = app.start_jobs(&runner, 8).await;
  assert_eq!(started.len(), 2);
  let running = app.get(&format!("{batches}/{batch}"), &token).await;
  assert_eq!(running.body["runs"][0]["status"], "running");

  let report = |job: String, status: &str, error: Option<&str>| {
    let body = json!({ "status": status, "startedAt": "2026-10-22T10:00:00Z", "durationMs": 120, "error": error });
    let (app, token) = (&app, started.iter().find(|s| s.id == job).unwrap().token.clone());
    async move {
      let reported = app.post(&format!("/runner/v1/jobs/{job}/report"), &token, body).await;
      assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
    }
  };
  report(job_of("Home"), "passed", None).await;
  let halfway = app.get(&format!("{batches}/{batch}"), &token).await;
  assert_eq!(halfway.body["status"], "pending");
  assert_eq!(halfway.body["passed"], 1);
  report(job_of("Login"), "failed", Some("expected status 200, got 503")).await;

  let settled = app.get(&format!("{batches}/{batch}"), &token).await;
  assert_eq!(settled.status, StatusCode::OK);
  assert_eq!(settled.body["status"], "failed", "{}", settled.body);
  assert_eq!(
    (settled.body["passed"].clone(), settled.body["failed"].clone()),
    (json!(1), json!(1))
  );
  let login = &settled.body["runs"][1];
  assert_eq!(login["status"], "failed");
  assert_eq!(login["error"], "expected status 200, got 503");
  let run = app
    .get(
      &format!(
        "/api/v1/orgs/{org}/projects/web/runs/{}",
        login["runId"].as_str().unwrap()
      ),
      &cookie,
    )
    .await;
  assert_eq!(run.body["trigger"], "api", "told apart from a manual run");

  // Listed by id, a paused check runs; a run no runner takes ends the batch.
  let legacy = app
    .post(
      &batches,
      &token,
      json!({ "checks": [ids["Legacy"]], "locations": ["office"] }),
    )
    .await;
  assert_eq!(legacy.status, StatusCode::ACCEPTED, "{}", legacy.body);
  let legacy_id = legacy.body["id"].as_str().unwrap();
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '1 day' WHERE batch_id = $1::uuid")
    .bind(legacy_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::reap(&app.state).await.unwrap();
  let abandoned = app.get(&format!("{batches}/{legacy_id}"), &token).await;
  assert_eq!(abandoned.body["status"], "failed", "{}", abandoned.body);
  assert_eq!(abandoned.body["runs"][0]["status"], "cancelled");
  assert!(
    abandoned.body["runs"][0]["error"]
      .as_str()
      .unwrap()
      .contains("No runner")
  );

  for (body, field) in [
    (json!({}), None),
    (json!({ "tags": ["nothing-has-this"] }), None),
    (json!({ "checks": [uuid::Uuid::now_v7()] }), Some("checks")),
    (json!({ "tags": ["smoke"], "locations": ["mars"] }), Some("locations")),
  ] {
    let refused = app.post(&batches, &token, body.clone()).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    if let Some(field) = field {
      assert_eq!(refused.body["error"]["field"], field, "{}", refused.body);
    }
  }
  let nowhere = app
    .post(
      &batches.replace("/projects/web/", "/projects/nope/"),
      &token,
      json!({ "all": true }),
    )
    .await;
  assert_eq!(nowhere.status, StatusCode::NOT_FOUND, "{}", nowhere.body);
  assert_eq!(
    app
      .get(&format!("{batches}/{}", uuid::Uuid::now_v7()), &token)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
}

/// One JSON-RPC exchange with the MCP endpoint of `router`; answers may come
/// as JSON or as a single server-sent event. Returns any session id the
/// server handed out with the answer.
async fn mcp_on(
  router: &axum::Router,
  token: &str,
  session: Option<&str>,
  message: serde_json::Value,
) -> (Option<String>, serde_json::Value) {
  let mut request = axum::http::Request::builder()
    .method(Method::POST)
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header("authorization", format!("Bearer {token}"))
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream");
  if let Some(session) = session {
    request = request.header("mcp-session-id", session);
  }
  // After `initialize`, a client names its protocol on every request.
  if message["method"] != "initialize" {
    request = request.header("mcp-protocol-version", "2025-06-18");
  }
  let response = tower::ServiceExt::oneshot(
    router.clone(),
    request.body(axum::body::Body::from(message.to_string())).unwrap(),
  )
  .await
  .unwrap();
  let session = response
    .headers()
    .get("mcp-session-id")
    .map(|v| v.to_str().unwrap().to_owned());
  let bytes = http_body_util::BodyExt::collect(response.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  // A stream opens with an empty priming event before the answer.
  let json = text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .find_map(|data| serde_json::from_str::<serde_json::Value>(data.trim()).ok())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default());
  (session, json)
}

async fn mcp(
  app: &TestApp,
  token: &str,
  session: Option<&str>,
  message: serde_json::Value,
) -> (Option<String>, serde_json::Value) {
  mcp_on(&app.router, token, session, message).await
}

fn initialize() -> serde_json::Value {
  json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
          "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_reach_checks_over_mcp(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Backups", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED);
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "viewer" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap().to_owned();

  let (session, init) = mcp(&app, &token, None, initialize()).await;
  assert_eq!(init["result"]["serverInfo"]["name"], "ferricheck", "{init}");
  assert_eq!(session, None, "no session for any one replica to hold");

  let (_, tools) = mcp(
    &app,
    &token,
    None,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  // A viewer key is shown what it can read and nothing that changes or
  // runs anything.
  let names: Vec<&str> = tools["result"]["tools"]
    .as_array()
    .unwrap()
    .iter()
    .map(|t| t["name"].as_str().unwrap())
    .collect();
  for name in [
    "list_checks",
    "get_check",
    "get_run",
    "list_incidents",
    "get_job",
    "wait_for_job",
    "list_projects",
    "list_locations",
    "get_batch",
    "wait_for_batch",
  ] {
    assert!(names.contains(&name), "{name} missing from {names:?}");
  }
  for name in [
    "deploy",
    "run_check",
    "create_check",
    "update_check",
    "test_check",
    "trigger_checks",
    "resolve_incident",
    "diagnose_run",
  ] {
    assert!(!names.contains(&name), "{name} shown to a viewer key: {names:?}");
  }

  // A member key sees every tool, each describing its output.
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "member" }),
    )
    .await;
  let member_token = key.body["token"].as_str().unwrap().to_owned();
  let (_, tools) = mcp(
    &app,
    &member_token,
    None,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  let tools = tools["result"]["tools"].as_array().unwrap().clone();
  let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap().clone();
  for listed in &tools {
    let output = &listed["outputSchema"];
    assert_eq!(
      output["type"], "object",
      "{} needs an object output schema",
      listed["name"]
    );
    jsonschema::meta::validate(output).unwrap_or_else(|e| panic!("{}: {e}", listed["name"]));
    assert!(
      !output.to_string().contains("#/components/"),
      "{} has a dangling reference",
      listed["name"]
    );
    assert!(
      listed["annotations"].is_object(),
      "{} has no annotations",
      listed["name"]
    );
  }
  assert_eq!(tool("list_checks")["annotations"]["readOnlyHint"], true);
  assert_eq!(tool("deploy")["annotations"]["destructiveHint"], true);
  assert_eq!(tool("deploy")["annotations"]["idempotentHint"], true);
  assert_eq!(tool("trigger_checks")["annotations"]["idempotentHint"], false);
  assert_eq!(tool("resume_check")["annotations"]["destructiveHint"], false);
  for writes in ["run_check", "create_check", "test_check", "trigger_checks", "deploy"] {
    assert!(
      tool(writes)["inputSchema"]["properties"]["idempotency_key"].is_object(),
      "{writes} takes an idempotency key"
    );
  }
  let schema = tool("create_check")["inputSchema"].clone();
  assert_eq!(schema["properties"]["check"]["$ref"], "#/$defs/CheckInput", "{schema}");
  for definition in ["CheckInput", "CheckConfig", "HttpConfig", "BrowserConfig"] {
    assert!(schema["$defs"][definition].is_object(), "{definition} not embedded");
  }
  assert!(
    !schema.to_string().contains("#/components/"),
    "every reference resolves"
  );

  let viewer = Agent::open(&app, &token, &tools).await;
  let listed = viewer.call("list_checks", json!({ "project": "web" })).await.unwrap();
  assert_eq!(listed["items"][0]["name"], "Backups", "{listed}");

  // A viewer key cannot run checks through MCP either, and hears why as a
  // tool result rather than a protocol error.
  let id = created.body["id"].as_str().unwrap();
  let (_, denied) = mcp(
    &app,
    &token,
    None,
    json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "run_check", "arguments": { "project": "web", "id": id } } }),
  )
  .await;
  assert!(denied["error"].is_null(), "{denied}");
  assert_eq!(denied["result"]["isError"], true, "{denied}");
  assert_eq!(
    denied["result"]["structuredContent"]["error"]["code"],
    "insufficient_scope"
  );
  let text = denied["result"]["content"][0]["text"].as_str().unwrap();
  assert!(text.contains("lacks the runs:trigger scope"), "{text}");
  let missing = viewer
    .call("get_run", json!({ "project": "web", "id": uuid::Uuid::now_v7() }))
    .await
    .unwrap_err();
  assert!(missing.contains("not found") && missing.contains("list_"), "{missing}");

  // A member's agent can write a check, try it, change it and run it.
  let (location, runner) = app.location(&cookie, &org).await;
  let agent = Agent::open(&app, &member_token, &tools).await;
  let projects = agent.call("list_projects", json!({})).await.unwrap();
  assert_eq!(projects["items"][0]["id"], project.as_str());
  let locations = agent.call("list_locations", json!({})).await.unwrap();
  assert!(
    locations["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|l| l["id"] == location.as_str() && l["grant"]["allProjects"] == true),
    "{locations}"
  );
  let usable = agent.call("list_locations", json!({ "project": "web" })).await.unwrap();
  assert!(
    usable["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|l| l["id"] == location.as_str()),
    "{usable}"
  );

  let definition = json!({ "name": "Home", "kind": "http", "intervalSeconds": 300,
          "locations": [location], "tags": ["smoke"], "config": { "url": "https://example.com/", "method": "HEAD" },
          "severity": "critical", "retryElsewhere": true, "retryDelaySeconds": 30, "retries": 2,
          "runnerLabels": ["region:eu"] });
  let check = agent
    .call(
      "create_check",
      json!({ "project": "web", "check": definition, "idempotency_key": "create-home-1" }),
    )
    .await
    .unwrap();
  let retried = agent
    .call(
      "create_check",
      json!({ "project": "web", "check": definition, "idempotency_key": "create-home-1" }),
    )
    .await
    .unwrap();
  assert_eq!(retried["id"], check["id"], "a retried create returns the first check");
  let id = check["id"].as_str().unwrap().to_owned();
  let invalid = agent
    .call("update_check", json!({ "project": "web", "id": id, "timeout_ms": 10 }))
    .await
    .unwrap_err();
  assert!(
    invalid.contains("timeoutMs: ") && invalid.contains("call again"),
    "{invalid}"
  );
  let updated = agent
    .call(
      "update_check",
      json!({ "project": "web", "id": id, "version": 1, "name": "Home page", "config": { "url": "https://example.com/v2" } }),
    )
    .await
    .unwrap();
  assert_eq!(updated["name"], "Home page");
  assert_eq!(updated["config"]["url"], "https://example.com/v2");
  assert_eq!(updated["config"]["method"], "HEAD", "config keys merge");
  assert_eq!(updated["tags"], json!(["smoke"]));
  assert_eq!(updated["version"], 2);
  assert_eq!(check["runnerLabels"], json!(["region:eu"]), "{check}");
  for field in [
    "severity",
    "retryElsewhere",
    "retryDelaySeconds",
    "retries",
    "runnerLabels",
  ] {
    assert_eq!(updated[field], check[field], "an update keeps {field}");
  }
  let relabelled = agent
    .call(
      "update_check",
      json!({ "project": "web", "id": id, "runner_labels": ["gpu", "region:eu"] }),
    )
    .await
    .unwrap();
  assert_eq!(relabelled["runnerLabels"], json!(["gpu", "region:eu"]), "{relabelled}");
  let read = agent
    .call("get_check", json!({ "project": "web", "id": id }))
    .await
    .unwrap();
  assert_eq!(read["check"]["runnerLabels"], json!(["gpu", "region:eu"]), "{read}");
  let unlabelled = agent
    .call(
      "update_check",
      json!({ "project": "web", "id": id, "runner_labels": [] }),
    )
    .await
    .unwrap();
  assert_eq!(unlabelled["runnerLabels"], json!([]));
  let stale = agent
    .call(
      "update_check",
      json!({ "project": "web", "id": id, "version": 1, "name": "Stale" }),
    )
    .await
    .unwrap_err();
  assert!(stale.contains("changed since"), "{stale}");

  let paused = agent
    .call("pause_check", json!({ "project": "web", "id": id }))
    .await
    .unwrap();
  assert_eq!(paused["status"], "paused");
  let resumed = agent
    .call("resume_check", json!({ "project": "web", "id": id }))
    .await
    .unwrap();
  assert_eq!(resumed["enabled"], true);
  let muted = agent
    .call("mute_check", json!({ "project": "web", "id": id, "minutes": 30 }))
    .await
    .unwrap();
  assert!(muted["mutedUntil"].is_string());
  let stored = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}"), &cookie)
    .await;
  assert!(stored.body["mutedUntil"].is_string());
  let overview = agent
    .call("get_check", json!({ "project": "web", "id": id }))
    .await
    .unwrap();
  assert_eq!(overview["check"]["id"], id.as_str());

  // A test waited on returns the moment its runner reports, with its
  // artifacts as links rather than inline.
  let trial = agent
    .call(
      "test_check",
      json!({ "project": "web", "definition": { "kind": "http", "config": { "url": "https://example.com/" } }, "location_id": location,
              "project": "web" }),
    )
    .await
    .unwrap();
  let job = trial["jobId"].as_str().unwrap().to_owned();
  let queued = agent
    .call("get_job", json!({ "project": "web", "id": job }))
    .await
    .unwrap();
  assert_eq!(
    (queued["kind"].clone(), queued["status"].clone()),
    (json!("trial"), json!("queued"))
  );
  let reporter = {
    let (router, runner, job) = (app.router.clone(), runner.clone(), job.clone());
    tokio::spawn(async move {
      tokio::time::sleep(std::time::Duration::from_millis(300)).await;
      runner_reports(&router, &runner, &job, "failed", true).await;
    })
  };
  let started = std::time::Instant::now();
  let (finished, links) = agent
    .call_with_links(
      "wait_for_job",
      json!({ "project": "web", "id": job, "timeout_seconds": 20 }),
    )
    .await
    .unwrap();
  reporter.await.unwrap();
  assert_eq!(finished["status"], "done", "{finished}");
  assert!(
    started.elapsed() < std::time::Duration::from_secs(4),
    "woken by the report, not a timer: {:?}",
    started.elapsed()
  );
  let trace = &finished["result"]["artifacts"][0];
  let url = format!(
    "{}/api/v1/orgs/{org}/projects/web/jobs/{job}/artifacts/trace.zip",
    common::ORIGIN
  );
  assert_eq!(trace["url"], url.as_str(), "{finished}");
  assert!(
    links
      .iter()
      .any(|link| link["type"] == "resource_link" && link["uri"] == url.as_str()),
    "{links:?}"
  );
  let log = finished["result"]["detail"]["log"].as_str().unwrap();
  assert!(log.len() < 5000 && log.contains("cut here"), "long output is cut");

  let batch = agent
    .call(
      "trigger_checks",
      json!({ "project": "web", "tags": ["smoke"], "idempotency_key": "smoke-after-release-42" }),
    )
    .await
    .unwrap();
  assert_eq!(batch["status"], "pending");
  let again = agent
    .call(
      "trigger_checks",
      json!({ "project": "web", "tags": ["smoke"], "idempotency_key": "smoke-after-release-42" }),
    )
    .await
    .unwrap();
  assert_eq!(again["id"], batch["id"], "a retried trigger starts no second batch");
  let batch_job = batch["runs"][0]["jobId"].as_str().unwrap().to_owned();
  let reporter = {
    let (router, runner) = (app.router.clone(), runner.clone());
    tokio::spawn(async move {
      tokio::time::sleep(std::time::Duration::from_millis(300)).await;
      runner_reports(&router, &runner, &batch_job, "failed", false).await;
    })
  };
  let settled = agent
    .call(
      "wait_for_batch",
      json!({ "project": "web", "id": batch["id"], "timeout_seconds": 20 }),
    )
    .await
    .unwrap();
  reporter.await.unwrap();
  assert_eq!(settled["status"], "failed", "{settled}");
  let run = settled["runs"][0]["runId"].as_str().unwrap();
  let (detail, links) = agent
    .call_with_links("get_run", json!({ "project": "web", "id": run }))
    .await
    .unwrap();
  assert_eq!(detail["status"], "failed");
  assert!(links.is_empty(), "a run without artifacts links to nothing");

  let open = agent
    .call("list_incidents", json!({ "project": "web", "status": "open" }))
    .await
    .unwrap();
  let resolved = agent
    .call(
      "resolve_incident",
      json!({ "project": "web", "id": open["items"][0]["id"], "note": "Rolled back the release" }),
    )
    .await
    .unwrap();
  assert_eq!(resolved["status"], "resolved", "{resolved}");
}

/// The runner claims what is queued, starts `job` and reports it with
/// `status`; with `evidence`, a trace and a long log come along.
async fn runner_reports(router: &axum::Router, runner: &str, job: &str, status: &str, evidence: bool) {
  let send = |path: String, token: String, body: Vec<u8>, content_type: &'static str| {
    let method = if path.contains("/artifacts/") {
      Method::PUT
    } else {
      Method::POST
    };
    let request = axum::http::Request::builder()
      .method(method)
      .uri(path)
      .header("authorization", format!("Bearer {token}"))
      .header("content-type", content_type)
      .body(axum::body::Body::from(body))
      .unwrap();
    tower::ServiceExt::oneshot(router.clone(), request)
  };
  let body = |response: axum::response::Response| async move {
    let bytes = http_body_util::BodyExt::collect(response.into_body())
      .await
      .unwrap()
      .to_bytes();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
  };
  let claim = json!({ "capacity": 8, "waitMs": 0, "version": "test", "protocol": common::PROTOCOL,
                      "capabilities": common::every_job(8) });
  let claimed = send(
    "/runner/v1/claim".to_owned(),
    runner.to_owned(),
    claim.to_string().into_bytes(),
    "application/json",
  )
  .await
  .unwrap();
  assert_eq!(claimed.status(), StatusCode::OK);
  let offers = body(claimed).await;
  let token = offers["offers"]
    .as_array()
    .unwrap()
    .iter()
    .find(|offer| offer["id"] == job)
    .and_then(|offer| offer["token"].as_str())
    .unwrap()
    .to_owned();
  let acked = send(
    format!("/runner/v1/jobs/{job}/ack"),
    token.clone(),
    b"{}".to_vec(),
    "application/json",
  )
  .await
  .unwrap();
  assert_eq!(acked.status(), StatusCode::OK);
  let mut artifacts = Vec::new();
  if evidence {
    let uploaded = send(
      format!("/runner/v1/jobs/{job}/artifacts/trace.zip"),
      token.clone(),
      b"PK not really a zip".to_vec(),
      "application/zip",
    )
    .await
    .unwrap();
    assert_eq!(uploaded.status(), StatusCode::OK);
    let bytes = http_body_util::BodyExt::collect(uploaded.into_body())
      .await
      .unwrap()
      .to_bytes();
    let mut artifact: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    artifact["kind"] = json!("trace");
    artifacts.push(artifact);
  }
  let log = if evidence { "x".repeat(10_000) } else { String::new() };
  let report = json!({ "status": status, "startedAt": "2026-10-22T10:00:00Z", "durationMs": 90,
                       "error": "expected 200, got 500", "detail": { "log": log }, "artifacts": artifacts });
  let reported = send(
    format!("/runner/v1/jobs/{job}/report"),
    token,
    report.to_string().into_bytes(),
    "application/json",
  )
  .await
  .unwrap();
  assert_eq!(reported.status(), StatusCode::NO_CONTENT);
}

/// An MCP client: it sends `initialize` once, as a client on a protocol
/// before 2026-07-28 does, then calls tools without any session.
struct Agent<'a> {
  router: &'a axum::Router,
  token: String,
  tools: Vec<serde_json::Value>,
  next: std::cell::Cell<u64>,
}

impl<'a> Agent<'a> {
  async fn open(app: &'a TestApp, token: &str, tools: &[serde_json::Value]) -> Self {
    Self::on(&app.router, token, tools).await
  }

  async fn on(router: &'a axum::Router, token: &str, tools: &[serde_json::Value]) -> Self {
    let (session, _) = mcp_on(router, token, None, initialize()).await;
    assert_eq!(session, None);
    mcp_on(
      router,
      token,
      None,
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    Self {
      router,
      token: token.to_owned(),
      tools: tools.to_vec(),
      next: std::cell::Cell::new(2),
    }
  }

  /// The tool's structured answer, or the error it reported.
  async fn call(&self, name: &str, arguments: serde_json::Value) -> Result<serde_json::Value, String> {
    self.call_with_links(name, arguments).await.map(|(value, _)| value)
  }

  /// The structured answer, checked against the tool's output schema and
  /// its text copy, with the content blocks after the text.
  async fn call_with_links(
    &self,
    name: &str,
    arguments: serde_json::Value,
  ) -> Result<(serde_json::Value, Vec<serde_json::Value>), String> {
    let id = self.next.replace(self.next.get() + 1);
    let (_, answer) = mcp_on(
      self.router,
      &self.token,
      None,
      json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
    )
    .await;
    if let Some(error) = answer["error"]["message"].as_str() {
      panic!("{name} answered with a protocol error: {error}");
    }
    let result = &answer["result"];
    let text = result["content"][0]["text"]
      .as_str()
      .ok_or_else(|| answer.to_string())?;
    if result["isError"] == true {
      return Err(text.to_owned());
    }
    let structured = result["structuredContent"].clone();
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(text).unwrap(),
      structured,
      "{name}: the text copy is the structured answer"
    );
    let tool = self.tools.iter().find(|t| t["name"] == name).unwrap();
    let validator = jsonschema::validator_for(&tool["outputSchema"]).unwrap();
    if let Err(error) = validator.validate(&structured) {
      panic!("{name}'s answer does not fit its output schema: {error}\n{structured}");
    }
    let links = result["content"].as_array().unwrap()[1..].to_vec();
    Ok((structured, links))
  }
}

/// An agent naming a project by a slug it had before is told, as the CLI
/// is, in a last text block that leaves the structured answer as it was.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mcp_tools_pass_on_the_old_slug_warning(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "admin" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap();
  let renamed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/web"),
      Some(&cookie),
      Some(json!({ "slug": "storefront" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  mcp(&app, token, None, initialize()).await;
  let call = |project: &'static str| {
    let app = &app;
    async move {
      mcp(
        app,
        token,
        None,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "list_checks", "arguments": { "project": project } } }),
      )
      .await
      .1
    }
  };
  let old = call("web").await;
  let content = old["result"]["content"].as_array().unwrap();
  assert_eq!(
    content.last().unwrap()["text"],
    "Warning: project web is now storefront; update ferricheck.toml",
    "{old}"
  );
  assert_eq!(
    old["result"]["structuredContent"],
    json!({ "items": [], "nextCursor": null })
  );
  let current = call("storefront").await;
  assert_eq!(current["result"]["content"].as_array().unwrap().len(), 1, "{current}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn any_replica_answers_any_mcp_call(pool: PgPool) {
  let first = TestApp::new(pool.clone());
  let second = TestApp::new(pool);
  let (cookie, org) = first.signup("salama@example.com", "Acme").await;
  let key = first
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "viewer" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap();

  // Initialized against one replica, the client's next call lands on another.
  let (session, _) = mcp_on(&first.router, token, None, initialize()).await;
  assert_eq!(session, None);
  let (_, listed) = mcp_on(
    &second.router,
    token,
    None,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "list_projects", "arguments": {} } }),
  )
  .await;
  assert_eq!(
    listed["result"]["structuredContent"]["items"][0]["slug"], "web",
    "{listed}"
  );

  // A client whose old session id another replica never saw is not refused.
  let (_, stale) = mcp_on(
    &second.router,
    token,
    Some("a-session-from-another-replica"),
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
  )
  .await;
  assert!(stale["result"]["tools"].is_array(), "{stale}");

  // A client on an older protocol is answered in its own.
  let (_, old) = mcp_on(
    &second.router,
    token,
    None,
    json!({ "jsonrpc": "2.0", "id": 4, "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "old", "version": "1" } } }),
  )
  .await;
  assert_eq!(old["result"]["protocolVersion"], "2025-03-26", "{old}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn staff_set_plans(pool: PgPool) {
  let app = TestApp::new(pool);
  let (staff, _) = app.signup("staff@example.com", "Acme").await;
  app.make_staff(&staff).await;
  let (other, globex) = app.signup("bob@example.com", "Globex").await;
  assert_eq!(
    app.get("/api/v1/admin/organizations", &other).await.status,
    StatusCode::FORBIDDEN
  );
  let orgs = app.get("/api/v1/admin/organizations", &staff).await;
  assert_eq!(orgs.body["items"].as_array().unwrap().len(), 2);
  let globex_id = orgs.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|o| o["slug"] == globex.as_str())
    .unwrap()["id"]
    .clone();
  let set = app
    .request(
      Method::PUT,
      &format!("/api/v1/admin/organizations/{}/plan", globex_id.as_str().unwrap()),
      Some(&staff),
      Some(json!({ "plan": "enterprise" })),
    )
    .await;
  assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.body);
  let usage = app.get(&format!("/api/v1/orgs/{globex}/usage"), &other).await;
  assert_eq!(usage.body["plan"], "enterprise");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_theme_preference_is_kept_on_the_account(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, _) = app.signup("salama@example.com", "Acme").await;
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["user"]["preferences"]["theme"], "system");

  let dark = app
    .request(
      Method::PATCH,
      "/api/v1/me",
      Some(&cookie),
      Some(json!({ "theme": "dark" })),
    )
    .await;
  assert_eq!(dark.status, StatusCode::OK, "{}", dark.body);
  assert_eq!(dark.body["user"]["preferences"]["theme"], "dark");
  assert_eq!(
    dark.body["user"]["preferences"]["weeklyDigest"], true,
    "other preferences are left alone"
  );
  let again = app.get("/api/v1/me", &cookie).await;
  assert_eq!(again.body["user"]["preferences"]["theme"], "dark");

  let unknown = app
    .request(
      Method::PATCH,
      "/api/v1/me",
      Some(&cookie),
      Some(json!({ "theme": "sepia" })),
    )
    .await;
  assert!(unknown.status.is_client_error(), "{}", unknown.body);
  let unchanged = app.get("/api/v1/me", &cookie).await;
  assert_eq!(unchanged.body["user"]["preferences"]["theme"], "dark");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn weekly_digests_go_out_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  app.signup("bob@example.com", "Globex").await;
  app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Backups", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  sqlx::query("UPDATE users SET email_verified_at = now()")
    .execute(&app.state.db)
    .await
    .unwrap();
  sqlx::query("UPDATE organizations SET created_at = now() - interval '8 days'")
    .execute(&app.state.db)
    .await
    .unwrap();

  // One verified member with checks gets one; Globex has no checks.
  assert_eq!(
    ferricheck_server::engine::digest::send_due(&app.state).await.unwrap(),
    1
  );
  assert_eq!(
    ferricheck_server::engine::digest::send_due(&app.state).await.unwrap(),
    0,
    "a week until the next"
  );

  let off = app
    .request(
      Method::PATCH,
      "/api/v1/me",
      Some(&cookie),
      Some(json!({ "weeklyDigest": false })),
    )
    .await;
  assert_eq!(off.body["user"]["preferences"]["weeklyDigest"], false);
  sqlx::query("UPDATE organizations SET digest_sent_at = now() - interval '8 days'")
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    ferricheck_server::engine::digest::send_due(&app.state).await.unwrap(),
    0,
    "opted out"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_digest_that_fails_is_sent_next_time(pool: PgPool) {
  let app = TestApp::new(pool);
  for (email, name) in [("salama@example.com", "Acme"), ("salama@example.org", "Globex")] {
    let (cookie, org) = app.signup(email, name).await;
    app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Backups", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
      )
      .await;
  }
  for statement in [
    "UPDATE users SET email_verified_at = now()",
    "UPDATE organizations SET created_at = now() - interval '8 days'",
    "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
    "CREATE TRIGGER refuse BEFORE INSERT ON mail_outbox FOR EACH ROW
       WHEN (NEW.kind = 'digest' AND NEW.recipient = 'salama@example.com') EXECUTE FUNCTION refuse()",
  ] {
    sqlx::query(statement).execute(&app.state.db).await.unwrap();
  }
  let digest = ferricheck_server::engine::digest::send_due;
  assert_eq!(digest(&app.state).await.unwrap(), 1, "Globex's goes out");

  sqlx::query("DROP TRIGGER refuse ON mail_outbox")
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    digest(&app.state).await.unwrap(),
    1,
    "Acme's is still due, not skipped for a week"
  );
  assert_eq!(digest(&app.state).await.unwrap(), 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn channels_edit_without_revealing_credentials(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Deploy hook", "routeAll": true,
              "config": { "kind": "webhook", "url": "https://example.com/hook?token=t0k3n", "secret": "s3cret" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let channel = format!("/api/v1/orgs/{org}/channels/{}", created.body["id"].as_str().unwrap());

  let detail = app.get(&channel, &cookie).await;
  assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
  assert_eq!(detail.body["settings"], json!({ "kind": "webhook", "signed": true }));
  let text = detail.body.to_string();
  assert!(
    !text.contains("t0k3n") && !text.contains("s3cret"),
    "credentials stay on the server: {text}"
  );

  let patch = |body: serde_json::Value| app.request(Method::PATCH, &channel, Some(&cookie), Some(body));
  let renamed = patch(json!({ "name": "Release hook", "config": { "kind": "webhook" } })).await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["name"], "Release hook");
  assert_eq!(
    renamed.body["summary"], "example.com, signed",
    "leaving the URL and secret out keeps them"
  );
  let unsigned = patch(json!({ "config": { "kind": "webhook", "secret": null } })).await;
  assert_eq!(unsigned.body["summary"], "example.com");

  let insecure = patch(json!({ "config": { "kind": "webhook", "url": "http://example.com/hook" } })).await;
  assert_eq!(insecure.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(insecure.body["error"]["field"], "config.url");
  let switched = patch(json!({ "config": { "kind": "slack" } })).await;
  assert_eq!(switched.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    switched.body["error"]["field"], "config.webhookUrl",
    "a new kind needs its own credential"
  );
  let emailed = patch(json!({ "config": { "kind": "email", "to": ["salama@example.com"] } })).await;
  assert_eq!(emailed.status, StatusCode::OK, "{}", emailed.body);
  assert_eq!(emailed.body["kind"], "email");
  assert_eq!(
    app.get(&channel, &cookie).await.body["settings"],
    json!({ "kind": "email", "to": ["salama@example.com"] }),
    "recipients are not secret"
  );

  let routes = app.get(&format!("/api/v1/orgs/{org}/alert-routes"), &cookie).await;
  let route = format!(
    "/api/v1/orgs/{org}/alert-routes/{}",
    routes.body["items"][0]["id"].as_str().unwrap()
  );
  let project = app.project(&cookie, &org).await;
  let moved = app
    .request(
      Method::PUT,
      &route,
      Some(&cookie),
      Some(json!({ "channelId": created.body["id"], "events": ["opened", "acknowledged"] })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(
    moved.body["projectId"],
    serde_json::Value::Null,
    "an organization route stays the organization's"
  );
  assert_eq!(moved.body["events"], json!(["opened", "acknowledged"]));
  let projects = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/projects/{project}/alert-routes"),
      Some(&cookie),
      Some(json!({ "channelId": created.body["id"] })),
    )
    .await;
  assert_eq!(projects.status, StatusCode::CREATED, "{}", projects.body);
  assert_eq!(projects.body["projectId"], project.as_str());
  let no_events = app
    .request(
      Method::PUT,
      &route,
      Some(&cookie),
      Some(json!({ "channelId": created.body["id"], "events": [] })),
    )
    .await;
  assert_eq!(no_events.body["error"]["field"], "events");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn maintenance_windows_edit_and_scope_by_tag(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let windows = format!("/api/v1/orgs/{org}/maintenance");
  let start = chrono::Utc::now() - chrono::Duration::minutes(5);
  let hour = chrono::Duration::hours(1);
  let created = app
    .post(
      &windows,
      &cookie,
      json!({ "name": "Database upgrade", "startsAt": start, "endsAt": start + hour, "tags": [" DB ", "db"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["tags"], json!(["db"]));
  assert_eq!(created.body["timezone"], "UTC");
  assert_eq!(created.body["active"], true);
  let window = format!("{windows}/{}", created.body["id"].as_str().unwrap());

  let put = |body: serde_json::Value| app.request(Method::PUT, &window, Some(&cookie), Some(body));
  let first = start - chrono::Duration::days(3);
  let nightly = put(
    json!({ "name": "Nightly backup", "startsAt": first, "endsAt": first + hour, "tags": ["db"],
            "recurrence": "daily", "timezone": "Asia/Tokyo" }),
  )
  .await;
  assert_eq!(nightly.status, StatusCode::OK, "{}", nightly.body);
  assert_eq!(nightly.body["recurrence"], "daily");
  assert_eq!(nightly.body["active"], true, "today's occurrence is under way");
  let listed = app.get(&windows, &cookie).await;
  assert_eq!(
    listed.body["items"][0]["name"], "Nightly backup",
    "a recurring window never ages out"
  );
  let fetched = app.get(&window, &cookie).await;
  assert_eq!(fetched.body["timezone"], "Asia/Tokyo");

  let too_long = put(
    json!({ "name": "x", "startsAt": start, "endsAt": start + chrono::Duration::hours(25), "recurrence": "daily" }),
  )
  .await;
  assert_eq!(too_long.body["error"]["field"], "endsAt");
  let nowhere =
    put(json!({ "name": "x", "startsAt": start, "endsAt": start + hour, "timezone": "Mars/Olympus" })).await;
  assert_eq!(nowhere.body["error"]["field"], "timezone");
  let unnamed = put(json!({ "name": " ", "startsAt": start, "endsAt": start + hour })).await;
  assert_eq!(unnamed.body["error"]["field"], "name");

  let removed = app.request(Method::DELETE, &window, Some(&cookie), None).await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT);
  let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["action"].as_str().unwrap())
    .collect();
  assert!(
    actions.contains(&"maintenance.updated") && actions.contains(&"maintenance.deleted"),
    "{actions:?}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn api_keys_expire(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let keys = format!("/api/v1/orgs/{org}/api-keys");
  let past = app
    .post(
      &keys,
      &cookie,
      json!({ "name": "ci", "role": "viewer", "expiresAt": chrono::Utc::now() - chrono::Duration::days(1) }),
    )
    .await;
  assert_eq!(past.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(past.body["error"]["field"], "expiresAt");

  let expires = chrono::Utc::now() + chrono::Duration::days(30);
  let key = app
    .post(
      &keys,
      &cookie,
      json!({ "name": "ci", "role": "viewer", "expiresAt": expires }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let token = key.body["token"].as_str().unwrap().to_owned();
  let listed = app.get(&keys, &cookie).await;
  assert!(listed.body["items"][0]["expiresAt"].is_string(), "{}", listed.body);
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  assert_eq!(app.get(&checks, &token).await.status, StatusCode::OK);

  sqlx::query("UPDATE api_keys SET expires_at = now() - interval '1 second'")
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    app.get(&checks, &token).await.status,
    StatusCode::UNAUTHORIZED,
    "an expired key opens nothing"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn status_pages_take_a_domain_and_can_be_deleted(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let pages = format!("/api/v1/orgs/{org}/status-pages");
  let first = app
    .post(&pages, &cookie, json!({ "title": "Acme Status", "published": true }))
    .await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  let page = format!("{pages}/{}", first.body["id"].as_str().unwrap());
  let slug = first.body["slug"].as_str().unwrap().to_owned();
  let put = |body: serde_json::Value| app.request(Method::PATCH, &page, Some(&cookie), Some(body));

  let domain = put(json!({ "title": "Acme Status", "published": true, "customDomain": " Status.Example.com. " })).await;
  assert_eq!(domain.status, StatusCode::OK, "{}", domain.body);
  assert_eq!(domain.body["customDomain"], "status.example.com");
  let detail = app.get(&page, &cookie).await;
  assert_eq!(detail.body["dnsTarget"], "localhost", "the CNAME points at this server");

  for bad in [
    "https://status.example.com/",
    "localhost",
    "10.0.0.1",
    "-bad.example.com",
  ] {
    let rejected = put(json!({ "title": "Acme Status", "customDomain": bad })).await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    assert_eq!(rejected.body["error"]["field"], "customDomain", "{bad}");
  }
  let second = app.post(&pages, &cookie, json!({ "title": "Other" })).await;
  let second = app
    .request(
      Method::PATCH,
      &format!("{pages}/{}", second.body["id"].as_str().unwrap()),
      Some(&cookie),
      Some(json!({ "customDomain": "status.example.com" })),
    )
    .await;
  assert_eq!(second.body["error"]["field"], "customDomain", "one page per domain");
  let cleared = put(json!({ "title": "Acme Status", "published": true, "customDomain": "" })).await;
  assert!(cleared.body["customDomain"].is_null());

  let deleted = app.request(Method::DELETE, &page, Some(&cookie), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT);
  assert_eq!(app.get(&page, &cookie).await.status, StatusCode::NOT_FOUND);
  let public = app
    .request(Method::GET, &format!("/api/v1/public/status/{slug}"), None, None)
    .await;
  assert_eq!(public.status, StatusCode::NOT_FOUND);
  assert_eq!(
    app.request(Method::DELETE, &page, Some(&cookie), None).await.status,
    StatusCode::NOT_FOUND
  );
}

/// An author run opens its browser as an ordinary session, acting through a
/// key of its own that no list shows, and a person can take the browser
/// over, hand it back and cancel the run.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_run_opens_its_browser_and_answers_to_people(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.anthropic_api_key = Some("test-key".to_owned()));
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let advertised = app
    .post(
      "/runner/v1/heartbeat",
      &runner,
      json!({ "protocol": 5, "running": [], "waitMs": 0, "version": "test", "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } } } }),
    )
    .await;
  assert_eq!(advertised.status, StatusCode::OK, "{}", advertised.body);
  let runs = format!("/api/v1/orgs/{org}/projects/web/agent-runs");
  let unknown = app
    .post(
      &runs,
      &cookie,
      json!({ "goal": "Sign in", "url": "https://shop.example.com/", "locationId": location,
              "credentials": ["SHOP_PASSWORD"] }),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.body);
  assert_eq!(unknown.body["error"]["field"], "credentials");
  let secret = app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "SHOP_PASSWORD", "value": "correct-horse" }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
  let started = app
    .post(
      &runs,
      &cookie,
      json!({ "goal": "Sign in", "url": "https://shop.example.com/", "locationId": location,
              "credentials": ["SHOP_PASSWORD"] }),
    )
    .await;
  assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.body);
  assert_eq!(started.body["kind"], "author");
  assert_eq!(started.body["status"], "queued");
  assert_eq!(started.body["createdVia"], "web");
  assert_eq!(
    started.body["budget"],
    json!({ "turns": 40, "minutes": 10, "cents": 50 }),
    "an author run's defaults"
  );
  let run = started.body["id"].as_str().unwrap().to_owned();
  let session = started.body["sessionId"].as_str().unwrap().to_owned();

  // The browser is an ordinary session the run's key opened, naming the run.
  let opened = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/sessions/{session}"), &cookie)
    .await;
  assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
  assert_eq!(opened.body["kind"], "mcp");
  assert_eq!(opened.body["agentRun"]["id"], run.as_str());
  assert_eq!(opened.body["startedBy"]["via"], "agent");
  assert!(
    opened.body["startedBy"]["apiKeyName"]
      .as_str()
      .unwrap()
      .contains("agent")
  );
  // Its key is no key anyone manages.
  let keys = app.get(&format!("/api/v1/orgs/{org}/api-keys"), &cookie).await;
  assert!(keys.body["items"].as_array().unwrap().is_empty(), "{}", keys.body);
  let (scopes, role, revoked): (Vec<String>, String, bool) =
    sqlx::query_as("SELECT scopes, role, revoked_at IS NOT NULL FROM api_keys WHERE agent_run_id = $1::uuid")
      .bind(&run)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(
    (scopes, role, revoked),
    (
      vec!["checks:write".to_owned(), "sessions:run".to_owned()],
      "member".to_owned(),
      false
    )
  );

  let at = format!("{runs}/{run}");
  let taken = app.post(&format!("{at}/take-over"), &cookie, json!({})).await;
  assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
  assert_eq!(taken.body["status"], "paused");
  // Ten minutes in a person's hands count against none of the run's time.
  sqlx::query("UPDATE agent_runs SET started_at = now() - interval '10 minutes', paused_at = now() - interval '10 minutes' WHERE id = $1::uuid")
    .bind(&run)
    .execute(&app.state.db)
    .await
    .unwrap();
  let held = app.get(&at, &cookie).await;
  assert!(
    held.body["used"]["seconds"].as_i64().unwrap() < 60,
    "{}",
    held.body["used"]
  );
  let back = app
    .post(
      &format!("{at}/hand-back"),
      &cookie,
      json!({ "note": "I accepted the cookie banner" }),
    )
    .await;
  assert_eq!(back.body["status"], "running", "{}", back.body);
  assert!(
    back.body["used"]["seconds"].as_i64().unwrap() < 60,
    "{}",
    back.body["used"]
  );
  let notes: serde_json::Value = sqlx::query_scalar("SELECT notes FROM agent_runs WHERE id = $1::uuid")
    .bind(&run)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(
    notes[0]
      .as_str()
      .unwrap()
      .ends_with("They wrote: I accepted the cookie banner"),
    "{notes}"
  );
  let again = app.post(&format!("{at}/hand-back"), &cookie, json!({})).await;
  assert_eq!(again.status, StatusCode::CONFLICT);
  let cancelled = app.post(&format!("{at}/cancel"), &cookie, json!({})).await;
  assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
  assert_eq!(cancelled.body["cancelRequested"], true);

  let listed = app.get(&runs, &cookie).await;
  assert_eq!(listed.body["items"].as_array().unwrap().len(), 1);
  assert!(
    listed.body["items"][0].get("transcript").is_none(),
    "the list leaves transcripts out"
  );
  let audit = app
    .get(&format!("/api/v1/orgs/{org}/audit?action=agent_run.*"), &cookie)
    .await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|entry| entry["action"].as_str().unwrap())
    .collect();
  for action in [
    "agent_run.started",
    "agent_run.taken_over",
    "agent_run.handed_back",
    "agent_run.cancelled",
  ] {
    assert!(actions.contains(&action), "{action} in {actions:?}");
  }
}

/// A run's key reaches the MCP server's tools in-process, in its own
/// project alone, holding only its run's scopes.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_run_s_key_reaches_its_project_s_tools_alone(pool: PgPool) {
  use ferricheck_server::agent::inproc::Inproc;
  let app = TestApp::with(pool, |config| config.anthropic_api_key = Some("test-key".to_owned()));
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let other = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Other", "slug": "other" }),
    )
    .await;
  assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
  let incident = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Checkout is down" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  let started = app
    .post(
      &format!(
        "/api/v1/orgs/{org}/projects/web/incidents/{}/agent",
        incident.body["id"].as_str().unwrap()
      ),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.body);
  let run: uuid::Uuid = started.body["id"].as_str().unwrap().parse().unwrap();
  let key = ferricheck_server::agent::key_of(&app.state.db, run)
    .await
    .unwrap()
    .unwrap();
  let inproc = Inproc::new(app.state.routes().unwrap(), key);
  let listed = inproc.tool(&org, "web", "list_incidents", &json!({})).await.unwrap();
  assert!(!listed.is_error, "{}", listed.text);
  assert_eq!(listed.structured.unwrap()["items"][0]["title"], "Checkout is down");
  let elsewhere = inproc.tool(&org, "other", "list_incidents", &json!({})).await.unwrap();
  assert!(
    elsewhere.is_error,
    "another project is out of reach: {}",
    elsewhere.text
  );
  let variable = inproc
    .tool(&org, "web", "set_variable", &json!({ "name": "X", "value": "1" }))
    .await
    .unwrap();
  assert!(variable.is_error, "no scope for values: {}", variable.text);
  // Nothing outside the process can present it.
  let token_hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_keys WHERE id = $1")
    .bind(key)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(token_hash.len(), 32);
  let whoami = app.get("/api/v1/whoami", &format!("fck_agent_{key}")).await;
  assert_eq!(whoami.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_job_finds_its_run_whichever_clock_minted_the_job(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let token = api_key(&app, &cookie, &org, "member").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let batches = format!("/api/v1/orgs/{org}/projects/web/batches");
  let queued = app
    .post(&batches, &token, json!({ "checks": [created.body["id"]] }))
    .await;
  assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
  let batch = queued.body["id"].as_str().unwrap().to_owned();
  // As a job minted by a clock an hour ahead of the one its run is minted by.
  let job: uuid::Uuid =
    sqlx::query_scalar("UPDATE jobs SET id = uuidv7(interval '1 hour') WHERE id = $1::uuid RETURNING id")
      .bind(queued.body["runs"][0]["jobId"].as_str().unwrap())
      .fetch_one(&app.state.db)
      .await
      .unwrap();

  let started = app.start_jobs(&runner, 1).await;
  assert_eq!(started[0].id, job.to_string());
  let reported = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &started[0].token,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80 }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let run: uuid::Uuid = sqlx::query_scalar("SELECT id FROM runs WHERE job_id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(run < job, "the run's id is the older of the two");

  let view = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/jobs/{job}"), &token)
    .await;
  assert_eq!(view.body["runId"], run.to_string(), "{}", view.body);
  let settled = app.get(&format!("{batches}/{batch}"), &token).await;
  assert_eq!(settled.body["status"], "passed", "{}", settled.body);
  assert_eq!(settled.body["runs"][0]["runId"], run.to_string(), "{}", settled.body);
}

async fn api_key(app: &TestApp, cookie: &str, org: &str, role: &str) -> String {
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      cookie,
      json!({ "name": role, "role": role }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  key.body["token"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn idempotency_keys_replay_the_first_answer(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let token = api_key(&app, &cookie, &org, "member").await;
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let batches = format!("/api/v1/orgs/{org}/projects/web/batches");
  let home = json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
                     "intervalSeconds": 300, "locations": [location], "tags": ["smoke"] });
  let post = |path: &str, body: serde_json::Value, key: &str| {
    let (app, token, path, key) = (&app, token.clone(), path.to_owned(), key.to_owned());
    async move {
      app
        .request_with(
          Method::POST,
          &path,
          Some(&token),
          Some(body),
          &[("idempotency-key", &key)],
        )
        .await
    }
  };
  let count = |sql: &'static str| {
    let db = app.state.db.clone();
    async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(&db).await.unwrap() }
  };

  let created = post(&checks, home.clone(), "create-home").await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert!(created.headers.get("idempotent-replayed").is_none());
  // The same request again, its fields in another order and the key quoted
  // as the draft writes it.
  let mut reordered = serde_json::Map::new();
  for (field, value) in home.as_object().unwrap().iter().rev() {
    reordered.insert(field.clone(), value.clone());
  }
  let replayed = post(&checks, serde_json::Value::Object(reordered), "\"create-home\"").await;
  assert_eq!(replayed.status, StatusCode::CREATED);
  assert_eq!(replayed.body, created.body, "the first answer comes back");
  assert_eq!(replayed.headers["idempotent-replayed"], "true");
  assert_eq!(count("SELECT count(*) FROM checks").await, 1, "and nothing ran twice");

  let mut renamed = home.clone();
  renamed["name"] = json!("Home 2");
  let reused = post(&checks, renamed.clone(), "create-home").await;
  assert_eq!(reused.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(reused.body["error"]["code"], "idempotency_key_reused");

  // A failed request leaves its key free for the corrected one.
  let mut broken = home.clone();
  broken["intervalSeconds"] = json!(1);
  let refused = post(&checks, broken, "create-second").await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(refused.body["error"]["code"], "invalid");
  let fixed = post(&checks, renamed, "create-second").await;
  assert_eq!(fixed.status, StatusCode::CREATED, "{}", fixed.body);

  let first = post(&batches, json!({ "tags": ["smoke"] }), "smoke-1").await;
  assert_eq!(first.status, StatusCode::ACCEPTED, "{}", first.body);
  let retried = post(&batches, json!({ "tags": ["smoke"] }), "smoke-1").await;
  assert_eq!(retried.body["id"], first.body["id"]);
  assert_eq!(count("SELECT count(DISTINCT batch_id) FROM jobs").await, 1);

  // Keys belong to the credential: another key's `smoke-1` is its own.
  let other = api_key(&app, &cookie, &org, "member").await;
  let theirs = app
    .request_with(
      Method::POST,
      &batches,
      Some(&other),
      Some(json!({ "tags": ["smoke"] })),
      &[("idempotency-key", "smoke-1")],
    )
    .await;
  assert_eq!(theirs.status, StatusCode::ACCEPTED);
  assert_ne!(theirs.body["id"], first.body["id"]);

  // While the first request runs, a retry is told to wait; a request that
  // died holding the key gives it up once its lease runs out.
  let holder = sqlx::query_scalar::<_, uuid::Uuid>(
    "SELECT principal FROM idempotency_keys WHERE key = 'smoke-1' ORDER BY created_at LIMIT 1",
  )
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  sqlx::query(
    "UPDATE idempotency_keys SET status = NULL, locked_until = now() + interval '1 minute'
     WHERE key = 'smoke-1' AND principal = $1",
  )
  .bind(holder)
  .execute(&app.state.db)
  .await
  .unwrap();
  let busy = post(&batches, json!({ "tags": ["smoke"] }), "smoke-1").await;
  assert_eq!(busy.status, StatusCode::CONFLICT);
  assert_eq!(busy.body["error"]["code"], "idempotency_key_in_flight");
  sqlx::query("UPDATE idempotency_keys SET locked_until = now() - interval '1 second' WHERE key = 'smoke-1'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let taken_over = post(&batches, json!({ "tags": ["smoke"] }), "smoke-1").await;
  assert_eq!(taken_over.status, StatusCode::ACCEPTED);
  assert!(taken_over.headers.get("idempotent-replayed").is_none());

  // After 24 hours a key is free again, and maintenance clears it.
  sqlx::query("UPDATE idempotency_keys SET expires_at = now() - interval '1 second' WHERE key = 'create-home'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let mut third = home.clone();
  third["name"] = json!("Home 3");
  assert_eq!(post(&checks, third, "create-home").await.status, StatusCode::CREATED);
  sqlx::query("UPDATE idempotency_keys SET expires_at = now() - interval '1 second'")
    .execute(&app.state.db)
    .await
    .unwrap();
  assert!(ferricheck_server::api::idempotency::sweep(&app.state).await.unwrap() >= 4);
  assert_eq!(count("SELECT count(*) FROM idempotency_keys").await, 0);

  let run = format!("{checks}/{}/run", created.body["id"].as_str().unwrap());
  let queued = post(&run, json!({}), "run-1").await;
  assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
  assert_eq!(post(&run, json!({}), "run-1").await.body, queued.body);
  let unkeyed = app.post(&run, &token, json!({})).await;
  assert_ne!(unkeyed.body, queued.body, "a request without a key always runs");

  let long = "k".repeat(256);
  assert_eq!(post(&run, json!({}), &long).await.status, StatusCode::BAD_REQUEST);
  // Routes outside the list ignore the header.
  let muted = app
    .request_with(
      Method::POST,
      &format!("{checks}/{}/mute", created.body["id"].as_str().unwrap()),
      Some(&token),
      Some(json!({ "until": null })),
      &[("idempotency-key", &long)],
    )
    .await;
  assert_eq!(muted.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keys_confirm_deletes_and_wide_pauses(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  // Eleven checks, past Free's ten.
  sqlx::query("UPDATE organizations SET assigned_plan = 'pro' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let (location, _) = app.location(&cookie, &org).await;
  let token = api_key(&app, &cookie, &org, "member").await;
  let deploy_path = format!("/api/v1/orgs/{org}/projects/web/deploy");
  let declared = |key: &str| {
    json!({ "key": key, "name": key, "kind": "http", "config": { "url": "https://example.com" },
            "intervalSeconds": 300, "locations": ["office"] })
  };
  let first = app
    .post(
      &deploy_path,
      &token,
      json!({ "checks": [declared("home"), declared("api")] }),
    )
    .await;
  assert_eq!(first.status, StatusCode::OK, "creating needs no confirmation");

  let shrink = json!({ "checks": [declared("home")] });
  let held = app.post(&deploy_path, &token, shrink.clone()).await;
  assert_eq!(held.status, StatusCode::PRECONDITION_REQUIRED, "{}", held.body);
  let error = &held.body["error"];
  assert_eq!(error["code"], "confirmation_required");
  assert_eq!(error["confirmation"]["plan"]["deleted"], json!(["api"]));
  assert!(error["message"].as_str().unwrap().contains("api"), "{error}");
  let checks = app
    .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &cookie)
    .await;
  assert_eq!(checks.body["items"].as_array().unwrap().len(), 2, "nothing was deleted");
  let confirmation = error["confirmation"]["token"].as_str().unwrap().to_owned();

  // The token is for this key and this plan only.
  let other = api_key(&app, &cookie, &org, "member").await;
  let mut confirmed = shrink.clone();
  confirmed["confirmation"] = json!(confirmation);
  let borrowed = app.post(&deploy_path, &other, confirmed.clone()).await;
  assert_eq!(borrowed.status, StatusCode::PRECONDITION_REQUIRED);
  let mut different = json!({ "checks": [declared("api")], "confirmation": confirmation });
  let elsewhere = app.post(&deploy_path, &token, different.clone()).await;
  assert_eq!(elsewhere.status, StatusCode::PRECONDITION_REQUIRED);
  assert!(
    elsewhere.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("different plan")
  );
  let applied = app.post(&deploy_path, &token, confirmed).await;
  assert_eq!(applied.status, StatusCode::OK, "{}", applied.body);
  assert_eq!(applied.body["deleted"], json!(["api"]));
  different["confirmation"] = json!("fcc_forged");
  assert_eq!(
    app.post(&deploy_path, &token, different).await.status,
    StatusCode::PRECONDITION_REQUIRED
  );

  // Bulk: a few pauses go through, more than ten and any delete wait for a
  // confirmation; the web app's own requests are never held.
  let mut ids = Vec::new();
  for n in 0..11 {
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": format!("Check {n:02}"), "kind": "http",
                "config": { "url": "https://example.com" }, "intervalSeconds": 300, "locations": [location] }),
      )
      .await;
    ids.push(created.body["id"].as_str().unwrap().to_owned());
  }
  let bulk = format!("/api/v1/orgs/{org}/projects/web/checks/bulk");
  let few = app
    .post(&bulk, &token, json!({ "ids": &ids[..3], "action": "pause" }))
    .await;
  assert_eq!(few.status, StatusCode::OK, "{}", few.body);
  let many = app.post(&bulk, &token, json!({ "ids": ids, "action": "resume" })).await;
  assert_eq!(many.status, StatusCode::OK, "resuming is never held");
  let wide = app.post(&bulk, &token, json!({ "ids": ids, "action": "pause" })).await;
  assert_eq!(wide.status, StatusCode::PRECONDITION_REQUIRED, "{}", wide.body);
  assert_eq!(
    wide.body["error"]["confirmation"]["plan"]["checks"]
      .as_array()
      .unwrap()
      .len(),
    11
  );
  let token_for_pause = wide.body["error"]["confirmation"]["token"].as_str().unwrap();
  let paused = app
    .post(
      &bulk,
      &token,
      json!({ "ids": ids, "action": "pause", "confirmation": token_for_pause }),
    )
    .await;
  assert_eq!(paused.body["checks"].as_array().unwrap().len(), 11);

  let delete = app
    .post(&bulk, &token, json!({ "ids": &ids[..1], "action": "delete" }))
    .await;
  assert_eq!(delete.status, StatusCode::PRECONDITION_REQUIRED);
  assert_eq!(
    delete.body["error"]["confirmation"]["plan"]["checks"][0]["name"],
    "Check 00"
  );
  let by_person = app
    .post(&bulk, &cookie, json!({ "ids": &ids[..1], "action": "delete" }))
    .await;
  assert_eq!(by_person.status, StatusCode::OK, "the web app confirms in its dialog");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn waits_answer_when_work_settles(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let token = api_key(&app, &cookie, &org, "member").await;
  let trial = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      &token,
      json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": location }),
    )
    .await;
  let job = trial.body["id"].as_str().unwrap().to_owned();
  let path = format!("/api/v1/orgs/{org}/projects/web/jobs/{job}");

  let started = std::time::Instant::now();
  let at_once = app.get(&path, &token).await;
  assert_eq!(at_once.body["status"], "queued");
  let timed_out = app.get(&format!("{path}?waitSeconds=1"), &token).await;
  assert_eq!(
    timed_out.body["status"], "queued",
    "a wait that runs out answers as things are"
  );
  assert!(started.elapsed() >= std::time::Duration::from_secs(1));

  let reporter = {
    let (router, runner, job) = (app.router.clone(), runner.clone(), job.clone());
    tokio::spawn(async move {
      tokio::time::sleep(std::time::Duration::from_millis(300)).await;
      runner_reports(&router, &runner, &job, "passed", false).await;
    })
  };
  let started = std::time::Instant::now();
  let done = app.get(&format!("{path}?waitSeconds=20"), &token).await;
  reporter.await.unwrap();
  assert_eq!(done.body["status"], "done", "{}", done.body);
  assert!(
    started.elapsed() < std::time::Duration::from_secs(4),
    "{:?}",
    started.elapsed()
  );

  app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location], "tags": ["smoke"] }),
    )
    .await;
  let batch = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/batches"),
      &token,
      json!({ "tags": ["smoke"] }),
    )
    .await;
  let batch_job = batch.body["runs"][0]["jobId"].as_str().unwrap().to_owned();
  let reporter = {
    let (router, runner) = (app.router.clone(), runner.clone());
    tokio::spawn(async move {
      tokio::time::sleep(std::time::Duration::from_millis(300)).await;
      runner_reports(&router, &runner, &batch_job, "passed", false).await;
    })
  };
  let started = std::time::Instant::now();
  let settled = app
    .get(
      &format!(
        "/api/v1/orgs/{org}/projects/web/batches/{}?waitSeconds=20",
        batch.body["id"].as_str().unwrap()
      ),
      &token,
    )
    .await;
  reporter.await.unwrap();
  assert_eq!(settled.body["status"], "passed", "{}", settled.body);
  assert!(
    started.elapsed() < std::time::Duration::from_secs(4),
    "{:?}",
    started.elapsed()
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recordings_are_checked_scoped_limited_and_audited(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  // A recording is refused unless a runner there could start it, so one
  // says it has browsers free; it never takes the work.
  let advertised = app
    .post(
      "/runner/v1/heartbeat",
      &runner,
      json!({ "protocol": 5, "running": [], "waitMs": 0, "version": "test", "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 8, "free": 8 } } } }),
    )
    .await;
  assert_eq!(advertised.status, StatusCode::OK, "{}", advertised.body);
  let base = format!("/api/v1/orgs/{org}/projects/web/sessions");
  let input = |extra: serde_json::Value| {
    let mut body = json!({ "locationId": location, "url": "https://shop.example.com/", "recorder": true });
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    body
  };

  for (extra, field) in [
    (json!({ "url": "ftp://shop.example.com/" }), "url"),
    (json!({ "url": "not a url" }), "url"),
    (json!({ "device": "iPhone 99" }), "device"),
    (json!({ "viewport": { "width": 10, "height": 600 } }), "viewport"),
  ] {
    let refused = app.post(&base, &cookie, input(extra.clone())).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{extra}: {}",
      refused.body
    );
    assert_eq!(refused.body["error"]["field"], field, "{}", refused.body);
  }

  let created = app.post(&base, &cookie, input(json!({ "device": "Pixel 7" }))).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["status"], "queued");
  assert_eq!(created.body["maxSeconds"], 900);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let job: (String, Option<uuid::Uuid>) =
    sqlx::query_as("SELECT kind, browser_session_id FROM jobs WHERE browser_session_id = $1::uuid")
      .bind(&id)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(job.0, "session", "a recording is a session with the recorder on");

  // A key that only reads sees recordings and can neither start one nor
  // open one's socket, which drives its browser.
  let reader = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "reader", "scopes": ["checks:read"] }),
    )
    .await;
  let reader = reader.body["token"].as_str().unwrap().to_owned();
  let listed = app.get(&format!("{base}?recorder=true"), &reader).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(listed.body["items"][0]["id"], id.as_str());
  for (method, path) in [
    (Method::POST, base.clone()),
    (Method::GET, format!("{base}/{id}/socket")),
    (Method::POST, format!("{base}/{id}/end")),
  ] {
    let response = app
      .request(method.clone(), &path, Some(&reader), Some(input(json!({}))))
      .await;
    assert_eq!(
      response.status,
      StatusCode::FORBIDDEN,
      "{method} {path}: {}",
      response.body
    );
    assert_eq!(response.body["error"]["code"], "insufficient_scope");
  }

  // Limited to another project, a key does not see it at all.
  let other = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Other" }),
    )
    .await;
  let elsewhere = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "elsewhere", "role": "guest", "scopes": ["checks:write", "sessions:run"],
              "projects": [{ "projectId": other.body["id"], "role": "member" }] }),
    )
    .await;
  let elsewhere = elsewhere.body["token"].as_str().unwrap().to_owned();
  assert_eq!(
    app.get(&format!("{base}/{id}"), &elsewhere).await.status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    app.post(&base, &elsewhere, input(json!({}))).await.status,
    StatusCode::NOT_FOUND
  );

  // As many as the Free plan allows may be open at once; one more is
  // refused, not queued.
  for _ in 1..ferricheck_server::plans::Plan::Free.limits().max_sessions {
    assert_eq!(
      app.post(&base, &cookie, input(json!({}))).await.status,
      StatusCode::CREATED
    );
  }
  let over = app.post(&base, &cookie, input(json!({}))).await;
  assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS, "{}", over.body);
  assert_eq!(over.body["error"]["code"], "quota_exceeded");

  // Stopping one no runner has started cancels it.
  let stopped = app.post(&format!("{base}/{id}/end"), &cookie, json!({})).await;
  assert_eq!(stopped.status, StatusCode::OK, "{}", stopped.body);
  assert_eq!(stopped.body["status"], "cancelled");
  assert_eq!(stopped.body["endedReason"], "cancelled");
  let again = app
    .post(&format!("{base}/{id}/end"), &cookie, json!({ "discard": true }))
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
  let job: (String,) = sqlx::query_as("SELECT status FROM jobs WHERE browser_session_id = $1::uuid")
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(job.0, "cancelled", "a cancelled recording's job is called off");

  // One no runner takes ends with the reason.
  let waiting = app.post(&base, &cookie, input(json!({}))).await;
  let waiting = waiting.body["id"].as_str().unwrap().to_owned();
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '3 minutes' WHERE browser_session_id = $1::uuid")
    .bind(&waiting)
    .execute(&pool)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::reap(&app.state).await.unwrap();
  let unclaimed = app.get(&format!("{base}/{waiting}"), &cookie).await;
  assert_eq!(unclaimed.body["status"], "no_runner", "{}", unclaimed.body);
  assert_eq!(unclaimed.body["endedReason"], "no_runner");
  assert!(unclaimed.body["error"].as_str().unwrap().contains("No runner"));

  let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|entry| entry["action"].as_str())
    .collect();
  for action in ["recording.created", "recording.cancelled"] {
    assert!(actions.contains(&action), "{action} not audited: {actions:?}");
  }
}

/// A project's storage states and HAR archives: checked for their shape,
/// sealed at rest, shown only by what they hold, named by checks only when
/// the project has them, and kept while a check names them.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_files_are_sealed_summarized_and_held_by_their_checks(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let files = format!("/api/v1/orgs/{org}/projects/web/browser-files");
  let state = json!({ "cookies": [{ "name": "session", "value": "s3cret-session-cookie", "domain": ".shop.example.com", "path": "/" }],
                      "origins": [] })
  .to_string();
  let create = |kind: &str, name: &str, content: &str| {
    app.post(
      &files,
      &cookie,
      json!({ "kind": kind, "name": name, "content": content }),
    )
  };

  let not_json = create("storage_state", "signed-in", "cookies=1").await;
  assert_eq!(not_json.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(not_json.body["error"]["field"], "content");
  let not_a_har = create("har", "shop.har", &state).await;
  assert_eq!(not_a_har.body["error"]["field"], "content", "{}", not_a_har.body);
  let bad_name = create("storage_state", "signed in", &state).await;
  assert_eq!(bad_name.body["error"]["field"], "name");

  let created = create("storage_state", "signed-in", &state).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["summary"]["cookies"], 1);
  assert_eq!(created.body["summary"]["hosts"], json!(["shop.example.com"]));
  assert_eq!(created.body["usedBy"], json!([]));
  assert!(!created.body.to_string().contains("s3cret-session-cookie"));
  let again = create("storage_state", "signed-in", &state).await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM browser_files")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(
    !String::from_utf8_lossy(&sealed).contains("s3cret-session-cookie"),
    "sealed at rest"
  );

  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let check = |context: serde_json::Value| {
    app.post(
      &checks,
      &cookie,
      json!({ "name": "Account", "kind": "browser", "intervalSeconds": 900,
              "locations": [location], "config": { "script": "test('x', async () => {})", "context": context } }),
    )
  };
  let unknown = check(json!({ "storageState": "signed-out" })).await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(unknown.body["error"]["field"], "config.context.storageState");
  assert!(
    unknown.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("no storage state named signed-out"),
    "{}",
    unknown.body
  );
  let archive = check(json!({ "har": { "archive": "shop.har" } })).await;
  assert_eq!(archive.body["error"]["field"], "config.context.har.archive");
  let firefox_motion = app
    .post(
      &checks,
      &cookie,
      json!({ "name": "ReducedMotion", "kind": "browser", "intervalSeconds": 900, "locations": [location],
              "config": { "script": "x", "browsers": ["chromium", "firefox"], "context": { "reducedMotion": "reduce" } } }),
    )
    .await;
  assert_eq!(firefox_motion.body["error"]["field"], "config.context.reducedMotion");
  let tunnel = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/tunnels"),
      &cookie,
      json!({ "name": "office", "allowlist": ["*.internal.example.com:443"] }),
    )
    .await;
  assert_eq!(tunnel.status, StatusCode::CREATED, "{}", tunnel.body);
  let proxied = app
    .post(
      &checks,
      &cookie,
      json!({ "name": "Proxied", "kind": "browser", "intervalSeconds": 900, "locations": [location],
              "tunnelId": tunnel.body["tunnel"]["id"],
              "config": { "script": "x", "context": { "proxy": { "server": "http://proxy.example.com:3128" } } } }),
    )
    .await;
  assert_eq!(
    proxied.body["error"]["field"], "config.context.proxy",
    "{}",
    proxied.body
  );

  let named = check(json!({ "storageState": "signed-in", "permissions": ["notifications"], "offline": false })).await;
  assert_eq!(named.status, StatusCode::CREATED, "{}", named.body);
  let listed = app.get(&files, &cookie).await;
  assert_eq!(listed.body["items"][0]["usedBy"][0]["name"], "Account");
  assert!(!listed.body.to_string().contains("s3cret-session-cookie"));

  let id = created.body["id"].as_str().unwrap();
  let replaced = app
    .request(
      Method::PUT,
      &format!("{files}/{id}"),
      Some(&cookie),
      Some(json!({ "content": json!({ "cookies": [], "origins": [{ "origin": "https://app.example.com", "localStorage": [] }] }).to_string() })),
    )
    .await;
  assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
  assert_eq!(replaced.body["summary"]["origins"], 1);
  assert_eq!(replaced.body["summary"]["cookies"], 0);

  let held = app
    .request(Method::DELETE, &format!("{files}/{id}"), Some(&cookie), None)
    .await;
  assert_eq!(held.status, StatusCode::CONFLICT);
  assert!(
    held.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("Account still uses it"),
    "{}",
    held.body
  );
  let check_id = named.body["id"].as_str().unwrap();
  app
    .request(Method::DELETE, &format!("{checks}/{check_id}"), Some(&cookie), None)
    .await;
  let gone = app
    .request(Method::DELETE, &format!("{files}/{id}"), Some(&cookie), None)
    .await;
  assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);

  let viewer = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "read only", "role": "viewer" }),
    )
    .await;
  let token = viewer.body["token"].as_str().unwrap();
  assert_eq!(app.get(&files, token).await.status, StatusCode::OK);
  let refused = app
    .post(
      &files,
      token,
      json!({ "kind": "storage_state", "name": "mine", "content": state }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);

  let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|entry| entry["action"].as_str())
    .collect();
  for action in ["browser_file.created", "browser_file.updated", "browser_file.deleted"] {
    assert!(actions.contains(&action), "{action} not audited: {actions:?}");
  }
}

/// The editor gets the check API and, for a plain script, the page and the
/// rest of a test's fixtures as globals, from the runners' ferridriver.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_editor_knows_the_globals_of_each_script_style(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, _) = app.signup("salama@example.com", "Acme").await;
  let types = app.get("/api/v1/editor/types", &cookie).await;
  assert_eq!(types.status, StatusCode::OK, "{}", types.body);
  let paths: Vec<&str> = types.body["files"]
    .as_array()
    .unwrap()
    .iter()
    .map(|file| file["path"].as_str().unwrap())
    .collect();
  let check_api = "node_modules/@ferricheck/check/index.d.ts";
  let script = "node_modules/@ferridriver/test/script.d.ts";
  assert!(paths.contains(&check_api) && paths.contains(&script), "{paths:?}");
  assert_eq!(types.body["globals"]["test"], json!([check_api]));
  assert_eq!(types.body["globals"]["script"], json!([script, check_api]));
  let api = types.body["files"]
    .as_array()
    .unwrap()
    .iter()
    .find(|file| file["path"] == check_api)
    .unwrap();
  assert!(
    api["content"]
      .as_str()
      .unwrap()
      .contains("declare const check: FerricheckCheck;")
  );
}

/// A value another record already holds is refused naming the field the
/// request sent it in, so a form shows the refusal under that field.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn refusals_name_the_field_at_fault(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let refused = |response: &common::Response, status: StatusCode, field: &str| {
    assert_eq!(response.status, status, "{}", response.body);
    assert_eq!(response.body["error"]["field"], field, "{}", response.body);
  };
  let twice = |path: String, body: serde_json::Value| {
    let app = &app;
    let cookie = &cookie;
    async move {
      let first = app.post(&path, cookie, body.clone()).await;
      assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
      app.post(&path, cookie, body).await
    }
  };

  let email = app
    .request(
      Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "x", "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  refused(&email, StatusCode::CONFLICT, "email");
  let org_slug = app
    .post("/api/v1/orgs", &cookie, json!({ "name": "Other", "slug": org }))
    .await;
  refused(&org_slug, StatusCode::CONFLICT, "slug");

  // Projects and status pages take their slug from the name or title the
  // dialog sends, so that is the field at fault.
  let projects = format!("{base}/projects");
  refused(
    &twice(projects.clone(), json!({ "name": "Storefront" })).await,
    StatusCode::CONFLICT,
    "name",
  );
  refused(
    &app
      .post(&projects, &cookie, json!({ "name": "Another", "slug": "storefront" }))
      .await,
    StatusCode::CONFLICT,
    "slug",
  );
  refused(
    &app.post(&projects, &cookie, json!({ "name": "!!" })).await,
    StatusCode::UNPROCESSABLE_ENTITY,
    "name",
  );
  let pages = format!("{base}/status-pages");
  let page = twice(pages.clone(), json!({ "title": "Acme status" })).await;
  refused(&page, StatusCode::CONFLICT, "title");
  assert!(
    page.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("/status/acme-status"),
    "{}",
    page.body
  );
  refused(
    &app.post(&pages, &cookie, json!({ "title": "!" })).await,
    StatusCode::UNPROCESSABLE_ENTITY,
    "title",
  );
  let other = app.post(&pages, &cookie, json!({ "title": "Other status" })).await;
  assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
  let moved = app
    .request(
      Method::PATCH,
      &format!("{pages}/{}", other.body["id"].as_str().unwrap()),
      Some(&cookie),
      Some(json!({ "slug": "acme-status" })),
    )
    .await;
  refused(&moved, StatusCode::CONFLICT, "slug");

  let secrets = format!("{base}/variables");
  refused(
    &twice(
      secrets.clone(),
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "one" }),
    )
    .await,
    StatusCode::CONFLICT,
    "name",
  );
  let large = "x".repeat(16 * 1024 + 1);
  refused(
    &app
      .post(
        &secrets,
        &cookie,
        json!({ "kind": "secret", "name": "LARGE", "value": large }),
      )
      .await,
    StatusCode::UNPROCESSABLE_ENTITY,
    "value",
  );
  let listed = app.get(&secrets, &cookie).await;
  let secret = listed.body["items"][0]["id"].as_str().unwrap().to_owned();
  let replaced = app
    .request(
      Method::PATCH,
      &format!("{secrets}/{secret}"),
      Some(&cookie),
      Some(json!({ "value": large })),
    )
    .await;
  refused(&replaced, StatusCode::UNPROCESSABLE_ENTITY, "value");

  let variables = format!("{base}/variables");
  refused(
    &twice(
      variables.clone(),
      json!({ "kind": "plain", "name": "BASE_URL", "value": "https://example.com" }),
    )
    .await,
    StatusCode::CONFLICT,
    "name",
  );
  refused(
    &app
      .post(
        &variables,
        &cookie,
        json!({ "kind": "plain", "name": "API_TOKEN", "value": "plain" }),
      )
      .await,
    StatusCode::CONFLICT,
    "name",
  );

  let environments = format!("{base}/projects/web/environments");
  refused(
    &twice(environments.clone(), json!({ "name": "staging" })).await,
    StatusCode::CONFLICT,
    "name",
  );
  let production = app.post(&environments, &cookie, json!({ "name": "production" })).await;
  assert_eq!(production.status, StatusCode::CREATED, "{}", production.body);
  let renamed = app
    .request(
      Method::PATCH,
      &format!("{environments}/{}", production.body["id"].as_str().unwrap()),
      Some(&cookie),
      Some(json!({ "name": "staging" })),
    )
    .await;
  refused(&renamed, StatusCode::CONFLICT, "name");

  refused(
    &twice(
      format!("{base}/projects/web/browser-files"),
      json!({ "kind": "storage_state", "name": "signed-in",
              "content": r#"{"cookies":[],"origins":[]}"# }),
    )
    .await,
    StatusCode::CONFLICT,
    "name",
  );
  refused(
    &twice(format!("{base}/domains"), json!({ "domain": "example.com" })).await,
    StatusCode::CONFLICT,
    "domain",
  );
  refused(
    &twice(
      format!("{base}/group-roles"),
      json!({ "groupName": "platform", "role": "admin" }),
    )
    .await,
    StatusCode::CONFLICT,
    "groupName",
  );
  refused(
    &twice(format!("{base}/locations"), json!({ "name": "Office network" })).await,
    StatusCode::UNPROCESSABLE_ENTITY,
    "slug",
  );
}

/// An invitation link says what it is before anyone signs in, and nothing
/// a token for no invitation could learn from.
/// An invitation, its email and the email's place in the outbox all last
/// as long as the operator sets, and an expired one says so.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_invitation_lasts_as_long_as_the_operator_sets(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.invitation_seconds = 2);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let invite = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "brief@example.com", "role": "member" }),
    )
    .await;
  assert_eq!(invite.status, StatusCode::CREATED, "{}", invite.body);
  let (lifetime, mail_lifetime): (f64, f64) = sqlx::query_as(
    "SELECT extract(epoch FROM i.expires_at - i.created_at)::float8,
            extract(epoch FROM m.expires_at - m.created_at)::float8
     FROM invitations i, mail_outbox m
     WHERE i.email = 'brief@example.com' AND m.kind = 'invitation' AND m.recipient = 'brief@example.com'",
  )
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert!((lifetime - 2.0).abs() < 0.5, "{lifetime}");
  assert!((mail_lifetime - 2.0).abs() < 0.5, "{mail_lifetime}");

  sqlx::query("UPDATE invitations SET token_hash = $1 WHERE email = 'brief@example.com'")
    .bind(ferricheck_server::crypto::hash_token("fci_brief"))
    .execute(&app.state.db)
    .await
    .unwrap();
  let path = "/api/v1/invitations/lookup?token=fci_brief";
  assert_eq!(
    app.request(Method::GET, path, None, None).await.body["state"],
    "pending"
  );
  let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
  loop {
    let state = app.request(Method::GET, path, None, None).await.body["state"].clone();
    if state == "expired" {
      break;
    }
    assert_eq!(state, "pending");
    assert!(
      tokio::time::Instant::now() < deadline,
      "still pending long after it expired"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_invitation_is_looked_up_by_its_token(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("owner@example.com", "Acme").await;
  let mut tokens = Vec::new();
  for email in [
    "dev@example.com",
    "late@example.com",
    "joined@example.com",
    "gone@example.com",
  ] {
    let invite = app
      .post(
        &format!("/api/v1/orgs/{org}/invitations"),
        &owner,
        json!({ "email": email, "role": "member" }),
      )
      .await;
    assert_eq!(invite.status, StatusCode::CREATED, "{}", invite.body);
    // The token only travels in the email, so give each a known one.
    let token = format!("fci_{}", email.split('@').next().unwrap());
    sqlx::query("UPDATE invitations SET token_hash = $1 WHERE email = $2")
      .bind(ferricheck_server::crypto::hash_token(&token))
      .bind(email)
      .execute(&app.state.db)
      .await
      .unwrap();
    tokens.push((token, invite.body["id"].as_str().unwrap().to_owned()));
  }
  let look_up = |token: &str| {
    let path = format!("/api/v1/invitations/lookup?token={token}");
    let app = &app;
    async move { app.request(Method::GET, &path, None, None).await }
  };

  let valid = look_up("fci_dev").await;
  assert_eq!(valid.status, StatusCode::OK, "{}", valid.body);
  assert_eq!(valid.body["organization"], "Acme");
  assert_eq!(valid.body["inviter"], "Salama");
  assert_eq!(valid.body["role"], "member");
  assert_eq!(valid.body["state"], "pending");
  assert!(valid.body["expiresAt"].is_string());
  // The address it was sent to, which whoever holds the link received it
  // at, so the sign-up it leads to need not ask for it again; and the
  // projects it carries by name and slug. Still no ids.
  assert_eq!(valid.body["email"], "dev@example.com");
  assert_eq!(valid.body["projects"], json!([]));
  let keys: Vec<&String> = valid.body.as_object().unwrap().keys().collect();
  assert_eq!(
    keys,
    [
      "email",
      "expiresAt",
      "inviter",
      "organization",
      "projects",
      "role",
      "state"
    ],
    "no ids"
  );

  sqlx::query("UPDATE invitations SET expires_at = now() - interval '1 minute' WHERE email = 'late@example.com'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let web = app.project(&owner, &org).await;
  let with_project = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "web@example.com", "role": "guest", "projects": [{ "projectId": web, "role": "member" }] }),
    )
    .await;
  assert_eq!(with_project.status, StatusCode::CREATED, "{}", with_project.body);
  sqlx::query("UPDATE invitations SET token_hash = $1 WHERE email = 'web@example.com'")
    .bind(ferricheck_server::crypto::hash_token("fci_web"))
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    look_up("fci_web").await.body["projects"],
    json!([{ "slug": "web", "name": "Web" }])
  );

  let expired = look_up("fci_late").await;
  assert_eq!(expired.status, StatusCode::OK, "{}", expired.body);
  assert_eq!(expired.body["state"], "expired");

  let (joiner, _) = app.signup("joined@example.com", "Elsewhere").await;
  let accepted = app
    .post("/api/v1/invitations/accept", &joiner, json!({ "token": "fci_joined" }))
    .await;
  assert_eq!(accepted.status, StatusCode::OK, "{}", accepted.body);
  assert_eq!(look_up("fci_joined").await.body["state"], "accepted");

  let revoked = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/invitations/{}", tokens[3].1),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  for unknown in ["fci_gone", "fci_nobody", ""] {
    let answer = look_up(unknown).await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND, "{unknown}: {}", answer.body);
    assert_eq!(answer.body["error"]["message"], "invitation not found");
  }

  let deleted = app
    .request(Method::DELETE, &format!("/api/v1/orgs/{org}"), Some(&owner), None)
    .await;
  assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  assert_eq!(
    look_up("fci_dev").await.status,
    StatusCode::NOT_FOUND,
    "a deleted organization's invitations name nothing"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn invitation_lookups_are_rate_limited(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.auth_attempts = 3);
  for _ in 0..3 {
    let answer = app
      .request(Method::GET, "/api/v1/invitations/lookup?token=fci_guess", None, None)
      .await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
  }
  let refused = app
    .request(Method::GET, "/api/v1/invitations/lookup?token=fci_guess", None, None)
    .await;
  assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);
}

/// An agent drives a session over MCP: it reads it, mints a fresh connect
/// URL, extends it within the plan, and asks for a person, waiting until
/// one presses Done on the session's page.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_drive_sessions_and_ask_for_a_person_over_mcp(pool: PgPool) {
  let app = TestApp::new(pool);
  ferricheck_server::engine::spawn_hub(&app.state);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let advertised = app
    .post(
      "/runner/v1/heartbeat",
      &runner,
      json!({ "protocol": 5, "running": [], "waitMs": 0, "version": "test", "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } } } }),
    )
    .await;
  assert_eq!(advertised.status, StatusCode::OK, "{}", advertised.body);
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "scopes": ["sessions:run"] }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap().to_owned();
  let session = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/sessions"),
      &token,
      json!({ "locationId": location, "kind": "mcp", "labels": { "task": "checkout" }, "maxSeconds": 600 }),
    )
    .await;
  assert_eq!(session.status, StatusCode::CREATED, "{}", session.body);
  let id = session.body["id"].as_str().unwrap().to_owned();
  let (_, listed) = mcp_on(
    &app.router,
    &token,
    None,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  let tools = listed["result"]["tools"].as_array().unwrap().clone();
  let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
  for tool in ["get_session", "connect_session", "extend_session", "request_human"] {
    assert!(
      names.contains(&tool),
      "{tool} is offered to a key that runs sessions: {names:?}"
    );
  }
  let agent = Agent::open(&app, &token, &tools).await;
  let read = agent
    .call("get_session", json!({ "project": "web", "id": id }))
    .await
    .unwrap();
  assert_eq!(read["labels"]["task"], "checkout", "{read}");
  let url = agent
    .call(
      "connect_session",
      json!({ "project": "web", "id": id, "ttl_seconds": 60 }),
    )
    .await
    .unwrap();
  assert!(url["url"].as_str().unwrap().contains("/mcp?token=fcb_"), "{url}");
  let extended = agent
    .call("extend_session", json!({ "project": "web", "id": id, "seconds": 120 }))
    .await
    .unwrap();
  assert_eq!(
    extended["maxSeconds"].as_i64().unwrap(),
    session.body["maxSeconds"].as_i64().unwrap() + 120
  );
  let refused = agent
    .call(
      "extend_session",
      json!({ "project": "web", "id": id, "seconds": 86_400 }),
    )
    .await
    .unwrap_err();
  assert!(refused.contains("more"), "{refused}");

  let press = async {
    let request = loop {
      let shown = app
        .get(&format!("/api/v1/orgs/{org}/projects/web/sessions/{id}"), &cookie)
        .await;
      if let Some(request) = shown.body["humanRequest"]["id"].as_str() {
        break request.to_owned();
      }
      tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let done = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/human/{request}/answer"),
        &cookie,
        json!({ "answer": "done" }),
      )
      .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
  };
  let (answered, ()) = tokio::join!(
    agent.call(
      "request_human",
      json!({ "project": "web", "id": id, "instructions": "Solve the CAPTCHA, then press Done",
              "timeout_seconds": 30 }),
    ),
    press,
  );
  let answered = answered.unwrap();
  assert_eq!(answered["answer"], "done", "{answered}");
  assert_eq!(answered["answeredBy"], "Salama");
  assert!(
    answered["liveUrl"]
      .as_str()
      .unwrap()
      .ends_with(&format!("/sessions/{id}"))
  );
}

/// An organization lives at `/{slug}`, so a slug naming one of the web
/// app's own pages would put its home under that page.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn organizations_cannot_take_a_page_of_the_web_app(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;

  let derived = app.post("/api/v1/orgs", &cookie, json!({ "name": "Docs" })).await;
  assert_eq!(derived.status, StatusCode::CREATED, "{}", derived.body);
  assert_eq!(derived.body["slug"], "docs-2", "a name reading as a page steps aside");

  for slug in ["device", "login", "docs"] {
    let named = app
      .post("/api/v1/orgs", &cookie, json!({ "name": "Other", "slug": slug }))
      .await;
    assert_eq!(named.status, StatusCode::UNPROCESSABLE_ENTITY, "{slug}: {}", named.body);
    assert_eq!(named.body["error"]["field"], "slug", "{}", named.body);
  }

  let renamed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}"),
      Some(&cookie),
      Some(json!({ "slug": "account" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", renamed.body);
  assert_eq!(renamed.body["error"]["field"], "slug", "{}", renamed.body);

  let written = sqlx::query("UPDATE organizations SET slug = 'onboarding' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await;
  assert!(
    written.is_err(),
    "the schema refuses a reserved slug written past the API"
  );
}

/// The public site's paths were reserved after organizations could already
/// hold them: one that does keeps its name under a slug moved aside, and the
/// schema refuses the paths from then on.
#[sqlx::test(migrations = false)]
async fn an_organization_named_after_a_site_page_moves_aside(pool: PgPool) {
  ferricheck_server::MIGRATOR.run_to(118, &pool).await.unwrap();
  for slug in ["pricing", "product", "self-hosting", "site", "acme"] {
    sqlx::query("INSERT INTO organizations (slug, name) VALUES ($1, 'Acme')")
      .bind(slug)
      .execute(&pool)
      .await
      .unwrap();
  }

  ferricheck_server::MIGRATOR.run(&pool).await.unwrap();

  let slugs: Vec<(String, String)> = sqlx::query_as("SELECT slug, name FROM organizations ORDER BY slug")
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(slugs.len(), 5);
  assert!(slugs.iter().all(|(_, name)| name == "Acme"), "{slugs:?}");
  assert_eq!(slugs[0].0, "acme", "an unreserved slug stays");
  for ((slug, _), page) in slugs[1..].iter().zip(["pricing", "product", "self-hosting", "site"]) {
    let suffix = slug
      .strip_prefix(&format!("{page}-"))
      .unwrap_or_else(|| panic!("{slug}"));
    assert_eq!(suffix.len(), 8, "{slug}");
  }

  let written = sqlx::query("UPDATE organizations SET slug = 'pricing' WHERE slug = 'acme'")
    .execute(&pool)
    .await;
  assert!(written.is_err(), "the schema refuses a site path");
}

/// Signing up makes an account and nothing else; onboarding then makes the
/// organization and its first project in one request, and a refused
/// project leaves no organization behind.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn onboarding_makes_the_organization_and_its_first_project_together(pool: PgPool) {
  let app = TestApp::new(pool);
  let signup = app
    .request(
      Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(signup.status, StatusCode::CREATED, "{}", signup.body);
  assert_eq!(signup.body["organizations"], json!([]), "an account alone");
  let cookie = signup.set_cookie.unwrap();

  let refused = app
    .post(
      "/api/v1/orgs",
      &cookie,
      json!({ "name": "Acme", "project": { "name": "Settings" } }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "project.slug", "{}", refused.body);
  let unnamed = app
    .post(
      "/api/v1/orgs",
      &cookie,
      json!({ "name": " ", "project": { "name": "Web" } }),
    )
    .await;
  assert_eq!(unnamed.body["error"]["field"], "name", "{}", unnamed.body);
  let no_project_name = app
    .post(
      "/api/v1/orgs",
      &cookie,
      json!({ "name": "Acme", "project": { "name": "" } }),
    )
    .await;
  assert_eq!(
    no_project_name.body["error"]["field"], "project.name",
    "{}",
    no_project_name.body
  );
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["organizations"], json!([]), "nothing half made: {}", me.body);

  let created = app
    .post(
      "/api/v1/orgs",
      &cookie,
      json!({ "name": "Acme", "project": { "name": "Storefront", "slug": "shop" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["slug"], "acme");
  assert_eq!(created.body["project"], "shop");
  let project = app.get("/api/v1/orgs/acme/projects/shop", &cookie).await;
  assert_eq!(project.status, StatusCode::OK, "{}", project.body);
  assert_eq!(project.body["name"], "Storefront");
  assert_eq!(project.body["role"], "admin", "its creator administers it");
}

/// The month's explanations stop at the plan's count, or sooner at the
/// hidden guard on what they cost: Free's 50 at five times the measured
/// cent each, $2.50, so a run of unusually dear ones cannot run away.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn explanations_stop_at_their_count_or_their_cost_guard(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.anthropic_api_key = Some("test-key".to_owned()));
  let (_, org) = app.signup("salama@example.com", "Acme").await;
  let org: uuid::Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let explained = |micros: i64| {
    sqlx::query(
      "INSERT INTO ai_calls (org_id, feature, model, input_tokens, output_tokens, cache_read_tokens,
                             cache_write_tokens, cost_micros, latency_ms)
       VALUES ($1, 'diagnosis', 'claude-sonnet-5-5', 0, 0, 0, 0, $2, 0)",
    )
    .bind(org)
    .bind(micros)
    .execute(&app.state.db)
  };
  explained(2_490_000).await.unwrap();
  assert!(app.state.ai.allowance(org).await.is_ok(), "one call, $2.49");
  explained(10_000).await.unwrap();
  let refused = app.state.ai.allowance(org).await.err().unwrap().to_string();
  assert!(refused.contains("used its 50 AI explanations"), "{refused}");

  sqlx::query("DELETE FROM ai_calls")
    .execute(&app.state.db)
    .await
    .unwrap();
  for _ in 0..49 {
    explained(9_600).await.unwrap();
  }
  assert!(
    app.state.ai.allowance(org).await.is_ok(),
    "49 of 50 at the measured average"
  );
  explained(9_600).await.unwrap();
  assert!(app.state.ai.allowance(org).await.is_err(), "the fiftieth");
}

/// A server with no AI model set up says so as a feature it lacks, not as
/// trouble to retry: 501 and `not_configured`, for the web app and agents.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn ai_on_a_server_without_a_model_is_not_configured(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &org).await;
  let started = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/agent-runs"),
      &cookie,
      json!({ "goal": "sign in", "url": "https://example.com", "locationId": location }),
    )
    .await;
  assert_eq!(started.status, StatusCode::NOT_IMPLEMENTED, "{}", started.body);
  assert_eq!(started.body["error"]["code"], "not_configured");
  let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_runs")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(runs, 0, "nothing is kept of a run that cannot start");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_checks_list_pages_in_every_order_and_filters_on_the_server(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  let mut made = Vec::new();
  for (name, tags, enabled) in [
    ("Checkout", vec!["shop"], true),
    ("billing", vec!["shop", "money"], true),
    ("Search", vec![], true),
    ("Status page", vec![], false),
    ("Login", vec!["auth"], true),
    ("API", vec!["shop-api"], true),
    ("Nightly export", vec![], true),
  ] {
    let created = app
      .post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60,
                "tags": tags, "enabled": enabled }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    made.push((
      name,
      created.body["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap(),
    ));
  }
  let id = |name: &str| made.iter().find(|(n, _)| *n == name).unwrap().1;
  for (name, status, minutes) in [
    ("Checkout", "failed", 3),
    ("billing", "degraded", 2),
    ("Search", "passed", 1),
    ("Login", "passed", 5),
  ] {
    sqlx::query(
      "INSERT INTO check_state (check_id, location_id, status, last_run_id, last_run_at, last_duration_ms)
       VALUES ($1, '00000000-0000-0000-0000-000000000001', $2, $3, now() - make_interval(mins => $4), 10)",
    )
    .bind(id(name))
    .bind(status)
    .bind(uuid::Uuid::now_v7())
    .bind(minutes)
    .execute(&app.state.db)
    .await
    .unwrap();
  }
  let walk = |query: &'static str| {
    let (app, checks, cookie) = (&app, &checks, &cookie);
    async move {
      let mut names = Vec::new();
      let mut cursor: Option<String> = None;
      loop {
        let at = cursor
          .as_ref()
          .map_or(String::new(), |cursor| format!("&cursor={cursor}"));
        let page = app.get(&format!("{checks}?limit=2&{query}{at}"), cookie).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.body);
        let items = page.body["items"].as_array().unwrap();
        assert!(items.len() <= 2);
        names.extend(items.iter().map(|c| c["name"].as_str().unwrap().to_owned()));
        match page.body["nextCursor"].as_str() {
          Some(next) => cursor = Some(next.to_owned()),
          None => break,
        }
      }
      names
    }
  };
  assert_eq!(
    walk("").await,
    [
      "Checkout",
      "billing",
      "API",
      "Nightly export",
      "Login",
      "Search",
      "Status page"
    ],
    "worst first, then by name"
  );
  assert_eq!(
    walk("sort=name&desc=true").await,
    [
      "Status page",
      "Search",
      "Nightly export",
      "Login",
      "Checkout",
      "billing",
      "API"
    ]
  );
  assert_eq!(
    walk("sort=last").await,
    [
      "API",
      "Nightly export",
      "Status page",
      "Login",
      "Checkout",
      "billing",
      "Search"
    ],
    "never run first, then the oldest run"
  );
  assert_eq!(
    walk("sort=status&desc=true").await,
    [
      "Status page",
      "Login",
      "Search",
      "API",
      "Nightly export",
      "billing",
      "Checkout"
    ]
  );
  assert_eq!(
    walk("q=shop").await,
    ["Checkout", "billing", "API"],
    "a tag matches too"
  );
  assert_eq!(
    walk("tag=shop&tag=auth&sort=name").await,
    ["billing", "Checkout", "Login"]
  );
  assert_eq!(walk("status=passing&sort=name").await, ["Login", "Search"]);

  let page = app.get(&format!("{checks}?status=failing"), &cookie).await;
  let counts = &page.body["counts"];
  assert_eq!(counts["all"], 7, "counts ignore the filters: {counts}");
  assert_eq!(
    [
      &counts["failing"],
      &counts["degraded"],
      &counts["pending"],
      &counts["passing"],
      &counts["paused"]
    ],
    [1, 1, 2, 2, 1]
  );
  assert_eq!(counts["kinds"], json!({ "heartbeat": 7 }));
  assert_eq!(
    counts["tags"],
    json!({ "shop": 2, "money": 1, "auth": 1, "shop-api": 1 })
  );

  let bad = app.get(&format!("{checks}?cursor=nonsense"), &cookie).await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.body);
}
