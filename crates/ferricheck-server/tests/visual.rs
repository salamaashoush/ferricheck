#![cfg(test)]

//! Visual comparisons through the API and the runner protocol, the runner's
//! side played by hand: managed baselines per branch with fallback to the
//! default branch, review and its scope and confirmation, merging, a
//! monitor adopting its first screenshot, and the images outliving the
//! blob sweep.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::suite::{ForwardedEvent, Manifest, ManifestFile, UnitResults, pack_header, sha256_hex};
use ferricheck_core::visual::{VisualRecord, VisualStatus};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PLATFORM: &str = "linux-x64";

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  runner: String,
  key: String,
  project: String,
}

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (_, runner) = app.location(&cookie, &slug).await;
  let project = app.project(&cookie, &slug).await;
  let key = api_key(&app, &cookie, &slug, json!({ "name": "ci", "scopes": ["suites:run"] })).await;
  Place {
    app,
    cookie,
    slug,
    runner,
    key,
    project,
  }
}

async fn api_key(app: &TestApp, cookie: &str, slug: &str, body: Value) -> String {
  let key = app.post(&format!("/api/v1/orgs/{slug}/api-keys"), cookie, body).await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  key.body["token"].as_str().unwrap().to_owned()
}

async fn raw(
  app: &TestApp,
  method: Method,
  path: &str,
  key: &str,
  content_type: &str,
  body: Vec<u8>,
) -> (StatusCode, Value) {
  let request = Request::builder()
    .method(method)
    .uri(path)
    .header(header::AUTHORIZATION, format!("Bearer {key}"))
    .header(header::CONTENT_TYPE, content_type)
    .body(Body::from(body))
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let status = response.status();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn pack(blobs: &[&[u8]]) -> Vec<u8> {
  let mut body = Vec::new();
  for blob in blobs {
    body.extend_from_slice(pack_header(&sha256_hex(blob), blob.len() as u64).as_bytes());
    body.extend_from_slice(blob);
  }
  body
}

async fn set_settings(place: &Place, baselines: &str, missing: &str) {
  let settings = place
    .app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{}/projects/{}/visual/settings", place.slug, place.project),
      Some(&place.cookie),
      Some(json!({ "baselines": baselines, "branch": "main", "missing": missing })),
    )
    .await;
  assert_eq!(settings.status, StatusCode::OK, "{}", settings.body);
}

/// Ships a one-test suite (`home`) once; returns the manifest's and the
/// listing's digests.
async fn ship(place: &Place) -> (String, String) {
  let spec = b"import { test, expect } from '@ferridriver/test';".to_vec();
  let listing = serde_json::to_vec(&json!({ "schema": 1, "errors": [], "tests": [
    { "stableId": "id-home", "project": "", "file": "tests/a.spec.ts", "line": 1,
      "titlePath": ["tests/a.spec.ts", "home"], "tags": [], "annotations": [], "retries": 0, "timeout": 5000,
      "groupKey": null, "repeatEachIndex": 0 },
  ] }))
  .unwrap();
  let (status, body) = raw(
    &place.app,
    Method::POST,
    &format!("/api/v1/orgs/{}/projects/web/blobs", place.slug),
    &place.key,
    "application/octet-stream",
    pack(&[&spec, &listing]),
  )
  .await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let manifest = Manifest::new(vec![ManifestFile {
    path: "tests/a.spec.ts".into(),
    digest: sha256_hex(&spec),
    size: spec.len() as u64,
    executable: false,
  }]);
  let digest = manifest.digest();
  let (status, body) = raw(
    &place.app,
    Method::PUT,
    &format!("/api/v1/orgs/{}/projects/web/manifests/{digest}", place.slug),
    &place.key,
    "application/json",
    manifest.to_bytes(),
  )
  .await;
  assert!(status.is_success(), "{body}");
  (digest, sha256_hex(&listing))
}

