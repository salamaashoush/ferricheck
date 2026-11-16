//! Share links: a run, a suite run, an incident or a session's recording
//! opened by someone outside the organization, read only, through the
//! same routes the signed-in page reads and nothing else of the project.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;

/// A check of `org`'s that ran once and failed, and its run's id.
async fn failed_run(app: &TestApp, cookie: &str, org: &str) -> (String, String) {
  let (location, runner) = app.location(cookie, org).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      cookie,
      json!({ "name": "Checkout API", "kind": "http", "intervalSeconds": 300, "enabled": false,
              "config": { "url": "https://shop.example.com/health" }, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let check = check.body["id"].as_str().unwrap().to_owned();
  let ran = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/{check}/run"),
      cookie,
      json!({}),
    )
    .await;
  assert!(ran.status.is_success(), "{}", ran.body);
  let started = app.start_jobs(&runner, 1).await;
  let reported = app
    .post(
      &format!("/runner/v1/jobs/{}/report", started[0].id),
      &started[0].token,
      json!({ "status": "failed", "startedAt": "2026-11-15T10:00:00Z", "durationMs": 120,
              "error": "expected status 200, got 503" }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let runs = app.get(&format!("/api/v1/orgs/{org}/projects/web/runs"), cookie).await;
  let run = runs.body["items"][0]["id"].as_str().unwrap().to_owned();
  (check, run)
}

/// The link's cookie, as a browser holding only it would send it.
fn share_cookie(opened: &common::Response) -> String {
  let header = opened.headers["set-cookie"].to_str().unwrap().to_owned();
  assert!(header.contains("HttpOnly"), "{header}");
  assert!(header.contains("Path=/api"), "{header}");
  header.split(';').next().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_shared_run_reads_as_the_signed_in_page_and_nothing_more(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (check, run) = failed_run(&app, &cookie, &org).await;
  let links = format!("/api/v1/orgs/{org}/projects/web/share-links");

  let too_long = app
    .post(
      &links,
      &cookie,
      json!({ "kind": "run", "objectId": run, "expiresInDays": 8 }),
    )
    .await;
  assert_eq!(too_long.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", too_long.body);
  assert_eq!(too_long.body["error"]["field"], "expiresInDays");
  let elsewhere = app
    .post(&links, &cookie, json!({ "kind": "incident", "objectId": run }))
    .await;
  assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", elsewhere.body);

  let made = app
    .post(
      &links,
      &cookie,
      json!({ "kind": "run", "objectId": run, "expiresInDays": 3 }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let url = made.body["url"].as_str().unwrap().to_owned();
  let token = url.rsplit('/').next().unwrap().to_owned();
  assert!(url.contains("/shared/fcsh_"), "{url}");
  let id = made.body["id"].as_str().unwrap().to_owned();
  let listed = app.get(&links, &cookie).await;
  assert_eq!(listed.body["items"][0]["createdBy"], "Salama", "{}", listed.body);
  assert_eq!(listed.body["items"][0]["title"], "Checkout API");
  assert_eq!(listed.body["items"][0]["status"], "active");
  assert!(listed.body["items"][0].get("url").is_none(), "the token is shown once");
  let (hash,): (Vec<u8>,) = sqlx::query_as("SELECT token_hash FROM share_links WHERE id = $1::uuid")
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(!String::from_utf8_lossy(&hash).contains(&token), "kept hashed");

  let opened = app
    .request(Method::GET, &format!("/api/v1/shared?token={token}"), None, None)
    .await;
  assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
  assert_eq!(opened.body["kind"], "run");
  assert_eq!(opened.body["project"]["slug"], "web");
  assert_eq!(opened.body["sharedBy"], "Salama");
  let shared = share_cookie(&opened);

  // The run reads exactly as its signed-in page reads it.
  let path = format!("/api/v1/orgs/{org}/projects/web/runs/{run}");
  let as_member = app.get(&path, &cookie).await;
  let as_stranger = app.get(&path, &shared).await;
  assert_eq!(as_stranger.status, StatusCode::OK, "{}", as_stranger.body);
  assert_eq!(as_stranger.body, as_member.body);
  for route in ["context", "network", "tests"] {
    let member = app.get(&format!("{path}/{route}"), &cookie).await;
    let read = app.get(&format!("{path}/{route}"), &shared).await;
    assert_eq!((read.status, read.body), (member.status, member.body), "{route}");
  }
  // Nothing else of the project, nor any write.
  for refused in [
    format!("/api/v1/orgs/{org}/projects/web/checks/{check}"),
    format!("/api/v1/orgs/{org}/projects/web/runs"),
    format!("/api/v1/orgs/{org}/projects/web"),
    format!("/api/v1/orgs/{org}"),
    format!("/api/v1/orgs/{org}/projects/web/share-links"),
  ] {
    let read = app.get(&refused, &shared).await;
    assert_eq!(read.status, StatusCode::UNAUTHORIZED, "{refused}: {}", read.body);
  }
  let diagnose = app.post(&format!("{path}/diagnose"), &shared, json!({})).await;
  assert_eq!(diagnose.status, StatusCode::UNAUTHORIZED, "{}", diagnose.body);

  // A person signed in elsewhere reads it through the link too.
  let (stranger, _) = app.signup("salama+globex@example.com", "Globex").await;
  let both = format!("{stranger}; {shared}");
  assert_eq!(app.get(&path, &both).await.status, StatusCode::OK);
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/web/runs"), &both)
      .await
      .status,
    StatusCode::NOT_FOUND
  );

  let revoked = app
    .request(Method::DELETE, &format!("{links}/{id}"), Some(&cookie), None)
    .await;
  assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.body);
  assert_eq!(revoked.body["status"], "revoked");
  assert_eq!(app.get(&path, &shared).await.status, StatusCode::UNAUTHORIZED);
  let again = app
    .request(Method::GET, &format!("/api/v1/shared?token={token}"), None, None)
    .await;
  assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);

  let audited: Vec<(String,)> = sqlx::query_as("SELECT action FROM audit_log WHERE action LIKE 'share_link.%'")
    .fetch_all(&pool)
    .await
    .unwrap();
  let actions: Vec<&str> = audited.iter().map(|(action,)| action.as_str()).collect();
  for action in ["share_link.created", "share_link.opened", "share_link.revoked"] {
    assert!(actions.contains(&action), "{actions:?}");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_link_stops_at_its_expiry_and_shares_only_what_is_finished(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let links = format!("/api/v1/orgs/{org}/projects/web/share-links");
  let incident = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Checkout is down" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  let incident = incident.body["id"].as_str().unwrap().to_owned();
  let made = app
    .post(&links, &cookie, json!({ "kind": "incident", "objectId": incident }))
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let token = made.body["url"]
    .as_str()
    .unwrap()
    .rsplit('/')
    .next()
    .unwrap()
    .to_owned();
  let days = (chrono::DateTime::parse_from_rfc3339(made.body["expiresAt"].as_str().unwrap()).unwrap()
    - chrono::Utc::now().fixed_offset())
  .num_hours();
  assert!((6 * 24..=7 * 24).contains(&days), "seven days by default: {days} hours");
  let opened = app
    .request(Method::GET, &format!("/api/v1/shared?token={token}"), None, None)
    .await;
  let shared = share_cookie(&opened);
  let path = format!("/api/v1/orgs/{org}/projects/web/incidents/{incident}");
  let read: Value = app.get(&path, &shared).await.body;
  assert_eq!(read["title"], "Checkout is down", "{read}");
  let comment = app
    .post(&format!("{path}/comments"), &shared, json!({ "body": "hello" }))
    .await;
  assert_eq!(comment.status, StatusCode::UNAUTHORIZED, "{}", comment.body);

  sqlx::query("UPDATE share_links SET expires_at = now() - interval '1 second'")
    .execute(&pool)
    .await
    .unwrap();
  assert_eq!(app.get(&path, &shared).await.status, StatusCode::UNAUTHORIZED);
  let listed = app.get(&links, &cookie).await;
  assert_eq!(listed.body["items"][0]["status"], "expired", "{}", listed.body);

  // An open session has no recording to share yet.
  let (location, runner) = app.location(&cookie, &org).await;
  let _ = runner;
  sqlx::query(
    "INSERT INTO browser_sessions (org_id, project_id, location_id, kind, status, max_seconds, idle_seconds,
                                   started_via)
     SELECT o.id, p.id, $1::uuid, 'cdp', 'active', 600, 60, 'session'
     FROM organizations o JOIN projects p ON p.org_id = o.id WHERE o.slug = $2",
  )
  .bind(&location)
  .bind(&org)
  .execute(&pool)
  .await
  .unwrap();
  let (session,): (uuid::Uuid,) = sqlx::query_as("SELECT id FROM browser_sessions")
    .fetch_one(&pool)
    .await
    .unwrap();
  let live = app
    .post(&links, &cookie, json!({ "kind": "session", "objectId": session }))
    .await;
  assert_eq!(live.status, StatusCode::CONFLICT, "{}", live.body);
}
