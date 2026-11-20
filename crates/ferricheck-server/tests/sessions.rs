//! Browser sessions through the API: who may open, connect to and end one,
//! when one is refused rather than queued, and how the control plane ends
//! the ones nothing ends. The relay itself, with a real runner and
//! browser, is in `e2e.rs`.
#![cfg(test)]

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::TestApp;
use ferricheck_server::events::EventKind;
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
      json!({ "protocol": 5, "running": [], "waitMs": 0, "version": "test", "capabilities": {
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
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);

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
      "ws://localhost:3000/sockets/sessions/{}/web/{id}/cdp?token=fcb_",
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
  let listed = app.get(&format!("{base}?status=live"), &reader).await;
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

/// Whether an MCP connect URL is let through: refused at once, or let in
/// to wait for the session's runner, which these tests never start.
async fn let_through(app: &TestApp, url: &str) -> bool {
  let asked = app.request(Method::POST, url, None, Some(json!({})));
  match tokio::time::timeout(std::time::Duration::from_secs(2), asked).await {
    Err(_) => true,
    Ok(response) => {
      assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{}", response.body);
      false
    },
  }
}

/// A connect URL drives the session for whoever minted it, so it stops the
/// moment they could no longer drive it themselves.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_connect_url_dies_with_its_minter_s_access(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let opened = |auth: String| {
    let (app, base, body) = (&app, base.clone(), input(&acme, "mcp"));
    async move {
      let created = app.post(&base, &auth, body).await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      let (path, token) = direct(created.body["connect"]["url"].as_str().unwrap());
      format!("{path}?token={token}")
    }
  };

  let created = app
    .post(
      &format!("/api/v1/orgs/{}/api-keys", acme.slug),
      &acme.cookie,
      json!({ "name": "ci", "scopes": ["sessions:run"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let ci = created.body["token"].as_str().unwrap().to_owned();
  let by_key = opened(ci).await;
  assert!(let_through(&app, &by_key).await);
  let revoked = app
    .request(
      Method::DELETE,
      &format!(
        "/api/v1/orgs/{}/api-keys/{}",
        acme.slug,
        created.body["key"]["id"].as_str().unwrap()
      ),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  assert!(!let_through(&app, &by_key).await, "a revoked key's URL");

  let pat = join(&app, &acme.slug, "pat@example.com", "member").await;
  let by_person = opened(pat).await;
  assert!(let_through(&app, &by_person).await);
  let members = app
    .get(&format!("/api/v1/orgs/{}/members", acme.slug), &acme.cookie)
    .await;
  let pat_id = members.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|member| member["email"] == "pat@example.com")
    .and_then(|member| member["userId"].as_str())
    .unwrap()
    .to_owned();
  let demoted = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{}/members/{pat_id}", acme.slug),
      Some(&acme.cookie),
      Some(json!({ "role": "viewer" })),
    )
    .await;
  assert_eq!(demoted.status, StatusCode::NO_CONTENT, "{}", demoted.body);
  assert!(!let_through(&app, &by_person).await, "a viewer runs no session");
  let restored = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{}/members/{pat_id}", acme.slug),
      Some(&acme.cookie),
      Some(json!({ "role": "member" })),
    )
    .await;
  assert_eq!(restored.status, StatusCode::NO_CONTENT, "{}", restored.body);
  assert!(let_through(&app, &by_person).await);
  let removed = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/members/{pat_id}", acme.slug),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert!(removed.status.is_success(), "{}", removed.body);
  assert!(!let_through(&app, &by_person).await, "a former member's URL");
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
      &format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug),
      &ci,
      input(&acme, "mcp"),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap();
  let url = created.body["connect"]["url"].as_str().unwrap();
  assert!(
    url.contains(&format!(
      "/api/v1/orgs/{}/projects/web/sessions/{id}/mcp?token=",
      acme.slug
    )),
    "{url}"
  );
  let (_, token) = direct(url);

  let theirs = key(&app, &globex, "theirs", &["sessions:run"]).await;
  // Their key on our organization, and on theirs with our session.
  for path in [
    format!("/api/v1/orgs/{}/projects/web/sessions/{id}", acme.slug),
    format!("/api/v1/orgs/{}/projects/web/sessions/{id}", globex.slug),
  ] {
    assert_eq!(app.get(&path, &theirs).await.status, StatusCode::NOT_FOUND, "{path}");
  }
  let end = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/sessions/{id}/end", globex.slug),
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
        "/api/v1/orgs/{}/projects/web/sessions/{id}/mcp?token={token}",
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
      &format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug),
      &ci,
      json!({ "locationId": globex.location, "kind": "cdp" }),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", elsewhere.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_are_refused_rather_than_queued(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  // The location's key, with no runner joined yet.
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, runner_key) = app.location_with_key(&cookie, &slug).await;
  let acme = Org {
    cookie,
    slug,
    location,
    runner: String::new(),
  };
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);

  // No runner at the location has said it can host one.
  let started = std::time::Instant::now();
  let none = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(none.status, StatusCode::TOO_MANY_REQUESTS, "{}", none.body);
  assert_eq!(none.body["error"]["code"], "no_capacity");
  // It says why, and what would help.
  let said = none.body["error"]["message"].as_str().unwrap();
  assert!(said.contains("no runner at") && said.contains("is online"), "{said}");
  assert!(none.headers.contains_key(header::RETRY_AFTER));
  assert!(
    started.elapsed() < std::time::Duration::from_secs(10),
    "refused within seconds: {:?}",
    started.elapsed()
  );

  // A runner online there that runs no sessions is no help either.
  let runner = app
    .register_as(
      &runner_key,
      "runner-1",
      json!({
        "kinds": ["http"], "browsers": [], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 0, "free": 0 } } }),
    )
    .await;
  let elsewhere = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(elsewhere.status, StatusCode::TOO_MANY_REQUESTS, "{}", elsewhere.body);
  let said = elsewhere.body["error"]["message"].as_str().unwrap();
  assert!(said.contains("do not run browser sessions"), "{said}");

  // One browser free: the first takes it, the second is refused.
  advertise(&app, &runner, 1).await;
  let first = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  let second = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS, "{}", second.body);
  let said = second.body["error"]["message"].as_str().unwrap();
  assert!(said.contains("every browser at") && said.contains("in use"), "{said}");

  // The plan's quota, on a plan that allows more browsers than sessions.
  advertise(&app, &runner, 8).await;
  for _ in 1..ferricheck_server::plans::Plan::Free.limits().max_sessions {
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
  assert_eq!(ended.body["status"], "no_runner", "{}", ended.body);
  assert_eq!(ended.body["endedReason"], "no_runner");
  assert!(
    ended.body["error"].as_str().unwrap().contains("in time"),
    "{}",
    ended.body
  );
  let room = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(room.status, StatusCode::CREATED, "{}", room.body);
}

/// One MCP tool call with an API key: the tool's result.
async fn tool(app: &TestApp, key: &str, name: &str, arguments: Value) -> Value {
  let request = axum::http::Request::builder()
    .method("POST")
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header("authorization", format!("Bearer {key}"))
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("mcp-protocol-version", "2025-06-18")
    .body(axum::body::Body::from(
      json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
              "params": { "name": name, "arguments": arguments } })
      .to_string(),
    ))
    .unwrap();
  let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
  let status = response.status();
  let bytes = http_body_util::BodyExt::collect(response.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  let message: Value = text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .find(|message| message.get("result").is_some() || message.get("error").is_some())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default());
  assert!(message.get("result").is_some(), "{status}: {text}");
  message["result"].clone()
}

