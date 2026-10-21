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
  cookie: String,
  slug: String,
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
    cookie,
    slug,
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

async fn window(setup: &Setup, body: serde_json::Value) -> String {
  let created = setup
    .app
    .post(&format!("/api/v1/orgs/{}/maintenance", setup.slug), &setup.cookie, body)
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

async fn last_run_in_maintenance(setup: &Setup) -> bool {
  sqlx::query_scalar("SELECT in_maintenance FROM runs WHERE check_id = $1 ORDER BY id DESC LIMIT 1")
    .bind(setup.check)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn maintenance_covers_checks_by_tag(pool: PgPool) {
  let setup = setup(pool, json!({ "tags": ["db"] })).await;
  let start = Utc::now() - chrono::Duration::minutes(5);
  let end = start + chrono::Duration::hours(1);
  window(
    &setup,
    json!({ "name": "Web deploy", "startsAt": start, "endsAt": end, "tags": ["web"] }),
  )
  .await;
  fail_at(&setup, setup.locations[0]).await;
  assert!(
    !last_run_in_maintenance(&setup).await,
    "a window for other tags leaves the check alone"
  );

  window(
    &setup,
    json!({ "name": "Database upgrade", "startsAt": start, "endsAt": end, "tags": ["db"] }),
  )
  .await;
  fail_at(&setup, setup.locations[0]).await;
  assert!(
    last_run_in_maintenance(&setup).await,
    "a window for the check's tag covers it"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recurring_maintenance_keeps_its_local_time(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  // 01:00 to 02:00 in Berlin, first on Wednesday 25 March 2026, still winter time (UTC+1).
  let id = window(
    &setup,
    json!({ "name": "Nightly backup", "startsAt": "2026-03-25T00:00:00Z", "endsAt": "2026-03-25T01:00:00Z",
            "recurrence": "daily", "timezone": "Europe/Berlin" }),
  )
  .await;
  let active = |at: &'static str| {
    let (db, id) = (setup.app.state.db.clone(), id.clone());
    async move {
      sqlx::query_scalar::<_, bool>(
        "SELECT maintenance_active(w, $2::timestamptz) FROM maintenance_windows w WHERE id = $1::uuid",
      )
      .bind(id)
      .bind(at)
      .fetch_one(&db)
      .await
      .unwrap()
    }
  };
  assert!(
    !active("2026-03-24T00:30:00Z").await,
    "nothing before the first occurrence"
  );
  assert!(active("2026-03-26T00:30:00Z").await);
  assert!(!active("2026-03-26T01:30:00Z").await);
  // Summer time starts on 29 March, so 01:00 in Berlin is now 23:00 UTC.
  assert!(active("2026-03-31T23:30:00Z").await, "the window follows the clock");
  assert!(!active("2026-04-01T00:30:00Z").await);

  sqlx::query("UPDATE maintenance_windows SET recurrence = 'weekly'")
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  assert!(active("2026-03-31T23:30:00Z").await, "Wednesday 1 April");
  assert!(!active("2026-04-01T23:30:00Z").await, "but not Thursday");
}
