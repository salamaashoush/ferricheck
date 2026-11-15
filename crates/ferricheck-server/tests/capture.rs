#![cfg(test)]

//! What a run keeps beyond its summary, end to end on a real runner and
//! ferridriver: videos and screenshots under each capture policy, a video
//! for each attempt of a retried check and of a suite's retried test, each
//! named on the attempt it came from, and videos expiring before traces.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{Method, StatusCode};
use axum::response::Html;
use axum::routing::get;
use common::TestApp;
use ferricheck_runner::RunnerConfig;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_util::sync::CancellationToken;

fn ferridriver() -> std::path::PathBuf {
  std::env::var_os("FERRICHECK_FERRIDRIVER").map_or_else(|| "ferridriver".into(), Into::into)
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await });
  addr
}

/// A shop whose `/flaky/{name}` page is down the first time each name is
/// asked for and up after.
async fn site() -> SocketAddr {
  let asked: Arc<parking_lot::Mutex<std::collections::HashMap<String, usize>>> = Arc::default();
  serve(
    Router::new()
      .route(
        "/",
        get(|| async { Html("<title>Acme</title><h1>Welcome to Acme</h1>") }),
      )
      .route(
        "/flaky/{name}",
        get(move |axum::extract::Path(name): axum::extract::Path<String>| {
          let asked = asked.clone();
          async move {
            let mut asked = asked.lock();
            let count = asked.entry(name).or_default();
            *count += 1;
            Html(if *count == 1 {
              "<h1>Down</h1>"
            } else {
              "<h1>Your cart</h1>"
            })
          }
        }),
      ),
  )
  .await
}

async fn eventually<F, Fut>(what: &str, mut probe: F) -> Value
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = Option<Value>>,
{
  for _ in 0..600 {
    if let Some(value) = probe().await {
      return value;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("timed out waiting for {what}");
}

struct Stack {
  app: TestApp,
  cookie: String,
  org: String,
  location: String,
  shutdown: CancellationToken,
  runner: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Stack {
  async fn start(pool: sqlx::PgPool) -> Self {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    // Every policy, every run's video included, is the largest plan's.
    sqlx::query!(
      "UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1",
      org
    )
    .execute(&pool)
    .await
    .unwrap();
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 2,
        ferridriver: ferridriver(),
        work_dir: Some(common::runner_dir()),
        allow_private_targets: true,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: false,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));
    Self {
      app,
      cookie,
      org,
      location,
      shutdown,
      runner,
    }
  }

  fn url(&self, rest: &str) -> String {
    common::org_path(&self.org, rest)
  }

  async fn create(&self, name: &str, retries: u8, config: Value) -> String {
    let created = self
      .app
      .post(
        &self.url("checks"),
        &self.cookie,
        json!({ "name": name, "kind": "browser", "intervalSeconds": 3600,
                "retries": retries, "retryDelaySeconds": 0, "locations": [self.location], "config": config }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{name}: {}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
  }

  /// The check's runs once there are `count`, newest first, each in full.
  async fn runs(&self, check: &str, count: usize) -> Vec<Value> {
    let url = self.url(&format!("checks/{check}/runs"));
    let items = eventually(&format!("{count} runs of {check}"), || async {
      let items = self.app.get(&url, &self.cookie).await.body["items"]
        .as_array()
        .cloned()?;
      (items.len() >= count).then_some(Value::Array(items))
    })
    .await;
    let mut runs = Vec::new();
    for item in items.as_array().unwrap() {
      let id = item["id"].as_str().unwrap();
      runs.push(self.app.get(&self.url(&format!("runs/{id}")), &self.cookie).await.body);
    }
    runs
  }

  async fn bytes(&self, path: &str) -> Vec<u8> {
    let (status, _, bytes) = self.app.raw(path, &self.cookie, None).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    bytes.to_vec()
  }

  async fn stop(self) {
    self.shutdown.cancel();
    self.runner.await.unwrap().unwrap();
  }
}

fn kept<'a>(run: &'a Value, kind: &str) -> Vec<&'a Value> {
  run["artifacts"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|artifact| artifact["kind"] == kind)
    .collect()
}

/// Chromium records with its own encoder: an MP4 (`ftyp` box) holding
/// AV1 (an `av01` sample entry).
fn assert_av1_mp4(bytes: &[u8], what: &str) {
  assert_eq!(&bytes[4..8], b"ftyp", "{what}: an MP4 video");
  assert!(bytes.windows(4).any(|w| w == b"av01"), "{what}: AV1 inside");
}

fn script(site: SocketAddr, passes: bool) -> String {
  let heading = if passes { "Welcome to Acme" } else { "Welcome back" };
  format!(
    r"import {{ test, expect }} from '@ferridriver/test';
test('home loads', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.locator('h1')).toHaveText('{heading}', {{ timeout: 1000 }});
}});
"
  )
}