/// An agent asking for a session while every browser is taken gets one as
/// soon as a browser frees within its wait, as the CLI does, with one
/// session for all its asks; past its wait it is told to try later.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_s_session_waits_for_a_free_browser(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  let token = key(&app, &acme, "agent", &["sessions:run", "checks:read"]).await;
  advertise(&app, &acme.runner, 0).await;

  let short = tool(
    &app,
    &token,
    "create_session",
    json!({ "project": "web", "kind": "cdp", "location_id": acme.location, "timeout_seconds": 1 }),
  )
  .await;
  assert_eq!(short["isError"], true, "{short}");
  assert!(short.to_string().contains("no_capacity"), "{short}");

  let free_later = async {
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    advertise(&app, &acme.runner, 1).await;
  };
  let ((), waited) = tokio::join!(
    free_later,
    tool(
      &app,
      &token,
      "create_session",
      json!({ "project": "web", "kind": "cdp", "location_id": acme.location, "timeout_seconds": 20 }),
    )
  );
  let session = &waited["structuredContent"];
  assert!(waited["isError"] != true, "{waited}");
  assert!(session["id"].is_string(), "{waited}");
  let open = app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/sessions?status=live", acme.slug),
      &acme.cookie,
    )
    .await;
  assert_eq!(open.body["items"].as_array().unwrap().len(), 1, "{}", open.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_control_plane_ends_what_its_runner_did_not(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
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

/// Whether a session's `can` lists `action` for its reader.
fn may(session: &Value, action: &str) -> bool {
  session["can"].as_array().unwrap().iter().any(|can| can == action)
}

/// A runner that runs sessions claims the location's next job and
/// acknowledges it; returns the job, its token and the task.
async fn host(app: &TestApp, runner: &str) -> (String, String, Value) {
  let (job, token, started) = hosted(app, runner).await;
  (job, token, started["task"].clone())
}

/// A runner claims the location's next job and acknowledges it; returns
/// the job, its token and the whole job, its values included.
async fn hosted(app: &TestApp, runner: &str) -> (String, String, Value) {
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } } } }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let offer = &claimed.body["offers"][0];
  let job = offer["id"].as_str().unwrap().to_owned();
  let token = offer["token"].as_str().unwrap().to_owned();
  let started = app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  (job, token, started.body)
}

/// A person who belongs to `org` with `role`, and their cookie.
async fn join(app: &TestApp, org: &str, email: &str, role: &str) -> String {
  let (cookie, _) = app.signup(email, &format!("{email} own")).await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, $3 FROM organizations o, users u WHERE o.slug = $1 AND u.email = $2",
  )
  .bind(org)
  .bind(email)
  .bind(role)
  .execute(&app.state.db)
  .await
  .unwrap();
  cookie
}

async fn serve(app: &TestApp) -> std::net::SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let router = app.router.clone();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  address
}

type Socket = tokio_tungstenite::WebSocketStream<reqwest::Upgraded>;

async fn socket(url: String, auth: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Socket {
  let client = reqwest::Client::builder().http1_only().build().unwrap();
  ferricheck_core::recording::websocket(auth(client.get(url)))
    .await
    .unwrap()
}

/// The next text message on `socket` within a second, if any.
async fn next_text(socket: &mut Socket) -> Option<String> {
  use futures::StreamExt as _;
  let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
  loop {
    match tokio::time::timeout_at(deadline, socket.next()).await {
      Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => return Some(text.to_string()),
      Ok(Some(Ok(_))) => {},
      Ok(_) | Err(_) => return None,
    }
  }
}

/// The commands the runner's socket receives, skipping the control plane's
/// own messages: stream controls, touches and the size frames are sent at.
async fn runner_heard(runner: &mut Socket) -> Option<Value> {
  while let Some(text) = next_text(runner).await {
    let value: Value = serde_json::from_str(&text).unwrap();
    if value.get("stream").is_none() && value["type"] != "touch" && value["type"] != "view" {
      return Some(value);
    }
  }
  None
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn one_person_drives_at_a_time(pool: PgPool) {
  use futures::SinkExt as _;
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let jordan = join(&app, &acme.slug, "jordan@example.com", "member").await;
  let other = join(&app, &acme.slug, "casey@example.com", "member").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &jordan, input(&acme, "ferridriver")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  assert!(may(&created.body, "drive"), "its starter drives it");

  // A member who did not start it may watch, not drive; the owner, an
  // admin of every project, may take control from anyone.
  let watched = app.get(&format!("{base}/{id}"), &other).await;
  assert!(!may(&watched.body, "drive"), "{}", watched.body);
  assert!(!may(&watched.body, "end"));
  let owned = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert!(may(&owned.body, "drive"));
  assert!(may(&owned.body, "take_over"));
  assert!(!may(&created.body, "take_over"), "a member cannot take it from anyone");
  let refused = app.post(&format!("{base}/{id}/control"), &other, json!({})).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let early = app.post(&format!("{base}/{id}/control"), &jordan, json!({})).await;
  assert_eq!(early.status, StatusCode::CONFLICT, "nothing to drive before it is live");

  // A runner holds it.
  let address = serve(&app).await;
  let (job, token, _) = host(&app, &acme.runner).await;
  let mut runner = socket(format!("http://{address}/runner/v1/sessions/{job}/socket"), |request| {
    request.bearer_auth(&token)
  })
  .await;
  let mut events = app.state.hub.subscribe();
  let live = app.get(&format!("{base}/{id}?waitSeconds=5"), &jordan).await;
  assert_eq!(live.body["status"], "live", "{}", live.body);
  let viewer = |cookie: String| {
    let url = format!(
      "http://{address}/api/v1/orgs/{}/projects/web/sessions/{id}/socket",
      acme.slug
    );
    async move {
      socket(url, |request| {
        request
          .header("cookie", cookie)
          .header("origin", "http://localhost:3000")
      })
      .await
    }
  };
  let mut theirs = viewer(acme.cookie.clone()).await;
  let mut mine = viewer(jordan.clone()).await;
  next_text(&mut theirs).await;
  next_text(&mut mine).await;
  let click = |key: &str| {
    tokio_tungstenite::tungstenite::Message::Text(json!({ "type": "key_down", "key": key }).to_string().into())
  };

  // Nobody's input counts before someone takes control.
  mine.send(click("a")).await.unwrap();
  let notice: Value = serde_json::from_str(&next_text(&mut mine).await.unwrap()).unwrap();
  assert!(notice["message"].as_str().unwrap().contains("take control"), "{notice}");
  assert!(runner_heard(&mut runner).await.is_none());

  let taken = app.post(&format!("{base}/{id}/control"), &jordan, json!({})).await;
  assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
  assert_eq!(taken.body["driver"]["name"], "Salama");
  let published = tokio::time::timeout(std::time::Duration::from_secs(5), async {
    loop {
      let event = events.recv().await.unwrap();
      if event.kind == EventKind::SessionUpdated && event.data.get("driver").is_some() {
        return event;
      }
    }
  })
  .await
  .expect("taking control is published");
  assert_eq!(published.data["sessionId"], id.as_str());
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;

  // The admin's input is refused while Jordan holds control; Jordan's goes.
  theirs.send(click("b")).await.unwrap();
  let notice: Value = serde_json::from_str(&next_text(&mut theirs).await.unwrap()).unwrap();
  assert!(notice["message"].as_str().unwrap().contains("someone else"), "{notice}");
  mine.send(click("c")).await.unwrap();
  assert_eq!(runner_heard(&mut runner).await.unwrap()["key"], "c");

  // Released, it is the admin's to take, and their input goes then.
  let released = app
    .request(Method::DELETE, &format!("{base}/{id}/control"), Some(&jordan), None)
    .await;
  assert_eq!(released.status, StatusCode::OK, "{}", released.body);
  assert!(released.body["driver"].is_null());
  let theirs_now = app.post(&format!("{base}/{id}/control"), &acme.cookie, json!({})).await;
  assert_eq!(theirs_now.status, StatusCode::OK, "{}", theirs_now.body);
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  theirs.send(click("d")).await.unwrap();
  assert_eq!(runner_heard(&mut runner).await.unwrap()["key"], "d");
  mine.send(click("e")).await.unwrap();
  assert!(runner_heard(&mut runner).await.is_none(), "Jordan let go of it");

  // Jordan cannot take it back from an admin; an admin takes it from
  // anyone, and the timeline says so.
  let back = app.post(&format!("{base}/{id}/control"), &jordan, json!({})).await;
  assert_eq!(back.status, StatusCode::CONFLICT, "{}", back.body);
  app
    .request(
      Method::DELETE,
      &format!("{base}/{id}/control"),
      Some(&acme.cookie),
      None,
    )
    .await;
  app.post(&format!("{base}/{id}/control"), &jordan, json!({})).await;
  let over = app.post(&format!("{base}/{id}/control"), &acme.cookie, json!({})).await;
  assert_eq!(over.status, StatusCode::OK, "{}", over.body);
  let timeline = app.get(&format!("{base}/{id}/timeline"), &other).await;
  let kinds: Vec<&str> = timeline.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| item["kind"].as_str().unwrap())
    .collect();
  assert!(kinds.contains(&"control_taken_over"), "{kinds:?}");
  let over = timeline.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|item| item["kind"] == "control_taken_over")
    .unwrap();
  assert_eq!(over["data"]["from"], "Salama", "{over}");
  assert_eq!(kinds.first(), Some(&"opened"));
  assert!(kinds.contains(&"started"), "{kinds:?}");
}

