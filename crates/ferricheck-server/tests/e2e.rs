//! The whole system on real sockets: control plane, background loops, a
//! runner, a target site and a webhook receiver.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use std::future::IntoFuture as _;

use axum::{Json, Router};
use common::TestApp;
use ferricheck_runner::RunnerConfig;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  address
}

/// A site whose `/health` answers 200 or 503 as the test says.
async fn target(healthy: Arc<AtomicBool>) -> SocketAddr {
  serve(Router::new().route(
    "/health",
    get(move || {
      let healthy = healthy.clone();
      async move {
        if healthy.load(Ordering::SeqCst) {
          (StatusCode::OK, axum::Json(json!({ "status": "ok" })))
        } else {
          (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({ "status": "down" })))
        }
      }
    }),
  ))
  .await
}

async fn webhook_receiver() -> (SocketAddr, mpsc::UnboundedReceiver<(HeaderMap, Bytes)>) {
  let (sender, receiver) = mpsc::unbounded_channel();
  let address = serve(Router::new().route(
    "/hook",
    post(move |headers: HeaderMap, body: Bytes| {
      let sender = sender.clone();
      async move {
        let _ = sender.send((headers, body));
        StatusCode::OK
      }
    }),
  ))
  .await;
  (address, receiver)
}

async fn eventually<F, Fut>(what: &str, mut probe: F) -> Value
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = Option<Value>>,
{
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  loop {
    if let Some(value) = probe().await {
      return value;
    }
    assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

async fn next_hook(
  app: &TestApp,
  receiver: &mut mpsc::UnboundedReceiver<(HeaderMap, Bytes)>,
) -> (HeaderMap, Bytes, Value) {
  let Ok(Some((headers, body))) = tokio::time::timeout(Duration::from_secs(30), receiver.recv()).await else {
    let runs: Vec<(String, Option<String>)> = sqlx::query_as("SELECT status, error FROM runs ORDER BY id")
      .fetch_all(&app.state.db)
      .await
      .unwrap();
    let incidents: Vec<(String,)> = sqlx::query_as("SELECT status FROM incidents")
      .fetch_all(&app.state.db)
      .await
      .unwrap();
    let notifications: Vec<(String, Option<String>)> = sqlx::query_as("SELECT status, last_error FROM notifications")
      .fetch_all(&app.state.db)
      .await
      .unwrap();
    panic!("no webhook arrived; runs {runs:?}, incidents {incidents:?}, notifications {notifications:?}");
  };
  let value = serde_json::from_slice(&body).unwrap();
  (headers, body, value)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_run_open_incidents_and_alert(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;

    let healthy = Arc::new(AtomicBool::new(true));
    let site = target(healthy.clone()).await;
    let (hook, mut hooks) = webhook_receiver().await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let channel = app
      .post(
        &format!("/api/v1/orgs/{org}/channels"),
        &cookie,
        json!({ "name": "Ops hook", "routeAll": true,
              "config": { "kind": "webhook", "url": format!("http://{hook}/hook"), "secret": "hook-secret" } }),
      )
      .await;
    assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);

    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Health", "kind": "http",
              "config": { "url": format!("http://{site}/health"), "assertions": [
                { "source": "status_code", "comparison": "equals", "target": "200" },
                { "source": "json_body", "property": "$.status", "comparison": "equals", "target": "ok" }
              ] },
              "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id = check.body["id"].as_str().unwrap().to_owned();

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 1,
        ferridriver: "ferridriver".into(),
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

    // The schedule's first run lands within a few seconds of creation.
    let runs_url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
    let first = eventually("the first scheduled run", || async {
      let runs = app.get(&runs_url, &cookie).await;
      runs.body["items"].as_array().and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(first["status"], "passed", "{first}");
    assert_eq!(first["trigger"], "schedule");
    let run = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/runs/{}", first["id"].as_str().unwrap()),
        &cookie,
      )
      .await;
    assert!(run.body["detail"]["timings"]["connectMs"].is_number(), "{}", run.body);
    assert_eq!(run.body["detail"]["assertions"].as_array().unwrap().len(), 2);

    // Break the site and run by hand: the failure opens an incident and alerts.
    healthy.store(false, Ordering::SeqCst);
    let queued = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks/{id}/run"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
    let (headers, raw, opened) = next_hook(&app, &mut hooks).await;
    assert_eq!(opened["event"], "opened");
    assert_eq!(opened["checkName"], "Health");
    let signature = headers.get("x-ferricheck-signature").unwrap().to_str().unwrap();
    let timestamp: i64 = signature
      .split(',')
      .next()
      .unwrap()
      .trim_start_matches("t=")
      .parse()
      .unwrap();
    assert_eq!(
      signature,
      ferricheck_server::notify::deliver::sign("hook-secret", timestamp, &raw)
    );

    let incidents = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/incidents?status=open"),
        &cookie,
      )
      .await;
    let incident = &incidents.body["items"][0];
    assert_eq!(incident["checkId"], id.as_str());
    assert!(
      incident["title"]
        .as_str()
        .unwrap()
        .contains("Expected status code equals 200, got 503"),
      "{incident}"
    );
    let detail = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}"), &cookie)
      .await;
    assert_eq!(detail.body["status"], "failing");

    // Recover: the next pass resolves it and says so.
    healthy.store(true, Ordering::SeqCst);
    app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks/{id}/run"),
        &cookie,
        json!({}),
      )
      .await;
    let (_, _, resolved) = next_hook(&app, &mut hooks).await;
    assert_eq!(resolved["event"], "resolved");
    let incident_id = incident["id"].as_str().unwrap();
    let closed = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/incidents/{incident_id}"),
        &cookie,
      )
      .await;
    assert_eq!(closed.body["status"], "resolved");
    let kinds: Vec<&str> = closed.body["events"]
      .as_array()
      .unwrap()
      .iter()
      .map(|e| e["kind"].as_str().unwrap())
      .collect();
    assert_eq!(
      kinds,
      ["opened", "paged", "resolved"],
      "the timeline says whom it paged"
    );

    let stats = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/checks/{id}/stats?window=24h"),
        &cookie,
      )
      .await;
    assert_eq!(stats.body["total"]["runs"], 3, "{}", stats.body);
    assert_eq!(stats.body["total"]["failures"], 1);
    let deliveries = app.get(&format!("/api/v1/orgs/{org}/deliveries"), &cookie).await;
    assert!(
      deliveries.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["status"] == "delivered"),
      "{}",
      deliveries.body
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A check of an image reads its body as text, which holds NUL bytes that
/// Postgres cannot store; the run is recorded rather than its report
/// refused until the lease runs out.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_of_a_binary_body_record_their_runs(_: PgPoolOptions, connect: PgConnectOptions) {
  const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route(
      "/logo.png",
      get(|| async { ([(axum::http::header::CONTENT_TYPE, "image/png")], PNG) }),
    ))
    .await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Logo", "kind": "http",
              "config": { "url": format!("http://{site}/logo.png"), "assertions": [
                { "source": "header", "property": "content-type", "comparison": "equals", "target": "image/png" },
                { "source": "body", "comparison": "contains", "target": "IHDR" }
              ] },
              "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id = check.body["id"].as_str().unwrap().to_owned();

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 1,
        ferridriver: "ferridriver".into(),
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

    let runs_url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
    let first = eventually("the image check's first run", || async {
      let runs = app.get(&runs_url, &cookie).await;
      runs.body["items"].as_array().and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(first["status"], "passed", "{first}");
    let run = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/runs/{}", first["id"].as_str().unwrap()),
        &cookie,
      )
      .await;
    let preview = run.body["detail"]["response"]["bodyPreview"].as_str().unwrap();
    assert!(preview.contains("IHDR") && preview.contains('\u{FFFD}'), "{preview:?}");
    assert!(!preview.contains('\0'), "{preview:?}");
    assert_eq!(run.body["detail"]["response"]["bodyBytes"], PNG.len());

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn heartbeats_pass_on_ping_and_fail_when_told(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Nightly backup", "kind": "heartbeat",
              "config": { "periodSeconds": 3600, "graceSeconds": 300 }, "intervalSeconds": 60 }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let ping = check.body["pingUrl"].as_str().unwrap().replace(common::ORIGIN, "");
    assert_eq!(app.request(Method::GET, &ping, None, None).await.status, StatusCode::OK);
    assert_eq!(
      app
        .request(Method::POST, &format!("{ping}/fail"), None, None)
        .await
        .status,
      StatusCode::OK
    );
    let id = check.body["id"].as_str().unwrap();
    let runs = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs"), &cookie)
      .await;
    let statuses: Vec<&str> = runs.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|r| r["status"].as_str().unwrap())
      .collect();
    assert_eq!(statuses, ["failed", "passed"]);
    assert_eq!(
      app.request(Method::GET, "/ping/hb_unknown", None, None).await.status,
      StatusCode::NOT_FOUND
    );

    // A deadline in the past fails the check without any ping.
    sqlx::query("UPDATE heartbeat_deadlines SET deadline_at = now() - interval '1 second' WHERE check_id = $1::uuid")
      .bind(id)
      .execute(&app.state.db)
      .await
      .unwrap();
    assert_eq!(
      ferricheck_server::engine::scheduler::missed_heartbeats(&app.state)
        .await
        .unwrap(),
      1
    );
    let runs = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs"), &cookie)
      .await;
    assert!(
      runs.body["items"][0]["error"]
        .as_str()
        .unwrap()
        .starts_with("No ping since")
    );
  })
  .await;
}

fn ferridriver() -> std::path::PathBuf {
  std::env::var_os("FERRICHECK_FERRIDRIVER").map_or_else(|| "ferridriver".into(), Into::into)
}

const PAGE: &str = r#"<!doctype html><title>Acme shop</title>
<h1>Welcome to Acme</h1>
<label>Email <input name="email"></label>
<button onclick="signUp()">Sign up</button>
<p id="out"></p>
<script>
async function signUp() {
  const email = document.querySelector('input').value;
  document.querySelector('#out').textContent = 'Signed up ' + email;
  const cart = await fetch('/api/cart?email=' + encodeURIComponent(email), { headers: { 'x-email': email } });
  if (!cart.ok) console.error('cart answered ' + cart.status + ' for ' + email);
}
</script>"#;

/// Everything readable in a run's artifacts: the entries of zips, the
/// contents of gzips, and anything else as it is.
fn artifact_text(name: &str, bytes: &[u8]) -> String {
  use std::io::Read as _;
  let ext = std::path::Path::new(name)
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or_default();
  if ext.eq_ignore_ascii_case("zip") {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    for index in 0..archive.len() {
      let mut entry = archive.by_index(index).unwrap();
      let mut content = Vec::new();
      entry.read_to_end(&mut content).unwrap();
      text.push_str(&String::from_utf8_lossy(&content));
    }
    text
  } else if ext.eq_ignore_ascii_case("gz") {
    let mut text = String::new();
    flate2::read::GzDecoder::new(bytes).read_to_string(&mut text).unwrap();
    text
  } else {
    String::from_utf8_lossy(bytes).into_owned()
  }
}

