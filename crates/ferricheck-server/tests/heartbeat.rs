#![cfg(test)]
//! The operator's dead-man's switch hears from the platform only when a
//! scheduled run of the operator's organization passed and the notifier
//! delivered the ping, so its silence says that one of them stopped.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::StatusCode;
use axum::routing::get;
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// A dead-man's switch that counts its pings, or answers 500.
async fn switch(broken: bool) -> (String, Arc<AtomicUsize>) {
  let pings = Arc::new(AtomicUsize::new(0));
  let counted = pings.clone();
  let router = axum::Router::new().route(
    "/ping/{key}",
    get(move || async move {
      counted.fetch_add(1, Ordering::SeqCst);
      if broken {
        (StatusCode::INTERNAL_SERVER_ERROR, "down")
      } else {
        (StatusCode::OK, "OK")
      }
    }),
  );
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (format!("http://{address}/ping/key"), pings)
}

struct Org {
  id: Uuid,
  check: Uuid,
  location: Uuid,
}

/// An organization named `name` with an HTTP check at one location.
async fn org(app: &TestApp, email: &str, name: &str) -> Org {
  let (cookie, slug) = app.signup(email, name).await;
  let (location, _) = app.location(&cookie, &slug).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/checks"),
      &cookie,
      json!({ "name": "Sign-in page", "kind": "http", "intervalSeconds": 60,
              "config": { "url": "https://example.com/sign-in" }, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  Org {
    id: sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
      .fetch_one(&app.state.db)
      .await
      .unwrap(),
    check: check.body["id"].as_str().unwrap().parse().unwrap(),
    location: location.parse().unwrap(),
  }
}

async fn run(app: &TestApp, org: &Org, trigger: Trigger, status: RunStatus) {
  record_run(
    &app.state,
    RunInput {
      org_id: org.id,
      check_id: org.check,
      location_id: org.location,
      runner_id: None,
      job_id: None,
      trigger,
      attempt: u16::from(trigger == Trigger::Retry),
      delivery: 0,
      retry_of: None,
      judged_location_id: None,
      missed_deadline: false,
      report: RunReport {
        status,
        started_at: Utc::now(),
        duration_ms: 120,
        error: status
          .is_failure()
          .then(|| "Expected status code equals 200, got 503".to_owned()),
        cause: None,
        detail: RunDetail::default(),
        artifacts: Vec::new(),
        trace: None,
        browser: None,
        results: None,
      },
    },
  )
  .await
  .unwrap();
}

async fn heartbeats(pool: &PgPool) -> Vec<(String, i16)> {
  sqlx::query!("SELECT status, attempts FROM notifications WHERE event = 'operator.heartbeat' ORDER BY id")
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.status, row.attempts))
    .collect()
}

fn operator(url: String) -> impl FnOnce(&mut ferricheck_server::ServerConfig) {
  move |config| {
    config.operator_org = Some("ops".to_owned());
    config.operator_heartbeat_url = Some(url.parse().unwrap());
    // The stand-in switch listens on loopback.
    config.allow_private_egress = true;
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_passing_scheduled_run_of_the_operator_pings_the_switch(pool: PgPool) {
  let (url, pings) = switch(false).await;
  let app = TestApp::with(pool.clone(), operator(url));
  let ops = org(&app, "salama@example.com", "Ops").await;
  let customer = org(&app, "customer@example.com", "Customer").await;

  // Nothing that fails to prove the platform works pings it: a failed run,
  // a run someone asked for, or another organization's run.
  run(&app, &ops, Trigger::Schedule, RunStatus::Failed).await;
  run(&app, &ops, Trigger::Manual, RunStatus::Passed).await;
  run(&app, &ops, Trigger::Api, RunStatus::Passed).await;
  run(&app, &customer, Trigger::Schedule, RunStatus::Passed).await;
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  assert_eq!(heartbeats(&pool).await, []);
  assert_eq!(pings.load(Ordering::SeqCst), 0);

  // A scheduled pass does, through the notifier, once a minute at most.
  run(&app, &ops, Trigger::Schedule, RunStatus::Passed).await;
  run(&app, &ops, Trigger::Retry, RunStatus::Passed).await;
  assert_eq!(heartbeats(&pool).await, [("pending".to_owned(), 0)]);
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  assert_eq!(heartbeats(&pool).await, [("sent".to_owned(), 1)]);
  assert_eq!(pings.load(Ordering::SeqCst), 1);

  // Once the last heartbeat is more than a minute old (here, gone), the
  // next pass pings again; a degraded run passed too.
  sqlx::query!("DELETE FROM notifications WHERE event = 'operator.heartbeat'")
    .execute(&pool)
    .await
    .unwrap();
  run(&app, &ops, Trigger::Schedule, RunStatus::Degraded).await;
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  assert_eq!(pings.load(Ordering::SeqCst), 2);

  // Heartbeats are the operator's, not deliveries of the organization's.
  let session = app
    .request(
      axum::http::Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await
    .set_cookie
    .unwrap();
  let log = app.get("/api/v1/orgs/ops/deliveries", &session).await;
  assert_eq!(log.status, StatusCode::OK, "{}", log.body);
  let events: Vec<&str> = log.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| item["event"].as_str().unwrap())
    .collect();
  assert_eq!(events, ["resolved", "opened"], "{}", log.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_heartbeat_the_switch_refused_is_not_sent_late(pool: PgPool) {
  let (url, pings) = switch(true).await;
  let app = TestApp::with(pool.clone(), operator(url));
  let ops = org(&app, "salama@example.com", "Ops").await;
  run(&app, &ops, Trigger::Schedule, RunStatus::Passed).await;
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  assert_eq!(pings.load(Ordering::SeqCst), 1);
  assert_eq!(heartbeats(&pool).await, [("failed".to_owned(), 1)]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn without_a_heartbeat_url_nothing_is_queued(pool: PgPool) {
  let app = TestApp::with(pool.clone(), |config| {
    config.operator_org = Some("ops".to_owned());
  });
  let ops = org(&app, "salama@example.com", "Ops").await;
  run(&app, &ops, Trigger::Schedule, RunStatus::Passed).await;
  assert_eq!(heartbeats(&pool).await, []);
}