/// Input sent the moment taking control is answered is the new driver's:
/// the live view hears of the change from the event stream a moment later,
/// here never, since no event stream runs.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn input_right_after_taking_control_reaches_the_page(pool: PgPool) {
  use futures::SinkExt as _;
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &acme.cookie, input(&acme, "ferridriver")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let address = serve(&app).await;
  let (job, token, _) = host(&app, &acme.runner).await;
  let mut runner = socket(format!("http://{address}/runner/v1/sessions/{job}/socket"), |request| {
    request.bearer_auth(&token)
  })
  .await;
  let live = app.get(&format!("{base}/{id}?waitSeconds=5"), &acme.cookie).await;
  assert_eq!(live.body["status"], "live", "{}", live.body);
  let url = format!(
    "http://{address}/api/v1/orgs/{}/projects/web/sessions/{id}/socket",
    acme.slug
  );
  let cookie = acme.cookie.clone();
  let mut viewer = socket(url, |request| {
    request
      .header("cookie", cookie)
      .header("origin", "http://localhost:3000")
  })
  .await;
  next_text(&mut viewer).await;

  let taken = app.post(&format!("{base}/{id}/control"), &acme.cookie, json!({})).await;
  assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
  viewer
    .send(tokio_tungstenite::tungstenite::Message::Text(
      json!({ "type": "key_down", "key": "a" }).to_string().into(),
    ))
    .await
    .unwrap();
  assert_eq!(runner_heard(&mut runner).await.unwrap()["key"], "a");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn time_stays_within_the_plan(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);

  // An idle timeout at or above the time limit would never apply.
  for idle in [600, 900] {
    let refused = app
      .post(
        &base,
        &acme.cookie,
        json!({ "locationId": acme.location, "kind": "cdp", "maxSeconds": 600, "idleSeconds": idle }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    assert_eq!(refused.body["error"]["field"], "idleSeconds");
  }
  let created = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "kind": "cdp", "maxSeconds": 600, "idleSeconds": 120 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();

  // A connect URL never outlives the session, started or not.
  let created_at: chrono::DateTime<chrono::Utc> = serde_json::from_value(created.body["createdAt"].clone()).unwrap();
  let expires: chrono::DateTime<chrono::Utc> =
    serde_json::from_value(created.body["connect"]["expiresAt"].clone()).unwrap();
  assert!(
    expires <= created_at + chrono::Duration::seconds(30 + 600),
    "{expires} is past the latest it can end"
  );
  sqlx::query(
    "UPDATE browser_sessions SET status = 'active', started_at = now() - interval '9 minutes' WHERE id = $1::uuid",
  )
  .bind(&id)
  .execute(&pool)
  .await
  .unwrap();
  let fresh = app
    .post(
      &format!("{base}/{id}/connect"),
      &acme.cookie,
      json!({ "ttlSeconds": 3600 }),
    )
    .await;
  assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.body);
  let expires: chrono::DateTime<chrono::Utc> = serde_json::from_value(fresh.body["expiresAt"].clone()).unwrap();
  assert!(
    expires <= chrono::Utc::now() + chrono::Duration::seconds(61),
    "a minute was left, not an hour: {expires}"
  );

  // Extending stays within the plan's longest session (an hour on this plan).
  let extended = app
    .post(&format!("{base}/{id}/extend"), &acme.cookie, json!({ "seconds": 600 }))
    .await;
  assert_eq!(extended.status, StatusCode::OK, "{}", extended.body);
  assert_eq!(extended.body["maxSeconds"], 1200);
  let past = app
    .post(
      &format!("{base}/{id}/extend"),
      &acme.cookie,
      json!({ "seconds": 86_400 }),
    )
    .await;
  assert_eq!(past.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", past.body);
  assert_eq!(past.body["error"]["field"], "seconds");
  assert!(
    past.body["error"]["message"].as_str().unwrap().contains("more"),
    "it says what is left: {}",
    past.body
  );
  let timeline = app.get(&format!("{base}/{id}/timeline"), &acme.cookie).await;
  assert!(
    timeline.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|item| item["kind"] == "extended" && item["data"]["seconds"] == 600),
    "{}",
    timeline.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_are_found_and_ended_by_what_they_carry(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  // More sessions at once than the Free plan holds.
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&acme.slug)
    .execute(&pool)
    .await
    .unwrap();
  advertise(&app, &acme.runner, 8).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let ci = key(&app, &acme, "ci", &["sessions:run"]).await;
  let other = key(&app, &acme, "other", &["sessions:run"]).await;
  let open = |auth: String, body: Value| {
    let (app, base) = (&app, &base);
    async move {
      let created = app.post(base, &auth, body).await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      created.body["id"].as_str().unwrap().to_owned()
    }
  };
  let labelled = |kind: &str, run: &str| json!({ "locationId": acme.location, "kind": kind, "labels": { "ci_run": run, "branch": "main" } });
  let ours = open(ci.clone(), labelled("cdp", "1234")).await;
  let ours_mcp = open(ci.clone(), labelled("mcp", "1234")).await;
  let theirs = open(other.clone(), labelled("cdp", "1234")).await;
  let elsewhere = open(ci.clone(), labelled("cdp", "5678")).await;
  let recording = open(
    acme.cookie.clone(),
    json!({ "locationId": acme.location, "recorder": true, "url": "https://example.com/" }),
  )
  .await;

  let ids = |page: &Value| -> Vec<String> {
    page["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|item| item["id"].as_str().unwrap().to_owned())
      .collect()
  };
  let listed = app.get(&format!("{base}?label=ci_run%3D1234"), &acme.cookie).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(ids(&listed.body), [theirs.clone(), ours_mcp.clone(), ours.clone()]);
  assert_eq!(listed.body["items"][0]["labels"]["ci_run"], "1234");
  let both = app
    .get(
      &format!("{base}?label=ci_run%3D1234&label=branch%3Dmain&kind=mcp"),
      &acme.cookie,
    )
    .await;
  assert_eq!(ids(&both.body), std::slice::from_ref(&ours_mcp));
  let kinds = app.get(&format!("{base}?kind=cdp&kind=mcp"), &acme.cookie).await;
  assert_eq!(ids(&kinds.body).len(), 4, "the recording is a live view");
  let recordings = app.get(&format!("{base}?recorder=true"), &acme.cookie).await;
  assert_eq!(ids(&recordings.body), std::slice::from_ref(&recording));
  assert_eq!(recordings.body["items"][0]["recording"]["style"], "script");
  let not = app.get(&format!("{base}?recorder=false"), &acme.cookie).await;
  assert_eq!(ids(&not.body).len(), 4);
  let mine = app.get(&format!("{base}?startedBy=me"), &other).await;
  assert_eq!(ids(&mine.body), std::slice::from_ref(&theirs));
  let by_me = app.get(&format!("{base}?startedBy=me"), &acme.cookie).await;
  assert_eq!(ids(&by_me.body), std::slice::from_ref(&recording));
  assert_eq!(by_me.body["counts"]["all"], 1);
  assert_eq!(by_me.body["counts"]["live"], 1);
  let location = app
    .get(&format!("{base}?location={}&status=ended", acme.location), &acme.cookie)
    .await;
  assert_eq!(ids(&location.body), Vec::<String>::new());
  assert_eq!(location.body["counts"]["live"], 5, "counts ignore the status filter");

  // Ending by label ends only the caller's own open sessions carrying it.
  let ended = app
    .post(&format!("{base}/end"), &ci, json!({ "labels": { "ci_run": "1234" } }))
    .await;
  assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
  let mut gone: Vec<String> = ended.body["ended"]
    .as_array()
    .unwrap()
    .iter()
    .map(|id| id.as_str().unwrap().to_owned())
    .collect();
  gone.sort();
  let mut expected = vec![ours.clone(), ours_mcp.clone()];
  expected.sort();
  assert_eq!(gone, expected);
  for (id, status) in [(&ours, "cancelled"), (&theirs, "queued"), (&elsewhere, "queued")] {
    let session = app.get(&format!("{base}/{id}"), &acme.cookie).await;
    assert_eq!(session.body["status"], status, "{id}: {}", session.body);
  }
  let none = app.post(&format!("{base}/end"), &ci, json!({ "labels": {} })).await;
  assert_eq!(
    none.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "never every session at once"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retried_open_holds_one_place(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let ci = key(&app, &acme, "ci", &["sessions:run"]).await;
  let mut ids = Vec::new();
  for _ in 0..2 {
    let opened = app
      .request_with(
        Method::POST,
        &base,
        Some(&ci),
        Some(input(&acme, "cdp")),
        &[("idempotency-key", "open-1234")],
      )
      .await;
    assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
    ids.push(opened.body["id"].as_str().unwrap().to_owned());
  }
  assert_eq!(ids[0], ids[1], "the retry is answered with the first session");
  let open: (i64,) = sqlx::query_as("SELECT count(*) FROM browser_sessions WHERE status = 'queued'")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(open.0, 1, "one place of the quota");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recordings_are_sessions(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  for path in ["recordings", "recordings/0192a3b4-0000-7000-8000-000000000000"] {
    let gone = app
      .get(&format!("/api/v1/orgs/{}/projects/web/{path}", acme.slug), &acme.cookie)
      .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{path}: {}", gone.body);
  }
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let without_url = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "recorder": true }),
    )
    .await;
  assert_eq!(
    without_url.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    without_url.body
  );
  assert_eq!(without_url.body["error"]["field"], "url");
  let cdp = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "recorder": true, "kind": "cdp", "url": "https://example.com/" }),
    )
    .await;
  assert_eq!(cdp.status, StatusCode::UNPROCESSABLE_ENTITY, "only a live view records");
  // Recording is how a check is written: a key that runs sessions but
  // cannot write checks cannot record.
  let runs = key(&app, &acme, "runs", &["sessions:run"]).await;
  let refused = app
    .post(
      &base,
      &runs,
      json!({ "locationId": acme.location, "recorder": true, "url": "https://example.com/" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);

  // A recording asks its runner for a plain script, the style a new check
  // starts in, and says so.
  let created = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "recorder": true, "url": "https://example.com/" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["recording"]["style"], "script", "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let (_, _, task) = host(&app, &acme.runner).await;
  assert_eq!(task["type"], "session");
  assert_eq!(task["recorder"], true);
  assert_eq!(task["style"], "script");
  let recording = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert_eq!(recording.body["recording"]["style"], "script");
  let discarded = app
    .post(&format!("{base}/{id}/end"), &acme.cookie, json!({ "discard": true }))
    .await;
  assert_eq!(discarded.status, StatusCode::OK, "{}", discarded.body);
  assert_eq!(discarded.body["status"], "cancelled");
  assert!(
    discarded.body["recording"]["spec"].is_null(),
    "a discarded recording keeps nothing"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_asks_for_a_person(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let ci = key(&app, &acme, "agent", &["sessions:run"]).await;
  let created = app.post(&base, &ci, input(&acme, "mcp")).await;
  let id = created.body["id"].as_str().unwrap().to_owned();
  let asked = app
    .post(
      &format!("{base}/{id}/human"),
      &ci,
      json!({ "instructions": "Sign in with the code sent to the on-call phone" }),
    )
    .await;
  assert_eq!(asked.status, StatusCode::CREATED, "{}", asked.body);
  assert_eq!(asked.body["answer"], "pending");
  assert!(
    asked.body["liveUrl"]
      .as_str()
      .unwrap()
      .ends_with(&format!("/web/sessions/{id}"))
  );
  let request = asked.body["id"].as_str().unwrap().to_owned();
  let shown = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert_eq!(
    shown.body["humanRequest"]["instructions"],
    "Sign in with the code sent to the on-call phone"
  );

  // The agent waits; the owner presses Done.
  let wait = {
    let (app_router, path, ci) = (
      app.router.clone(),
      format!("{base}/{id}/human/{request}?waitSeconds=10"),
      ci.clone(),
    );
    tokio::spawn(async move {
      let request = axum::http::Request::builder()
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {ci}"))
        .body(Body::empty())
        .unwrap();
      let response = app_router.oneshot(request).await.unwrap();
      let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
      serde_json::from_slice::<Value>(&bytes).unwrap()
    })
  };
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  let done = app
    .post(
      &format!("{base}/{id}/human/{request}/answer"),
      &acme.cookie,
      json!({ "answer": "done" }),
    )
    .await;
  assert_eq!(done.status, StatusCode::OK, "{}", done.body);
  let answered = wait.await.unwrap();
  assert_eq!(answered["answer"], "done", "{answered}");
  assert_eq!(answered["answeredBy"], "Salama");
  let cleared = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert!(cleared.body["humanRequest"].is_null());
  let again = app
    .post(
      &format!("{base}/{id}/human/{request}/answer"),
      &acme.cookie,
      json!({ "answer": "gave_up" }),
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT, "answered once");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn webhooks_hear_a_session_end_and_nothing_is_kept_unasked(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let channel = app
    .post(
      &format!("/api/v1/orgs/{}/channels", acme.slug),
      &acme.cookie,
      json!({ "name": "hooks", "config": { "kind": "webhook", "url": "https://hooks.example.com/ferricheck" },
              "events": ["session.started", "session.ended"] }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "kind": "cdp", "record": false, "labels": { "ci_run": "7" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["record"], false);
  let id = created.body["id"].as_str().unwrap();
  let (_, _, task) = host(&app, &acme.runner).await;
  assert!(task.get("replay").is_none(), "nothing is kept: {task}");
  app.post(&format!("{base}/{id}/end"), &acme.cookie, json!({})).await;
  sqlx::query("UPDATE browser_sessions SET status = 'finished' WHERE id = $1::uuid")
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
  let fresh = app
    .post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "kind": "cdp" }),
    )
    .await;
  let fresh_id = fresh.body["id"].as_str().unwrap();
  let ended = app
    .post(&format!("{base}/{fresh_id}/end"), &acme.cookie, json!({}))
    .await;
  assert_eq!(ended.body["status"], "cancelled", "{}", ended.body);
  let sent: Vec<(String, Value)> =
    sqlx::query_as("SELECT event, payload FROM notifications WHERE event LIKE 'session.%' ORDER BY id")
      .fetch_all(&pool)
      .await
      .unwrap();
  let (event, payload) = sent.last().expect("the webhook is told");
  assert_eq!(event, "session.ended");
  assert_eq!(payload["data"]["sessionId"], fresh_id);
  assert_eq!(payload["data"]["endedReason"], "cancelled");
  assert_eq!(payload["data"]["stoppedBy"], "Salama");
  for path in ["replay", "console", "network"] {
    let none = app.get(&format!("{base}/{id}/{path}"), &acme.cookie).await;
    assert_eq!(none.status, StatusCode::NOT_FOUND, "{path}: {}", none.body);
  }
}

/// What a recording's runner reports when the person typed a password into
/// a secret field: the spec reads it from `process.env`, and the value
/// comes in the finish report alone.
fn recorded_with_a_password(end: &str) -> Value {
  json!({
    "end": end,
    "spec": "await page.goto('https://shop.example.com/login');\n\
             await page.getByLabel('Password').fill(process.env.PASSWORD);\n\
             await page.getByLabel('Email').fill('salama@example.com');\n\
             await page.getByLabel('API key').fill('sk-typed-later-1');\n",
    "actions": [
      { "type": "navigate", "url": "https://shop.example.com/login" },
      { "type": "fill", "locator": "getByLabel('Password')", "value": null, "secret": "PASSWORD" },
      { "type": "fill", "locator": "getByLabel('Email')", "value": "salama@example.com" },
      { "type": "fill", "locator": "getByLabel('API key')", "value": "sk-typed-later-1" },
    ],
    "secrets": [{ "name": "PASSWORD", "value": "hunter2-typed" }],
  })
}

/// A secret typed while recording is sealed with the recording and never
/// shown; the Steps tab learns its name and where it was typed. A fill
/// the recorder missed becomes one after, purged from the spec. Use as
/// check saves one as a project secret or lets it go, and only whoever
/// recorded it, or an admin, may.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn secrets_typed_while_recording_stay_sealed(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let record = || {
    app.post(
      &base,
      &acme.cookie,
      json!({ "locationId": acme.location, "recorder": true, "url": "https://shop.example.com/login" }),
    )
  };
  let created = record().await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let (job, token, _) = host(&app, &acme.runner).await;
  let finished = app
    .post(
      &format!("/runner/v1/sessions/{job}/finish"),
      &token,
      recorded_with_a_password("stopped"),
    )
    .await;
  assert_eq!(finished.status, StatusCode::NO_CONTENT, "{}", finished.body);

  let shown = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert!(!shown.body.to_string().contains("hunter2"), "{}", shown.body);
  assert_eq!(
    shown.body["recording"]["secrets"],
    json!([{ "name": "PASSWORD", "field": "Password", "host": "shop.example.com" }])
  );
  assert!(may(&shown.body, "edit_recording") && may(&shown.body, "save_secrets"));
  let (sealed,): (Vec<u8>,) =
    sqlx::query_as("SELECT ciphertext FROM browser_session_secrets WHERE session_id = $1::uuid")
      .bind(&id)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(
    !sealed.windows(6).any(|window| window == b"hunter"),
    "the value is kept sealed"
  );

  // A fill the recorder took for plain text is made a secret afterwards.
  let missed = app
    .post(
      &format!("{base}/{id}/secrets"),
      &acme.cookie,
      json!({ "step": 3, "name": "API_KEY" }),
    )
    .await;
  assert_eq!(missed.status, StatusCode::OK, "{}", missed.body);
  let spec = missed.body["recording"]["spec"].as_str().unwrap();
  assert!(!spec.contains("sk-typed-later-1"), "{spec}");
  assert!(spec.contains("fill(process.env.API_KEY)"), "{spec}");
  assert!(spec.contains("fill('salama@example.com')"), "{spec}");
  assert_eq!(missed.body["recording"]["actions"][3]["secret"], "API_KEY");
  assert!(!missed.body.to_string().contains("sk-typed-later-1"));
  assert_eq!(missed.body["recording"]["secrets"][1]["field"], "API key");
  let taken = app
    .post(
      &format!("{base}/{id}/secrets"),
      &acme.cookie,
      json!({ "step": 2, "name": "PASSWORD" }),
    )
    .await;
  assert_eq!(
    taken.status,
    StatusCode::CONFLICT,
    "another value's name: {}",
    taken.body
  );
  let nothing_typed = app
    .post(
      &format!("{base}/{id}/secrets"),
      &acme.cookie,
      json!({ "step": 0, "name": "URL" }),
    )
    .await;
  assert_eq!(
    nothing_typed.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    nothing_typed.body
  );
  let badly_named = app
    .post(
      &format!("{base}/{id}/secrets"),
      &acme.cookie,
      json!({ "step": 2, "name": "email" }),
    )
    .await;
  assert_eq!(badly_named.status, StatusCode::BAD_REQUEST, "{}", badly_named.body);

  // Someone else in the project neither changes nor saves it.
  let member = join(&app, &acme.slug, "member@example.com", "member").await;
  let other = app.get(&format!("{base}/{id}"), &member).await;
  assert!(!may(&other.body, "edit_recording"), "{}", other.body);
  let refused = app
    .post(&format!("{base}/{id}/secrets/PASSWORD/save"), &member, json!({}))
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);

  // Saved as the project's secret, it is the project's to read and the
  // recording's copy goes.
  let saved = app
    .post(&format!("{base}/{id}/secrets/PASSWORD/save"), &acme.cookie, json!({}))
    .await;
  assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.body);
  assert_eq!(saved.body["name"], "PASSWORD");
  assert_eq!(saved.body["kind"], "secret");
  assert!(!saved.body.to_string().contains("hunter2"), "{}", saved.body);
  let (org_id, variable): (uuid::Uuid, Vec<u8>) =
    sqlx::query_as("SELECT org_id, ciphertext FROM variables WHERE name = 'PASSWORD' AND project_id IS NOT NULL")
      .fetch_one(&pool)
      .await
      .unwrap();
  let opened = app
    .state
    .keys
    .open(org_id, ferricheck_server::crypto::Purpose::Variable, &variable)
    .await
    .unwrap();
  assert_eq!(opened, b"hunter2-typed");
  let discarded = app
    .request(
      Method::DELETE,
      &format!("{base}/{id}/secrets/API_KEY"),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert_eq!(discarded.status, StatusCode::NO_CONTENT, "{}", discarded.body);
  let after = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert_eq!(after.body["recording"]["secrets"], json!([]));
  let audited: Vec<(String,)> =
    sqlx::query_as("SELECT action FROM audit_log WHERE action LIKE 'recording.secret%' ORDER BY id")
      .fetch_all(&pool)
      .await
      .unwrap();
  let audited: Vec<&str> = audited.iter().map(|(action,)| action.as_str()).collect();
  assert_eq!(
    audited,
    [
      "recording.secret_kept",
      "recording.secret_saved",
      "recording.secret_discarded"
    ]
  );

  // A recording that failed keeps no spec, and so none of its secrets.
  let failed = record().await;
  let failed = failed.body["id"].as_str().unwrap().to_owned();
  let (job, token, _) = host(&app, &acme.runner).await;
  let finished = app
    .post(
      &format!("/runner/v1/sessions/{job}/finish"),
      &token,
      recorded_with_a_password("error"),
    )
    .await;
  assert_eq!(finished.status, StatusCode::NO_CONTENT, "{}", finished.body);
  let (kept,): (i64,) = sqlx::query_as("SELECT count(*) FROM browser_session_secrets WHERE session_id = $1::uuid")
    .bind(&failed)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(kept, 0);
}

