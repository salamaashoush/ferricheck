#![cfg(test)]

//! Every browser option a check can set, proved through ferricheck: the API,
//! a deploy or an agent's MCP call creates the check, a real runner runs it
//! with ferridriver, and the page itself reports that the option took
//! effect. `docs/capabilities.md` links each of its rows to a test here.
//!
//! Needs ferridriver, found through `FERRICHECK_FERRIDRIVER` or on `PATH`,
//! with Chromium, Firefox and `WebKit` installed.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use common::TestApp;
use ferricheck_runner::RunnerConfig;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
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

const BASIC: &str = "Basic YWNtZTpodW50ZXIyLWJhc2lj";

/// The site the checks open: a home page, a header echo, a page behind
/// HTTP authentication and one that says which cookies arrived.
async fn site() -> SocketAddr {
  serve(
    Router::new()
      .route(
        "/",
        get(|| async { Html("<title>Acme</title><h1>Welcome to Acme</h1>") }),
      )
      .route(
        "/echo-header",
        get(|headers: HeaderMap| async move {
          headers
            .get("x-acme")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("missing")
            .to_owned()
        }),
      )
      .route(
        "/private",
        get(|headers: HeaderMap| async move {
          if headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(BASIC) {
            Html("<title>Private</title><p>welcome acme</p>").into_response()
          } else {
            (
              StatusCode::UNAUTHORIZED,
              [(header::WWW_AUTHENTICATE, "Basic realm=\"acme\"")],
              "who are you",
            )
              .into_response()
          }
        }),
      )
      .route(
        "/whoami",
        get(|headers: HeaderMap| async move {
          headers
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("signed out")
            .to_owned()
        }),
      ),
  )
  .await
}

/// An HTTPS site whose certificate nobody signed, answering every request
/// with one page.
async fn self_signed_site() -> u16 {
  let key = rcgen::KeyPair::generate().unwrap();
  let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
    .unwrap()
    .self_signed(&key)
    .unwrap();
  #[expect(
    deprecated,
    reason = "ferricheck uses rustls's ring crypto provider consistently across crates"
  )]
  let provider = Arc::new(rustls::crypto::ring::default_provider());
  let mut config = rustls::ServerConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
      vec![cert.der().clone()],
      rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
    .unwrap();
  config.alpn_protocols = vec![b"http/1.1".to_vec()];
  let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  tokio::spawn(async move {
    while let Ok((socket, _)) = listener.accept().await {
      let acceptor = acceptor.clone();
      tokio::spawn(async move {
        if let Ok(mut stream) = acceptor.accept(socket).await {
          read_head(&mut stream).await;
          answer(&mut stream, "<title>Self-signed</title><p>no one vouches for this</p>").await;
        }
      });
    }
  });
  port
}

async fn read_head(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
  let mut head = Vec::new();
  let mut buf = [0_u8; 1024];
  while !head.windows(4).any(|w| w == b"\r\n\r\n") {
    match stream.read(&mut buf).await {
      Ok(0) | Err(_) => break,
      Ok(n) => head.extend_from_slice(&buf[..n]),
    }
  }
  String::from_utf8_lossy(&head).into_owned()
}

async fn answer(stream: &mut (impl tokio::io::AsyncWrite + Unpin), html: &str) {
  let response = format!(
    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{html}",
    html.len()
  );
  let _ = stream.write_all(response.as_bytes()).await;
  let _ = stream.shutdown().await;
}

/// A forward proxy that answers every plain HTTP request itself, so a page
/// on a host that does not exist loads only through it; it counts them.
async fn proxy() -> (SocketAddr, Arc<AtomicUsize>) {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  let seen = Arc::new(AtomicUsize::new(0));
  let counter = seen.clone();
  tokio::spawn(async move {
    while let Ok((mut socket, _)) = listener.accept().await {
      let counter = counter.clone();
      tokio::spawn(async move {
        let head = read_head(&mut socket).await;
        if head.starts_with("GET http://shop.example.test/") {
          counter.fetch_add(1, Ordering::SeqCst);
          answer(&mut socket, "<title>Through the proxy</title>").await;
        } else {
          let _ = socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")
            .await;
        }
      });
    }
  });
  (addr, seen)
}

