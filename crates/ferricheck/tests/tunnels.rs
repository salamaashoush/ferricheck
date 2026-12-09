#![cfg(test)]

//! `ferricheck tunnels` against a real control plane on a socket: its
//! `--output json` documents, and an agent connecting with a key the CLI
//! made.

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
async fn tunnels_are_managed_from_the_cli(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  let scratch = std::env::temp_dir().join(format!("ferricheck-cli-tunnels-{}", uuid::Uuid::now_v7()));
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
  let signup = http
    .post(format!("{base}/api/v1/auth/signup"))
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
    .post(format!("{base}/api/v1/orgs"))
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
  let project = http
    .post(format!("{base}/api/v1/orgs/{org}/projects"))
    .header("origin", ORIGIN)
    .header("cookie", &cookie)
    .json(&json!({ "name": "Web" }))
    .send()
    .await
    .unwrap();
  assert!(project.status().is_success(), "{}", project.text().await.unwrap());
  let key = http
    .post(format!("{base}/api/v1/orgs/{org}/api-keys"))
    .header("origin", ORIGIN)
    .header("cookie", cookie)
    .json(&json!({ "name": "ops", "role": "admin" }))
    .send()
    .await
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
  let cli = Cli {
    url: base.clone(),
    org,
    key: key["token"].as_str().unwrap().to_owned(),
  };

  let created = cli
    .json(&[
      "tunnels",
      "create",
      "office",
      "--allow",
      "localhost:3000",
      "--project",
      "web",
    ])
    .await;
  assert_eq!(created["tunnel"]["name"], "office", "{created}");
  assert_eq!(created["tunnel"]["status"], "never_connected");
  let first = created["key"]["token"].as_str().unwrap().to_owned();
  assert!(first.starts_with("fct_"), "{created}");
  let printed = cli
    .run(&[
      "tunnels",
      "create",
      "lab",
      "--allow",
      "lab.example.com:443",
      "--project",
      "web",
    ])
    .await;
  assert_eq!(printed.code, 0, "{}", printed.stderr);
  assert!(
    printed.stdout.contains("FERRICHECK_TUNNEL_KEY=fct_") && printed.stdout.contains("ferricheck-tunnel"),
    "the agent's command carries the key: {}",
    printed.stdout
  );

  let listed = cli.json(&["tunnels", "list", "--project", "web"]).await;
  let names: Vec<&str> = listed
    .as_array()
    .unwrap()
    .iter()
    .map(|tunnel| tunnel["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["lab", "office"]);

  let shutdown = tokio_util::sync::CancellationToken::new();
  let mut agent = ferricheck_tunnel::start(
    ferricheck_tunnel::TunnelConfig {
      url: base.parse().unwrap(),
      key: first.clone(),
      name: Some("office".to_owned()),
      connections: 2,
      allow: Vec::new(),
      ca_file: None,
      health_addr: None,
    },
    shutdown.clone(),
  )
  .await
  .unwrap();
  tokio::time::timeout(std::time::Duration::from_secs(20), agent.ready())
    .await
    .expect("the agent connected")
    .unwrap();
  let running = tokio::spawn(agent.wait());
  let shown = cli.json(&["tunnels", "get", "office", "--project", "web"]).await;
  assert_eq!(shown["tunnel"]["status"], "online", "{shown}");
  assert_eq!(shown["agents"][0]["status"], "online");
  assert_eq!(shown["agents"][0]["socketsWanted"], 2);
  assert_eq!(shown["agents"][0]["keyName"], "default");

  let rotated = cli
    .json(&[
      "tunnels",
      "keys",
      "create",
      "office",
      "--name",
      "2026-q4",
      "--project",
      "web",
    ])
    .await;
  assert!(rotated["token"].as_str().unwrap().starts_with("fct_"));
  let keys = cli
    .json(&["tunnels", "keys", "list", "office", "--project", "web"])
    .await;
  assert_eq!(keys.as_array().unwrap().len(), 2, "{keys}");
  assert_eq!(keys[0]["agents"], 1, "{keys}");
  let revoked = cli
    .json(&[
      "tunnels",
      "keys",
      "revoke",
      "office",
      "default",
      "--disconnect",
      "--project",
      "web",
    ])
    .await;
  assert_eq!(revoked["disconnect"], true);
  assert_eq!(revoked["revoked"]["name"], "default");
  let stopped = tokio::time::timeout(std::time::Duration::from_secs(20), running)
    .await
    .expect("the agent was told to stop")
    .unwrap();
  assert!(stopped.is_err(), "its key was revoked with its agents");

  let allowlist = cli
    .json(&[
      "tunnels",
      "allowlist",
      "office",
      "--set",
      "localhost:4000",
      "--set",
      "*.corp.example.com:443",
      "--project",
      "web",
    ])
    .await;
  assert_eq!(allowlist, json!(["localhost:4000", "*.corp.example.com:443"]));

  let missing = cli
    .run(&["tunnels", "get", "nowhere", "--project", "web", "--output", "json"])
    .await;
  assert_ne!(missing.code, 0);
  let document: Value = serde_json::from_str(&missing.stdout).unwrap();
  assert_eq!(document["error"]["code"], "not_found", "{document}");

  let deleted = cli.json(&["tunnels", "delete", "office", "--project", "web"]).await;
  assert_eq!(deleted["deleted"]["name"], "office");
  let left = cli.json(&["tunnels", "list", "--project", "web"]).await;
  assert_eq!(left.as_array().unwrap().len(), 1);
  shutdown.cancel();
}