/// A session given a profile starts from what it holds and writes back
/// what it ended with, so the next starts signed in; one session writes a
/// profile at a time, and a read-only one starts from it meanwhile. The
/// customer's proxy goes with the job by the name of its secret, whose
/// value only the job carries.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn profiles_carry_a_sign_in_from_one_session_to_the_next(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let profiles = format!("/api/v1/orgs/{}/projects/web/browser-profiles", acme.slug);
  let secret = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/variables", acme.slug),
      &acme.cookie,
      json!({ "kind": "secret", "name": "PROXY_LOGIN", "value": "salama:proxy-pass-1" }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
  let plain = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/variables", acme.slug),
      &acme.cookie,
      json!({ "kind": "plain", "name": "PROXY_PLAIN", "value": "salama:shown" }),
    )
    .await;
  assert_eq!(plain.status, StatusCode::CREATED, "{}", plain.body);

  let open = |extra: Value| {
    let mut body = input(&acme, "cdp");
    for (key, value) in extra.as_object().unwrap() {
      body[key] = value.clone();
    }
    app.post(&base, &acme.cookie, body)
  };
  for (extra, field) in [
    (
      json!({ "proxy": { "server": "http://salama:pass@proxy.example.com:8080" } }),
      "proxy.server",
    ),
    (
      json!({ "proxy": { "server": "ftp://proxy.example.com:21" } }),
      "proxy.server",
    ),
    (
      json!({ "proxy": { "server": "http://proxy.example.com" } }),
      "proxy.server",
    ),
    (
      json!({ "proxy": { "server": "http://proxy.example.com:8080", "credentials": "PROXY_PLAIN" } }),
      "proxy.credentials",
    ),
    (
      json!({ "proxy": { "server": "http://proxy.example.com:8080", "credentials": "NOPE" } }),
      "proxy.credentials",
    ),
    (json!({ "profile": "has space" }), "profile"),
  ] {
    let refused = open(extra.clone()).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{extra}: {}",
      refused.body
    );
    assert_eq!(refused.body["error"]["field"], field, "{extra}: {}", refused.body);
  }

  let first = open(json!({ "profile": "shop", "proxy": {
    "server": "socks5://proxy.example.com:1080", "credentials": "PROXY_LOGIN" } }))
  .await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  assert!(!first.body.to_string().contains("proxy-pass-1"), "{}", first.body);
  assert_eq!(first.body["profile"], json!({ "name": "shop", "readOnly": false }));
  assert_eq!(
    first.body["proxy"],
    json!({ "server": "socks5://proxy.example.com:1080", "credentials": "PROXY_LOGIN" })
  );
  let first_id = first.body["id"].as_str().unwrap().to_owned();
  let (job, token, claimed) = hosted(&app, &acme.runner).await;
  assert_eq!(claimed["task"]["saveProfile"], true);
  assert!(
    claimed["task"].get("storageState").is_none(),
    "a new profile starts empty"
  );
  assert_eq!(
    claimed["task"]["proxy"],
    json!({ "scheme": "socks5", "host": "proxy.example.com", "port": 1080, "credentials": "PROXY_LOGIN" })
  );
  assert_eq!(
    claimed["env"],
    json!([{ "name": "PROXY_LOGIN", "value": "salama:proxy-pass-1", "secret": true }]),
    "the job carries the credentials and nothing else"
  );

  let listed = app.get(&profiles, &acme.cookie).await;
  assert_eq!(listed.body["items"][0]["name"], "shop", "{}", listed.body);
  assert_eq!(listed.body["items"][0]["inUseBy"]["sessionId"], first_id.as_str());
  let profile = listed.body["items"][0]["id"].as_str().unwrap().to_owned();
  let across = app
    .get(&format!("/api/v1/orgs/{}/browser-profiles", acme.slug), &acme.cookie)
    .await;
  assert_eq!(across.body["items"][0]["projectSlug"], "web", "{}", across.body);

  let second = open(json!({ "profile": "shop" })).await;
  assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.body);
  assert!(
    second.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("profileReadOnly")
  );
  let reader = open(json!({ "profile": "shop", "profileReadOnly": true })).await;
  assert_eq!(reader.status, StatusCode::CREATED, "{}", reader.body);
  assert_eq!(reader.body["profile"]["readOnly"], true);
  for refused in [
    app
      .post(&format!("{profiles}/{profile}/clear"), &acme.cookie, json!({}))
      .await,
    app
      .request(
        Method::DELETE,
        &format!("{profiles}/{profile}"),
        Some(&acme.cookie),
        None,
      )
      .await,
  ] {
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  }

  let signed_in = json!({ "cookies": [{ "name": "sid", "value": "cookie-value-1", "domain": "shop.example.com",
    "path": "/", "expires": -1, "httpOnly": true, "secure": true, "sameSite": "Lax" }],
    "origins": [{ "origin": "https://shop.example.com", "localStorage": [{ "name": "cart", "value": "3" }] }] });
  let finished = app
    .post(
      &format!("/runner/v1/sessions/{job}/finish"),
      &token,
      json!({ "end": "stopped", "profileState": signed_in }),
    )
    .await;
  assert_eq!(finished.status, StatusCode::NO_CONTENT, "{}", finished.body);
  let saved = app.get(&profiles, &acme.cookie).await;
  let shop = &saved.body["items"][0];
  assert!(shop["inUseBy"].is_null(), "{}", saved.body);
  assert_eq!(shop["summary"]["cookies"], 1, "{}", saved.body);
  assert_eq!(shop["summary"]["origins"], 1);
  assert!(shop["savedAt"].is_string());
  assert!(!saved.body.to_string().contains("cookie-value-1"), "{}", saved.body);
  let (sealed,): (Vec<u8>,) = sqlx::query_as("SELECT ciphertext FROM browser_profiles WHERE id = $1::uuid")
    .bind(&profile)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(
    !String::from_utf8_lossy(&sealed).contains("cookie-value-1"),
    "sealed at rest"
  );

  // The read-only session was opened second; the next writer starts from
  // what the first wrote back.
  let (_, _, reading) = hosted(&app, &acme.runner).await;
  assert_eq!(reading["task"]["saveProfile"], false);
  let next = open(json!({ "profile": "shop" })).await;
  assert_eq!(next.status, StatusCode::CREATED, "{}", next.body);
  let (_, _, resumed) = hosted(&app, &acme.runner).await;
  assert_eq!(resumed["task"]["storageState"], signed_in);
  assert_eq!(resumed["task"]["saveProfile"], true);
  let next_id = next.body["id"].as_str().unwrap();
  let ended = app
    .post(
      &format!("{base}/{next_id}/end"),
      &acme.cookie,
      json!({ "discard": true }),
    )
    .await;
  assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);

  let renamed = app
    .request(
      Method::PATCH,
      &format!("{profiles}/{profile}"),
      Some(&acme.cookie),
      Some(json!({ "name": "shop-admin" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["name"], "shop-admin");
  let cleared = app
    .post(&format!("{profiles}/{profile}/clear"), &acme.cookie, json!({}))
    .await;
  assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
  assert_eq!(cleared.body["size"], 0);
  assert_eq!(cleared.body["summary"]["cookies"], 0);

  // The plan bounds how many an organization keeps.
  let max = ferricheck_server::plans::limits("free").max_browser_profiles;
  for n in 1..max {
    let made = app
      .post(&profiles, &acme.cookie, json!({ "name": format!("p{n}") }))
      .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  }
  let over = app.post(&profiles, &acme.cookie, json!({ "name": "one-more" })).await;
  assert_eq!(over.status, StatusCode::CONFLICT, "{}", over.body);
  let deleted = app
    .request(
      Method::DELETE,
      &format!("{profiles}/{profile}"),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);

  let audited: Vec<(String,)> = sqlx::query_as("SELECT action FROM audit_log WHERE action LIKE 'browser_profile.%'")
    .fetch_all(&pool)
    .await
    .unwrap();
  let actions: Vec<&str> = audited.iter().map(|(action,)| action.as_str()).collect();
  for action in [
    "browser_profile.created",
    "browser_profile.renamed",
    "browser_profile.cleared",
    "browser_profile.deleted",
  ] {
    assert!(actions.contains(&action), "{actions:?}");
  }
}

/// A session leaves through a tunnel or a proxy, and starts from a browser
/// file or a profile, never both of either.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_takes_one_way_out_and_one_starting_state(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let file = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/browser-files", acme.slug),
      &acme.cookie,
      json!({ "kind": "storage_state", "name": "signed-in", "content": "{\"cookies\":[],\"origins\":[]}" }),
    )
    .await;
  assert_eq!(file.status, StatusCode::CREATED, "{}", file.body);
  let mut both = input(&acme, "cdp");
  both["browserFile"] = json!("signed-in");
  both["profile"] = json!("shop");
  let refused = app.post(&base, &acme.cookie, both).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "profile");
  let mut out = input(&acme, "cdp");
  out["tunnelId"] = json!("0192a3b4-0000-7000-8000-000000000000");
  out["proxy"] = json!({ "server": "http://proxy.example.com:3128" });
  let refused = app.post(&base, &acme.cookie, out).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "proxy");
}