const SECRET: &str = "signup.s3cret@example.com";

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_run_through_ferridriver(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html(PAGE) }))
        .route("/api/cart", get(|| async { StatusCode::INTERNAL_SERVER_ERROR })),
    )
    .await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    // Video is a paid capture.
    sqlx::query!("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1", org)
      .execute(&pool)
      .await
      .unwrap();
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "SIGNUP_EMAIL", "value": SECRET }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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

    let script = |expected: &str| {
      format!(
        r"import {{ test, expect }} from '@ferridriver/test';
test('signs up', async ({{ page }}) => {{
  await test.step('open the shop', async () => {{
    await page.goto('http://{site}/');
  }});
  await test.step('sign up', async () => {{
    await page.getByLabel('Email').fill(process.env.SIGNUP_EMAIL);
    await page.getByRole('button', {{ name: 'Sign up' }}).click();
    console.log('signed up as ' + process.env.SIGNUP_EMAIL);
    await expect(page.locator('#out')).toHaveText('{expected}', {{ timeout: 2000 }});
  }});
}});
"
      )
    };
    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &str, script: String| {
      app.post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "browser",
              "config": { "script": script, "capture": { "trace": "on_failure", "video": "on_failure" } },
              "intervalSeconds": 3600, "locations": [location] }),
      )
    };
    let good = create("Signup", script(&format!("Signed up {SECRET}"))).await;
    assert_eq!(good.status, StatusCode::CREATED, "{}", good.body);
    let bad = create("Signup (broken)", script("Welcome back")).await;
    assert_eq!(bad.status, StatusCode::CREATED, "{}", bad.body);

    let latest = |id: String| {
      let url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
      let (app, cookie) = (&app, &cookie);
      async move {
        eventually("a browser run", || async {
          app.get(&url, cookie).await.body["items"]
            .as_array()
            .and_then(|items| items.first().cloned())
        })
        .await
      }
    };
    let passed = latest(good.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(passed["status"], "passed", "{passed}");

    let failed = latest(bad.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    let id = failed["id"].as_str().unwrap();
    let runs = format!("/api/v1/orgs/{org}/projects/web/runs/{id}");
    let run = app.get(&runs, &cookie).await;
    let detail = &run.body["detail"];
    assert_eq!(run.body["checkKind"], "browser");
    assert_eq!(detail["tests"][0]["title"], "signs up");

    // Steps with timings, the failing one holding the action that failed.
    let steps = detail["steps"].as_array().unwrap();
    let titles: Vec<&str> = steps.iter().map(|s| s["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["open the shop", "sign up"], "{detail}");
    assert_eq!(steps[1]["status"], "failed");
    let failing = steps[1]["children"]
      .as_array()
      .unwrap()
      .iter()
      .find(|a| a["status"] == "failed")
      .unwrap();
    assert_eq!(failing["category"], "expect");
    assert!(
      failing["error"]["message"].as_str().unwrap().contains("Received"),
      "{failing}"
    );
    let fill = &steps[1]["children"][0];
    assert_eq!(
      fill["title"],
      "Fill \"<secret>SIGNUP_EMAIL</secret>\" into getByLabel('Email')"
    );
    let verdict = &detail["verdict"];
    assert_eq!(verdict["kind"], "assertion");
    assert_eq!(verdict["stepId"], steps[1]["id"]);
    assert_eq!(
      verdict["summary"],
      "Step 2, sign up: locator('#out') showed \"Signed up <secret>SIGNUP_EMAIL</secret>\", expected \"Welcome back\"."
    );
    assert_eq!(run.body["error"], verdict["summary"]);

    // The failing step's frame, read out of the kept trace.
    let frame = &failing["frameAfter"];
    assert_eq!(frame["trace"], "trace.zip", "{failing}");
    let (status, headers, jpeg) = app
      .raw(
        &format!(
          "{runs}/artifacts/trace.zip/entries/{}",
          frame["entry"].as_str().unwrap().replace('/', "%2F")
        ),
        &cookie,
        None,
      )
      .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(&jpeg[..2], b"\xff\xd8");
    assert!(
      headers["content-security-policy"]
        .to_str()
        .unwrap()
        .starts_with("sandbox;"),
      "a file the job made never renders as the app"
    );

    // The request that failed, and the page's console, in the network log.
    let network = app.get(&format!("{runs}/network"), &cookie).await;
    assert_eq!(network.status, StatusCode::OK, "{}", network.body);
    let cart = network.body["entries"]
      .as_array()
      .unwrap()
      .iter()
      .find(|e| e["url"].as_str().unwrap().contains("/api/cart"))
      .unwrap_or_else(|| panic!("no cart request in {}", network.body));
    assert_eq!(cart["status"], 500);
    assert_eq!(cart["stepId"], steps[1]["id"]);
    assert!(
      cart["url"].as_str().unwrap().contains("<secret>SIGNUP_EMAIL</secret>"),
      "{cart}"
    );
    assert!(network.body["frames"].as_array().unwrap().len() > 1);
    let console = network.body["console"].as_array().unwrap();
    assert!(
      console
        .iter()
        .any(|c| c["source"] == "page" && c["level"] == "error" && c["text"].as_str().unwrap().contains("500")),
      "{console:?}"
    );
    assert_eq!(detail["counts"]["failedRequests"], 1);

    // Trace, video and network log kept, the heavy ones with an expiry.
    let artifacts = run.body["artifacts"].as_array().unwrap();
    let kinds: Vec<&str> = artifacts.iter().map(|a| a["kind"].as_str().unwrap()).collect();
    for kind in ["trace", "video", "detail"] {
      assert!(kinds.contains(&kind), "{kind} missing from {kinds:?}");
    }
    assert!(artifacts.iter().find(|a| a["kind"] == "trace").unwrap()["expiresAt"].is_string());
    let video = artifacts.iter().find(|a| a["kind"] == "video").unwrap()["name"]
      .as_str()
      .unwrap();
    let (status, headers, part) = app
      .raw(&format!("{runs}/artifacts/{video}"), &cookie, Some("bytes=0-99"))
      .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.len(), 100);
    assert!(headers["content-range"].to_str().unwrap().starts_with("bytes 0-99/"));
    assert!(
      headers["content-security-policy"]
        .to_str()
        .unwrap()
        .starts_with("sandbox;")
    );
    assert_eq!(headers["x-content-type-options"], "nosniff");

    // The secret appears nowhere: not in the run, not in any artifact.
    assert!(!run.body.to_string().contains(SECRET), "the run leaks the secret");
    assert!(
      !network.body.to_string().contains(SECRET),
      "the network log leaks the secret"
    );
    for artifact in artifacts {
      let name = artifact["name"].as_str().unwrap();
      let (status, _, bytes) = app.raw(&format!("{runs}/artifacts/{name}"), &cookie, None).await;
      assert_eq!(status, StatusCode::OK, "{name}");
      assert!(!artifact_text(name, &bytes).contains(SECRET), "{name} leaks the secret");
    }
    let tests = app.get(&format!("{runs}/tests"), &cookie).await;
    assert_eq!(tests.body["items"][0]["outcome"], "failed", "{}", tests.body);
    assert!(
      !tests.body.to_string().contains(SECRET),
      "the run's tests leak the secret"
    );
    let recorded: Vec<String> = sqlx::query_scalar("SELECT steps::text || coalesce(error, '') FROM test_results")
      .fetch_all(&pool)
      .await
      .unwrap();
    assert_ne!(recorded, Vec::<String>::new());
    assert!(
      recorded.iter().all(|row| !row.contains(SECRET)),
      "a recorded attempt leaks the secret"
    );

    let context = app.get(&format!("{runs}/context"), &cookie).await;
    assert_eq!(context.status, StatusCode::OK, "{}", context.body);
    assert_eq!(context.body["consecutiveFailures"], 1);
    assert!(context.body["lastPass"].is_null(), "this check never passed");

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const API_KEY: &str = "key-for-the-acme-api-only";

/// Each request a site saw, by path, with the `x-api-key` it carried.
type Seen = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

/// A shop whose cart answers on `localhost` and whose pixel loads from
/// `127.0.0.1`, recording the `x-api-key` each request arrived with.
async fn shop_and_pixel() -> (u16, Seen) {
  let seen: Seen = Arc::default();
  let record = |path: &'static str, seen: Seen| {
    move |headers: HeaderMap| {
      let seen = seen.clone();
      async move {
        let key = headers
          .get("x-api-key")
          .and_then(|v| v.to_str().ok())
          .map(str::to_owned);
        seen.lock().unwrap().push((path.to_owned(), key));
        StatusCode::OK
      }
    }
  };
  let pixel = serve(Router::new().route("/pixel", get(record("pixel", seen.clone())))).await;
  let page = PAGE.replace(
    "<p id=\"out\"></p>",
    &format!(
      "<p id=\"out\"></p><img alt=\"\" src=\"http://127.0.0.1:{}/pixel\">",
      pixel.port()
    ),
  );
  let shop = serve(
    Router::new()
      .route("/", get(move || std::future::ready(axum::response::Html(page.clone()))))
      .route("/api/cart", get(record("cart", seen.clone()))),
  )
  .await;
  (shop.port(), seen)
}

/// A plain script, pasted with no import and no `test()`, runs as a check:
/// each browser call a step of its own on the line it was written on, the
/// failing one named with its line, the check API recording metrics and
/// notes and scoping a header to one host, the same API in a test file,
/// and the run's secrets in none of what it keeps.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn plain_scripts_run_as_checks_with_the_check_api(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (port, seen) = shop_and_pixel().await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    sqlx::query!("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1", org)
      .execute(&pool)
      .await
      .unwrap();
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    for (name, value) in [("SIGNUP_EMAIL", SECRET), ("API_KEY", API_KEY)] {
      let secret = app
        .post(
          &format!("/api/v1/orgs/{org}/variables"),
          &cookie,
          json!({ "kind": "secret", "name": name, "value": value }),
        )
        .await;
      assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    }

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 3,
        browsers: 3,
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

    let passing = format!(
      r"await check.setHeaders({{ 'x-api-key': process.env.API_KEY }}, {{ hosts: ['localhost'] }});
check.note('attempt', check.run.attempt);
await page.goto('http://localhost:{port}/');
await page.getByLabel('Email').fill(process.env.SIGNUP_EMAIL);
await page.getByRole('button', {{ name: 'Sign up' }}).click();
await expect(page.locator('#out')).toHaveText('Signed up ' + process.env.SIGNUP_EMAIL);
await expect.poll(() => page.evaluate(() => performance.getEntriesByType('resource').length)).toBeGreaterThan(1);
check.metric('cart items', 3);
check.metric('checkout', 812.5, {{ unit: 'ms' }});
check.note('signed up as', process.env.SIGNUP_EMAIL);
"
    );
    let failing = format!(
      r"await page.goto('http://localhost:{port}/');
await page.getByLabel('Email').fill(process.env.SIGNUP_EMAIL);
await page.getByRole('button', {{ name: 'Sign up' }}).click();
await expect(page.locator('#out')).toHaveText('Welcome back ' + process.env.SIGNUP_EMAIL, {{ timeout: 2000 }});
"
    );
    let test_file = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('records through the same API', async ({{ page }}) => {{
  await page.goto('http://localhost:{port}/');
  check.metric('cart items', 5);
  check.note('style', 'test');
}});
"
    );
    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &str, script: String, style: Option<&str>| {
      let mut config = json!({ "script": script, "capture": { "trace": "on_failure", "video": "on_failure" } });
      if let Some(style) = style {
        config["style"] = json!(style);
      }
      app.post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "browser", "config": config,
                "intervalSeconds": 3600, "locations": [location] }),
      )
    };
    let good = create("Signup (script)", passing, Some("script")).await;
    assert_eq!(good.status, StatusCode::CREATED, "{}", good.body);
    assert_eq!(good.body["config"]["style"], "script", "{}", good.body);
    let bad = create("Signup (script, broken)", failing, Some("script")).await;
    assert_eq!(bad.status, StatusCode::CREATED, "{}", bad.body);
    let file = create("Signup (test file)", test_file, None).await;
    let budgeted = app
      .post(
        &checks,
        &cookie,
        json!({ "name": "Checkout budget", "kind": "browser",
                "config": { "script": "check.metric('checkout', 1500, { unit: 'ms' });\n", "style": "script",
                            "metricBudgets": [{ "name": "checkout", "max": 1000 }] },
                "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(budgeted.status, StatusCode::CREATED, "{}", budgeted.body);
    assert_eq!(file.status, StatusCode::CREATED, "{}", file.body);
    assert!(
      file.body["config"].get("style").is_none(),
      "a test file is the default: {}",
      file.body
    );

    let latest = |id: String| {
      let url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
      let (app, cookie, org) = (&app, &cookie, &org);
      async move {
        let run = eventually("a browser run", || async {
          app.get(&url, cookie).await.body["items"]
            .as_array()
            .and_then(|items| items.first().cloned())
        })
        .await;
        let id = run["id"].as_str().unwrap().to_owned();
        let url = format!("/api/v1/orgs/{org}/projects/web/runs/{id}");
        (url.clone(), app.get(&url, cookie).await.body)
      }
    };

    let (_, passed) = latest(good.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(passed["status"], "passed", "{passed}");
    let detail = &passed["detail"];
    assert_eq!(detail["tests"][0]["title"], "check", "{detail}");
    let steps = detail["steps"].as_array().unwrap();
    let lines: Vec<(&str, u64)> = steps
      .iter()
      .map(|s| (s["title"].as_str().unwrap(), s["line"].as_u64().unwrap_or(0)))
      .collect();
    assert_eq!(
      lines,
      [
        (format!("Navigate to http://localhost:{port}/").as_str(), 3),
        ("Fill \"<secret>SIGNUP_EMAIL</secret>\" into getByLabel('Email')", 4),
        ("Click getByRole('button', { name: 'Sign up' })", 5),
        ("Expect locator('#out') to have text", 6),
        ("Expect \"poll toBeGreaterThan\"", 7),
      ],
      "every call is a step of its own, on its line: {lines:?}"
    );
    assert!(
      steps[..4].iter().all(|s| s.get("children").is_none()),
      "a call is a step, not a group: {detail}"
    );
    assert_eq!(
      detail["metrics"],
      json!([{ "name": "cart items", "value": 3.0 }, { "name": "checkout", "value": 812.5, "unit": "ms" }])
    );
    assert_eq!(
      detail["notes"],
      json!([{ "name": "attempt", "value": "0" }, { "name": "signed up as", "value": "<secret>SIGNUP_EMAIL</secret>" }])
    );
    let seen = seen.lock().unwrap().clone();
    assert!(
      seen.contains(&("cart".to_owned(), Some(API_KEY.to_owned()))),
      "{seen:?}"
    );
    assert!(
      seen.contains(&("pixel".to_owned(), None)),
      "the pixel's host is not the API's: {seen:?}"
    );
    assert!(
      !passed.to_string().contains(SECRET) && !passed.to_string().contains(API_KEY),
      "{passed}"
    );

    let (runs, failed) = latest(bad.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    let detail = &failed["detail"];
    let steps = detail["steps"].as_array().unwrap();
    let failing = steps
      .iter()
      .find(|s| s["status"] == "failed")
      .unwrap_or_else(|| panic!("{detail}"));
    assert_eq!(failing["line"], 4, "the failing call is on line 4: {failing}");
    assert_eq!(failing["category"], "expect");
    assert_eq!(detail["verdict"]["stepId"], failing["id"]);
    let error = failed["error"].as_str().unwrap();
    assert!(error.contains("Welcome back <secret>SIGNUP_EMAIL</secret>"), "{error}");
    let artifacts = failed["artifacts"].as_array().unwrap();
    let kinds: Vec<&str> = artifacts.iter().map(|a| a["kind"].as_str().unwrap()).collect();
    for kind in ["trace", "video", "screenshot", "detail"] {
      assert!(kinds.contains(&kind), "{kind} missing from {kinds:?}");
    }
    let network = app.get(&format!("{runs}/network"), &cookie).await;
    assert!(
      network.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["url"].as_str().unwrap().contains("/api/cart")),
      "{}",
      network.body
    );
    assert!(!failed.to_string().contains(SECRET), "the run leaks the secret");
    assert!(
      !network.body.to_string().contains(SECRET),
      "the network log leaks the secret"
    );
    for artifact in artifacts {
      let name = artifact["name"].as_str().unwrap();
      let (status, _, bytes) = app.raw(&format!("{runs}/artifacts/{name}"), &cookie, None).await;
      assert_eq!(status, StatusCode::OK, "{name}");
      assert!(!artifact_text(name, &bytes).contains(SECRET), "{name} leaks the secret");
    }
    let tests = app.get(&format!("{runs}/tests"), &cookie).await;
    assert_eq!(
      tests.body["items"][0]["titlePath"],
      json!(["check.ts", "check"]),
      "{}",
      tests.body
    );
    assert_eq!(tests.body["items"][0]["line"], 1, "{}", tests.body);
    assert!(
      !tests.body.to_string().contains(SECRET),
      "the run's tests leak the secret"
    );

    // History comes from the hourly rollup, every location together.
    let history = app
      .get(
        &format!("{checks}/{}/metrics?window=24h", good.body["id"].as_str().unwrap()),
        &cookie,
      )
      .await;
    assert_eq!(history.status, StatusCode::OK, "{}", history.body);
    let named: Vec<(&str, &Value, &Value)> = history.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|m| (m["name"].as_str().unwrap(), &m["samples"], &m["mean"]))
      .collect();
    assert_eq!(
      named,
      [
        ("cart items", &json!(1), &json!(3.0)),
        ("checkout", &json!(1), &json!(812.5))
      ],
      "{}",
      history.body
    );
    assert_eq!(history.body["items"][1]["unit"], "ms");
    assert_eq!(history.body["items"][1]["series"].as_array().unwrap().len(), 1);

    let (_, over) = latest(budgeted.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(over["status"], "failed", "{over}");
    assert_eq!(
      over["error"], "check.metric(\"checkout\") was 1500 ms, over its budget of 1000 ms",
      "{over}"
    );

    let (_, recorded) = latest(file.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(recorded["status"], "passed", "{recorded}");
    assert_eq!(
      recorded["detail"]["metrics"],
      json!([{ "name": "cart items", "value": 5.0 }])
    );
    assert_eq!(
      recorded["detail"]["notes"],
      json!([{ "name": "style", "value": "test" }])
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Stands in for the Messages API: answers every request with a script that
/// passes on the test page, and counts the requests.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_run_on_a_throttled_network(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html("<title>Acme</title>") }))
        .route("/api/ping", get(|| async { "pong" })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 1,
        browsers: 1,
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

    // Passes only when every request really waits the added latency.
    let script = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('feels the latency', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  const ms = await page.evaluate(async () => {{
    const start = performance.now();
    await fetch('/api/ping', {{ cache: 'no-store' }});
    return performance.now() - start;
  }});
  expect(ms).toBeGreaterThanOrEqual(700);
}});
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Slow", "kind": "browser", "intervalSeconds": 3600,
              "locations": [location],
              "config": { "script": script, "context": { "network": { "latencyMs": 800 }, "cpuSlowdown": 2 } } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let url = format!(
      "/api/v1/orgs/{org}/projects/web/checks/{}/runs",
      created.body["id"].as_str().unwrap()
    );
    let run = eventually("a throttled run", || async {
      app.get(&url, &cookie).await.body["items"]
        .as_array()
        .and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(run["status"], "passed", "{run}");

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_carry_the_trace_to_their_trace_hosts(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html("<title>Acme</title>") }))
        .route(
          "/api/echo",
          get(|headers: HeaderMap| async move {
            headers
              .get("traceparent")
              .and_then(|value| value.to_str().ok())
              .unwrap_or("none")
              .to_owned()
          }),
        ),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 1,
        browsers: 1,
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

    // The page's own request reaches the target with the run's context.
    let script = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('carries the trace', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  const seen = await page.evaluate(async () => (await fetch('/api/echo')).text());
  expect(seen).toMatch(/^00-[0-9a-f]{{32}}-[0-9a-f]{{16}}-01$/);
}});
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Traced", "kind": "browser", "intervalSeconds": 3600,
                "locations": [location], "config": { "script": script, "traceHosts": ["127.0.0.1"] } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let url = format!(
      "/api/v1/orgs/{org}/projects/web/checks/{}/runs",
      created.body["id"].as_str().unwrap()
    );
    let summary = eventually("a traced run", || async {
      app.get(&url, &cookie).await.body["items"]
        .as_array()
        .and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(summary["status"], "passed", "{summary}");
    let run = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/runs/{}",
          summary["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert!(
      run.body["trace"]["traceId"].is_string(),
      "the run records its trace: {}",
      run.body
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_record_each_test_and_its_attempts(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    // The cart is down the first time it is asked for and up after.
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let site = serve(
      Router::new()
        .route(
          "/",
          get(|| async { axum::response::Html("<title>Acme</title><h1>Welcome</h1>") }),
        )
        .route(
          "/cart",
          get(move || {
            let asked = asked.clone();
            async move {
              let heading = if asked.fetch_add(1, Ordering::SeqCst) == 0 {
                "Down"
              } else {
                "Your cart"
              };
              axum::response::Html(format!("<title>Cart</title><h1>{heading}</h1>"))
            }
          }),
        ),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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

    let script = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('home loads', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.getByRole('heading')).toHaveText('Welcome');
}});
test.describe('checkout', () => {{
  test('shows the cart', async ({{ page }}) => {{
    await page.goto('http://{site}/cart');
    await expect(page.getByRole('heading')).toHaveText('Your cart', {{ timeout: 1000 }});
  }});
}});
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Shop", "kind": "browser", "intervalSeconds": 3600,
                "retries": 1, "retryDelaySeconds": 0, "locations": [location],
                "config": { "script": script, "capture": { "trace": "on_failure", "video": "never" } } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let check = created.body["id"].as_str().unwrap().to_owned();

    // The scheduled run fails on the cart, and its retry passes.
    let url = format!("/api/v1/orgs/{org}/projects/web/checks/{check}/runs");
    let runs = eventually("a run and its retry", || async {
      let items = app.get(&url, &cookie).await.body["items"].as_array().cloned()?;
      (items.len() >= 2).then_some(Value::Array(items))
    })
    .await;
    let (retry, first) = (&runs[0], &runs[1]);
    assert_eq!(first["status"], "failed", "{runs}");
    assert_eq!(
      (retry["status"].as_str(), retry["attempt"].as_i64()),
      (Some("passed"), Some(1)),
      "{runs}"
    );
    assert_eq!(retry["flaky"], true, "the cart test failed, then passed on the retry");

    // Each test with its attempts, the failed one's trace kept for it.
    let retry_id = retry["id"].as_str().unwrap();
    let tests = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/runs/{retry_id}/tests"),
        &cookie,
      )
      .await;
    assert_eq!(tests.status, StatusCode::OK, "{}", tests.body);
    let outcomes: Vec<(&Value, &Value)> = tests.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|t| (&t["titlePath"], &t["outcome"]))
      .collect();
    assert_eq!(
      outcomes,
      [
        (&json!(["check.test.ts", "home loads"]), &json!("passed")),
        (&json!(["check.test.ts", "checkout", "shows the cart"]), &json!("flaky")),
      ],
      "{}",
      tests.body
    );
    let cart = &tests.body["items"][1];
    let attempts = cart["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{cart}");
    assert_eq!(attempts[0]["status"], "failed");
    assert_eq!(attempts[0]["runId"], first["id"]);
    assert!(attempts[0]["error"].as_str().unwrap().contains("Your cart"), "{cart}");
    assert_eq!(attempts[1]["status"], "passed");
    assert_eq!(attempts[1]["runId"], retry["id"]);
    let kept = &attempts[0]["artifacts"][0];
    assert_eq!(kept["kind"], "trace", "{cart}");
    let first_id = first["id"].as_str().unwrap();
    let (status, _, bytes) = app
      .raw(
        &format!(
          "/api/v1/orgs/{org}/projects/web/runs/{first_id}/artifacts/{}",
          kept["name"].as_str().unwrap()
        ),
        &cookie,
        None,
      )
      .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&bytes[..2], b"PK", "a trace zip");
    let home_trace = &tests.body["items"][0]["attempts"][0]["artifacts"][0];
    assert_ne!(home_trace["name"], kept["name"], "each test keeps its own trace");

    // The steps of each attempt are kept with it.
    let steps: Value = sqlx::query_scalar("SELECT steps FROM test_results WHERE id = $1::uuid")
      .bind(attempts[0]["resultId"].as_str().unwrap())
      .fetch_one(&pool)
      .await
      .unwrap();
    assert!(
      steps
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["category"] == "expect" && s["status"] == "failed"),
      "{steps}"
    );

    // The test's page holds its history across the check's runs.
    let test_id = cart["testId"].as_str().unwrap();
    let detail = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/tests/{test_id}"), &cookie)
      .await;
    assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
    assert_eq!(detail.body["checkId"], check.as_str());
    assert_eq!(detail.body["history"][0]["outcome"], "flaky");
    assert_eq!(detail.body["history"][0]["attempts"], 2);
    assert_eq!(detail.body["stats"]["flaky"], 1);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A stand-in Messages API answering in the shapes the real one does. A
/// draft's script depends on its goal: one that passes; for "Repair", one
/// that fails and then, given the failure, one that passes; for "Stuck",
/// the same failing one every time; for "Impossible", none. A diagnosis is
/// a network failure. Each request is kept for the test to read.
async fn fake_model(site: SocketAddr, requests: Arc<std::sync::Mutex<Vec<Value>>>) -> SocketAddr {
  let good = format!(
    "await page.goto('http://{site}/');\nawait expect(page.getByRole('heading', {{ name: 'Welcome to Acme' }})).toBeVisible();\n"
  );
  let bad = format!(
    "await page.goto('http://{site}/');\nawait expect(page.getByRole('heading', {{ name: 'Goodbye' }})).toBeVisible({{ timeout: 500 }});\n"
  );
  serve(Router::new().route(
    "/v1/messages",
    post(move |Json(request): Json<Value>| {
      requests.lock().unwrap().push(request.clone());
      let (good, bad) = (good.clone(), bad.clone());
      async move {
        assert!(request.get("temperature").is_none() && request.get("thinking").is_none());
        assert_eq!(request["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(request["output_config"]["format"]["type"], "json_schema");
        let first: String = request["messages"][0]["content"]
          .as_array()
          .unwrap()
          .iter()
          .filter_map(|block| block["text"].as_str())
          .collect();
        let text = if first.contains("\"checkName\"") || first.contains("check_name") {
          json!({ "category": "network", "summary": "The connection was refused.", "confidence": 0.9,
                  "repairedScript": null })
          .to_string()
        } else {
          assert!(
            first.contains("Welcome to Acme"),
            "the model sees the explored page: {first}"
          );
          let round = request["messages"].as_array().unwrap().len() / 2;
          let script = if first.contains("Goal: Impossible") {
            Value::Null
          } else if first.contains("Goal: Stuck") || (first.contains("Goal: Repair") && round == 0) {
            json!(bad)
          } else {
            json!(good)
          };
          json!({ "script": script, "summary": "Checks the welcome heading." }).to_string()
        };
        Json(json!({
          "id": "msg_fake", "type": "message", "role": "assistant", "model": "claude-sonnet-5-5",
          "content": [{ "type": "thinking", "thinking": "", "signature": "sig" }, { "type": "text", "text": text }],
          "stop_reason": "end_turn", "stop_details": null,
          "usage": { "input_tokens": 1200, "output_tokens": 300, "cache_creation_input_tokens": 800,
                     "cache_read_input_tokens": 0 }
        }))
      }
    }),
  ))
  .await
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn drafts_explore_write_and_try_a_check(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(PAGE) }))).await;
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let model = fake_model(site, requests.clone()).await;
    let app = TestApp::with(pool.clone(), |config| {
      config.anthropic_api_key = Some("test-key".to_owned());
      config.ai_url = format!("http://{model}").parse().unwrap();
    });
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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

    let drafts = format!("/api/v1/orgs/{org}/projects/web/drafts");
    let settle = |goal: &'static str| {
      let (app, cookie, drafts) = (&app, &cookie, &drafts);
      let body = json!({ "goal": goal, "url": format!("http://{site}/"), "locationId": location });
      async move {
        let draft = app.post(drafts, cookie, body).await;
        assert_eq!(draft.status, StatusCode::ACCEPTED, "{}", draft.body);
        let url = format!("{drafts}/{}", draft.body["id"].as_str().unwrap());
        eventually("the draft to settle", || async {
          let draft = app.get(&url, cookie).await.body;
          matches!(draft["status"].as_str(), Some("ready" | "failed")).then_some(draft)
        })
        .await
      }
    };
    let steps = |draft: &Value| -> Vec<String> {
      draft["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap().to_owned())
        .collect()
    };

    let settled = settle("The home page welcomes visitors").await;
    assert_eq!(settled["status"], "ready", "{settled}");
    assert!(settled["script"].as_str().unwrap().contains("Welcome to Acme"));
    assert_eq!(settled["attempts"], 1);
    assert_eq!(requests.lock().unwrap().len(), 1);
    // The call is metered against the organization, at the model's prices.
    let (feature, model, cache_write, cost): (String, String, i64, i64) = sqlx::query_as(
      "SELECT feature, model, cache_write_tokens, cost_micros FROM ai_calls WHERE subject_id = $1::uuid",
    )
    .bind(settled["id"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      (feature.as_str(), model.as_str(), cache_write),
      ("draft", "claude-sonnet-5-5", 800)
    );
    assert_eq!(
      cost, 7_400,
      "1200 in, 300 out and 800 cache written at $2, $10 and $2.50 a million"
    );
    assert_eq!(steps(&settled), ["explore", "explored", "wrote", "passed"]);
    assert_eq!(settled["transcript"][2]["summary"], "Checks the welcome heading.");

    // It explored through a browser session of its own, whose replay shows
    // the page it read.
    let session = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/sessions/{}",
          settled["sessionId"].as_str().unwrap()
        ),
        &cookie,
      )
      .await
      .body;
    assert_eq!(session["startedBy"]["via"], "draft", "{session}");
    assert_eq!(session["draft"]["id"], settled["id"]);
    assert_eq!(session["status"], "ended", "{session}");
    assert!(session["replay"]["frames"].as_u64().unwrap() >= 1, "{session}");
    let replay = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/sessions/{}/replay",
          settled["sessionId"].as_str().unwrap()
        ),
        &cookie,
      )
      .await
      .body;
    assert!(
      replay["pages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|page| page["url"] == format!("http://{site}/")),
      "{replay}"
    );

    // A failed run goes back to the model as the next turn of the same
    // conversation, cached up to its end, and the rewrite passes.
    let repaired = settle("Repair the welcome check").await;
    assert_eq!(repaired["status"], "ready", "{repaired}");
    assert_eq!(repaired["attempts"], 2);
    assert_eq!(
      steps(&repaired),
      ["explore", "explored", "wrote", "failed", "wrote", "passed"]
    );
    let rewrite = requests.lock().unwrap().last().cloned().unwrap();
    let turns = rewrite["messages"].as_array().unwrap();
    assert_eq!(turns.len(), 3, "{rewrite}");
    assert_eq!(turns[1]["role"], "assistant");
    assert!(turns[1]["content"][0]["text"].as_str().unwrap().contains("Goodbye"));
    assert!(
      turns[2]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("failed when run")
    );
    assert_eq!(rewrite["cache_control"]["type"], "ephemeral");

    // A model that writes what it already tried has found no fix: the
    // draft stops instead of spending its last attempt on it.
    let stuck = settle("Stuck on the welcome check").await;
    assert_eq!(stuck["status"], "failed", "{stuck}");
    assert_eq!(stuck["attempts"], 1);
    assert_eq!(steps(&stuck).last().unwrap(), "stopped");
    assert_eq!(
      stuck["transcript"].as_array().unwrap().last().unwrap()["reason"],
      "repeated"
    );
    assert!(
      stuck["error"].as_str().unwrap().starts_with("The model found no fix"),
      "{stuck}"
    );

    // A goal the site cannot meet ends without a run, saying why.
    let impossible = settle("Impossible: pay with a real card").await;
    assert_eq!(impossible["status"], "failed", "{impossible}");
    assert_eq!(impossible["attempts"], 0);
    assert_eq!(steps(&impossible), ["explore", "explored", "stopped"]);
    assert_eq!(
      impossible["error"],
      "The goal cannot be checked on this site: Checks the welcome heading."
    );

    // Once the month's allowance is spent, no draft starts.
    sqlx::query(
      "INSERT INTO ai_calls (org_id, feature, model, input_tokens, output_tokens, cache_read_tokens,
                             cache_write_tokens, cost_micros, latency_ms)
       SELECT id, 'draft', 'claude-sonnet-5-5', 0, 0, 0, 0, 1000000, 0 FROM organizations WHERE slug = $1",
    )
    .bind(&org)
    .execute(&pool)
    .await
    .unwrap();
    let refused = app
      .post(
        &drafts,
        &cookie,
        json!({ "goal": "The home page welcomes visitors", "url": format!("http://{site}/"), "locationId": location }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);
    assert_eq!(refused.body["error"]["code"], "ai_allowance_spent");
    assert!(
      refused.body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("used its AI allowance for the month"),
      "{}",
      refused.body
    );
    assert!(refused.headers.contains_key("retry-after"));

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_is_diagnosed_once_and_a_silenced_one_never(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let healthy = Arc::new(AtomicBool::new(true));
    let site = target(healthy.clone()).await;
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let model = fake_model(site, requests.clone()).await;
    let app = TestApp::with(pool.clone(), |config| {
      config.anthropic_api_key = Some("test-key".to_owned());
      config.ai_url = format!("http://{model}").parse().unwrap();
    });
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, token) = app.location(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: None,
        token: Some(token),
        name: None,
        concurrency: 2,
        browsers: 1,
        ferridriver: ferridriver(),
        work_dir: None,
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

    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &'static str| {
      let body = json!({ "name": name, "kind": "http", "intervalSeconds": 86_400, "failureThreshold": 1,
                         "config": { "url": format!("http://{site}/health") }, "locations": [location] });
      let (app, cookie, checks) = (&app, &cookie, &checks);
      async move {
        let created = app.post(checks, cookie, body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        created.body["id"].as_str().unwrap().to_owned()
      }
    };
    // Runs the check now and returns its run once recorded.
    let run = |check: String| {
      let (app, cookie, checks, org) = (&app, &cookie, &checks, &org);
      async move {
        let queued = app.post(&format!("{checks}/{check}/run"), cookie, json!({})).await;
        assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
        let job = format!(
          "/api/v1/orgs/{org}/projects/web/jobs/{}",
          queued.body["jobs"][0].as_str().unwrap()
        );
        let run = eventually("the run", || async {
          let job = app.get(&job, cookie).await.body;
          job["runId"].as_str().map(|run| json!(run))
        })
        .await;
        app
          .get(
            &format!("/api/v1/orgs/{org}/projects/web/runs/{}", run.as_str().unwrap()),
            cookie,
          )
          .await
          .body
      }
    };
    let watched = create("Health").await;
    let muted = create("Health (muted)").await;
    let mute = app
      .post(
        &format!("{checks}/{muted}/mute"),
        &cookie,
        json!({ "until": chrono::Utc::now() + chrono::Duration::hours(1) }),
      )
      .await;
    assert_eq!(mute.status, StatusCode::NO_CONTENT, "{}", mute.body);
    assert_eq!(run(watched.clone()).await["status"], "passed");
    assert_eq!(run(muted.clone()).await["status"], "passed");

    healthy.store(false, Ordering::SeqCst);
    let silenced = run(muted.clone()).await;
    assert_eq!(silenced["status"], "failed");
    let first = run(watched.clone()).await;
    assert_eq!(first["status"], "failed");
    let incidents = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/incidents"), &cookie)
      .await
      .body;
    assert_eq!(
      incidents["items"].as_array().unwrap().len(),
      2,
      "the muted check's failure opened one too: {incidents}"
    );
    // The run that opened the incident is diagnosed: this one, or a
    // scheduled run of the check's that failed first.
    let runs = format!("/api/v1/orgs/{org}/projects/web/runs");
    let diagnosed = eventually("the incident's diagnosis", || async {
      sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT r.id FROM runs r JOIN incidents i ON i.first_run_id = r.id
         WHERE r.check_id = $1::uuid AND r.diagnosis IS NOT NULL",
      )
      .bind(&watched)
      .fetch_optional(&pool)
      .await
      .unwrap()
      .map(|id| json!(id))
    })
    .await;
    let diagnosis = app
      .get(&format!("{runs}/{}", diagnosed.as_str().unwrap()), &cookie)
      .await
      .body["diagnosis"]
      .clone();
    assert_eq!(diagnosis["category"], "network");

    // The incident's later failures and the muted check's ask nothing more.
    assert_eq!(run(watched.clone()).await["status"], "failed");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let asked = requests.lock().unwrap().len();
    assert_eq!(asked, 1, "one diagnosis for one incident");
    let quiet = app
      .get(&format!("{runs}/{}", silenced["id"].as_str().unwrap()), &cookie)
      .await
      .body;
    assert!(quiet["diagnosis"].is_null(), "{quiet}");
    let metered: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_calls WHERE feature = 'diagnosis'")
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(metered, 1);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const SLOW_PAGE: &str = r#"<!doctype html><title>Landing</title>
<style>body { font: 16px sans-serif } .hero { height: 300px; background: linear-gradient(#336, #99c) }</style>
<h1>Acme landing</h1><div class="hero"></div><p>Welcome to the Acme store.</p>"#;

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn performance_checks_measure_web_vitals(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(SLOW_PAGE) }))).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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

    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &str, budgets: Value| {
      app.post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "performance",
              "config": { "url": format!("http://{site}/"), "budgets": budgets },
              "intervalSeconds": 3600, "locations": [location] }),
      )
    };
    let fast = create(
      "Landing",
      json!([{ "metric": "lcp", "max": 30000 }, { "metric": "cls", "max": 0.25 }]),
    )
    .await;
    assert_eq!(fast.status, StatusCode::CREATED, "{}", fast.body);
    let strict = create("Landing (strict)", json!([{ "metric": "fcp", "max": 0 }])).await;
    assert_eq!(strict.status, StatusCode::CREATED, "{}", strict.body);

    let latest = |id: String| {
      let url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
      let (app, cookie) = (&app, &cookie);
      async move {
        eventually("a performance run", || async {
          app.get(&url, cookie).await.body["items"]
            .as_array()
            .and_then(|items| items.first().cloned())
        })
        .await
      }
    };
    let passed = latest(fast.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(passed["status"], "passed", "{passed}");
    let run = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/runs/{}",
          passed["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    let vitals = &run.body["detail"]["webVitals"];
    assert!(vitals["fcpMs"].as_f64().unwrap() > 0.0, "{vitals}");
    assert!(
      vitals["lcpMs"].as_f64().unwrap() >= vitals["fcpMs"].as_f64().unwrap(),
      "{vitals}"
    );
    assert!(vitals["requests"].as_u64().unwrap() >= 1, "{vitals}");
    assert!(
      vitals["ttfbMs"].as_f64().is_some(),
      "the document's first byte: {vitals}"
    );
    assert_eq!(run.body["artifacts"][0]["name"], "trace.json.gz");

    let failed = latest(strict.body["id"].as_str().unwrap().to_owned()).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(failed["error"].as_str().unwrap().starts_with("FCP "), "{failed}");

    let history = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/checks/{}/vitals?window=24h",
          fast.body["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert_eq!(history.body["items"].as_array().unwrap().len(), 1, "{}", history.body);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Two critical WCAG violations: an image with no text alternative and a
/// button with no name. Nothing else on it breaks a WCAG 2.1 AA rule.
const INACCESSIBLE_PAGE: &str = r#"<!doctype html><html lang="en"><title>Acme catalogue</title>
<main>
<h1>Catalogue</h1>
<img src="data:image/gif;base64,R0lGODlhAQABAAAAACwAAAAAAQABAAA=" width="40" height="40">
<button></button>
</main>
</html>"#;

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn accessibility_checks_judge_axe_violations(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(INACCESSIBLE_PAGE) }))).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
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

    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let input = |name: &str, config: Value| {
      let mut config = config;
      config["url"] = json!(format!("http://{site}/"));
      json!({ "name": name, "kind": "accessibility", "config": config,
              "intervalSeconds": 3600, "locations": [location] })
    };
    let unknown_device = app
      .post(
        &checks,
        &cookie,
        input("Catalogue (phone)", json!({ "device": "Nokia 3310" })),
      )
      .await;
    assert!(unknown_device.status.is_client_error(), "{}", unknown_device.body);
    assert_eq!(
      unknown_device.body["error"]["field"], "config.device",
      "{}",
      unknown_device.body
    );

    let lenient_config = json!({
      "device": "Pixel 7", "maxViolations": { "critical": 1 }, "ignoreRules": ["button-name"],
      "pageQuality": { "seo": 0 }
    });
    let lenient = app
      .post(&checks, &cookie, input("Catalogue", lenient_config.clone()))
      .await;
    assert_eq!(lenient.status, StatusCode::CREATED, "{}", lenient.body);
    let strict = app
      .post(
        &checks,
        &cookie,
        input("Catalogue (strict)", json!({ "pageQuality": { "seo": 100 } })),
      )
      .await;
    assert_eq!(strict.status, StatusCode::CREATED, "{}", strict.body);

    let runs_of = |id: String, count: usize| {
      let url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
      let (app, cookie) = (&app, &cookie);
      async move {
        eventually("an accessibility run", || async {
          let items = app.get(&url, cookie).await.body["items"].as_array().cloned()?;
          (items.len() >= count).then(|| items[0].clone())
        })
        .await
      }
    };
    let run_detail = |run: &Value| {
      let url = format!("/api/v1/orgs/{org}/projects/web/runs/{}", run["id"].as_str().unwrap());
      let (app, cookie) = (&app, &cookie);
      async move { app.get(&url, cookie).await.body }
    };

    let lenient_id = lenient.body["id"].as_str().unwrap().to_owned();
    let passed = runs_of(lenient_id.clone(), 1).await;
    assert_eq!(passed["status"], "passed", "{passed}");
    let run = run_detail(&passed).await;
    let audit = &run["detail"]["accessibility"];
    assert!(audit["engine"].as_str().unwrap().starts_with("axe-core/"), "{audit}");
    assert_eq!(audit["counts"]["critical"], 1, "{audit}");
    assert_eq!(audit["ignored"], json!(["button-name"]), "{audit}");
    let violations = audit["violations"].as_array().unwrap();
    assert_eq!(violations.len(), 1, "{audit}");
    let image = &violations[0];
    assert_eq!(image["id"], "image-alt");
    assert_eq!(image["impact"], "critical");
    assert!(image["helpUrl"].as_str().unwrap().starts_with("https://"), "{image}");
    assert_eq!(image["nodes"][0]["target"], json!(["img"]), "{image}");
    assert!(
      image["nodes"][0]["html"].as_str().unwrap().starts_with("<img"),
      "{image}"
    );
    let quality = &audit["pageQuality"];
    assert!(quality["seo"].as_u64().unwrap() < 100, "no meta description: {quality}");
    assert!(
      quality["audits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"] == "meta-description" && a["passed"] == false),
      "{quality}"
    );
    assert_eq!(run["provenance"]["browserName"], "chromium", "{}", run["provenance"]);

    let failed = runs_of(strict.body["id"].as_str().unwrap().to_owned(), 1).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    let error = failed["error"].as_str().unwrap();
    assert!(
      error.starts_with("2 critical violations, over the limit of 0"),
      "{error}"
    );
    assert!(error.contains("SEO score"), "{error}");
    let run = run_detail(&failed).await;
    let impacts: Vec<&str> = run["detail"]["accessibility"]["violations"]
      .as_array()
      .unwrap()
      .iter()
      .map(|v| v["impact"].as_str().unwrap())
      .collect();
    assert_eq!(impacts, ["critical", "critical"], "{}", run["detail"]);
    let kept: Vec<&str> = run["artifacts"]
      .as_array()
      .unwrap()
      .iter()
      .map(|a| a["name"].as_str().unwrap())
      .collect();
    assert!(
      kept == ["trace.zip"] || kept == ["screenshot.jpeg"],
      "a failure keeps its evidence: {kept:?}"
    );

    // Stop ignoring the nameless button: the next run fails and names it as
    // new since the last pass.
    let mut stricter = lenient_config;
    stricter["ignoreRules"] = json!([]);
    let updated = app
      .request(
        Method::PUT,
        &format!("{checks}/{lenient_id}"),
        Some(&cookie),
        Some(input("Catalogue", stricter)),
      )
      .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
    let queued = app
      .post(&format!("{checks}/{lenient_id}/run"), &cookie, json!({}))
      .await;
    assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
    let regressed = runs_of(lenient_id.clone(), 2).await;
    assert_eq!(regressed["status"], "failed", "{regressed}");
    assert_eq!(regressed["error"], "2 critical violations, over the limit of 1");
    let context = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/runs/{}/context",
          regressed["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert_eq!(context.status, StatusCode::OK, "{}", context.body);
    assert_eq!(context.body["lastPass"]["id"], passed["id"]);
    let changes = &context.body["diff"]["accessibility"];
    assert_eq!(changes["newRules"], json!(["button-name"]), "{changes}");
    assert_eq!(changes["fixedRules"], json!([]), "{changes}");

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A stand-in for GitHub: hands out a token and describes one account.
async fn fake_github(verified: bool) -> SocketAddr {
  serve(
    Router::new()
      .route(
        "/github/token",
        post(|| async { Json(json!({ "access_token": "gho_test", "token_type": "bearer" })) }),
      )
      .route(
        "/github/userinfo",
        get(|| async { Json(json!({ "id": 4242, "login": "salama", "name": "Salama" })) }),
      )
      .route(
        "/github/emails",
        get(move || async move {
          Json(json!([
            { "email": "old@example.com", "primary": false, "verified": true },
            { "email": "Salama@Example.com", "primary": true, "verified": verified },
          ]))
        }),
      ),
  )
  .await
}

/// Follows `start`, then plays the provider's redirect back to `callback`.
async fn oauth_round_trip(app: &TestApp, tamper: bool) -> (StatusCode, String, Option<String>) {
  let start = tower::ServiceExt::oneshot(
    app.router.clone(),
    axum::http::Request::get("/api/v1/auth/oauth/github/start?redirect=/acme")
      .body(axum::body::Body::empty())
      .unwrap(),
  )
  .await
  .unwrap();
  assert_eq!(start.status(), StatusCode::SEE_OTHER);
  let location: url::Url = start.headers()["location"].to_str().unwrap().parse().unwrap();
  let pairs: std::collections::HashMap<String, String> = location.query_pairs().into_owned().collect();
  assert_eq!(pairs["code_challenge_method"], "S256");
  let cookie = start.headers()["set-cookie"]
    .to_str()
    .unwrap()
    .split(';')
    .next()
    .unwrap()
    .to_owned();
  let state = if tamper {
    "forged".to_owned()
  } else {
    pairs["state"].clone()
  };
  let callback = tower::ServiceExt::oneshot(
    app.router.clone(),
    axum::http::Request::get(format!("/api/v1/auth/oauth/github/callback?code=abc&state={state}"))
      .header("cookie", cookie)
      .body(axum::body::Body::empty())
      .unwrap(),
  )
  .await
  .unwrap();
  let to = callback.headers()["location"].to_str().unwrap().to_owned();
  let session = callback
    .headers()
    .get_all("set-cookie")
    .iter()
    .filter_map(|v| v.to_str().ok())
    .find(|v| v.starts_with("fc_session=") && !v.starts_with("fc_session=;"))
    .map(|v| v.split(';').next().unwrap().to_owned());
  (callback.status(), to, session)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sign_in_with_github(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let provider = fake_github(true).await;
    let app = TestApp::with(pool, |config| {
      config.github_client_id = Some("client".to_owned());
      config.github_client_secret = Some("secret".to_owned());
      config.oauth_test_base = Some(format!("http://{provider}").parse().unwrap());
    });
    let providers = app.request(Method::GET, "/api/v1/auth/providers", None, None).await;
    assert_eq!(providers.body["items"], json!(["github"]));
    // Someone signed up with the address first and never proved it.
    let (squatter, _) = app.signup("salama@example.com", "Acme").await;

    let (status, to, session) = oauth_round_trip(&app, false).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(to, "http://localhost:3000/acme");
    let session = session.expect("a session cookie");
    let me = app.get("/api/v1/me", &session).await;
    assert_eq!(me.body["user"]["email"], "salama@example.com");
    assert_eq!(me.body["user"]["emailVerified"], true);
    assert_eq!(
      me.body["user"]["hasPassword"], false,
      "GitHub proved the address, so the password whoever signed up first chose is gone"
    );
    assert_eq!(me.body["user"]["providers"], json!(["github"]));
    assert_eq!(
      app.get("/api/v1/me", &squatter).await.status,
      StatusCode::UNAUTHORIZED,
      "and so is their session"
    );
    // A first password comes through the emailed link, not from a session.
    let set = app
      .post(
        "/api/v1/me/password",
        &session,
        json!({ "currentPassword": "", "newPassword": "correct horse battery" }),
      )
      .await;
    assert_eq!(set.status, StatusCode::CONFLICT, "{}", set.body);
    let asked = app
      .request(
        Method::POST,
        "/api/v1/auth/forgot-password",
        None,
        Some(json!({ "email": "salama@example.com" })),
      )
      .await;
    assert_eq!(asked.status, StatusCode::NO_CONTENT);
    sqlx::query(
      "UPDATE email_tokens SET token_hash = sha256(convert_to('fce_test_reset', 'UTF8')) WHERE purpose = 'reset'",
    )
    .execute(&app.state.db)
    .await
    .unwrap();
    let reset = app
      .request(
        Method::POST,
        "/api/v1/auth/reset-password",
        None,
        Some(json!({ "token": "fce_test_reset", "password": "correct horse battery" })),
      )
      .await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT, "{}", reset.body);
    let login = app
      .request(
        Method::POST,
        "/api/v1/auth/login",
        None,
        Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
      )
      .await;
    assert_eq!(login.status, StatusCode::OK);
    let session = login.set_cookie.expect("a session cookie");
    let wrong = app
      .post(
        "/api/v1/me/password",
        &session,
        json!({ "currentPassword": "nope", "newPassword": "another long one" }),
      )
      .await;
    assert_eq!(
      wrong.status,
      StatusCode::FORBIDDEN,
      "once set, changing it needs the current one"
    );

    // The second sign-in finds the linked account rather than making another.
    let (_, _, again) = oauth_round_trip(&app, false).await;
    let me_again = app.get("/api/v1/me", &again.unwrap()).await;
    assert_eq!(me_again.body["user"]["id"], me.body["user"]["id"]);

    let (status, to, session) = oauth_round_trip(&app, true).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(to.starts_with("http://localhost:3000/login?error="), "{to}");
    assert!(session.is_none(), "a forged state signs nobody in");
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn unverified_provider_emails_are_refused(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let provider = fake_github(false).await;
    let app = TestApp::with(pool, |config| {
      config.github_client_id = Some("client".to_owned());
      config.github_client_secret = Some("secret".to_owned());
      config.oauth_test_base = Some(format!("http://{provider}").parse().unwrap());
    });
    let (_, to, session) = oauth_round_trip(&app, false).await;
    assert!(to.contains("verified%20email") || to.contains("verified+email"), "{to}");
    assert!(session.is_none());
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn shutdown_ends_live_event_streams(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = app.state.shutdown.clone();
    let server = tokio::spawn(
      axum::serve(
        listener,
        app.router.clone().into_make_service_with_connect_info::<SocketAddr>(),
      )
      .with_graceful_shutdown(shutdown.clone().cancelled_owned())
      .into_future(),
    );
    let stream = reqwest::Client::new()
      .get(format!("http://{address}/api/v1/orgs/{org}/events"))
      .header("cookie", &cookie)
      .send()
      .await
      .unwrap();
    assert_eq!(stream.status(), StatusCode::OK);
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
      .await
      .expect("the server drains with an event stream open")
      .unwrap()
      .unwrap();
    drop(stream);
  })
  .await;
}

/// An API that hands out a token at `/login` and wants it back at `/me`.
async fn token_api() -> SocketAddr {
  serve(
    Router::new()
      .route(
        "/login",
        post(|| async { axum::Json(json!({ "token": "t0k3n-for-salama" })) }),
      )
      .route(
        "/me",
        get(|headers: HeaderMap| async move {
          if headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer t0k3n-for-salama") {
            (StatusCode::OK, axum::Json(json!({ "name": "Salama" })))
          } else {
            (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "who are you" })))
          }
        }),
      ),
  )
  .await
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn multistep_and_ssl_checks_run_on_a_runner(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let api = token_api().await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
        ferridriver: "ferridriver".into(),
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
    let trial = |body: Value| {
      let (app, cookie, org, location, project) = (&app, &cookie, &org, &location, &project);
      async move {
        let mut body = body;
        body["locationId"] = json!(location);
        body["projectId"] = json!(project);
        let created = app
          .post(&format!("/api/v1/orgs/{org}/projects/web/checks/test"), cookie, body)
          .await;
        assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
        let job = format!(
          "/api/v1/orgs/{org}/projects/web/jobs/{}",
          created.body["id"].as_str().unwrap()
        );
        eventually("the test's result", || async {
          let view = app.get(&job, cookie).await;
          (view.body["status"] == "done").then(|| view.body["result"].clone())
        })
        .await
      }
    };

    let report = trial(json!({ "kind": "multistep", "config": { "steps": [
    { "name": "Sign in", "method": "POST", "url": format!("http://{api}/login"), "body": "{}",
      "extract": [{ "name": "TOKEN", "source": "json_body", "property": "$.token" }] },
    { "name": "Profile", "url": format!("http://{api}/me"),
      "headers": [{ "name": "Authorization", "value": "Bearer {{TOKEN}}" }],
      "assertions": [{ "source": "json_body", "property": "$.name", "comparison": "equals", "target": "Salama" }],
      "extract": [{ "name": "NAME", "source": "json_body", "property": "$.name", "secret": false }] },
    { "name": "Profile again", "url": format!("http://{api}/me"),
      "headers": [{ "name": "Authorization", "value": "Bearer {{TOKEN}}" }],
      "assertions": [{ "source": "json_body", "property": "$.name", "comparison": "equals", "target": "{{NAME}}" }] }
  ] } }))
    .await;
    assert_eq!(report["status"], "passed", "{report}");
    let steps = report["detail"]["apiSteps"].as_array().unwrap();
    assert_eq!(steps[0]["extracted"], json!(["TOKEN"]));
    let body = steps[0]["response"]["bodyPreview"].as_str().unwrap();
    assert!(
      body.contains("<secret>TOKEN</secret>") && !body.contains("t0k3n-for-salama"),
      "the value a step hands on is redacted: {body}"
    );
    // A plain value is shown as taken, wherever it appears, and fills in
    // a later step's assertion.
    let profile = steps[1]["response"]["bodyPreview"].as_str().unwrap();
    assert!(
      profile.contains("Salama") && !profile.contains("<secret>NAME</secret>"),
      "{profile}"
    );
    assert_eq!(steps[2]["assertions"][0]["target"], "Salama", "{report}");

    let failed = trial(json!({ "kind": "multistep", "config": { "steps": [
    { "name": "Profile", "url": format!("http://{api}/me") },
    { "name": "Never runs", "url": format!("http://{api}/me") }
  ] } }))
    .await;
    assert_eq!(failed["status"], "failed");
    assert!(
      failed["error"].as_str().unwrap().starts_with("Step 1, Profile:"),
      "{failed}"
    );
    assert_eq!(
      failed["detail"]["apiSteps"].as_array().unwrap().len(),
      1,
      "it stops at the failure"
    );

    // A plain HTTP port speaks no TLS, so the handshake itself fails.
    let ssl =
      trial(json!({ "kind": "ssl", "config": { "host": "127.0.0.1", "port": api.port(), "serverName": "localhost" } }))
        .await;
    assert_eq!(ssl["status"], "failed", "{ssl}");
    assert!(ssl["error"].as_str().unwrap().contains("TLS handshake failed"), "{ssl}");

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const API_TOKEN: &str = "api-s3cret-token";

/// One environment's variable reaches an HTTP check and a browser script as
/// it is, and shows in their results in clear, while the secrets beside it
/// stay redacted everywhere.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn variables_reach_checks_in_clear_while_secrets_stay_redacted(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html(PAGE) }))
        .route("/api/cart", get(|| async { StatusCode::OK }))
        .route(
          "/echo",
          get(|headers: HeaderMap, uri: axum::http::Uri| async move {
            let auth = headers
              .get("authorization")
              .and_then(|value| value.to_str().ok())
              .unwrap_or_default()
              .to_owned();
            format!("query {} auth {auth}", uri.query().unwrap_or_default())
          }),
        ),
    )
    .await;
    let base_url = format!("http://{site}");

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let base = format!("/api/v1/orgs/{org}/projects/web");
    let create = |path: &str, body: Value| {
      let (app, cookie) = (&app, &cookie);
      let path = format!("{base}/{path}");
      async move {
        let created = app.post(&path, cookie, body).await;
        assert_eq!(created.status, StatusCode::CREATED, "{path}: {}", created.body);
        created.body["id"].as_str().unwrap().to_owned()
      }
    };
    let staging = create("environments", json!({ "name": "staging" })).await;
    create(
      "variables",
      json!({ "kind": "plain", "name": "BASE_URL", "value": base_url, "environmentId": staging }),
    )
    .await;
    create(
      "variables",
      json!({ "kind": "secret", "name": "SIGNUP_EMAIL", "value": SECRET, "environmentId": staging }),
    )
    .await;
    create(
      "variables",
      json!({ "kind": "secret", "name": "API_TOKEN", "value": API_TOKEN }),
    )
    .await;

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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

    let http = create(
      "checks",
      json!({ "environmentId": staging, "name": "Echo", "kind": "http",
              "intervalSeconds": 3600, "locations": [location], "variables": { "TEAM": "checkout" },
              "config": { "url": "{{BASE_URL}}/echo?team={{TEAM}}",
                          "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }],
                          "assertions": [{ "source": "body", "comparison": "contains", "target": "team=checkout" }] } }),
    )
    .await;
    let script = r"import { test, expect } from '@ferridriver/test';