async fn eventually<F, Fut>(what: &str, mut probe: F) -> Value
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Option<Value>>,
{
  for _ in 0..600 {
    if let Some(value) = probe().await {
      return value;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  panic!("timed out waiting for {what}");
}

/// A control plane with one private location and a runner on it.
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
    // Video and every-run captures are paid.
    common::assign_plan_by_slug(&pool, &org, "enterprise").await;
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

  async fn create(&self, name: &str, config: Value) -> String {
    let created = self
      .app
      .post(
        &self.url("checks"),
        &self.cookie,
        json!({ "name": name, "kind": "browser", "intervalSeconds": 3600,
                "locations": [self.location], "config": config }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{name}: {}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
  }

  async fn file(&self, kind: &str, name: &str, content: &Value) {
    let created = self
      .app
      .post(
        &self.url("browser-files"),
        &self.cookie,
        json!({ "kind": kind, "name": name, "content": content.to_string() }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }

  /// The check's first run, in full.
  async fn run(&self, check: &str) -> Value {
    let runs = self.url(&format!("checks/{check}/runs"));
    let first = eventually(&format!("a run of {check}"), || async {
      self.app.get(&runs, &self.cookie).await.body["items"]
        .as_array()
        .and_then(|items| items.first().cloned())
    })
    .await;
    let id = first["id"].as_str().unwrap();
    self.app.get(&self.url(&format!("runs/{id}")), &self.cookie).await.body
  }

  async fn stop(self) {
    self.shutdown.cancel();
    self.runner.await.unwrap().unwrap();
  }
}

/// What the script printed after `SEEN `.
fn seen(run: &Value) -> Vec<String> {
  run["detail"]["console"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|line| line["source"] == "script")
    .filter_map(|line| line["text"].as_str()?.strip_prefix("SEEN ").map(str::to_owned))
    .collect()
}

/// One option: the context it sets, where the page opens (`None` writes the
/// page in place), what the page is asked, and what it must answer.
struct Row {
  name: &'static str,
  context: Value,
  open: Option<String>,
  probe: &'static str,
  expect: Value,
}

/// A script that opens the page, asks it, prints the answer and fails
/// unless it is the expected one.
fn probe_script(open: Option<&str>, probe: &str, expect: &Value) -> String {
  let open = open.map_or_else(
    || "await page.setContent('<title>In place</title>');".to_owned(),
    |url| format!("await page.goto({});", json!(url)),
  );
  format!(
    r"import {{ test, expect }} from '@ferridriver/test';
test('the option takes effect', async ({{ page }}) => {{
  {open}
  const seen = await page.evaluate(async () => ({probe}));
  console.log('SEEN ' + JSON.stringify(seen));
  expect(seen).toEqual({expect});
}});
"
  )
}

fn rows(site: SocketAddr, https: u16, proxy: SocketAddr) -> Vec<Row> {
  let mut rows = emulation_rows(site);
  rows.extend(network_rows(site, https, proxy));
  rows
}

/// What the page is made to be: device, size, preferences, place, rights.
fn emulation_rows(site: SocketAddr) -> Vec<Row> {
  let home = Some(format!("http://{site}/"));
  vec![
    Row {
      name: "device",
      context: json!({ "device": "iPhone 15" }),
      open: home.clone(),
      probe: "[screen.width, navigator.maxTouchPoints > 0, /iPhone/.test(navigator.userAgent)]",
      expect: json!([393, true, true]),
    },
    Row {
      name: "viewport",
      context: json!({ "viewport": { "width": 800, "height": 600 } }),
      open: home.clone(),
      probe: "[innerWidth, innerHeight]",
      expect: json!([800, 600]),
    },
    Row {
      name: "colour scheme dark",
      context: json!({ "colorScheme": "dark" }),
      open: home.clone(),
      probe: "matchMedia('(prefers-color-scheme: dark)').matches",
      expect: json!(true),
    },
    Row {
      name: "colour scheme light",
      context: json!({ "colorScheme": "light" }),
      open: home.clone(),
      probe: "matchMedia('(prefers-color-scheme: light)').matches",
      expect: json!(true),
    },
    Row {
      name: "reduced motion",
      context: json!({ "reducedMotion": "reduce" }),
      open: home.clone(),
      probe: "matchMedia('(prefers-reduced-motion: reduce)').matches",
      expect: json!(true),
    },
    Row {
      name: "locale",
      context: json!({ "locale": "de-DE" }),
      open: home.clone(),
      probe: "[navigator.language, new Intl.NumberFormat().format(1234.5)]",
      expect: json!(["de-DE", "1.234,5"]),
    },
    Row {
      name: "time zone",
      context: json!({ "timezone": "Asia/Tokyo" }),
      open: home.clone(),
      probe: "Intl.DateTimeFormat().resolvedOptions().timeZone",
      expect: json!("Asia/Tokyo"),
    },
    Row {
      name: "geolocation",
      context: json!({ "geolocation": { "latitude": 52.52, "longitude": 13.405 } }),
      open: home.clone(),
      probe: "await new Promise((done) => navigator.geolocation.getCurrentPosition(
        (p) => done([p.coords.latitude, p.coords.longitude]), (e) => done(e.message)))",
      expect: json!([52.52, 13.405]),
    },
    Row {
      name: "permissions",
      context: json!({ "permissions": ["notifications", "clipboard-read"] }),
      open: home.clone(),
      probe: "[(await navigator.permissions.query({ name: 'notifications' })).state,
        (await navigator.permissions.query({ name: 'clipboard-read' })).state]",
      expect: json!(["granted", "granted"]),
    },
    Row {
      name: "user agent",
      context: json!({ "userAgent": "AcmeBot/1.0 (+https://example.com/bot)" }),
      open: home,
      probe: "navigator.userAgent",
      expect: json!("AcmeBot/1.0 (+https://example.com/bot)"),
    },
  ]
}

/// How the page reaches the world: its network, what it sends, where.
fn network_rows(site: SocketAddr, https: u16, proxy: SocketAddr) -> Vec<Row> {
  let home = Some(format!("http://{site}/"));
  vec![
    Row {
      name: "offline",
      context: json!({ "offline": true }),
      open: None,
      probe: "[navigator.onLine, await fetch('http://example.com/').then(() => 'reached', () => 'failed')]",
      expect: json!([false, "failed"]),
    },
    Row {
      name: "extra headers",
      context: json!({ "extraHeaders": [{ "name": "X-Acme", "value": "synthetic" }] }),
      open: home.clone(),
      probe: "await fetch('/echo-header').then((r) => r.text())",
      expect: json!("synthetic"),
    },
    Row {
      name: "HTTP credentials",
      context: json!({ "httpCredentials": { "username": "acme", "password": "{{BASIC_PASSWORD}}" } }),
      open: Some(format!("http://{site}/private")),
      probe: "document.body.innerText.trim()",
      expect: json!("welcome acme"),
    },
    Row {
      name: "ignore HTTPS errors",
      context: json!({ "ignoreHttpsErrors": true }),
      open: Some(format!("https://127.0.0.1:{https}/")),
      probe: "document.title",
      expect: json!("Self-signed"),
    },
    Row {
      name: "base URL",
      context: json!({ "baseUrl": format!("http://{site}") }),
      open: Some("/".to_owned()),
      probe: "location.href",
      expect: json!(format!("http://{site}/")),
    },
    Row {
      name: "proxy",
      context: json!({ "proxy": { "server": format!("http://{proxy}") } }),
      open: Some("http://shop.example.test/".to_owned()),
      probe: "document.title",
      expect: json!("Through the proxy"),
    },
  ]
}

/// Each option of a check's browser context, set through the API, reaches
/// the page: it reads its own language, time zone, colour scheme, motion
/// preference, permissions, position, user agent and network state, and
/// what the server saw of its headers, credentials and proxy.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_context_option_reaches_the_page(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let (site, https, (proxy, proxied)) = (site().await, self_signed_site().await, proxy().await);
    let secret = stack
      .app
      .post(
        &stack.url("variables"),
        &stack.cookie,
        json!({ "kind": "secret", "name": "BASIC_PASSWORD", "value": "hunter2-basic" }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);

    let rows = rows(site, https, proxy);
    let mut checks = Vec::new();
    for row in &rows {
      let script = probe_script(row.open.as_deref(), row.probe, &row.expect);
      checks.push(
        stack
          .create(row.name, json!({ "script": script, "context": row.context }))
          .await,
      );
    }
    for (row, check) in rows.iter().zip(&checks) {
      let run = stack.run(check).await;
      assert_eq!(run["status"], "passed", "{}: {run}", row.name);
      assert_eq!(
        seen(&run),
        [row.expect.to_string()],
        "{}: the page reported something else",
        row.name
      );
    }
    assert!(proxied.load(Ordering::SeqCst) > 0, "the proxy carried the page");
    stack.stop().await;
  })
  .await;
}

