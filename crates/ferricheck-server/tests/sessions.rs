//! Browser sessions through the API: who may open, connect to and end one,
//! when one is refused rather than queued, and how the control plane ends
//! the ones nothing ends. The relay itself, with a real runner and
//! browser, is in `e2e.rs`.
#![cfg(test)]

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;

struct Org {
  cookie: String,
  slug: String,
  location: String,
  runner: String,
}

async fn org(app: &TestApp, email: &str, name: &str) -> Org {
  let (cookie, slug) = app.signup(email, name).await;
  let (location, runner) = app.location(&cookie, &slug).await;
  Org {
    cookie,
    slug,
    location,
    runner,
  }
}

/// A runner at the location says it has `free` browser slots and runs
/// sessions; it never takes the work.
async fn advertise(app: &TestApp, runner: &str, free: u32) {
  let response = app
    .post(
      "/runner/v1/heartbeat",
      runner,
      json!({ "running": [], "waitMs": 0, "version": "test", "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": free.max(1), "free": free } } } }),
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
}

async fn key(app: &TestApp, org: &Org, name: &str, scopes: &[&str]) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{}/api-keys", org.slug),
      &org.cookie,
      json!({ "name": name, "scopes": scopes }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["token"].as_str().unwrap().to_owned()
}

fn input(org: &Org, kind: &str) -> Value {
  json!({ "locationId": org.location, "kind": kind, "name": "checkout agent" })
}

/// A WebSocket handshake to `path`, with `auth` as a bearer token when it
/// is one; what matters is whether the credential is let through.
async fn handshake(app: &TestApp, path: &str, auth: Option<&str>) -> StatusCode {
  let mut request = Request::builder()
    .method(Method::GET)
    .uri(path)
    .header(header::CONNECTION, "Upgrade")
    .header(header::UPGRADE, "websocket")
    .header(header::SEC_WEBSOCKET_VERSION, "13")
    .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==");
  if let Some(auth) = auth {
    request = request.header(header::AUTHORIZATION, format!("Bearer {auth}"));
  }
  let response = app
    .router
    .clone()
    .oneshot(request.body(Body::empty()).unwrap())
    .await
    .unwrap();
  response.status()
}

