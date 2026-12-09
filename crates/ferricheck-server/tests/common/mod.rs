#![cfg(test)]
// Each test binary uses part of these helpers.
#![allow(
  dead_code,
  reason = "shared test harness; each integration test binary uses a subset of helpers"
)]

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, header};
use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use ferricheck_server::{AppState, api};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tower::ServiceExt;

pub const ORIGIN: &str = "http://localhost:3000";

/// What a project holds, by the first segment of its routes.
const IN_PROJECT: [&str; 16] = [
  "checks",
  "runs",
  "batches",
  "jobs",
  "deploy",
  "export",
  "environments",
  "browser-files",
  "tunnels",
  "suite-runs",
  "tests",
  "sessions",
  "recordings",
  "drafts",
  "visual",
  "incidents",
];

/// The project [`TestApp::signup`] names first in each organization.
pub const PROJECT: &str = "web";

/// A work directory of its own for a runner process a test starts: a
/// runner joining with a location key keeps its identity there, so two
/// sharing one would be one runner.
pub fn runner_dir() -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!("{RUNNER_DIR}{}", uuid::Uuid::now_v7()));
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

const RUNNER_DIR: &str = "ferricheck-runner-";

/// A runner process's work, until it ends or the test drops it; then the
/// work directory `runner_dir` made for it goes too.
pub async fn run_runner(
  config: ferricheck_runner::RunnerConfig,
  shutdown: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
  let _dir = config.work_dir.clone().map(RunnerDir);
  ferricheck_runner::run(config, shutdown).await
}

struct RunnerDir(std::path::PathBuf);

impl Drop for RunnerDir {
  fn drop(&mut self) {
    let made_here = self.0.parent() == Some(std::env::temp_dir().as_path())
      && self
        .0
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(RUNNER_DIR));
    if made_here {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }
}

/// `rest` under the organization `org`, inside its first project when it is
/// something a project holds.
pub fn org_path(org: &str, rest: &str) -> String {
  let first = rest.split(['/', '?']).next().unwrap_or_default();
  if IN_PROJECT.contains(&first) {
    format!("/api/v1/orgs/{org}/projects/{PROJECT}/{rest}")
  } else {
    format!("/api/v1/orgs/{org}/{rest}")
  }
}

pub fn config(database_url: String) -> ServerConfig {
  ServerConfig {
    database_url,
    database_pool: 8,
    database_background_pool: 4,
    database_claim_pool: 2,
    database_statement_timeout_seconds: 30,
    database_background_statement_timeout_seconds: 300,
    database_idle_transaction_timeout_seconds: 60,
    session_url: None,
    bind: "127.0.0.1:0".parse().unwrap(),
    public_url: ORIGIN.parse().unwrap(),
    releases_url: "https://example.com/releases".parse().unwrap(),
    cli_release: None,
    build_sha: None,
    secret_key: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".to_owned(),
    secret_keys_previous: String::new(),
    storage: format!(
      "file://{}",
      std::env::temp_dir()
        .join(format!("ferricheck-test-{}", uuid::Uuid::now_v7()))
        .display()
    ),
    smtp_url: None,
    email: Email::Off,
    mail_from: "ferricheck <alerts@example.com>".to_owned(),
    invitation_seconds: 604_800,
    ai_provider: None,
    ai_api_key: None,
    anthropic_api_key: None,
    openai_api_key: None,
    bedrock_region: None,
    bedrock_access_key_id: None,
    bedrock_secret_access_key: None,
    bedrock_session_token: None,
    bedrock_bearer_token: None,
    ai_model: "test".to_owned(),
    ai_base_url: None,
    ai_url: "https://api.anthropic.com".parse().unwrap(),
    ai_agent_model: "test".to_owned(),
    ai_triage_model: "test-triage".to_owned(),
    ai_agent_effort: ferricheck_server::ai::messages::Effort::Low,
    ai_diagnosis_effort: ferricheck_server::ai::messages::Effort::Low,
    retention_days: 90,
    run_detail_days: 30,
    github_client_id: None,
    github_client_secret: None,
    google_client_id: None,
    google_client_secret: None,
    oauth_test_base: None,
    vendor_test_base: None,
    edition: Edition::Cloud,
    admin_email: None,
    admin_password: None,
    stripe_secret_key: None,
    stripe_webhook_secret: None,
    stripe_pro_price: None,
    stripe_pro_usage_price: None,
    stripe_team_price: None,
    stripe_team_usage_price: None,
    stripe_agent_price: None,
    stripe_trial_days: 14,
    sales_contact: None,
    stripe_api_base: "https://api.stripe.com".parse().unwrap(),
    twilio: ferricheck_server::config::TwilioConfig::default(),
    signup: Signup::Open,
    trust_proxy: false,
    auth_attempts: 20,
    allow_private_egress: true,
    egress: EgressConfig::default(),
    dns_resolver: None,
    internal_url: None,
    recording_max_minutes: 15,
    recording_idle_seconds: 300,
    role: Role::All,
    runner_image: None,
    tunnel_image: None,
    runner_prune_days: 7,
    min_runner_version: None,
    min_tunnel_version: None,
    operator_org: None,
    public_locations: Vec::new(),
    operator_api_key: None,
    operator_heartbeat_url: None,
    runs_jobs: false,
    metrics_token: None,
    metrics_bind: None,
    sandbox_image: None,
  }
}