/// A project's storage state signs the page in, and the values it holds
/// never show in the run; a HAR archive answers for a host that does not
/// exist; and a run's own traffic is kept as an archive.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn project_files_start_the_page_and_runs_keep_their_traffic(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    stack
      .file(
        "storage_state",
        "signed-in",
        &json!({
          "cookies": [{ "name": "session", "value": "acme-session-token", "domain": "127.0.0.1", "path": "/",
                        "expires": -1, "httpOnly": false, "secure": false, "sameSite": "Lax" }],
          "origins": [{ "origin": format!("http://{site}"),
                        "localStorage": [{ "name": "acme", "value": "signed-in-locally" }] }],
        }),
      )
      .await;
    stack
      .file(
        "har",
        "shop.har",
        &json!({ "log": { "version": "1.2", "creator": { "name": "acme", "version": "1" }, "entries": [{
          "startedDateTime": "2026-10-23T10:00:00.000Z", "time": 1,
          "request": { "method": "GET", "url": "http://shop.example.test/", "httpVersion": "HTTP/1.1", "cookies": [],
                       "headers": [], "queryString": [], "headersSize": -1, "bodySize": 0 },
          "response": { "status": 200, "statusText": "OK", "httpVersion": "HTTP/1.1", "cookies": [],
                        "headers": [{ "name": "Content-Type", "value": "text/html" }],
                        "content": { "size": 44, "mimeType": "text/html",
                                     "text": "<title>Replayed</title><h1>From the archive</h1>" },
                        "redirectURL": "", "headersSize": -1, "bodySize": 44 },
          "cache": {}, "timings": { "send": 0, "wait": 1, "receive": 0 } }] } }),
      )
      .await;

    let signed_in = stack
      .create(
        "storage state",
        json!({ "context": { "storageState": "signed-in" }, "script": probe_script(
          Some(&format!("http://{site}/whoami")),
          "[document.body.innerText.trim(), localStorage.getItem('acme')]",
          &json!(["session=acme-session-token", "signed-in-locally"]),
        ) }),
      )
      .await;
    let replayed = stack
      .create(
        "HAR replay",
        json!({ "context": { "har": { "archive": "shop.har", "notFound": "abort" } }, "script": probe_script(
          Some("http://shop.example.test/"),
          "document.querySelector('h1').textContent",
          &json!("From the archive"),
        ) }),
      )
      .await;
    let recorded = stack
      .create(
        "HAR record",
        json!({ "capture": { "trace": "never", "video": "never", "screenshot": "never", "har": "always" },
                "script": probe_script(Some(&format!("http://{site}/")), "document.title", &json!("Acme")) }),
      )
      .await;

    let run = stack.run(&signed_in).await;
    assert_eq!(run["status"], "passed", "{run}");
    assert_eq!(
      seen(&run),
      [r#"["session=<secret>STORAGE_STATE</secret>","<secret>STORAGE_STATE</secret>"]"#],
      "the page was signed in, and the run shows none of the state's values"
    );
    assert!(!run.to_string().contains("acme-session-token"));

    let run = stack.run(&replayed).await;
    assert_eq!(run["status"], "passed", "{run}");
    assert_eq!(seen(&run), [r#""From the archive""#]);

    let run = stack.run(&recorded).await;
    assert_eq!(run["status"], "passed", "{run}");
    let har = run["artifacts"]
      .as_array()
      .unwrap()
      .iter()
      .find(|a| a["kind"] == "har")
      .unwrap_or_else(|| panic!("no HAR kept: {}", run["artifacts"]));
    let (status, _, bytes) = stack
      .app
      .raw(
        &stack.url(&format!(
          "runs/{}/artifacts/{}",
          run["id"].as_str().unwrap(),
          har["name"].as_str().unwrap()
        )),
        &stack.cookie,
        None,
      )
      .await;
    assert_eq!(status, StatusCode::OK);
    let archive: Value = serde_json::from_slice(&bytes).unwrap();
    let urls: Vec<&str> = archive["log"]["entries"]
      .as_array()
      .unwrap()
      .iter()
      .filter_map(|entry| entry["request"]["url"].as_str())
      .collect();
    assert!(urls.contains(&format!("http://{site}/").as_str()), "{urls:?}");

    // A file a check names cannot be deleted from under it.
    let files = stack.app.get(&stack.url("browser-files"), &stack.cookie).await;
    let state = files.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|f| f["name"] == "signed-in")
      .unwrap();
    assert_eq!(state["usedBy"][0]["name"], "storage state");
    let refused = stack
      .app
      .request(
        Method::DELETE,
        &stack.url(&format!("browser-files/{}", state["id"].as_str().unwrap())),
        Some(&stack.cookie),
        None,
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    stack.stop().await;
  })
  .await;
}

