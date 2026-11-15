//! Browser check runs on the shared results model: each attempt's tests in
//! `test_results` under identities scoped to the check, flaky by the
//! definition suites use, and a test's history across runs.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{Artifact, ArtifactKind, RunDetail, RunReport};
use ferricheck_core::suite::{AttachedArtifact, ForwardedEvent, ListedTest, UnitResults};
use ferricheck_core::{ErrorCause, RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Setup {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  check: Uuid,
  location: Uuid,
}

/// A browser check with two tests and a retry.
async fn setup(pool: PgPool) -> Setup {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, _) = app.location(&cookie, &slug).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/checks"),
      &cookie,
      json!({ "name": "Shop", "kind": "browser", "intervalSeconds": 3600, "retries": 2,
              "config": { "script": "import { test } from '@ferridriver/test';" }, "locations": [location] }),
    )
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
    location: location.parse().unwrap(),
    app,
    cookie,
    slug,
  }
}

fn listed(stable_id: &str, title: &str) -> ListedTest {
  serde_json::from_value(json!({ "stableId": stable_id, "file": "check.test.ts", "line": 2,
    "titlePath": ["check.test.ts", title] }))
  .unwrap()
}

/// The script's two tests: `home loads` and `checkout pays`.
fn tests() -> Vec<ListedTest> {
  vec![listed("s-home", "home loads"), listed("s-pay", "checkout pays")]
}

fn trace(job: Uuid, name: &str) -> Artifact {
  Artifact {
    name: name.to_owned(),
    key: format!("orgs/x/checks/y/{job}/{name}"),
    content_type: "application/zip".to_owned(),
    size: 2048,
    kind: Some(ArtifactKind::Trace),
    expires_at: None,
  }
}

/// A `test-finished` event as the runner forwards it, with its trace.
fn finished(seq: u64, stable_id: &str, title: &str, status: &str, trace: Option<&Artifact>) -> ForwardedEvent {
  let mut outcome = json!({
    "test_id": { "file": "check.test.ts", "suite": "check.test.ts", "name": title, "root_path": "check.test.ts" },
    "status": status, "duration_ms": 400 + seq * 100, "attempt": 1, "max_attempts": 1,
    "attachments": [{ "name": "trace", "content_type": "application/zip", "path": "/out/t.zip" }],
    "steps": [{ "step_id": "pw:api@0", "title": "Navigate", "category": "pw-api", "duration_ms": 30, "status": "passed" }],
  });
  if status == "failed" {
    outcome["error"] = json!({ "message": "expected the cart to load" });
  }
  ForwardedEvent {
    seq,
    stable_id: Some(stable_id.to_owned()),
    event: json!({ "kind": "test-finished", "outcome": outcome }),
    artifacts: trace
      .map(|artifact| AttachedArtifact {
        attachment: Some(0),
        artifact: artifact.clone(),
      })
      .into_iter()
      .collect(),
    visual: Vec::new(),
  }
}

/// What one attempt of the check reports.
struct Report {
  attempt: u16,
  delivery: u16,
  retry_of: Option<Uuid>,
  pay: &'static str,
  cause: Option<ErrorCause>,
}

/// Records one attempt of the check: `home loads` passes, `checkout pays`
/// ends as `pay` says, and the failing test keeps its trace.
async fn record(setup: &Setup, attempt: Report) -> Uuid {
  let job = Uuid::now_v7();
  let kept = trace(job, "trace-2.zip");
  let failed = attempt.pay == "failed";
  let status = match attempt.cause {
    Some(_) => RunStatus::Error,
    None if failed => RunStatus::Failed,
    None => RunStatus::Passed,
  };
  let outcome = record_run(
    &setup.app.state,
    RunInput {
      org_id: setup.org,
      check_id: setup.check,
      location_id: setup.location,
      runner_id: None,
      job: None,
      trigger: if attempt.retry_of.is_some() {
        Trigger::Retry
      } else {
        Trigger::Schedule
      },
      attempt: attempt.attempt,
      delivery: attempt.delivery,
      retry_of: attempt.retry_of,
      judged_location_id: None,
      missed_deadline: false,
      report: RunReport {
        status,
        started_at: Utc::now(),
        duration_ms: 900,
        error: failed.then(|| "checkout pays: expected the cart to load".to_owned()),
        cause: attempt.cause,
        detail: RunDetail::default(),
        artifacts: if failed { vec![kept.clone()] } else { Vec::new() },
        trace: None,
        browser: None,
        results: Some(UnitResults {
          tests: tests(),
          finished: vec![
            finished(1, "s-home", "home loads", "passed", None),
            finished(2, "s-pay", "checkout pays", attempt.pay, failed.then_some(&kept)),
          ],
        }),
      },
    },
  )
  .await
  .unwrap();
  outcome.run_id
}

