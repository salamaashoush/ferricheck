#![cfg(test)]

//! The latency histograms `/metrics` carries: what each records and that
//! its labels stay bounded.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn requests_claims_deliveries_and_pools_are_timed(pool: PgPool) {
  // The one recorder this test binary installs.
  let handle = ferricheck_server::api::health::recorder()
    .unwrap()
    .install_recorder()
    .unwrap();
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  assert_eq!(
    app.get(&format!("/api/v1/orgs/{org}/checks"), &cookie).await.status,
    StatusCode::OK
  );
  let missing = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/checks/{}", uuid::Uuid::now_v7()),
      &cookie,
    )
    .await;
  assert_eq!(missing.status, StatusCode::NOT_FOUND);

  let (location, runner) = app.location(&cookie, &org).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 300, "enabled": false,
              "config": { "url": "https://example.com/health" }, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();
  let ran = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/{id}/run"),
      &cookie,
      json!({}),
    )
    .await;
  assert!(ran.status.is_success(), "{}", ran.body);
  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": {
        "kinds": ["run"], "browsers": [], "browsersProbed": true, "os": "linux", "arch": "x86_64",
        "slots": { "cpu": { "total": 1, "free": 1 }, "browser": { "total": 1, "free": 0 } },
        "labels": [], "isolation": "process" } }),
    )
    .await;
  assert_eq!(claimed.body["offers"].as_array().unwrap().len(), 1, "{}", claimed.body);

  // A webhook delivered at once.
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let hook = listener.local_addr().unwrap();
  tokio::spawn(async move {
    axum::serve(
      listener,
      axum::Router::new().route("/hook", axum::routing::post(|| async { StatusCode::OK })),
    )
    .await
    .unwrap();
  });
  let channel = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Hook", "config": { "kind": "webhook", "url": format!("http://{hook}/hook") } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  sqlx::query(
    "INSERT INTO notifications (org_id, channel_id, event, payload)
     SELECT o.id, $2, 'run.failed', '{}' FROM organizations o WHERE o.slug = $1",
  )
  .bind(&org)
  .bind(channel.body["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap())
  .execute(&app.state.db)
  .await
  .unwrap();
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  ferricheck_server::api::health::probe_once(&app.state).await;
  tokio::time::sleep(Duration::from_millis(50)).await;

  let text = handle.render();
  for series in [
    r#"ferricheck_http_request_duration_seconds_bucket{method="GET",route="/api/v1/orgs/{org}/checks",status="2xx",le="0.005"}"#,
    r#"ferricheck_http_request_duration_seconds_count{method="GET",route="/api/v1/orgs/{org}/projects/{project}/checks/{id}",status="4xx"}"#,
    r#"ferricheck_claim_wait_seconds_count{outcome="offered"}"#,
    r#"ferricheck_job_queue_age_seconds_count{kind="run"}"#,
    r#"ferricheck_notification_delay_seconds_count{urgency="event"}"#,
    r#"ferricheck_database_pool_wait_seconds_count{pool="api"}"#,
    r#"ferricheck_database_pool_wait_seconds_count{pool="background"}"#,
  ] {
    assert!(text.contains(series), "no {series} in\n{text}");
  }
  assert!(!text.contains(&org), "a raw path became a label:\n{text}");
}