fn capabilities() -> Value {
  json!({
    "kinds": ["run", "trial", "recording", "suite"],
    "browsers": [{ "name": "chromium", "version": "1.0" }],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 8, "free": 8 } },
    "labels": [],
    "isolation": "process",
  })
}

/// Starts a run of the suite on `branch` and leases its one unit.
async fn run_on(place: &Place, suite: &(String, String), branch: &str) -> (String, Value, String) {
  let started = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &place.key,
      json!({ "manifest": suite.0, "listing": suite.1, "location": "office",
              "ci": { "branch": branch, "buildId": Uuid::now_v7().to_string() } }),
    )
    .await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  let claimed = place
    .app
    .post(
      "/runner/v1/claim",
      &place.runner,
      json!({ "capacity": 8, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let offer = &claimed.body["offers"][0];
  let token = offer["token"].as_str().unwrap().to_owned();
  let job = place
    .app
    .post(
      &format!("/runner/v1/jobs/{}/ack", offer["id"].as_str().unwrap()),
      &token,
      json!({}),
    )
    .await;
  assert_eq!(job.status, StatusCode::OK, "{}", job.body);
  (started.body["id"].as_str().unwrap().to_owned(), job.body, token)
}

async fn baselines_for(place: &Place, job: &Value, token: &str) -> Value {
  let response = place
    .app
    .get(
      &format!(
        "/runner/v1/jobs/{}/baselines?platform={PLATFORM}",
        job["id"].as_str().unwrap()
      ),
      token,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  response.body["baselines"].clone()
}

/// Keeps `images` as the job's blobs, as a worker does after a test.
async fn keep(place: &Place, job: &Value, token: &str, images: &[&[u8]]) {
  let digests: Vec<String> = images.iter().map(|image| sha256_hex(image)).collect();
  let id = job["id"].as_str().unwrap();
  let missing = place
    .app
    .post(
      &format!("/runner/v1/jobs/{id}/blobs/missing"),
      token,
      json!({ "digests": digests }),
    )
    .await;
  assert_eq!(missing.status, StatusCode::OK, "{}", missing.body);
  let wanted: Vec<&[u8]> = images
    .iter()
    .copied()
    .filter(|image| {
      missing.body["missing"]
        .as_array()
        .unwrap()
        .contains(&json!(sha256_hex(image)))
    })
    .collect();
  if !wanted.is_empty() {
    let (status, body) = raw(
      &place.app,
      Method::POST,
      &format!("/runner/v1/jobs/{id}/blobs/upload"),
      token,
      "application/octet-stream",
      pack(&wanted),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
  }
}

fn record(name: &str, status: VisualStatus, actual: Option<&[u8]>, expected: Option<&[u8]>) -> VisualRecord {
  VisualRecord {
    name: name.to_owned(),
    status,
    path: Some(format!("tests/a.spec.ts/{name}")),
    platform: PLATFORM.to_owned(),
    failed: status == VisualStatus::Changed,
    message: None,
    diff_pixels: (status == VisualStatus::Changed).then_some(120),
    diff_ratio: (status == VisualStatus::Changed).then_some(0.012),
    width: Some(100),
    height: Some(100),
    threshold: None,
    max_diff_pixels: None,
    max_diff_pixel_ratio: Some(0.01),
    actual: actual.map(sha256_hex),
    expected: expected.map(sha256_hex),
    diff: None,
  }
}

/// Reports the unit's one test with `records` and ends the unit.
async fn finish(place: &Place, job: &Value, token: &str, records: Vec<VisualRecord>) {
  let failed = records.iter().any(|r| r.failed);
  let event = json!({
    "seq": 1,
    "stableId": "id-home",
    "event": { "kind": "test-finished", "outcome": {
      "test_id": { "file": "tests/a.spec.ts", "suite": "tests/a.spec.ts", "name": "home",
                   "root_path": "tests/a.spec.ts", "repeat_each_index": 0 },
      "status": if failed { "failed" } else { "passed" }, "duration_ms": 40, "attempt": 1, "max_attempts": 1,
      "error": if failed { json!({ "message": "Screenshot comparison failed:\n\n  120 pixels differ" }) } else { Value::Null },
      "attachments": [], "steps": [],
    } },
    "visual": records,
  });
  let id = job["id"].as_str().unwrap();
  let ack = place
    .app
    .post(
      &format!("/runner/v1/jobs/{id}/events"),
      token,
      json!({ "events": [event] }),
    )
    .await;
  assert_eq!(ack.status, StatusCode::OK, "{}", ack.body);
  let done = place
    .app
    .post(
      &format!("/runner/v1/jobs/{id}/outcome"),
      token,
      json!({ "exitCode": i32::from(failed), "seq": 1, "durationMs": 50 }),
    )
    .await;
  assert_eq!(done.status, StatusCode::NO_CONTENT, "{}", done.body);
}

async fn comparisons(place: &Place, query: &str) -> Value {
  let response = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/visual/comparisons?{query}", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  response.body
}

async fn review(place: &Place, auth: &str, ids: &[&str], decision: &str) -> common::Response {
  place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/visual/review", place.slug),
      auth,
      json!({ "comparisons": ids, "decision": decision }),
    )
    .await
}

async fn baselines_on(place: &Place, branch: &str) -> Value {
  let response = place
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/visual/baselines?branch={branch}",
        place.slug
      ),
      &place.cookie,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  response.body["items"].clone()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn managed_baselines_are_approved_per_branch_and_merged(pool: PgPool) {
  let place = place(pool).await;
  set_settings(&place, "managed", "new").await;
  let settings = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/{}/visual/settings", place.slug, place.project),
      &place.cookie,
    )
    .await;
  assert_eq!(
    settings.body,
    json!({ "baselines": "managed", "branch": "main", "missing": "new" })
  );
  let suite = ship(&place).await;
  let (first_run, job, token) = run_on(&place, &suite, "feature/hero").await;
  assert_eq!(job["visual"], json!({ "managed": true, "update": "missing" }));
  assert_eq!(baselines_for(&place, &job, &token).await, json!([]));

  // A first screenshot is new: recorded for review, its image kept by digest.
  let hero: &[u8] = b"hero, first look";
  keep(&place, &job, &token, &[hero]).await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::New, Some(hero), None)],
  )
  .await;
  let listed = comparisons(&place, &format!("suiteRun={first_run}")).await;
  let item = &listed["items"][0];
  assert_eq!(item["status"], "new");
  assert_eq!(item["review"], "unreviewed");
  assert_eq!(item["branch"], "feature/hero");
  assert_eq!(
    item["images"],
    json!({ "actual": true, "expected": false, "diff": false })
  );
  assert_eq!(listed["summary"]["unreviewed"], 1);
  assert!(
    listed["url"]
      .as_str()
      .unwrap()
      .ends_with(&format!("/runs/{first_run}/visual"))
  );
  let run = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{first_run}", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(run.body["visual"]["new"], 1, "{}", run.body);
  assert!(run.body["visualUrl"].as_str().unwrap().ends_with("/visual"));

  // The image, by content, cached for good.
  let id = item["id"].as_str().unwrap().to_owned();
  let image_path = format!(
    "/api/v1/orgs/{}/projects/web/visual/comparisons/{id}/images/actual",
    place.slug
  );
  let (status, headers, bytes) = place.app.raw(&image_path, &place.cookie, None).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(&bytes[..], hero);
  assert!(headers[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
  let (status, _, _) = place
    .app
    .raw(
      &format!(
        "/api/v1/orgs/{}/projects/web/visual/comparisons/{id}/images/diff",
        place.slug
      ),
      &place.cookie,
      None,
    )
    .await;
  assert_eq!(status, StatusCode::NOT_FOUND, "a new screenshot has no diff");

  // Approving makes it the branch's baseline, and says who.
  let approved = review(&place, &place.cookie, &[&id], "approve").await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  assert_eq!(approved.body["baselines"], 1);
  let item = &comparisons(&place, &format!("suiteRun={first_run}&review=approved")).await["items"][0];
  assert_eq!(item["reviewedBy"], "Salama");
  assert_eq!(item["reviewVia"], "session");
  let on_branch = baselines_on(&place, "feature/hero").await;
  assert_eq!(on_branch.as_array().unwrap().len(), 1, "{on_branch}");
  assert_eq!(on_branch[0]["approvedBy"], "Salama");
  assert_eq!(baselines_on(&place, "main").await, json!([]));

  // The branch's next run gets it; another branch falls back to the default
  // branch, which has none yet.
  let (_, job, token) = run_on(&place, &suite, "feature/hero").await;
  let given = baselines_for(&place, &job, &token).await;
  assert_eq!(given[0]["digest"], sha256_hex(hero));
  assert_eq!(given[0]["path"], "tests/a.spec.ts/hero.png");
  assert_eq!(given[0]["stableId"], "id-home");
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::Passed, None, Some(hero))],
  )
  .await;
  let (_, job, token) = run_on(&place, &suite, "feature/other").await;
  assert_eq!(baselines_for(&place, &job, &token).await, json!([]));
  finish(&place, &job, &token, Vec::new()).await;

  // Merged, the default branch has it and every branch falls back to it.
  let merged = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/visual/merge", place.slug),
      &place.cookie,
      json!({ "branch": "feature/hero", "dryRun": true }),
    )
    .await;
  assert_eq!(merged.status, StatusCode::OK, "{}", merged.body);
  assert_eq!(
    (merged.body["added"].clone(), merged.body["dryRun"].clone()),
    (json!(1), json!(true))
  );
  assert_eq!(baselines_on(&place, "main").await, json!([]), "a dry run moves nothing");
  let merged = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/visual/merge", place.slug),
      &place.cookie,
      json!({ "branch": "feature/hero" }),
    )
    .await;
  assert_eq!(merged.status, StatusCode::OK, "{}", merged.body);
  assert_eq!(baselines_on(&place, "main").await.as_array().unwrap().len(), 1);
  assert_eq!(baselines_on(&place, "feature/hero").await, json!([]));
  let into_itself = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/visual/merge", place.slug),
      &place.cookie,
      json!({ "branch": "main" }),
    )
    .await;
  assert_eq!(
    into_itself.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    into_itself.body
  );

  // A change on another branch: compared with the default branch's
  // baseline, rejected, and the same image seen again keeps the rejection.
  let changed: &[u8] = b"hero, broken";
  let (second_run, job, token) = run_on(&place, &suite, "feature/broken").await;
  assert_eq!(baselines_for(&place, &job, &token).await[0]["digest"], sha256_hex(hero));
  keep(&place, &job, &token, &[changed, hero]).await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::Changed, Some(changed), Some(hero))],
  )
  .await;
  let item = comparisons(&place, &format!("suiteRun={second_run}")).await["items"][0].clone();
  assert_eq!(item["baselineBranch"], "main", "{item}");
  assert_eq!(item["diffRatio"], 0.012);
  let rejected = review(&place, &place.cookie, &[item["id"].as_str().unwrap()], "reject").await;
  assert_eq!(rejected.status, StatusCode::OK, "{}", rejected.body);
  assert_eq!(rejected.body["baselines"], 0);
  let (third_run, job, token) = run_on(&place, &suite, "feature/broken").await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::Changed, Some(changed), Some(hero))],
  )
  .await;
  let again = &comparisons(&place, &format!("suiteRun={third_run}")).await["items"][0];
  assert_eq!(again["review"], "rejected", "a rejected image stays rejected: {again}");
  assert_eq!(baselines_on(&place, "main").await[0]["approvedBy"], "Salama");

  // Baselines kept in the repository are not approved here.
  set_settings(&place, "repository", "new").await;
  let (repo_run, job, token) = run_on(&place, &suite, "feature/repo").await;
  assert_eq!(job["visual"], json!({ "managed": false }));
  assert_eq!(baselines_for(&place, &job, &token).await, json!([]));
  keep(&place, &job, &token, &[changed]).await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::Changed, Some(changed), Some(hero))],
  )
  .await;
  let item = &comparisons(&place, &format!("suiteRun={repo_run}")).await["items"][0];
  assert_eq!(item["managed"], false);
  let refused = review(&place, &place.cookie, &[item["id"].as_str().unwrap()], "approve").await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("repository")
  );

  // Every decision is in the audit log.
  let audit = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/audit?action=visual.*", place.slug),
      &place.cookie,
    )
    .await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|entry| entry["action"].as_str())
    .collect();
  for action in ["visual.approved", "visual.rejected", "visual.merged"] {
    assert!(actions.contains(&action), "{action} in {actions:?}");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn approving_takes_its_scope_and_wide_changes_confirm(pool: PgPool) {
  let place = place(pool).await;
  set_settings(&place, "managed", "fail").await;
  let suite = ship(&place).await;
  let (run, job, token) = run_on(&place, &suite, "main").await;
  assert_eq!(job["visual"]["update"], "default", "a missing baseline fails the test");
  let images: Vec<Vec<u8>> = (0..12).map(|n| format!("shot {n}").into_bytes()).collect();
  let refs: Vec<&[u8]> = images.iter().map(Vec::as_slice).collect();
  keep(&place, &job, &token, &refs).await;
  let records = images
    .iter()
    .enumerate()
    .map(|(n, image)| record(&format!("shot-{n}.png"), VisualStatus::New, Some(image), None))
    .collect();
  finish(&place, &job, &token, records).await;
  let items = comparisons(&place, &format!("suiteRun={run}")).await["items"].clone();
  let ids: Vec<&str> = items
    .as_array()
    .unwrap()
    .iter()
    .map(|i| i["id"].as_str().unwrap())
    .collect();
  assert_eq!(ids.len(), 12);

  let reader = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "read", "scopes": ["checks:read"] }),
  )
  .await;
  assert_eq!(
    comparisons(&place, &format!("suiteRun={run}")).await["summary"]["new"],
    12
  );
  let denied = review(&place, &reader, &ids[..1], "approve").await;
  assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);

  let approver = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "approver", "scopes": ["visual:approve"] }),
  )
  .await;
  let one = review(&place, &approver, &ids[..1], "approve").await;
  assert_eq!(one.status, StatusCode::OK, "a narrow decision goes ahead: {}", one.body);
  assert_eq!(one.body["approved"], 1);

  let wide = review(&place, &approver, &ids[1..], "approve").await;
  assert_eq!(wide.status, StatusCode::PRECONDITION_REQUIRED, "{}", wide.body);
  let confirmation = &wide.body["error"]["confirmation"];
  assert_eq!(confirmation["plan"]["comparisons"].as_array().unwrap().len(), 11);
  let unchanged = comparisons(&place, &format!("suiteRun={run}&review=approved")).await;
  assert_eq!(
    unchanged["items"].as_array().unwrap().len(),
    1,
    "the plan changed nothing"
  );
  let confirmed = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/visual/review", place.slug),
      &approver,
      json!({ "comparisons": &ids[1..], "decision": "approve", "confirmation": confirmation["token"] }),
    )
    .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  assert_eq!(confirmed.body["baselines"], 11);
  let audit = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/audit?action=visual.approved", place.slug),
      &place.cookie,
    )
    .await;
  assert!(
    audit.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|e| e["data"]["count"] == 11),
    "{}",
    audit.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_monitor_adopts_its_first_screenshot_and_its_images_outlive_the_sweep(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &slug).await;
  let (location, _) = app.location(&cookie, &slug).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/checks"),
      &cookie,
      json!({ "name": "Home", "kind": "browser", "intervalSeconds": 3600,
              "config": { "script": "import { test } from '@ferridriver/test';",
                          "visual": { "policy": "record", "mask": [" .clock "], "maxDiffPixelRatio": 0.02 } },
              "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  assert_eq!(
    check.body["config"]["visual"]["mask"],
    json!([".clock"]),
    "{}",
    check.body
  );
  let bad = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/checks"),
      &cookie,
      json!({ "name": "Bad", "kind": "browser", "intervalSeconds": 3600,
              "config": { "script": "x", "visual": { "threshold": 3 } }, "locations": [location] }),
    )
    .await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.body);
  assert_eq!(bad.body["error"]["field"], "config.visual.threshold");
  let check_id: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let first: &[u8] = b"home, first look";
  let second: &[u8] = b"home, a banner appeared";
  for image in [first, second] {
    sqlx::query("INSERT INTO blobs (org_id, digest, size) VALUES ($1, $2, $3)")
      .bind(org)
      .bind(sha256_hex(image))
      .bind(i64::try_from(image.len()).unwrap())
      .execute(&app.state.db)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO blob_projects (org_id, digest, project_id) SELECT $1, $2, project_id FROM checks WHERE id = $3",
    )
    .bind(org)
    .bind(sha256_hex(image))
    .bind(check_id)
    .execute(&app.state.db)
    .await
    .unwrap();
    app
      .state
      .storage
      .put(
        &ferricheck_server::storage::Storage::blob_key(org, &sha256_hex(image)),
        image.to_vec().into(),
      )
      .await
      .unwrap();
  }
  let report = |status: VisualStatus, actual: &[u8], expected: Option<&[u8]>| {
    let mut visual = record("home.png", status, Some(actual), expected);
    visual.path = Some("check.test.ts/home.png".to_owned());
    RunReport {
      status: RunStatus::Passed,
      started_at: Utc::now(),
      duration_ms: 900,
      error: None,
      cause: None,
      detail: RunDetail::default(),
      artifacts: Vec::new(),
      trace: None,
      browser: None,
      results: Some(UnitResults {
        tests: vec![
          serde_json::from_value(json!({ "stableId": "s-home", "file": "check.test.ts", "line": 2,
                                          "titlePath": ["check.test.ts", "home"] }))
          .unwrap(),
        ],
        finished: vec![ForwardedEvent {
          seq: 1,
          stable_id: Some("s-home".to_owned()),
          event: json!({ "kind": "test-finished", "outcome": { "status": "passed", "attempt": 1, "max_attempts": 1,
                                                               "duration_ms": 10, "attachments": [] } }),
          artifacts: Vec::new(),
          visual: vec![visual],
        }],
      }),
    }
  };
  let input = |report: RunReport| RunInput {
    org_id: org,
    check_id,
    location_id: location.parse().unwrap(),
    runner_id: None,
    job: None,
    trigger: Trigger::Schedule,
    attempt: 0,
    delivery: 1,
    retry_of: None,
    judged_location_id: None,
    missed_deadline: false,
    report,
  };
  record_run(&app.state, input(report(VisualStatus::New, first, None)))
    .await
    .unwrap();
  let comparisons = |query: String| {
    let (app, cookie, slug) = (&app, &cookie, &slug);
    async move {
      let response = app
        .get(
          &format!("/api/v1/orgs/{slug}/projects/web/visual/comparisons?{query}"),
          cookie,
        )
        .await;
      assert_eq!(response.status, StatusCode::OK, "{}", response.body);
      response.body
    }
  };
  let adopted = comparisons(format!("check={check_id}&review=approved")).await;
  assert_eq!(adopted["items"][0]["reviewVia"], "system", "{adopted}");
  let baselines: Vec<(String, String, String)> =
    sqlx::query_as("SELECT branch, digest, approved_via FROM visual_baselines WHERE project_id = $1::uuid")
      .bind(&project)
      .fetch_all(&app.state.db)
      .await
      .unwrap();
  assert_eq!(baselines, [("main".to_owned(), sha256_hex(first), "system".to_owned())]);

  // A later change is recorded for review; the run itself passed, as the
  // check's policy says.
  record_run(&app.state, input(report(VisualStatus::Changed, second, Some(first))))
    .await
    .unwrap();
  let changed = comparisons(format!("check={check_id}")).await;
  assert_eq!(changed["items"][0]["status"], "changed", "{changed}");
  assert_eq!(changed["items"][0]["review"], "unreviewed");
  assert_eq!(changed["summary"]["unreviewed"], 1);

  // The sweep leaves every image a baseline or a comparison shows.
  sqlx::query("UPDATE blobs SET used_at = now() - interval '60 days' WHERE org_id = $1")
    .bind(org)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::maintenance::maintain(&app.state)
    .await
    .unwrap();
  let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM blobs WHERE org_id = $1 AND digest = ANY($2)")
    .bind(org)
    .bind(vec![sha256_hex(first), sha256_hex(second)])
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(kept, 2);
}