test('signs up', async ({ page }) => {
  await page.goto(process.env.BASE_URL + '/');
  await page.getByLabel('Email').fill(process.env.SIGNUP_EMAIL);
  await page.getByRole('button', { name: 'Sign up' }).click();
  console.log('signed up at ' + process.env.BASE_URL + ' as ' + process.env.SIGNUP_EMAIL);
  await expect(page.locator('#out')).toHaveText('Signed up ' + process.env.SIGNUP_EMAIL);
});
";
    let browser = create(
      "checks",
      json!({ "environmentId": staging, "name": "Signup", "kind": "browser",
              "intervalSeconds": 3600, "locations": [location], "config": { "script": script } }),
    )
    .await;

    let latest = |id: String| {
      let url = format!("{base}/checks/{id}/runs");
      let (app, cookie) = (&app, &cookie);
      async move {
        let run = eventually("a run", || async {
          app.get(&url, cookie).await.body["items"]
            .as_array()
            .and_then(|items| items.first().cloned())
        })
        .await;
        app
          .get(&format!("/api/v1/orgs/{}/projects/web/runs/{}", url.split('/').nth(4).unwrap(), run["id"].as_str().unwrap()), cookie)
          .await
      }
    };

    let echo = latest(http).await;
    assert_eq!(echo.body["status"], "passed", "{}", echo.body);
    let exchange = &echo.body["detail"]["exchange"];
    assert_eq!(
      exchange["request"]["url"],
      format!("{base_url}/echo?team=checkout"),
      "variables show as they are: {exchange}"
    );
    assert!(
      exchange["request"]["headers"]
        .to_string()
        .contains("Bearer <secret>API_TOKEN</secret>"),
      "{exchange}"
    );
    let body = echo.body["detail"]["response"]["bodyPreview"].as_str().unwrap();
    assert_eq!(body, "query team=checkout auth Bearer <secret>API_TOKEN</secret>");
    assert!(!echo.body.to_string().contains(API_TOKEN), "the run leaks the secret: {}", echo.body);

    let signup = latest(browser).await;
    assert_eq!(signup.body["status"], "passed", "{}", signup.body);
    let text = signup.body.to_string();
    assert!(
      text.contains(&format!("signed up at {base_url} as <secret>SIGNUP_EMAIL</secret>")),
      "the variable shows, the secret does not: {}",
      signup.body["detail"]
    );
    assert!(!text.contains(SECRET), "the run leaks the secret");
    let id = signup.body["id"].as_str().unwrap();
    for artifact in signup.body["artifacts"].as_array().unwrap() {
      let name = artifact["name"].as_str().unwrap();
      let (status, _, bytes) = app
        .raw(&format!("{base}/runs/{id}/artifacts/{name}"), &cookie, None)
        .await;
      assert_eq!(status, StatusCode::OK, "{name}");
      assert!(!artifact_text(name, &bytes).contains(SECRET), "{name} leaks the secret");
    }

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A page with everything at fixed places, so a test can click it by
/// coordinates as a person on the canvas would.
const SIGNUP_PAGE: &str = r#"<!doctype html><title>Acme signup</title>
<style>
  body { margin: 0; font: 16px sans-serif; }
  #email { position: absolute; left: 20px; top: 20px; width: 200px; height: 30px; }
  #go { position: absolute; left: 20px; top: 80px; width: 120px; height: 40px; }
  #out { position: absolute; left: 20px; top: 140px; margin: 0; width: 300px; height: 30px; }
</style>
<input id="email" aria-label="Email">
<button id="go" onclick="document.querySelector('#out').textContent = 'Signed up ' + document.querySelector('#email').value">Sign up</button>
<p id="out"></p>"#;

/// The web app's side of a session's live view.
struct Viewer {
  socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  steps: Vec<Value>,
  mode: String,
  frames: usize,
  viewport: Option<(u32, u32)>,
  /// The pixels of the newest frame's JPEG.
  jpeg: Option<(u32, u32)>,
  /// The browser's tabs and the one shown, as last told.
  pages: Value,
  /// The dropdown last offered.
  picker: Value,
  notices: Vec<String>,
  waited: bool,
}

/// A JPEG's width and height, from its start-of-frame segment.
fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
  let mut at = 2;
  while at + 9 < jpeg.len() {
    if jpeg[at] != 0xff {
      return None;
    }
    let marker = jpeg[at + 1];
    let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
    if matches!(marker, 0xc0..=0xc3) {
      let height = u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]);
      let width = u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]);
      return Some((u32::from(width), u32::from(height)));
    }
    at += 2 + length;
  }
  None
}

impl Viewer {
  async fn connect(base: SocketAddr, org: &str, recording: &str, cookie: &str, origin: &str) -> Self {
    Self::open(
      base,
      &format!("/api/v1/orgs/{org}/projects/web/sessions/{recording}/socket"),
      cookie,
      origin,
    )
    .await
  }

  /// The live view at `path`: a recording's, or any session's.
  async fn open(base: SocketAddr, path: &str, cookie: &str, origin: &str) -> Self {
    let client = reqwest::Client::builder().http1_only().build().unwrap();
    let request = client
      .get(format!("http://{base}{path}"))
      .header("cookie", cookie)
      .header("origin", origin);
    Self {
      socket: ferricheck_core::recording::websocket(request).await.unwrap(),
      steps: Vec::new(),
      mode: String::new(),
      frames: 0,
      viewport: None,
      jpeg: None,
      pages: Value::Null,
      picker: Value::Null,
      notices: Vec::new(),
      waited: false,
    }
  }

  /// The id of the tab titled `title`.
  fn tab(&self, title: &str) -> Option<String> {
    self.pages["pages"]
      .as_array()?
      .iter()
      .find(|page| page["title"] == title)
      .and_then(|page| page["id"].as_str())
      .map(str::to_owned)
  }

  /// Whether the live view shows the tab titled `title`.
  fn showing(&self, title: &str) -> bool {
    self.tab(title).is_some_and(|tab| self.pages["watched"] == tab.as_str())
  }

  /// Frames that arrive within `window`, the socket read meanwhile.
  async fn frames_within(&mut self, window: Duration) -> usize {
    use futures::StreamExt as _;
    let before = self.frames;
    let deadline = tokio::time::Instant::now() + window;
    while let Ok(Some(Ok(message))) = tokio::time::timeout_at(deadline, self.socket.next()).await {
      if let tokio_tungstenite::tungstenite::Message::Binary(frame) = message {
        let (_, jpeg) = ferricheck_core::recording::decode_frame(&frame).unwrap();
        self.jpeg = jpeg_size(jpeg);
        self.frames += 1;
      }
    }
    self.frames - before
  }

  async fn send(&mut self, command: Value) {
    use futures::SinkExt as _;
    self
      .socket
      .send(tokio_tungstenite::tungstenite::Message::Text(
        command.to_string().into(),
      ))
      .await
      .unwrap();
  }

  async fn click(&mut self, x: f64, y: f64) {
    self.send(json!({ "type": "mouse_move", "x": x, "y": y })).await;
    self
      .send(json!({ "type": "mouse_down", "x": x, "y": y, "button": "left", "clickCount": 1 }))
      .await;
    self
      .send(json!({ "type": "mouse_up", "x": x, "y": y, "button": "left", "clickCount": 1 }))
      .await;
  }

  fn codes(&self) -> Vec<&str> {
    self.steps.iter().filter_map(|step| step["code"].as_str()).collect()
  }

  /// Reads the socket until `done` holds.
  async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
    use futures::StreamExt as _;
    use tokio_tungstenite::tungstenite::Message;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !done(self) {
      let message = tokio::time::timeout_at(deadline, self.socket.next())
        .await
        .unwrap_or_else(|_| {
          panic!(
            "timed out waiting for {what}; steps {:?}, {} frames ({:?} the newest), notices {:?}, pages {}",
            self.codes(),
            self.frames,
            self.jpeg,
            self.notices,
            self.pages
          )
        });
      match message {
        Some(Ok(Message::Binary(frame))) => {
          let (viewport, jpeg) = ferricheck_core::recording::decode_frame(&frame).unwrap();
          assert_eq!(&jpeg[..2], b"\xff\xd8", "a frame is a JPEG");
          self.frames += 1;
          self.viewport = Some((viewport.width, viewport.height));
          self.jpeg = jpeg_size(jpeg);
        },
        Some(Ok(Message::Text(text))) => {
          let update: Value = serde_json::from_str(&text).unwrap();
          match update["type"].as_str().unwrap() {
            "waiting" => self.waited = true,
            "steps" => {
              self.steps = update["steps"].as_array().unwrap().clone();
              self.mode = update["mode"].as_str().unwrap().to_owned();
            },
            "recorded" => {
              let rewritten = update["replacesIndex"]
                .as_u64()
                .and_then(|index| self.steps.get_mut(usize::try_from(index).ok()?));
              // The recorder rewrote an earlier step, as a value made a secret.
              if let Some(earlier) = rewritten {
                *earlier = update["step"].clone();
              } else {
                if update["replacesPrevious"] == true {
                  self.steps.pop();
                }
                self.steps.push(update["step"].clone());
              }
            },
            "mode" => self.mode = update["mode"].as_str().unwrap().to_owned(),
            "pages" => self.pages = update,
            "picker" => self.picker = update,
            "notice" => self.notices.push(update["message"].as_str().unwrap().to_owned()),
            other => panic!("unexpected update {other}: {update}"),
          }
        },
        Some(Ok(Message::Close(frame))) => panic!("the socket closed while waiting for {what}: {frame:?}"),
        Some(Ok(_)) => {},
        Some(Err(error)) => panic!("the socket failed while waiting for {what}: {error}"),
        None => panic!("the socket ended while waiting for {what}"),
      }
    }
  }
}

async fn listen() -> (tokio::net::TcpListener, SocketAddr) {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  (listener, address)
}

fn serve_on(listener: tokio::net::TcpListener, router: Router) {
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
}

/// Two replicas share the database. The runner connects to one; the
/// person's socket lands on the other, which relays it through the first's
/// internal address, as a load balancer would split them.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recordings_relay_a_browser_across_replicas_and_become_checks(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(SIGNUP_PAGE) }))).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{first}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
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

    let created = other
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions"),
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": true,
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    assert_eq!(created.body["status"], "queued");

    // A cross-site page riding the cookie gets no socket.
    let refused = reqwest::Client::new()
      .get(format!(
        "http://{second}/api/v1/orgs/{org}/projects/web/sessions/{id}/socket"
      ))
      .header("cookie", &cookie)
      .header("origin", "https://evil.example")
      .header("connection", "Upgrade")
      .header("upgrade", "websocket")
      .header("sec-websocket-version", "13")
      .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
      .send()
      .await
      .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::FORBIDDEN);

    let mut viewer = Viewer::connect(second, &org, &id, &cookie, common::ORIGIN).await;
    viewer
      .until("the page and its first frame", |viewer| {
        viewer.frames > 0 && viewer.codes().iter().any(|code| code.contains("page.goto"))
      })
      .await;
    assert_eq!(viewer.viewport, Some((800, 600)), "frames depict the chosen viewport");
    let first_frames = viewer.frames;
    let row = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/sessions/{id}"), &cookie)
      .await;
    assert_eq!(row.body["status"], "live", "{}", row.body);
    let relayed_by: (Option<uuid::Uuid>,) =
      sqlx::query_as("SELECT relay_replica FROM browser_sessions WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
      relayed_by.0,
      Some(app.state.relay.replica),
      "the runner's replica holds the session; the viewer reached the other"
    );

    // Input counts once the person holds control, taken on the other
    // replica too.
    let taken = other
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/control"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Type an address, sign up, and assert on what the page then says. The
    // recorder writes a field's fill when the field is left.
    viewer.click(100.0, 35.0).await;
    viewer
      .send(json!({ "type": "insert_text", "text": "salama@example.com" }))
      .await;
    viewer.click(80.0, 100.0).await;
    viewer
      .until("the address and the click to be recorded", |viewer| {
        let codes = viewer.codes();
        codes.iter().any(|code| code.contains("fill('salama@example.com')"))
          && codes
            .iter()
            .any(|code| code.contains("getByRole('button', { name: 'Sign up' })") && code.contains("click()"))
      })
      .await;
    // The view is of the page being recorded: typing into it repaints it, so
    // frames keep coming. A view of some other, blank page stops at one.
    viewer
      .until("frames of the recorded page as it changes", |viewer| {
        viewer.frames > first_frames
      })
      .await;
    viewer.send(json!({ "type": "mode", "mode": "assertingText" })).await;
    viewer
      .until("the text mode", |viewer| viewer.mode == "assertingText")
      .await;
    viewer.click(60.0, 155.0).await;
    viewer
      .until("the text assertion", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("Text(") && code.contains("Signed up salama@example.com"))
      })
      .await;
    viewer.send(json!({ "type": "assert", "kind": "title" })).await;
    viewer
      .until("the title assertion", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("toHaveTitle('Acme signup')"))
      })
      .await;
    // A kind of message the server does not know is dropped quietly; one it
    // knows, malformed, is refused with why.
    viewer.send(json!({ "type": "run", "code": "1" })).await;
    viewer.send(json!({ "type": "insert_text" })).await;
    viewer
      .until("the refusal of a malformed message", |viewer| {
        !viewer.notices.is_empty()
      })
      .await;
    assert_eq!(viewer.notices.len(), 1, "{:?}", viewer.notices);
    assert!(
      viewer.notices[0].contains("could not read the message"),
      "{:?}",
      viewer.notices
    );

    // Stop on the other replica: the request reaches the runner through
    // the replica holding its socket, and the spec comes back.
    let stopped = other
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/end"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(stopped.status, StatusCode::OK, "{}", stopped.body);
    let finished = eventually("the spec", || async {
      let row = app
        .get(&format!("/api/v1/orgs/{org}/projects/web/sessions/{id}"), &cookie)
        .await;
      (row.body["status"] == "ended").then_some(row.body)
    })
    .await;
    assert_eq!(finished["endedReason"], "stopped", "{finished}");
    let spec = finished["recording"]["spec"].as_str().unwrap();
    // A recording is the steps alone, the style a new check starts in.
    assert_eq!(finished["recording"]["style"], "script", "{finished}");
    assert!(
      spec.starts_with(&format!("await page.goto('http://{site}/');\n")) && !spec.contains("import "),
      "{spec}"
    );
    for line in [
      &format!("page.goto('http://{site}/')"),
      "fill('salama@example.com')",
      "getByRole('button', { name: 'Sign up' })",
      "toHaveTitle('Acme signup')",
    ] {
      assert!(spec.contains(line), "{line} missing from the spec:\n{spec}");
    }
    assert!(
      finished["recording"]["actions"].as_array().unwrap().len() >= 4,
      "{finished}"
    );
    // The recorder's page was open before the replay started, and its
    // requests are logged once each.
    let network = eventually("the replay's network", || async {
      let replayed = app
        .get(
          &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/network"),
          &cookie,
        )
        .await;
      (replayed.status == StatusCode::OK).then_some(replayed.body)
    })
    .await;
    let start = format!("http://{site}/");
    let loads: Vec<&Value> = network["entries"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|entry| entry["url"] == start.as_str())
      .collect();
    assert_eq!(loads.len(), 1, "{network}");
    assert_eq!(loads[0]["status"], 200, "{network}");

    // The spec passes as a browser check.
    let trial = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
        &cookie,
        json!({ "locationId": location, "kind": "browser",
                "config": { "script": spec, "style": finished["recording"]["style"],
                            "context": { "viewport": { "width": 800, "height": 600 } } } }),
      )
      .await;
    assert_eq!(trial.status, StatusCode::ACCEPTED, "{}", trial.body);
    let job = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/jobs/{}?waitSeconds=60",
          trial.body["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert_eq!(job.body["status"], "done", "{}", job.body);
    assert_eq!(job.body["result"]["status"], "passed", "{}", job.body);

    let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
    let actions: Vec<&str> = audit.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|entry| entry["action"].as_str())
      .collect();
    for action in ["recording.created", "recording.stopped"] {
      assert!(actions.contains(&action), "{action} not audited: {actions:?}");
    }

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A page that never stops painting, with a button that says it was pressed.
const ANIMATED_PAGE: &str = r#"<!doctype html>
<style>
  body { margin: 0; font: 16px sans-serif; }
  #spin { position: absolute; left: 300px; top: 100px; width: 300px; height: 300px;
          background: conic-gradient(red, yellow, lime, aqua, blue, magenta, red); animation: spin 1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  #go { position: absolute; left: 20px; top: 20px; width: 120px; height: 40px; }
</style>
<div id="spin"></div>
<button id="go" onclick="this.textContent = 'Pressed'">Press</button>"#;

/// A viewer whose frames back up, its link too slow to take them, still gets
/// its input through: what it sends is read while frames wait to go out.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_viewer_s_input_reaches_the_page_while_its_frames_back_up(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool.clone(), |_| {});
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(ANIMATED_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions"),
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": true,
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();

    let mut stalled = Viewer::connect(plane, &org, &id, &cookie, common::ORIGIN).await;
    stalled
      .until("the page and its frames", |viewer| {
        viewer.frames > 0 && viewer.codes().iter().any(|code| code.contains("page.goto"))
      })
      .await;
    let taken = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/control"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    // The stalled viewer reads nothing from here on, so the frames the page
    // keeps painting fill what the connection can hold.
    tokio::time::sleep(Duration::from_secs(3)).await;
    stalled.click(80.0, 40.0).await;

    let mut watching = Viewer::connect(plane, &org, &id, &cookie, common::ORIGIN).await;
    watching
      .until("the click from the stalled viewer to be recorded", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("getByRole('button', { name: 'Press' })") && code.contains("click()"))
      })
      .await;
    drop(stalled);
    let ended = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/end"),
        &cookie,
        json!({ "discard": true }),
      )
      .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Frames are sent at the largest size any viewer shows, wherever the
/// viewer connected, follow a viewer that resizes, and stop while nobody
/// watches; the page's coordinates stay the viewport's throughout.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn live_view_frames_fit_the_largest_viewer(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(ANIMATED_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(first, runner_key, &shutdown);
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions"),
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"),
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let socket = |view: &str| format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/socket?view={view}");

    // Through the replica that does not hold the session.
    let mut small = Viewer::open(second, &socket("400x300"), &cookie, common::ORIGIN).await;
    small
      .until("a frame no larger than the viewer shows", |viewer| {
        viewer.jpeg.is_some_and(|(width, height)| width <= 400 && height <= 300)
      })
      .await;
    assert_eq!(small.viewport, Some((800, 600)), "input stays in the page's pixels");
    let hidden = Viewer::open(first, &socket("0x0"), &cookie, common::ORIGIN).await;

    small.send(json!({ "type": "view", "width": 640, "height": 480 })).await;
    small
      .until("frames at the viewer's new size", |viewer| {
        viewer
          .jpeg
          .is_some_and(|(width, height)| width > 400 && width <= 640 && height <= 480)
      })
      .await;

    // Only a viewer that shows no frames is left: the page keeps painting,
    // and none of it goes up.
    drop(small);
    let mut hidden = hidden;
    hidden.frames_within(Duration::from_secs(2)).await;
    assert_eq!(
      hidden.frames_within(Duration::from_secs(3)).await,
      0,
      "frames went up while nobody watched"
    );

    hidden
      .send(json!({ "type": "view", "width": 1600, "height": 1200 }))
      .await;
    hidden
      .until("a frame at the page's own size once someone watches", |viewer| {
        viewer.jpeg == Some((800, 600))
      })
      .await;

    let ended = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/end"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const DROPDOWN_PAGE: &str = r#"<!doctype html><title>Size Small</title>
<select id="size" style="position: absolute; left: 20px; top: 20px; width: 200px; height: 30px"
        onchange="document.title = 'Size ' + this.value">
  <option>Small</option><option>Medium</option><option disabled>Huge</option><option>Large</option>
</select>"#;

/// A press on a dropdown offers its options to the person in control, since
/// the browser draws its list where no screencast sees it, and the option
/// they choose is chosen on the page as choosing it there would.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_dropdown_s_options_are_offered_in_the_live_view(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(DROPDOWN_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"),
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer
      .until("the page", |viewer| viewer.tab("Size Small").is_some())
      .await;
    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);

    viewer.click(60.0, 35.0).await;
    viewer
      .until("the dropdown's options", |viewer| viewer.picker["options"].is_array())
      .await;
    let labels: Vec<&str> = viewer.picker["options"]
      .as_array()
      .unwrap()
      .iter()
      .map(|option| option["label"].as_str().unwrap())
      .collect();
    assert_eq!(labels, ["Small", "Medium", "Huge", "Large"]);
    assert_eq!(viewer.picker["options"][0]["selected"], true);
    assert_eq!(viewer.picker["options"][2]["disabled"], true);
    assert_eq!(viewer.picker["x"], 20.0, "{}", viewer.picker);
    assert_eq!(viewer.picker["width"], 200.0, "{}", viewer.picker);

    viewer.send(json!({ "type": "pick", "index": 3 })).await;
    viewer
      .until("the option chosen on the page", |viewer| {
        viewer.tab("Size Large").is_some()
      })
      .await;

    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A dropdown in a frame, which tells the page above what was chosen.
fn framed_dropdown(name: &str) -> String {
  format!(
    r#"<!doctype html><body style="margin: 0">
<select style="position: absolute; left: 10px; top: 10px; width: 150px; height: 30px"
        onchange="parent.postMessage('{name} ' + this.value, '*')">
  <option>Small</option><option>Medium</option><option>Large</option>
</select>"#
  )
}

/// A page holding a dropdown in a frame of its own origin and in one of
/// another site's, which a browser with site isolation runs in a process
/// of its own.
fn framed_page(other: SocketAddr) -> String {
  format!(
    r#"<!doctype html><title>framed</title><body style="margin: 0">
<iframe src="/same" style="position: absolute; left: 20px; top: 100px; width: 300px; height: 80px; border: 5px solid"></iframe>
<iframe src="http://localhost:{}/cross" style="position: absolute; left: 20px; top: 220px; width: 300px; height: 80px; border: 0"></iframe>
<script>addEventListener('message', (event) => {{ document.title = event.data; }})</script>"#,
    other.port()
  )
}

/// The frames of [`framed_page`] and where each shows its dropdown on the
/// page: 35 by 115 (inside a 5 pixel border) and 30 by 230.
const FRAMES: [(&str, f64, f64); 2] = [("same", 35.0, 115.0), ("cross", 30.0, 230.0)];

/// Presses the dropdown in the frame `name` of [`framed_page`] in the live
/// view until its options are offered where the page shows it, then
/// chooses the last, which the frame tells the page.
async fn picks_in_frame(viewer: &mut Viewer, (name, x, y): (&str, f64, f64), case: &str) {
  viewer.picker = Value::Null;
  // The frame's document may still be loading when the page is.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
  loop {
    viewer.click(x + 20.0, y + 15.0).await;
    let offered = tokio::time::timeout(
      Duration::from_secs(2),
      viewer.until("the dropdown's options", |viewer| viewer.picker["options"].is_array()),
    )
    .await;
    if offered.is_ok() {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the {name} frame's dropdown was not offered ({case})"
    );
  }
  let labels: Vec<&str> = viewer.picker["options"]
    .as_array()
    .unwrap()
    .iter()
    .map(|option| option["label"].as_str().unwrap())
    .collect();
  assert_eq!(labels, ["Small", "Medium", "Large"], "{name}");
  assert_eq!(
    (viewer.picker["x"].as_f64(), viewer.picker["y"].as_f64()),
    (Some(x), Some(y)),
    "the {name} frame's dropdown, where the page shows it: {}",
    viewer.picker
  );
  assert_eq!(viewer.picker["width"], 150.0, "{}", viewer.picker);
  viewer.send(json!({ "type": "pick", "index": 2 })).await;
  let chosen = format!("{name} Large");
  viewer
    .until("the option chosen in the frame", |viewer| viewer.tab(&chosen).is_some())
    .await;
}