/// One check on Chromium, Firefox and `WebKit` is one run with a result per
/// browser, each test titled with the browser it ran on.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn one_check_runs_on_every_browser_it_names(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let script = format!(
      r"import {{ test, expect }} from '@ferridriver/test';
test('opens the shop', async ({{ page, browserName }}) => {{
  await page.goto('http://{site}/');
  console.log('SEEN ' + browserName);
  await expect(page).toHaveTitle('Acme');
  await expect(page.locator('h1')).toHaveScreenshot('heading.png');
}});
"
    );
    let check = stack
      .create(
        "Every browser",
        json!({ "script": script, "browsers": ["webkit", "chromium", "firefox"], "context": { "locale": "de-DE" } }),
      )
      .await;
    let saved = stack
      .app
      .get(&stack.url(&format!("checks/{check}")), &stack.cookie)
      .await;
    assert_eq!(saved.body["config"]["browser"], "chromium", "{}", saved.body);
    assert_eq!(
      saved.body["config"]["browsers"],
      json!(["chromium", "firefox", "webkit"])
    );

    let run = stack.run(&check).await;
    assert_eq!(run["status"], "passed", "{run}");
    let mut browsers = seen(&run);
    browsers.sort();
    assert_eq!(browsers, ["chromium", "firefox", "webkit"]);
    let mut titles: Vec<&str> = run["detail"]["tests"]
      .as_array()
      .unwrap()
      .iter()
      .map(|t| t["title"].as_str().unwrap())
      .collect();
    titles.sort_unstable();
    assert_eq!(
      titles,
      [
        "[chromium] opens the shop",
        "[firefox] opens the shop",
        "[webkit] opens the shop"
      ]
    );
    let tests = stack
      .app
      .get(
        &stack.url(&format!("runs/{}/tests", run["id"].as_str().unwrap())),
        &stack.cookie,
      )
      .await;
    assert_eq!(
      tests.body["items"].as_array().unwrap().len(),
      3,
      "a test per browser: {}",
      tests.body
    );

    // Each browser's screenshot is its own, adopted as that browser's
    // baseline, and the next run compares each against its own.
    let comparisons = stack
      .app
      .get(
        &stack.url(&format!("visual/comparisons?check={check}&status=new,passed")),
        &stack.cookie,
      )
      .await;
    let mut browsers: Vec<&str> = comparisons.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|c| c["browser"].as_str().unwrap())
      .collect();
    browsers.sort_unstable();
    assert_eq!(browsers, ["chromium", "firefox", "webkit"], "{}", comparisons.body);
    let again = stack
      .app
      .post(&stack.url(&format!("checks/{check}/run")), &stack.cookie, json!({}))
      .await;
    assert!(again.status.is_success(), "{}", again.body);
    let runs = stack.url(&format!("checks/{check}/runs"));
    let second = eventually("the second run", || async {
      let items = stack.app.get(&runs, &stack.cookie).await.body["items"]
        .as_array()
        .cloned()?;
      (items.len() >= 2).then(|| items[0].clone())
    })
    .await;
    assert_eq!(second["status"], "passed", "{second}");
    let compared = stack
      .app
      .get(
        &stack.url(&format!(
          "visual/comparisons?run={}&status=passed",
          second["id"].as_str().unwrap()
        )),
        &stack.cookie,
      )
      .await;
    assert_eq!(compared.body["items"].as_array().unwrap().len(), 3, "{}", compared.body);
    stack.stop().await;
  })
  .await;
}