/// One JSON-RPC call to the MCP endpoint with `token`, answered as JSON or
/// as one server-sent event.
async fn mcp(app: &TestApp, token: &str, message: Value) -> Value {
  let request = Request::builder()
    .method(Method::POST)
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header(header::AUTHORIZATION, format!("Bearer {token}"))
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::ACCEPT, "application/json, text/event-stream")
    .header("mcp-protocol-version", "2025-06-18")
    .body(Body::from(message.to_string()))
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .find_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default())
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_list_changes_and_approve_them_only_once_confirmed(pool: PgPool) {
  let place = place(pool).await;
  set_settings(&place, "managed", "new").await;
  let suite = ship(&place).await;
  let (run, job, token) = run_on(&place, &suite, "main").await;
  let hero: &[u8] = b"hero for an agent";
  keep(&place, &job, &token, &[hero]).await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::New, Some(hero), None)],
  )
  .await;
  let member = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "agent", "role": "member" }),
  )
  .await;
  let viewer = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "watcher", "role": "viewer" }),
  )
  .await;
  let tools = |answer: &Value| -> Vec<String> {
    answer["result"]["tools"]
      .as_array()
      .unwrap()
      .iter()
      .map(|tool| tool["name"].as_str().unwrap().to_owned())
      .collect()
  };
  let listed = tools(
    &mcp(
      &place.app,
      &member,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await,
  );
  for tool in ["list_visual_changes", "review_visual_changes", "merge_visual_baselines"] {
    assert!(listed.contains(&tool.to_owned()), "{tool} in {listed:?}");
  }
  let watching = tools(
    &mcp(
      &place.app,
      &viewer,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await,
  );
  assert!(watching.contains(&"list_visual_changes".to_owned()));
  assert!(
    !watching.contains(&"review_visual_changes".to_owned()),
    "a viewer cannot approve: {watching:?}"
  );

  let changes = mcp(
    &place.app,
    &member,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "list_visual_changes", "arguments": { "project": "web", "suite_run_id": run } } }),
  )
  .await;
  let found = &changes["result"]["structuredContent"];
  assert_eq!(found["summary"]["unreviewed"], 1, "{changes}");
  let id = found["items"][0]["id"].as_str().unwrap().to_owned();
  assert!(
    changes["result"]["content"].to_string().contains("/images/actual"),
    "the screenshot is linked: {changes}"
  );

  // The first call changes nothing and answers with the plan.
  let call = |confirmation: Option<&str>| {
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "review_visual_changes",
                        "arguments": { "project": "web", "comparisons": [id], "decision": "approve",
                                       "confirmation": confirmation } } })
  };
  let held = mcp(&place.app, &member, call(None)).await;
  let error = &held["result"]["structuredContent"]["error"];
  assert_eq!(error["code"], "confirmation_required", "{held}");
  assert_eq!(error["confirmation"]["plan"]["comparisons"][0]["name"], "hero.png");
  assert_eq!(
    comparisons(&place, &format!("suiteRun={run}")).await["summary"]["approved"],
    0
  );
  let token = error["confirmation"]["token"].as_str().unwrap().to_owned();
  let approved = mcp(&place.app, &member, call(Some(&token))).await;
  assert_eq!(approved["result"]["structuredContent"]["approved"], 1, "{approved}");
  let audit = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/audit?action=visual.approved", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(audit.body["items"][0]["authMethod"], "mcp", "{}", audit.body);
}