/// A dropdown inside a frame is offered as one on the page is, where the
/// frame shows it, and choosing an option chooses it in the frame: in a
/// live view and in a recording, whose steps select it in the frame.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_dropdown_in_a_frame_is_offered_in_the_live_view(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let other = serve(Router::new().route(
      "/cross",
      get(|| async { axum::response::Html(framed_dropdown("cross")) }),
    ))
    .await;
    let page = framed_page(other);
    let site = serve(
      Router::new()
        .route("/", get(move || async move { axum::response::Html(page) }))
        .route("/same", get(|| async { axum::response::Html(framed_dropdown("same")) })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    for recorder in [false, true] {
      let created = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": recorder,
                  "viewport": { "width": 800, "height": 600 } }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      let id = created.body["id"].as_str().unwrap().to_owned();
      let mut viewer = Viewer::open(
        plane,
        &format!("{sessions}/{id}/socket?view=800x600"),
        &cookie,
        common::ORIGIN,
      )
      .await;
      viewer.until("the page", |viewer| viewer.tab("framed").is_some()).await;
      let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
      assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
      for frame in FRAMES {
        picks_in_frame(&mut viewer, frame, &format!("recorder {recorder}")).await;
      }
      if recorder {
        viewer
          .until("both choices recorded in their frames", |viewer| {
            viewer
              .codes()
              .iter()
              .filter(|code| code.contains("contentFrame()") && code.contains("selectOption('Large')"))
              .count()
              == 2
          })
          .await;
      }
      let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
      assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    }
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A runner whose session browsers isolate sites, as desktop Chrome does,
/// runs the cross-site frame in a process of its own, a target of its own
/// apart from the page's; its dropdown is still offered where the page
/// shows it and chosen in the frame, in a live view and in a recording.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_dropdown_in_a_frame_of_another_process_is_offered_in_the_live_view(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let other = serve(Router::new().route(
      "/cross",
      get(|| async { axum::response::Html(framed_dropdown("cross")) }),
    ))
    .await;
    let page = framed_page(other);
    let site = serve(
      Router::new()
        .route("/", get(move || async move { axum::response::Html(page) }))
        .route("/same", get(|| async { axum::response::Html(framed_dropdown("same")) })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner_with(
      plane,
      runner_key,
      &shutdown,
      ferricheck_runner::session::SessionConfig {
        browser_args: vec!["--site-per-process".into()],
      },
    );
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let (id, cdp) = live_cdp(
      &app,
      plane,
      &org,
      &cookie,
      json!({ "locationId": location, "kind": "cdp", "url": format!("http://{site}/"),
              "viewport": { "width": 800, "height": 600 } }),
    )
    .await;

    let mut client = cdp_client(&cdp).await;
    // The frame becomes a target of its own once it starts loading.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut asked = 0;
    let frames = loop {
      asked += 1;
      let targets = cdp_call(&mut client, asked, "Target.getTargets").await;
      let frames: Vec<Value> = targets["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|target| target["type"] == "iframe")
        .cloned()
        .collect();
      if !frames.is_empty() {
        break frames;
      }
      assert!(
        tokio::time::Instant::now() < deadline,
        "no frame runs apart from the page: {targets}"
      );
      tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let urls: Vec<&str> = frames.iter().map(|frame| frame["url"].as_str().unwrap()).collect();
    assert_eq!(
      urls,
      [format!("http://localhost:{}/cross", other.port())],
      "only the other site's frame runs apart from the page"
    );

    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer.until("the page", |viewer| viewer.tab("framed").is_some()).await;
    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    for frame in FRAMES {
      picks_in_frame(&mut viewer, frame, "site isolation").await;
    }
    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);

    // A recording on the same runner records each choice in its frame.
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": true,
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer.until("the page", |viewer| viewer.tab("framed").is_some()).await;
    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    for frame in FRAMES {
      picks_in_frame(&mut viewer, frame, "recording with site isolation").await;
    }
    viewer
      .until("both choices recorded in their frames", |viewer| {
        viewer
          .codes()
          .iter()
          .filter(|code| code.contains("contentFrame()") && code.contains("selectOption('Large')"))
          .count()
          == 2
      })
      .await;
    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const PHONE_PAGE: &str = r#"<!doctype html><meta name="viewport" content="width=device-width">
<title>loading</title><button id="tap" style="position: absolute; left: 20px; top: 20px; width: 200px; height: 60px">Tap</button>
<script>
  document.title = [devicePixelRatio, matchMedia('(pointer: coarse)').matches, navigator.maxTouchPoints, innerWidth, innerHeight].join(' ');
  document.getElementById('tap').addEventListener('touchstart', () => { document.title = 'touched'; });
</script>"#;

/// A session on a phone is a phone: its pages lay out at the phone's size
/// and pixel ratio with a touch screen, frames show the phone's screen at
/// its device pixels, and the person's press reaches the page as a touch.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_phone_session_is_a_phone(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(PHONE_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "device": "iPhone 15" }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=4000x4000"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer
      .until("the phone's page", |viewer| {
        viewer.pages["pages"].as_array().is_some_and(|pages| {
          pages
            .iter()
            .any(|page| page["title"] != "loading" && page["title"] != "")
        })
      })
      .await;
    let title = viewer.pages["pages"]
      .as_array()
      .unwrap()
      .iter()
      .find_map(|page| page["title"].as_str().filter(|title| title.contains(' ')))
      .unwrap()
      .to_owned();
    assert_eq!(
      title, "3 true 5 393 659",
      "pixel ratio, coarse pointer, touch points, width, height"
    );
    // Frames carry the phone's device pixels, three to each CSS pixel, so
    // the screen is as sharp on a viewer's HiDPI display as on the phone.
    viewer
      .until("frames of the phone's screen in device pixels", |viewer| {
        viewer.jpeg == Some((1179, 1977))
      })
      .await;
    assert_eq!(viewer.viewport, Some((393, 659)), "input is in the page's CSS pixels");

    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    viewer.click(60.0, 40.0).await;
    viewer
      .until("the press as a touch", |viewer| viewer.tab("touched").is_some())
      .await;

    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const SIGN_IN_PAGE: &str = r#"<!doctype html><title>Sign in</title>
<label style="position: absolute; left: 20px; top: 20px">Password
  <input type="password" name="password" style="width: 200px; height: 30px"></label>
<label style="position: absolute; left: 20px; top: 80px">Email
  <input name="email" style="width: 200px; height: 30px"></label>
<button style="position: absolute; left: 20px; top: 140px; width: 120px; height: 30px" onclick="signIn()">Sign in</button>
<script>
function signIn() {
  const password = document.querySelector('[name=password]').value;
  console.log('signing in with ' + password);
  fetch('/session?password=' + encodeURIComponent(password));
  document.title = 'Signed in';
}
</script>"#;

/// A password typed while recording never reaches the steps, the spec, a
/// viewer or the replay: the steps read it from `process.env`, the replay
/// redacts it, and the recording keeps it sealed. A value typed into a
/// field the recorder took for plain text is made a secret while recording,
/// and leaves its step.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_password_typed_while_recording_stays_out_of_everything(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html(SIGN_IN_PAGE) }))
        .route("/session", get(|| async { "ok" })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": true,
                "viewport": { "width": 800, "height": 600 } }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer
      .until("the page", |viewer| {
        viewer.codes().iter().any(|code| code.contains("page.goto"))
      })
      .await;
    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    tokio::time::sleep(Duration::from_millis(500)).await;

    viewer.click(150.0, 42.0).await;
    viewer
      .send(json!({ "type": "insert_text", "text": "hunter2-typed-e2e" }))
      .await;
    viewer.click(150.0, 102.0).await;
    viewer
      .send(json!({ "type": "insert_text", "text": "salama@example.com" }))
      .await;
    viewer.click(80.0, 155.0).await;
    viewer
      .until("the password read from process.env and the address typed", |viewer| {
        let codes = viewer.codes();
        codes.iter().any(|code| code.contains("fill(process.env.PASSWORD)"))
          && codes.iter().any(|code| code.contains("fill('salama@example.com')"))
      })
      .await;
    let seen = serde_json::to_string(&viewer.steps).unwrap();
    assert!(!seen.contains("hunter2"), "a viewer never sees the password: {seen}");

    // The address the recorder took for plain text is made a secret too.
    let typed = viewer
      .steps
      .iter()
      .position(|step| {
        step["code"]
          .as_str()
          .is_some_and(|code| code.contains("fill('salama@example.com')"))
      })
      .unwrap();
    viewer
      .send(json!({ "type": "treat_as_secret", "step": typed, "name": "EMAIL" }))
      .await;
    viewer
      .until("the address read from process.env", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("fill(process.env.EMAIL)"))
      })
      .await;
    let seen = serde_json::to_string(&viewer.steps).unwrap();
    assert!(!seen.contains("salama@example.com"), "{seen}");

    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    let recording = eventually("the recording's spec", || async {
      let shown = app.get(&format!("{sessions}/{id}"), &cookie).await;
      (shown.body["status"] == "ended").then_some(shown.body)
    })
    .await;
    let spec = recording["recording"]["spec"].as_str().unwrap();
    assert!(
      spec.contains("process.env.PASSWORD") && spec.contains("process.env.EMAIL"),
      "{spec}"
    );
    let names: Vec<&str> = recording["recording"]["secrets"]
      .as_array()
      .unwrap()
      .iter()
      .map(|secret| secret["name"].as_str().unwrap())
      .collect();
    assert_eq!(
      names,
      ["EMAIL", "PASSWORD"],
      "kept as the finish reported them, by name"
    );
    assert_eq!(recording["recording"]["secrets"][1]["field"], "Password");
    let network = app.get(&format!("{sessions}/{id}/network"), &cookie).await;
    let console = app.get(&format!("{sessions}/{id}/console"), &cookie).await;
    for (what, kept) in [
      ("recording", &recording),
      ("network", &network.body),
      ("console", &console.body),
    ] {
      let text = kept.to_string();
      assert!(!text.contains("hunter2"), "the {what} holds the password: {text}");
    }
    assert!(
      network.body.to_string().contains("<secret>PASSWORD</secret>"),
      "{}",
      network.body
    );
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const SHORTCUT_PAGE: &str = r#"<!doctype html><title>start</title>
<input id="field" value="hello" autofocus style="position: absolute; left: 20px; top: 20px; width: 300px; height: 30px"
       oninput="document.title = 'value ' + this.value">"#;

/// A shortcut held in the live view is held on the page: the person's
/// select-all with the shortcut modifier selects the field's text, the
/// next key replaces it, and Shift held reaches the next key. In a plain
/// live view and in a recording alike.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn shortcuts_in_the_live_view_reach_the_page(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(SHORTCUT_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    for recorder in [false, true] {
      let created = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": recorder,
                  "viewport": { "width": 800, "height": 600 } }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      let id = created.body["id"].as_str().unwrap().to_owned();
      let mut viewer = Viewer::open(
        plane,
        &format!("{sessions}/{id}/socket?view=800x600"),
        &cookie,
        common::ORIGIN,
      )
      .await;
      viewer.until("the page", |viewer| viewer.tab("start").is_some()).await;
      let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
      assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
      viewer.click(100.0, 35.0).await;
      for (kind, key) in [
        ("key_down", "ControlOrMeta"),
        ("key_down", "a"),
        ("key_up", "a"),
        ("key_up", "ControlOrMeta"),
        ("key_down", "Shift"),
        ("key_down", "KeyB"),
        ("key_up", "KeyB"),
        ("key_up", "Shift"),
      ] {
        viewer.send(json!({ "type": kind, "key": key })).await;
      }
      viewer
        .until(
          &format!("the field replaced with a shifted key (recorder {recorder})"),
          |viewer| viewer.tab("value B").is_some(),
        )
        .await;
      let ended = app
        .post(&format!("{sessions}/{id}/end"), &cookie, json!({ "discard": recorder }))
        .await;
      assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    }
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const SHOP_PAGE: &str = r#"<!doctype html><title>Shop</title>
<a href="/help" target="_blank" style="position: absolute; left: 20px; top: 20px; width: 120px; height: 30px; display: block">Help</a>
<button style="position: absolute; left: 20px; top: 80px; width: 120px; height: 30px">Here</button>"#;
const HELP_PAGE: &str = r#"<!doctype html><title>Help</title>
<button style="position: absolute; left: 20px; top: 20px; width: 120px; height: 30px">Helpful</button>"#;

/// A recording follows the tab the person opens and records what they do
/// in the tab the live view shows, the opener again once they switch back.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_recording_follows_its_tabs(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html(SHOP_PAGE) }))
        .route("/help", get(|| async { axum::response::Html(HELP_PAGE) }))
        .route("/phone", get(|| async { axum::response::Html(PHONE_PAGE) })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let record = |body: Value| app.post(&sessions, &cookie, body);

    let created = record(
      json!({ "locationId": location, "url": format!("http://{site}/"), "recorder": true,
                                 "viewport": { "width": 800, "height": 600 } }),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer.until("the shop", |viewer| viewer.showing("Shop")).await;
    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    viewer.click(60.0, 35.0).await;
    viewer
      .until("the tab the link opened", |viewer| viewer.showing("Help"))
      .await;
    viewer.click(60.0, 35.0).await;
    viewer
      .until("the click in the new tab, on the new tab", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("page1.getByRole('button', { name: 'Helpful' })"))
      })
      .await;
    let shop = viewer.tab("Shop").unwrap();
    viewer.send(json!({ "type": "select_page", "page": shop })).await;
    viewer.until("the shop again", |viewer| viewer.showing("Shop")).await;
    viewer.click(60.0, 95.0).await;
    viewer
      .until("the click in the shop, on the shop", |viewer| {
        viewer
          .codes()
          .iter()
          .any(|code| code.contains("await page.getByRole('button', { name: 'Here' })"))
      })
      .await;
    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    let finished = eventually("the spec", || async {
      let row = app.get(&format!("{sessions}/{id}"), &cookie).await.body;
      row["recording"]["spec"].is_string().then_some(row)
    })
    .await;
    let spec = finished["recording"]["spec"].as_str().unwrap();
    let body: Vec<&str> = spec
      .lines()
      .map(str::trim)
      .skip_while(|line| !line.starts_with("await page.goto("))
      .skip(1)
      .take_while(|line| !line.is_empty() && *line != "});")
      .collect();
    assert_eq!(
      body,
      [
        "const page1Promise = page.waitForEvent('popup');",
        "await page.getByRole('link', { name: 'Help' }).click();",
        "const page1 = await page1Promise;",
        "await page1.getByRole('button', { name: 'Helpful' }).click();",
        "await page.getByRole('button', { name: 'Here' }).click();",
      ],
      "{spec}"
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A recording opened on a phone records on the phone, as the check made
/// from it will run.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_recording_on_a_phone_records_on_the_phone(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/phone", get(|| async { axum::response::Html(PHONE_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let record = |body: Value| app.post(&sessions, &cookie, body);
    let created = record(
      json!({ "locationId": location, "url": format!("http://{site}/phone"), "recorder": true,
                                 "device": "iPhone 15" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x800"),
      &cookie,
      common::ORIGIN,
    )
    .await;
    viewer
      .until("the phone's page, on the phone", |viewer| {
        viewer.tab("3 true 5 393 659").is_some()
      })
      .await;
    app
      .post(&format!("{sessions}/{id}/end"), &cookie, json!({ "discard": true }))
      .await;

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

const TAB_PAGE: &str = r#"<!doctype html><title>TITLE</title><input id="field" autofocus>"#;

/// An agent opens two tabs and goes back to type in the first: the live
/// view shows the tab it uses, though it opened the other last, and lists
/// both by title. The person in control can show either.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_live_view_follows_the_tab_in_use(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route(
          "/a",
          get(|| async { axum::response::Html(TAB_PAGE.replace("TITLE", "Tab A")) }),
        )
        .route(
          "/b",
          get(|| async { axum::response::Html(TAB_PAGE.replace("TITLE", "Tab B")) }),
        ),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let (id, cdp) = live_cdp(
      &app,
      plane,
      &org,
      &cookie,
      json!({ "locationId": location, "kind": "cdp" }),
    )
    .await;
    let mut viewer = Viewer::open(
      plane,
      &format!("{sessions}/{id}/socket?view=800x600"),
      &cookie,
      common::ORIGIN,
    )
    .await;

    let drive = "const browser = await chromium().connectOverCDP(args[0]);
const context = browser.contexts()[0];
const first = await context.newPage();
await first.goto(args[1] + 'a');
const second = await context.newPage();
await second.goto(args[1] + 'b');
await first.click('#field');
await first.keyboard.type('used');
return await first.inputValue('#field');";
    let report = script(drive, &[&cdp, &format!("http://{site}/")]).await;
    assert!(report.contains("used"), "{report}");
    viewer
      .until("the tab the agent typed in, though another opened last", |viewer| {
        viewer.tab("Tab B").is_some() && viewer.showing("Tab A")
      })
      .await;

    let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    let second = viewer.tab("Tab B").unwrap();
    viewer.send(json!({ "type": "select_page", "page": second })).await;
    viewer
      .until("the tab the person chose", |viewer| viewer.showing("Tab B"))
      .await;

    // A tab whose page a client writes in place (`setContent`) is named
    // and followed the same way.
    let written = "const browser = await chromium().connectOverCDP(args[0]);
const context = browser.contexts()[0];
const tab = await context.newPage();
await tab.setContent(\"<title>Tab C</title><input id='field'>\");
const first = context.pages().find((page) => page.url().endsWith('/a'));
await first.click('#field');
await tab.click('#field');
await tab.keyboard.type('written');
return await tab.inputValue('#field');";
    let report = script(written, &[&cdp]).await;
    assert!(report.contains("written"), "{report}");
    viewer
      .until("the tab written in place, once it was used", |viewer| {
        viewer.showing("Tab C")
      })
      .await;

    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A recording nobody touches ends at its idle timeout, and one cancelled
/// keeps nothing; both free the runner's browser.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn recordings_end_when_idle_or_cancelled(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool.clone(), |config| config.recording_idle_seconds = 10);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(|| async { axum::response::Html(SIGNUP_PAGE) }))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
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
    let recordings = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let start = || {
      app.post(
        &recordings,
        &cookie,
        json!({ "locationId": location, "url": format!("http://{site}/"), "device": "iPhone 15", "recorder": true }),
      )
    };
    let status = |id: String| {
      let (app, cookie, org) = (&app, &cookie, &org);
      move |wanted: &'static str| {
        let id = id.clone();
        async move {
          eventually(wanted, || async {
            let row = app
              .get(&format!("/api/v1/orgs/{org}/projects/web/sessions/{id}"), cookie)
              .await;
            (row.body["status"] == wanted).then_some(row.body)
          })
          .await
        }
      }
    };

    let idle = start().await;
    assert_eq!(idle.status, StatusCode::CREATED, "{}", idle.body);
    assert_eq!(idle.body["device"], "iPhone 15");
    let ended = status(idle.body["id"].as_str().unwrap().to_owned())("ended").await;
    assert_eq!(ended["endedReason"], "idle", "{ended}");
    assert!(
      ended["recording"]["spec"].as_str().unwrap().contains("page.goto"),
      "an idle recording keeps what it recorded: {ended}"
    );

    // The browser slot is free again: a second recording starts.
    let cancelled = start().await;
    assert_eq!(cancelled.status, StatusCode::CREATED, "{}", cancelled.body);
    let id = cancelled.body["id"].as_str().unwrap().to_owned();
    status(id.clone())("live").await;
    let response = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/end"),
        &cookie,
        json!({ "discard": true }),
      )
      .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["status"], "cancelled");
    assert!(response.body["recording"]["spec"].is_null());
    let again = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{id}/end"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
    // The runner let the cancelled one's browser go: with one browser slot,
    // a third starts.
    let third = start().await;
    let third = third.body["id"].as_str().unwrap().to_owned();
    status(third.clone())("live").await;
    let response = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/sessions/{third}/end"),
        &cookie,
        json!({ "discard": true }),
      )
      .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    let listed = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/sessions?recorder=true"),
        &cookie,
      )
      .await;
    let statuses: Vec<&str> = listed.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|row| row["status"].as_str().unwrap())
      .collect();
    assert_eq!(statuses, ["cancelled", "cancelled", "ended"]);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_running_check_stops_as_soon_as_it_is_taken_away(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = target(Arc::new(AtomicBool::new(true))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;

    // One slot, so nothing else runs until the slow check gives it back.
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 1,
        browsers: 1,
        ferridriver: ferridriver(),
        work_dir: Some(common::runner_dir()),
        allow_private_targets: true,
        ca_file: None,
        listen: None,
        labels: vec!["region:eu".to_owned()],
        egress_proxy: false,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));

    let slow = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Slow", "kind": "browser", "intervalSeconds": 3600, "timeoutMs": 120_000,
                "config": { "script": "import { test } from '@ferridriver/test';
test('waits', async ({ page }) => {
  await page.goto('about:blank');
  await new Promise((resolve) => setTimeout(resolve, 90000));
});
" },
                "locations": [location] }),
      )
      .await;
    assert_eq!(slow.status, StatusCode::CREATED, "{}", slow.body);
    let slow = slow.body["id"].as_str().unwrap().to_owned();
    eventually("the slow check to start", || async {
      let started: Option<bool> = sqlx::query_scalar(
        "SELECT leased_at < now() - interval '3 seconds' FROM jobs WHERE check_id = $1::uuid AND status = 'leased'",
      )
      .bind(&slow)
      .fetch_optional(&pool)
      .await
      .unwrap()
      .flatten();
      started.filter(|started| *started).map(|_| Value::Null)
    })
    .await;

    // A browser is listed once it has launched, which the runner reports
    // separately from the claim that leased the slow check.
    let runners = eventually("the runner to report chromium", || async {
      let runners = app
        .get(&format!("/api/v1/orgs/{org}/locations/{location}/runners"), &cookie)
        .await;
      let reported = runners.body["items"][0]["capabilities"]["browsers"]
        .as_array()?
        .iter()
        .any(|b| b["name"] == "chromium");
      reported.then_some(runners.body)
    })
    .await;
    let capabilities = &runners["items"][0]["capabilities"];
    assert_eq!(capabilities["labels"], json!(["region:eu"]), "{runners}");
    assert_eq!(capabilities["slots"]["cpu"]["total"], 1);

    let waiting = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
        &cookie,
        json!({ "locationId": location, "kind": "http",
                "config": { "url": format!("http://{site}/health") } }),
      )
      .await;
    assert_eq!(waiting.status, StatusCode::ACCEPTED, "{}", waiting.body);
    let waiting = waiting.body["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let held = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/jobs/{waiting}"), &cookie)
      .await;
    assert_eq!(
      held.body["status"], "queued",
      "the slow check holds the only slot: {}",
      held.body
    );

    let taken = tokio::time::Instant::now();
    let deleted = app
      .request(
        Method::DELETE,
        &format!("/api/v1/orgs/{org}/projects/web/checks/{slow}"),
        Some(&cookie),
        None,
      )
      .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    let job = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/jobs/{waiting}?waitSeconds=25"),
        &cookie,
      )
      .await;
    assert_eq!(job.body["status"], "done", "{}", job.body);
    assert_eq!(job.body["result"]["status"], "passed", "{}", job.body);
    assert!(
      taken.elapsed() < Duration::from_secs(20),
      "the slow check gave its slot back once stopped, not when it finished: {:?}",
      taken.elapsed()
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Where a connect URL leads on one replica itself rather than through the
/// web app: the CDP socket's `/sockets/...` path is the web app's.
fn on_replica(url: &str, replica: SocketAddr) -> String {
  let parsed = url::Url::parse(url).unwrap();
  let query = parsed.query().unwrap();
  let segments: Vec<&str> = parsed.path_segments().unwrap().collect();
  match segments.as_slice() {
    ["sockets", "sessions", org, project, id, endpoint] => {
      format!("ws://{replica}/api/v1/orgs/{org}/projects/{project}/sessions/{id}/{endpoint}?{query}")
    },
    _ => format!("http://{replica}{}?{query}", parsed.path()),
  }
}

/// A session waited for until it is no longer queued or starting.
async fn settled(app: &TestApp, org: &str, id: &str, auth: &str) -> Value {
  let path = format!("/api/v1/orgs/{org}/projects/web/sessions/{id}?waitSeconds=25");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  loop {
    let session = app.get(&path, auth).await.body;
    if !matches!(session["status"].as_str(), Some("queued" | "starting")) {
      return session;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for the session to start: {session}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// A session waited for until it has ended.
async fn ended(app: &TestApp, org: &str, id: &str, auth: &str) -> Value {
  let path = format!("/api/v1/orgs/{org}/projects/web/sessions/{id}");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
  loop {
    let session = app.get(&path, auth).await.body;
    if session["endedAt"].is_string() {
      return session;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the session never ended: {session}"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// A CDP client's socket to `url`, holding the connection open.
async fn cdp_client(url: &str) -> tokio_tungstenite::WebSocketStream<reqwest::Upgraded> {
  let client = reqwest::Client::builder().http1_only().build().unwrap();
  ferricheck_core::recording::websocket(client.get(url.replacen("ws://", "http://", 1)))
    .await
    .unwrap()
}

/// The browser's answer to `method`, asked as `id` over a CDP client's
/// socket; events in between are passed over.
async fn cdp_call(socket: &mut tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, id: u64, method: &str) -> Value {
  use futures::{SinkExt as _, StreamExt as _};
  use tokio_tungstenite::tungstenite::Message;
  socket
    .send(Message::Text(json!({ "id": id, "method": method }).to_string().into()))
    .await
    .unwrap();
  let answered = tokio::time::timeout(Duration::from_secs(10), async {
    loop {
      match socket.next().await {
        Some(Ok(Message::Text(text))) => {
          let message: Value = serde_json::from_str(&text).unwrap();
          if message["id"] == id {
            return message;
          }
        },
        Some(Ok(_)) => {},
        other => panic!("the CDP socket ended waiting for {method}: {other:?}"),
      }
    }
  })
  .await
  .unwrap_or_else(|_| panic!("the browser did not answer {method}"));
  assert!(answered.get("error").is_none(), "{method}: {answered}");
  answered["result"].clone()
}

/// Waits for the server to close a client's socket.
async fn closed(socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, what: &str) {
  use futures::StreamExt as _;
  let (_, mut stream) = socket.split();
  let closed = tokio::time::timeout(Duration::from_secs(20), async {
    loop {
      match stream.next().await {
        Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_)) | None => break,
        Some(Ok(_)) => {},
      }
    }
  })
  .await;
  assert!(closed.is_ok(), "{what}");
}

/// One MCP request over streamable HTTP, answered as JSON or as an event
/// stream; returns the session id the server named and the answer.
async fn mcp_call(url: &str, session: Option<&str>, message: Value) -> (Option<String>, Value) {
  let mut request = reqwest::Client::new()
    .post(url)
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream")
    .json(&message);
  if let Some(session) = session {
    request = request.header("mcp-session-id", session);
  }
  let response = request.send().await.unwrap();
  assert!(response.status().is_success(), "{}", response.status());
  let id = response
    .headers()
    .get("mcp-session-id")
    .map(|value| value.to_str().unwrap().to_owned());
  let text = response.text().await.unwrap();
  if message.get("id").is_none() {
    return (id, Value::Null);
  }
  let answer = text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .chain(std::iter::once(text.as_str()))
    .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .find(|value| value.get("id") == message.get("id"))
    .unwrap_or_else(|| panic!("no answer to {message} in {text}"));
  (id, answer)
}

/// Runs a `ferridriver run` script with `args`, returning its report.
async fn script(source: &str, args: &[&str]) -> String {
  let mut command = tokio::process::Command::new(ferridriver());
  command.args(["run", "--no-inherit", "--format", "json", "-e", source, "--"]);
  command.args(args);
  let output = command.output().await.unwrap();
  let report = String::from_utf8_lossy(&output.stdout).into_owned();
  assert!(
    output.status.success(),
    "{report}{}",
    String::from_utf8_lossy(&output.stderr)
  );
  report
}

/// Two replicas share the database; the runner connects to the first and
/// every client reaches the second. A CDP client drives a page, a
/// ferridriver suite runs on the session with `test --connect`, the owner
/// takes over through the live view, an MCP client drives the session's
/// browser, and releasing a session lets its clients go.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_relay_cdp_and_mcp_across_replicas(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let (agents_tx, mut agents) = mpsc::unbounded_channel::<String>();
    let site = serve(Router::new().route(
      "/",
      get(move |headers: HeaderMap| {
        let agents_tx = agents_tx.clone();
        async move {
          if let Some(agent) = headers.get("user-agent").and_then(|value| value.to_str().ok()) {
            let _ = agents_tx.send(agent.to_owned());
          }
          axum::response::Html(SIGNUP_PAGE)
        }
      }),
    ))
    .await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let key = app
      .post(
        &format!("/api/v1/orgs/{org}/api-keys"),
        &cookie,
        json!({ "name": "ci", "scopes": ["sessions:run"] }),
      )
      .await;
    let key = key.body["token"].as_str().unwrap().to_owned();
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{first}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 3,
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
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");

    // A CDP session, asked for on the replica without the runner.
    let created = other
      .post(
        &sessions,
        &key,
        json!({ "locationId": location, "kind": "cdp", "url": format!("http://{site}/"),
                "viewport": { "width": 800, "height": 600 }, "name": "remote browser for CI" }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let cdp = on_replica(created.body["connect"]["url"].as_str().unwrap(), second);
    let active = settled(&other, &org, &id, &key).await;
    assert_eq!(active["status"], "live", "{active}");
    let held: (Option<uuid::Uuid>,) = sqlx::query_as("SELECT relay_replica FROM browser_sessions WHERE id = $1::uuid")
      .bind(&id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(held.0, Some(app.state.relay.replica), "the runner's replica holds it");

    // The owner watches the page the session opened and takes over.
    let mut viewer = Viewer::open(second, &format!("{sessions}/{id}/socket"), &cookie, common::ORIGIN).await;
    // Frames show the page the session opened, in its viewport.
    viewer
      .until("a frame of the session's page", |viewer| {
        viewer.viewport == Some((800, 600))
      })
      .await;
    let taken = other
      .post(&format!("{sessions}/{id}/control"), &cookie, json!({}))
      .await;
    assert_eq!(taken.status, StatusCode::OK, "an admin takes control: {}", taken.body);
    tokio::time::sleep(Duration::from_millis(500)).await;
    viewer.click(100.0, 35.0).await;
    viewer
      .send(json!({ "type": "insert_text", "text": "taken over" }))
      .await;
    viewer.click(80.0, 100.0).await;
    viewer.send(json!({ "type": "mode", "mode": "assertingText" })).await;
    viewer
      .until("the refusal of a recorder command", |viewer| !viewer.notices.is_empty())
      .await;
    let check = "const browser = await chromium().connectOverCDP(args[0]);
for (let i = 0; i < 50; i++) {
  for (const page of browser.contexts().flatMap((context) => context.pages())) {
    const text = await page.textContent('#out').catch(() => null);
    if (text === 'Signed up taken over') return text;
  }
  await new Promise((resolve) => setTimeout(resolve, 100));
}
return 'not taken over';";
    let report = script(check, &[&cdp]).await;
    assert!(
      report.contains("Signed up taken over"),
      "the person's input reached the page: {report}"
    );

    // A script dials the endpoint with connectOverCDP and drives a page.
    let drive = "const browser = await chromium().connectOverCDP(args[0]);
const context = await browser.newContext();
const page = await context.newPage();
await page.goto(args[1]);
await page.fill('#email', 'salama@example.com');
await page.click('#go');
const text = await page.textContent('#out');
await context.close();
return text;";
    let report = script(drive, &[&cdp, &format!("http://{site}/")]).await;
    assert!(report.contains("Signed up salama@example.com"), "{report}");

    // A local suite runs on the session's browser.
    let suite = std::env::temp_dir().join(format!("ferricheck-connect-{}", uuid::Uuid::now_v7()));
    tokio::fs::create_dir_all(&suite).await.unwrap();
    let spec = format!(
      "import {{ test, expect }} from '@ferridriver/test';
test('signs up on a remote browser', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await page.fill('#email', 'salama@example.com');
  await page.click('#go');
  await expect(page.locator('#out')).toHaveText('Signed up salama@example.com');
}});
"
    );
    tokio::fs::write(suite.join("remote.spec.ts"), spec).await.unwrap();
    let tested = tokio::process::Command::new(ferridriver())
      .args(["test", "--no-inherit", "--connect", &cdp, "remote.spec.ts"])
      .current_dir(&suite)
      .output()
      .await
      .unwrap();
    let output = format!(
      "{}{}",
      String::from_utf8_lossy(&tested.stdout),
      String::from_utf8_lossy(&tested.stderr)
    );
    assert!(tested.status.success(), "{output}");
    assert!(output.contains("1 passed"), "{output}");

    // Releasing it closes the browser and lets a connected client go.
    let client = cdp_client(&cdp).await;
    let released = other.post(&format!("{sessions}/{id}/end"), &key, json!({})).await;
    assert_eq!(released.status, StatusCode::OK, "{}", released.body);
    let finished = ended(&app, &org, &id, &key).await;
    assert_eq!(
      (finished["status"].as_str(), finished["endedReason"].as_str()),
      (Some("ended"), Some("stopped")),
      "{finished}"
    );
    closed(client, "the connected client was let go").await;

    // An MCP session on a phone, opened on a page: ferridriver's tools
    // drive the session's own browser, whose user agent the site sees, and
    // start on the page it opened rather than a blank tab beside it.
    let created = other
      .post(
        &sessions,
        &key,
        json!({ "locationId": location, "kind": "mcp", "device": "iPhone 15", "url": format!("http://{site}/opened") }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let mcp_id = created.body["id"].as_str().unwrap().to_owned();
    let mcp = on_replica(created.body["connect"]["url"].as_str().unwrap(), second);
    assert_eq!(settled(&other, &org, &mcp_id, &key).await["status"], "live");
    let (mcp_session, initialized) = mcp_call(
      &mcp,
      None,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                          "clientInfo": { "name": "e2e", "version": "1" } } }),
    )
    .await;
    assert_eq!(
      initialized["result"]["serverInfo"]["name"], "ferridriver",
      "{initialized}"
    );
    let mcp_session = mcp_session.expect("the MCP server names its session");
    mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    let (_, tools) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert!(
      tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "navigate"),
      "{tools}"
    );
    let (_, snapshot) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call",
              "params": { "name": "snapshot", "arguments": {} } }),
    )
    .await;
    let (_, pages) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call",
              "params": { "name": "page", "arguments": { "action": "list" } } }),
    )
    .await;
    let listed = pages["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
      snapshot["result"]["content"][0]["text"]
        .as_str()
        .is_some_and(|text| text.contains(&format!("URL: http://{site}/opened"))),
      "the agent starts on the page the session opened: {snapshot} {listed}"
    );
    assert!(listed.contains(&format!("http://{site}/opened")), "{pages}");
    assert!(
      !listed.contains("about:blank"),
      "a blank tab beside the opened page: {listed}"
    );
    while agents.try_recv().is_ok() {}
    let (_, navigated) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
              "params": { "name": "navigate", "arguments": { "url": format!("http://{site}/") } } }),
    )
    .await;
    assert!(navigated["result"]["isError"] != true, "{navigated}");
    let mut seen = Vec::new();
    while let Ok(agent) = agents.try_recv() {
      seen.push(agent);
    }
    assert!(
      seen.iter().any(|agent| agent.contains("iPhone")),
      "the session's own browser loaded the page: {seen:?}"
    );
    // Ending it through MCP answers once the runner has stopped it, so the
    // agent learns it ended without polling.
    let released = tool(&app, &key, "end_session", json!({ "project": "web", "id": mcp_id })).await;
    let session = &released["structuredContent"];
    assert_eq!(session["status"], "ended", "{released}");
    assert!(
      session["endedAt"].is_string() && session["replay"].is_object(),
      "{released}"
    );

    let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &cookie).await;
    let actions: Vec<&str> = audit.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|entry| entry["action"].as_str())
      .collect();
    for action in ["session.created", "session.connect_url", "session.ended"] {
      assert!(actions.contains(&action), "{action} not audited: {actions:?}");
    }

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A session nothing uses ends at its idle timeout; one a client stays
/// connected to does not, and ends at its hard limit instead, letting the
/// client go.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_end_when_unused_or_at_their_limit(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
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
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let open = |idle: u32, max: u32| {
      app.post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": "cdp", "idleSeconds": idle, "maxSeconds": max }),
      )
    };

    let unused = open(10, 600).await;
    assert_eq!(unused.status, StatusCode::CREATED, "{}", unused.body);
    let held = open(10, 25).await;
    assert_eq!(held.status, StatusCode::CREATED, "{}", held.body);
    let unused = unused.body["id"].as_str().unwrap().to_owned();
    let held_id = held.body["id"].as_str().unwrap().to_owned();
    assert_eq!(settled(&app, &org, &held_id, &cookie).await["status"], "live");
    let client = cdp_client(&on_replica(held.body["connect"]["url"].as_str().unwrap(), plane)).await;

    let idle = ended(&app, &org, &unused, &cookie).await;
    assert_eq!(
      (idle["status"].as_str(), idle["endedReason"].as_str()),
      (Some("ended"), Some("idle")),
      "{idle}"
    );
    let limited = ended(&app, &org, &held_id, &cookie).await;
    assert_eq!(
      limited["endedReason"], "time_limit",
      "a connected client keeps it from idling: {limited}"
    );
    closed(client, "the client was let go at the limit").await;

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

