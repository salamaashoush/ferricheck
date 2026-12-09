#![cfg(test)]

//! `ferricheck projects`, how every project command finds its project, and
//! a deploy, against a real control plane on a socket.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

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
  /// Runs a command in `dir`, with `FERRICHECK_PROJECT` set when `project`
  /// names one.
  async fn run(&self, dir: &Path, project: Option<&str>, args: &[&str]) -> Ran {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"));
    command
      .args(args)
      .current_dir(dir)
      .env("FERRICHECK_URL", &self.url)
      .env("FERRICHECK_ORG", &self.org)
      .env("FERRICHECK_API_KEY", &self.key)
      .env("FERRICHECK_OUTPUT", "json")
      .env_remove("FERRICHECK_PROJECT");
    if let Some(project) = project {
      command.env("FERRICHECK_PROJECT", project);
    }
    let output = command.output().await.expect("running ferricheck");
    Ran {
      code: output.status.code().unwrap_or(-1),
      stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
      stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
  }

  /// The command's JSON document.
  async fn json(&self, dir: &Path, project: Option<&str>, args: &[&str]) -> (i32, Value) {
    let ran = self.run(dir, project, args).await;
    let document: Value = serde_json::from_str(&ran.stdout)
      .unwrap_or_else(|_| panic!("no JSON from {args:?}:\n{}\n{}", ran.stdout, ran.stderr));
    (ran.code, document)
  }

  /// The `data` of a command that must succeed.
  async fn ok(&self, dir: &Path, project: Option<&str>, args: &[&str]) -> Value {
    let (code, document) = self.json(dir, project, args).await;
    assert_eq!(code, 0, "{args:?}: {document}");
    assert_eq!(document["ok"], true, "{args:?}: {document}");
    document["data"].clone()
  }
}

fn directory(scratch: &Path, name: &str, declaration: Option<&str>) -> PathBuf {
  let dir = scratch.join(name);
  std::fs::create_dir_all(&dir).unwrap();
  if let Some(text) = declaration {
    std::fs::write(dir.join("ferricheck.toml"), text).unwrap();
  }
  dir
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn project_commands_find_their_project_and_deploy_into_it(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  let scratch = std::env::temp_dir().join(format!("ferricheck-cli-projects-{}", uuid::Uuid::now_v7()));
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
  let key = http
    .post(api(&format!("/orgs/{org}/api-keys")))
    .header("origin", ORIGIN)
    .header("cookie", &cookie)
    .json(&json!({ "name": "ops", "role": "admin" }))
    .send()
    .await
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
  let cli = Cli {
    url: base.clone(),
    org: org.clone(),
    key: key["token"].as_str().unwrap().to_owned(),
  };
  let bare = directory(&scratch, "bare", None);

  // Projects: create, list, show and rename, shaped like `locations`.
  let created = cli
    .ok(
      &bare,
      None,
      &["projects", "create", "Storefront", "--description", "The shop"],
    )
    .await;
  assert_eq!(created["slug"], "storefront", "{created}");
  assert_eq!(created["role"], "admin");
  cli.ok(&bare, None, &["projects", "create", "Payments"]).await;
  cli.ok(&bare, None, &["projects", "create", "Web"]).await;
  let listed = cli.ok(&bare, None, &["projects", "list"]).await;
  let slugs: Vec<&str> = listed
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, ["payments", "storefront", "web"]);
  let shown = cli.ok(&bare, None, &["projects", "show", "storefront"]).await;
  assert_eq!(shown["description"], "The shop");
  assert_eq!(shown["counts"]["checks"], 0);
  let human = cli
    .run(&bare, None, &["projects", "show", "storefront", "--output", "human"])
    .await;
  assert!(
    human.stdout.contains(&format!("{ORIGIN}/{org}/storefront")),
    "it names the project's page: {}",
    human.stdout
  );
  let renamed = cli
    .ok(&bare, None, &["projects", "rename", "payments", "--slug", "pay"])
    .await;
  assert_eq!(renamed["slug"], "pay");
  let reserved = cli.json(&bare, None, &["projects", "create", "Settings"]).await;
  assert_eq!(reserved.0, 1, "{}", reserved.1);
  assert_eq!(reserved.1["error"]["code"], "invalid", "{}", reserved.1);

  // With no project named anywhere, a project command fails and says which
  // projects the key reaches, rather than guessing.
  let (code, none) = cli.json(&bare, None, &["export"]).await;
  assert_eq!(code, 1, "{none}");
  let message = none["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("--project") && message.contains("FERRICHECK_PROJECT"),
    "{message}"
  );
  assert_eq!(none["data"]["projects"], json!(["pay", "storefront", "web"]), "{none}");

  // --project, then FERRICHECK_PROJECT, then the declaration in the
  // working directory.
  let declared = directory(&scratch, "declared", Some("project = \"pay\"\n"));
  let exported = |dir: PathBuf, project: Option<&'static str>, flag: Option<&'static str>| {
    let cli = &cli;
    async move {
      let mut args = vec!["export"];
      if let Some(flag) = flag {
        args.extend(["--project", flag]);
      }
      cli.ok(&dir, project, &args).await["project"].clone()
    }
  };
  assert_eq!(
    exported(declared.clone(), None, None).await,
    "pay",
    "from ferricheck.toml"
  );
  assert_eq!(
    exported(declared.clone(), Some("storefront"), None).await,
    "storefront",
    "FERRICHECK_PROJECT over the file"
  );
  assert_eq!(
    exported(declared.clone(), Some("storefront"), Some("web")).await,
    "web",
    "--project over both"
  );
  let (code, unknown) = cli.json(&bare, Some("nowhere"), &["export"]).await;
  assert_eq!(code, 1);
  assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");

  // A deploy file names its project, which the deploy goes into.
  std::fs::create_dir_all(scratch.join("site")).unwrap();
  let declaration = r#"project = "storefront"

[[check]]
key = "home"
name = "Home"
kind = "heartbeat"
intervalSeconds = 60
config = { periodSeconds = 3600 }
"#;
  let site = directory(&scratch, "site", Some(declaration));
  let deployed = cli.ok(&site, None, &["deploy"]).await;
  assert_eq!(deployed["created"], json!(["home"]), "{deployed}");
  let human = cli.run(&site, None, &["deploy", "--output", "human"]).await;
  assert!(
    human.stdout.contains("in storefront") && human.stdout.contains(&format!("{ORIGIN}/{org}/storefront/checks")),
    "{}",
    human.stdout
  );
  let checks = cli.ok(&site, None, &["projects", "show", "storefront"]).await;
  assert_eq!(checks["counts"]["checks"], 1);
  let (code, disagreeing) = cli.json(&site, Some("pay"), &["deploy"]).await;
  assert_eq!(code, 1, "{disagreeing}");
  assert!(
    disagreeing["error"]["message"]
      .as_str()
      .unwrap()
      .contains("declares project storefront"),
    "{disagreeing}"
  );
  let nameless = directory(&scratch, "nameless", Some("[[check]]\nkey = \"x\"\n"));
  let (code, missing) = cli.json(&nameless, None, &["deploy"]).await;
  assert_eq!(code, 1);
  assert!(
    missing["error"]["message"]
      .as_str()
      .unwrap()
      .contains("names no project"),
    "{missing}"
  );
  std::fs::remove_dir_all(scratch).ok();
}
