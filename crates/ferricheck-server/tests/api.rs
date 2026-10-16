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