// ── tunnels ──

/// A page that says where it was served from, counting its visitors.
async fn private_site(name: &'static str) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
  let visits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let counted = visits.clone();
  let address = serve(Router::new().route(
    "/",
    get(move || {
      let counted = counted.clone();
      async move {
        counted.fetch_add(1, Ordering::SeqCst);
        axum::response::Html(format!(
          "<!doctype html><title>{name}</title><h1 id=\"where\">served by {name}</h1>"
        ))
      }
    }),
  ))
  .await;
  (address, visits)
}

/// A session reaching a private host through its tunnel outlives the
/// tunnel's agent going: the page that needed it fails to load, the session
/// carries on, and once an agent is back the same session reaches the host
/// again.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_outlives_its_tunnel_s_agent_going(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let entry = format!("127.0.0.1:{}", site.port());
    let (tunnel, tunnel_token) =
      new_tunnel(&app, &cookie, &org, &project, "office", std::slice::from_ref(&entry)).await;
    let shutdown = CancellationToken::new();
    let first_agent = CancellationToken::new();
    let agent = start_agent(plane, "office", &tunnel_token, vec![entry.clone()], &first_agent).await;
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
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: true,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": "cdp", "tunnelId": tunnel }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let cdp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    assert_eq!(settled(&app, &org, &id, &cookie).await["status"], "live");
    let load = "const browser = await chromium().connectOverCDP(args[0]);
const page = await browser.contexts()[0].newPage();
try {
  await page.goto(args[1], { timeout: 15000 });
  return 'loaded: ' + await page.textContent('#where');
} catch (error) {
  return 'failed: ' + error.message;
} finally {
  await page.close();
}";
    let target = format!("http://{site}/");
    let report = script(load, &[&cdp, &target]).await;
    assert!(report.contains("loaded: served by the office"), "{report}");

    first_agent.cancel();
    agent.await.unwrap().unwrap();
    let before = visits.load(Ordering::SeqCst);
    let report = script(load, &[&cdp, &target]).await;
    assert!(report.contains("failed: "), "no agent, no private host: {report}");
    assert_eq!(visits.load(Ordering::SeqCst), before);
    let row = app.get(&format!("{sessions}/{id}"), &cookie).await;
    assert_eq!(row.body["status"], "live", "the session carries on: {}", row.body);

    let agent = start_agent(plane, "office", &tunnel_token, vec![entry], &shutdown).await;
    let report = script(load, &[&cdp, &target]).await;
    assert!(
      report.contains("loaded: served by the office"),
      "the same session reaches the host again: {report}"
    );

    app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    shutdown.cancel();
    runner.await.unwrap().unwrap();
    agent.await.unwrap().unwrap();
  })
  .await;
}

/// A tunnel of the project reaching `allowlist`; returns its id and first
/// key.
async fn new_tunnel(
  app: &TestApp,
  cookie: &str,
  org: &str,
  project: &str,
  name: &str,
  allowlist: &[String],
) -> (String, String) {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/{project}/tunnels"),
      cookie,
      json!({ "name": name, "allowlist": allowlist }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["tunnel"]["id"].as_str().unwrap().to_owned(),
    created.body["key"]["token"].as_str().unwrap().to_owned(),
  )
}

/// An agent of the tunnel in this process, connected and told its list.
async fn start_agent(
  plane: SocketAddr,
  name: &str,
  token: &str,
  allow: Vec<String>,
  shutdown: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  let mut agent = ferricheck_runner::tunnel::start(
    ferricheck_runner::tunnel::TunnelConfig {
      url: format!("http://{plane}").parse().unwrap(),
      key: token.to_owned(),
      name: Some(name.to_owned()),
      connections: 2,
      allow,
      ca_file: None,
      health_addr: None,
    },
    shutdown.clone(),
  )
  .await
  .unwrap();
  tokio::time::timeout(Duration::from_secs(20), agent.ready())
    .await
    .expect("the agent connected in time")
    .unwrap();
  tokio::spawn(agent.wait())
}

/// The latest run of a check, waited for.
async fn latest_run(app: &TestApp, org: &str, check: &str, cookie: &str) -> Value {
  let url = format!("/api/v1/orgs/{org}/projects/web/checks/{check}/runs");
  eventually("a run", || async {
    app.get(&url, cookie).await.body["items"]
      .as_array()
      .and_then(|items| items.first().cloned())
  })
  .await
}

/// The tunnel's stream records, once one matches `found`.
async fn streams_until(
  app: &TestApp,
  org: &str,
  tunnel: &str,
  cookie: &str,
  found: impl Fn(&Value) -> bool,
) -> Vec<Value> {
  let url = format!("/api/v1/orgs/{org}/projects/web/tunnels/{tunnel}/streams");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  loop {
    let streams = app.get(&url, cookie).await.body["items"]
      .as_array()
      .cloned()
      .unwrap_or_default();
    if streams.iter().any(&found) {
      return streams;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "no such stream recorded: {streams:?}"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// A runner on a public pool, which may not reach private addresses and
/// sends browser traffic through its policy-enforcing proxy. A browser
/// check reaches a server bound to loopback only through the project's
/// tunnel, whose agent connected to the other replica; without the tunnel
/// it cannot reach it, and a port the tunnel's list allows but the agent's
/// own does not is refused by the agent.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_reach_private_hosts_only_through_their_tunnel(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let (site, visits) = private_site("the office").await;
    let (refused_site, refused_visits) = private_site("the lab").await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let (tunnel, tunnel_token) = new_tunnel(
      &app,
      &cookie,
      &org,
      &project,
      "office",
      &[
        format!("127.0.0.1:{}", site.port()),
        format!("127.0.0.1:{}", refused_site.port()),
      ],
    )
    .await;
    let shutdown = CancellationToken::new();
    let agent = start_agent(
      first,
      "office",
      &tunnel_token,
      vec![format!("127.0.0.1:{}", site.port())],
      &shutdown,
    )
    .await;
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{second}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 2,
        ferridriver: ferridriver(),
        work_dir: Some(common::runner_dir()),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: true,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));

    let script = |target: SocketAddr| {
      format!(
        "import {{ test, expect }} from '@ferridriver/test';
test('reaches the office', async ({{ page, request }}) => {{
  await page.goto('http://{target}/');
  await expect(page.locator('#where')).toHaveText('served by the office', {{ timeout: 5000 }});
  const answer = await request.get('http://{target}/');
  expect(answer.status()).toBe(200);
}});
"
      )
    };
    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &str, target: SocketAddr, tunnel: Option<&str>| {
      app.post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "browser", "config": { "script": script(target) },
                "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel }),
      )
    };

    let through = create("Office through the tunnel", site, Some(&tunnel)).await;
    assert_eq!(through.status, StatusCode::CREATED, "{}", through.body);
    assert_eq!(through.body["tunnelId"], tunnel.as_str());
    let run = latest_run(&app, &org, through.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(run["status"], "passed", "{run}");
    assert!(
      visits.load(Ordering::SeqCst) >= 2,
      "the page and the request both arrived"
    );
    let streams = streams_until(&app, &org, &tunnel, &cookie, |stream| {
      stream["outcome"] == "ok" && stream["port"] == site.port()
    })
    .await;
    let ok = streams.iter().find(|stream| stream["outcome"] == "ok").unwrap();
    assert_eq!(ok["host"], "127.0.0.1");
    assert_eq!(ok["jobKind"], "run");
    assert_eq!(ok["checkId"], through.body["id"]);
    assert!(ok["bytesDown"].as_i64().unwrap() > 0, "{ok}");

    let before = visits.load(Ordering::SeqCst);
    let direct = create("Office without the tunnel", site, None).await;
    assert_eq!(direct.status, StatusCode::CREATED, "{}", direct.body);
    let run = latest_run(&app, &org, direct.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(
      run["status"], "failed",
      "a private address is refused without the tunnel: {run}"
    );
    assert_eq!(
      visits.load(Ordering::SeqCst),
      before,
      "nothing reached the office directly"
    );

    let missed = create("The lab through the tunnel", refused_site, Some(&tunnel)).await;
    assert_eq!(missed.status, StatusCode::CREATED, "{}", missed.body);
    let run = latest_run(&app, &org, missed.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(refused_visits.load(Ordering::SeqCst), 0, "the agent refused the lab");
    // Chromium's own background connections are refused by the tunnel's
    // allowlist too, so the lab's refusal is found by its port.
    let lab = |stream: &Value| stream["outcome"] == "refused" && stream["port"] == refused_site.port();
    let streams = streams_until(&app, &org, &tunnel, &cookie, lab).await;
    let refused = streams.iter().find(|stream| lab(stream)).unwrap();
    assert!(
      refused["error"].as_str().unwrap().contains("agent's allowlist"),
      "the agent refused it, not the control plane: {refused}"
    );

    let tunnels = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/tunnels"), &cookie)
      .await;
    let listed = &tunnels.body["items"][0];
    assert_eq!(listed["status"], "online", "{listed}");
    assert_eq!(listed["agentsOnline"], 1, "{listed}");
    assert_eq!(listed["sockets"], 2, "{listed}");

    shutdown.cancel();
    runner.await.unwrap().unwrap();
    agent.await.unwrap().unwrap();
  })
  .await;
}

/// The runs of a check, newest first, once there are more than `after`.
async fn runs_after(app: &TestApp, org: &str, check: &str, cookie: &str, after: usize) -> Vec<Value> {
  let url = format!("/api/v1/orgs/{org}/projects/web/checks/{check}/runs");
  let runs = eventually("another run", || async {
    app.get(&url, cookie).await.body["items"]
      .as_array()
      .filter(|items| items.len() > after)
      .map(|items| Value::Array(items.clone()))
  })
  .await;
  runs.as_array().cloned().unwrap_or_default()
}

/// A browser check through a tunnel whose agent stopped is not judged: the
/// run reads `error` with cause `tunnel_offline` and names the tunnel, no
/// incident opens, and the check passes again once an agent is back.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_through_a_tunnel_with_no_agent_is_not_judged(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let entry = format!("127.0.0.1:{}", site.port());
    let (tunnel, key) = new_tunnel(&app, &cookie, &org, &project, "office", std::slice::from_ref(&entry)).await;
    let first_agent = CancellationToken::new();
    let agent = start_agent(plane, "office", &key, vec![entry.clone()], &first_agent).await;
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 2,
        browsers: 1,
        ferridriver: ferridriver(),
        work_dir: Some(common::runner_dir()),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: true,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));
    let script = format!(
      "import {{ test, expect }} from '@ferridriver/test';
test('reaches the office', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.locator('#where')).toHaveText('served by the office', {{ timeout: 3000 }});
}});
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Office", "kind": "browser", "config": { "script": script },
                "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let check = created.body["id"].as_str().unwrap().to_owned();
    let passed = latest_run(&app, &org, &check, &cookie).await;
    assert_eq!(passed["status"], "passed", "{passed}");

    first_agent.cancel();
    agent.await.unwrap().unwrap();
    let tunnel_url = format!("/api/v1/orgs/{org}/projects/web/tunnels/{tunnel}");
    eventually("the tunnel offline", || async {
      let got = app.get(&tunnel_url, &cookie).await.body;
      (got["status"] == "offline").then_some(got)
    })
    .await;
    let before = visits.load(Ordering::SeqCst);
    let run_now = format!("/api/v1/orgs/{org}/projects/web/checks/{check}/run");
    let queued = app.post(&run_now, &cookie, json!({})).await;
    assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
    let runs = runs_after(&app, &org, &check, &cookie, 1).await;
    let unjudged = &runs[0];
    assert_eq!(unjudged["status"], "error", "{unjudged}");
    assert_eq!(unjudged["errorCause"], "tunnel_offline", "{unjudged}");
    assert!(
      unjudged["error"]
        .as_str()
        .unwrap()
        .contains("the tunnel office had no agent"),
      "{unjudged}"
    );
    assert_eq!(visits.load(Ordering::SeqCst), before, "nothing reached the office");
    let detail = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/runs/{}",
          unjudged["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert_eq!(detail.body["tunnel"]["name"], "office", "{}", detail.body);
    assert_eq!(detail.body["tunnel"]["id"], tunnel.as_str());
    // Its items and totals are read apart, so totals can count a stream
    // the items did not list yet: wait for the stream itself.
    let traffic = eventually("the run's traffic shows the office had no agent", || async {
      let got = app
        .get(
          &format!(
            "/api/v1/orgs/{org}/projects/web/runs/{}/traffic",
            unjudged["id"].as_str().unwrap()
          ),
          &cookie,
        )
        .await
        .body;
      got["items"]
        .as_array()
        .is_some_and(|items| {
          items
            .iter()
            .any(|stream| stream["outcome"] == "no_agent" && stream["port"] == site.port())
        })
        .then_some(got)
    })
    .await;
    assert!(traffic["totals"]["connections"].as_i64().unwrap_or(0) > 0, "{traffic}");
    let state = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{check}"), &cookie)
      .await;
    assert!(
      state.body["openIncident"].is_null(),
      "no incident against the site: {}",
      state.body
    );
    let incidents = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/incidents?status=open"),
        &cookie,
      )
      .await;
    assert_eq!(incidents.body["items"], json!([]), "{}", incidents.body);
    let tunnel_now = app.get(&tunnel_url, &cookie).await.body;
    assert_eq!(tunnel_now["attention"], true, "its check makes the outage matter");
    assert!(tunnel_now["recent"]["noAgent"].as_i64().unwrap() > 0, "{tunnel_now}");

    let second_agent = CancellationToken::new();
    let agent = start_agent(plane, "office", &key, vec![entry], &second_agent).await;
    let queued = app.post(&run_now, &cookie, json!({})).await;
    assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
    let runs = runs_after(&app, &org, &check, &cookie, 2).await;
    assert_eq!(runs[0]["status"], "passed", "back with its agent: {}", runs[0]);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
    second_agent.cancel();
    agent.await.unwrap().unwrap();
  })
  .await;
}

/// Rotation without an outage, with real agents: a second key, an agent on
/// it, the first agent stopped with its goodbye and its key revoked, and
/// every connection opened meanwhile reaches its target.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_tunnel_rotates_its_key_without_a_failed_connection(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(app.router.clone()).await;
    let echo = tcp_server(None).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let entries = vec![echo.to_string()];
    let (tunnel, old_key) = new_tunnel(&app, &cookie, &org, &project, "office", &entries).await;
    let tunnel_id: uuid::Uuid = tunnel.parse().unwrap();
    let old_agent = CancellationToken::new();
    let old = start_agent(plane, "office", &old_key, entries.clone(), &old_agent).await;

    let stop = CancellationToken::new();
    let opener = {
      let state = app.state.clone();
      let stop = stop.clone();
      tokio::spawn(async move {
        let (mut opened, mut failed) = (0usize, Vec::new());
        while !stop.is_cancelled() {
          match state
            .tunnels
            .open(&state, tunnel_id, &echo.ip().to_string(), echo.port(), None)
            .await
          {
            Ok(halves) => {
              opened += 1;
              drop(halves);
            },
            Err(refusal) => failed.push(refusal.reason),
          }
          tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (opened, failed)
      })
    };

    let base = format!("/api/v1/orgs/{org}/projects/web/tunnels/{tunnel}");
    let made = app
      .post(&format!("{base}/keys"), &cookie, json!({ "name": "2026-q4" }))
      .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let new_key = made.body["token"].as_str().unwrap().to_owned();
    let new_agent = CancellationToken::new();
    let new = start_agent(plane, "office", &new_key, entries, &new_agent).await;
    eventually("both agents online", || async {
      let got = app.get(&base, &cookie).await.body;
      (got["agentsOnline"] == 2).then_some(got)
    })
    .await;
    old_agent.cancel();
    old.await.unwrap().unwrap();
    let default = eventually("no agent to use the old key", || async {
      let keys = app.get(&format!("{base}/keys"), &cookie).await.body;
      let default = keys["items"]
        .as_array()?
        .iter()
        .find(|key| key["name"] == "default")?
        .clone();
      (default["agents"] == 0).then_some(default)
    })
    .await;
    let revoked = app
      .request(
        Method::DELETE,
        &format!("{base}/keys/{}?disconnect=true", default["id"].as_str().unwrap()),
        Some(&cookie),
        None,
      )
      .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    tokio::time::sleep(Duration::from_millis(500)).await;
    stop.cancel();
    let (opened, failed) = opener.await.unwrap();
    assert!(opened > 10, "connections kept opening: {opened}");
    assert!(
      failed.is_empty(),
      "no connection failed during the rotation: {failed:?}"
    );
    let after = app.get(&base, &cookie).await.body;
    assert_eq!(after["status"], "online", "{after}");
    assert_eq!(after["keys"], 1);
    new_agent.cancel();
    new.await.unwrap().unwrap();
  })
  .await;
}

/// Sessions on a public pool reach a private host through their tunnel: a
/// CDP client's own context (routing requests itself) and the browser's
/// default one, an MCP client's page, and a live-view session's starting
/// page, all through the job's proxy, whose credentials the runner answers
/// for every page.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_reach_private_hosts_through_their_tunnel(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let entry = format!("127.0.0.1:{}", site.port());
    let (tunnel, tunnel_token) =
      new_tunnel(&app, &cookie, &org, &project, "office", std::slice::from_ref(&entry)).await;
    let shutdown = CancellationToken::new();
    let agent = start_agent(plane, "office", &tunnel_token, vec![entry], &shutdown).await;
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 3,
        ferridriver: ferridriver(),
        work_dir: Some(common::runner_dir()),
        allow_private_targets: false,
        ca_file: None,
        listen: None,
        labels: Vec::new(),
        egress_proxy: true,
        sessions: ferricheck_runner::session::SessionConfig::default(),
        sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
      },
      shutdown.clone(),
    ));
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let open = |kind: &str, url: Option<String>| {
      app.post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": kind, "url": url, "tunnelId": tunnel }),
      )
    };

    let created = open("cdp", None).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["tunnel"]["id"], tunnel.as_str());
    let id = created.body["id"].as_str().unwrap().to_owned();
    let cdp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    assert_eq!(settled(&app, &org, &id, &cookie).await["status"], "live");
    let drive = "const browser = await chromium().connectOverCDP(args[0]);
const context = await browser.newContext();
const page = await context.newPage();
await page.route('**/never', (route) => route.abort());
await page.goto(args[1]);
const own = await page.textContent('#where');
const shared = await browser.contexts()[0].newPage();
await shared.goto(args[1]);
const default_ = await shared.textContent('#where');
await context.close();
await shared.close();
return own + ' / ' + default_;";
    let report = script(drive, &[&cdp, &format!("http://{site}/")]).await;
    assert!(
      report.contains("served by the office / served by the office"),
      "{report}"
    );
    let reached = |stream: &Value| stream["jobKind"] == "session" && stream["outcome"] == "ok";
    let streams = streams_until(&app, &org, &tunnel, &cookie, reached).await;
    let session_stream = streams.iter().find(|stream| reached(stream)).unwrap();
    assert_eq!(session_stream["sessionId"], id.as_str());
    assert_eq!(session_stream["port"], site.port());
    app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;

    let created = open("mcp", None).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let mcp_id = created.body["id"].as_str().unwrap().to_owned();
    let mcp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    assert_eq!(settled(&app, &org, &mcp_id, &cookie).await["status"], "live");
    let (mcp_session, _) = mcp_call(
      &mcp,
      None,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                          "clientInfo": { "name": "e2e", "version": "1" } } }),
    )
    .await;
    let mcp_session = mcp_session.expect("the MCP server names its session");
    mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    let before = visits.load(Ordering::SeqCst);
    let (_, navigated) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
              "params": { "name": "navigate", "arguments": { "url": format!("http://{site}/") } } }),
    )
    .await;
    assert!(navigated["result"]["isError"] != true, "{navigated}");
    assert!(
      visits.load(Ordering::SeqCst) > before,
      "the MCP client's page went through the tunnel"
    );
    app.post(&format!("{sessions}/{mcp_id}/end"), &cookie, json!({})).await;

    let before = visits.load(Ordering::SeqCst);
    let created = open("ferridriver", Some(format!("http://{site}/"))).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let live_id = created.body["id"].as_str().unwrap().to_owned();
    assert_eq!(settled(&app, &org, &live_id, &cookie).await["status"], "live");
    eventually("the live view's page through the tunnel", || async {
      (visits.load(Ordering::SeqCst) > before).then_some(Value::Null)
    })
    .await;
    app.post(&format!("{sessions}/{live_id}/end"), &cookie, json!({})).await;

    shutdown.cancel();
    runner.await.unwrap().unwrap();
    agent.await.unwrap().unwrap();
  })
  .await;
}

/// The measurement's sizes: one large download, then many connections
/// at once, each downloading this much.
const LARGE: usize = 64 * 1024 * 1024;
const PARALLEL: usize = 50;
const EACH: usize = 2 * 1024 * 1024;

/// A server answering each connection: `echo` sends back what it reads,
/// `source` sends `bytes` and closes.
async fn tcp_server(source: Option<usize>) -> SocketAddr {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        if let Some(bytes) = source {
          let chunk = vec![7u8; 64 * 1024];
          let mut left = bytes;
          while left > 0 {
            let n = left.min(chunk.len());
            if stream.write_all(&chunk[..n]).await.is_err() {
              return;
            }
            left -= n;
          }
          let _ = stream.shutdown().await;
        } else {
          let mut buffer = vec![0u8; 64 * 1024];
          while let Ok(n) = stream.read(&mut buffer).await {
            if n == 0 || stream.write_all(&buffer[..n]).await.is_err() {
              break;
            }
          }
        }
      });
    }
  });
  address
}

/// A connection to `target` through the job's proxy: how long until the
/// tunnel said it opened, and the connection.
async fn through_proxy(
  proxy: &ferricheck_runner::egress::Settings,
  target: SocketAddr,
) -> (Duration, tokio::net::TcpStream) {
  use base64::Engine as _;
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  let started = std::time::Instant::now();
  let mut stream = tokio::net::TcpStream::connect(proxy.address).await.unwrap();
  stream.set_nodelay(true).unwrap();
  let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", proxy.username, proxy.password));
  stream
    .write_all(
      format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {auth}\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
  let mut head = Vec::new();
  let mut byte = [0u8; 1];
  while !head.ends_with(b"\r\n\r\n") {
    assert_eq!(stream.read(&mut byte).await.unwrap(), 1, "the proxy hung up");
    head.push(byte[0]);
  }
  let head = String::from_utf8_lossy(&head);
  assert!(head.starts_with("HTTP/1.1 200"), "{head}");
  (started.elapsed(), stream)
}

fn percentile(sorted: &[Duration], p: usize) -> Duration {
  sorted[(sorted.len() * p / 100).min(sorted.len() - 1)]
}

fn ms(duration: Duration) -> f64 {
  duration.as_secs_f64() * 1000.0
}

/// What a tunnel costs and carries, end to end: the job's proxy on the
/// worker, its tunnel socket to one replica, the link to the replica
/// holding the agent, and the agent. Fifty connections open at once, then
/// one large download and fifty parallel ones; the numbers are printed
/// beside the same transfers made directly.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tunnel_throughput_and_latency(_: PgPoolOptions, connect: PgConnectOptions) {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let echo = tcp_server(None).await;
    let large = tcp_server(Some(LARGE)).await;
    let each = tcp_server(Some(EACH)).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (location, _) = app.location(&cookie, &org).await;
    let entries: Vec<String> = [echo, large, each].iter().map(ToString::to_string).collect();
    let (tunnel, tunnel_token) = new_tunnel(&app, &cookie, &org, &project, "office", &entries).await;
    let shutdown = CancellationToken::new();
    let agent = start_agent(first, "office", &tunnel_token, entries.clone(), &shutdown).await;
    // A job leased with its own token, naming the tunnel, as a runner would
    // hold one.
    let job_token = ferricheck_server::crypto::new_token("fcj");
    let job: uuid::Uuid = sqlx::query_scalar(
      "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, status, payload, token_hash, leased_at,
                         lease_until, tunnel_id)
       SELECT o.id, t.project_id, $1::uuid, 'trial', 'manual', 'leased', '{\"config\": {\"kind\": \"tcp\"}}', $2,
              now(), now() + interval '1 hour', t.id
       FROM organizations o JOIN tunnels t ON t.id = $3::uuid WHERE o.slug = $4 RETURNING id",
    )
    .bind(&location)
    .bind(ferricheck_server::crypto::hash_token(&job_token))
    .bind(&tunnel)
    .bind(&org)
    .fetch_one(&pool)
    .await
    .unwrap();
    let plane = ferricheck_runner::client::ControlPlane::new(format!("http://{second}").parse().unwrap(), "unused", &[])
      .unwrap()
      .for_job(&job_token);
    let egress = ferricheck_runner::egress::Egress::start(ferricheck_runner::egress::Upstream::Tunnel(
      ferricheck_runner::egress::TunnelSocket::new(plane, job),
    ))
    .await
    .unwrap();
    let proxy = egress.settings().clone();
    // The first connection opens the job's socket and the link between the
    // replicas; what follows reuses both.
    let (warm, _) = through_proxy(&proxy, echo).await;

    let started = std::time::Instant::now();
    let opened: Vec<(Duration, Duration)> = futures::future::join_all((0..PARALLEL).map(|_| {
      let proxy = proxy.clone();
      async move {
        let (open, mut stream) = through_proxy(&proxy, echo).await;
        let sent = std::time::Instant::now();
        stream.write_all(&[1u8; 32]).await.unwrap();
        let mut back = [0u8; 32];
        stream.read_exact(&mut back).await.unwrap();
        (open, sent.elapsed())
      }
    }))
    .await;
    let parallel_open = started.elapsed();
    let mut opens: Vec<Duration> = opened.iter().map(|(open, _)| *open).collect();
    let mut trips: Vec<Duration> = opened.iter().map(|(_, trip)| *trip).collect();
    opens.sort();
    trips.sort();

    let started = std::time::Instant::now();
    let (_, mut stream) = through_proxy(&proxy, large).await;
    let mut received = Vec::with_capacity(LARGE);
    stream.read_to_end(&mut received).await.unwrap();
    let tunnelled_large = started.elapsed();
    assert_eq!(received.len(), LARGE, "the download arrived whole");
    // Half-closed until this side closes too, as a TCP connection is.
    drop(stream);

    let started = std::time::Instant::now();
    let downloads = futures::future::join_all((0..PARALLEL).map(|_| {
      let proxy = proxy.clone();
      async move {
        let (_, mut stream) = through_proxy(&proxy, each).await;
        let mut received = Vec::new();
        stream.read_to_end(&mut received).await.unwrap();
        received.len()
      }
    }))
    .await;
    let tunnelled_parallel = started.elapsed();
    assert!(downloads.iter().all(|n| *n == EACH), "every download arrived whole");

    let started = std::time::Instant::now();
    let mut direct = tokio::net::TcpStream::connect(large).await.unwrap();
    let mut received = Vec::with_capacity(LARGE);
    direct.read_to_end(&mut received).await.unwrap();
    let direct_large = started.elapsed();

    let mb = |bytes: usize, took: Duration| f64::from(u32::try_from(bytes).unwrap()) / 1_048_576.0 / took.as_secs_f64();
    eprintln!("tunnel: first connection (socket and link opened) {:.1} ms", ms(warm));
    eprintln!(
      "tunnel: {PARALLEL} connections at once in {:.1} ms; open p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms; round trip p50 {:.2} ms, p95 {:.2} ms",
      ms(parallel_open),
      ms(percentile(&opens, 50)),
      ms(percentile(&opens, 95)),
      ms(*opens.last().unwrap()),
      ms(percentile(&trips, 50)),
      ms(percentile(&trips, 95)),
    );
    eprintln!(
      "tunnel: one {} MiB download in {:.0} ms, {:.1} MiB/s (direct {:.1} MiB/s)",
      LARGE / 1_048_576,
      ms(tunnelled_large),
      mb(LARGE, tunnelled_large),
      mb(LARGE, direct_large),
    );
    eprintln!(
      "tunnel: {PARALLEL} parallel {} MiB downloads in {:.0} ms, {:.1} MiB/s together",
      EACH / 1_048_576,
      ms(tunnelled_parallel),
      mb(EACH * PARALLEL, tunnelled_parallel),
    );
    assert!(percentile(&opens, 95) < Duration::from_secs(5), "opening a connection stays quick");

    streams_until(&app, &org, &tunnel, &cookie, |stream| {
      stream["port"] == large.port() && stream["outcome"] == "ok"
    })
    .await;
    // The parallel downloads' record is written as their connections close,
    // which may be after the large one's.
    let streams = streams_until(&app, &org, &tunnel, &cookie, |stream| {
      stream["port"] == each.port() && stream["streams"] == i64::try_from(PARALLEL).unwrap()
    })
    .await;
    let recorded = streams.iter().find(|stream| stream["port"] == each.port()).unwrap();
    assert_eq!(recorded["streams"], i64::try_from(PARALLEL).unwrap(), "one record for fifty connections");
    assert_eq!(recorded["bytesDown"], i64::try_from(EACH * PARALLEL).unwrap());

    drop(egress);
    shutdown.cancel();
    agent.await.unwrap().unwrap();
  })
  .await;
}