/// A database whose notifications can be refused: every connection made
/// after this finds `trap.pg_notify` before Postgres's own, which refuses
/// a payload holding a marker in `trap.refused` and passes the rest on.
/// Answers a pool whose connections all see it.
async fn refusing_notifications(pool: &PgPool) -> PgPool {
  for statement in [
    "CREATE SCHEMA trap",
    "CREATE TABLE trap.refused (marker text NOT NULL)",
    "CREATE FUNCTION trap.pg_notify(channel text, payload text) RETURNS void LANGUAGE plpgsql AS $$
     BEGIN
       IF EXISTS (SELECT 1 FROM trap.refused WHERE strpos(payload, marker) > 0) THEN
         RAISE EXCEPTION 'the notification was refused';
       END IF;
       PERFORM pg_catalog.pg_notify(channel, payload);
     END $$",
  ] {
    sqlx::query(statement).execute(pool).await.unwrap();
  }
  sqlx::query(
    "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET search_path = trap, pg_catalog, public', current_database()); END $$",
  )
  .execute(pool)
  .await
  .unwrap();
  sqlx::postgres::PgPoolOptions::new()
    .max_connections(8)
    .connect_with((*pool.connect_options()).clone())
    .await
    .unwrap()
}

async fn refuse(pool: &PgPool, marker: &str) {
  sqlx::query("INSERT INTO trap.refused (marker) VALUES ($1)")
    .bind(marker)
    .execute(pool)
    .await
    .unwrap();
}