/// Each capture policy keeps what it says, from the runs it says, and no
/// more: a video of every run or of failed ones only, a screenshot of
/// every test's last page or none, and none kept never.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn videos_and_screenshots_follow_each_policy(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let capture = |video: &str, screenshot: &str| json!({ "trace": "never", "video": video, "screenshot": screenshot });
    let cases = [
      ("video always, passing", capture("always", "never"), true, 1, 0),
      ("video on failure, passing", capture("on_failure", "never"), true, 0, 0),
      ("video on failure, failing", capture("on_failure", "never"), false, 1, 0),
      ("video never, failing", capture("never", "on_failure"), false, 0, 1),
      ("screenshot always, passing", capture("never", "always"), true, 0, 1),
      ("screenshot never, failing", capture("never", "never"), false, 0, 0),
    ];
    let mut checks = Vec::new();
    for (name, capture, passes, _, _) in &cases {
      checks.push(
        stack
          .create(name, 0, json!({ "script": script(site, *passes), "capture": capture }))
          .await,
      );
    }
    for ((name, _, passes, videos, screenshots), check) in cases.iter().zip(&checks) {
      let run = &stack.runs(check, 1).await[0];
      assert_eq!(
        run["status"],
        if *passes { "passed" } else { "failed" },
        "{name}: {run}"
      );
      assert_eq!(kept(run, "video").len(), *videos, "{name}: {}", run["artifacts"]);
      assert_eq!(
        kept(run, "screenshot").len(),
        *screenshots,
        "{name}: {}",
        run["artifacts"]
      );
      let id = run["id"].as_str().unwrap();
      for video in kept(run, "video") {
        assert_eq!(video["contentType"], "video/mp4");
        let bytes = stack
          .bytes(&stack.url(&format!("runs/{id}/artifacts/{}", video["name"].as_str().unwrap())))
          .await;
        assert_av1_mp4(&bytes, name);
        assert_eq!(bytes.len() as u64, video["size"].as_u64().unwrap());
      }
      for shot in kept(run, "screenshot") {
        let bytes = stack
          .bytes(&stack.url(&format!("runs/{id}/artifacts/{}", shot["name"].as_str().unwrap())))
          .await;
        assert_eq!(&bytes[1..4], b"PNG", "{name}: the page as the test ended");
      }
      // Each file is named on the test attempt it came from.
      let tests = stack
        .app
        .get(&stack.url(&format!("runs/{id}/tests")), &stack.cookie)
        .await;
      let attempt = &tests.body["items"][0]["attempts"][0];
      let kinds: Vec<&str> = attempt["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["kind"].as_str().unwrap())
        .collect();
      assert_eq!(
        kinds.iter().filter(|kind| **kind == "video").count(),
        *videos,
        "{name}: {kinds:?}"
      );
    }
    stack.stop().await;
  })
  .await;
}