/// Upserts `organization_billing.assigned_plan` for an organization identified by id.
pub async fn assign_plan(pool: &PgPool, org_id: uuid::Uuid, plan: &str) {
  sqlx::query(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     VALUES ($1, $2)
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan",
  )
  .bind(org_id)
  .bind(plan)
  .execute(pool)
  .await
  .unwrap();
}

/// Upserts `organization_billing.assigned_plan` for an organization identified by slug.
pub async fn assign_plan_by_slug(pool: &PgPool, slug: &str, plan: &str) {
  sqlx::query(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     SELECT id, $2 FROM organizations WHERE slug = $1
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan",
  )
  .bind(slug)
  .bind(plan)
  .execute(pool)
  .await
  .unwrap();
}

pub struct TestApp {
  pub state: AppState,
  pub router: Router,
}

/// Sends a JSON request with a session cookie through `router`, from its own
/// task, answering only the status.
pub async fn send_json(router: Router, method: Method, path: &str, cookie: &str, body: Value) -> StatusCode {
  let request = Request::builder()
    .method(method)
    .uri(path)
    .header(header::ORIGIN, ORIGIN)
    .header(header::COOKIE, cookie)
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(body.to_string()))
    .unwrap();
  router.oneshot(request).await.unwrap().status()
}

pub struct Response {
  pub status: StatusCode,
  pub body: Value,
  pub set_cookie: Option<String>,
  pub headers: http::HeaderMap,
}

/// Runs `test` against a pool of its own. A test of the whole system has a
/// listener, a runner and background loops each holding a connection, and
/// sqlx's test pools share 20 connections across the process, so a dozen
/// such tests at once deadlock waiting on each other.
pub async fn system<F, Fut>(connect: PgConnectOptions, test: F)
where
  F: FnOnce(PgPool) -> Fut,
  Fut: Future<Output = ()>,
{
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  test(pool.clone()).await;
  pool.close().await;
}

/// Ends the background loops and the event hub a test started, so none of
/// them keeps the test's pool open after it returns.
impl Drop for TestApp {
  fn drop(&mut self) {
    self.state.shutdown.cancel();
  }
}

impl TestApp {
  pub fn new(pool: PgPool) -> Self {
    Self::with(pool, |_| {})
  }

  pub fn with(pool: PgPool, tweak: impl FnOnce(&mut ServerConfig)) -> Self {
    let mut config = config("postgres://unused".to_owned());
    tweak(&mut config);
    let state = AppState::new(pool, config).unwrap();
    let router = api::router(state.clone(), None);
    Self { state, router }
  }

