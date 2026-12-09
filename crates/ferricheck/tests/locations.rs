#![cfg(test)]

//! `ferricheck locations` and `ferricheck runners` against a real control
//! plane on a socket: their `--output json` documents, and runners joining
//! with a key the CLI made, through the protocol call a runner makes.

use std::net::SocketAddr;
use std::path::Path;

use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const ORIGIN: &str = "http://localhost:3000";

fn config(storage: &Path) -> ServerConfig {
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
    public_url: ORIGIN.parse().unwrap(),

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

struct Cli {
  url: String,
  org: String,
  key: String,
}

struct Ran {
  code: i32,
  stdout: String,
  stderr: String,
}

impl Cli {
  async fn run(&self, args: &[&str]) -> Ran {
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"))
      .args(args)
      .env("FERRICHECK_URL", &self.url)
      .env("FERRICHECK_ORG", &self.org)
      .env("FERRICHECK_API_KEY", &self.key)
      .env_remove("FERRICHECK_OUTPUT")
      .output()
      .await
      .expect("running ferricheck");
    Ran {
      code: output.status.code().unwrap_or(-1),
      stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
      stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
  }

  /// The `data` of a command's JSON document, which must say `ok`.
  async fn json(&self, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.extend(["--output", "json"]);
    let ran = self.run(&args).await;
    let document: Value = serde_json::from_str(&ran.stdout)
      .unwrap_or_else(|_| panic!("no JSON from {args:?}:\n{}\n{}", ran.stdout, ran.stderr));
    assert_eq!(ran.code, 0, "{args:?}: {document}");
    assert_eq!(document["ok"], true, "{args:?}: {document}");
    document["data"].clone()
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn locations_and_runners_are_managed_from_the_cli(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  let scratch = std::env::temp_dir().join(format!("ferricheck-cli-locations-{}", uuid::Uuid::now_v7()));
  let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch.join("storage"))).unwrap();
  ferricheck_server::engine::spawn_hub(&state);
  let router = ferricheck_server::api::router(state.clone(), None);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  let base = format!("http://{address}");
  let http = reqwest::Client::new();
  let api = |path: &str| format!("{base}/api/v1{path}");
  let signup = http
    .post(api("/auth/signup"))
    .header("origin", ORIGIN)
    .json(&json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" }))
    .send()
    .await
    .unwrap();
  assert!(signup.status().is_success());
  let cookie = signup.headers()["set-cookie"]
    .to_str()
    .unwrap()
    .split(';')
    .next()
    .unwrap()
    .to_owned();
  let org = http
    .post(api("/orgs"))
    .header("origin", ORIGIN)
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
  let post = |path: String, body: Value| {
    let (http, cookie) = (http.clone(), cookie.clone());
    async move {
      let response = http
        .post(path)
        .header("origin", ORIGIN)
        .header("cookie", cookie)
        .json(&body)
        .send()
        .await
        .unwrap();
      let status = response.status();
      let body: Value = response.json().await.unwrap_or(Value::Null);
      assert!(status.is_success(), "{status}: {body}");
      body
    }
  };
  post(api(&format!("/orgs/{org}/locations")), json!({ "name": "Office" })).await;
  let key = post(
    api(&format!("/orgs/{org}/api-keys")),
    json!({ "name": "ops", "role": "admin" }),
  )
  .await;
  let cli = Cli {
    url: base.clone(),
    org: org.clone(),
    key: key["token"].as_str().unwrap().to_owned(),
  };

  let listed = cli.json(&["locations", "list"]).await;
  let office = listed
    .as_array()
    .unwrap()
    .iter()
    .find(|location| location["slug"] == "office")
    .unwrap_or_else(|| panic!("{listed}"));
  assert_eq!(office["status"], "never_connected");
  assert_eq!(office["runnersTotal"], 0);
  assert_eq!(office["grant"]["allProjects"], true);

  post(api(&format!("/orgs/{org}/projects")), json!({ "name": "Payments" })).await;
  let limited = cli
    .json(&["locations", "projects", "office", "--project", "payments"])
    .await;
  assert_eq!(limited["allProjects"], false, "{limited}");
  assert_eq!(limited["projects"][0]["slug"], "payments");
  let shown = cli.run(&["locations", "projects", "office"]).await;
  assert_eq!(shown.code, 0, "{}", shown.stderr);
  assert!(
    shown.stdout.contains("office runs the work of payments."),
    "{}",
    shown.stdout
  );
  let table = cli.run(&["locations", "list"]).await;
  assert!(table.stdout.contains("PROJECTS"), "{}", table.stdout);
  let unknown = cli
    .run(&["locations", "projects", "office", "--project", "nowhere"])
    .await;
  assert_ne!(unknown.code, 0, "{}", unknown.stdout);
  let every = cli.json(&["locations", "projects", "office", "--all"]).await;
  assert_eq!(every["allProjects"], true, "{every}");

  let created = cli
    .json(&[
      "locations",
      "keys",
      "create",
      "office",
      "--name",
      "k8s",
      "--label",
      "gpu",
    ])
    .await;
  let token = created["token"].as_str().unwrap().to_owned();
  assert!(token.starts_with("fcl_"), "{created}");
  assert_eq!(created["key"]["name"], "k8s");
  assert_eq!(created["key"]["labels"], json!(["gpu"]));
  let shown = cli
    .run(&["locations", "keys", "create", "office", "--name", "spare"])
    .await;
  assert_eq!(shown.code, 0, "{}", shown.stderr);
  assert!(
    shown.stdout.contains("shown once") && shown.stdout.contains("fcl_"),
    "{}",
    shown.stdout
  );

  for pod in ["pod-a", "pod-b"] {
    let registered = http
      .post(format!("{base}/runner/v1/register"))
      .bearer_auth(&token)
      .json(
        &json!({ "instance": uuid::Uuid::now_v7(), "hostname": pod, "version": "0.1.0", "protocol": 5,
                     "capabilities": { "kinds": ["run"], "browsers": [], "browsersProbed": true, "os": "linux",
                                       "arch": "x86_64", "labels": ["subnet:a"], "isolation": "process",
                                       "slots": { "cpu": { "total": 4, "free": 4 },
                                                  "browser": { "total": 0, "free": 0 } } } }),
      )
      .send()
      .await
      .unwrap();
    assert!(registered.status().is_success(), "{}", registered.text().await.unwrap());
  }

  let listed = cli.json(&["locations", "list"]).await;
  let office = listed
    .as_array()
    .unwrap()
    .iter()
    .find(|l| l["slug"] == "office")
    .unwrap();
  assert_eq!(office["status"], "online");
  assert_eq!(office["runnersOnline"], 2);
  assert_eq!(office["versions"], json!(["0.1.0"]));
  let table = cli.run(&["locations", "list"]).await;
  let header = table.stdout.lines().next().unwrap_or_default();
  assert!(
    header.starts_with("ID ") && header.contains("RUNNERS"),
    "{}",
    table.stdout
  );
  assert!(
    table
      .stdout
      .lines()
      .any(|line| line.starts_with("office") && line.contains("2/2")),
    "{}",
    table.stdout
  );

  let keys = cli.json(&["locations", "keys", "list", "office"]).await;
  assert_eq!(keys.as_array().unwrap().len(), 2);
  assert_eq!(keys[0]["name"], "k8s");
  assert_eq!(keys[0]["runners"], 2);
  assert!(keys[0].get("token").is_none(), "a key is shown once");

  let runners = cli.json(&["runners", "list"]).await;
  let names: Vec<&str> = runners
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|r| r["name"].as_str())
    .collect();
  assert_eq!(names, ["pod-a", "pod-b"]);
  assert_eq!(runners[0]["capabilities"]["labels"], json!(["gpu", "subnet:a"]));
  assert_eq!(cli.json(&["runners", "list", "--location", "office"]).await, runners);

  let paused = cli.json(&["runners", "pause", "pod-a"]).await;
  assert_eq!(paused["status"], "paused");
  let resumed = cli.json(&["runners", "resume", "pod-a"]).await;
  assert_eq!(resumed["status"], "online");
  let draining = cli.json(&["runners", "drain", "pod-b", "--location", "office"]).await;
  assert_eq!(draining["status"], "draining");
  let by_id = runners[0]["id"].as_str().unwrap();
  let removed = cli.json(&["runners", "remove", by_id]).await;
  assert_eq!(removed["status"], "removed");
  assert_eq!(removed["name"], "pod-a");

  let missing = cli.run(&["runners", "pause", "pod-z", "--output", "json"]).await;
  assert_eq!(missing.code, 1);
  let document: Value = serde_json::from_str(&missing.stdout).unwrap();
  assert_eq!(document["error"]["code"], "not_found", "{document}");

  let revoked = cli
    .json(&["locations", "keys", "revoke", "office", "k8s", "--disconnect"])
    .await;
  assert_eq!(revoked["revoked"]["name"], "k8s");
  assert_eq!(revoked["disconnect"], true);
  assert_eq!(
    cli.json(&["runners", "list"]).await,
    json!([]),
    "its runners went with it"
  );
  let keys = cli.json(&["locations", "keys", "list", "office"]).await;
  assert_eq!(keys.as_array().unwrap().len(), 1);
  assert_eq!(keys[0]["name"], "spare");

  state.shutdown.cancel();
  pool.close().await;
  std::fs::remove_dir_all(&scratch).ok();
}