/// The same options declared in a deploy and created by an agent over MCP
/// reach the page as they do from the API: each surface takes the API's
/// own shape.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deploys_and_agents_set_the_same_options(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let expect = json!(["fr-FR", true, "granted", "AcmeBot/3.0"]);
    let probe = "[navigator.language, matchMedia('(prefers-reduced-motion: reduce)').matches,
      (await navigator.permissions.query({ name: 'notifications' })).state, navigator.userAgent]";
    let config = json!({
      "script": probe_script(Some(&format!("http://{site}/")), probe, &expect),
      "context": { "locale": "fr-FR", "reducedMotion": "reduce", "permissions": ["notifications"],
                   "userAgent": "AcmeBot/3.0" },
    });

    let deployed = stack
      .app
      .post(
        &stack.url("deploy"),
        &stack.cookie,
        json!({ "checks": [{ "key": "deployed", "name": "Deployed", "kind": "browser",
                "intervalSeconds": 3600, "locations": ["office"], "config": config }] }),
      )
      .await;
    assert_eq!(deployed.status, StatusCode::OK, "{}", deployed.body);
    let checks = stack.app.get(&stack.url("checks"), &stack.cookie).await;
    let deployed = checks.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|c| c["name"] == "Deployed")
      .unwrap()["id"]
      .as_str()
      .unwrap()
      .to_owned();

    let key = stack
      .app
      .post(
        &stack.url("api-keys"),
        &stack.cookie,
        json!({ "name": "agent", "role": "member" }),
      )
      .await;
    let token = key.body["token"].as_str().unwrap().to_owned();
    let init = mcp(
      &stack.app,
      &token,
      json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18",
              "capabilities": {}, "clientInfo": { "name": "acme-agent", "version": "1" } } }),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "ferricheck", "{init}");
    // An agent finds the names of the project's files, never their content.
    stack
      .file(
        "storage_state",
        "agent-visible",
        &json!({ "cookies": [{ "name": "sid", "value": "never-shown-to-agents", "domain": "example.com" }] }),
      )
      .await;
    let files = mcp(
      &stack.app,
      &token,
      json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "list_browser_files",
              "arguments": { "project": "web" } } }),
    )
    .await;
    assert_eq!(
      files["result"]["structuredContent"]["items"][0]["name"], "agent-visible",
      "{files}"
    );
    assert!(!files.to_string().contains("never-shown-to-agents"));
    let created = mcp(
      &stack.app,
      &token,
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "create_check", "arguments": {
              "project": "web", "check": { "name": "From an agent", "kind": "browser", "intervalSeconds": 3600,
                   "locations": [stack.location], "config": config } } } }),
    )
    .await;
    assert_ne!(created["result"]["isError"], true, "{created}");
    let checks = stack.app.get(&stack.url("checks"), &stack.cookie).await;
    let agent = checks.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|c| c["name"] == "From an agent")
      .unwrap()["id"]
      .as_str()
      .unwrap()
      .to_owned();

    for check in [deployed, agent] {
      let run = stack.run(&check).await;
      assert_eq!(run["status"], "passed", "{run}");
      assert_eq!(seen(&run), [expect.to_string()]);
    }
    stack.stop().await;
  })
  .await;
}