  pub async fn request(&self, method: Method, path: &str, auth: Option<&str>, body: Option<Value>) -> Response {
    self.request_with(method, path, auth, body, &[]).await
  }

  /// A request carrying extra headers, such as `Idempotency-Key`.
  pub async fn request_with(
    &self,
    method: Method,
    path: &str,
    auth: Option<&str>,
    body: Option<Value>,
    headers: &[(&str, &str)],
  ) -> Response {
    let mut builder = Request::builder().method(method).uri(path);
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("origin")) {
      builder = builder.header(header::ORIGIN, ORIGIN);
    }
    for (name, value) in headers {
      builder = builder.header(*name, *value);
    }
    if let Some(auth) = auth {
      builder = if ["fck_", "fcr_", "fcj_", "fcl_", "fcs_"]
        .iter()
        .any(|prefix| auth.starts_with(prefix))
      {
        builder.header(header::AUTHORIZATION, format!("Bearer {auth}"))
      } else {
        builder.header(header::COOKIE, auth)
      };
    }
    let request = match body {
      Some(body) => builder
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string())),
      None => builder.body(Body::empty()),
    }
    .unwrap();
    let response = self.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let set_cookie = response
      .headers()
      .get(header::SET_COOKIE)
      .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
      Value::Null
    } else {
      serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Response {
      status,
      body,
      set_cookie,
      headers,
    }
  }

  /// A GET whose body is bytes, not JSON: artifacts, frames, ranges.
  pub async fn raw(&self, path: &str, auth: &str, range: Option<&str>) -> (StatusCode, http::HeaderMap, Bytes) {
    let mut builder = Request::builder()
      .method(Method::GET)
      .uri(path)
      .header(header::ORIGIN, ORIGIN)
      .header(header::COOKIE, auth);
    if let Some(range) = range {
      builder = builder.header(header::RANGE, range);
    }
    let response = self
      .router
      .clone()
      .oneshot(builder.body(Body::empty()).unwrap())
      .await
      .unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    (
      status,
      headers,
      response.into_body().collect().await.unwrap().to_bytes(),
    )
  }

  /// Any request whose response headers or non-JSON body matter: rate
  /// limits, exports.
  pub async fn send_raw(
    &self,
    method: Method,
    path: &str,
    auth: &str,
    body: Option<Value>,
  ) -> (StatusCode, http::HeaderMap, Bytes) {
    let mut builder = Request::builder()
      .method(method)
      .uri(path)
      .header(header::ORIGIN, ORIGIN);
    builder = if auth.starts_with("fck_") {
      builder.header(header::AUTHORIZATION, format!("Bearer {auth}"))
    } else {
      builder.header(header::COOKIE, auth)
    };
    let request = match body {
      Some(body) => builder
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string())),
      None => builder.body(Body::empty()),
    }
    .unwrap();
    let response = self.router.clone().oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    (
      status,
      headers,
      response.into_body().collect().await.unwrap().to_bytes(),
    )
  }

  /// A request whose body is bytes of `content_type`, such as an upload.
  pub async fn send_bytes(
    &self,
    method: Method,
    path: &str,
    auth: &str,
    content_type: &str,
    bytes: Vec<u8>,
  ) -> (StatusCode, Value) {
    let request = Request::builder()
      .method(method)
      .uri(path)
      .header(header::ORIGIN, ORIGIN)
      .header(header::COOKIE, auth)
      .header(header::CONTENT_TYPE, content_type)
      .body(Body::from(bytes))
      .unwrap();
    let response = self.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
  }

  pub async fn get(&self, path: &str, auth: &str) -> Response {
    self.request(Method::GET, path, Some(auth), None).await
  }

  pub async fn post(&self, path: &str, auth: &str, body: Value) -> Response {
    self.request(Method::POST, path, Some(auth), Some(body)).await
  }

  /// Makes the account behind `cookie` staff, as `ferricheck-server operator grant
  /// --staff` does on the control plane's host: signing up never does.
  pub async fn make_staff(&self, cookie: &str) {
    let me = self.get("/api/v1/me", cookie).await;
    let email = me.body["user"]["email"].as_str().unwrap().to_owned();
    sqlx::query!("UPDATE users SET is_staff = true WHERE email = $1", email)
      .execute(&self.state.db)
      .await
      .unwrap();
  }

  /// Signs up, then makes the organization with its first project
  /// [`PROJECT`] as onboarding does, and returns the session cookie and the
  /// new organization's slug.
  pub async fn signup(&self, email: &str, org: &str) -> (String, String) {
    let response = self
      .request(
        Method::POST,
        "/api/v1/auth/signup",
        None,
        Some(json!({ "name": "Salama", "email": email, "password": "correct horse battery" })),
      )
      .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    let cookie = response.set_cookie.unwrap();
    // From the server's own origin, which a test may have moved off ORIGIN.
    let origin = self.state.config.public_url.origin().ascii_serialization();
    let created = self
      .request_with(
        Method::POST,
        "/api/v1/orgs",
        Some(&cookie),
        Some(json!({ "name": org, "project": { "name": "Web", "slug": PROJECT } })),
        &[("origin", &origin)],
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["project"], PROJECT, "{}", created.body);
    (cookie, created.body["slug"].as_str().unwrap().to_owned())
  }

  pub async fn project(&self, cookie: &str, org: &str) -> String {
    let projects = self.get(&format!("/api/v1/orgs/{org}/projects"), cookie).await;
    projects.body["items"][0]["id"].as_str().unwrap().to_owned()
  }

  /// A private location with one runner; returns (location id, the
  /// runner's session token).
  pub async fn location(&self, cookie: &str, org: &str) -> (String, String) {
    let (id, key) = self.location_with_key(cookie, org).await;
    (id, self.register(&key, "runner-1").await)
  }

  /// A private location and a key for the runner processes a test starts
  /// there; returns (location id, location key).
  pub async fn location_with_key(&self, cookie: &str, org: &str) -> (String, String) {
    let id = self.new_location(cookie, org).await;
    let key = self.location_key(cookie, org, &id).await;
    (id, key)
  }

  /// A private location with no key and no runner; returns its id.
  pub async fn new_location(&self, cookie: &str, org: &str) -> String {
    let location = self
      .post(
        &format!("/api/v1/orgs/{org}/locations"),
        cookie,
        json!({ "name": "Office" }),
      )
      .await;
    assert_eq!(location.status, StatusCode::CREATED, "{}", location.body);
    location.body["id"].as_str().unwrap().to_owned()
  }

  /// A runner from before location keys, added with a token of its own, as
  /// an install that predates them still has.
  pub async fn runner_from_before_keys(&self, location: &str, name: &str) -> String {
    let token = ferricheck_server::crypto::new_token(api::locations::RUNNER_TOKEN_PREFIX);
    sqlx::query("INSERT INTO runners (location_id, name, token_hash) VALUES ($1::uuid, $2, $3)")
      .bind(location)
      .bind(name)
      .bind(ferricheck_server::crypto::hash_token(&token))
      .execute(&self.state.db)
      .await
      .unwrap();
    token
  }

  /// A new key of the location, which runners join it with.
  pub async fn location_key(&self, cookie: &str, org: &str, location: &str) -> String {
    let key = self
      .post(
        &format!("/api/v1/orgs/{org}/locations/{location}/keys"),
        cookie,
        json!({ "name": "test runners" }),
      )
      .await;
    assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
    key.body["token"].as_str().unwrap().to_owned()
  }

  /// Registers a new runner named `name` with a location key, as a runner
  /// process does when it starts; returns its session token.
  pub async fn register(&self, key: &str, name: &str) -> String {
    self.register_as(key, name, every_job(4)).await
  }

  /// [`Self::register`] for a runner that says it has `capabilities`.
  pub async fn register_as(&self, key: &str, name: &str, capabilities: Value) -> String {
    let registered = self
      .post(
        "/runner/v1/register",
        key,
        json!({ "instance": uuid::Uuid::now_v7(), "name": name, "hostname": name, "version": "test",
                "protocol": PROTOCOL, "capabilities": capabilities }),
      )
      .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    registered.body["sessionToken"].as_str().unwrap().to_owned()
  }

  /// Claims as a runner of the current protocol that runs every kind of
  /// job on every browser, and starts each job it is offered, as a runner
  /// does.
  pub async fn start_jobs(&self, runner: &str, capacity: u32) -> Vec<Started> {
    let claimed = self
      .post(
        "/runner/v1/claim",
        runner,
        json!({ "capacity": capacity, "waitMs": 0, "version": "test", "protocol": PROTOCOL,
                "capabilities": every_job(capacity) }),
      )
      .await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    let mut started = Vec::new();
    for offer in claimed.body["offers"].as_array().cloned().unwrap_or_default() {
      let id = offer["id"].as_str().unwrap().to_owned();
      let token = offer["token"].as_str().unwrap().to_owned();
      let job = self.post(&format!("/runner/v1/jobs/{id}/ack"), &token, json!({})).await;
      assert_eq!(job.status, StatusCode::OK, "{}", job.body);
      started.push(Started {
        id,
        job: job.body,
        token,
      });
    }
    started
  }
}

