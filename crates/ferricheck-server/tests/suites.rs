#![cfg(test)]

//! Suite runs through the API and the runner protocol, with the runner's
//! side played by hand: shipping files, starting runs, units leased and
//! reported, a lost worker's tests handed out again, failing fast, and who
//! may do what.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::TestApp;
use ferricheck_core::suite::{Manifest, ManifestFile, pack_header, sha256_hex};
use ferricheck_server::engine::scheduler::reap;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  runner: String,
  key: String,
}

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (_, runner) = app.location(&cookie, &slug).await;
  let key = api_key(&app, &cookie, &slug, json!({ "name": "ci", "scopes": ["suites:run"] })).await;
  Place {
    app,
    cookie,
    slug,
    runner,
    key,
  }
}

async fn api_key(app: &TestApp, cookie: &str, slug: &str, body: Value) -> String {
  let key = app.post(&format!("/api/v1/orgs/{slug}/api-keys"), cookie, body).await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  key.body["token"].as_str().unwrap().to_owned()
}

/// A request with a raw body, as blobs and manifests are sent.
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

/// ferridriver's listing of `tests`, each a title and an optional serial group.
fn listing(tests: &[(&str, Option<&str>)]) -> Vec<u8> {
  let tests: Vec<Value> = tests
    .iter()
    .enumerate()
    .map(|(at, (title, group))| {
      json!({ "stableId": format!("id-{title}"), "project": "", "file": "tests/a.spec.ts", "line": at + 1,
              "titlePath": ["tests/a.spec.ts", title], "tags": [], "annotations": [], "retries": 1,
              "timeout": 5000, "groupKey": group, "repeatEachIndex": 0 })
    })
    .collect();
  serde_json::to_vec(&json!({ "schema": 1, "tests": tests, "errors": [] })).unwrap()
}

/// Ships a one-file suite with `tests`; returns the manifest's and the
/// listing's digests.
async fn ship(place: &Place, tests: &[(&str, Option<&str>)]) -> (String, String) {
  let spec = b"import { test } from '@ferridriver/test';".to_vec();
  let listed = listing(tests);
  let (status, body) = raw(
    &place.app,
    Method::POST,
    &format!("/api/v1/orgs/{}/projects/web/blobs", place.slug),
    &place.key,
    "application/octet-stream",
    pack(&[&spec, &listed]),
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
  (digest, sha256_hex(&listed))
}

async fn start(place: &Place, body: Value) -> common::Response {
  place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &place.key,
      body,
    )
    .await
}

