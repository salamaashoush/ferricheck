#![cfg(test)]

mod common;

use axum::http::StatusCode;
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{ErrorCause, RunStatus, Trigger};
use ferricheck_server::engine::record::{Outcome, RunInput, record_run};
use ferricheck_server::notify::alerts::escalate_due;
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
  // Checks here run from two locations, past Free's one.
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&slug)
    .execute(&app.state.db)
    .await
    .unwrap();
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
  let mut body = json!({ "name": "Health", "kind": "http", "intervalSeconds": 60,
    "config": { "url": "https://example.com/health" }, "locations": [first, second] });
  body
    .as_object_mut()
    .unwrap()
    .extend(settings.as_object().unwrap().clone());
  let check = app
    .post(&format!("/api/v1/orgs/{slug}/projects/web/checks"), &cookie, body)
    .await;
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

/// Records an attempt at `location`; `retry` makes it the first retry,
/// judged for that location.
async fn report_at(setup: &Setup, location: Uuid, status: RunStatus, retry: Option<Uuid>) -> Outcome {
  record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: location,
      runner_id: None,
      job: None,
      trigger: if retry.is_some() {
        Trigger::Retry
      } else {
        Trigger::Schedule
      },
      attempt: u16::from(retry.is_some()),
      delivery: 0,
      retry_of: None,
      judged_location_id: retry.filter(|judged| *judged != location),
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
  .unwrap()
}

/// Records a first attempt at `location` that could not be judged, for
/// `cause`; `retry_of` makes it the retry of that run.
async fn error_at(setup: &Setup, location: Uuid, cause: ErrorCause, retry_of: Option<Uuid>) -> Outcome {
  record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: location,
      runner_id: None,
      job: None,
      trigger: if retry_of.is_some() {
        Trigger::Retry
      } else {
        Trigger::Schedule
      },
      attempt: u16::from(retry_of.is_some()),
      delivery: 0,
      retry_of,
      judged_location_id: None,
      missed_deadline: false,
      report: RunReport {
        status: RunStatus::Error,
        started_at: Utc::now(),
        duration_ms: 0,
        error: Some(match cause {
          ErrorCause::Platform => "The runner stopped responding while running this check".to_owned(),
          ErrorCause::Check => "the script defines no tests".to_owned(),
          ErrorCause::TunnelOffline => "the tunnel office had no agent connected".to_owned(),
          ErrorCause::Configuration => "API_TOKEN is not defined for this check; add it under Variables".to_owned(),
        }),
        cause: Some(cause),
        detail: RunDetail::default(),
        artifacts: Vec::new(),
        trace: None,
        browser: None,
        results: None,
      },
    },
  )
  .await
  .unwrap()
}

async fn count(setup: &Setup, sql: &'static str) -> i64 {
  sqlx::query_scalar(sql)
    .bind(setup.check)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_platform_error_is_retried_elsewhere_and_never_judged(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let [office, branch] = setup.locations;
  runners_online(&setup).await;

  let lost = error_at(&setup, office, ErrorCause::Platform, None).await;
  assert_eq!(lost.opened_incident, None, "the platform's failure pages nobody");
  assert_eq!(
    failing_streak(&setup, office).await,
    None,
    "nor counts towards a streak"
  );
  assert_eq!(
    count(&setup, "SELECT count(*) FROM check_stats_hourly WHERE check_id = $1").await,
    0,
    "nor towards uptime"
  );
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM runs WHERE check_id = $1 AND status = 'error' AND error_cause = 'platform'"
    )
    .await,
    1,
    "it stays on the record, labelled"
  );
  assert_eq!(
    queued_retry(&setup).await,
    (branch, Some(office)),
    "it is retried at once from the location that is up"
  );
  let wait: f64 = sqlx::query_scalar(
    "SELECT extract(epoch FROM scheduled_at - now())::float8 FROM jobs WHERE check_id = $1 AND trigger = 'retry'",
  )
  .bind(setup.check)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert!(wait <= 0.0, "without waiting out a backoff: {wait}");

  error_at(&setup, branch, ErrorCause::Platform, Some(lost.run_id)).await;
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'"
    )
    .await,
    1,
    "a second platform error in a row is not retried again"
  );
  assert_eq!(failing_streak(&setup, office).await, None);
}

/// A run never sent because a name it reads has no value says nothing
/// about the target, and every location would read the same nothing.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_run_missing_a_value_is_never_judged_nor_retried_elsewhere(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let [office, _] = setup.locations;
  runners_online(&setup).await;
  let unsent = error_at(&setup, office, ErrorCause::Configuration, None).await;
  assert_eq!(unsent.opened_incident, None, "no incident against the site");
  assert_eq!(failing_streak(&setup, office).await, None, "nor a streak");
  assert_eq!(
    count(&setup, "SELECT count(*) FROM check_stats_hourly WHERE check_id = $1").await,
    0,
    "nor uptime"
  );
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'"
    )
    .await,
    0,
    "nor retried elsewhere"
  );
}

/// A tunnel with no agent says nothing about the target either, and every
/// location goes through the same tunnel, so it is not retried elsewhere.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_run_whose_tunnel_had_no_agent_is_never_judged_nor_retried_elsewhere(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let [office, _] = setup.locations;
  runners_online(&setup).await;
  let offline = error_at(&setup, office, ErrorCause::TunnelOffline, None).await;
  assert_eq!(offline.opened_incident, None, "no incident against the site");
  assert_eq!(failing_streak(&setup, office).await, None, "nor a streak");
  assert_eq!(
    count(&setup, "SELECT count(*) FROM check_stats_hourly WHERE check_id = $1").await,
    0,
    "nor uptime"
  );
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM runs WHERE check_id = $1 AND status = 'error' AND error_cause = 'tunnel_offline'"
    )
    .await,
    1,
    "it stays on the record, labelled"
  );
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'"
    )
    .await,
    0,
    "another location goes through the same tunnel"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_platform_error_waits_for_the_schedule_without_another_location(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  error_at(&setup, setup.locations[0], ErrorCause::Platform, None).await;
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'"
    )
    .await,
    0
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_error_counts_like_a_failure(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  runners_online(&setup).await;
  let broken = error_at(&setup, setup.locations[0], ErrorCause::Check, None).await;
  assert!(
    broken.opened_incident.is_some(),
    "a script that defines no tests is the check failing"
  );
  assert_eq!(failing_streak(&setup, setup.locations[0]).await, Some(1));
  assert_eq!(
    count(
      &setup,
      "SELECT coalesce(sum(failures), 0)::bigint FROM check_stats_hourly WHERE check_id = $1"
    )
    .await,
    1
  );
  assert_eq!(
    count(
      &setup,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'"
    )
    .await,
    0,
    "with no retries set, nothing is retried"
  );
}

