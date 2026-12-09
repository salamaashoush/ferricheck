#![cfg(test)]

//! `ferricheck login`, `logout` and `whoami` against a real control plane
//! on a socket. The test is the person's browser: it follows the sign-in
//! link, approves on the consent screen's API, and sends the redirect back
//! to the CLI's loopback listener, or types the device flow's code. The
//! login is stored in a temporary directory, never the user's own.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt as _, BufReader};

fn config(storage: &Path, public: &str) -> ServerConfig {
  ServerConfig {
    database_url: "postgres://unused".to_owned(),
    database_pool: 8,
    database_background_pool: 4,
    database_claim_pool: 2,
    database_statement_timeout_seconds: 30,
    database_background_statement_timeout_seconds: 300,
    database_idle_transaction_timeout_seconds: 60,
    session_url: None,
    bind: "127.0.0.1:0".parse().unwrap(),
    public_url: public.parse().unwrap(),

    releases_url: "https://example.com/releases".parse().unwrap(),
    cli_release: None,
    build_sha: None,
    secret_key: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".to_owned(),
    secret_keys_previous: String::new(),
    storage: format!("file://{}", storage.display()),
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
    edition: Edition::SelfHosted,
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

/// A control plane on a socket whose public URL is its own address, and a
/// person signed up there with their organization.
struct Stack {
  base: String,
  org: String,
  cookie: String,
  http: reqwest::Client,
  config_dir: PathBuf,
  scratch: PathBuf,
}

impl Stack {
  async fn start(connect: PgConnectOptions) -> Self {
    // The listener, the background loops and a runner each hold one.
    let pool = PgPoolOptions::new()
      .max_connections(10)
      .connect_with(connect)
      .await
      .unwrap();
    let scratch = std::env::temp_dir().join(format!("ferricheck-login-{}", uuid::Uuid::now_v7()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = ferricheck_server::AppState::new(pool, config(&scratch.join("storage"), &base)).unwrap();
    ferricheck_server::engine::spawn_hub(&state);
    ferricheck_server::engine::spawn_all(&state);
    let router = ferricheck_server::api::router(state, None);
    tokio::spawn(async move {
      axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .unwrap();
    });
    let http = reqwest::Client::builder()
      .redirect(reqwest::redirect::Policy::none())
      .build()
      .unwrap();
    let signup = http
      .post(format!("{base}/api/v1/auth/signup"))
      .header("origin", &base)
      .json(&json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" }))
      .send()
      .await
      .unwrap();
    let cookie = signup.headers()["set-cookie"]
      .to_str()
      .unwrap()
      .split(';')
      .next()
      .unwrap()
      .to_owned();
    let org = http
      .post(format!("{base}/api/v1/orgs"))
      .header("origin", &base)
      .header("cookie", &cookie)
      .json(&json!({ "name": "Acme" }))
      .send()
      .await
      .unwrap()
      .json::<Value>()
      .await
      .unwrap()["slug"]
      .as_str()
      .unwrap()
      .to_owned();
    let stack = Self {
      base,
      org,
      cookie,
      http,
      config_dir: scratch.join("config"),
      scratch,
    };
    let created = stack
      .post("/api/v1/orgs/{org}/projects", json!({ "name": "Web" }))
      .await;
    assert_eq!(created["slug"], "web", "{created}");
    stack
  }

  async fn post(&self, path: &str, body: Value) -> Value {
    self
      .http
      .post(format!("{}{}", self.base, path.replace("{org}", &self.org)))
      .header("origin", &self.base)
      .header("cookie", &self.cookie)
      .json(&body)
      .send()
      .await
      .unwrap()
      .json()
      .await
      .unwrap()
  }

  async fn get(&self, path: &str) -> Value {
    self
      .http
      .get(format!("{}{path}", self.base))
      .header("cookie", &self.cookie)
      .send()
      .await
      .unwrap()
      .json()
      .await
      .unwrap()
  }

  /// The CLI, with nothing from the developer's own environment.
  fn command(&self, args: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"));
    command
      .args(args)
      .env("FERRICHECK_CONFIG_DIR", &self.config_dir)
      .env_remove("FERRICHECK_URL")
      .env_remove("FERRICHECK_ORG")
      .env_remove("FERRICHECK_API_KEY")
      .env_remove("FERRICHECK_PROJECT")
      .env_remove("FERRICHECK_OUTPUT")
      .env_remove("FERRICHECK_ID_TOKEN")
      .env_remove("ACTIONS_ID_TOKEN_REQUEST_URL")
      .env_remove("GITHUB_ACTIONS")
      .env_remove("GITLAB_CI")
      .env_remove("BUILDKITE")
      .kill_on_drop(true);
    command
  }

  async fn run(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, Value, String) {
    let mut command = self.command(args);
    command.arg("--output").arg("json");
    for (name, value) in env {
      command.env(name, value);
    }
    let output = command.output().await.unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let document = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (
      output.status.code().unwrap_or(-1),
      document,
      String::from_utf8_lossy(&output.stderr).into_owned(),
    )
  }

  fn stored(&self) -> Value {
    serde_json::from_slice(&std::fs::read(self.config_dir.join("credentials.json")).unwrap()).unwrap()
  }

  /// Approves an authorization request as the person, with `scopes`.
  async fn approve(&self, request: &str, scopes: &[&str]) -> Value {
    let consent = self.get(&format!("/api/v1/oauth/requests/{request}")).await;
    assert_eq!(consent["client"]["name"], "ferricheck CLI", "{consent}");
    assert_eq!(consent["resource"], "api", "{consent}");
    assert_eq!(consent["deviceName"], "build-box", "{consent}");
    self
      .post(
        &format!("/api/v1/oauth/requests/{request}/approve"),
        json!({ "orgs": [self.org], "scopes": scopes }),
      )
      .await
  }
}

/// The stderr line holding what `prefix` starts, read as the CLI prints it.
async fn line_starting(lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStderr>>, find: &str) -> String {
  loop {
    let line = lines
      .next_line()
      .await
      .unwrap()
      .unwrap_or_else(|| panic!("the CLI ended without printing {find}"));
    if let Some(at) = line.find(find) {
      return line[at..].trim().to_owned();
    }
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn login_through_the_browser_then_refresh_and_logout(_: PgPoolOptions, connect: PgConnectOptions) {
  let stack = Stack::start(connect).await;
  let mut login = stack
    .command(&[
      "login",
      "--url",
      &stack.base,
      "--no-browser",
      "--device-name",
      "build-box",
    ])
    .stderr(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
  let mut lines = BufReader::new(login.stderr.take().unwrap()).lines();
  let link = line_starting(&mut lines, &format!("{}/api/v1/oauth/authorize?", stack.base)).await;
  let link = url::Url::parse(&link).unwrap();
  let pair = |name: &str| {
    link
      .query_pairs()
      .find(|(key, _)| key == name)
      .map(|(_, value)| value.into_owned())
  };
  assert_eq!(pair("client_id").as_deref(), Some("ferricheck-cli"));
  assert_eq!(pair("resource"), Some(format!("{}/api", stack.base)));
  assert_eq!(pair("code_challenge_method").as_deref(), Some("S256"));
  assert!(
    pair("redirect_uri").unwrap().starts_with("http://127.0.0.1:"),
    "a loopback IP literal, never localhost"
  );

  // The browser: the link parks the request and lands on the consent screen.
  let parked = stack.http.get(link.as_str()).send().await.unwrap();
  let landing = url::Url::parse(parked.headers()["location"].to_str().unwrap()).unwrap();
  let request = landing
    .query_pairs()
    .find(|(key, _)| key == "request")
    .unwrap()
    .1
    .into_owned();
  let approved = stack
    .approve(&request, &["checks:read", "checks:write", "suites:run"])
    .await;
  let back = approved["redirectTo"].as_str().unwrap();
  let page = reqwest::get(back).await.unwrap();
  assert!(page.text().await.unwrap().contains("Signed in"));
  let ended = login.wait_with_output().await.unwrap();
  assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stdout));

  let stored = stack.stored();
  let key = stack.base.clone();
  let filed = &stored["servers"][&key]["logins"][0];
  assert_eq!(filed["orgs"], json!([stack.org]));
  assert_eq!(stored["default"], key);
  assert_eq!(filed["user"], "salama@example.com");
  assert_eq!(filed["resource"], format!("{}/api", stack.base));
  assert!(filed["accessToken"].as_str().unwrap().starts_with("fcoa_"));
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(stack.config_dir.join("credentials.json"))
      .unwrap()
      .permissions()
      .mode();
    assert_eq!(mode & 0o777, 0o600);
  }

  // Commands find the server, the organization and the token by themselves.
  let (code, listed, stderr) = stack.run(&["projects", "list"], &[]).await;
  assert_eq!(code, 0, "{listed}\n{stderr}");
  assert_eq!(listed["data"][0]["slug"], "web", "{listed}");
  let (code, who, _) = stack.run(&["whoami"], &[]).await;
  assert_eq!(code, 0, "{who}");
  assert_eq!(who["data"]["credential"], "login");
  assert_eq!(who["data"]["org"], stack.org.as_str());
  assert_eq!(who["data"]["whoami"]["client"], "ferricheck CLI");
  assert_eq!(who["data"]["whoami"]["user"]["email"], "salama@example.com");

  // An API key comes first, so a bad one fails rather than falling back.
  let (code, refused, _) = stack
    .run(
      &["projects", "list"],
      &[("FERRICHECK_API_KEY", "fck_wrong"), ("FERRICHECK_ORG", &stack.org)],
    )
    .await;
  assert_eq!(code, 1, "{refused}");
  assert_eq!(refused["error"]["code"], "unauthenticated", "{refused}");

  // An access token about to expire is renewed, and the renewal stored.
  let mut store = stack.stored();
  let before = filed["accessToken"].as_str().unwrap().to_owned();
  store["servers"][&key]["logins"][0]["expiresAt"] = json!(0);
  std::fs::write(stack.config_dir.join("credentials.json"), store.to_string()).unwrap();
  let (code, listed, stderr) = stack.run(&["projects", "list"], &[]).await;
  assert_eq!(code, 0, "{listed}\n{stderr}");
  let renewed = stack.stored()["servers"][&key]["logins"][0].clone();
  assert_ne!(renewed["accessToken"], before);
  assert!(renewed["expiresAt"].as_i64().unwrap() > 0);

  // The grant is the person's connected agent, the CLI on this machine.
  let agents = stack.get("/api/v1/me/agents").await;
  assert_eq!(agents["items"][0]["clientName"], "ferricheck CLI", "{agents}");
  assert_eq!(agents["items"][0]["deviceName"], "build-box");
  assert_eq!(agents["items"][0]["resource"], "api");

  // Its token is for the API: the MCP endpoint refuses it.
  let token = renewed["accessToken"].as_str().unwrap();
  let mcp = stack
    .http
    .post(format!("{}/mcp", stack.base))
    .bearer_auth(token)
    .header("accept", "application/json, text/event-stream")
    .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
    .send()
    .await
    .unwrap();
  assert_eq!(mcp.status(), reqwest::StatusCode::UNAUTHORIZED);

  // Logging out revokes the grant and forgets the login.
  let (code, out, stderr) = stack.run(&["logout"], &[]).await;
  assert_eq!(code, 0, "{out}\n{stderr}");
  assert_eq!(out["data"]["ended"][0]["revoked"], true, "{out}");
  assert_eq!(stack.get("/api/v1/me/agents").await["items"], json!([]));
  assert_eq!(stack.stored()["servers"], json!({}));
  let gone = stack
    .http
    .get(format!("{}/api/v1/orgs/{}/projects", stack.base, stack.org))
    .bearer_auth(token)
    .send()
    .await
    .unwrap();
  assert_eq!(gone.status(), reqwest::StatusCode::UNAUTHORIZED);
  let (code, out, _) = stack.run(&["projects", "list"], &[]).await;
  assert_eq!(code, 1);
  assert!(
    out["error"]["message"].as_str().unwrap().contains("ferricheck login"),
    "{out}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn login_with_a_code_where_no_browser_opens(_: PgPoolOptions, connect: PgConnectOptions) {
  let stack = Stack::start(connect).await;
  let mut login = stack
    .command(&["login", "--url", &stack.base, "--device", "--device-name", "build-box"])
    .stderr(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
  let mut lines = BufReader::new(login.stderr.take().unwrap()).lines();
  let verification = line_starting(&mut lines, "To sign in, open ").await;
  assert!(
    verification.contains(&format!("{}/device", stack.base)),
    "{verification}"
  );
  // The code is on a line of its own, `ABCD-EFGH`.
  let code = loop {
    let line = lines.next_line().await.unwrap().unwrap();
    let trimmed = line.trim();
    if trimmed.len() == 9 && trimmed.as_bytes()[4] == b'-' {
      break trimmed.to_owned();
    }
  };
  let lookup = stack
    .post(
      "/api/v1/oauth/device/lookup",
      json!({ "userCode": code.to_lowercase().replace('-', " ") }),
    )
    .await;
  let request = lookup["request"].as_str().unwrap_or_else(|| panic!("{lookup}"));
  let consent = stack.get(&format!("/api/v1/oauth/requests/{request}")).await;
  assert_eq!(consent["userCode"], code.as_str(), "the screen shows the code to check");
  assert!(consent["redirectUri"].is_null());
  let approved = stack.approve(request, &["checks:read"]).await;
  assert!(approved["redirectTo"].is_null(), "{approved}");
  let ended = tokio::time::timeout(std::time::Duration::from_secs(60), login.wait_with_output())
    .await
    .expect("the CLI's poll found the grant")
    .unwrap();
  assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stdout));
  let (code, who, _) = stack.run(&["whoami"], &[]).await;
  assert_eq!(code, 0, "{who}");
  assert_eq!(
    who["data"]["whoami"]["organizations"][0]["scopes"],
    json!(["checks:read"])
  );
  let reused = stack
    .post("/api/v1/oauth/device/lookup", json!({ "userCode": "BCDF-GHJK" }))
    .await;
  assert_eq!(reused["error"]["field"], "userCode", "{reused}");
}

fn ferridriver() -> PathBuf {
  std::env::var_os("FERRICHECK_FERRIDRIVER").map_or_else(|| "ferridriver".into(), Into::into)
}

/// Signs the CLI in with the device flow, the way an agent's person would
/// from another machine, granting `scopes`.
async fn device_login(stack: &Stack, scopes: &[&str]) {
  let mut login = stack
    .command(&["login", "--url", &stack.base, "--device", "--device-name", "build-box"])
    .stderr(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
  let mut lines = BufReader::new(login.stderr.take().unwrap()).lines();
  let code = loop {
    let line = lines.next_line().await.unwrap().expect("the CLI printed its code");
    let trimmed = line.trim().to_owned();
    if trimmed.len() == 9 && trimmed.as_bytes()[4] == b'-' {
      break trimmed;
    }
  };
  let lookup = stack
    .post("/api/v1/oauth/device/lookup", json!({ "userCode": code }))
    .await;
  stack.approve(lookup["request"].as_str().unwrap(), scopes).await;
  let ended = tokio::time::timeout(std::time::Duration::from_secs(60), login.wait_with_output())
    .await
    .expect("the CLI's poll found the grant")
    .unwrap();
  assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stdout));
}

/// An agent's loop with nothing but a stored login: it runs the specs it
/// wrote on the project's workers, the run fails, and it reads which test
/// failed and why, with the same credentials.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_signed_in_runs_local_specs_and_reads_what_failed(_: PgPoolOptions, connect: PgConnectOptions) {
  let stack = Stack::start(connect).await;
  device_login(&stack, &["checks:read", "suites:run"]).await;
  let location = stack
    .post("/api/v1/orgs/{org}/locations", json!({ "name": "Office" }))
    .await;
  let runner = stack
    .post(
      &format!(
        "/api/v1/orgs/{{org}}/locations/{}/keys",
        location["id"].as_str().unwrap()
      ),
      json!({ "name": "grid-1" }),
    )
    .await;
  let shutdown = tokio_util::sync::CancellationToken::new();
  let worker = tokio::spawn(ferricheck_runner::run(
    ferricheck_runner::RunnerConfig {
      url: stack.base.parse().unwrap(),
      location_key: Some(runner["token"].as_str().unwrap().to_owned()),
      token: None,
      name: Some("grid-1".to_owned()),
      concurrency: 2,
      browsers: 2,
      ferridriver: ferridriver(),
      work_dir: Some(stack.scratch.join("worker")),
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

  let suite = stack.scratch.join("suite");
  std::fs::create_dir_all(suite.join("tests")).unwrap();
  std::fs::write(
    suite.join("ferridriver.toml"),
    "[test]\ntestDir = \"tests\"\nretries = 0\n",
  )
  .unwrap();
  std::fs::write(
    suite.join("tests/cart.spec.ts"),
    "import { test, expect } from '@ferridriver/test';\n\
     test('adds an item', async () => { expect([1].length).toBe(1); });\n\
     test('totals the cart', async () => { expect(2 + 2).toBe(5); });\n",
  )
  .unwrap();
  let mut run = stack.command(&["run", "--project", "web", "--location", "office", "--output", "json"]);
  run.current_dir(&suite).env("FERRICHECK_FERRIDRIVER", ferridriver());
  let ran = run.output().await.unwrap();
  let document: Value = serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null);
  assert_eq!(
    ran.status.code(),
    Some(1),
    "the tests failed, so the run does: {document}\n{}",
    String::from_utf8_lossy(&ran.stderr)
  );
  let id = document["data"]["id"]
    .as_str()
    .or_else(|| document["error"]["data"]["id"].as_str())
    .map(str::to_owned)
    .or_else(|| {
      String::from_utf8_lossy(&ran.stderr)
        .split_whitespace()
        .find(|word| uuid::Uuid::parse_str(word.trim_matches(':')).is_ok())
        .map(|word| word.trim_matches(':').to_owned())
    })
    .unwrap_or_else(|| panic!("no suite run id in {document}"));

  // What failed, read with the stored login as an agent's tools read it.
  let stored = stack.stored();
  let token = stored["servers"][&stack.base]["logins"][0]["accessToken"]
    .as_str()
    .unwrap()
    .to_owned();
  let failing: Value = stack
    .http
    .get(format!(
      "{}/api/v1/orgs/{}/projects/web/suite-runs/{id}/tests?outcome=failed",
      stack.base, stack.org
    ))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
  let failing = failing["items"].as_array().unwrap_or_else(|| panic!("{failing}"));
  assert_eq!(failing.len(), 1, "{failing:?}");
  assert_eq!(
    failing[0]["titlePath"].as_array().unwrap().last().unwrap(),
    "totals the cart"
  );
  let error = failing[0]["error"].to_string();
  assert!(error.contains('5'), "the failure says what was expected: {error}");
  shutdown.cancel();
  let _ = worker.await;
}