/// The token in a connect URL, and the path it opens on the control plane
/// itself rather than through the web app.
fn direct(url: &str) -> (String, String) {
  let parsed = url::Url::parse(url).unwrap();
  let token = parsed
    .query_pairs()
    .find(|(name, _)| name == "token")
    .map(|(_, value)| value.into_owned())
    .unwrap();
  let segments: Vec<&str> = parsed.path_segments().unwrap().collect();
  let path = match segments.as_slice() {
    ["sockets", "sessions", org, project, id, endpoint] => {
      format!("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/{endpoint}")
    },
    _ => parsed.path().to_owned(),
  };
  (path, token)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_need_their_scope_and_stay_with_their_creator(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/default/sessions", acme.slug);

  let writer = key(&app, &acme, "writer", &["checks:write"]).await;
  let refused = app.post(&base, &writer, input(&acme, "cdp")).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "insufficient_scope");

  let ci = key(&app, &acme, "ci", &["sessions:run"]).await;
  let created = app.post(&base, &ci, input(&acme, "cdp")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let session = &created.body;
  let id = session["id"].as_str().unwrap().to_owned();
  assert_eq!(session["status"], "queued");
  assert_eq!(session["kind"], "cdp");
  assert_eq!(session["startedBy"]["via"], "api_key");
  assert_eq!(session["startedBy"]["apiKeyName"], "ci");
  let url = session["connect"]["url"].as_str().unwrap();
  assert!(
    url.starts_with(&format!(
      "ws://localhost:3000/sockets/sessions/{}/default/{id}/cdp?token=fcb_",
      acme.slug
    )),
    "{url}"
  );
  let token: String = url.split("token=").nth(1).unwrap().to_owned();
  let stored: (i64,) =
    sqlx::query_as("SELECT count(*) FROM browser_session_tokens WHERE token_hash = sha256(convert_to($1, 'UTF8'))")
      .bind(&token)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(stored.0, 1, "the token is kept by its hash");
  let clear: (i64,) =
    sqlx::query_as("SELECT count(*) FROM browser_session_tokens WHERE encode(token_hash, 'escape') = $1")
      .bind(&token)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(clear.0, 0, "and never in clear");
  let job: (String, i16, bool) = sqlx::query_as(
    "SELECT kind, priority, deadline < now() + interval '1 minute' FROM jobs WHERE browser_session_id = $1::uuid",
  )
  .bind(&id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(
    job,
    ("session".to_owned(), 20, true),
    "interactive, and wanted now or not at all"
  );

  // Reading is enough to list them, not to open one.
  let reader = key(&app, &acme, "reader", &["checks:read"]).await;
  let listed = app.get(&format!("{base}?open=true"), &reader).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(listed.body["items"][0]["id"], id.as_str());
  assert!(
    listed.body["items"][0].get("connect").is_none(),
    "a listing mints no URL"
  );

  // The connect URL opens its own session's CDP endpoint and nothing else.
  let (path, token) = direct(url);
  assert_ne!(
    handshake(&app, &format!("{path}?token={token}"), None).await,
    StatusCode::UNAUTHORIZED,
    "the URL's own token is let through"
  );
  assert_eq!(
    handshake(&app, &format!("{path}?token=fcb_guess"), None).await,
    StatusCode::UNAUTHORIZED
  );
  let mcp_path = path.replace("/cdp", "/mcp");
  let wrong_endpoint = app
    .request(
      Method::POST,
      &format!("{mcp_path}?token={token}"),
      None,
      Some(json!({})),
    )
    .await;
  assert_eq!(wrong_endpoint.status, StatusCode::UNAUTHORIZED, "single-purpose");
  // A key with the scope may connect with its own header too; one without
  // it may not.
  assert_ne!(handshake(&app, &path, Some(&ci)).await, StatusCode::UNAUTHORIZED);
  assert_eq!(handshake(&app, &path, Some(&reader)).await, StatusCode::FORBIDDEN);

  // Bound to whoever started it: another key with the scope can neither
  // drive nor end it; the organization's owner can.
  let other = key(&app, &acme, "other", &["sessions:run"]).await;
  let driven = app
    .request(Method::POST, &mcp_path, Some(&other), Some(json!({})))
    .await;
  assert_eq!(driven.status, StatusCode::FORBIDDEN, "{}", driven.body);
  let ended = app.post(&format!("{base}/{id}/end"), &other, json!({})).await;
  assert_eq!(ended.status, StatusCode::FORBIDDEN, "{}", ended.body);
  let minted = app.post(&format!("{base}/{id}/connect"), &other, json!({})).await;
  assert_eq!(minted.status, StatusCode::FORBIDDEN, "{}", minted.body);

  let fresh = app
    .post(&format!("{base}/{id}/connect"), &ci, json!({ "ttlSeconds": 60 }))
    .await;
  assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.body);
  assert_ne!(
    fresh.body["url"], session["connect"]["url"],
    "each URL has its own token"
  );
  let kept = app.post(&format!("{base}/{id}/keepalive"), &ci, json!({})).await;
  assert_eq!(kept.status, StatusCode::OK, "{}", kept.body);
  assert!(kept.body["touchedAt"].is_string(), "{}", kept.body);

  // An expired URL opens nothing.
  sqlx::query("UPDATE browser_session_tokens SET expires_at = now() - interval '1 second'")
    .execute(&pool)
    .await
    .unwrap();
  assert_eq!(
    handshake(&app, &format!("{path}?token={token}"), None).await,
    StatusCode::UNAUTHORIZED
  );

  let ended = app.post(&format!("{base}/{id}/end"), &acme.cookie, json!({})).await;
  assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
  assert_eq!(ended.body["status"], "cancelled", "one no runner started is cancelled");
  let again = app.post(&format!("{base}/{id}/end"), &ci, json!({})).await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);

  let audit = app
    .get(&format!("/api/v1/orgs/{}/audit", acme.slug), &acme.cookie)
    .await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|entry| entry["action"].as_str())
    .collect();
  for action in ["session.created", "session.connect_url", "session.ended"] {
    assert!(actions.contains(&action), "{action} not audited: {actions:?}");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn another_organization_reaches_nothing(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  let globex = org(&app, "salama+globex@example.com", "Globex").await;
  advertise(&app, &acme.runner, 4).await;
  let ci = key(&app, &acme, "ci", &["sessions:run"]).await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{}/projects/default/sessions", acme.slug),
      &ci,
      input(&acme, "mcp"),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap();
  let url = created.body["connect"]["url"].as_str().unwrap();
  assert!(
    url.contains(&format!(
      "/api/v1/orgs/{}/projects/default/sessions/{id}/mcp?token=",
      acme.slug
    )),
    "{url}"
  );
  let (_, token) = direct(url);

  let theirs = key(&app, &globex, "theirs", &["sessions:run"]).await;
  // Their key on our organization, and on theirs with our session.
  for path in [
    format!("/api/v1/orgs/{}/projects/default/sessions/{id}", acme.slug),
    format!("/api/v1/orgs/{}/projects/default/sessions/{id}", globex.slug),
  ] {
    assert_eq!(app.get(&path, &theirs).await.status, StatusCode::NOT_FOUND, "{path}");
  }
  let end = app
    .post(
      &format!("/api/v1/orgs/{}/projects/default/sessions/{id}/end", globex.slug),
      &theirs,
      json!({}),
    )
    .await;
  assert_eq!(end.status, StatusCode::NOT_FOUND, "{}", end.body);
  // Our token under their organization's path opens nothing.
  let crossed = app
    .request(
      Method::POST,
      &format!(
        "/api/v1/orgs/{}/projects/default/sessions/{id}/mcp?token={token}",
        globex.slug
      ),
      None,
      Some(json!({})),
    )
    .await;
  assert_eq!(crossed.status, StatusCode::UNAUTHORIZED);
  // Nor does their location take our session.
  let elsewhere = app
    .post(
      &format!("/api/v1/orgs/{}/projects/default/sessions", acme.slug),
      &ci,
      json!({ "locationId": globex.location, "kind": "cdp" }),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", elsewhere.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_are_refused_rather_than_queued(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{}/projects/default/sessions", acme.slug);

  // No runner at the location has said it can host one.
  let started = std::time::Instant::now();
  let none = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(none.status, StatusCode::TOO_MANY_REQUESTS, "{}", none.body);
  assert_eq!(none.body["error"]["code"], "no_capacity");
  assert!(none.headers.contains_key(header::RETRY_AFTER));
  assert!(
    started.elapsed() < std::time::Duration::from_secs(10),
    "refused within seconds: {:?}",
    started.elapsed()
  );

  // One browser free: the first takes it, the second is refused.
  advertise(&app, &acme.runner, 1).await;
  let first = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  let second = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS, "{}", second.body);

  // The plan's quota, on a plan that allows more browsers than sessions.
  advertise(&app, &acme.runner, 8).await;
  for _ in 0..4 {
    let opened = app.post(&base, &acme.cookie, input(&acme, "ferridriver")).await;
    assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  }
  let over = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS, "{}", over.body);
  assert_eq!(over.body["error"]["code"], "quota_exceeded");
  let too_long = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "maxSeconds": 86_400 }),
    )
    .await;
  assert_eq!(too_long.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", too_long.body);
  assert_eq!(too_long.body["error"]["field"], "maxSeconds");

  // A session no runner started by its deadline ends, freeing the quota.
  let id = first.body["id"].as_str().unwrap();
  sqlx::query("UPDATE jobs SET deadline = now() - interval '1 second' WHERE browser_session_id = $1::uuid")
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::reap(&app.state).await.unwrap();
  let ended = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert_eq!(ended.body["status"], "failed", "{}", ended.body);
  assert_eq!(ended.body["endedReason"], "no_runner");
  assert!(
    ended.body["error"].as_str().unwrap().contains("in time"),
    "{}",
    ended.body
  );
  let room = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(room.status, StatusCode::CREATED, "{}", room.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_control_plane_ends_what_its_runner_did_not(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/default/sessions", acme.slug);
  let created = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap();

  // Past its hard limit and the grace for reporting, it is ended.
  sqlx::query(
    "UPDATE browser_sessions SET status = 'active', started_at = now() - interval '2 hours', max_seconds = 60
     WHERE id = $1::uuid",
  )
  .bind(id)
  .execute(&pool)
  .await
  .unwrap();
  ferricheck_server::engine::scheduler::reap(&app.state).await.unwrap();
  let ended = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert_eq!(ended.body["status"], "failed", "{}", ended.body);
  assert_eq!(ended.body["endedReason"], "error");
  assert!(
    ended.body["error"].as_str().unwrap().contains("time limit"),
    "{}",
    ended.body
  );
  let job: (String,) = sqlx::query_as("SELECT status FROM jobs WHERE browser_session_id = $1::uuid")
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(job.0, "cancelled", "its runner is told to stop");
  let keep = app
    .post(&format!("{base}/{id}/keepalive"), &acme.cookie, json!({}))
    .await;
  assert_eq!(keep.status, StatusCode::CONFLICT, "{}", keep.body);
  let connect = app.post(&format!("{base}/{id}/connect"), &acme.cookie, json!({})).await;
  assert_eq!(connect.status, StatusCode::CONFLICT, "{}", connect.body);
}

/// A recording asks for a plain script, unless the runner that hosts it is
/// from before plain scripts: that one records a test file, as it always
/// did, and the recording says so, so the check made from it runs.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_recording_is_written_in_the_style_its_runner_records(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let recordings = format!("/api/v1/orgs/{}/projects/default/recordings", acme.slug);
  let mut styles = Vec::new();
  for plain_scripts in [false, true] {
    advertise(&app, &acme.runner, 4).await;
    let created = app
      .post(
        &recordings,
        &acme.cookie,
        json!({ "locationId": acme.location, "url": "https://example.com/" }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["style"], "script", "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let claimed = app
      .post(
        "/runner/v1/claim",
        &acme.runner,
        json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 2, "capabilities": {
          "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
          "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process", "plainScripts": plain_scripts,
          "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } } } }),
      )
      .await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    let offer = &claimed.body["offers"][0];
    let job = offer["id"].as_str().unwrap();
    let token = offer["token"].as_str().unwrap();
    let started = app.post(&format!("/runner/v1/jobs/{job}/ack"), token, json!({})).await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let recording = app.get(&format!("{recordings}/{id}"), &acme.cookie).await;
    styles.push((started.body["task"]["style"].clone(), recording.body["style"].clone()));
    sqlx::query("UPDATE browser_sessions SET status = 'cancelled' WHERE id = $1::uuid")
      .bind(&id)
      .execute(&app.state.db)
      .await
      .unwrap();
  }
  assert_eq!(
    styles,
    [(json!("test"), json!("test")), (json!("script"), json!("script"))],
    "{styles:?}"
  );
}
