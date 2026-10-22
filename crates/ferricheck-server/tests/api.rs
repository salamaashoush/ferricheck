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
    me.body["user"]["isStaff"], true,
    "the first account administers the install"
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
  let project = app.project(&alice, &acme).await;
  let (location, _) = app.location(&alice, &acme).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{acme}/checks"),
      &alice,
      json!({ "projectId": project, "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 60, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();

  assert_eq!(
    app.get(&format!("/api/v1/orgs/{acme}/checks"), &bob).await.status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{globex}/checks/{id}"), &bob)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
  // Bob's organization cannot schedule onto Alice's private location either.
  let bob_project = app.project(&bob, &globex).await;
  let stolen = app
    .post(
      &format!("/api/v1/orgs/{globex}/checks"),
      &bob,
      json!({ "projectId": bob_project, "name": "x", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 60, "locations": [location] }),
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
    app.get(&format!("/api/v1/orgs/{org}/checks"), &token).await.status,
    StatusCode::OK
  );
  let project = app.project(&cookie, &org).await;
  let denied = app
    .post(
      &format!("/api/v1/orgs/{org}/checks"),
      &token,
      json!({ "projectId": project, "name": "x", "kind": "tcp", "config": { "host": "example.com", "port": 443 },
              "intervalSeconds": 60, "locations": [] }),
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
    app.get(&format!("/api/v1/orgs/{org}/checks"), &token).await.status,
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
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/checks");
  let create = |body: serde_json::Value| app.post(&checks, &cookie, body);

  let too_often = create(
    json!({ "projectId": project, "name": "x", "kind": "http", "config": { "url": "https://example.com" },
                                 "intervalSeconds": 10, "locations": [location] }),
  )
  .await;
  assert_eq!(too_often.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert!(
    too_often.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("every 60 seconds")
  );

  let bad_assertion = create(json!({ "projectId": project, "name": "x", "kind": "http",
    "config": { "url": "https://example.com", "assertions": [{ "source": "json_body", "property": "$[?", "comparison": "equals", "target": "x" }] },
    "intervalSeconds": 60, "locations": [location] }))
  .await;
  assert_eq!(bad_assertion.status, StatusCode::UNPROCESSABLE_ENTITY);

  let created = create(json!({ "projectId": project, "name": "API", "kind": "http", "tags": ["Prod", "prod", "api"],
    "config": { "url": "https://example.com/health", "method": "head" }, "intervalSeconds": 120, "locations": [location] }))
  .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["config"]["method"], "HEAD");
  assert_eq!(created.body["tags"], json!(["api", "prod"]));
  assert_eq!(created.body["status"], "pending");

  let id = created.body["id"].as_str().unwrap();
  let renamed = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/checks/{id}"),
      Some(&cookie),
      Some(json!({ "projectId": project, "name": "API v2", "kind": "http", "enabled": false,
                   "config": { "url": "https://example.com/health" }, "intervalSeconds": 120, "locations": [location] })),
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
    .get(&format!("/api/v1/orgs/{org}/checks?status=paused&q=v2"), &cookie)
    .await;
  assert_eq!(filtered.body.as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn check_errors_name_their_field_and_edits_do_not_collide(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/checks");
  let check = |config: serde_json::Value| json!({ "projectId": project, "name": "API", "intervalSeconds": 120, "locations": [location], "kind": "http", "config": config });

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
      .contains("`API_TOKN`")
  );

  let secret = app
    .post(
      &format!("/api/v1/orgs/{org}/secrets"),
      &cookie,
      json!({ "name": "API_TOKEN", "value": "s3cr3t-value" }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);

  let browser = app
    .post(&checks, &cookie, json!({ "projectId": project, "name": "Journey", "intervalSeconds": 600, "locations": [location],
      "kind": "browser", "config": { "script": "const t = process.env.MISSING;", "context": { "device": "iPhone 15" } } }))
    .await;
  assert_eq!(browser.body["error"]["field"], "config.script", "{}", browser.body);
  let device = app
    .post(&checks, &cookie, json!({ "projectId": project, "name": "Journey", "intervalSeconds": 600, "locations": [location],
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
      json!({ "projectId": project, "name": "API", "intervalSeconds": 10, "locations": [location],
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
  let path = format!("/api/v1/orgs/{org}/checks/{id}");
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
      &format!("/api/v1/orgs/{org}/checks/test"),
      &cookie,
      trial("https://example.com/a"),
    )
    .await;
  assert_eq!(first.status, StatusCode::ACCEPTED, "{}", first.body);
  let job = first.body["id"].as_str().unwrap().to_owned();
  let cancelled = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/jobs/{job}/cancel"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(cancelled.status, StatusCode::NO_CONTENT);
  let view = app.get(&format!("/api/v1/orgs/{org}/jobs/{job}"), &cookie).await;
  assert_eq!(view.body["status"], "cancelled");
  assert_eq!(view.body["result"]["status"], "error");
  let again = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/jobs/{job}/cancel"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT);

  let second = app
    .post(
      &format!("/api/v1/orgs/{org}/checks/test"),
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
  let view = app.get(&format!("/api/v1/orgs/{org}/jobs/{job}"), &cookie).await;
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
      &format!("/api/v1/orgs/{org}/secrets"),
      &cookie,
      json!({ "name": "API_TOKEN", "value": "stored-token-value" }),
    )
    .await;
  assert!(created.status.is_success(), "{}", created.body);
  let trial = |env: serde_json::Value| {
    json!({ "kind": "http", "locationId": location, "env": env,
      "config": { "url": "https://example.com/{{STAGING_HOST}}", "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }] } })
  };

  let unknown = app
    .post(&format!("/api/v1/orgs/{org}/checks/test"), &cookie, trial(json!([])))
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.body);
  let twice = app
    .post(
      &format!("/api/v1/orgs/{org}/checks/test"),
      &cookie,
      trial(json!([{ "name": "STAGING_HOST", "value": "a" }, { "name": "STAGING_HOST", "value": "b" }])),
    )
    .await;
  assert_eq!(twice.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", twice.body);

  let queued = app
    .post(
      &format!("/api/v1/orgs/{org}/checks/test"),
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

  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "test" }),
    )
    .await;
  let env = &claimed.body["jobs"][0]["env"];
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
      &runner,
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
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let checks = format!("/api/v1/orgs/{org}/checks");
  let mut ids = Vec::new();
  for name in ["Home", "Checkout"] {
    let created = app
      .post(
        &checks,
        &cookie,
        json!({ "projectId": project, "name": name, "intervalSeconds": 120, "locations": [location],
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
  assert_eq!(patched.body["intervalSeconds"], 120, "absent fields keep their value");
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
  assert_eq!(smoke.body.as_array().unwrap().len(), 2);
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
  let versions: Vec<i64> = history
    .body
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
  assert_eq!(history.body[3]["definition"]["name"], "Home");
  assert_eq!(history.body[3]["definition"]["degradedMs"], 800);
  assert_eq!(history.body[0]["actorName"], "Salama");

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
      Method::PUT,
      &format!("/api/v1/orgs/{org}/status-pages/{id}"),
      Some(&cookie),
      Some(json!({ "title": "Acme Status", "published": true })),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK);
  let notice = app
    .post(
      &format!("/api/v1/orgs/{org}/status-pages/{id}/notices"),
      &cookie,
      json!({ "title": "Slow logins", "status": "investigating", "impact": "minor" }),
    )
    .await;
  assert_eq!(notice.status, StatusCode::CREATED, "{}", notice.body);
  let public = app
    .request(Method::GET, &format!("/api/v1/public/status/{slug}"), None, None)
    .await;
  assert_eq!(public.status, StatusCode::OK);
  assert_eq!(public.body["title"], "Acme Status");
  assert_eq!(public.body["notices"][0]["title"], "Slow logins");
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
  let owner_id = members.body[0]["userId"].as_str().unwrap().to_owned();
  let demote = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/members/{owner_id}"),
      Some(&owner),
      Some(json!({ "role": "admin" })),
    )
    .await;
  assert_eq!(demote.status, StatusCode::CONFLICT, "the last owner cannot step down");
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
          &format!("/api/v1/orgs/{org}/deploy"),
          &token,
          json!({ "project": "default", "checks": checks, "dryRun": dry_run }),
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
  let none = app.get(&format!("/api/v1/orgs/{org}/checks"), &cookie).await;
  assert_eq!(none.body.as_array().unwrap().len(), 0, "a dry run changes nothing");

  let first = deploy(json!([home("https://example.com/"), api.clone()]), false).await;
  assert_eq!(first.body["created"], json!(["home", "api"]));
  let again = deploy(json!([home("https://example.com/"), api.clone()]), false).await;
  assert_eq!(again.body["unchanged"], json!(["home", "api"]), "{}", again.body);

  // A check made by hand is not the declaration's to delete.
  let project = app.project(&cookie, &org).await;
  let manual = app
    .post(
      &format!("/api/v1/orgs/{org}/checks"),
      &cookie,
      json!({ "projectId": project, "name": "Manual", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(manual.status, StatusCode::CREATED);

  let changed = deploy(json!([home("https://example.com/v2")]), false).await;
  assert_eq!(changed.body["updated"], json!(["home"]));
  assert_eq!(changed.body["deleted"], json!(["api"]));
  let checks = app.get(&format!("/api/v1/orgs/{org}/checks"), &cookie).await;
  let names: Vec<&str> = checks
    .body
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["Home", "Manual"]);
  assert_eq!(checks.body[0]["version"], 2);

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
      &format!("/api/v1/orgs/{org}/deploy"),
      &token,
      json!({ "project": "default", "checks": [{ "key": "home", "name": "Home", "kind": "http",
              "config": { "url": "https://example.com/" }, "intervalSeconds": 300, "locations": ["office"] }] }),
    )
    .await;
  assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
  app
    .post(
      &format!("/api/v1/orgs/{org}/secrets"),
      &cookie,
      json!({ "name": "API_TOKEN", "value": "s3cr3t-value" }),
    )
    .await;
  for check in [
    json!({ "name": "Checkout API", "kind": "http", "intervalSeconds": 120, "locations": [location],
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
    let created = app.post(&format!("/api/v1/orgs/{org}/checks"), &cookie, check).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }
  let versions = |body: &serde_json::Value| -> Vec<(String, i64)> {
    body
      .as_array()
      .unwrap()
      .iter()
      .map(|c| (c["name"].as_str().unwrap().to_owned(), c["version"].as_i64().unwrap()))
      .collect()
  };
  let before = versions(&app.get(&format!("/api/v1/orgs/{org}/checks"), &cookie).await.body);

  let export_path = format!("/api/v1/orgs/{org}/export");
  let export = || app.post(&export_path, &token, json!({ "project": "default" }));
  let exported = export().await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  assert_eq!(exported.body["project"], "default");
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
    .post(&format!("/api/v1/orgs/{org}/deploy"), &token, declaration)
    .await;
  assert_eq!(redeployed.status, StatusCode::OK, "{}", redeployed.body);
  assert_eq!(redeployed.body["created"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["updated"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["deleted"], json!([]), "{}", redeployed.body);
  assert_eq!(redeployed.body["unchanged"].as_array().unwrap().len(), 5);
  let after = app.get(&format!("/api/v1/orgs/{org}/checks"), &cookie).await;
  assert_eq!(versions(&after.body), before, "nothing was rewritten");
  assert!(
    after
      .body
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
      &format!("/api/v1/orgs/{org}/export"),
      viewer.body["token"].as_str().unwrap(),
      json!({ "project": "default" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "exporting adopts checks");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn batches_run_tagged_checks_and_settle_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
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
        &format!("/api/v1/orgs/{org}/checks"),
        &cookie,
        json!({ "projectId": project, "name": name, "kind": "http", "config": { "url": "https://example.com" },
                "intervalSeconds": 300, "locations": [location], "tags": tags, "enabled": enabled }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    ids.insert(name, created.body["id"].as_str().unwrap().to_owned());
  }
  let batches = format!("/api/v1/orgs/{org}/batches");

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

  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 8, "waitMs": 0, "version": "test" }),
    )
    .await;
  assert_eq!(claimed.body["jobs"].as_array().unwrap().len(), 2, "{}", claimed.body);
  let running = app.get(&format!("{batches}/{batch}"), &token).await;
  assert_eq!(running.body["runs"][0]["status"], "running");

  let report = |job: String, status: &str, error: Option<&str>| {
    let body = json!({ "status": status, "startedAt": "2026-10-22T10:00:00Z", "durationMs": 120, "error": error });
    let (app, runner) = (&app, runner.clone());
    async move {
      let reported = app.post(&format!("/runner/v1/jobs/{job}/report"), &runner, body).await;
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
      &format!("/api/v1/orgs/{org}/runs/{}", login["runId"].as_str().unwrap()),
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
    (json!({ "project": "nope" }), Some("project")),
  ] {
    let refused = app.post(&batches, &token, body.clone()).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    if let Some(field) = field {
      assert_eq!(refused.body["error"]["field"], field, "{}", refused.body);
    }
  }
  assert_eq!(
    app
      .get(&format!("{batches}/{}", uuid::Uuid::now_v7()), &token)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
}

/// One JSON-RPC exchange with the MCP endpoint; answers may come as JSON or
/// as a single server-sent event.
async fn mcp(
  app: &TestApp,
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
  let response = tower::ServiceExt::oneshot(
    app.router.clone(),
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

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_reach_checks_over_mcp(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/checks"),
      &cookie,
      json!({ "projectId": project, "name": "Backups", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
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

  let (session, init) = mcp(
    &app,
    &token,
    None,
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
  )
  .await;
  assert_eq!(init["result"]["serverInfo"]["name"], "ferricheck", "{init}");
  let session = session.as_deref();
  mcp(
    &app,
    &token,
    session,
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
  )
  .await;

  let (_, tools) = mcp(
    &app,
    &token,
    session,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  let names: Vec<&str> = tools["result"]["tools"]
    .as_array()
    .unwrap()
    .iter()
    .map(|t| t["name"].as_str().unwrap())
    .collect();
  assert!(names.contains(&"list_checks") && names.contains(&"deploy"), "{names:?}");

  let (_, listed) = mcp(
    &app,
    &token,
    session,
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "list_checks", "arguments": {} } }),
  )
  .await;
  let text = listed["result"]["content"][0]["text"].as_str().unwrap();
  assert!(text.contains("Backups"), "{text}");

  // A viewer key cannot run checks through MCP either.
  let id = created.body["id"].as_str().unwrap();
  let (_, denied) = mcp(
    &app,
    &token,
    session,
    json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "run_check", "arguments": { "id": id } } }),
  )
  .await;
  assert!(denied.to_string().contains("viewers cannot make changes"), "{denied}");

  for name in [
    "list_projects",
    "list_locations",
    "get_job",
    "test_check",
    "update_check",
    "pause_check",
    "resume_check",
    "mute_check",
    "resolve_incident",
    "trigger_checks",
    "get_batch",
  ] {
    assert!(names.contains(&name), "{name} missing from {names:?}");
  }
  let schema = &tools["result"]["tools"]
    .as_array()
    .unwrap()
    .iter()
    .find(|t| t["name"] == "create_check")
    .unwrap()["inputSchema"];
  assert_eq!(schema["properties"]["check"]["$ref"], "#/$defs/CheckInput", "{schema}");
  for definition in ["CheckInput", "CheckConfig", "HttpConfig", "BrowserConfig"] {
    assert!(schema["$defs"][definition].is_object(), "{definition} not embedded");
  }
  assert!(
    !schema.to_string().contains("#/components/"),
    "every reference resolves"
  );

  // A member's agent can write a check, try it, change it and run it.
  let (location, runner) = app.location(&cookie, &org).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "member" }),
    )
    .await;
  let agent = Agent::open(&app, key.body["token"].as_str().unwrap()).await;
  let projects = agent.call("list_projects", json!({})).await.unwrap();
  assert_eq!(projects[0]["id"], project.as_str());
  let locations = agent.call("list_locations", json!({})).await.unwrap();
  assert!(
    locations
      .as_array()
      .unwrap()
      .iter()
      .any(|l| l["id"] == location.as_str()),
    "{locations}"
  );

  let check = agent
    .call(
      "create_check",
      json!({ "check": { "projectId": project, "name": "Home", "kind": "http", "intervalSeconds": 300,
              "locations": [location], "tags": ["smoke"], "config": { "url": "https://example.com/", "method": "HEAD" },
              "severity": "critical", "retryElsewhere": true, "retryDelaySeconds": 30, "retries": 2 } }),
    )
    .await
    .unwrap();
  let id = check["id"].as_str().unwrap().to_owned();
  let updated = agent
    .call(
      "update_check",
      json!({ "id": id, "version": 1, "name": "Home page", "config": { "url": "https://example.com/v2" } }),
    )
    .await
    .unwrap();
  assert_eq!(updated["name"], "Home page");
  assert_eq!(updated["config"]["url"], "https://example.com/v2");
  assert_eq!(updated["config"]["method"], "HEAD", "config keys merge");
  assert_eq!(updated["tags"], json!(["smoke"]));
  assert_eq!(updated["version"], 2);
  for field in ["severity", "retryElsewhere", "retryDelaySeconds", "retries"] {
    assert_eq!(updated[field], check[field], "an update keeps {field}");
  }
  let stale = agent
    .call("update_check", json!({ "id": id, "version": 1, "name": "Stale" }))
    .await
    .unwrap_err();
  assert!(stale.contains("changed since"), "{stale}");

  let paused = agent.call("pause_check", json!({ "id": id })).await.unwrap();
  assert_eq!(paused["status"], "paused");
  let resumed = agent.call("resume_check", json!({ "id": id })).await.unwrap();
  assert_eq!(resumed["enabled"], true);
  let muted = agent
    .call("mute_check", json!({ "id": id, "minutes": 30 }))
    .await
    .unwrap();
  assert!(muted["mutedUntil"].is_string());
  let stored = app.get(&format!("/api/v1/orgs/{org}/checks/{id}"), &cookie).await;
  assert!(stored.body["mutedUntil"].is_string());

  let trial = agent
    .call(
      "test_check",
      json!({ "definition": { "kind": "http", "config": { "url": "https://example.com/" } }, "location_id": location }),
    )
    .await
    .unwrap();
  let job = agent.call("get_job", json!({ "id": trial["jobId"] })).await.unwrap();
  assert_eq!(
    (job["kind"].clone(), job["status"].clone()),
    (json!("trial"), json!("queued"))
  );

  let batch = agent
    .call("trigger_checks", json!({ "tags": ["smoke"] }))
    .await
    .unwrap();
  assert_eq!(batch["status"], "pending");
  let batch_job = batch["runs"][0]["jobId"].as_str().unwrap().to_owned();
  app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 8, "waitMs": 0, "version": "test" }),
    )
    .await;
  let reported = app
    .post(
      &format!("/runner/v1/jobs/{batch_job}/report"),
      &runner,
      json!({ "status": "failed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 90, "error": "expected 200, got 500" }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let settled = agent.call("get_batch", json!({ "id": batch["id"] })).await.unwrap();
  assert_eq!(settled["status"], "failed");

  let open = agent.call("list_incidents", json!({ "status": "open" })).await.unwrap();
  let resolved = agent
    .call(
      "resolve_incident",
      json!({ "id": open[0]["id"], "note": "Rolled back the release" }),
    )
    .await
    .unwrap();
  assert_eq!(resolved["status"], "resolved", "{resolved}");
}

/// An initialized MCP session.
struct Agent<'a> {
  app: &'a TestApp,
  token: String,
  session: Option<String>,
  next: std::cell::Cell<u64>,
}

impl<'a> Agent<'a> {
  async fn open(app: &'a TestApp, token: &str) -> Self {
    let (session, _) = mcp(
      app,
      token,
      None,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
    )
    .await;
    mcp(
      app,
      token,
      session.as_deref(),
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    Self {
      app,
      token: token.to_owned(),
      session,
      next: std::cell::Cell::new(2),
    }
  }

  /// The tool's JSON answer, or the error it reported.
  async fn call(&self, name: &str, arguments: serde_json::Value) -> Result<serde_json::Value, String> {
    let id = self.next.replace(self.next.get() + 1);
    let (_, answer) = mcp(
      self.app,
      &self.token,
      self.session.as_deref(),
      json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
    )
    .await;
    if let Some(error) = answer["error"]["message"].as_str() {
      return Err(error.to_owned());
    }
    let text = answer["result"]["content"][0]["text"]
      .as_str()
      .ok_or_else(|| answer.to_string())?;
    if answer["result"]["isError"] == true {
      return Err(text.to_owned());
    }
    serde_json::from_str(text).map_err(|e| format!("{e}: {text}"))
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn staff_set_plans(pool: PgPool) {
  let app = TestApp::new(pool);
  let (staff, _) = app.signup("staff@example.com", "Acme").await;
  let (other, globex) = app.signup("bob@example.com", "Globex").await;
  assert_eq!(
    app.get("/api/v1/admin/organizations", &other).await.status,
    StatusCode::FORBIDDEN
  );
  let orgs = app.get("/api/v1/admin/organizations", &staff).await;
  assert_eq!(orgs.body.as_array().unwrap().len(), 2);
  let globex_id = orgs
    .body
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
async fn weekly_digests_go_out_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  app.signup("bob@example.com", "Globex").await;
  let project = app.project(&cookie, &org).await;
  app
    .post(
      &format!("/api/v1/orgs/{org}/checks"),
      &cookie,
      json!({ "projectId": project, "name": "Backups", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 }),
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
    routes.body[0]["id"].as_str().unwrap()
  );
  let project = app.project(&cookie, &org).await;
  let moved = app
    .request(
      Method::PUT,
      &route,
      Some(&cookie),
      Some(json!({ "channelId": created.body["id"], "projectId": project, "events": ["opened", "acknowledged"] })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(moved.body["projectId"], project.as_str());
  assert_eq!(moved.body["events"], json!(["opened", "acknowledged"]));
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
    listed.body[0]["name"], "Nightly backup",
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
  assert!(listed.body[0]["expiresAt"].is_string(), "{}", listed.body);
  let checks = format!("/api/v1/orgs/{org}/checks");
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
  let put = |body: serde_json::Value| app.request(Method::PUT, &page, Some(&cookie), Some(body));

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
  let second = app
    .post(
      &pages,
      &cookie,
      json!({ "title": "Other", "customDomain": "status.example.com" }),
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

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn failed_drafts_retry_from_the_page(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.anthropic_api_key = Some("test-key".to_owned()));
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let draft = app
    .post(
      &format!("/api/v1/orgs/{org}/drafts"),
      &cookie,
      json!({ "projectId": project, "goal": "The home page welcomes visitors", "url": "https://example.com/",
              "locationId": location, "browser": "firefox" }),
    )
    .await;
  assert_eq!(draft.status, StatusCode::ACCEPTED, "{}", draft.body);
  let id = draft.body["id"].as_str().unwrap();
  let retry = format!("/api/v1/orgs/{org}/drafts/{id}/retry");

  let early = app.post(&retry, &cookie, json!({})).await;
  assert_eq!(
    early.status,
    StatusCode::CONFLICT,
    "a draft still exploring is not retried"
  );

  sqlx::query(
    "UPDATE check_drafts SET status = 'failed', attempts = 3, script = 'test()', error = 'no passing script'",
  )
  .execute(&app.state.db)
  .await
  .unwrap();
  let retried = app.post(&retry, &cookie, json!({})).await;
  assert_eq!(retried.status, StatusCode::ACCEPTED, "{}", retried.body);
  assert_eq!(retried.body["status"], "exploring");
  assert_eq!(retried.body["attempts"], 0);
  assert!(retried.body["error"].is_null() && retried.body["script"].is_null());
  let steps: Vec<&str> = retried.body["transcript"]
    .as_array()
    .unwrap()
    .iter()
    .map(|s| s["step"].as_str().unwrap())
    .collect();
  assert_eq!(steps, ["explore", "explore"]);

  let jobs: Vec<(String, serde_json::Value)> = sqlx::query_as(
    "SELECT location_id::text, payload FROM jobs WHERE draft_id = $1::uuid AND kind = 'explore' ORDER BY id",
  )
  .bind(id)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  assert_eq!(jobs.len(), 2, "the retry explores again");
  assert_eq!(jobs[1].0, location, "at the same location");
  assert_eq!(jobs[1].1["browser"], "firefox", "in the same browser");

  assert_eq!(
    app.post(&retry, &cookie, json!({})).await.status,
    StatusCode::CONFLICT,
    "twice in a row starts it once"
  );
}