/// A slowed CPU slows the page's own work: the same loop takes several times
/// as long in the check that asks for it as in one that does not, run side
/// by side on the same machine.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_slower_cpu_slows_the_page(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let site = site().await;
    let script = format!(
      r"import {{ test }} from '@ferridriver/test';
test('times a loop', async ({{ page }}) => {{
  await page.goto('http://{site}/');
  const ms = await page.evaluate(async () => {{
    // Yield between chunks so Chromium's CPU throttler can account and pause
    // between tasks even on a heavily loaded CI runner.
    const start = performance.now();
    let x = 0;
    for (let chunk = 0; chunk < 10; chunk++) {{
      for (let i = 0; i < 3000000; i++) x += i % 7;
      await new Promise((resolve) => setTimeout(resolve, 0));
    }}
    return performance.now() - start + (x < 0 ? 1 : 0);
  }});
  console.log('SEEN ' + ms);
}});
"
    );
    let plain = stack.create("Full speed", json!({ "script": script })).await;
    let slowed = stack
      .create("Slowed", json!({ "script": script, "context": { "cpuSlowdown": 8 } }))
      .await;
    let mut timings = Vec::new();
    for check in [plain, slowed] {
      let run = stack.run(&check).await;
      assert_eq!(run["status"], "passed", "{run}");
      timings.push(seen(&run)[0].parse::<f64>().unwrap());
    }
    assert!(
      timings[1] > timings[0] * 1.5,
      "8 times slower should take noticeably longer: {timings:?}"
    );
    stack.stop().await;
  })
  .await;
}