/// A link shared to a suite run shows its screenshots read only: the list
/// and each image come through the run's own routes, which the link covers,
/// and nothing of the project's visual review, nor any decision.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_shared_suite_run_shows_its_screenshots_read_only(pool: PgPool) {
  let place = place(pool).await;
  set_settings(&place, "managed", "new").await;
  let suite = ship(&place).await;
  let (run, job, token) = run_on(&place, &suite, "main").await;
  let hero: &[u8] = b"hero, as shared";
  keep(&place, &job, &token, &[hero]).await;
  finish(
    &place,
    &job,
    &token,
    vec![record("hero.png", VisualStatus::New, Some(hero), None)],
  )
  .await;
  let made = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/share-links", place.slug),
      &place.cookie,
      json!({ "kind": "suite_run", "objectId": run }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let token = made.body["url"]
    .as_str()
    .unwrap()
    .rsplit('/')
    .next()
    .unwrap()
    .to_owned();
  let opened = place
    .app
    .request(Method::GET, &format!("/api/v1/shared?token={token}"), None, None)
    .await;
  assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
  let shared = opened.headers["set-cookie"]
    .to_str()
    .unwrap()
    .split(';')
    .next()
    .unwrap()
    .to_owned();

  let base = format!("/api/v1/orgs/{}/projects/web", place.slug);
  let listed = place.app.get(&format!("{base}/suite-runs/{run}/visual"), &shared).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(
    listed.body,
    place
      .app
      .get(&format!("{base}/suite-runs/{run}/visual"), &place.cookie)
      .await
      .body,
    "the link reads what a member reads"
  );
  assert_eq!(listed.body["items"][0]["status"], "new");
  let id = listed.body["items"][0]["id"].as_str().unwrap().to_owned();
  let (status, _, bytes) = place
    .app
    .raw(
      &format!("{base}/suite-runs/{run}/visual/{id}/images/actual"),
      &shared,
      None,
    )
    .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(&bytes[..], hero);

  // Not through the project's own visual routes, not another run's, and no
  // decision.
  for refused in [
    format!("{base}/visual/comparisons?suiteRun={run}"),
    format!("{base}/visual/comparisons/{id}/images/actual"),
    format!("{base}/visual/baselines?branch=main"),
    format!("{base}/visual/settings"),
  ] {
    let (status, _, _) = place.app.raw(&refused, &shared, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
  }
  let (other, _, _) = run_on(&place, &suite, "main").await;
  let (status, _, _) = place
    .app
    .raw(
      &format!("{base}/suite-runs/{other}/visual/{id}/images/actual"),
      &place.cookie,
      None,
    )
    .await;
  assert_eq!(status, StatusCode::NOT_FOUND, "an image is read through its own run");
  let (status, _, _) = place
    .app
    .raw(&format!("{base}/suite-runs/{other}/visual"), &shared, None)
    .await;
  assert_eq!(status, StatusCode::UNAUTHORIZED, "the link covers its run alone");
  let decided = review(&place, &shared, &[&id], "approve").await;
  assert_eq!(decided.status, StatusCode::UNAUTHORIZED, "{}", decided.body);
}