/// Marking a session starting and telling those watching it happen
/// together: when the news cannot go out, the session was never starting,
/// and it fails saying why, which is told.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_starts_with_its_news_or_not_at_all(pool: PgPool) {
  let pool = refusing_notifications(&pool).await;
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let claimed = app
    .post(
      "/runner/v1/claim",
      &acme.runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": {
        "kinds": ["session"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 4, "free": 4 } } } }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let job = claimed.body["offers"][0]["id"].as_str().unwrap().to_owned();
  let token = claimed.body["offers"][0]["token"].as_str().unwrap().to_owned();

  for statement in [
    "CREATE TABLE trap.statuses (status text NOT NULL, at timestamptz NOT NULL DEFAULT clock_timestamp())",
    "CREATE FUNCTION trap.kept() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN INSERT INTO trap.statuses (status) VALUES (NEW.status); RETURN NEW; END $$",
    "CREATE TRIGGER kept AFTER UPDATE OF status ON browser_sessions FOR EACH ROW EXECUTE FUNCTION trap.kept()",
  ] {
    sqlx::query(statement).execute(&pool).await.unwrap();
  }
  refuse(&pool, "\"status\":\"starting\"").await;
  let started = app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  assert!(!started.status.is_success(), "{} {}", started.status, started.body);
  let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM trap.statuses ORDER BY at")
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(statuses, ["failed"], "never starting with nobody told");
  let session = app.get(&format!("{base}/{id}"), &acme.cookie).await;
  assert!(
    session.body["error"]
      .as_str()
      .is_some_and(|error| error.contains("could not be started")),
    "{}",
    session.body
  );
}