async fn fail_at(setup: &Setup, location: Uuid) -> Option<Uuid> {
  report_at(setup, location, RunStatus::Failed, None)
    .await
    .opened_incident
}

/// Where the queued retry runs, and the location it is judged for.
async fn queued_retry(setup: &Setup) -> (Uuid, Option<Uuid>) {
  sqlx::query_as(
    "SELECT location_id, judged_location_id FROM jobs WHERE check_id = $1 AND trigger = 'retry' AND status = 'queued'",
  )
  .bind(setup.check)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap()
}

/// A runner that checked in just now at each location.
async fn runners_online(setup: &Setup) {
  let key = setup
    .app
    .location_key(&setup.cookie, &setup.slug, &setup.locations[1].to_string())
    .await;
  setup.app.register(&key, "runner-2").await;
  sqlx::query("UPDATE runners SET last_seen_at = now()")
    .execute(&setup.app.state.db)
    .await
    .unwrap();
}

async fn failing_streak(setup: &Setup, location: Uuid) -> Option<i32> {
  sqlx::query_scalar("SELECT consecutive_failures FROM check_state WHERE check_id = $1 AND location_id = $2")
    .bind(setup.check)
    .bind(location)
    .fetch_optional(&setup.app.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retry_elsewhere_is_judged_for_the_location_that_failed(pool: PgPool) {
  let setup = setup(pool, json!({ "retries": 1, "retryElsewhere": true })).await;
  let [office, branch] = setup.locations;
  runners_online(&setup).await;

  assert_eq!(fail_at(&setup, office).await, None);
  assert_eq!(
    queued_retry(&setup).await,
    (branch, Some(office)),
    "the retry runs at the other location, for the first"
  );

  let outcome = report_at(&setup, branch, RunStatus::Failed, Some(office)).await;
  let incident = outcome.opened_incident.expect("a failed retry counts as the failure");
  let failing: Vec<Uuid> = sqlx::query_scalar("SELECT unnest(failing_locations) FROM incidents WHERE id = $1")
    .bind(incident)
    .fetch_all(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(failing, [office], "the incident names the location whose run failed");
  assert_eq!(failing_streak(&setup, office).await, Some(1));
  assert_eq!(
    failing_streak(&setup, branch).await,
    None,
    "the location that only lent its runner keeps its own record"
  );

  let recovered = report_at(&setup, branch, RunStatus::Passed, Some(office)).await;
  assert_eq!(
    recovered.resolved_incident,
    Some(incident),
    "a passing retry elsewhere clears the location"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retry_stays_put_without_another_location_online(pool: PgPool) {
  let setup = setup(pool, json!({ "retries": 1, "retryElsewhere": true })).await;
  let [office, _] = setup.locations;
  assert_eq!(fail_at(&setup, office).await, None);
  assert_eq!(
    queued_retry(&setup).await,
    (office, None),
    "no runner elsewhere, so it retries where it failed"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retry_elsewhere_holds_back_only_the_judged_location(pool: PgPool) {
  let setup = setup(
    pool,
    json!({ "retries": 1, "retryElsewhere": true, "retryDelaySeconds": 600 }),
  )
  .await;
  let [office, branch] = setup.locations;
  runners_online(&setup).await;
  sqlx::query("DELETE FROM jobs WHERE check_id = $1")
    .bind(setup.check)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  fail_at(&setup, office).await;
  assert_eq!(queued_retry(&setup).await, (branch, Some(office)));

  sqlx::query("UPDATE schedules SET next_run_at = now() WHERE check_id = $1")
    .bind(setup.check)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::schedule_due(&setup.app.state)
    .await
    .unwrap();
  let scheduled: Vec<Uuid> = sqlx::query_scalar(
    "SELECT location_id FROM jobs WHERE check_id = $1 AND trigger = 'schedule' AND status = 'queued'",
  )
  .bind(setup.check)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!(
    scheduled,
    [branch],
    "the branch's own run is not held back by a retry it runs for the office"
  );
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

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_stall_keeps_each_schedule_in_its_own_phase(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let [office, branch] = setup.locations;
  // Ten minutes behind on a one minute interval, the branch 20 s after the office.
  sqlx::query(
    "UPDATE schedules SET next_run_at = now() - interval '605 seconds'
       + CASE WHEN location_id = $2 THEN interval '20 seconds' ELSE interval '0' END
     WHERE check_id = $1",
  )
  .bind(setup.check)
  .bind(branch)
  .execute(&setup.app.state.db)
  .await
  .unwrap();
  let before: Vec<(Uuid, f64)> =
    sqlx::query_as("SELECT location_id, extract(epoch FROM next_run_at)::float8 FROM schedules WHERE check_id = $1")
      .bind(setup.check)
      .fetch_all(&setup.app.state.db)
      .await
      .unwrap();
  ferricheck_server::engine::scheduler::schedule_due(&setup.app.state)
    .await
    .unwrap();
  let after: Vec<(Uuid, f64, f64)> = sqlx::query_as(
    "SELECT location_id, extract(epoch FROM next_run_at)::float8, extract(epoch FROM next_run_at - now())::float8
     FROM schedules WHERE check_id = $1",
  )
  .bind(setup.check)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap();
  for (location, next, ahead) in &after {
    let (_, was) = before.iter().find(|(l, _)| l == location).unwrap();
    assert!(
      (0.0..=60.0).contains(ahead),
      "the next run is the first slot ahead, {ahead} s away"
    );
    let slots = (next - was) / 60.0;
    assert!(
      (slots - slots.round()).abs() < 1e-3,
      "{location} moved by {slots} intervals, not a whole number"
    );
  }
  let at = |location: Uuid| after.iter().find(|(l, ..)| *l == location).unwrap().1;
  assert!(
    ((at(branch) - at(office)).rem_euclid(60.0) - 20.0).abs() < 1e-3,
    "the two schedules stay 20 s apart: {after:?}"
  );
}

fn passed(setup: &Setup, check: Uuid, location: Uuid) -> RunInput {
  RunInput {
    org_id: setup.org,
    check_id: check,
    location_id: location,
    runner_id: None,
    job: None,
    trigger: Trigger::Schedule,
    attempt: 0,
    delivery: 0,
    retry_of: None,
    judged_location_id: None,
    missed_deadline: false,
    report: RunReport {
      status: RunStatus::Passed,
      started_at: Utc::now(),
      duration_ms: 120,
      error: None,
      cause: None,
      detail: RunDetail::default(),
      artifacts: Vec::new(),
      trace: None,
      browser: None,
      results: None,
    },
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organization_s_recordings_do_not_wait_on_each_other(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let [office, _] = setup.locations;
  let created = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", setup.slug),
      &setup.cookie,
      json!({ "name": "Login", "kind": "http", "intervalSeconds": 60,
              "config": { "url": "https://example.com/login" }, "locations": [office] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let other: Uuid = created.body["id"].as_str().unwrap().parse().unwrap();

  let mut first = setup.app.state.db.begin().await.unwrap();
  ferricheck_server::engine::record::record_in(&mut first, &setup.app.state, passed(&setup, setup.check, office))
    .await
    .unwrap();
  let second = tokio::time::timeout(
    std::time::Duration::from_secs(10),
    record_run(&setup.app.state, passed(&setup, other, office)),
  )
  .await
  .expect("the second recording waited for the first to commit");
  second.unwrap();
  first.commit().await.unwrap();

  let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE org_id = $1")
    .bind(setup.org)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(runs, 2);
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

async fn channel(setup: &Setup, name: &str) -> String {
  let created = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/channels", setup.slug),
      &setup.cookie,
      json!({ "name": name, "config": { "kind": "webhook", "url": "https://example.com/hook" }, "routeAll": false }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

async fn route(setup: &Setup, body: serde_json::Value) {
  let created = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/alert-routes", setup.slug),
      &setup.cookie,
      body,
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
}

/// A policy paging the first line at once and the second ten minutes in,
/// routed for every check.
async fn two_step_policy(setup: &Setup) {
  let first = channel(setup, "First line").await;
  let second = channel(setup, "Second line").await;
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Payments on call", "steps": [
        { "delayMinutes": 0, "targets": [{ "channel": first }] },
        { "delayMinutes": 10, "targets": [{ "channel": second }] },
      ] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(
    setup,
    json!({ "policyId": policy.body["id"], "events": ["opened", "acknowledged", "resolved"] }),
  )
  .await;
}

/// Every queued notification as channel name and event, oldest first.
async fn outbox(setup: &Setup) -> Vec<(String, String)> {
  sqlx::query_as(
    "SELECT c.name, n.event FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.org_id = $1 ORDER BY n.id",
  )
  .bind(setup.org)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap()
}

fn sent(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
  pairs
    .iter()
    .map(|(channel, event)| ((*channel).to_owned(), (*event).to_owned()))
    .collect()
}

/// Moves the incident's clock back, as if it had opened `minutes` earlier.
async fn age(setup: &Setup, incident: Uuid, minutes: i32) {
  sqlx::query("UPDATE incidents SET opened_at = opened_at - make_interval(mins => $2) WHERE id = $1")
    .bind(incident)
    .bind(minutes)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  sqlx::query(
    "UPDATE escalation_runs SET due_at = due_at - make_interval(mins => $2),
       acknowledged_at = acknowledged_at - make_interval(mins => $2) WHERE incident_id = $1",
  )
  .bind(incident)
  .bind(minutes)
  .execute(&setup.app.state.db)
  .await
  .unwrap();
}

async fn incident_post(setup: &Setup, incident: Uuid, action: &str) {
  let response = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/incidents/{incident}/{action}", setup.slug),
      &setup.cookie,
      json!({}),
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_escalation_pages_each_step_when_it_comes_due(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("First line", "opened")]),
    "the first step pages at once"
  );
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(outbox(&setup).await.len(), 1, "the second step waits ten minutes");

  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("First line", "opened"), ("Second line", "escalated")]),
    "the second step pages once"
  );
  let detail = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/incidents/{incident}", setup.slug),
      &setup.cookie,
    )
    .await;
  let escalated = detail.body["events"]
    .as_array()
    .unwrap()
    .iter()
    .find(|event| event["kind"] == "escalated")
    .cloned()
    .expect("the timeline shows the escalation");
  assert_eq!(escalated["body"], "Paged Second line");

  incident_post(&setup, incident, "resolve").await;
  assert_eq!(
    outbox(&setup).await[2..],
    sent(&[("First line", "resolved"), ("Second line", "resolved")]),
    "everyone paged hears it is over"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn acknowledging_stops_the_escalation(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  incident_post(&setup, incident, "acknowledge").await;
  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  incident_post(&setup, incident, "resolve").await;
  assert_eq!(
    outbox(&setup).await,
    sent(&[
      ("First line", "opened"),
      ("First line", "acknowledged"),
      ("First line", "resolved")
    ]),
    "the second line is never paged, so it hears nothing"
  );
}

/// Opens a parent by hand and attaches `incident` to it, answering the
/// parent's id and number.
async fn attach_to_new_parent(setup: &Setup, incident: Uuid) -> (String, i64) {
  let parent = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/incidents", setup.slug),
      &setup.cookie,
      json!({ "title": "Card acquirer is down" }),
    )
    .await;
  assert_eq!(parent.status, StatusCode::CREATED, "{}", parent.body);
  set_parent(setup, incident, json!(parent.body["id"])).await;
  (
    parent.body["id"].as_str().unwrap().to_owned(),
    parent.body["number"].as_i64().unwrap(),
  )
}

async fn set_parent(setup: &Setup, incident: Uuid, parent: serde_json::Value) {
  let changed = setup
    .app
    .request(
      axum::http::Method::PATCH,
      &format!("/api/v1/orgs/{}/projects/web/incidents/{incident}", setup.slug),
      Some(&setup.cookie),
      Some(json!({ "parentId": parent })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
}

/// The incident's escalation runs as its Paging section reads them.
async fn runs(setup: &Setup, incident: Uuid) -> Vec<serde_json::Value> {
  let paging = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/incidents/{incident}/paging", setup.slug),
      &setup.cookie,
    )
    .await;
  assert_eq!(paging.status, StatusCode::OK, "{}", paging.body);
  paging.body["runs"].as_array().unwrap().clone()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn attaching_an_incident_stops_its_escalation_and_says_why(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  let (parent, number) = attach_to_new_parent(&setup, incident).await;
  let before = outbox(&setup).await.len();
  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await.len(),
    before,
    "the parent pages for the outage now"
  );
  let run = &runs(&setup, incident).await[0];
  assert_eq!(run["dueAt"], serde_json::Value::Null);
  assert_eq!(run["stopped"]["reason"], "attached");
  assert_eq!(run["stopped"]["incidentId"], json!(parent));
  assert_eq!(run["stopped"]["number"], number);
  assert_eq!(run["stopped"]["projectSlug"], "web");

  incident_post(&setup, incident, "acknowledge").await;
  assert_eq!(
    runs(&setup, incident).await[0]["dueAt"],
    serde_json::Value::Null,
    "acknowledging an attached incident does not start its runs again"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn detaching_an_open_incident_resumes_its_escalation_where_it_stopped(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  attach_to_new_parent(&setup, incident).await;
  set_parent(&setup, incident, serde_json::Value::Null).await;
  let run = &runs(&setup, incident).await[0];
  assert_eq!(run["stopped"], serde_json::Value::Null);
  assert_eq!(run["nextStep"], 1, "it resumes at the step it had reached");
  assert!(run["dueAt"].is_string());
  escalate_due(&setup.app.state).await.unwrap();
  let pages: Vec<(String, String)> = sqlx::query_as(
    "SELECT c.name, n.event FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.incident_id = $1 ORDER BY n.id",
  )
  .bind(incident)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!(
    pages,
    sent(&[("First line", "opened"), ("Second line", "escalated")]),
    "the first step is not paged again; the second pages now"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn detaching_an_acknowledged_incident_resumes_nothing(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  attach_to_new_parent(&setup, incident).await;
  incident_post(&setup, incident, "acknowledge").await;
  set_parent(&setup, incident, serde_json::Value::Null).await;
  let run = &runs(&setup, incident).await[0];
  assert_eq!(run["stopped"], serde_json::Value::Null);
  assert_eq!(run["dueAt"], serde_json::Value::Null);
  let before = outbox(&setup).await.len();
  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(outbox(&setup).await.len(), before);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn reminders_repeat_until_someone_acknowledges(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let ops = channel(&setup, "Ops room").await;
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Remind the ops room", "repeat": 9, "repeatAfterMinutes": 30,
              "steps": [{ "delayMinutes": 0, "targets": [{ "channel": ops }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(&setup, json!({ "policyId": policy.body["id"], "events": ["opened"] })).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  age(&setup, incident, 20).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(outbox(&setup).await, sent(&[("Ops room", "opened")]));

  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("Ops room", "opened"), ("Ops room", "reminder")]),
    "one reminder after 30 minutes, the next 30 minutes after it"
  );

  let muted = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks/{}/mute", setup.slug, setup.check),
      &setup.cookie,
      json!({ "until": Utc::now() + chrono::Duration::hours(1) }),
    )
    .await;
  assert_eq!(muted.status, StatusCode::NO_CONTENT, "{}", muted.body);
  age(&setup, incident, 31).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(outbox(&setup).await.len(), 2, "a muted check reminds no one");

  incident_post(&setup, incident, "acknowledge").await;
  sqlx::query("UPDATE checks SET muted_until = NULL WHERE id = $1")
    .bind(setup.check)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  age(&setup, incident, 120).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(outbox(&setup).await.len(), 2, "an acknowledged incident reminds no one");
}

async fn mute(setup: &Setup) {
  let muted = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks/{}/mute", setup.slug, setup.check),
      &setup.cookie,
      json!({ "until": Utc::now() + chrono::Duration::hours(1) }),
    )
    .await;
  assert_eq!(muted.status, StatusCode::NO_CONTENT, "{}", muted.body);
}

async fn unmute(setup: &Setup) {
  sqlx::query("UPDATE checks SET muted_until = NULL WHERE id = $1")
    .bind(setup.check)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_opened_while_muted_pages_once_the_mute_ends(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  mute(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[]),
    "nobody is paged while the check is muted"
  );

  unmute(&setup).await;
  age(&setup, incident, 2).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("First line", "opened")]),
    "the held page goes out once the mute ends"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn changing_routes_mid_incident_changes_neither_its_paging_nor_who_hears_it_end(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  two_step_policy(&setup).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  let routes = setup
    .app
    .get(&format!("/api/v1/orgs/{}/alert-routes", setup.slug), &setup.cookie)
    .await;
  let route = routes.body["items"][0]["id"].as_str().unwrap().to_owned();
  let elsewhere = channel(&setup, "Elsewhere").await;
  let moved = setup
    .app
    .request(
      axum::http::Method::PUT,
      &format!("/api/v1/orgs/{}/alert-routes/{route}", setup.slug),
      Some(&setup.cookie),
      Some(json!({ "channelId": elsewhere })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);

  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  let deleted = setup
    .app
    .request(
      axum::http::Method::DELETE,
      &format!("/api/v1/orgs/{}/alert-routes/{route}", setup.slug),
      Some(&setup.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  incident_post(&setup, incident, "resolve").await;
  assert_eq!(
    outbox(&setup).await,
    sent(&[
      ("First line", "opened"),
      ("Second line", "escalated"),
      ("First line", "resolved"),
      ("Second line", "resolved"),
    ]),
    "the open incident keeps the policy it started with, and everyone paged hears it end"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_acknowledgement_that_times_out_pages_again(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let ops = channel(&setup, "Ops room").await;
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Ops", "ackTimeoutMinutes": 60,
              "steps": [{ "delayMinutes": 0, "targets": [{ "channel": ops }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(&setup, json!({ "policyId": policy.body["id"], "events": ["opened"] })).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  incident_post(&setup, incident, "acknowledge").await;
  age(&setup, incident, 30).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await.len(),
    1,
    "within the timeout the acknowledgement holds"
  );

  age(&setup, incident, 31).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("Ops room", "opened"), ("Ops room", "reminder")])
  );
  let status: String = sqlx::query_scalar("SELECT status FROM incidents WHERE id = $1")
    .bind(incident)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(status, "open", "so whoever is paged can acknowledge it again");
  incident_post(&setup, incident, "acknowledge").await;
}

/// Every page to a person as their email, the method, the event and the
/// status, oldest first.
async fn pages(setup: &Setup) -> Vec<(String, String, String, String)> {
  sqlx::query_as(
    "SELECT u.email::text, n.method, n.event, n.status FROM notifications n JOIN users u ON u.id = n.user_id
     WHERE n.org_id = $1 ORDER BY n.id",
  )
  .bind(setup.org)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_policy_pages_whoever_is_on_call_the_way_they_asked(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let me: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  let org = |rest: &str| format!("/api/v1/orgs/{}/{rest}", setup.slug);
  let started = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
  let later = (chrono::Utc::now() + chrono::Duration::days(30)).to_rfc3339();
  let on_call = setup
    .app
    .post(
      &org("schedules"),
      &setup.cookie,
      json!({ "name": "Payments primary", "layers": [
        { "name": "Weekly", "startsAt": started, "shiftMinutes": 10080, "members": [me] }] }),
    )
    .await;
  assert_eq!(on_call.status, StatusCode::CREATED, "{}", on_call.body);
  let empty = setup
    .app
    .post(
      &org("schedules"),
      &setup.cookie,
      json!({ "name": "Nobody yet", "layers": [
        { "name": "Weekly", "startsAt": later, "shiftMinutes": 10080, "members": [me] }] }),
    )
    .await;
  assert_eq!(empty.status, StatusCode::CREATED, "{}", empty.body);
  let rules = setup
    .app
    .request(
      axum::http::Method::PUT,
      "/api/v1/me/paging/rules",
      Some(&setup.cookie),
      Some(
        json!({ "urgent": [{ "method": "email", "afterMinutes": 0 }, { "method": "email", "afterMinutes": 5 }],
                   "notUrgent": [{ "method": "email", "afterMinutes": 30 }] }),
      ),
    )
    .await;
  assert_eq!(rules.status, StatusCode::OK, "{}", rules.body);
  let policy = setup
    .app
    .post(
      &org("escalation-policies"),
      &setup.cookie,
      json!({ "name": "Payments", "steps": [
        { "delayMinutes": 0, "targets": [{ "schedule": on_call.body["id"] }, { "schedule": empty.body["id"] }] },
        { "delayMinutes": 10, "targets": [{ "member": me }] },
      ] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(
    &setup,
    json!({ "policyId": policy.body["id"], "events": ["opened", "acknowledged", "resolved"] }),
  )
  .await;

  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  let page = |event: &str, status: &str| {
    (
      "salama@example.com".to_owned(),
      "email".to_owned(),
      event.to_owned(),
      status.to_owned(),
    )
  };
  assert_eq!(
    pages(&setup).await,
    vec![page("opened", "pending")],
    "a rule repeating one way keeps the soonest, and whoever is on call is paged"
  );
  let detail = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/incidents/{incident}", setup.slug),
      &setup.cookie,
    )
    .await;
  assert!(
    detail.body["events"]
      .as_array()
      .unwrap()
      .iter()
      .any(|event| event["kind"] == "page_failed" && event["body"] == "Nobody was on call in Nobody yet"),
    "a schedule with nobody on call is said so: {}",
    detail.body["events"]
  );

  age(&setup, incident, 11).await;
  escalate_due(&setup.app.state).await.unwrap();
  assert_eq!(
    pages(&setup).await,
    vec![page("opened", "pending"), page("reminder", "pending")],
    "the second step pages the member, who the first already reached, so it reminds them"
  );
  incident_post(&setup, incident, "resolve").await;
  assert_eq!(
    pages(&setup).await[2..],
    [page("resolved", "pending")],
    "someone paged twice by one run hears it is over once"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_page_waiting_on_its_delay_is_not_sent_once_acknowledged(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let me: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  let rules = setup
    .app
    .request(
      axum::http::Method::PUT,
      "/api/v1/me/paging/rules",
      Some(&setup.cookie),
      Some(json!({ "urgent": [{ "method": "email", "afterMinutes": 5 }],
                   "notUrgent": [{ "method": "email", "afterMinutes": 0 }] })),
    )
    .await;
  assert_eq!(rules.status, StatusCode::OK, "{}", rules.body);
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Me", "steps": [{ "delayMinutes": 0, "targets": [{ "member": me }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(
    &setup,
    json!({ "policyId": policy.body["id"], "events": ["opened", "acknowledged"] }),
  )
  .await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  incident_post(&setup, incident, "acknowledge").await;
  let statuses: Vec<(String, String)> = pages(&setup)
    .await
    .into_iter()
    .map(|(_, _, event, status)| (event, status))
    .collect();
  assert_eq!(
    statuses,
    vec![
      ("opened".to_owned(), "not_sent".to_owned()),
      ("acknowledged".to_owned(), "pending".to_owned())
    ],
    "the page five minutes in is withdrawn, and the news goes out at once"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn severities_choose_the_route_and_the_fallback_takes_the_rest(pool: PgPool) {
  let setup = setup(pool, json!({ "severity": "minor" })).await;
  let pager = channel(&setup, "Pager").await;
  let chat = channel(&setup, "Chat").await;
  route(
    &setup,
    json!({ "channelId": pager, "severities": ["critical", "major"] }),
  )
  .await;

  let alerting = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/checks/{}/alerting",
        setup.slug, setup.check
      ),
      &setup.cookie,
    )
    .await;
  assert_eq!(alerting.status, StatusCode::OK, "{}", alerting.body);
  assert_eq!(
    alerting.body["routes"][0]["fallback"], true,
    "a minor incident is the pager's to skip"
  );
  assert_eq!(alerting.body["routes"][0]["reaches"], json!(["Owners and admins"]));

  let routes = setup
    .app
    .get(&format!("/api/v1/orgs/{}/alert-routes", setup.slug), &setup.cookie)
    .await;
  let fallback = routes.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|r| r["fallback"] == true)
    .unwrap()["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let kept = setup
    .app
    .request(
      axum::http::Method::DELETE,
      &format!("/api/v1/orgs/{}/alert-routes/{fallback}", setup.slug),
      Some(&setup.cookie),
      None,
    )
    .await;
  assert_eq!(kept.status, StatusCode::CONFLICT, "{}", kept.body);
  let narrowed = setup
    .app
    .request(
      axum::http::Method::PUT,
      &format!("/api/v1/orgs/{}/alert-routes/{fallback}", setup.slug),
      Some(&setup.cookie),
      Some(json!({ "channelId": chat, "tags": ["payments"] })),
    )
    .await;
  assert_eq!(narrowed.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", narrowed.body);
  let pointed = setup
    .app
    .request(
      axum::http::Method::PUT,
      &format!("/api/v1/orgs/{}/alert-routes/{fallback}", setup.slug),
      Some(&setup.cookie),
      Some(json!({ "channelId": chat })),
    )
    .await;
  assert_eq!(pointed.status, StatusCode::OK, "{}", pointed.body);
  assert_eq!(pointed.body["covers"], "incidents no other route covers");

  fail_at(&setup, setup.locations[0]).await.unwrap();
  assert_eq!(
    outbox(&setup).await,
    sent(&[("Chat", "opened")]),
    "a minor incident skips the pager and reaches the fallback"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn infrastructure_routes_send_to_channels(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let ops = channel(&setup, "Platform").await;
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Ops", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": ops }] }] }),
    )
    .await;
  let refused = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/alert-routes", setup.slug),
      &setup.cookie,
      json!({ "subject": "infrastructure", "policyId": policy.body["id"] }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "policyId");
  let tagged = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/alert-routes", setup.slug),
      &setup.cookie,
      json!({ "subject": "infrastructure", "channelId": ops, "tags": ["db"] }),
    )
    .await;
  assert_eq!(tagged.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", tagged.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tag_routes_cover_the_checks_carrying_a_tag(pool: PgPool) {
  let setup = setup(pool, json!({ "tags": ["payments"], "severity": "critical" })).await;
  let payments = channel(&setup, "Payments team").await;
  let search = channel(&setup, "Search team").await;
  route(
    &setup,
    json!({ "channelId": payments, "tags": ["Billing", "payments"] }),
  )
  .await;
  route(&setup, json!({ "channelId": search, "tags": ["search"] })).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();
  assert_eq!(outbox(&setup).await, sent(&[("Payments team", "opened")]));
  let severity: String = sqlx::query_scalar("SELECT severity FROM incidents WHERE id = $1")
    .bind(incident)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(severity, "critical", "the incident takes the check's severity");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_opened_by_hand_outlasts_a_recovery(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let opened = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/incidents", setup.slug),
      &setup.cookie,
      json!({ "title": "Payments are slow for EU customers", "checkId": setup.check }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  let incident: Uuid = opened.body["id"].as_str().unwrap().parse().unwrap();

  assert_eq!(
    fail_at(&setup, setup.locations[0]).await,
    None,
    "a failure joins the open incident"
  );
  let recovered = report_at(&setup, setup.locations[0], RunStatus::Passed, None).await;
  assert_eq!(recovered.resolved_incident, None);
  let status: String = sqlx::query_scalar("SELECT status FROM incidents WHERE id = $1")
    .bind(incident)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(status, "open", "whoever opened it resolves it");
}

/// Records attempt `attempt` at the first location, retrying `retry_of`.
async fn attempt(setup: &Setup, status: RunStatus, attempt: u16, retry_of: Option<Uuid>) -> Outcome {
  record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: setup.locations[0],
      job: None,
      trigger: if retry_of.is_some() {
        Trigger::Retry
      } else {
        Trigger::Schedule
      },
      attempt,
      delivery: 0,
      retry_of,
      judged_location_id: None,
      missed_deadline: false,
      runner_id: None,
      report: RunReport {
        status,
        started_at: Utc::now(),
        duration_ms: 120,
        error: status
          .is_failure()
          .then(|| "Expected status code equals 200, got 503".to_owned()),
        cause: None,
        trace: None,
        browser: None,
        results: None,
        detail: RunDetail::default(),
        artifacts: Vec::new(),
      },
    },
  )
  .await
  .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_pass_on_retry_after_a_failure_is_flaky(pool: PgPool) {
  let setup = setup(pool, json!({ "retries": 1 })).await;
  let failed = attempt(&setup, RunStatus::Failed, 0, None).await;
  let passed = attempt(&setup, RunStatus::Passed, 1, Some(failed.run_id)).await;
  let steady = attempt(&setup, RunStatus::Passed, 0, None).await;

  let runs = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/checks/{}/runs?flaky=true",
        setup.slug, setup.check
      ),
      &setup.cookie,
    )
    .await;
  let ids: Vec<&str> = runs.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|r| r["id"].as_str().unwrap())
    .collect();
  assert_eq!(ids, [passed.run_id.to_string()], "only the pass that needed a retry");
  let steady_run = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/runs/{}", setup.slug, steady.run_id),
      &setup.cookie,
    )
    .await;
  assert_eq!(steady_run.body["flaky"], false);

  let stats = setup
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/checks/{}/stats?window=24h",
        setup.slug, setup.check
      ),
      &setup.cookie,
    )
    .await;
  assert_eq!(
    stats.body["total"]["runs"], 2,
    "the failed attempt was judged by its retry"
  );
  assert_eq!(stats.body["total"]["flaky"], 1);
  assert_eq!(stats.body["total"]["flakeRate"], 50.0);
  let check = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/checks/{}", setup.slug, setup.check),
      &setup.cookie,
    )
    .await;
  assert_eq!(check.body["flakeRate7d"], 50.0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_retry_of_a_platform_error_is_not_flaky(pool: PgPool) {
  let setup = setup(pool, json!({ "retries": 1 })).await;
  let lost = error_at(&setup, setup.locations[0], ErrorCause::Platform, None).await;
  let passed = attempt(&setup, RunStatus::Passed, 1, Some(lost.run_id)).await;
  let flaky: bool = sqlx::query_scalar("SELECT flaky FROM runs WHERE id = $1")
    .bind(passed.run_id)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert!(!flaky, "a lost runner says nothing about the target");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_in_maintenance_are_rolled_up_apart(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let window = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/maintenance", setup.slug),
      &setup.cookie,
      json!({ "name": "Database upgrade", "startsAt": Utc::now() - chrono::Duration::minutes(5),
              "endsAt": Utc::now() + chrono::Duration::hours(1) }),
    )
    .await;
  assert_eq!(window.status, StatusCode::CREATED, "{}", window.body);
  attempt(&setup, RunStatus::Failed, 0, None).await;
  let (runs, failures): (i32, i32) =
    sqlx::query_as("SELECT maintenance_runs, maintenance_failures FROM check_stats_hourly WHERE check_id = $1")
      .bind(setup.check)
      .fetch_one(&setup.app.state.db)
      .await
      .unwrap();
  assert_eq!((runs, failures), (1, 1), "so availability can leave them out");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_mute_says_who_and_why(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let url = format!("/api/v1/orgs/{}/projects/web/checks/{}", setup.slug, setup.check);
  let muted = setup
    .app
    .post(
      &format!("{url}/mute"),
      &setup.cookie,
      json!({ "until": Utc::now() + chrono::Duration::days(2), "reason": "Payments sandbox flaps; Salama is on it" }),
    )
    .await;
  assert_eq!(muted.status, StatusCode::NO_CONTENT, "{}", muted.body);
  let check = setup.app.get(&url, &setup.cookie).await;
  assert_eq!(check.body["muteReason"], "Payments sandbox flaps; Salama is on it");
  assert!(check.body["mutedBy"].is_string(), "{}", check.body);

  setup
    .app
    .post(&format!("{url}/mute"), &setup.cookie, json!({ "until": null }))
    .await;
  let check = setup.app.get(&url, &setup.cookie).await;
  assert!(check.body["muteReason"].is_null() && check.body["mutedBy"].is_null());
}

/// A passing accessibility run that kept its trace is the baseline, so the
/// next ones keep none until the baseline is due again.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_accessibility_run_that_kept_its_trace_is_the_baseline(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  sqlx::query("UPDATE checks SET kind = 'accessibility', config = '{\"url\":\"https://example.com/\"}' WHERE id = $1")
    .bind(setup.check)
    .execute(&setup.app.state.db)
    .await
    .unwrap();
  record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: setup.locations[0],
      job: None,
      trigger: Trigger::Schedule,
      attempt: 0,
      delivery: 0,
      retry_of: None,
      judged_location_id: None,
      missed_deadline: false,
      runner_id: None,
      report: RunReport {
        status: RunStatus::Passed,
        started_at: Utc::now(),
        duration_ms: 900,
        error: None,
        cause: None,
        trace: None,
        browser: None,
        results: None,
        detail: RunDetail::default(),
        artifacts: vec![ferricheck_core::protocol::Artifact {
          name: "trace.zip".into(),
          key: format!("orgs/{}/checks/{}/x/trace.zip", setup.org, setup.check),
          content_type: "application/zip".into(),
          size: 10,
          kind: Some(ferricheck_core::protocol::ArtifactKind::Trace),
          expires_at: None,
        }],
      },
    },
  )
  .await
  .unwrap();
  let baseline: Option<chrono::DateTime<Utc>> =
    sqlx::query_scalar("SELECT last_baseline_at FROM capture_state WHERE check_id = $1")
      .bind(setup.check)
      .fetch_optional(&setup.app.state.db)
      .await
      .unwrap()
      .flatten();
  assert!(baseline.is_some(), "the kept trace counts as the baseline");
}

async fn respond_link(setup: &Setup, path: &str, body: Option<serde_json::Value>) -> common::Response {
  let path = &path[path.find("/respond/").unwrap()..];
  let method = if body.is_some() {
    axum::http::Method::POST
  } else {
    axum::http::Method::GET
  };
  setup.app.request(method, &format!("/api/v1{path}"), None, body).await
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_paged_person_acknowledges_from_the_link_they_were_sent(pool: PgPool) {
  let setup = setup(pool, json!({})).await;
  let me: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  let policy = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", setup.slug),
      &setup.cookie,
      json!({ "name": "Me", "steps": [{ "delayMinutes": 0, "targets": [{ "member": me }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  route(&setup, json!({ "policyId": policy.body["id"], "events": ["opened"] })).await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();

  ferricheck_server::notify::deliver_due(&setup.app.state).await.unwrap();
  let (kept, links): (Option<String>, i64) = sqlx::query_as(
    "SELECT (SELECT request->>'respondUrl' FROM notifications WHERE user_id IS NOT NULL),
            (SELECT count(*) FROM respond_tokens WHERE incident_id = $1 AND user_id IS NOT NULL)",
  )
  .bind(incident)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!(links, 1, "the page carried a link acting as the person");
  assert!(
    kept.is_some_and(|url| url.ends_with("/respond/(withheld)")),
    "the delivery log keeps no usable link"
  );

  let state = &setup.app.state;
  let mine = ferricheck_server::api::respond::issue(&state.db, state, incident, Some(me))
    .await
    .unwrap();
  let shown = respond_link(&setup, &mine, None).await;
  assert_eq!(shown.status, StatusCode::OK, "{}", shown.body);
  assert_eq!(shown.body["person"], "Salama");
  assert_eq!(shown.body["status"], "open");
  let room = ferricheck_server::api::respond::issue(&state.db, state, incident, None)
    .await
    .unwrap();
  let refused = respond_link(&setup, &room, Some(json!({ "action": "acknowledge" }))).await;
  assert_eq!(
    refused.status,
    StatusCode::FORBIDDEN,
    "a link in a room acts as nobody: {}",
    refused.body
  );

  let done = respond_link(&setup, &mine, Some(json!({ "action": "acknowledge" }))).await;
  assert_eq!(done.status, StatusCode::OK, "{}", done.body);
  assert_eq!(done.body["status"], "acknowledged");
  assert_eq!(done.body["acknowledgedBy"], "Salama");
  let method: String = sqlx::query_scalar("SELECT auth_method FROM audit_log WHERE action = 'incident.acknowledged'")
    .fetch_one(&state.db)
    .await
    .unwrap();
  assert_eq!(method, "link");
  let again = respond_link(&setup, &mine, Some(json!({ "action": "acknowledge" }))).await;
  assert_eq!(again.status, StatusCode::CONFLICT);

  // A link goes with its project and with its organization.
  for (gone, undo, what) in [
    (
      "UPDATE projects SET deleted_at = now() WHERE id = (SELECT project_id FROM incidents WHERE id = $1)",
      "UPDATE projects SET deleted_at = NULL WHERE id = (SELECT project_id FROM incidents WHERE id = $1)",
      "its project was deleted",
    ),
    (
      "UPDATE organizations SET deletion_requested_at = now() WHERE id = (SELECT org_id FROM incidents WHERE id = $1)",
      "UPDATE organizations SET deletion_requested_at = NULL WHERE id = (SELECT org_id FROM incidents WHERE id = $1)",
      "its organization is being deleted",
    ),
  ] {
    sqlx::query(gone).bind(incident).execute(&state.db).await.unwrap();
    for link in [&mine, &room] {
      assert_eq!(
        respond_link(&setup, link, None).await.status,
        StatusCode::NOT_FOUND,
        "{what}"
      );
    }
    let refused = respond_link(&setup, &mine, Some(json!({ "action": "resolve", "note": "x" }))).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{what}: {}", refused.body);
    sqlx::query(undo).bind(incident).execute(&state.db).await.unwrap();
  }

  let resolved = respond_link(
    &setup,
    &mine,
    Some(json!({ "action": "resolve", "note": "Rolled back" })),
  )
  .await;
  assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.body);
  assert_eq!(resolved.body["status"], "resolved");
  // Resolved, every link to it stops working.
  for link in [&mine, &room] {
    assert_eq!(respond_link(&setup, link, None).await.status, StatusCode::NOT_FOUND);
  }
  let late = respond_link(&setup, &mine, Some(json!({ "action": "acknowledge" }))).await;
  assert_eq!(late.status, StatusCode::NOT_FOUND, "{}", late.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_tool_acknowledges_and_resolves_what_it_was_sent(pool: PgPool) {
  use hmac::{Hmac, KeyInit, Mac};
  let setup = setup(pool, json!({})).await;
  let created = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/channels", setup.slug),
      &setup.cookie,
      json!({ "name": "PagerDuty", "routeAll": false,
              "config": { "kind": "pagerduty", "routingKey": "a".repeat(32), "inboundSecret": "pagerduty signing secret" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let channel = created.body["id"].as_str().unwrap().to_owned();
  route(
    &setup,
    json!({ "channelId": channel, "events": ["opened", "acknowledged", "resolved"] }),
  )
  .await;
  let incident = fail_at(&setup, setup.locations[0]).await.unwrap();

  let hook = format!("/api/v1/inbound/{channel}");
  let send = |body: Vec<u8>, signature: String| {
    let request = axum::http::Request::post(&hook)
      .header("content-type", "application/json")
      .header("x-pagerduty-signature", signature)
      .body(axum::body::Body::from(body))
      .unwrap();
    let router = setup.app.router.clone();
    async move {
      use tower::ServiceExt;
      router.oneshot(request).await.unwrap().status()
    }
  };
  let body = serde_json::to_vec(&json!({ "event": { "event_type": "incident.acknowledged",
    "agent": { "summary": "Ana Example" }, "data": { "incident_key": incident.to_string() } } }))
  .unwrap();
  let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(b"pagerduty signing secret").unwrap();
  mac.update(&body);
  let signature = format!("v1={}", hex::encode(mac.finalize().into_bytes()));
  assert_eq!(
    send(body.clone(), "v1=00".to_owned()).await,
    StatusCode::UNAUTHORIZED,
    "an unsigned request changes nothing"
  );
  assert_eq!(send(body, signature).await, StatusCode::OK);

  let (status, said, echoed): (String, Option<String>, String) = sqlx::query_as(
    "SELECT i.status,
            (SELECT body FROM incident_events WHERE incident_id = i.id AND kind = 'acknowledged'),
            (SELECT status FROM notifications WHERE incident_id = i.id AND event = 'acknowledged' AND channel_id = $2::uuid)
     FROM incidents i WHERE i.id = $1",
  )
  .bind(incident)
  .bind(&channel)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!(status, "acknowledged");
  assert_eq!(said.as_deref(), Some("In PagerDuty, by Ana Example"));
  assert_eq!(echoed, "not_sent", "PagerDuty is not told what it said");
  let detail = setup
    .app
    .get(
      &format!("/api/v1/orgs/{}/channels/{channel}", setup.slug),
      &setup.cookie,
    )
    .await;
  assert_eq!(detail.body["inbound"]["configured"], true);
  assert!(detail.body["inbound"]["receivedAt"].is_string(), "{}", detail.body);
  assert!(detail.body["inbound"]["url"].as_str().unwrap().ends_with(&hook));

  let body = serde_json::to_vec(&json!({ "event": { "event_type": "incident.resolved",
    "data": { "incident_key": incident.to_string() } } }))
  .unwrap();
  let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(b"pagerduty signing secret").unwrap();
  mac.update(&body);
  assert_eq!(
    send(body, format!("v1={}", hex::encode(mac.finalize().into_bytes()))).await,
    StatusCode::OK
  );
  let (status, said): (String, String) = sqlx::query_as(
    "SELECT i.status, e.body FROM incidents i JOIN incident_events e ON e.incident_id = i.id AND e.kind = 'resolved'
     WHERE i.id = $1",
  )
  .bind(incident)
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!((status.as_str(), said.as_str()), ("resolved", "In PagerDuty"));
}

/// Whether a backend of this test's database waits on a lock in a statement
/// containing `fragment`.
async fn waits_in(pool: &PgPool, fragment: &str) -> bool {
  sqlx::query_scalar(
    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database() AND wait_event_type = 'Lock' AND strpos(query, $1) > 0)",
  )
  .bind(fragment)
  .fetch_one(pool)
  .await
  .unwrap()
}

/// Polls until `ready` holds, for ten seconds at most.
async fn until<F, Fut>(what: &str, mut ready: F)
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = bool>,
{
  for _ in 0..200 {
    if ready().await {
      return;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
  }
  panic!("timed out waiting until {what}");
}

/// An edit and the scheduler take a check's row and its schedules in one
/// order. The edit is held after it has locked the check, on a location it
/// reads `FOR SHARE` that a third connection holds; the scheduler then
/// claims the due schedules and inserts their jobs, whose foreign key reads
/// the check; then the location is let go and the edit moves the schedules
/// on. Taken in opposite orders, Postgres broke the cycle by failing one.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn editing_a_check_beside_the_scheduler_never_deadlocks(pool: PgPool) {
  let setup = setup(pool.clone(), json!({})).await;
  let [office, branch] = setup.locations;
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 second' WHERE check_id = $1")
    .bind(setup.check)
    .execute(&pool)
    .await
    .unwrap();
  let mut holder = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM locations WHERE id = $1 FOR NO KEY UPDATE")
    .bind(office)
    .execute(&mut *holder)
    .await
    .unwrap();

  let held = "FROM locations WHERE id = ANY($1) FOR SHARE";
  let path = format!("/api/v1/orgs/{}/projects/web/checks/{}", setup.slug, setup.check);
  let edit = setup.app.request(
    axum::http::Method::PUT,
    &path,
    Some(&setup.cookie),
    Some(json!({ "name": "Health", "kind": "http", "intervalSeconds": 30,
      "config": { "url": "https://example.com/health" }, "locations": [office, branch] })),
  );
  let scheduled = std::sync::atomic::AtomicBool::new(false);
  let schedule = async {
    until("the edit waits on the location", || waits_in(&pool, held)).await;
    let outcome = ferricheck_server::engine::scheduler::schedule_due(&setup.app.state).await;
    scheduled.store(true, std::sync::atomic::Ordering::SeqCst);
    outcome
  };
  let release = async {
    until("the edit waits on the location", || waits_in(&pool, held)).await;
    // The statement's text is cut short where Postgres keeps it, so it is
    // known by its start.
    until("the scheduler is done or waits", || async {
      scheduled.load(std::sync::atomic::Ordering::SeqCst) || waits_in(&pool, "FROM schedules s").await
    })
    .await;
    holder.commit().await.unwrap();
  };
  let (edited, claimed, ()) = tokio::join!(edit, schedule, release);
  assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
  claimed.expect("the scheduler's claim is not chosen to break a deadlock");
}

/// Deleting a project locks its row and then drops its checks' schedules,
/// while a job the scheduler inserts reads the project through its foreign
/// key. Held after the project by a check a third connection holds `FOR
/// SHARE`, the deletion meets a claim of the same check's schedules.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deleting_a_project_beside_the_scheduler_never_deadlocks(pool: PgPool) {
  let setup = setup(pool.clone(), json!({})).await;
  let other = setup
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects", setup.slug),
      &setup.cookie,
      json!({ "name": "Spare" }),
    )
    .await;
  assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 second' WHERE check_id = $1")
    .bind(setup.check)
    .execute(&pool)
    .await
    .unwrap();
  let mut holder = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM checks WHERE id = $1 FOR SHARE")
    .bind(setup.check)
    .execute(&mut *holder)
    .await
    .unwrap();

  let held = "UPDATE checks SET enabled = false, paused_with_project = true";
  let path = format!("/api/v1/orgs/{}/projects/web", setup.slug);
  let delete = setup
    .app
    .request(axum::http::Method::DELETE, &path, Some(&setup.cookie), None);
  let scheduled = std::sync::atomic::AtomicBool::new(false);
  let schedule = async {
    until("the deletion waits on the check", || waits_in(&pool, held)).await;
    let outcome = ferricheck_server::engine::scheduler::schedule_due(&setup.app.state).await;
    scheduled.store(true, std::sync::atomic::Ordering::SeqCst);
    outcome
  };
  let release = async {
    until("the deletion waits on the check", || waits_in(&pool, held)).await;
    until("the scheduler is done or waits", || async {
      scheduled.load(std::sync::atomic::Ordering::SeqCst) || waits_in(&pool, "FROM schedules s").await
    })
    .await;
    holder.commit().await.unwrap();
  };
  let (deleted, claimed, ()) = tokio::join!(delete, schedule, release);
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  claimed.expect("the scheduler's claim is not chosen to break a deadlock");
}
