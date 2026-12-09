#![cfg(test)]

//! `ferricheck roles`, `network` and `audit-destinations` against a real
//! control plane on a socket.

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
async fn roles_the_allowlist_and_audit_destinations_are_managed_from_the_cli(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  let scratch = std::env::temp_dir().join(format!("ferricheck-cli-access-{}", uuid::Uuid::now_v7()));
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
    .json(&json!({ "name": "Web", "slug": "web" }))
    .send()
    .await
    .unwrap();
  assert!(project.status().is_success(), "{}", project.text().await.unwrap());
  let key = http
    .post(format!("{base}/api/v1/orgs/{org}/api-keys"))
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
    org,
    key: key["token"].as_str().unwrap().to_owned(),
  };

  sqlx::query(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     SELECT id, 'enterprise' FROM organizations WHERE slug = $1
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan",
  )
  .bind(&cli.org)
  .execute(&pool)
  .await
  .unwrap();

  let made = cli
    .json(&[
      "roles",
      "create",
      "Responder",
      "--description",
      "Runs checks and answers incidents",
      "--project-action",
      "checks.run",
      "--project-action",
      "incidents.respond",
    ])
    .await;
  assert_eq!(made["base"], "viewer", "{made}");
  assert_eq!(made["projectActions"], json!(["checks.run", "incidents.respond"]));
  let edited = cli
    .json(&["roles", "edit", "responder", "--org-action", "audit.read"])
    .await;
  assert_eq!(edited["orgActions"], json!(["audit.read"]), "{edited}");
  assert_eq!(edited["projectActions"], json!(["checks.run", "incidents.respond"]));
  let listed = cli.run(&["roles", "list"]).await;
  assert_eq!(listed.code, 0, "{}", listed.stderr);
  assert!(
    listed.stdout.contains("Responder") && listed.stdout.contains("audit.read"),
    "{}",
    listed.stdout
  );
  cli.json(&["roles", "delete", "Responder"]).await;
  assert_eq!(cli.json(&["roles", "list"]).await, json!([]));

  let shown = cli.json(&["network", "show"]).await;
  assert_eq!(shown["entries"], json!([]), "{shown}");
  assert_eq!(shown["youAreInside"], true);
  let outside = cli.run(&["network", "set", "203.0.113.0/24"]).await;
  assert_ne!(outside.code, 0, "a list leaving this command out needs --confirm");
  assert!(
    outside.stderr.contains("leaves out your own address"),
    "{}",
    outside.stderr
  );
  // A key cannot put a list in force before an owner holds a recovery code.
  let early = cli.run(&["network", "set", "127.0.0.1/32"]).await;
  assert_ne!(early.code, 0, "a list is saved with no recovery code held");
  assert!(early.stderr.contains("recovery code"), "{}", early.stderr);
  let issued = http
    .post(format!("{base}/api/v1/orgs/{}/network/recovery-code", cli.org))
    .header("origin", ORIGIN)
    .header("cookie", &cookie)
    .send()
    .await
    .unwrap();
  assert_eq!(issued.status().as_u16(), 201, "{}", issued.text().await.unwrap());
  let set = cli
    .json(&["network", "set", "127.0.0.1/32=This machine", "203.0.113.0/24"])
    .await;
  assert_eq!(set["entries"][0]["cidr"], "127.0.0.1/32", "{set}");
  assert_eq!(set["entries"][0]["note"], "This machine");
  assert_eq!(set["youAreInside"], true);
  let cleared = cli.json(&["network", "clear"]).await;
  assert_eq!(cleared["entries"], json!([]));

  assert_eq!(cli.json(&["audit-destinations", "list"]).await, json!([]));
  let destination = http
    .post(format!("{base}/api/v1/orgs/{}/audit-destinations", cli.org))
    .bearer_auth(&cli.key)
    .json(&json!({ "name": "SIEM", "secret": "hec-token",
                   "config": { "kind": "splunk", "url": "http://127.0.0.1:9" } }))
    .send()
    .await
    .unwrap();
  assert!(
    destination.status().is_success(),
    "{}",
    destination.text().await.unwrap()
  );
  let listed = cli.json(&["audit-destinations", "list"]).await;
  assert_eq!(listed[0]["name"], "SIEM", "{listed}");
  let tested = cli.run(&["audit-destinations", "test", "siem"]).await;
  assert_ne!(tested.code, 0);
  assert!(tested.stderr.contains("SIEM did not take it"), "{}", tested.stderr);
}