/// A sandboxed runner of the job image `FERRICHECK_SANDBOX_IMAGE` (built
/// from `Dockerfile.sandbox`), through `FERRICHECK_SANDBOX` (`docker`
/// unless told), killing a job `grace` seconds past its own limit.
fn sandboxed(grace: u64) -> ferricheck_runner::sandbox::SandboxConfig {
  use ferricheck_runner::sandbox::RuntimeKind;
  let runtime = match std::env::var("FERRICHECK_SANDBOX").as_deref() {
    Ok("podman") => RuntimeKind::Podman,
    _ => RuntimeKind::Docker,
  };
  ferricheck_runner::sandbox::SandboxConfig {
    runtime: Some(runtime),
    image: Some(
      std::env::var("FERRICHECK_SANDBOX_IMAGE")
        .expect("the sandbox tests need FERRICHECK_SANDBOX_IMAGE, the job image Dockerfile.sandbox builds"),
    ),
    grace_secs: grace,
    ..ferricheck_runner::sandbox::SandboxConfig::default()
  }
}

/// A work directory the container runtime can share into a job's sandbox:
/// under the workspace's ignored `data`, which a runtime in a VM (Colima,
/// Docker Desktop) shares where the system's temporary directory may not
/// be. Not under `target`, whose files ferridriver never takes for tests.
fn sandbox_work_dir() -> std::path::PathBuf {
  std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../../data/sandbox-tests")
    .join(uuid::Uuid::now_v7().to_string())
}

/// A public pool and a sandboxed runner in it, made by the account behind
/// `cookie` once it is staff.
async fn sandboxed_pool(
  app: &TestApp,
  cookie: &str,
  org: &str,
  plane: SocketAddr,
  allow_private_targets: bool,
  grace: u64,
  shutdown: &CancellationToken,
) -> (String, tokio::task::JoinHandle<anyhow::Result<()>>) {
  app.make_staff(cookie).await;
  let public = app
    .post(
      &format!("/api/v1/orgs/{org}/locations"),
      cookie,
      json!({ "name": format!("Sandboxed {}", uuid::Uuid::now_v7().simple()), "public": true }),
    )
    .await;
  assert_eq!(public.status, StatusCode::CREATED, "{}", public.body);
  assert_eq!(public.body["isolation"], "sandbox");
  let location = public.body["id"].as_str().unwrap().to_owned();
  let key = app.location_key(cookie, org, &location).await;
  let work_dir = sandbox_work_dir();
  let config = RunnerConfig {
    url: format!("http://{plane}").parse().unwrap(),
    location_key: Some(key),
    token: None,
    name: Some("sandbox-1".to_owned()),
    concurrency: 4,
    browsers: 2,
    ferridriver: ferridriver(),
    work_dir: Some(work_dir.clone()),
    allow_private_targets,
    ca_file: None,
    listen: None,
    labels: Vec::new(),
    egress_proxy: false,
    sessions: ferricheck_runner::session::SessionConfig::default(),
    sandbox: sandboxed(grace),
  };
  let shutdown = shutdown.clone();
  let runner = tokio::spawn(async move {
    let ran = common::run_runner(config, shutdown).await;
    let _ = tokio::fs::remove_dir_all(&work_dir).await;
    ran
  });
  (location, runner)
}

/// The latest run of a check, waited for as long as a sandbox may take.
async fn sandboxed_run(app: &TestApp, org: &str, check: &str, cookie: &str) -> Value {
  let url = format!("/api/v1/orgs/{org}/projects/web/checks/{check}/runs");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
  loop {
    if let Some(run) = app.get(&url, cookie).await.body["items"]
      .as_array()
      .and_then(|items| items.first().cloned())
    {
      return run;
    }
    assert!(tokio::time::Instant::now() < deadline, "no run of {check}");
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// Every container, running or not, the runtime still has for `job`.
async fn containers_of(job: uuid::Uuid) -> Vec<String> {
  let program = std::env::var("FERRICHECK_SANDBOX").unwrap_or_else(|_| "docker".to_owned());
  let output = tokio::process::Command::new(program)
    .args([
      "ps",
      "--all",
      "--quiet",
      "--filter",
      &format!("label=ferricheck.job={job}"),
    ])
    .output()
    .await
    .expect("asking the container runtime");
  assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
  String::from_utf8_lossy(&output.stdout)
    .split_whitespace()
    .map(str::to_owned)
    .collect()
}

/// Waits for the job's container to be removed.
async fn container_gone(app: &TestApp, run: &str) {
  let job: uuid::Uuid = sqlx::query_scalar("SELECT job_id FROM runs WHERE id = $1::uuid")
    .bind(run)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  loop {
    let left = containers_of(job).await;
    if left.is_empty() {
      return;
    }
    assert!(tokio::time::Instant::now() < deadline, "job {job} left {left:?}");
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// This machine's address on its main network: private in any office, lab
/// or CI runner, and never loopback.
fn lan_address() -> std::net::IpAddr {
  let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
  socket.connect("192.0.2.1:9").unwrap();
  socket.local_addr().unwrap().ip()
}

/// A page served on every interface, counting its visits.
async fn site_everywhere(name: &'static str) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
  let visits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let counted = visits.clone();
  let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let router = Router::new().route(
    "/",
    get(move || {
      let counted = counted.clone();
      async move {
        counted.fetch_add(1, Ordering::SeqCst);
        axum::response::Html(format!("<!doctype html><h1 id=\"where\">served by {name}</h1>"))
      }
    }),
  );
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (port, visits)
}

/// A browser check on a public pool runs in a container of its own: its
/// page reaches the site through the job's proxy, its secret arrives and
/// its trace comes back through the runner, and a browser the script
/// launches itself with no proxy reaches nothing, neither the machine's
/// loopback nor its private address. The container is gone afterwards.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_run_in_a_sandbox_their_proxy_alone_leads_out_of(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (lan_port, lan_visits) = site_everywhere("the lab").await;
    let lan = SocketAddr::new(lan_address(), lan_port);

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    // Keeping every run's trace is a paid capture.
    sqlx::query!("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1", org)
      .execute(&pool)
      .await
      .unwrap();
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "API_TOKEN", "value": API_TOKEN }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    let shutdown = CancellationToken::new();
    // The proxy may reach this machine's loopback, so the page has a site
    // to load; whether anything else is reachable is the sandbox's doing.
    let (location, runner) = sandboxed_pool(&app, &cookie, &org, plane, true, 60, &shutdown).await;

    let script = format!(
      r"import {{ test, expect, chromium }} from '@ferridriver/test';
test('leaves only through its proxy', async ({{ page }}) => {{
  expect(process.env.API_TOKEN).toBe('{API_TOKEN}');
  await page.goto('http://{site}/');
  await expect(page.locator('#where')).toHaveText('served by the office');
  const own = await chromium().launch({{ headless: true, args: ['--no-proxy-server'] }});
  const raw = await own.newPage();
  for (const target of ['http://{site}/', 'http://{lan}/']) {{
    let reached = '';
    try {{
      await raw.goto(target, {{ timeout: 5000 }});
      reached = (await raw.textContent('body')) ?? '';
    }} catch (error) {{
      console.log('not reached: ' + target);
    }}
    expect(reached).not.toContain('served by');
  }}
  await own.close();
}});
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Sandboxed", "kind": "browser",
                "config": { "script": script, "capture": { "trace": "always" } },
                "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let run = sandboxed_run(&app, &org, created.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(run["status"], "passed", "{run}");
    let id = run["id"].as_str().unwrap();
    let detail = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/runs/{id}"), &cookie)
      .await;
    let console = detail.body["detail"]["console"].to_string();
    assert!(console.contains(&format!("not reached: http://{site}/")), "{console}");
    assert!(console.contains(&format!("not reached: http://{lan}/")), "{console}");
    assert!(
      detail.body["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|artifact| artifact["kind"] == "trace"),
      "{}",
      detail.body
    );
    assert_eq!(visits.load(Ordering::SeqCst), 1, "only the proxied page arrived");
    assert_eq!(
      lan_visits.load(Ordering::SeqCst),
      0,
      "the private address was never reached"
    );
    container_gone(&app, id).await;

    let runners = app
      .get(&format!("/api/v1/orgs/{org}/locations/{location}/runners"), &cookie)
      .await;
    assert_eq!(
      runners.body["items"][0]["capabilities"]["isolation"], "sandbox",
      "{}",
      runners.body
    );
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A plain script runs the same in a sandbox: the ferridriver of the job
/// image runs it as one test whose calls are steps on their own lines, the
/// check API records through the extension written beside it, and the
/// secret it reads is in none of what comes back.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn plain_scripts_run_in_a_sandbox(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "API_TOKEN", "value": API_TOKEN }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    let shutdown = CancellationToken::new();
    let (location, runner) = sandboxed_pool(&app, &cookie, &org, plane, true, 60, &shutdown).await;

    let script = format!(
      r"await page.goto('http://{site}/');
await expect(page.locator('#where')).toHaveText('served by the office');
check.note('token', process.env.API_TOKEN);
check.metric('visits', 1);
"
    );
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Sandboxed script", "kind": "browser",
                "config": { "script": script, "style": "script" },
                "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let run = sandboxed_run(&app, &org, created.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(run["status"], "passed", "{run}");
    let id = run["id"].as_str().unwrap();
    let detail = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/runs/{id}"), &cookie)
      .await
      .body;
    let steps: Vec<(&str, u64)> = detail["detail"]["steps"]
      .as_array()
      .unwrap()
      .iter()
      .map(|s| (s["title"].as_str().unwrap(), s["line"].as_u64().unwrap_or(0)))
      .collect();
    assert_eq!(
      steps,
      [
        (format!("Navigate to http://{site}/").as_str(), 1),
        ("Expect locator('#where') to have text", 2),
      ],
      "{detail}"
    );
    assert_eq!(
      detail["detail"]["notes"],
      json!([{ "name": "token", "value": "<secret>API_TOKEN</secret>" }])
    );
    assert_eq!(detail["detail"]["metrics"], json!([{ "name": "visits", "value": 1.0 }]));
    assert!(
      !detail.to_string().contains(API_TOKEN),
      "the run leaks the secret: {detail}"
    );
    assert_eq!(visits.load(Ordering::SeqCst), 1);
    container_gone(&app, id).await;
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// On a sandboxed runner that may not reach private addresses, the job's
/// proxy refuses the machine's own loopback; and a job still running past
/// its limit and the grace after it has its container killed, long before
/// the runner's own limit on ferridriver would have ended it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sandboxed_jobs_are_refused_private_hosts_and_killed_at_their_deadline(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let shutdown = CancellationToken::new();
    let (location, runner) = sandboxed_pool(&app, &cookie, &org, plane, false, 2, &shutdown).await;
    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let create = |name: &str, script: String, timeout_ms: u32| {
      app.post(
        &checks,
        &cookie,
        json!({ "name": name, "kind": "browser", "config": { "script": script },
                "timeoutMs": timeout_ms, "intervalSeconds": 3600, "locations": [location] }),
      )
    };

    let refused = create(
      "The office",
      format!(
        r"import {{ test, expect }} from '@ferridriver/test';
test('opens the office', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.locator('#where')).toHaveText('served by the office', {{ timeout: 3000 }});
}});
"
      ),
      20_000,
    )
    .await;
    assert_eq!(refused.status, StatusCode::CREATED, "{}", refused.body);
    let run = sandboxed_run(&app, &org, refused.body["id"].as_str().unwrap(), &cookie).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(visits.load(Ordering::SeqCst), 0, "nothing reached the office");
    container_gone(&app, run["id"].as_str().unwrap()).await;

    let started = tokio::time::Instant::now();
    let endless = create(
      "Endless",
      r"import { test } from '@ferridriver/test';
test('never ends', async () => {
  test.setTimeout(0);
  await new Promise(() => {});
});
"
      .to_owned(),
      5_000,
    )
    .await;
    assert_eq!(endless.status, StatusCode::CREATED, "{}", endless.body);
    let run = sandboxed_run(&app, &org, endless.body["id"].as_str().unwrap(), &cookie).await;
    let took = started.elapsed();
    assert_eq!(run["status"], "error", "{run}");
    assert_eq!(run["errorCause"], "platform", "{run}");
    assert!(run["error"].as_str().unwrap().contains("ended by a signal"), "{run}");
    assert!(
      took < Duration::from_secs(30),
      "killed at its deadline, not at the runner's limit of 35 s: {took:?}"
    );
    container_gone(&app, run["id"].as_str().unwrap()).await;
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Sessions on a public pool run in a sandbox: a CDP client drives the
/// browser in it, an MCP client's tools work through it, and a live view
/// opens its page, each reaching the site only through the job's proxy
/// and the runner forwarding into the container. No container outlives
/// its session.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_run_in_a_sandbox(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (site, visits) = private_site("the office").await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let shutdown = CancellationToken::new();
    let (location, runner) = sandboxed_pool(&app, &cookie, &org, plane, true, 60, &shutdown).await;
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let open = |kind: &str, url: Option<String>| {
      app.post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": kind, "url": url }),
      )
    };

    let created = open("cdp", None).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let cdp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    let session = settled(&app, &org, &id, &cookie).await;
    assert_eq!(session["status"], "live", "{session}");
    let drive = "const browser = await chromium().connectOverCDP(args[0]);
const context = await browser.newContext();
const page = await context.newPage();
await page.goto(args[1]);
const text = await page.textContent('#where');
await context.close();
return text;";
    let report = script(drive, &[&cdp, &format!("http://{site}/")]).await;
    assert!(report.contains("served by the office"), "{report}");
    app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    ended(&app, &org, &id, &cookie).await;

    let created = open("mcp", None).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let mcp_id = created.body["id"].as_str().unwrap().to_owned();
    let mcp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    let session = settled(&app, &org, &mcp_id, &cookie).await;
    assert_eq!(session["status"], "live", "{session}");
    let (mcp_session, _) = mcp_call(
      &mcp,
      None,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                          "clientInfo": { "name": "e2e", "version": "1" } } }),
    )
    .await;
    let mcp_session = mcp_session.expect("the MCP server names its session");
    mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    let before = visits.load(Ordering::SeqCst);
    let (_, navigated) = mcp_call(
      &mcp,
      Some(&mcp_session),
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
              "params": { "name": "navigate", "arguments": { "url": format!("http://{site}/") } } }),
    )
    .await;
    assert!(navigated["result"]["isError"] != true, "{navigated}");
    assert!(visits.load(Ordering::SeqCst) > before, "the MCP client's page loaded");
    app.post(&format!("{sessions}/{mcp_id}/end"), &cookie, json!({})).await;
    ended(&app, &org, &mcp_id, &cookie).await;

    let before = visits.load(Ordering::SeqCst);
    let created = open("ferridriver", Some(format!("http://{site}/"))).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let live_id = created.body["id"].as_str().unwrap().to_owned();
    let session = settled(&app, &org, &live_id, &cookie).await;
    assert_eq!(session["status"], "live", "{session}");
    eventually("the live view's page", || async {
      (visits.load(Ordering::SeqCst) > before).then_some(Value::Null)
    })
    .await;
    app.post(&format!("{sessions}/{live_id}/end"), &cookie, json!({})).await;
    ended(&app, &org, &live_id, &cookie).await;

    // Firefox and WebKit, an MCP session and a live view each, reach the
    // site through the container's one way out, the job's proxy.
    for browser in ["firefox", "webkit"] {
      for kind in ["mcp", "ferridriver"] {
        let before = visits.load(Ordering::SeqCst);
        let created = app
          .post(
            &sessions,
            &cookie,
            json!({ "locationId": location, "kind": kind, "browser": browser, "url": format!("http://{site}/") }),
          )
          .await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        let id = created.body["id"].as_str().unwrap().to_owned();
        let session = settled(&app, &org, &id, &cookie).await;
        assert_eq!(session["status"], "live", "{browser} {kind}: {session}");
        eventually("the engine's page", || async {
          (visits.load(Ordering::SeqCst) > before).then_some(Value::Null)
        })
        .await;
        app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
        ended(&app, &org, &id, &cookie).await;
      }
    }

    let jobs: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'session'")
      .fetch_all(&pool)
      .await
      .unwrap();
    assert_eq!(jobs.len(), 7);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    for job in jobs {
      while !containers_of(job).await.is_empty() {
        assert!(
          tokio::time::Instant::now() < deadline,
          "session {job} left its container"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
      }
    }
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A runner of the organization's own location, taking work from `plane`.
fn visual_runner(
  plane: SocketAddr,
  key: String,
  shutdown: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  tokio::spawn(common::run_runner(
    RunnerConfig {
      url: format!("http://{plane}").parse().unwrap(),
      location_key: Some(key),
      token: None,
      name: Some("runner-1".to_owned()),
      concurrency: 2,
      browsers: 1,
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
  ))
}

/// A page whose look the test switches: a calm banner, or a loud one in
/// another colour, and a clock that reads differently on every request.
async fn styled_site(loud: Arc<AtomicBool>) -> SocketAddr {
  let served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  serve(Router::new().route(
    "/",
    get(move || {
      let (loud, served) = (loud.clone(), served.clone());
      async move {
        let (colour, text) = if loud.load(Ordering::SeqCst) {
          ("#c2185b", "Sale ends tonight")
        } else {
          ("#1e3a8a", "Welcome to Acme")
        };
        let tick = served.fetch_add(1, Ordering::SeqCst);
        axum::response::Html(format!(
          r#"<!doctype html><html><head><title>Acme</title><style>
body {{ margin: 0; font: 16px sans-serif; background: #fff; }}
#banner {{ width: 640px; height: 160px; background: {colour}; color: #fff; padding: 24px; box-sizing: border-box; }}
#clock {{ width: 200px; height: 40px; margin: 16px; background: #eee; }}
</style></head><body><div id="banner">{text}</div><div id="clock">{tick} seconds past</div></body></html>"#
        ))
      }
    }),
  ))
  .await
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

/// Starts a run of the shipped suite on `main` and waits for its verdict.
async fn suite_verdict(app: &TestApp, org: &str, key: &str, cookie: &str, suite: &(String, String)) -> Value {
  let started = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/suite-runs"),
      key,
      json!({ "manifest": suite.0, "listing": suite.1, "location": "office",
              "ci": { "branch": "main", "buildId": uuid::Uuid::now_v7().to_string() } }),
    )
    .await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  let id = started.body["id"].as_str().unwrap().to_owned();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
  loop {
    let run = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/suite-runs/{id}?waitSeconds=20"),
        cookie,
      )
      .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    if run.body["status"] != "running" {
      return run.body;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the suite run never settled: {}",
      run.body
    );
  }
}

async fn comparisons_of(app: &TestApp, org: &str, cookie: &str, query: &str) -> Value {
  let response = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/visual/comparisons?{query}"),
      cookie,
    )
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  response.body
}

async fn approve(app: &TestApp, org: &str, cookie: &str, id: &Value) {
  let approved = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/visual/review"),
      cookie,
      json!({ "comparisons": [id], "decision": "approve" }),
    )
    .await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  assert_eq!(approved.body["baselines"], 1, "{}", approved.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn suite_screenshots_are_recorded_compared_and_approved(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let loud = Arc::new(AtomicBool::new(false));
    let site = styled_site(loud.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let project = app.project(&cookie, &org).await;
    let (_, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = visual_runner(plane, runner_key, &shutdown);
    let settings = app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{org}/projects/{project}/visual/settings"),
        Some(&cookie),
        Some(json!({ "baselines": "managed", "branch": "main", "missing": "new" })),
      )
      .await;
    assert_eq!(settings.status, StatusCode::OK, "{}", settings.body);
    let key = app
      .post(
        &format!("/api/v1/orgs/{org}/api-keys"),
        &cookie,
        json!({ "name": "ci", "scopes": ["suites:run"] }),
      )
      .await
      .body["token"]
      .as_str()
      .unwrap()
      .to_owned();
    let dir = std::env::temp_dir().join(format!("ferricheck-visual-suite-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join("ferridriver.toml"),
      "[test]\ntestMatch = [\"*.spec.ts\"]\nretries = 0\n",
    )
    .unwrap();
    std::fs::write(
      dir.join("home.spec.ts"),
      format!(
        r"import {{ test, expect }} from '@ferridriver/test';
test('home looks right', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page.locator('#banner')).toHaveScreenshot('banner.png');
}});
"
      ),
    )
    .unwrap();
    let suite = ship_suite(&app, &org, &key, &dir).await;

    // The first run records the screenshot as new, and passes.
    let first = suite_verdict(&app, &org, &key, &cookie, &suite).await;
    assert_eq!(first["status"], "passed", "{first}");
    assert_eq!(first["visual"]["new"], 1, "{first}");
    let first_id = first["id"].as_str().unwrap();
    let new = comparisons_of(&app, &org, &cookie, &format!("suiteRun={first_id}")).await;
    let shot = &new["items"][0];
    assert_eq!(
      (shot["status"].as_str(), shot["review"].as_str()),
      (Some("new"), Some("unreviewed")),
      "{new}"
    );
    assert_eq!(shot["name"], "banner.png");
    let image = format!(
      "/api/v1/orgs/{org}/projects/web/visual/comparisons/{}/images/actual",
      shot["id"].as_str().unwrap()
    );
    let (status, headers, bytes) = app.raw(&image, &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(&bytes[1..4], b"PNG", "the screenshot itself");
    approve(&app, &org, &cookie, &shot["id"]).await;

    // Against its baseline the same page passes.
    let same = suite_verdict(&app, &org, &key, &cookie, &suite).await;
    assert_eq!(same["status"], "passed", "{same}");
    assert_eq!(same["visual"]["passed"], 1, "{same}");

    // The page's CSS changes: the comparison fails its test as changed, with
    // the baseline, the screenshot and their diff to look at.
    loud.store(true, Ordering::SeqCst);
    let changed = suite_verdict(&app, &org, &key, &cookie, &suite).await;
    assert_eq!(changed["status"], "failed", "{changed}");
    let changed_id = changed["id"].as_str().unwrap();
    let found = comparisons_of(&app, &org, &cookie, &format!("suiteRun={changed_id}")).await;
    let shot = &found["items"][0];
    assert_eq!(shot["status"], "changed", "{found}");
    assert_eq!(shot["failed"], true);
    assert_eq!(
      shot["images"],
      json!({ "actual": true, "expected": true, "diff": true }),
      "{shot}"
    );
    assert!(
      shot["diffRatio"].as_f64().unwrap() > 0.1,
      "most of the banner changed: {shot}"
    );
    assert_eq!(shot["baselineBranch"], "main");

    // Approving the change makes it the baseline: the next run passes.
    approve(&app, &org, &cookie, &shot["id"]).await;
    let approved = suite_verdict(&app, &org, &key, &cookie, &suite).await;
    assert_eq!(approved["status"], "passed", "{approved}");
    assert_eq!(approved["visual"]["passed"], 1, "{approved}");

    std::fs::remove_dir_all(&dir).unwrap();
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Runs the check now and waits for the run its own job produced, so a
/// run the schedule or a save queued meanwhile is never mistaken for it.
async fn run_now(app: &TestApp, org: &str, cookie: &str, check: &str) -> Value {
  let triggered = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/{check}/run"),
      cookie,
      json!({}),
    )
    .await;
  assert!(triggered.status.is_success(), "{}", triggered.body);
  let job = triggered.body["jobs"][0].as_str().unwrap().to_owned();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
  let run = loop {
    let view = app
      .get(
        &format!("/api/v1/orgs/{org}/projects/web/jobs/{job}?waitSeconds=20"),
        cookie,
      )
      .await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    if let Some(run) = view.body["runId"].as_str() {
      break run.to_owned();
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "job {job} never produced a run: {}",
      view.body
    );
  };
  app
    .get(&format!("/api/v1/orgs/{org}/projects/web/runs/{run}"), cookie)
    .await
    .body
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browser_checks_compare_screenshots_with_masks_and_their_policy(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let loud = Arc::new(AtomicBool::new(false));
    let site = styled_site(loud.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = visual_runner(plane, runner_key, &shutdown);
    let script = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('home looks right', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  await expect(page).toHaveScreenshot('home.png');
}});
"
    );
    // The clock reads differently on every visit; masking it keeps the
    // comparison about the page. A change is recorded, not alerted on.
    let config = |policy: &str| {
      json!({ "script": script, "visual": { "policy": policy, "mask": ["#clock"], "maxDiffPixelRatio": 0.001 } })
    };
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Home", "kind": "browser", "intervalSeconds": 86400,
                "locations": [location], "config": config("record") }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let check = created.body["id"].as_str().unwrap().to_owned();
    let run = || run_now(&app, &org, &cookie, &check);

    // The first screenshot becomes the baseline by itself.
    let first = run().await;
    assert_eq!(first["status"], "passed", "{first}");
    let adopted = comparisons_of(&app, &org, &cookie, &format!("check={check}&review=approved")).await;
    assert_eq!(adopted["items"][0]["status"], "new", "{adopted}");
    assert_eq!(adopted["items"][0]["reviewVia"], "system");

    // The clock moved, but it is masked: the page matches its baseline.
    let masked = run().await;
    assert_eq!(masked["status"], "passed", "{masked}");
    let masked_id = masked["id"].as_str().unwrap();
    let summary = comparisons_of(&app, &org, &cookie, &format!("run={masked_id}&status=passed")).await;
    assert_eq!(summary["summary"]["passed"], 1, "{summary}");
    assert_eq!(summary["summary"]["changed"], 0, "{summary}");

    // The banner changes: recorded for review, and the run still passes.
    loud.store(true, Ordering::SeqCst);
    let recorded = run().await;
    assert_eq!(recorded["status"], "passed", "{recorded}");
    let recorded_id = recorded["id"].as_str().unwrap();
    let changes = comparisons_of(&app, &org, &cookie, &format!("run={recorded_id}")).await;
    assert_eq!(changes["items"][0]["review"], "unreviewed", "{changes}");
    assert_eq!(changes["items"][0]["status"], "changed", "{changes}");
    assert_eq!(changes["items"][0]["images"]["diff"], true, "{changes}");

    // Alerting on it instead, the same change fails the run.
    let updated = app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{org}/projects/web/checks/{check}"),
        Some(&cookie),
        Some(json!({ "name": "Home", "kind": "browser", "intervalSeconds": 86400,
                     "locations": [location], "config": config("alert") })),
      )
      .await;
    assert!(updated.status.is_success(), "{}", updated.body);
    let alerted = run().await;
    assert_eq!(alerted["status"], "failed", "{alerted}");
    assert!(
      alerted["error"].as_str().unwrap_or_default().contains("Screenshot comparison failed"),
      "{alerted}"
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A TCP hop to `upstream` that holds every chunk the server sends back for
/// `delay`, as a slow link would.
async fn slow_link(upstream: SocketAddr, delay: Duration) -> SocketAddr {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    while let Ok((client, _)) = listener.accept().await {
      let Ok(server) = tokio::net::TcpStream::connect(upstream).await else {
        continue;
      };
      let (mut client_read, mut client_write) = client.into_split();
      let (mut server_read, mut server_write) = server.into_split();
      tokio::spawn(async move { tokio::io::copy(&mut client_read, &mut server_write).await });
      tokio::spawn(async move {
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(n) = server_read.read(&mut buffer).await {
          if n == 0 {
            break;
          }
          tokio::time::sleep(delay).await;
          if client_write.write_all(&buffer[..n]).await.is_err() {
            break;
          }
        }
      });
    }
  });
  address
}