fn run_body(manifest: &str, listing: &str, extra: &Value) -> Value {
  let mut body = json!({ "manifest": manifest, "listing": listing, "location": "office",
                         "unitSeconds": 1 });
  for (key, value) in extra.as_object().unwrap() {
    body[key] = value.clone();
  }
  body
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

/// Claims and acknowledges every unit on offer; returns each job with its
/// token.
async fn lease(place: &Place) -> Vec<(Value, String)> {
  let claimed = place
    .app
    .post(
      "/runner/v1/claim",
      &place.runner,
      json!({ "capacity": 8, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let mut jobs = Vec::new();
  for offer in claimed.body["offers"].as_array().cloned().unwrap_or_default() {
    assert_eq!(offer["requirements"]["kind"], "suite");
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
    jobs.push((job.body, token));
  }
  jobs
}

/// ferridriver's `test-finished` line for `title`, forwarded as event `seq`.
fn finished(seq: u64, title: &str, attempt: u64, status: &str) -> Value {
  let error = if status == "passed" {
    Value::Null
  } else {
    json!({ "message": format!("{title} broke") })
  };
  json!({
    "seq": seq,
    "stableId": format!("id-{title}"),
    "event": { "kind": "test-finished", "outcome": {
      "test_id": { "file": "tests/a.spec.ts", "suite": "tests/a.spec.ts", "name": title, "root_path": "tests/a.spec.ts",
                   "repeat_each_index": 0 },
      "status": status, "duration_ms": 40 + attempt, "attempt": attempt, "max_attempts": 2,
      "error": error,
      "attachments": [], "steps": [{ "title": "Expect \"toBe\"", "category": "expect", "duration_ms": 1 }],
    } },
  })
}

async fn events(place: &Place, job: &Value, token: &str, events: Vec<Value>) -> common::Response {
  place
    .app
    .post(
      &format!("/runner/v1/jobs/{}/events", job["id"].as_str().unwrap()),
      token,
      json!({ "events": events }),
    )
    .await
}

async fn outcome(place: &Place, job: &Value, token: &str, body: Value) -> StatusCode {
  place
    .app
    .post(
      &format!("/runner/v1/jobs/{}/outcome", job["id"].as_str().unwrap()),
      token,
      body,
    )
    .await
    .status
}

fn titles(job: &Value) -> Vec<String> {
  job["task"]["tests"]
    .as_array()
    .unwrap()
    .iter()
    .map(|test| test["titlePath"][1].as_str().unwrap().to_owned())
    .collect()
}

async fn run(place: &Place, id: &str) -> Value {
  let run = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(run.status, StatusCode::OK, "{}", run.body);
  run.body
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn blobs_are_kept_once_and_checked(pool: PgPool) {
  let place = place(pool).await;
  let (one, two): (&[u8], &[u8]) = (b"first file", b"second file");
  let missing = |digests: Vec<String>| {
    let place = &place;
    async move {
      place
        .app
        .post(
          &format!("/api/v1/orgs/{}/projects/web/blobs/missing", place.slug),
          &place.key,
          json!({ "digests": digests }),
        )
        .await
    }
  };
  let digests = vec![sha256_hex(one), sha256_hex(two)];
  let before = missing(digests.clone()).await;
  assert_eq!(before.status, StatusCode::OK, "{}", before.body);
  assert_eq!(before.body["missing"].as_array().unwrap().len(), 2);

  let blobs = format!("/api/v1/orgs/{}/projects/web/blobs", place.slug);
  let upload = |body: Vec<u8>| {
    raw(
      &place.app,
      Method::POST,
      &blobs,
      &place.key,
      "application/octet-stream",
      body,
    )
  };
  let (status, stored) = upload(pack(&[one, two])).await;
  assert_eq!(status, StatusCode::OK, "{stored}");
  assert_eq!(
    (stored["stored"].as_u64(), stored["present"].as_u64()),
    (Some(2), Some(0))
  );
  assert_eq!(missing(digests.clone()).await.body["missing"], json!([]));
  let (_, again) = upload(pack(&[one, two])).await;
  assert_eq!(
    (again["stored"].as_u64(), again["present"].as_u64()),
    (Some(0), Some(2)),
    "kept once"
  );

  // Bytes that are not what the digest says are refused, and nothing kept.
  let mut forged = pack_header(&sha256_hex(b"something else"), 5).into_bytes();
  forged.extend_from_slice(b"hello");
  let (status, _) = upload(forged).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  let (status, _) = upload(b"not a pack".to_vec()).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  // A manifest names only blobs the organization has, in its canonical form.
  let file = |path: &str, bytes: &[u8]| ManifestFile {
    path: path.into(),
    digest: sha256_hex(bytes),
    size: bytes.len() as u64,
    executable: false,
  };
  let put = |manifest: Vec<u8>, digest: String| {
    let place = &place;
    async move {
      let path = format!("/api/v1/orgs/{}/projects/web/manifests/{digest}", place.slug);
      raw(&place.app, Method::PUT, &path, &place.key, "application/json", manifest).await
    }
  };
  let unknown = Manifest::new(vec![file("a.ts", one), file("b.ts", b"never uploaded")]);
  let (status, body) = put(unknown.to_bytes(), unknown.digest()).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
  assert!(
    body["error"]["message"]
      .as_str()
      .unwrap()
      .contains(&sha256_hex(b"never uploaded"))
  );
  let good = Manifest::new(vec![file("a.ts", one), file("lib/b.ts", two)]);
  let (status, _) = put(good.to_bytes(), sha256_hex(b"other")).await;
  assert_eq!(
    status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "the digest must be the body's"
  );
  let pretty = serde_json::to_vec_pretty(&good).unwrap();
  let (status, _) = put(pretty.clone(), sha256_hex(&pretty)).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "one tree has one digest");
  let escaping = Manifest::new(vec![file("../a.ts", one)]);
  let (status, _) = put(escaping.to_bytes(), escaping.digest()).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
  let (status, body) = put(good.to_bytes(), good.digest()).await;
  assert_eq!(status, StatusCode::CREATED, "{body}");
  assert_eq!(body["files"], 2);
  let (status, _) = put(good.to_bytes(), good.digest()).await;
  assert_eq!(status, StatusCode::OK);

  // Blobs are kept per organization: another one has none of them.
  let (other_cookie, other) = place.app.signup("ops@example.com", "Globex").await;
  let other_key = api_key(
    &place.app,
    &other_cookie,
    &other,
    json!({ "name": "ci", "scopes": ["suites:run"] }),
  )
  .await;
  let theirs = place
    .app
    .post(
      &format!("/api/v1/orgs/{other}/projects/web/blobs/missing"),
      &other_key,
      json!({ "digests": digests }),
    )
    .await;
  assert_eq!(theirs.body["missing"].as_array().unwrap().len(), 2);
}

/// One project's files are its own: another project in the organization
/// cannot learn a digest is there, nor run from its manifest, until it
/// sends the same bytes itself.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn blobs_and_manifests_belong_to_the_project_that_shipped_them(pool: PgPool) {
  let place = place(pool).await;
  let created = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects", place.slug),
      &place.cookie,
      json!({ "name": "Payments", "slug": "payments" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let (manifest, listed) = ship(&place, &[("one", None)]).await;
  let spec = b"import { test } from '@ferridriver/test';".to_vec();
  let listing_bytes = listing(&[("one", None)]);
  let payments = format!("/api/v1/orgs/{}/projects/payments", place.slug);
  let missing = |digests: Vec<String>| {
    let (place, path) = (&place, format!("{payments}/blobs/missing"));
    async move { place.app.post(&path, &place.key, json!({ "digests": digests })).await }
  };
  let digests = vec![sha256_hex(&spec), listed.clone()];
  let asked = missing(digests.clone()).await;
  assert_eq!(asked.status, StatusCode::OK, "{}", asked.body);
  assert_eq!(
    asked.body["missing"].as_array().unwrap().len(),
    2,
    "Web's blobs are not Payments'"
  );

  let started = place
    .app
    .post(
      &format!("{payments}/suite-runs"),
      &place.key,
      run_body(&manifest, &listed, &json!({})),
    )
    .await;
  assert_eq!(started.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", started.body);
  assert_eq!(started.body["error"]["field"], "manifest");
  let listing_started = place
    .app
    .post(
      &format!("{payments}/suite-listings"),
      &place.key,
      json!({ "manifest": manifest, "location": "office" }),
    )
    .await;
  assert_eq!(
    listing_started.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    listing_started.body
  );
  let tree = Manifest::new(vec![ManifestFile {
    path: "tests/a.spec.ts".into(),
    digest: sha256_hex(&spec),
    size: spec.len() as u64,
    executable: false,
  }]);
  let manifest_path = format!("{payments}/manifests/{manifest}");
  let put = || {
    raw(
      &place.app,
      Method::PUT,
      &manifest_path,
      &place.key,
      "application/json",
      tree.to_bytes(),
    )
  };
  let (status, body) = put().await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "naming Web's blobs: {body}");

  // Knowing a digest is not having its bytes.
  let mut forged = pack_header(&sha256_hex(&spec), 5).into_bytes();
  forged.extend_from_slice(b"hello");
  let blobs_path = format!("{payments}/blobs");
  let upload = |body: Vec<u8>| {
    raw(
      &place.app,
      Method::POST,
      &blobs_path,
      &place.key,
      "application/octet-stream",
      body,
    )
  };
  let (status, _) = upload(forged).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(
    missing(digests.clone()).await.body["missing"].as_array().unwrap().len(),
    2
  );

  let (status, sent) = upload(pack(&[&spec, &listing_bytes])).await;
  assert_eq!(status, StatusCode::OK, "{sent}");
  assert_eq!(
    (sent["stored"].as_u64(), sent["present"].as_u64()),
    (Some(0), Some(2)),
    "stored once, checked for Payments"
  );
  assert_eq!(missing(digests).await.body["missing"], json!([]));
  let (status, body) = put().await;
  assert_eq!(status, StatusCode::CREATED, "{body}");
  let started = place
    .app
    .post(
      &format!("{payments}/suite-runs"),
      &place.key,
      run_body(&manifest, &listed, &json!({})),
    )
    .await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_build_gets_one_run(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("one", None), ("two", None)]).await;
  let ci = json!({ "provider": "github", "repository": "acme/web", "branch": "main", "commit": "abc123",
                   "buildId": "9001/e2e", "attempt": 1 });
  let first = start(&place, run_body(&manifest, &listed, &json!({ "ci": ci }))).await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  assert_eq!(first.body["counts"]["total"], 2);
  assert_eq!(first.body["source"], "acme/web", "tests are scoped to the repository");
  let again = start(&place, run_body(&manifest, &listed, &json!({ "ci": ci }))).await;
  assert_eq!(again.status, StatusCode::OK, "{}", again.body);
  assert_eq!(
    again.body["id"], first.body["id"],
    "a retried step gets the run it started"
  );

  // A leg of the same build and attempt doing other work, such as a
  // matrix leg shipping other files, is a run of its own.
  let (_, other) = ship(&place, &[("one", None), ("three", None)]).await;
  let leg = start(&place, run_body(&manifest, &other, &json!({ "ci": ci }))).await;
  assert_eq!(leg.status, StatusCode::CREATED, "{}", leg.body);
  assert_ne!(leg.body["id"], first.body["id"], "another leg's work gets its own run");
  assert_eq!(leg.body["suite"]["id"], first.body["suite"]["id"], "of the same suite");

  let mut rerun = ci.clone();
  rerun["attempt"] = json!(2);
  let second = start(&place, run_body(&manifest, &listed, &json!({ "ci": rerun }))).await;
  assert_eq!(second.status, StatusCode::CREATED);
  assert_ne!(
    second.body["id"], first.body["id"],
    "a re-run of the build is a run of its own"
  );

  // Without a build, the idempotency key keeps a retried request to one run.
  let path = format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug);
  let body = run_body(&manifest, &listed, &json!({}));
  let keyed = |key: &'static str| {
    let (place, path, body) = (&place, &path, body.clone());
    async move {
      place
        .app
        .request_with(
          Method::POST,
          path,
          Some(&place.key),
          Some(body),
          &[("idempotency-key", key)],
        )
        .await
    }
  };
  let (one, two) = (keyed("local-1").await, keyed("local-1").await);
  assert_eq!(one.status, StatusCode::CREATED);
  assert_eq!(two.body["id"], one.body["id"]);
  assert_eq!(two.headers["idempotent-replayed"], "true");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suite_runs_keep_to_scopes_and_projects(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("one", None)]).await;
  let reader = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "read", "scopes": ["checks:read"] }),
  )
  .await;
  let refused = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &reader,
      run_body(&manifest, &listed, &json!({})),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let (status, _) = raw(
    &place.app,
    Method::POST,
    &format!("/api/v1/orgs/{}/projects/web/blobs", place.slug),
    &reader,
    "application/octet-stream",
    pack(&[b"x"]),
  )
  .await;
  assert_eq!(status, StatusCode::FORBIDDEN);

  let started = start(&place, run_body(&manifest, &listed, &json!({}))).await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  let id = started.body["id"].as_str().unwrap();
  let read = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}", place.slug),
      &reader,
    )
    .await;
  assert_eq!(read.status, StatusCode::OK, "reading results needs only checks:read");

  // A key limited to another project sees nothing of this one.
  let other = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects", place.slug),
      &place.cookie,
      json!({ "name": "Mobile" }),
    )
    .await;
  let other_id = other.body["id"].as_str().unwrap();
  let limited = api_key(
    &place.app,
    &place.cookie,
    &place.slug,
    json!({ "name": "mobile", "role": "guest", "scopes": ["suites:run"],
            "projects": [{ "projectId": other_id, "role": "member" }] }),
  )
  .await;
  let hidden = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}", place.slug),
      &limited,
    )
    .await;
  assert_eq!(hidden.status, StatusCode::NOT_FOUND);
  let listed_runs = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &limited,
    )
    .await;
  assert_eq!(listed_runs.status, StatusCode::NOT_FOUND, "{}", listed_runs.body);
  let elsewhere = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &limited,
      run_body(&manifest, &listed, &json!({})),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::NOT_FOUND, "{}", elsewhere.body);
  let cancel = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}/cancel", place.slug),
      &limited,
      json!({}),
    )
    .await;
  assert_eq!(cancel.status, StatusCode::NOT_FOUND);

  // Names the runner keeps for itself, and names nothing defines, are refused.
  for (name, field) in [("PATH", "env"), ("NODE_OPTIONS", "env"), ("NOT_DEFINED", "env")] {
    let refused = start(&place, run_body(&manifest, &listed, &json!({ "env": [name] }))).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{name}: {}",
      refused.body
    );
    assert_eq!(refused.body["error"]["field"], field);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn units_run_and_fold_into_a_verdict(pool: PgPool) {
  let place = place(pool).await;
  let tests = [
    ("adds", None),
    ("flaky", None),
    ("one", Some("serial")),
    ("two", Some("serial")),
    ("fails", None),
  ];
  let (manifest, listed) = ship(&place, &tests).await;
  let secret = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/variables", place.slug),
      &place.cookie,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "s3cr3t-token" }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
  let started = start(
    &place,
    run_body(&manifest, &listed, &json!({ "env": ["API_TOKEN"], "retries": 1 })),
  )
  .await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  let id = started.body["id"].as_str().unwrap().to_owned();
  let units = started.body["units"].as_array().unwrap();
  assert_eq!(units.len(), 4, "the serial group is one unit: {}", started.body);
  assert!(units.iter().any(|unit| unit["tests"] == 2));

  let jobs = lease(&place).await;
  assert_eq!(jobs.len(), 4);
  for (job, _) in &jobs {
    assert_eq!(job["task"]["type"], "suite");
    assert_eq!(job["task"]["manifest"], manifest.as_str());
    assert_eq!(job["task"]["retries"], 1);
    assert_eq!(
      job["env"],
      json!([{ "name": "API_TOKEN", "value": "s3cr3t-token", "secret": true }])
    );
  }
  let group = jobs.iter().find(|(job, _)| titles(job).len() == 2).unwrap();
  assert_eq!(titles(&group.0), ["one", "two"], "listing order within the group");
  let units_running = run(&place, &id).await;
  assert!(
    units_running["units"]
      .as_array()
      .unwrap()
      .iter()
      .all(|unit| unit["status"] == "running")
  );

  for (job, token) in &jobs {
    let names = titles(job);
    let mut sent = Vec::new();
    for title in &names {
      let seq = sent.len() as u64 + 1;
      match title.as_str() {
        "flaky" => {
          sent.push(finished(seq, title, 1, "failed"));
          sent.push(finished(seq + 1, title, 2, "passed"));
        },
        "fails" => {
          sent.push(finished(seq, title, 1, "failed"));
          sent.push(finished(seq + 1, title, 2, "failed"));
        },
        _ => sent.push(finished(seq, title, 1, "passed")),
      }
    }
    let last = sent.len() as u64;
    // A resend after a lost answer changes nothing.
    for _ in 0..2 {
      let ack = events(&place, job, token, sent.clone()).await;
      assert_eq!(ack.status, StatusCode::OK, "{}", ack.body);
      assert_eq!(ack.body["seq"], last);
    }
    let exit = i32::from(names.contains(&"fails".to_owned()));
    let early = outcome(
      &place,
      job,
      token,
      json!({ "exitCode": exit, "seq": last + 1, "durationMs": 10 }),
    )
    .await;
    assert_eq!(early.as_u16(), 409, "an outcome waits for its events");
    let done = outcome(
      &place,
      job,
      token,
      json!({ "exitCode": exit, "seq": last, "durationMs": 10 }),
    )
    .await;
    assert_eq!(done, StatusCode::NO_CONTENT);
  }

  let settled = run(&place, &id).await;
  assert_eq!(settled["status"], "failed", "{settled}");
  assert_eq!(
    settled["counts"],
    json!({ "total": 5, "passed": 3, "failed": 1, "flaky": 1, "skipped": 0, "muted": 0, "pending": 0 })
  );
  let tests = place
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/suite-runs/{id}/tests?outcome=failed,flaky",
        place.slug
      ),
      &place.cookie,
    )
    .await;
  let outcomes: Vec<(&str, &str, usize)> = tests.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|test| {
      (
        test["titlePath"][1].as_str().unwrap(),
        test["outcome"].as_str().unwrap(),
        test["attempts"].as_array().unwrap().len(),
      )
    })
    .collect();
  assert_eq!(outcomes, [("flaky", "flaky", 2), ("fails", "failed", 2)]);

  // Results page by the order they were recorded, exactly once each.
  let mut after = 0;
  let mut seen = 0;
  loop {
    let page = place
      .app
      .get(
        &format!(
          "/api/v1/orgs/{}/projects/web/suite-runs/{id}/results?after={after}&limit=3",
          place.slug
        ),
        &place.cookie,
      )
      .await;
    let items = page.body["items"].as_array().unwrap().len();
    if items == 0 {
      break;
    }
    seen += items;
    after = page.body["seq"].as_i64().unwrap();
  }
  assert_eq!(seen, 7);

  // Each unit's events read back as JSON Lines for merging reports.
  let unit = settled["units"][0]["id"].as_str().unwrap();
  let (status, _, lines) = place
    .app
    .raw(
      &format!(
        "/api/v1/orgs/{}/projects/web/suite-runs/{id}/units/{unit}/events",
        place.slug
      ),
      &place.cookie,
      None,
    )
    .await;
  assert_eq!(status, StatusCode::OK);
  let lines = String::from_utf8(lines.to_vec()).unwrap();
  assert!(lines.lines().all(|line| line.contains("\"test-finished\"")), "{lines}");

  // A test's history knows it was flaky here.
  let flaky = tests.body["items"][0]["testId"].as_str().unwrap();
  let history = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/tests/{flaky}", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(history.status, StatusCode::OK, "{}", history.body);
  assert_eq!(history.body["stats"]["flaky"], 1);
  assert_eq!(history.body["history"][0]["outcome"], "flaky");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_lost_worker_hands_out_only_what_it_left_unfinished(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("first", Some("g")), ("second", Some("g"))]).await;
  let started = start(&place, run_body(&manifest, &listed, &json!({}))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  let jobs = lease(&place).await;
  let (job, token) = &jobs[0];
  let ack = events(
    &place,
    job,
    token,
    vec![finished(1, "first", 1, "passed"), finished(2, "second", 1, "failed")],
  )
  .await;
  assert_eq!(ack.status, StatusCode::OK);

  // The worker goes quiet: its lease runs out.
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
    .bind(job["id"].as_str().unwrap().parse::<Uuid>().unwrap())
    .execute(&place.app.state.db)
    .await
    .unwrap();
  reap(&place.app.state).await.unwrap();
  let lost = run(&place, &id).await;
  let units = lost["units"].as_array().unwrap();
  assert_eq!(units.len(), 2, "{lost}");
  assert_eq!(units[0]["status"], "lost");
  assert_eq!(
    (units[1]["status"].as_str(), units[1]["delivery"].as_i64()),
    (Some("queued"), Some(2))
  );
  assert_eq!(units[1]["replaces"], units[0]["id"]);
  assert_eq!(units[1]["tests"], 1, "the finished test stays finished");
  let late = events(&place, job, token, vec![finished(3, "second", 2, "passed")]).await;
  assert_eq!(
    late.status,
    StatusCode::CONFLICT,
    "the lost worker's job is no longer its"
  );

  let jobs = lease(&place).await;
  let (job, token) = &jobs[0];
  assert_eq!(titles(job), ["second"]);
  assert_eq!(job["task"]["delivery"], 2);
  events(&place, job, token, vec![finished(1, "second", 1, "passed")]).await;
  assert_eq!(
    outcome(&place, job, token, json!({ "exitCode": 0, "seq": 1, "durationMs": 5 })).await,
    StatusCode::NO_CONTENT
  );
  let settled = run(&place, &id).await;
  assert_eq!(settled["status"], "passed", "{settled}");
  assert_eq!(
    settled["counts"]["flaky"], 1,
    "a failure in a lost delivery, then a pass, is flaky"
  );
}