/// A storage state saved for a waiting request, and the news that answers
/// it, happen together: when the news cannot go out, no file is left saved
/// that the person who asked never heard of.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_saved_state_is_kept_with_its_news_or_not_at_all(pool: PgPool) {
  let pool = refusing_notifications(&pool).await;
  let app = TestApp::new(pool.clone());
  let acme = org(&app, "salama@example.com", "Acme").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &acme.cookie, input(&acme, "cdp")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let (job, token, _) = host(&app, &acme.runner).await;
  let request = uuid::Uuid::now_v7();
  sqlx::query("UPDATE browser_sessions SET status = 'active', state_request = $2 WHERE id = $1::uuid")
    .bind(&id)
    .bind(json!({ "id": request, "name": "signed-in", "replace": false }))
    .execute(&pool)
    .await
    .unwrap();

  refuse(&pool, "stateSaved").await;
  let saved = app
    .post(
      &format!("/runner/v1/sessions/{job}/state"),
      &token,
      json!({ "request": request, "state": { "cookies": [], "origins": [] } }),
    )
    .await;
  assert!(saved.status.is_server_error(), "{} {}", saved.status, saved.body);
  let files: i64 = sqlx::query_scalar("SELECT count(*) FROM browser_files WHERE name = 'signed-in'")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(files, 0, "the file went with the news");
}