/// A retried check keeps one video per attempt, each named on the attempt
/// that recorded it; `on_retry` keeps the retry's alone. A video expires
/// before the run's other files, by the plan's shorter video retention.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn retries_keep_a_video_for_each_attempt(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let flaky = |name: &str| {
      format!(
        r"import {{ test, expect }} from '@ferridriver/test';
test('shows the cart', async ({{ page }}) => {{
  await page.goto('http://{site}/flaky/{name}');
  await expect(page.locator('h1')).toHaveText('Your cart', {{ timeout: 1000 }});
}});
"
      )
    };
    let every = stack
      .create(
        "Every attempt",
        1,
        json!({ "script": flaky("every"), "capture": { "trace": "always", "video": "always" } }),
      )
      .await;
    let retried = stack
      .create(
        "Retries only",
        1,
        json!({ "script": flaky("retries"), "capture": { "trace": "never", "video": "on_retry", "screenshot": "never" } }),
      )
      .await;

    let runs = stack.runs(&every, 2).await;
    let (retry, first) = (&runs[0], &runs[1]);
    assert_eq!((first["status"].as_str(), first["attempt"].as_i64()), (Some("failed"), Some(0)), "{first}");
    assert_eq!((retry["status"].as_str(), retry["attempt"].as_i64()), (Some("passed"), Some(1)), "{retry}");
    let (first_video, retry_video) = (kept(first, "video"), kept(retry, "video"));
    assert_eq!((first_video.len(), retry_video.len()), (1, 1), "one video per attempt");
    assert_ne!(first_video[0]["key"], retry_video[0]["key"]);
    let video_expires = |video: &Value| chrono::DateTime::parse_from_rfc3339(video["expiresAt"].as_str().unwrap()).unwrap();
    let trace = kept(retry, "trace")[0];
    let (video_days, artifact_days) = {
      let limits = ferricheck_server::plans::limits("enterprise");
      (limits.video_days, limits.artifact_days)
    };
    assert!(video_days < artifact_days);
    let gap = video_expires(trace) - video_expires(retry_video[0]);
    assert!(
      (gap.num_days() - i64::from(artifact_days - video_days)).abs() <= 1,
      "the video goes {} days before the trace",
      gap.num_days()
    );

    let retry_id = retry["id"].as_str().unwrap();
    let tests = stack.app.get(&stack.url(&format!("runs/{retry_id}/tests")), &stack.cookie).await;
    let attempts = tests.body["items"][0]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{}", tests.body);
    for (attempt, run, video) in [(&attempts[0], first, first_video[0]), (&attempts[1], retry, retry_video[0])] {
      assert_eq!(attempt["runId"], run["id"]);
      let named: Vec<&Value> = attempt["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "video")
        .collect();
      assert_eq!(named.len(), 1, "{attempt}");
      assert_eq!(named[0]["name"], video["name"]);
      let bytes = stack
        .bytes(&stack.url(&format!(
          "runs/{}/artifacts/{}",
          run["id"].as_str().unwrap(),
          named[0]["name"].as_str().unwrap()
        )))
        .await;
      assert_av1_mp4(&bytes, "the attempt's video");
    }

    let runs = stack.runs(&retried, 2).await;
    let (retry, first) = (&runs[0], &runs[1]);
    assert_eq!(first["status"], "failed");
    assert!(kept(first, "video").is_empty(), "the first attempt keeps nothing: {}", first["artifacts"]);
    assert_eq!(kept(retry, "video").len(), 1, "the retry keeps its video: {}", retry["artifacts"]);
    stack.stop().await;
  })
  .await;
}