/// Workers failing together each send their unit's tests out again, and
/// every new unit gets an ordinal of its own rather than one losing the
/// race for the same one and being refused.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn units_failing_at_once_all_go_out_again(pool: PgPool) {
  let place = place(pool).await;
  let tests: Vec<String> = (0..8).map(|n| format!("test {n}")).collect();
  let listed: Vec<(&str, Option<&str>)> = tests.iter().map(|title| (title.as_str(), None)).collect();
  let (manifest, listing) = ship(&place, &listed).await;
  let started = start(&place, run_body(&manifest, &listing, &json!({}))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  let jobs = lease(&place).await;
  assert_eq!(jobs.len(), 8, "one unit a test");
  let statuses = futures::future::join_all(jobs.iter().map(|(job, token)| {
    outcome(
      &place,
      job,
      token,
      json!({ "exitCode": 4, "cause": "platform", "error": "the browser crashed", "seq": 0, "durationMs": 5 }),
    )
  }))
  .await;
  assert!(
    statuses.iter().all(|status| *status == StatusCode::NO_CONTENT),
    "{statuses:?}"
  );
  let units = run(&place, &id).await["units"].as_array().cloned().unwrap();
  assert_eq!(units.len(), 16, "{units:?}");
  let ordinals: std::collections::BTreeSet<i64> = units.iter().map(|u| u["ordinal"].as_i64().unwrap()).collect();
  assert_eq!(ordinals.len(), 16);
  assert_eq!(
    units
      .iter()
      .filter(|u| u["status"] == "queued" && u["delivery"] == 2)
      .count(),
    8
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn platform_failures_go_out_again_then_leave_the_run_unjudged(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("only", None)]).await;
  let started = start(&place, run_body(&manifest, &listed, &json!({}))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  for delivery in 1..=3 {
    let jobs = lease(&place).await;
    assert_eq!(jobs.len(), 1, "delivery {delivery}");
    let (job, token) = &jobs[0];
    assert_eq!(job["task"]["delivery"], delivery);
    let status = outcome(
      &place,
      job,
      token,
      json!({ "exitCode": 4, "cause": "platform", "error": "the browser did not launch", "seq": 0, "durationMs": 5 }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
  }
  assert_eq!(lease(&place).await.len(), 0);
  let settled = run(&place, &id).await;
  assert_eq!(settled["status"], "not_judged", "{settled}");
  assert!(
    settled["reason"].as_str().unwrap().contains("handed out 3 times"),
    "{settled}"
  );

  // The suite's own config error is a verdict, not something to retry.
  let started = start(&place, run_body(&manifest, &listed, &json!({}))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  let jobs = lease(&place).await;
  let (job, token) = &jobs[0];
  let status = outcome(
    &place,
    job,
    token,
    json!({ "exitCode": 2, "cause": "check", "error": "bad config", "seq": 0, "durationMs": 5 }),
  )
  .await;
  assert_eq!(status, StatusCode::NO_CONTENT);
  let settled = run(&place, &id).await;
  assert_eq!(settled["status"], "failed");
  assert!(settled["reason"].as_str().unwrap().contains("bad config"));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn failing_fast_stops_the_other_units(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("a", None), ("b", None), ("c", None)]).await;
  let started = start(&place, run_body(&manifest, &listed, &json!({ "maxFailures": 1 }))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  let jobs = lease(&place).await;
  assert_eq!(jobs.len(), 3);
  let (job, token) = &jobs[0];
  let title = titles(job)[0].clone();
  let ack = events(
    &place,
    job,
    token,
    vec![finished(1, &title, 1, "failed"), finished(2, &title, 2, "failed")],
  )
  .await;
  assert_eq!(ack.status, StatusCode::OK);
  assert_eq!(ack.body["stopped"], true);
  for (other, _) in &jobs[1..] {
    let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
      .bind(other["id"].as_str().unwrap().parse::<Uuid>().unwrap())
      .fetch_one(&place.app.state.db)
      .await
      .unwrap();
    assert_eq!(status, "cancelled", "a running unit is told to stop");
  }
  let settled = run(&place, &id).await;
  assert_eq!(settled["status"], "failed", "{settled}");
  assert!(settled["reason"].as_str().unwrap().contains("limit of 1"));

  // Cancelling a run calls off what it has not finished.
  let started = start(&place, run_body(&manifest, &listed, &json!({}))).await;
  let id = started.body["id"].as_str().unwrap().to_owned();
  let cancelled = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}/cancel", place.slug),
      &place.key,
      json!({}),
    )
    .await;
  assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
  assert_eq!(cancelled.body["status"], "cancelled");
  assert!(
    cancelled.body["units"]
      .as_array()
      .unwrap()
      .iter()
      .all(|unit| unit["status"] == "cancelled")
  );
  assert_eq!(lease(&place).await.len(), 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_failure_limit_counts_tests_across_batches(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("a", None), ("b", None), ("c", None)]).await;
  let started = start(&place, run_body(&manifest, &listed, &json!({ "maxFailures": 2 }))).await;
  let id: Uuid = started.body["id"].as_str().unwrap().parse().unwrap();
  let jobs = lease(&place).await;
  let fail = |at: usize| {
    let (job, token) = &jobs[at];
    let title = titles(job)[0].clone();
    events(
      &place,
      job,
      token,
      vec![finished(1, &title, 1, "failed"), finished(2, &title, 2, "failed")],
    )
  };
  let first = fail(0).await;
  assert_eq!(first.body["stopped"], false, "one failing test of two allowed");
  let again = {
    let (job, token) = &jobs[0];
    let title = titles(job)[0].clone();
    events(
      &place,
      job,
      token,
      vec![finished(1, &title, 1, "failed"), finished(2, &title, 2, "failed")],
    )
    .await
  };
  assert_eq!(again.body["stopped"], false, "a batch sent again changes nothing");
  let second = fail(1).await;
  assert_eq!(
    second.body["stopped"], true,
    "the second failing test reaches the limit"
  );
  let held: i32 = sqlx::query_scalar("SELECT cardinality(failed_tests) FROM suite_runs WHERE id = $1")
    .bind(id)
    .fetch_one(&place.app.state.db)
    .await
    .unwrap();
  assert_eq!(held, 2, "the run holds its failing tests, not a recount");
}

/// Runs every unit on offer to its end, each test's attempts as `attempts`
/// says: `["passed"]`, `["failed", "failed"]` (its retry spent) or
/// `["failed", "passed"]` (flaky).
async fn play(place: &Place, attempts: impl Fn(&str) -> Vec<&'static str>) {
  for (job, token) in lease(place).await {
    let mut sent = Vec::new();
    let mut failed = false;
    for title in titles(&job) {
      let tries = attempts(&title);
      failed |= tries.last() == Some(&"failed");
      for (at, status) in tries.into_iter().enumerate() {
        sent.push(finished(sent.len() as u64 + 1, &title, at as u64 + 1, status));
      }
    }
    let last = sent.len() as u64;
    let ack = events(place, &job, &token, sent).await;
    assert_eq!(ack.status, StatusCode::OK, "{}", ack.body);
    let done = outcome(
      place,
      &job,
      &token,
      json!({ "exitCode": i32::from(failed), "seq": last, "durationMs": 10 }),
    )
    .await;
    assert_eq!(done, StatusCode::NO_CONTENT);
  }
}

/// A run of the shipped suite from CI on `branch`, as build `build`.
async fn ci_run(place: &Place, manifest: &str, listed: &str, branch: &str, build: &str, extra: Value) -> Value {
  let mut body = run_body(
    manifest,
    listed,
    &json!({ "ci": { "provider": "github", "repository": "acme/web", "branch": branch, "commit": "4f2c1aa",
                     "message": "Fix coupon rounding\n\nlonger body", "defaultBranch": "main", "buildId": build,
                     "attempt": 1, "trigger": "push" } }),
  );
  for (key, value) in extra.as_object().unwrap() {
    if key == "ci" {
      for (field, value) in value.as_object().unwrap() {
        body["ci"][field] = value.clone();
      }
    } else {
      body[key] = value.clone();
    }
  }
  let started = start(place, body).await;
  assert!(started.status.is_success(), "{}", started.body);
  started.body
}

const FAILS: &[&str] = &["failed", "failed"];
const PASSES: &[&str] = &["passed"];

async fn read(place: &Place, path: &str) -> Value {
  let response = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/{path}", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{path}: {}", response.body);
  response.body
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_source_makes_its_suite_and_later_runs_join_it(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("one", None)]).await;
  let first = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  assert_eq!(first["suite"]["source"], "acme/web");
  assert_eq!(first["ci"]["message"], "Fix coupon rounding", "the subject alone");
  let suite = first["suite"]["id"].as_str().unwrap().to_owned();
  assert!(
    first["url"].as_str().unwrap().ends_with(&format!(
      "/acme/web/suites/{suite}/runs/{}",
      first["id"].as_str().unwrap()
    )),
    "{}",
    first["url"]
  );
  let second = ci_run(&place, &manifest, &listed, "feature/login", "2/e2e", json!({})).await;
  assert_eq!(second["suite"]["id"], suite.as_str(), "the second run joins it");
  let other = ci_run(
    &place,
    &manifest,
    &listed,
    "main",
    "3/e2e",
    json!({ "source": "acme/web:admin" }),
  )
  .await;
  assert_ne!(other["suite"]["id"], suite.as_str(), "another source is another suite");

  let suites = read(&place, "suites").await;
  assert_eq!(suites["items"].as_array().unwrap().len(), 2, "{suites}");
  let mine = read(&place, &format!("suites/{suite}")).await;
  assert_eq!(mine["name"], "acme/web", "named by its source until renamed");
  assert_eq!(mine["defaultBranch"], "main", "taken from CI");
  assert_eq!(mine["status"], "running");
  assert_eq!(mine["running"], 2);
  assert_eq!(mine["can"], json!(["suites.run", "project.edit"]));

  let renamed = place
    .app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{}/projects/web/suites/{suite}", place.slug),
      Some(&place.cookie),
      Some(json!({ "name": "Checkout e2e", "defaultBranch": "trunk" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["name"], "Checkout e2e");
  assert_eq!(renamed.body["defaultBranch"], "trunk");
  let again = ci_run(&place, &manifest, &listed, "main", "4/e2e", json!({})).await;
  assert_eq!(
    again["suite"]["name"], "Checkout e2e",
    "a later run keeps the suite's own name"
  );
  assert_eq!(
    read(&place, &format!("suites/{suite}")).await["defaultBranch"],
    "trunk",
    "CI never overrides it"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_run_is_compared_with_the_last_settled_run_of_the_default_branch(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("cart", None), ("coupon", None)]).await;
  let main = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  assert!(main["baseline"].is_null(), "nothing ran before it");
  play(&place, |title| {
    if title == "cart" {
      FAILS.to_vec()
    } else {
      PASSES.to_vec()
    }
  })
  .await;
  let branch = ci_run(&place, &manifest, &listed, "feature/coupon", "2/e2e", json!({})).await;
  assert_eq!(branch["baseline"]["id"], main["id"], "{}", branch["baseline"]);
  play(&place, |_| FAILS.to_vec()).await;
  let id = branch["id"].as_str().unwrap();
  let tests = read(&place, &format!("suite-runs/{id}/tests?outcome=failed")).await;
  let on = |title: &str| {
    tests["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|test| test["titlePath"][1] == title)
      .map(|test| test["onBaseline"].clone())
      .unwrap()
  };
  assert_eq!(on("cart"), "failed", "failing on main too");
  assert_eq!(on("coupon"), "passed", "a new failure");

  let suite = read(&place, &format!("suites/{}", main["suite"]["id"].as_str().unwrap())).await;
  assert_eq!(suite["status"], "failed", "main's own latest, not the branch's");
  assert_eq!(suite["failingSince"]["id"], main["id"]);
  assert_eq!(suite["passRate"], 0.0);
  assert_eq!(suite["runs"], 1, "runs on the default branch");

  let prefixed = read(&place, "suite-runs?branch=feat").await;
  assert_eq!(
    prefixed["items"].as_array().unwrap().len(),
    1,
    "a branch is searched by its start"
  );
  assert_eq!(prefixed["items"][0]["id"], branch["id"]);
  let none = read(&place, "suite-runs?branch=coupon").await;
  assert!(none["items"].as_array().unwrap().is_empty(), "only from its start");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn flakiness_reads_across_the_default_branch(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("steady", None), ("wobbly", None), ("shaky", None)]).await;
  let mut suite = String::new();
  for (build, wobbly) in [("1/e2e", PASSES), ("2/e2e", FAILS), ("3/e2e", PASSES)] {
    let run = ci_run(&place, &manifest, &listed, "main", build, json!({})).await;
    suite = run["suite"]["id"].as_str().unwrap().to_owned();
    play(&place, |title| match title {
      "wobbly" => wobbly.to_vec(),
      "shaky" if build == "2/e2e" => vec!["failed", "passed"],
      _ => PASSES.to_vec(),
    })
    .await;
  }
  let flaky = read(&place, &format!("suites/{suite}/tests")).await;
  assert_eq!(flaky["branch"], "main");
  let items = flaky["items"].as_array().unwrap();
  let names: Vec<&str> = items
    .iter()
    .map(|test| test["titlePath"][1].as_str().unwrap())
    .collect();
  assert_eq!(names, ["wobbly", "shaky"], "steady is not flaky: {flaky}");
  assert_eq!(items[0]["transitions"], 2, "passed, failed, passed again");
  assert_eq!(items[0]["failed"], 1);
  assert_eq!(items[0]["runs"], 3);
  assert_eq!(items[1]["flaky"], 1, "failed, then passed in one run");
  assert_eq!(items[1]["transitions"], 0, "a flaky run passed");
  let failing = read(&place, &format!("suites/{suite}/tests?view=failing")).await;
  assert_eq!(failing["items"].as_array().unwrap().len(), 1);
  let summary = read(&place, &format!("suites/{suite}")).await;
  assert_eq!(summary["flakyTests"], 1, "{summary}");
  let wobbly = items[0]["testId"].as_str().unwrap();
  let detail = read(&place, &format!("tests/{wobbly}")).await;
  assert_eq!(detail["suiteId"], suite.as_str());
  assert_eq!(detail["stats"]["transitions"], 2);
  assert_eq!(detail["stats"]["failed"], 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn legs_of_one_build_are_runs_of_their_own(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("one", None)]).await;
  let chromium = ci_run(&place, &manifest, &listed, "main", "9/e2e", json!({})).await;
  let firefox = ci_run(
    &place,
    &manifest,
    &listed,
    "main",
    "9/e2e",
    json!({ "browser": "firefox" }),
  )
  .await;
  assert_ne!(chromium["id"], firefox["id"], "a matrix leg on another browser");
  assert_ne!(chromium["fingerprint"], firefox["fingerprint"]);
  assert_eq!(firefox["browser"], "firefox");
  let labelled = ci_run(
    &place,
    &manifest,
    &listed,
    "main",
    "9/e2e",
    json!({ "labels": ["gpu"] }),
  )
  .await;
  assert_ne!(labelled["id"], chromium["id"], "and on other labels");
  let retried = ci_run(
    &place,
    &manifest,
    &listed,
    "main",
    "9/e2e",
    json!({ "browser": "firefox" }),
  )
  .await;
  assert_eq!(retried["id"], firefox["id"], "a retried step finds its own leg's run");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_re_attempt_reruns_only_what_had_no_final_pass(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("a", None), ("b", None), ("c", None)]).await;
  let first = ci_run(&place, &manifest, &listed, "main", "7/e2e", json!({})).await;
  play(
    &place,
    |title| if title == "a" { PASSES.to_vec() } else { FAILS.to_vec() },
  )
  .await;
  let attempt = |n: i32| json!({ "ci": { "attempt": n }, "onlyFailed": true });
  let second = ci_run(&place, &manifest, &listed, "main", "7/e2e", attempt(2)).await;
  assert_eq!(second["counts"]["total"], 2, "b and c: {second}");
  assert_eq!(second["rerunOf"], first["id"]);
  assert_eq!(second["onlyFailed"], true);
  play(
    &place,
    |title| if title == "b" { PASSES.to_vec() } else { FAILS.to_vec() },
  )
  .await;
  let third = ci_run(&place, &manifest, &listed, "main", "7/e2e", attempt(3)).await;
  assert_eq!(
    third["counts"]["total"], 1,
    "only c, counting what attempt 1 passed: {third}"
  );
  assert_eq!(third["rerunOf"], second["id"]);
  play(&place, |_| PASSES.to_vec()).await;
  assert_eq!(run(&place, third["id"].as_str().unwrap()).await["status"], "passed");
  let fourth = start(
    &place,
    run_body(
      &manifest,
      &listed,
      &json!({ "ci": { "provider": "github", "repository": "acme/web", "branch": "main", "buildId": "7/e2e",
                       "attempt": 4 }, "onlyFailed": true }),
    ),
  )
  .await;
  assert_eq!(fourth.status, StatusCode::OK, "{}", fourth.body);
  assert_eq!(
    fourth.body["id"], third["id"],
    "nothing left to rerun: the attempt before answers"
  );

  let everything = ci_run(
    &place,
    &manifest,
    &listed,
    "main",
    "7/e2e",
    json!({ "ci": { "attempt": 5 } }),
  )
  .await;
  assert_eq!(everything["counts"]["total"], 3, "without onlyFailed, every test runs");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tests_that_failed_last_time_go_first(pool: PgPool) {
  let place = place(pool).await;
  let tests = [("slow", None), ("slower", None), ("quick", None)];
  let (manifest, listed) = ship(&place, &tests).await;
  let first = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  assert!(first["prioritized"].is_null());
  play(&place, |title| {
    if title == "quick" {
      FAILS.to_vec()
    } else {
      PASSES.to_vec()
    }
  })
  .await;
  let second = ci_run(&place, &manifest, &listed, "feature/x", "2/e2e", json!({})).await;
  assert_eq!(
    second["prioritized"],
    json!({ "tests": 1, "from": first["id"] }),
    "the branch has no run, so main's"
  );
  let jobs = lease(&place).await;
  let unit_one = jobs
    .iter()
    .find(|(job, _)| {
      second["units"]
        .as_array()
        .unwrap()
        .iter()
        .any(|unit| unit["ordinal"] == 1 && Some(unit["id"].as_str().unwrap()) == job["task"]["unitId"].as_str())
    })
    .unwrap();
  assert_eq!(titles(&unit_one.0), ["quick"], "the first unit holds what failed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_muted_failure_fails_nothing(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("fine", None), ("sandbox", None)]).await;
  let first = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  play(&place, |title| {
    if title == "sandbox" {
      FAILS.to_vec()
    } else {
      PASSES.to_vec()
    }
  })
  .await;
  let failed = read(
    &place,
    &format!("suite-runs/{}/tests?outcome=failed", first["id"].as_str().unwrap()),
  )
  .await;
  let test = failed["items"][0]["testId"].as_str().unwrap().to_owned();
  let mute = |body: Value| {
    let place = &place;
    let test = test.clone();
    async move {
      place
        .app
        .post(
          &format!("/api/v1/orgs/{}/projects/web/tests/{test}/mute", place.slug),
          &place.cookie,
          body,
        )
        .await
    }
  };
  let unexplained = mute(json!({ "reason": " " })).await;
  assert_eq!(unexplained.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(unexplained.body["error"]["field"], "reason");
  let muted = mute(json!({ "reason": "The payments sandbox flaps" })).await;
  assert_eq!(muted.status, StatusCode::OK, "{}", muted.body);
  assert_eq!(muted.body["by"], "Salama");

  let second = ci_run(&place, &manifest, &listed, "main", "2/e2e", json!({ "maxFailures": 1 })).await;
  play(&place, |title| {
    if title == "sandbox" {
      FAILS.to_vec()
    } else {
      PASSES.to_vec()
    }
  })
  .await;
  let settled = run(&place, second["id"].as_str().unwrap()).await;
  assert_eq!(settled["status"], "passed", "{settled}");
  assert!(settled["stoppedBy"].is_null(), "a muted failure counts toward no limit");
  assert_eq!(settled["counts"]["muted"], 1);
  assert_eq!(settled["counts"]["failed"], 0);
  let tests = read(&place, &format!("suite-runs/{}/tests", second["id"].as_str().unwrap())).await;
  let sandbox = tests["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|t| t["testId"] == test.as_str())
    .unwrap();
  assert_eq!(sandbox["outcome"], "muted");
  assert_eq!(sandbox["muted"], true);
  let suite = read(&place, &format!("suites/{}", first["suite"]["id"].as_str().unwrap())).await;
  assert_eq!(suite["mutedTests"], 1);

  let unmuted = place
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/projects/web/tests/{test}/mute", place.slug),
      Some(&place.cookie),
      None,
    )
    .await;
  assert_eq!(unmuted.status, StatusCode::NO_CONTENT);
  let third = ci_run(&place, &manifest, &listed, "main", "3/e2e", json!({})).await;
  play(&place, |title| {
    if title == "sandbox" {
      FAILS.to_vec()
    } else {
      PASSES.to_vec()
    }
  })
  .await;
  assert_eq!(run(&place, third["id"].as_str().unwrap()).await["status"], "failed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_suite_tells_its_channels_when_the_default_branch_fails_and_recovers(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("one", None)]).await;
  let channel = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/channels", place.slug),
      &place.cookie,
      json!({ "name": "qa", "config": { "kind": "webhook", "url": "https://hooks.example.com/qa" } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let channel = channel.body["id"].as_str().unwrap().to_owned();
  let first = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  play(&place, |_| PASSES.to_vec()).await;
  let suite = first["suite"]["id"].as_str().unwrap().to_owned();
  let set = place
    .app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{}/projects/web/suites/{suite}", place.slug),
      Some(&place.cookie),
      Some(json!({ "notify": { "channelIds": [channel], "everyBranch": false } })),
    )
    .await;
  assert_eq!(set.status, StatusCode::OK, "{}", set.body);
  assert_eq!(set.body["notify"]["channels"][0]["name"], "qa");

  let told = || async {
    sqlx::query_scalar::<_, String>("SELECT event FROM notifications WHERE event LIKE 'suite.%' ORDER BY id")
      .fetch_all(&place.app.state.db)
      .await
      .unwrap()
  };
  for (build, branch, attempts) in [
    ("2/e2e", "main", FAILS),
    ("3/e2e", "main", FAILS),
    ("4/e2e", "feature/x", FAILS),
    ("5/e2e", "main", PASSES),
    ("6/e2e", "main", PASSES),
  ] {
    ci_run(&place, &manifest, &listed, branch, build, json!({})).await;
    play(&place, |_| attempts.to_vec()).await;
  }
  assert_eq!(
    told().await,
    ["suite.failed", "suite.recovered"],
    "once each, and never about another branch"
  );
  let payload: Value = sqlx::query_scalar("SELECT payload FROM notifications WHERE event = 'suite.failed'")
    .fetch_one(&place.app.state.db)
    .await
    .unwrap();
  assert_eq!(
    payload["title"],
    "acme/web failed on main: 1 test failed (Fix coupon rounding)"
  );

  let deleted = place
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/channels/{channel}", place.slug),
      Some(&place.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::CONFLICT, "{}", deleted.body);
  assert!(
    deleted.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("is used by the suite "),
    "{}",
    deleted.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_rerun_from_its_page_tests_the_same_commit(pool: PgPool) {
  let place = place(pool).await;
  let (manifest, listed) = ship(&place, &[("a", None), ("b", None)]).await;
  let first = ci_run(&place, &manifest, &listed, "main", "1/e2e", json!({})).await;
  play(
    &place,
    |title| if title == "b" { FAILS.to_vec() } else { PASSES.to_vec() },
  )
  .await;
  let rerun = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &place.cookie,
      json!({ "rerunOf": first["id"], "onlyFailed": true, "ci": { "trigger": "manual" } }),
    )
    .await;
  assert_eq!(rerun.status, StatusCode::CREATED, "{}", rerun.body);
  assert_eq!(rerun.body["counts"]["total"], 1, "only b");
  assert_eq!(
    rerun.body["ci"]["branch"], "main",
    "the branch the run it repeats ran on"
  );
  assert_eq!(rerun.body["ci"]["commit"], "4f2c1aa");
  assert_eq!(rerun.body["ci"]["trigger"], "manual");
  assert!(rerun.body["ci"]["buildId"].is_null(), "no CI build started it");
  assert_eq!(rerun.body["suite"]["id"], first["suite"]["id"]);
  let passed = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug),
      &place.cookie,
      json!({ "rerunOf": rerun.body["id"], "onlyFailed": true }),
    )
    .await;
  assert_eq!(
    passed.status,
    StatusCode::CREATED,
    "b has no final pass yet: {}",
    passed.body
  );
}