/// Whether `socket` closes within five seconds.
async fn closes(socket: &mut Socket) -> bool {
  use futures::StreamExt as _;
  let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
  loop {
    match tokio::time::timeout_at(deadline, socket.next()).await {
      Ok(None | Some(Err(_) | Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) => return true,
      Ok(Some(Ok(_))) => {},
      Err(_) => return false,
    }
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_open_live_view_ends_when_the_allowlist_or_the_viewer_s_access_changes(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let acme = org(&app, "salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(&acme.slug)
    .execute(&app.state.db)
    .await
    .unwrap();
  let jordan = join(&app, &acme.slug, "jordan@example.com", "member").await;
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &jordan, input(&acme, "ferridriver")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let address = serve(&app).await;
  let (job, token, _) = host(&app, &acme.runner).await;
  let _runner = socket(format!("http://{address}/runner/v1/sessions/{job}/socket"), |request| {
    request.bearer_auth(&token)
  })
  .await;
  let live = app.get(&format!("{base}/{id}?waitSeconds=5"), &jordan).await;
  assert_eq!(live.body["status"], "live", "{}", live.body);
  let viewer = |cookie: String| {
    let url = format!(
      "http://{address}/api/v1/orgs/{}/projects/web/sessions/{id}/socket",
      acme.slug
    );
    async move {
      socket(url, |request| {
        request
          .header("cookie", cookie)
          .header("origin", "http://localhost:3000")
      })
      .await
    }
  };

  // The member is removed while watching: their socket ends.
  let mut theirs = viewer(jordan.clone()).await;
  next_text(&mut theirs).await;
  let user: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'jordan@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let removed = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/members/{user}", acme.slug),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  assert!(closes(&mut theirs).await, "a removed member's live view stays open");

  // The owner's own socket ends once the allowlist leaves out where it
  // connected from.
  let mut mine = viewer(acme.cookie.clone()).await;
  next_text(&mut mine).await;
  let saved = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{}/network", acme.slug),
      Some(&acme.cookie),
      Some(json!({ "entries": [{ "cidr": "203.0.113.0/24" }], "confirm": true })),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert!(closes(&mut mine).await, "a live view from outside the list stays open");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_admin_demoted_while_driving_a_colleague_s_session_stops_driving_it(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  ferricheck_server::engine::spawn_hub(&app.state);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let jordan = join(&app, &acme.slug, "jordan@example.com", "member").await;
  let lead = join(&app, &acme.slug, "lead@example.com", "admin").await;
  let lead_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'lead@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  advertise(&app, &acme.runner, 4).await;
  let base = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let created = app.post(&base, &jordan, input(&acme, "ferridriver")).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  let address = serve(&app).await;
  let (job, token, _) = host(&app, &acme.runner).await;
  let _runner = socket(format!("http://{address}/runner/v1/sessions/{job}/socket"), |request| {
    request.bearer_auth(&token)
  })
  .await;
  let live = app.get(&format!("{base}/{id}?waitSeconds=5"), &jordan).await;
  assert_eq!(live.body["status"], "live", "{}", live.body);
  let shown = app.get(&format!("{base}/{id}"), &lead).await;
  assert!(
    may(&shown.body, "drive"),
    "an admin drives anyone's session: {}",
    shown.body
  );
  let url = format!(
    "http://{address}/api/v1/orgs/{}/projects/web/sessions/{id}/socket",
    acme.slug
  );
  let mut theirs = socket(url.clone(), |request| {
    request
      .header("cookie", lead.clone())
      .header("origin", "http://localhost:3000")
  })
  .await;
  next_text(&mut theirs).await;
  let mut starter = socket(url, |request| {
    request
      .header("cookie", jordan.clone())
      .header("origin", "http://localhost:3000")
  })
  .await;
  next_text(&mut starter).await;

  // Demoted to member, the admin may only watch a colleague's session: the
  // socket opened to drive it ends.
  let demoted = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{}/members/{lead_id}", acme.slug),
      Some(&acme.cookie),
      Some(json!({ "role": "member" })),
    )
    .await;
  assert_eq!(demoted.status, StatusCode::NO_CONTENT, "{}", demoted.body);
  assert!(closes(&mut theirs).await, "the demoted admin still drives");
  assert!(!closes(&mut starter).await, "the session's own starter keeps it");
}

#[test]
fn an_access_change_naming_someone_else_concerns_no_other_socket() {
  let me = uuid::Uuid::now_v7();
  let key = uuid::Uuid::now_v7();
  let holder = |user: Option<uuid::Uuid>, key: Option<uuid::Uuid>| ferricheck_server::auth::Holder {
    org: uuid::Uuid::nil(),
    project: uuid::Uuid::nil(),
    minter: ferricheck_server::auth::Minter {
      user,
      key,
      grant: None,
      job: None,
    },
    session: None,
    ip: None,
    network_exempt: false,
    drives: None,
  };
  let person = holder(Some(me), None);
  let keyed = holder(None, Some(key));
  let other = uuid::Uuid::now_v7().to_string();
  assert!(!person.concerned(&json!({ "userId": other })));
  assert!(person.concerned(&json!({ "userId": me.to_string() })));
  assert!(!keyed.concerned(&json!({ "keyId": other })));
  assert!(keyed.concerned(&json!({ "keyId": key.to_string() })));
  assert!(
    !keyed.concerned(&json!({ "userId": me.to_string() })),
    "a member's change is not a key's"
  );
  // Anything naming no one (a role, a project's access, the allowlist) may
  // concern everyone.
  for data in [json!({}), json!({ "roleId": other })] {
    assert!(person.concerned(&data) && keyed.concerned(&data), "{data}");
  }
}