/// A sign-in behind an authenticator app: the check's script fills the
/// code `totp()` derives from a secret ferricheck keeps, and the site,
/// holding the same key, accepts it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_sign_in_behind_an_authenticator_app_passes(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let stack = Stack::start(pool).await;
    let key = ferricheck_server::totp::new_secret();
    let site = serve(Router::new().route(
      "/mfa",
      get(
        move |query: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
          let given = query.get("code").cloned().unwrap_or_default();
          let now = chrono::Utc::now().timestamp();
          if ferricheck_server::totp::verify(&key, &given, now, None).is_some() {
            Html("<title>Signed in</title><p>verified</p>").into_response()
          } else {
            (StatusCode::UNAUTHORIZED, "wrong code").into_response()
          }
        },
      ),
    ))
    .await;
    let secret = stack
      .app
      .post(
        &stack.url("variables"),
        &stack.cookie,
        json!({ "kind": "secret", "name": "MFA_SECRET", "value": ferricheck_server::totp::encode(&key) }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
    let script = format!(
      r"import {{ test, expect, totp }} from '@ferridriver/test';
test('signs in with a one-time code', async ({{ page }}) => {{
  await page.goto('http://{site}/mfa?code=' + totp(process.env.MFA_SECRET));
  await expect(page.locator('p')).toHaveText('verified');
}});
"
    );
    let check = stack.create("Authenticator", json!({ "script": script })).await;
    let run = stack.run(&check).await;
    assert_eq!(run["status"], "passed", "{run}");
    assert!(!run.to_string().contains(&ferricheck_server::totp::encode(&key)));
    stack.stop().await;
  })
  .await;
}

/// One call to the MCP endpoint with an API key, answered as JSON or as an
/// event stream.
async fn mcp(app: &TestApp, token: &str, message: Value) -> Value {
  let request = http::Request::builder()
    .method(Method::POST)
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header("authorization", format!("Bearer {token}"))
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("mcp-protocol-version", "2025-06-18")
    .body(axum::body::Body::from(message.to_string()))
    .unwrap();
  let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
  let bytes = http_body_util::BodyExt::collect(response.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .find_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default())
}