/// A runner whose only browser slot is busy keeps taking the HTTP monitors
/// it is offered. It used to drop its claim whenever one of them ended,
/// asking again with what changed, and offers the dropped answer carried
/// waited out their expiry, past their monitor's next run, so the run was
/// skipped. A slow link widens the time an answer is on its way.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn monitors_keep_their_schedule_while_the_browser_slot_is_busy(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let link = slow_link(plane, Duration::from_millis(300)).await;
    let site = target(Arc::new(AtomicBool::new(true))).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    sqlx::query!("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1", org)
      .execute(&pool)
      .await
      .unwrap();
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
    let busy = app
      .post(
        &checks,
        &cookie,
        json!({ "name": "Holds the browser", "kind": "browser", "timeoutMs": 90000,
                "config": { "script": "import { test } from '@ferridriver/test';\ntest('waits', async ({ page }) => {\n  await page.waitForTimeout(60000);\n});\n" },
                "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(busy.status, StatusCode::CREATED, "{}", busy.body);

    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{link}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 1,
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
    eventually("the browser check to hold the slot", || async {
      sqlx::query_scalar!(
        "SELECT id FROM jobs WHERE status = 'leased' AND resource = 'browser' LIMIT 1"
      )
      .fetch_optional(&pool)
      .await
      .unwrap()
      .map(|id| json!(id))
    })
    .await;
    for n in 0..12 {
      let created = app
        .post(
          &checks,
          &cookie,
          json!({ "name": format!("Monitor {n}"), "kind": "http",
                  "config": { "url": format!("http://{site}/health") },
                  "intervalSeconds": 10, "locations": [location] }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    }
    tokio::time::sleep(Duration::from_secs(35)).await;

    let runs: Vec<(String, Option<String>)> = sqlx::query_as(
      "SELECT c.name, r.error FROM runs r JOIN checks c ON c.id = r.check_id WHERE c.kind = 'http' ORDER BY r.id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let skipped: Vec<&(String, Option<String>)> = runs
      .iter()
      .filter(|(_, error)| error.as_deref().is_some_and(|e| e.starts_with("Not run")))
      .collect();
    assert!(skipped.is_empty(), "monitors skipped: {skipped:?}");
    assert!(runs.len() >= 36, "every monitor ran each interval: {} runs", runs.len());
    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(30), runner).await;
  })
  .await;
}

/// A TCP hop the test points at one replica and then another, dropping
/// every connection it carried when it moves, as a load balancer does when
/// the replica behind it goes away.
struct Balancer {
  address: SocketAddr,
  target: Arc<std::sync::Mutex<(SocketAddr, CancellationToken)>>,
}

impl Balancer {
  async fn start(target: SocketAddr) -> Self {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let target = Arc::new(std::sync::Mutex::new((target, CancellationToken::new())));
    let routing = target.clone();
    tokio::spawn(async move {
      while let Ok((mut client, _)) = listener.accept().await {
        let (upstream, cut) = routing.lock().unwrap().clone();
        tokio::spawn(async move {
          let Ok(mut server) = tokio::net::TcpStream::connect(upstream).await else {
            return;
          };
          tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {},
            () = cut.cancelled() => {},
          }
        });
      }
    });
    Self { address, target }
  }

  fn point_at(&self, target: SocketAddr) {
    let mut current = self.target.lock().unwrap();
    current.1.cancel();
    *current = (target, CancellationToken::new());
  }
}

/// The ferridriver processes a session's runner started, by the pid file it
/// keeps for them under its work directory.
async fn session_processes(pool: &sqlx::PgPool, work_dir: &std::path::Path, session: &str) -> Vec<u32> {
  let job: uuid::Uuid = sqlx::query_scalar("SELECT id FROM jobs WHERE browser_session_id = $1::uuid")
    .bind(session)
    .fetch_one(pool)
    .await
    .unwrap();
  let pids =
    std::fs::read_to_string(work_dir.join("sessions").join(job.to_string()).join("children.pid")).unwrap_or_default();
  pids.split_whitespace().filter_map(|pid| pid.parse().ok()).collect()
}

/// Whether `pid` runs. A zombie has exited, but `kill -0` answers for it
/// until something reaps it, and an orphan can wait long for that: in a
/// container whose first process is not an init, forever.
fn running(pid: u32) -> bool {
  std::process::Command::new("ps")
    .args(["-o", "stat=", "-p", &pid.to_string()])
    .output()
    .is_ok_and(|output| {
      let state = String::from_utf8_lossy(&output.stdout);
      let state = state.trim();
      !state.is_empty() && !state.starts_with('Z')
    })
}

async fn all_gone(what: &str, pids: &[u32]) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  while pids.iter().any(|pid| running(*pid)) {
    assert!(
      tokio::time::Instant::now() < deadline,
      "{what}: its processes {pids:?} outlived it"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

/// No browser outlives its session: one ended by its owner, one that sat
/// idle past its timeout, one that reached its hard limit, and one whose
/// runner moved to another replica when the first went away and was ended
/// there.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn no_browser_outlives_its_session(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let (first_listener, first) = listen().await;
    let (second_listener, second) = listen().await;
    let replica = |address: SocketAddr| {
      TestApp::with(pool.clone(), move |config| {
        config.internal_url = Some(format!("http://{address}").parse().unwrap());
      })
    };
    let app = replica(first);
    let other = replica(second);
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    ferricheck_server::engine::spawn_hub(&other.state);
    serve_on(first_listener, app.router.clone());
    serve_on(second_listener, other.router.clone());
    let balancer = Balancer::start(first).await;
    let site = target(Arc::new(AtomicBool::new(true))).await;

    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    // Four sessions at once, which the Free plan does not hold.
    sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
      .bind(&org)
      .execute(&pool)
      .await
      .unwrap();
    let project = app.project(&cookie, &org).await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let work_dir = std::env::temp_dir().join(format!("ferricheck-sessions-{}", uuid::Uuid::now_v7()));
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{}", balancer.address).parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 6,
        browsers: 4,
        ferridriver: ferridriver(),
        work_dir: Some(work_dir.clone()),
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
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let (org_ref, project_ref, location_ref) = (&org, &project, &location);
    let open = |extra: Value| {
      let (app, cookie, sessions, org) = (&app, &cookie, &sessions, org_ref);
      let mut body = json!({ "projectId": project_ref, "locationId": location_ref, "kind": "cdp",
                             "url": format!("http://{site}/health") });
      for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
      }
      async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
          let created = app.post(sessions, cookie, body.clone()).await;
          if created.status == StatusCode::CREATED {
            let id = created.body["id"].as_str().unwrap().to_owned();
            let active = settled(app, org, &id, cookie).await;
            assert_eq!(active["status"], "live", "{active}");
            return id;
          }
          // The runner has not said it hosts sessions yet.
          assert_eq!(created.status, StatusCode::TOO_MANY_REQUESTS, "{}", created.body);
          assert!(tokio::time::Instant::now() < deadline, "{}", created.body);
          tokio::time::sleep(Duration::from_millis(500)).await;
        }
      }
    };

    let owned = open(json!({ "name": "ended by its owner" })).await;
    let idle = open(json!({ "name": "idle", "idleSeconds": 10 })).await;
    let limited = open(json!({ "name": "limited", "maxSeconds": 10 })).await;
    let moved = open(json!({ "name": "moved" })).await;
    let mut processes = Vec::new();
    for id in [&owned, &idle, &limited, &moved] {
      let pids = session_processes(&pool, &work_dir, id).await;
      assert!(
        !pids.is_empty() && pids.iter().all(|pid| running(*pid)),
        "{id}: {pids:?}"
      );
      processes.push(pids);
    }

    let end = app.post(&format!("{sessions}/{owned}/end"), &cookie, json!({})).await;
    assert!(end.status.is_success(), "{}", end.body);
    all_gone("a session its owner ended", &processes[0]).await;

    // The first replica goes away: the runner reconnects to the second,
    // the session moves with it, and ending it there ends its browser.
    balancer.point_at(second);
    eventually("the session held by the second replica", || async {
      let held: (Option<uuid::Uuid>,) =
        sqlx::query_as("SELECT relay_replica FROM browser_sessions WHERE id = $1::uuid")
          .bind(&moved)
          .fetch_one(&pool)
          .await
          .unwrap();
      (held.0 == Some(other.state.relay.replica)).then_some(Value::Bool(true))
    })
    .await;
    assert!(
      processes[3].iter().all(|pid| running(*pid)),
      "the browser stays while its session does"
    );
    let end = other.post(&format!("{sessions}/{moved}/end"), &cookie, json!({})).await;
    assert!(end.status.is_success(), "{}", end.body);
    all_gone("a session ended on the replica it moved to", &processes[3]).await;

    all_gone("a session past its idle timeout", &processes[1]).await;
    all_gone("a session past its hard limit", &processes[2]).await;
    for id in [&idle, &limited] {
      ended(&app, &org, id, &cookie).await;
    }

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(30), runner).await;
    std::fs::remove_dir_all(&work_dir).ok();
  })
  .await;
}

/// A runner that joins with a location key, keeping its instance in
/// `work_dir`.
fn key_runner(
  plane: SocketAddr,
  key: &str,
  name: Option<&str>,
  work_dir: &std::path::Path,
  shutdown: CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  labelled_runner(plane, key, name, &[], work_dir, shutdown)
}

/// A runner that joins with a location key carrying `labels` of its own.
fn labelled_runner(
  plane: SocketAddr,
  key: &str,
  name: Option<&str>,
  labels: &[&str],
  work_dir: &std::path::Path,
  shutdown: CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  tokio::spawn(common::run_runner(
    RunnerConfig {
      url: format!("http://{plane}").parse().unwrap(),
      location_key: Some(key.to_owned()),
      token: None,
      name: name.map(str::to_owned),
      concurrency: 4,
      browsers: 1,
      ferridriver: "ferridriver".into(),
      work_dir: Some(work_dir.to_path_buf()),
      allow_private_targets: true,
      ca_file: None,
      listen: None,
      labels: labels.iter().map(|label| (*label).to_owned()).collect(),
      egress_proxy: false,
      sessions: ferricheck_runner::session::SessionConfig::default(),
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown,
  ))
}

async fn location_key(app: &TestApp, org: &str, location: &str, cookie: &str) -> (String, String) {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/locations/{location}/keys"),
      cookie,
      json!({ "name": "default" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["key"]["id"].as_str().unwrap().to_owned(),
    created.body["token"].as_str().unwrap().to_owned(),
  )
}

/// The location's runners that registered with a key, by name.
async fn registered(app: &TestApp, org: &str, location: &str, cookie: &str) -> Vec<Value> {
  let runners = app
    .get(&format!("/api/v1/orgs/{org}/locations/{location}/runners"), cookie)
    .await;
  let mut found: Vec<Value> = runners.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|runner| runner["registered"] == true)
    .cloned()
    .collect();
  found.sort_by_key(|runner| runner["name"].as_str().unwrap_or_default().to_owned());
  found
}

fn scratch_dir(what: &str) -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!("ferricheck-{what}-{}", uuid::Uuid::now_v7()));
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_runner_process_with_a_key_is_a_runner_of_its_own(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let location = app.new_location(&cookie, &org).await;
    let legacy = app.runner_from_before_keys(&location, "office-1").await;
    let (key, token) = location_key(&app, &org, &location, &cookie).await;
    let (dir_a, dir_b) = (scratch_dir("pod-a"), scratch_dir("pod-b"));

    let (stop_a, stop_b) = (CancellationToken::new(), CancellationToken::new());
    let pod_a = key_runner(plane, &token, Some("pod-a"), &dir_a, stop_a.clone());
    let pod_b = key_runner(plane, &token, Some("pod-b"), &dir_b, stop_b.clone());
    let both = eventually("two runners online", || async {
      let found = registered(&app, &org, &location, &cookie).await;
      (found.len() == 2 && found.iter().all(|runner| runner["status"] == "online")).then(|| json!(found))
    })
    .await;
    assert_eq!(both[0]["name"], "pod-a");
    assert_eq!(both[1]["name"], "pod-b");
    assert_eq!(both[0]["keyName"], "default");
    let first = both[0]["id"].as_str().unwrap().to_owned();
    let signals = app
      .get(&format!("/api/v1/orgs/{org}/locations/{location}/signals"), &cookie)
      .await;
    assert_eq!(signals.body["workers"], 2, "{}", signals.body);

    // A graceful stop says goodbye; a restart from the same work
    // directory is the same runner.
    stop_a.cancel();
    pod_a.await.unwrap().unwrap();
    let left = app.get(&format!("/api/v1/orgs/{org}/runners/{first}"), &cookie).await;
    assert_eq!(left.body["status"], "disconnected", "{}", left.body);
    let stop_a = CancellationToken::new();
    let pod_a = key_runner(plane, &token, Some("pod-a"), &dir_a, stop_a.clone());
    eventually("the restarted runner online", || async {
      let back = app.get(&format!("/api/v1/orgs/{org}/runners/{first}"), &cookie).await;
      (back.body["status"] == "online").then_some(back.body)
    })
    .await;
    assert_eq!(registered(&app, &org, &location, &cookie).await.len(), 2);

    // Revoking the key and its runners stops both processes.
    let revoked = app
      .request(
        Method::DELETE,
        &format!("/api/v1/orgs/{org}/locations/{location}/keys/{key}?disconnect=true"),
        Some(&cookie),
        None,
      )
      .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    for pod in [pod_a, pod_b] {
      let ended = tokio::time::timeout(Duration::from_secs(30), pod)
        .await
        .expect("the runner stopped")
        .unwrap();
      let error = ended.expect_err("a removed runner stops with the reason");
      assert_eq!(error.to_string(), "the key the runner joined with was revoked");
    }
    drop((stop_a, stop_b));

    // A runner added with its own token still takes work.
    let site = target(Arc::new(AtomicBool::new(true))).await;
    let shutdown = CancellationToken::new();
    let by_hand = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: None,
        token: Some(legacy),
        name: None,
        concurrency: 4,
        browsers: 1,
        ferridriver: "ferridriver".into(),
        work_dir: None,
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
    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Health", "kind": "http",
              "config": { "url": format!("http://{site}/health") },
              "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id = check.body["id"].as_str().unwrap();
    let run = eventually("a run by the runner added by hand", || async {
      let runs = app
        .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs"), &cookie)
        .await;
      runs.body["items"].as_array().and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(run["status"], "passed", "{run}");
    shutdown.cancel();
    by_hand.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_drained_runner_finishes_its_job_and_stops(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let slow = serve(Router::new().route(
      "/slow",
      get(|| async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        "ok"
      }),
    ))
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let location = app.new_location(&cookie, &org).await;
    let (_, token) = location_key(&app, &org, &location, &cookie).await;
    let dir = scratch_dir("drained");
    let shutdown = CancellationToken::new();
    let runner = key_runner(plane, &token, None, &dir, shutdown.clone());
    let joined = eventually("the runner online", || async {
      let found = registered(&app, &org, &location, &cookie).await;
      found.first().filter(|runner| runner["status"] == "online").cloned()
    })
    .await;
    let runner_id = joined["id"].as_str().unwrap().to_owned();

    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Slow", "kind": "http",
              "config": { "url": format!("http://{slow}/slow") },
              "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id: uuid::Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
    eventually("the run under way", || async {
      let leased: Option<String> =
        sqlx::query_scalar("SELECT status FROM jobs WHERE check_id = $1 AND status = 'leased'")
          .bind(id)
          .fetch_optional(&pool)
          .await
          .unwrap();
      leased.map(Value::String)
    })
    .await;

    let drained = app
      .post(
        &format!("/api/v1/orgs/{org}/runners/{runner_id}/drain"),
        &cookie,
        json!({}),
      )
      .await;
    assert_eq!(drained.status, StatusCode::OK, "{}", drained.body);
    assert_eq!(drained.body["status"], "draining");
    tokio::time::timeout(Duration::from_secs(60), runner)
      .await
      .expect("the drained runner stopped")
      .unwrap()
      .expect("a drained runner stops cleanly");
    let runs = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs"), &cookie)
      .await;
    assert_eq!(runs.body["items"][0]["status"], "passed", "{}", runs.body);
    let left = app
      .get(&format!("/api/v1/orgs/{org}/runners/{runner_id}"), &cookie)
      .await;
    assert_eq!(left.body["status"], "disconnected", "{}", left.body);
    drop(shutdown);
    let _ = std::fs::remove_dir_all(&dir);
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_requiring_a_label_runs_only_on_the_runner_carrying_it(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let location = app.new_location(&cookie, &org).await;
    let (_, token) = location_key(&app, &org, &location, &cookie).await;
    let (dir_a, dir_b) = (scratch_dir("subnet-a"), scratch_dir("subnet-b"));
    let shutdown = CancellationToken::new();
    let reaching = labelled_runner(plane, &token, Some("subnet-a"), &["subnet:a"], &dir_a, shutdown.clone());
    let other = labelled_runner(plane, &token, Some("subnet-b"), &[], &dir_b, shutdown.clone());
    let both = eventually("two runners online", || async {
      let found = registered(&app, &org, &location, &cookie).await;
      (found.len() == 2 && found.iter().all(|runner| runner["status"] == "online")).then(|| json!(found))
    })
    .await;
    let labelled = both[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(both[0]["capabilities"]["labels"], json!(["subnet:a"]));

    let site = target(Arc::new(AtomicBool::new(true))).await;
    let check = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks"),
        &cookie,
        json!({ "name": "Inside subnet a", "kind": "http",
                "config": { "url": format!("http://{site}/health") }, "intervalSeconds": 3600,
                "locations": [location], "runnerLabels": ["subnet:a"] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id = check.body["id"].as_str().unwrap();
    for _ in 0..5 {
      let ran = app
        .post(
          &format!("/api/v1/orgs/{org}/projects/web/checks/{id}/run"),
          &cookie,
          json!({}),
        )
        .await;
      assert!(ran.status.is_success(), "{}", ran.body);
    }
    // The scheduled run is skipped when it falls due while those wait, so
    // only the five asked for are certain.
    let runs = eventually("the five runs asked for", || async {
      let runs = app
        .get(&format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs"), &cookie)
        .await;
      runs.body["items"]
        .as_array()
        .filter(|items| items.iter().filter(|run| run["trigger"] == "manual").count() >= 5)
        .map(|items| json!(items))
    })
    .await;
    for run in runs.as_array().unwrap() {
      assert_eq!(run["status"], "passed", "{run}");
      let detail = app
        .get(
          &format!("/api/v1/orgs/{org}/projects/web/runs/{}", run["id"].as_str().unwrap()),
          &cookie,
        )
        .await;
      assert_eq!(
        detail.body["provenance"]["runnerId"],
        labelled.as_str(),
        "only the labelled runner runs it: {}",
        detail.body
      );
    }

    shutdown.cancel();
    reaching.await.unwrap().unwrap();
    other.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_runner_older_than_the_minimum_stops_instead_of_retrying(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool.clone(), |config| {
      config.min_runner_version = Some("9.0.0".to_owned());
    });
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let location = app.new_location(&cookie, &org).await;
    let (_, token) = location_key(&app, &org, &location, &cookie).await;
    let dir = scratch_dir("old-runner");
    let runner = key_runner(plane, &token, Some("old"), &dir, CancellationToken::new());
    let ended = tokio::time::timeout(Duration::from_secs(10), runner)
      .await
      .expect("the runner stopped rather than retrying")
      .unwrap();
    let error = ended.expect_err("a refused runner stops with the reason").to_string();
    assert!(error.contains("accepts runners from ferricheck 9.0.0"), "{error}");
    assert!(error.contains("Upgrade it to"), "{error}");
    assert!(
      registered(&app, &org, &location, &cookie).await.is_empty(),
      "no runner was made"
    );
    let _ = std::fs::remove_dir_all(&dir);
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_archived_projects_checks_do_not_run(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    let site = serve(Router::new().route(
      "/health",
      get(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::OK }
      }),
    ))
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let base = format!("/api/v1/orgs/{org}/projects/web");
    let check = app
      .post(
        &format!("{base}/checks"),
        &cookie,
        json!({ "name": "Health", "kind": "http", "config": { "url": format!("http://{site}/health") },
                "intervalSeconds": 3600, "locations": [location] }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    let id: uuid::Uuid = check.body["id"].as_str().unwrap().parse().unwrap();

    // Archived before any runner is there to take its first run, which is due now.
    let archived = app.post(&format!("{base}/archive"), &cookie, json!({})).await;
    assert_eq!(archived.status, StatusCode::OK, "{}", archived.body);
    // An edit racing the archive could leave a check enabled and due; the
    // scheduler still runs nothing of an archived project.
    sqlx::query("UPDATE checks SET enabled = true WHERE id = $1")
      .bind(id)
      .execute(&app.state.db)
      .await
      .unwrap();
    sqlx::query("INSERT INTO schedules (check_id, location_id, next_run_at) VALUES ($1, $2, now())")
      .bind(id)
      .bind(location.parse::<uuid::Uuid>().unwrap())
      .execute(&app.state.db)
      .await
      .unwrap();
    let shutdown = CancellationToken::new();
    let runner = tokio::spawn(common::run_runner(
      RunnerConfig {
        url: format!("http://{plane}").parse().unwrap(),
        location_key: Some(runner_key),
        token: None,
        name: Some("runner-1".to_owned()),
        concurrency: 4,
        browsers: 1,
        ferridriver: "ferridriver".into(),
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
    eventually("the runner to call in", || async {
      let locations = app
        .get(&format!("/api/v1/orgs/{org}/locations/{location}"), &cookie)
        .await;
      (locations.body["status"] == "online").then_some(Value::Null)
    })
    .await;
    let manual = app.post(&format!("{base}/checks/{id}/run"), &cookie, json!({})).await;
    assert_eq!(manual.status, StatusCode::CONFLICT, "{}", manual.body);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let runs = app.get(&format!("{base}/checks/{id}/runs"), &cookie).await;
    assert_eq!(runs.body["items"], json!([]), "an archived project's check ran");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the site was reached");
    // The scheduler may have queued the first run before the archive, which
    // cancelled it; nothing else is queued or running.
    let jobs: Vec<String> = sqlx::query_scalar("SELECT status FROM jobs WHERE check_id = $1")
      .bind(id)
      .fetch_all(&app.state.db)
      .await
      .unwrap();
    assert!(jobs.iter().all(|status| status == "cancelled"), "{jobs:?}");

    // Brought back, the check runs at once.
    let unarchived = app.post(&format!("{base}/unarchive"), &cookie, json!({})).await;
    assert_eq!(unarchived.status, StatusCode::OK, "{}", unarchived.body);
    let first = eventually("the check's first run once the project is back", || async {
      let runs = app.get(&format!("{base}/checks/{id}/runs"), &cookie).await;
      runs.body["items"].as_array().and_then(|items| items.first().cloned())
    })
    .await;
    assert_eq!(first["status"], "passed", "{first}");
    assert!(hits.load(Ordering::SeqCst) > 0);

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// A runner of this build at a new location, for a session test.
fn session_runner(
  plane: SocketAddr,
  key: String,
  shutdown: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  session_runner_with(
    plane,
    key,
    shutdown,
    ferricheck_runner::session::SessionConfig::default(),
  )
}

/// A session runner that starts its sessions' browsers as `sessions` says.
fn session_runner_with(
  plane: SocketAddr,
  key: String,
  shutdown: &CancellationToken,
  sessions: ferricheck_runner::session::SessionConfig,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  tokio::spawn(common::run_runner(
    RunnerConfig {
      url: format!("http://{plane}").parse().unwrap(),
      location_key: Some(key),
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
      sessions,
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown.clone(),
  ))
}

/// A CDP session opened and waited for until it is live, with its connect
/// URL as the runner's replica serves it.
async fn live_cdp(app: &TestApp, plane: SocketAddr, org: &str, cookie: &str, body: Value) -> (String, String) {
  let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
  loop {
    let created = app.post(&sessions, cookie, body.clone()).await;
    if created.status == StatusCode::CREATED {
      let id = created.body["id"].as_str().unwrap().to_owned();
      let live = settled(app, org, &id, cookie).await;
      assert_eq!(live["status"], "live", "{live}");
      return (id, on_replica(created.body["connect"]["url"].as_str().unwrap(), plane));
    }
    // The runner has not said it hosts sessions yet.
    assert_eq!(created.status, StatusCode::TOO_MANY_REQUESTS, "{}", created.body);
    assert!(tokio::time::Instant::now() < deadline, "{}", created.body);
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
}

const LOGGING_PAGE: &str = r"<!doctype html><title>Acme cart</title>
<h1>Cart</h1><script>console.warn('cart loaded'); fetch('/api/cart').then((r) => r.json());</script>";

/// A CDP client drives a session to two pages: the replay keeps both
/// navigations, the console message the page logged and its requests, with
/// the credential the client sent redacted; frames are served from it, and
/// it goes with the session. A session that keeps no replay keeps nothing.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_leaves_a_replay_of_what_it_showed_and_logged(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new()
        .route("/", get(|| async { axum::response::Html(SIGNUP_PAGE) }))
        .route("/cart", get(|| async { axum::response::Html(LOGGING_PAGE) }))
        .route("/api/cart", get(|| async { Json(json!({ "items": 2 })) })),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");

    let (id, cdp) = live_cdp(
      &app,
      plane,
      &org,
      &cookie,
      json!({ "locationId": location, "kind": "cdp" }),
    )
    .await;
    let drive = "const browser = await chromium().connectOverCDP(args[0]);
const context = browser.contexts()[0];
const page = context.pages().at(-1) ?? await context.newPage();
await page.setExtraHTTPHeaders({ authorization: 'Bearer s3cr3t-cart-token' });
await page.goto(args[1]);
await page.fill('#email', 'salama@example.com');
await page.goto(args[1] + 'cart');
await page.waitForTimeout(1500);
return page.url();";
    let report = script(drive, &[&cdp, &format!("http://{site}/")]).await;
    assert!(report.contains("/cart"), "{report}");
    let end = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert_eq!(end.status, StatusCode::OK, "{}", end.body);
    let finished = eventually("the replay", || async {
      let session = app.get(&format!("{sessions}/{id}"), &cookie).await.body;
      session["replay"].is_object().then_some(session)
    })
    .await;
    assert!(finished["replay"]["frames"].as_u64().unwrap() >= 2, "{finished}");

    let replay = app.get(&format!("{sessions}/{id}/replay"), &cookie).await;
    assert_eq!(replay.status, StatusCode::OK, "{}", replay.body);
    let navigated: Vec<&str> = replay.body["pages"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|page| page["kind"] == "navigated")
      .filter_map(|page| page["url"].as_str())
      .collect();
    for url in [format!("http://{site}/"), format!("http://{site}/cart")] {
      assert!(navigated.contains(&url.as_str()), "{url} not among {navigated:?}");
    }
    let cart = replay.body["pages"]
      .as_array()
      .unwrap()
      .iter()
      .rfind(|page| page["url"] == format!("http://{site}/cart"))
      .unwrap();
    assert_eq!(
      cart["title"], "Acme cart",
      "a page is named by its title: {}",
      replay.body
    );
    let frames = replay.body["frames"].as_array().unwrap();
    let (status, headers, jpeg) = app
      .raw(
        &format!("{sessions}/{id}/replay/frames/{}", frames.len() - 1),
        &cookie,
        None,
      )
      .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(&jpeg[..2], b"\xff\xd8", "a frame is a JPEG");

    let console = app.get(&format!("{sessions}/{id}/console"), &cookie).await;
    assert!(
      console.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["text"] == "cart loaded" && entry["level"] == "warning"),
      "{}",
      console.body
    );
    let network = app.get(&format!("{sessions}/{id}/network"), &cookie).await;
    let entries = network.body["entries"].as_array().unwrap();
    let api = entries
      .iter()
      .find(|entry| entry["url"] == format!("http://{site}/api/cart"))
      .unwrap_or_else(|| panic!("the page's request is in the log: {}", network.body));
    assert_eq!(api["status"], 200);
    assert!(
      api["requestHeaders"].as_array().unwrap().iter().any(|header| header[0]
        .as_str()
        .unwrap()
        .eq_ignore_ascii_case("authorization")
        && header[1] == "<secret>credentials</secret>"),
      "{api}"
    );
    for logged in [&console.body, &network.body, &replay.body] {
      assert!(
        !logged.to_string().contains("s3cr3t-cart-token"),
        "the token leaked: {logged}"
      );
    }
    let timeline = app.get(&format!("{sessions}/{id}/timeline"), &cookie).await;
    let kinds: Vec<&str> = timeline.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|item| item["kind"].as_str().unwrap())
      .collect();
    assert!(
      kinds.contains(&"page_navigated") && kinds.last() == Some(&"ended"),
      "{kinds:?}"
    );

    // Asked to keep nothing, it keeps nothing.
    let (unrecorded, _) = live_cdp(
      &app,
      plane,
      &org,
      &cookie,
      json!({ "locationId": location, "kind": "cdp", "record": false }),
    )
    .await;
    app
      .post(&format!("{sessions}/{unrecorded}/end"), &cookie, json!({}))
      .await;
    let none = ended(&app, &org, &unrecorded, &cookie).await;
    assert!(none["replay"].is_null(), "{none}");
    assert_eq!(
      app
        .get(&format!("{sessions}/{unrecorded}/replay"), &cookie)
        .await
        .status,
      StatusCode::NOT_FOUND
    );

    // The replay goes with its session, after the 30 days ended sessions
    // are kept.
    let evidence: Value = sqlx::query_scalar("SELECT evidence FROM browser_sessions WHERE id = $1::uuid")
      .bind(&id)
      .fetch_one(&pool)
      .await
      .unwrap();
    let keys: Vec<String> = evidence["artifacts"]
      .as_array()
      .unwrap()
      .iter()
      .map(|artifact| artifact["key"].as_str().unwrap().to_owned())
      .collect();
    assert_eq!(keys.len(), 2, "the frames and the log");
    for key in &keys {
      assert!(app.state.storage.size(key).await.is_ok(), "{key} is kept");
    }
    sqlx::query("UPDATE browser_sessions SET ended_at = now() - interval '31 days' WHERE id = $1::uuid")
      .bind(&id)
      .execute(&pool)
      .await
      .unwrap();
    ferricheck_server::engine::maintenance::maintain(&app.state)
      .await
      .unwrap();
    assert_eq!(
      app.get(&format!("{sessions}/{id}"), &cookie).await.status,
      StatusCode::NOT_FOUND
    );
    for key in &keys {
      assert!(
        app.state.storage.size(key).await.is_err(),
        "{key} went with its session"
      );
    }

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

async fn signed_in(headers: HeaderMap) -> axum::response::Html<String> {
  let cookie = headers
    .get("cookie")
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .split(';')
    .find_map(|pair| pair.trim().strip_prefix("sid=").map(str::to_owned));
  axum::response::Html(match cookie {
    Some(who) => format!("<!doctype html><title>Acme</title><p id=\"who\">Signed in as {who}</p>"),
    None => "<!doctype html><title>Acme</title><p id=\"who\">Signed out</p>".to_owned(),
  })
}

/// A session starts signed in from a project's storage state, and the state
/// a person signs in with there, saved as a browser file, signs a browser
/// check in.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sessions_start_from_and_save_signed_in_state(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(
      Router::new().route("/", get(signed_in)).route(
        "/login",
        get(|| async {
          (
            [("set-cookie", "sid=fresh; Path=/")],
            axum::response::Html("<!doctype html><title>Signed in</title><p>Welcome back</p>"),
          )
        }),
      ),
    )
    .await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let state = json!({ "cookies": [{ "name": "sid", "value": "from-file", "domain": "127.0.0.1", "path": "/",
                                      "expires": -1, "httpOnly": false, "secure": false, "sameSite": "Lax" }],
                        "origins": [] });
    let file = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/browser-files"),
        &cookie,
        json!({ "kind": "storage_state", "name": "signed-in", "content": state.to_string() }),
      )
      .await;
    assert_eq!(file.status, StatusCode::CREATED, "{}", file.body);

    let (id, cdp) = live_cdp(
      &app,
      plane,
      &org,
      &cookie,
      json!({ "locationId": location, "kind": "cdp", "browserFile": "signed-in" }),
    )
    .await;
    let read = "const browser = await chromium().connectOverCDP(args[0]);
const context = browser.contexts()[0];
const page = await context.newPage();
await page.goto(args[1]);
const who = await page.textContent('#who');
await page.goto(args[1] + 'login');
return who;";
    let report = script(read, &[&cdp, &format!("http://{site}/")]).await;
    assert!(report.contains("Signed in as from-file"), "{report}");
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let shown = app.get(&format!("{sessions}/{id}"), &cookie).await;
    assert_eq!(shown.body["browserFile"], "signed-in");
    assert!(
      shown.body["can"].as_array().unwrap().iter().any(|can| can == "save_state"),
      "{}",
      shown.body
    );

    // Saved under a name taken, it is refused unless replacing.
    let taken = app
      .post(&format!("{sessions}/{id}/state"), &cookie, json!({ "name": "signed-in" }))
      .await;
    assert_eq!(taken.status, StatusCode::CONFLICT, "{}", taken.body);
    assert_eq!(taken.body["error"]["field"], "name");
    let saved = app
      .post(&format!("{sessions}/{id}/state"), &cookie, json!({ "name": "fresh-sign-in" }))
      .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.body);
    assert_eq!(saved.body["kind"], "storage_state");
    assert_eq!(saved.body["summary"]["cookies"], 1, "{}", saved.body);

    // A browser check starts signed in from the saved state.
    let trial = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
        &cookie,
        json!({ "locationId": location, "kind": "browser",
                "config": { "style": "script",
                            "script": format!("await page.goto('http://{site}/');\nawait expect(page.getByText('Signed in as fresh')).toBeVisible();\n"),
                            "context": { "storageState": "fresh-sign-in" } } }),
      )
      .await;
    assert_eq!(trial.status, StatusCode::ACCEPTED, "{}", trial.body);
    let job = app
      .get(
        &format!(
          "/api/v1/orgs/{org}/projects/web/jobs/{}?waitSeconds=60",
          trial.body["id"].as_str().unwrap()
        ),
        &cookie,
      )
      .await;
    assert_eq!(job.body["result"]["status"], "passed", "{}", job.body);
    let timeline = app.get(&format!("{sessions}/{id}/timeline"), &cookie).await;
    assert!(
      timeline.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["kind"] == "state_saved" && item["data"]["browserFile"] == "fresh-sign-in"),
      "{}",
      timeline.body
    );
    app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    let replay = ended(&app, &org, &id, &cookie).await;
    let network = app.get(&format!("{sessions}/{id}/network"), &cookie).await;
    assert!(
      !network.body.to_string().contains("from-file"),
      "the state's values are redacted from the replay: {replay}"
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// The customer's HTTP proxy wanting `salama:proxy-pass`: joins each
/// `CONNECT` to its target and notes the target.
async fn customer_proxy() -> (SocketAddr, Arc<parking_lot::Mutex<Vec<String>>>) {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
  let noted = seen.clone();
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      let noted = noted.clone();
      tokio::spawn(async move {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
          if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
          }
          head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let target = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
        let login = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "salama:proxy-pass");
        if !head.starts_with("CONNECT ") || !head.contains(&format!("Proxy-Authorization: Basic {login}")) {
          let _ = stream
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            .await;
          return;
        }
        noted.lock().push(target.clone());
        let Ok(mut upstream) = tokio::net::TcpStream::connect(target.as_str()).await else {
          let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
          return;
        };
        let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
      });
    }
  });
  (address, seen)
}

/// An agent's session on a profile signs in, ends, and the next session on
/// that profile starts signed in; both leave through the customer's proxy,
/// which sees every connection and the credentials kept in a secret.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_profile_keeps_an_agent_signed_in_through_its_proxy(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = serve(Router::new().route("/", get(signed_in)).route(
      "/login",
      get(|| async {
        (
          [("set-cookie", "sid=agent; Path=/; Max-Age=3600")],
          axum::response::Html("<!doctype html><title>Signed in</title><p>Welcome</p>"),
        )
      }),
    ))
    .await;
    let (proxy, seen) = customer_proxy().await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "PROXY_LOGIN", "value": "salama:proxy-pass" }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let body = json!({ "locationId": location, "kind": "cdp", "profile": "agent",
                       "proxy": { "server": format!("http://{proxy}"), "credentials": "PROXY_LOGIN" } });
    let visit = "const browser = await chromium().connectOverCDP(args[0]);