async fn get(setup: &Setup, path: &str) -> Value {
  let response = setup
    .app
    .get(
      &common::org_path(&setup.slug, path.trim_start_matches('/')),
      &setup.cookie,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{path}: {}", response.body);
  response.body
}

/// A result as recorded: source, stable id, status, attempt, final, run, first run.
type Row = (String, String, String, i16, bool, Option<Uuid>, Option<Uuid>);

fn by_title<'a>(tests: &'a Value, title: &str) -> &'a Value {
  tests["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|test| test["titlePath"][1] == title)
    .unwrap_or_else(|| panic!("no {title} in {tests}"))
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_check_attempts_record_their_tests_and_flake_across_the_chain(pool: PgPool) {
  let setup = setup(pool).await;
  let first = record(
    &setup,
    Report {
      attempt: 0,
      delivery: 1,
      retry_of: None,
      pay: "failed",
      cause: None,
    },
  )
  .await;

  // One result per test, under identities scoped to the check.
  let rows: Vec<Row> = sqlx::query_as(
    "SELECT t.source, t.stable_id, r.status, r.attempt, r.final, r.run_id, r.first_run_id
     FROM test_results r JOIN tests t ON t.id = r.test_id WHERE t.check_id = $1 ORDER BY r.seq",
  )
  .bind(setup.check)
  .fetch_all(&setup.app.state.db)
  .await
  .unwrap();
  let source = format!("check:{}", setup.check);
  assert_eq!(
    rows,
    [
      (
        source.clone(),
        "s-home".into(),
        "passed".into(),
        0,
        false,
        Some(first),
        Some(first)
      ),
      (
        source.clone(),
        "s-pay".into(),
        "failed".into(),
        0,
        false,
        Some(first),
        Some(first)
      ),
    ],
    "a failed attempt with retries left is not final"
  );
  let artifacts: Value = sqlx::query_scalar(
    "SELECT r.artifacts FROM test_results r JOIN tests t ON t.id = r.test_id WHERE t.stable_id = 's-pay'",
  )
  .fetch_one(&setup.app.state.db)
  .await
  .unwrap();
  assert_eq!(artifacts[0]["name"], "trace-2.zip", "{artifacts}");
  assert_eq!(artifacts[0]["kind"], "trace");
  assert!(artifacts[0]["expiresAt"].is_string(), "the run's expiry: {artifacts}");

  // The retry is lost to the platform: its tests are not recorded, and the
  // chain carries on through it.
  let lost = record(
    &setup,
    Report {
      attempt: 1,
      delivery: 1,
      retry_of: Some(first),
      pay: "failed",
      cause: Some(ErrorCause::Platform),
    },
  )
  .await;
  let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM test_results WHERE run_id = $1")
    .bind(lost)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(recorded, 0, "a platform error says nothing about the tests");

  let passed = record(
    &setup,
    Report {
      attempt: 1,
      delivery: 2,
      retry_of: Some(lost),
      pay: "passed",
      cause: None,
    },
  )
  .await;
  let run = get(&setup, &format!("/runs/{passed}")).await;
  assert_eq!(run["status"], "passed");
  assert_eq!(run["flaky"], true, "a test failed earlier in the chain and passed now");

  // The run page's tests: each with its attempts across the chain.
  for id in [first, passed] {
    let tests = get(&setup, &format!("/runs/{id}/tests")).await;
    assert_eq!(tests["items"].as_array().unwrap().len(), 2, "{tests}");
    let pay = by_title(&tests, "checkout pays");
    assert_eq!(pay["outcome"], "flaky", "{pay}");
    let attempts = pay["attempts"].as_array().unwrap();
    let seen: Vec<(i64, &str, &str)> = attempts
      .iter()
      .map(|a| {
        (
          a["attempt"].as_i64().unwrap(),
          a["status"].as_str().unwrap(),
          a["runId"].as_str().unwrap(),
        )
      })
      .collect();
    assert_eq!(
      seen,
      [
        (0, "failed", first.to_string().as_str()),
        (1, "passed", passed.to_string().as_str())
      ]
    );
    assert_eq!(attempts[0]["artifacts"][0]["name"], "trace-2.zip");
    assert_eq!(attempts[0]["locationId"], setup.location.to_string());
    assert!(attempts[0]["unit"].is_null());
    assert_eq!(by_title(&tests, "home loads")["outcome"], "passed");
  }

  // The next scheduled run passes outright.
  let steady = record(
    &setup,
    Report {
      attempt: 0,
      delivery: 1,
      retry_of: None,
      pay: "passed",
      cause: None,
    },
  )
  .await;
  assert_eq!(get(&setup, &format!("/runs/{steady}")).await["flaky"], false);

  // The test page reads a monitor's test the way it reads a suite's.
  let pay_id: Uuid = sqlx::query_scalar("SELECT id FROM tests WHERE check_id = $1 AND stable_id = 's-pay'")
    .bind(setup.check)
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  let test = get(&setup, &format!("/tests/{pay_id}")).await;
  assert_eq!(test["checkId"], setup.check.to_string());
  assert_eq!(test["checkName"], "Shop");
  assert_eq!(test["source"], source);
  let history: Vec<(&str, &str, i64)> = test["history"]
    .as_array()
    .unwrap()
    .iter()
    .map(|run| {
      (
        run["outcome"].as_str().unwrap(),
        run["runId"].as_str().unwrap(),
        run["attempts"].as_i64().unwrap(),
      )
    })
    .collect();
  assert_eq!(
    history,
    [
      ("passed", steady.to_string().as_str(), 1),
      ("flaky", passed.to_string().as_str(), 2)
    ],
    "newest first, each chain once, linked by its last attempt"
  );
  assert_eq!(test["history"][1]["runStatus"], "passed");
  assert!(test["history"][0]["suiteRunId"].is_null());
  assert_eq!(test["stats"]["runs"], 2);
  assert_eq!(test["stats"]["flaky"], 1);
  assert_eq!(test["stats"]["flakeRate"], 0.5);
  assert_eq!(test["stats"]["medianMs"], 600, "the median of its passing attempts");

  // The check lists its tests with the same figures.
  let tests = get(&setup, &format!("/checks/{}/tests", setup.check)).await;
  let pay = by_title(&tests, "checkout pays");
  assert_eq!(pay["latest"], "passed");
  assert_eq!(pay["stats"]["flaky"], 1);
  assert_eq!(by_title(&tests, "home loads")["stats"]["flaky"], 0);

  // And the check's flake rate counts the flaky run, judged once.
  let stats = get(&setup, &format!("/checks/{}/stats?window=24h", setup.check)).await;
  assert_eq!(stats["total"]["runs"], 2, "{stats}");
  assert_eq!(stats["total"]["flaky"], 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_deleted_takes_its_tests_and_results(pool: PgPool) {
  let setup = setup(pool).await;
  record(
    &setup,
    Report {
      attempt: 0,
      delivery: 1,
      retry_of: None,
      pay: "passed",
      cause: None,
    },
  )
  .await;
  let deleted = setup
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/projects/web/checks/{}", setup.slug, setup.check),
      Some(&setup.cookie),
      None,
    )
    .await;
  assert!(deleted.status.is_success(), "{}", deleted.body);
  let left: i64 = sqlx::query_scalar("SELECT count(*) FROM test_results")
    .fetch_one(&setup.app.state.db)
    .await
    .unwrap();
  assert_eq!(left, 0);
}