/// The runner protocol the control plane serves.
pub const PROTOCOL: u32 = ferricheck_core::protocol::PROTOCOL_VERSION;

/// A job a runner started, with the token it acts on the job with.
pub struct Started {
  pub id: String,
  pub job: Value,
  pub token: String,
}

/// What a runner of the current protocol that runs every kind of job, on
/// every browser and `slots` at a time, says about itself.
pub fn every_job(slots: u32) -> Value {
  json!({
    "kinds": ["run", "trial", "suite", "session"],
    "browsers": [{ "name": "chromium", "version": "1.0" }, { "name": "firefox", "version": "1.0" },
                 { "name": "webkit", "version": "1.0" }],
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": slots, "free": slots }, "browser": { "total": slots, "free": slots } },
    "labels": [],
    "isolation": "process",
  })
}

/// The SMTP a mail transport speaks, enough of it to take messages, keeping
/// each message's data.
pub struct MailSink {
  received: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl MailSink {
  pub async fn listen(port: u16) -> Self {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = received.clone();
    tokio::spawn(async move {
      while let Ok((socket, _)) = listener.accept().await {
        let kept = kept.clone();
        tokio::spawn(async move {
          let (read, mut write) = socket.into_split();
          let mut lines = tokio::io::BufReader::new(read).lines();
          write.write_all(b"220 sink ESMTP\r\n").await.unwrap();
          let mut data: Option<String> = None;
          while let Ok(Some(line)) = lines.next_line().await {
            if let Some(body) = data.as_mut() {
              if line == "." {
                // Quoted-printable, as the transport sends text: soft line
                // breaks joined, `=3D` back to `=`.
                let body = data.take().unwrap().replace("=\n", "").replace("=3D", "=");
                kept.lock().unwrap().push(body);
                write.write_all(b"250 queued\r\n").await.unwrap();
              } else {
                body.push_str(&line);
                body.push('\n');
              }
              continue;
            }
            let verb = line.split_whitespace().next().unwrap_or_default().to_uppercase();
            let reply: &[u8] = match verb.as_str() {
              "EHLO" | "HELO" => b"250 sink\r\n",
              "DATA" => {
                data = Some(String::new());
                b"354 go ahead\r\n"
              },
              "QUIT" => {
                let _ = write.write_all(b"221 bye\r\n").await;
                break;
              },
              _ => b"250 ok\r\n",
            };
            write.write_all(reply).await.unwrap();
          }
        });
      }
    });
    Self { received }
  }

  /// A sink on a port of its own, and the SMTP URL that reaches it.
  pub async fn start() -> (Self, String) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
      .unwrap()
      .local_addr()
      .unwrap()
      .port();
    (Self::listen(port).await, format!("smtp://127.0.0.1:{port}"))
  }

  pub fn messages(&self) -> Vec<String> {
    self.received.lock().unwrap().clone()
  }
}