const page = await browser.contexts()[0].newPage();
await page.goto(args[1]);
return await page.textContent('body');";
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");

    let (first, cdp) = live_cdp(&app, plane, &org, &cookie, body.clone()).await;
    let signed = script(visit, &[&cdp, &format!("http://{site}/login")]).await;
    assert!(signed.contains("Welcome"), "{signed}");
    app.post(&format!("{sessions}/{first}/end"), &cookie, json!({})).await;
    ended(&app, &org, &first, &cookie).await;
    let profiles = app
      .get(&format!("/api/v1/orgs/{org}/projects/web/browser-profiles"), &cookie)
      .await;
    assert_eq!(profiles.body["items"][0]["summary"]["cookies"], 1, "{}", profiles.body);
    assert!(profiles.body["items"][0]["inUseBy"].is_null(), "{}", profiles.body);

    let (second, cdp) = live_cdp(&app, plane, &org, &cookie, body).await;
    let again = script(visit, &[&cdp, &format!("http://{site}/")]).await;
    assert!(again.contains("Signed in as agent"), "{again}");
    app.post(&format!("{sessions}/{second}/end"), &cookie, json!({})).await;
    ended(&app, &org, &second, &cookie).await;
    let site_port = site.port().to_string();
    assert!(
      seen.lock().iter().filter(|target| target.ends_with(&site_port)).count() >= 2,
      "both sessions reached the site through the proxy: {:?}",
      seen.lock()
    );

    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// One MCP call with an API key, its result as the tool answered it.
async fn tool(app: &TestApp, key: &str, name: &str, arguments: Value) -> Value {
  let request = axum::http::Request::builder()
    .method(Method::POST)
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header("authorization", format!("Bearer {key}"))
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("mcp-protocol-version", "2025-06-18")
    .body(axum::body::Body::from(
      json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
              "params": { "name": name, "arguments": arguments } })
      .to_string(),
    ))
    .unwrap();
  let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
  let bytes = http_body_util::BodyExt::collect(response.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  let message: Value = text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .find_map(|data| serde_json::from_str(data.trim()).ok())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default());
  message["result"].clone()
}

/// An agent with no shell writes specs and runs them through MCP alone:
/// the files go inline, a worker lists them, the run fails on the broken
/// test, and the agent reads which one and why. A file that does not load
/// is refused before anything runs, with what ferridriver said.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mcp_agents_run_suites_from_inline_files(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool.clone());
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    app.project(&cookie, &org).await;
    let (_, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = visual_runner(plane, runner_key, &shutdown);
    let key = app
      .post(
        &format!("/api/v1/orgs/{org}/api-keys"),
        &cookie,
        json!({ "name": "agent", "scopes": ["suites:run"] }),
      )
      .await
      .body["token"]
      .as_str()
      .unwrap()
      .to_owned();
    let config = json!({ "path": "ferridriver.toml", "content": "[test]\ntestDir = \"tests\"\nretries = 0\n" });

    let broken = tool(
      &app,
      &key,
      "run_suite_files",
      json!({ "project": "web", "location": "office", "files": [config, {
        "path": "tests/cart.spec.ts",
        "content": "import { test } from '@ferridriver/test';\nimport { total } from './missing';\ntest('totals', async () => { total(); });\n",
      }] }),
    )
    .await;
    assert_eq!(broken["isError"], true, "{broken}");
    assert_eq!(broken["structuredContent"]["error"]["field"], "files", "{broken}");

    let started = tool(
      &app,
      &key,
      "run_suite_files",
      json!({ "project": "web", "location": "office", "idempotency_key": "agent-1", "files": [config, {
        "path": "tests/cart.spec.ts",
        "content": "import { test, expect } from '@ferridriver/test';\nimport { total } from './total';\n\
                    test('adds an item', async () => { expect([1].length).toBe(1); });\n\
                    test('totals the cart', async () => { expect(total([2, 2])).toBe(5); });\n",
      }, {
        "path": "tests/total.ts",
        "content": "export const total = (items: number[]) => items.reduce((a, b) => a + b, 0);\n",
      }] }),
    )
    .await;
    assert_eq!(started["isError"], false, "{started}");
    let id = started["structuredContent"]["id"].as_str().unwrap().to_owned();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let verdict = loop {
      let run = tool(&app, &key, "wait_for_suite_run", json!({ "project": "web", "id": id })).await;
      assert_eq!(run["isError"], false, "{run}");
      if run["structuredContent"]["status"] != "running" {
        break run["structuredContent"].clone();
      }
      assert!(tokio::time::Instant::now() < deadline, "never settled: {run}");
    };
    assert_eq!(verdict["status"], "failed", "{verdict}");
    let failing = tool(&app, &key, "list_failing_tests", json!({ "project": "web", "id": id })).await;
    let items = failing["structuredContent"]["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1, "{failing}");
    assert_eq!(items[0]["titlePath"].as_array().unwrap().last().unwrap(), "totals the cart");
    assert!(items[0]["error"].to_string().contains('5'), "{}", items[0]);
    shutdown.cancel();
    let _ = runner.await;
  })
  .await;
}

/// With a session gateway configured, a session's runner socket and its
/// client meet at the gateway, never on the API: the connect URL names the
/// gateway, the gateway holds the session, drives it over CDP, refuses a
/// token that is not the session's, and closes the client's socket when
/// the session ends.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_is_opened_and_driven_through_the_gateway(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_address = listener.local_addr().unwrap();
    let gateway_url: url::Url = format!("http://{gateway_address}").parse().unwrap();
    let mut gateway_config = common::config("postgres://unused".to_owned());
    gateway_config.internal_url = Some(gateway_url.clone());
    gateway_config.session_url = Some(gateway_url.clone());
    let gateway = ferricheck_server::AppState::new(pool.clone(), gateway_config).unwrap();
    ferricheck_server::engine::spawn_hub(&gateway);
    let router = ferricheck_server::api::gateway_router(gateway.clone());
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });

    let app = TestApp::with(pool.clone(), |config| config.session_url = Some(gateway_url.clone()));
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = session_runner(plane, runner_key, &shutdown);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let created = loop {
      let created = app
        .post(&sessions, &cookie, json!({ "locationId": location, "kind": "cdp" }))
        .await;
      if created.status == StatusCode::CREATED {
        break created;
      }
      assert_eq!(created.status, StatusCode::TOO_MANY_REQUESTS, "{}", created.body);
      assert!(tokio::time::Instant::now() < deadline, "{}", created.body);
      tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let id = created.body["id"].as_str().unwrap().to_owned();
    let live = settled(&app, &org, &id, &cookie).await;
    assert_eq!(live["status"], "live", "{live}");
    let url = created.body["connect"]["url"].as_str().unwrap().to_owned();
    assert!(
      url.starts_with(&format!(
        "ws://{gateway_address}/api/v1/orgs/{org}/projects/web/sessions/{id}/cdp?token="
      )),
      "the connect URL names the gateway: {url}"
    );
    let held: Option<String> = sqlx::query_scalar("SELECT relay_url FROM browser_sessions WHERE id = $1::uuid")
      .bind(&id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(
      held.as_deref(),
      Some(gateway_url.as_str()),
      "the runner's socket landed on the gateway"
    );

    let mut client = cdp_client(&url).await;
    let version = cdp_call(&mut client, 1, "Browser.getVersion").await;
    assert!(version["product"].as_str().unwrap().contains("Chrome"), "{version}");
    let targets = cdp_call(&mut client, 2, "Target.getTargets").await;
    assert!(
      targets["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["type"] == "page")
    );

    let forged = format!("http://{gateway_address}/api/v1/orgs/{org}/projects/web/sessions/{id}/cdp?token=fcb_forged");
    let refused = reqwest::get(&forged).await.unwrap();
    assert_eq!(
      refused.status(),
      StatusCode::UNAUTHORIZED,
      "a token not the session's is refused"
    );

    let ended = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    assert!(ended.status.is_success(), "{}", ended.body);
    closed(client, "the gateway closes the client when the session ends").await;
    shutdown.cancel();
    let _ = runner.await;
    gateway.shutdown.cancel();
  })
  .await;
}

const TYPING_PAGE: &str = r#"<!doctype html><title>Typing</title>
<style>body { margin: 0 } input { position: absolute; left: 20px; top: 20px; width: 300px; height: 40px }</style>
<input id="field">"#;

/// What an MCP tool answered, as text.
async fn tool_text(mcp: &str, session: &str, id: u64, tool: &str, arguments: Value) -> String {
  let (_, answer) = mcp_call(
    mcp,
    Some(session),
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments } }),
  )
  .await;
  answer["result"]["content"][0]["text"]
    .as_str()
    .unwrap_or_default()
    .to_owned()
}

/// The pages an engine's sessions visit, served on every interface: a
/// field to type in, a page that says who the cookie signs in, one that
/// signs in, one that logs and fetches, and a dropdown.
async fn engine_site() -> u16 {
  let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let router = Router::new()
    .route("/", get(|| async { axum::response::Html(TYPING_PAGE) }))
    .route("/signup", get(|| async { axum::response::Html(SIGNUP_PAGE) }))
    .route("/who", get(who_is_signed_in))
    .route(
      "/login",
      get(|| async {
        (
          [("set-cookie", "sid=agent; Path=/; Max-Age=3600")],
          axum::response::Html("<!doctype html><title>Signed in</title><p>Welcome</p>"),
        )
      }),
    )
    .route("/cart", get(|| async { axum::response::Html(LOGGING_PAGE) }))
    .route("/api/cart", get(|| async { Json(json!({ "items": 2 })) }))
    .route("/size", get(|| async { axum::response::Html(DROPDOWN_PAGE) }));
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  port
}

/// A page titled by who the `sid` cookie signs in, so the tab list says it.
async fn who_is_signed_in(headers: HeaderMap) -> axum::response::Html<String> {
  let who = headers
    .get("cookie")
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .split(';')
    .find_map(|pair| pair.trim().strip_prefix("sid=").map(str::to_owned))
    .unwrap_or_else(|| "nobody".to_owned());
  axum::response::Html(format!("<!doctype html><title>Signed in as {who}</title>"))
}

/// A runner hosting two sessions at once, through its egress proxy when
/// `egress` says so, as a production runner does.
fn engine_runner(
  plane: SocketAddr,
  key: String,
  shutdown: &CancellationToken,
  egress: bool,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  tokio::spawn(common::run_runner(
    RunnerConfig {
      url: format!("http://{plane}").parse().unwrap(),
      location_key: Some(key),
      token: None,
      name: Some("runner-1".to_owned()),
      concurrency: 2,
      browsers: 2,
      ferridriver: ferridriver(),
      work_dir: Some(common::runner_dir()),
      allow_private_targets: true,
      ca_file: None,
      listen: None,
      labels: Vec::new(),
      egress_proxy: egress,
      sessions: ferricheck_runner::session::SessionConfig::default(),
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown.clone(),
  ))
}

/// Firefox and `WebKit` MCP sessions: ferridriver's tools drive the engine
/// asked for, starting signed in from a browser file; the live view shows
/// the tab opened last at the session's viewport, lists the tabs, switches
/// between them, types, and offers a dropdown's options; the state saves
/// as a browser file; and the replay keeps the frames, the pages, their
/// console and their requests. A `cdp` session on either is refused, and so
/// is a phone on Firefox, which has no mobile viewport; `WebKit` is the
/// phone asked for.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn firefox_and_webkit_mcp_sessions_are_watched_signed_in_and_replayed(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool.clone(), |_| {});
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let site = SocketAddr::from(([127, 0, 0, 1], engine_site().await));
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let shutdown = CancellationToken::new();
    let runner = engine_runner(plane, runner_key, &shutdown, true);
    let state = json!({ "cookies": [{ "name": "sid", "value": "from-file", "domain": "127.0.0.1", "path": "/",
                                      "expires": -1, "httpOnly": false, "secure": false, "sameSite": "Lax" }],
                        "origins": [] });
    let file = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/browser-files"),
        &cookie,
        json!({ "kind": "storage_state", "name": "signed-in", "content": state.to_string() }),
      )
      .await;
    assert_eq!(file.status, StatusCode::CREATED, "{}", file.body);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let phone = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": "mcp", "browser": "firefox", "device": "iPhone 15" }),
      )
      .await;
    assert_eq!(phone.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", phone.body);
    assert_eq!(phone.body["error"]["field"], "device");
    for (browser, agent) in [("firefox", "Firefox/"), ("webkit", "AppleWebKit/")] {
      let refused = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "kind": "cdp", "browser": browser }),
        )
        .await;
      assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
      assert_eq!(refused.body["error"]["field"], "browser");

      let created = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "kind": "mcp", "browser": browser, "url": format!("http://{site}/"),
                  "viewport": { "width": 800, "height": 600 }, "browserFile": "signed-in" }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      assert_eq!(created.body["browser"], browser);
      let id = created.body["id"].as_str().unwrap().to_owned();
      let mcp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
      assert_eq!(settled(&app, &org, &id, &cookie).await["status"], "live", "{browser}");

      let (session, _) = mcp_call(
        &mcp,
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "e2e", "version": "1" } } }),
      )
      .await;
      let session = session.expect("the MCP server names its session");
      mcp_call(
        &mcp,
        Some(&session),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
      )
      .await;
      let engine = tool_text(
        &mcp,
        &session,
        2,
        "evaluate",
        json!({ "expression": "navigator.userAgent" }),
      )
      .await;
      assert!(
        engine.contains(agent) && !engine.contains("Chrome/"),
        "{browser}: {engine}"
      );

      let mut viewer = Viewer::connect(plane, &org, &id, &cookie, common::ORIGIN).await;
      viewer
        .send(json!({ "type": "view", "width": 800, "height": 600 }))
        .await;
      viewer
        .until("the page's frames and its tab", |viewer| {
          viewer.frames > 0 && viewer.showing("Typing")
        })
        .await;
      assert_eq!(
        viewer.jpeg,
        Some((800, 600)),
        "{browser}: the frame is the session's viewport"
      );
      let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
      assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
      viewer.click(100.0, 40.0).await;
      viewer
        .send(json!({ "type": "insert_text", "text": "typed in the live view" }))
        .await;
      let asked = std::sync::atomic::AtomicU64::new(10);
      eventually("the live view's typing to reach the page", || {
        let id = asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (mcp, session) = (mcp.clone(), session.clone());
        async move {
          let value = tool_text(
            &mcp,
            &session,
            id,
            "evaluate",
            json!({ "expression": "document.querySelector('#field').value" }),
          )
          .await;
          value.contains("typed in the live view").then_some(Value::Null)
        }
      })
      .await;

      // The agent opens a tab signed in from the file, then the cart: the
      // live view lists both and shows the one opened last.
      let opened = tool_text(
        &mcp,
        &session,
        100,
        "run_script",
        json!({ "source": "const tab = await context.newPage(); await tab.goto(args[0]); return tab.url();",
                "args": [format!("http://{site}/who")] }),
      )
      .await;
      assert!(opened.contains("/who"), "{browser}: {opened}");
      viewer
        .until("the signed-in tab, shown", |viewer| {
          viewer.showing("Signed in as from-file") && viewer.tab("Typing").is_some()
        })
        .await;
      tool_text(
        &mcp,
        &session,
        101,
        "navigate",
        json!({ "url": format!("http://{site}/cart") }),
      )
      .await;
      viewer
        .until("the cart", |viewer| viewer.showing("Acme cart"))
        .await;

      // The viewer switches to the first tab and back.
      let typing = viewer.tab("Typing").unwrap();
      viewer.send(json!({ "type": "select_page", "page": typing })).await;
      viewer.until("the first tab", |viewer| viewer.showing("Typing")).await;
      let cart = viewer.tab("Acme cart").unwrap();
      viewer.send(json!({ "type": "select_page", "page": cart })).await;
      viewer.until("the cart again", |viewer| viewer.showing("Acme cart")).await;

      // A press on a dropdown offers its options; the one picked is chosen.
      tool_text(
        &mcp,
        &session,
        102,
        "navigate",
        json!({ "url": format!("http://{site}/size") }),
      )
      .await;
      viewer
        .until("the dropdown's page", |viewer| viewer.showing("Size Small"))
        .await;
      viewer.click(60.0, 35.0).await;
      viewer
        .until("the dropdown's options", |viewer| viewer.picker["options"].is_array())
        .await;
      let labels: Vec<&str> = viewer.picker["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["label"].as_str().unwrap())
        .collect();
      assert_eq!(labels, ["Small", "Medium", "Huge", "Large"], "{browser}");
      assert_eq!(viewer.picker["options"][2]["disabled"], true, "{browser}");
      assert_eq!(viewer.picker["x"], 20.0, "{browser}: {}", viewer.picker);
      viewer.send(json!({ "type": "pick", "index": 3 })).await;
      viewer
        .until("the option chosen on the page", |viewer| viewer.tab("Size Large").is_some())
        .await;
      drop(viewer);

      // The state the agent has saves as a browser file.
      let saved = app
        .post(
          &format!("{sessions}/{id}/state"),
          &cookie,
          json!({ "name": format!("saved-on-{browser}") }),
        )
        .await;
      assert_eq!(saved.status, StatusCode::CREATED, "{browser}: {}", saved.body);
      assert_eq!(saved.body["summary"]["cookies"], 1, "{browser}: {}", saved.body);

      let ended_now = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
      assert_eq!(ended_now.status, StatusCode::OK, "{}", ended_now.body);
      let finished = eventually("the replay to be kept", || async {
        let session = app.get(&format!("{sessions}/{id}"), &cookie).await.body;
        session["replay"].is_object().then_some(session)
      })
      .await;
      assert!(
        finished["replay"]["frames"].as_u64().unwrap() >= 1,
        "{browser}: {finished}"
      );
      let replay = app.get(&format!("{sessions}/{id}/replay"), &cookie).await;
      let titles: Vec<&str> = replay.body["pages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|page| page["title"].as_str())
        .collect();
      assert!(titles.contains(&"Acme cart"), "{browser}: {}", replay.body);
      let console = app.get(&format!("{sessions}/{id}/console"), &cookie).await;
      assert!(
        console.body["entries"]
          .as_array()
          .unwrap()
          .iter()
          .any(|entry| entry["text"] == "cart loaded" && entry["level"] == "warning"),
        "{browser}: {}",
        console.body
      );
      let network = app.get(&format!("{sessions}/{id}/network"), &cookie).await;
      let api = network.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["url"] == format!("http://{site}/api/cart"))
        .unwrap_or_else(|| panic!("{browser}: the page's request is in the log: {}", network.body))
        .clone();
      assert_eq!(api["status"], 200, "{browser}: {api}");
      assert!(
        !network.body.to_string().contains("from-file"),
        "{browser}: the state's values are redacted from the replay: {}",
        network.body
      );
    }
    let created = app
      .post(
        &sessions,
        &cookie,
        json!({ "locationId": location, "kind": "mcp", "browser": "webkit", "device": "iPhone 15",
                "url": format!("http://{site}/") }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let mcp = on_replica(created.body["connect"]["url"].as_str().unwrap(), plane);
    assert_eq!(settled(&app, &org, &id, &cookie).await["status"], "live");
    let (session, _) = mcp_call(
      &mcp,
      None,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                          "clientInfo": { "name": "e2e", "version": "1" } } }),
    )
    .await;
    let session = session.expect("the MCP server names its session");
    mcp_call(
      &mcp,
      Some(&session),
      json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    let screen = tool_text(
      &mcp,
      &session,
      2,
      "evaluate",
      json!({ "expression": "[devicePixelRatio, 'ontouchstart' in window, navigator.userAgent.includes('iPhone')].join(' ')" }),
    )
    .await;
    assert!(screen.contains("3 true true"), "the phone's screen: {screen}");
    app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
    ended(&app, &org, &id, &cookie).await;
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}

/// Firefox and `WebKit` live view sessions: a recording records what is
/// done in the live view into a spec that passes as a check on the same
/// engine, and a profile keeps the session signed in from one to the next,
/// both leaving through the customer's proxy, which sees every connection
/// and the credentials kept in a secret.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn firefox_and_webkit_live_view_sessions_record_and_keep_profiles(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool.clone(), |_| {});
    ferricheck_server::engine::spawn_hub(&app.state);
    ferricheck_server::engine::spawn_all(&app.state);
    let plane = serve(app.router.clone()).await;
    let port = engine_site().await;
    let site = SocketAddr::from(([127, 0, 0, 1], port));
    // The browser takes loopback around a proxy, so the proxied sessions
    // visit the machine's own address.
    let far = SocketAddr::new(lan_address(), port);
    let (proxy, seen) = customer_proxy().await;
    let (cookie, org) = app.signup("salama@example.com", "Acme").await;
    let (location, runner_key) = app.location_with_key(&cookie, &org).await;
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/variables"),
        &cookie,
        json!({ "kind": "secret", "name": "PROXY_LOGIN", "value": "salama:proxy-pass" }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    let shutdown = CancellationToken::new();
    let runner = engine_runner(plane, runner_key, &shutdown, false);
    let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
    let proxied = json!({ "server": format!("http://{proxy}"), "credentials": "PROXY_LOGIN" });
    for browser in ["firefox", "webkit"] {
      let created = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "browser": browser, "url": format!("http://{site}/signup"),
                  "recorder": true, "viewport": { "width": 800, "height": 600 } }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{browser}: {}", created.body);
      let id = created.body["id"].as_str().unwrap().to_owned();
      let mut viewer = Viewer::connect(plane, &org, &id, &cookie, common::ORIGIN).await;
      viewer
        .send(json!({ "type": "view", "width": 800, "height": 600 }))
        .await;
      viewer
        .until("the page and its first frame", |viewer| {
          viewer.frames > 0 && viewer.codes().iter().any(|code| code.contains("page.goto"))
        })
        .await;
      let taken = app.post(&format!("{sessions}/{id}/control"), &cookie, json!({})).await;
      assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
      viewer.click(100.0, 35.0).await;
      viewer
        .send(json!({ "type": "insert_text", "text": "salama@example.com" }))
        .await;
      viewer.click(80.0, 100.0).await;
      viewer
        .until("the address and the click to be recorded", |viewer| {
          let codes = viewer.codes();
          codes.iter().any(|code| code.contains("fill('salama@example.com')"))
            && codes
              .iter()
              .any(|code| code.contains("getByRole('button', { name: 'Sign up' })") && code.contains("click()"))
        })
        .await;
      viewer.send(json!({ "type": "assert", "kind": "title" })).await;
      viewer
        .until("the title assertion", |viewer| {
          viewer
            .codes()
            .iter()
            .any(|code| code.contains("toHaveTitle('Acme signup')"))
        })
        .await;
      drop(viewer);
      let stopped = app.post(&format!("{sessions}/{id}/end"), &cookie, json!({})).await;
      assert_eq!(stopped.status, StatusCode::OK, "{}", stopped.body);
      let finished = ended(&app, &org, &id, &cookie).await;
      assert_eq!(finished["endedReason"], "stopped", "{browser}: {finished}");
      let spec = finished["recording"]["spec"].as_str().unwrap();
      for line in [
        &format!("page.goto('http://{site}/signup')"),
        "fill('salama@example.com')",
        "getByRole('button', { name: 'Sign up' })",
        "toHaveTitle('Acme signup')",
      ] {
        assert!(spec.contains(line), "{browser}: {line} missing from the spec:\n{spec}");
      }
      let trial = app
        .post(
          &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
          &cookie,
          json!({ "locationId": location, "kind": "browser",
                  "config": { "script": spec, "style": finished["recording"]["style"], "browser": browser,
                              "context": { "viewport": { "width": 800, "height": 600 } } } }),
        )
        .await;
      assert_eq!(trial.status, StatusCode::ACCEPTED, "{}", trial.body);
      let job = app
        .get(
          &format!(
            "/api/v1/orgs/{org}/projects/web/jobs/{}?waitSeconds=90",
            trial.body["id"].as_str().unwrap()
          ),
          &cookie,
        )
        .await;
      assert_eq!(job.body["result"]["status"], "passed", "{browser}: {}", job.body);

      // A profile signs in on one session and the next starts signed in.
      let profile = format!("agent-on-{browser}");
      let first = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "browser": browser, "profile": profile,
                  "url": format!("http://{far}/login"), "proxy": proxied }),
        )
        .await;
      assert_eq!(first.status, StatusCode::CREATED, "{browser}: {}", first.body);
      let first = first.body["id"].as_str().unwrap().to_owned();
      let live = settled(&app, &org, &first, &cookie).await;
      assert_eq!(live["status"], "live", "{browser}: {live}");
      let mut viewer = Viewer::connect(plane, &org, &first, &cookie, common::ORIGIN).await;
      viewer
        .until("the signed-in page", |viewer| viewer.showing("Signed in"))
        .await;
      drop(viewer);
      app.post(&format!("{sessions}/{first}/end"), &cookie, json!({})).await;
      ended(&app, &org, &first, &cookie).await;
      let second = app
        .post(
          &sessions,
          &cookie,
          json!({ "locationId": location, "browser": browser, "profile": profile,
                  "url": format!("http://{far}/who"), "proxy": proxied }),
        )
        .await;
      assert_eq!(second.status, StatusCode::CREATED, "{browser}: {}", second.body);
      let second = second.body["id"].as_str().unwrap().to_owned();
      let live = settled(&app, &org, &second, &cookie).await;
      assert_eq!(live["status"], "live", "{browser}: {live}");
      let mut viewer = Viewer::connect(plane, &org, &second, &cookie, common::ORIGIN).await;
      viewer
        .until("the page, signed in from the profile", |viewer| {
          viewer.showing("Signed in as agent")
        })
        .await;
      drop(viewer);
      app.post(&format!("{sessions}/{second}/end"), &cookie, json!({})).await;
      ended(&app, &org, &second, &cookie).await;
      let reached = std::mem::take(&mut *seen.lock());
      // macOS WebKit sends the machine's own addresses direct, past any
      // proxy, and this machine is where the site is.
      if browser == "firefox" || !cfg!(target_os = "macos") {
        assert!(
          reached.iter().filter(|target| **target == far.to_string()).count() >= 2,
          "{browser}: both sessions reached the site through the proxy: {reached:?}"
        );
      }
    }
    shutdown.cancel();
    runner.await.unwrap().unwrap();
  })
  .await;
}
