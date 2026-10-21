#![cfg(test)]

mod common;

use axum::http::StatusCode;
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

struct Setup {
  app: TestApp,
  org: Uuid,
  check: Uuid,
  locations: [Uuid; 2],
}

/// An HTTP check at two locations with the given extra settings.
async fn setup(pool: PgPool, settings: serde_json::Value) -> Setup {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &slug).await;
  let (first, _) = app.location(&cookie, &slug).await;
  let second = app
    .post(
      &format!("/api/v1/orgs/{slug}/locations"),
      &cookie,
      json!({ "name": "Branch office" }),
    )
    .await;
  assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
  let second = second.body["id"].as_str().unwrap().to_owned();
  let mut body = json!({ "projectId": project, "name": "Health", "kind": "http", "intervalSeconds": 60,
    "config": { "url": "https://example.com/health" }, "locations": [first, second] });
  body
    .as_object_mut()
    .unwrap()
    .extend(settings.as_object().unwrap().clone());
  let check = app.post(&format!("/api/v1/orgs/{slug}/checks"), &cookie, body).await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Setup {
    org,
    check: check.body["id"].as_str().unwrap().parse().unwrap(),
    locations: [first.parse().unwrap(), second.parse().unwrap()],
    app,
  }
}

async fn fail_at(setup: &Setup, location: Uuid) -> Option<Uuid> {
  record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: location,
      job_id: None,
      trigger: Trigger::Schedule,
      attempt: 0,
      retry_of: None,
      report: RunReport {
        status: RunStatus::Failed,
        started_at: Utc::now(),
        duration_ms: 120,
        error: Some("Expected status code equals 200, got 503".to_owned()),
        detail: RunDetail::default(),
        artifacts: Vec::new(),
      },
    },
  )
  .await
  .unwrap()
  .opened_incident
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_waits_for_its_location_quorum(pool: PgPool) {
  let setup = setup(pool, json!({ "locationQuorum": 2 })).await;
  assert_eq!(
    fail_at(&setup, setup.locations[0]).await,
    None,
    "one location of two is not enough"
  );
  assert!(
    fail_at(&setup, setup.locations[1]).await.is_some(),
    "the second failing location opens it"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retry_waits_out_its_backoff(pool: PgPool) {
  let setup = setup(
    pool,
    json!({ "retries": 2, "retryDelaySeconds": 30, "retryBackoff": "linear" }),
  )
  .await;
  assert_eq!(
    fail_at(&setup, setup.locations[0]).await,
    None,
    "a failure with retries left opens nothing"
  );
  let wait: f64 = sqlx::query_scalar(
    "SELECT extract(epoch FROM scheduled_at - now())::float8 FROM jobs WHERE check_id = $1 AND trigger = 'retry'",
  )
  .bind(setup.check)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert!(
    (25.0..=30.0).contains(&wait),
    "the first retry waits 30 s, waited {wait}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn round_robin_runs_one_location_per_interval(pool: PgPool) {
  let setup = setup(pool, json!({ "runStrategy": "round_robin" })).await;
  let next = || async {
    let mut times: Vec<f64> = sqlx::query_scalar(
      "SELECT extract(epoch FROM next_run_at - now())::float8 FROM schedules WHERE check_id = $1 ORDER BY next_run_at",
    )
    .bind(setup.check)
    .fetch_all(&setup.app.state.db)
    .await
    .unwrap();
    times.sort_by(f64::total_cmp);
    times
  };
  let staggered = next().await;
  assert!((55.0..=60.0).contains(&(staggered[1] - staggered[0])), "{staggered:?}");

  ferricheck_server::engine::scheduler::schedule_due(&setup.app.state)
    .await
    .unwrap();
  let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE check_id = $1")
    .bind(setup.check)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(queued, 1, "one location runs this tick");
  let moved = next().await;
  assert!(moved[1] > 110.0, "the location that ran waits two intervals: {moved:?}");
}