/// A suite whose ferridriver config records video keeps each test
/// attempt's video, a retried test's first attempt included, on the result
/// it belongs to and for the organization's video retention.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suite_units_keep_the_videos_their_config_records(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let key = stack
      .app
      .post(
        &stack.url("api-keys"),
        &stack.cookie,
        json!({ "name": "ci", "scopes": ["suites:run"] }),
      )
      .await
      .body["token"]
      .as_str()
      .unwrap()
      .to_owned();
    let dir = std::env::temp_dir().join(format!("ferricheck-video-suite-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("ferridriver.toml"),
      "[test]\ntestMatch = [\"*.spec.ts\"]\nretries = 1\n\n[test.video]\nmode = \"on\"\n",
    )
    .unwrap();
    std::fs::write(
      dir.join("home.spec.ts"),
      format!(
        r"import {{ test, expect }} from '@ferridriver/test';
test('home loads', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.locator('h1')).toHaveText('Welcome to Acme');
}});
test('cart recovers', async ({{ page }}) => {{
  await page.goto('http://{site}/flaky/suite');
  await expect(page.locator('h1')).toHaveText('Your cart', {{ timeout: 1000 }});
}});
"
      ),
    )
    .unwrap();
    let suite = ship_suite(&stack.app, &stack.org, &key, &dir).await;
    let started = stack
      .app
      .post(
        &stack.url("suite-runs"),
        &key,
        json!({ "manifest": suite.0, "listing": suite.1, "location": "office" }),
      )
      .await;
    assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
    let id = started.body["id"].as_str().unwrap().to_owned();
    let run = eventually("the suite run's verdict", || async {
      let run = stack
        .app
        .get(&stack.url(&format!("suite-runs/{id}?waitSeconds=10")), &stack.cookie)
        .await
        .body;
      (run["status"] != "running").then_some(run)
    })
    .await;
    assert_eq!(run["status"], "passed", "a flaky test passes: {run}");

    let results = stack
      .app
      .get(&stack.url(&format!("suite-runs/{id}/results")), &stack.cookie)
      .await
      .body;
    let items = results["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "two tests, one retried: {results}");
    let video_days = i64::from(ferricheck_server::plans::limits("enterprise").video_days);
    for result in items {
      let videos: Vec<&Value> = result["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "video")
        .collect();
      assert_eq!(videos.len(), 1, "a video per attempt: {result}");
      let expires = chrono::DateTime::parse_from_rfc3339(videos[0]["expiresAt"].as_str().unwrap()).unwrap();
      assert!(((expires.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_days() - video_days).abs() <= 1);
      let bytes = stack
        .bytes(&stack.url(&format!(
          "suite-runs/{id}/results/{}/artifacts/{}",
          result["id"].as_str().unwrap(),
          videos[0]["name"].as_str().unwrap()
        )))
        .await;
      assert_av1_mp4(&bytes, "the attempt's video");
    }
    let retried: Vec<(i64, &str)> = items
      .iter()
      .filter(|r| r["titlePath"].to_string().contains("cart recovers"))
      .map(|r| (r["attempt"].as_i64().unwrap(), r["status"].as_str().unwrap()))
      .collect();
    assert_eq!(retried, [(0, "failed"), (1, "passed")]);

    std::fs::remove_dir_all(&dir).unwrap();
    stack.stop().await;
  })
  .await;
}

/// Ships a suite directory's files and ferridriver's listing of it, as
/// `ferricheck run` does; returns the manifest's and listing's digests.
async fn ship_suite(app: &TestApp, org: &str, key: &str, dir: &std::path::Path) -> (String, String) {
  use ferricheck_core::suite::{Manifest, ManifestFile, pack_header, sha256_hex};
  let listed = tokio::process::Command::new(ferridriver())
    .current_dir(dir)
    .args(["test", "--list", "--format", "json", "--no-inherit"])
    .output()
    .await
    .unwrap();
  assert!(listed.status.success(), "{}", String::from_utf8_lossy(&listed.stderr));
  let mut files = Vec::new();
  let mut pack = Vec::new();
  for name in ["ferridriver.toml", "home.spec.ts"] {
    let bytes = std::fs::read(dir.join(name)).unwrap();
    pack.extend_from_slice(pack_header(&sha256_hex(&bytes), bytes.len() as u64).as_bytes());
    pack.extend_from_slice(&bytes);
    files.push(ManifestFile {
      path: name.to_owned(),
      digest: sha256_hex(&bytes),
      size: bytes.len() as u64,
      executable: false,
    });
  }
  pack.extend_from_slice(pack_header(&sha256_hex(&listed.stdout), listed.stdout.len() as u64).as_bytes());
  pack.extend_from_slice(&listed.stdout);
  let send = |method: Method, path: String, content_type: &'static str, body: Vec<u8>| async move {
    let request = axum::http::Request::builder()
      .method(method)
      .uri(path)
      .header("authorization", format!("Bearer {key}"))
      .header("content-type", content_type)
      .body(axum::body::Body::from(body))
      .unwrap();
    let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
  };
  send(
    Method::POST,
    format!("/api/v1/orgs/{org}/projects/web/blobs"),
    "application/octet-stream",
    pack,
  )
  .await;
  let manifest = Manifest::new(files);
  let digest = manifest.digest();
  send(
    Method::PUT,
    format!("/api/v1/orgs/{org}/projects/web/manifests/{digest}"),
    "application/json",
    manifest.to_bytes(),
  )
  .await;
  (digest, sha256_hex(&listed.stdout))
}
