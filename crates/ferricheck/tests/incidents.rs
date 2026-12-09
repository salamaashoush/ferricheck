#![cfg(test)]

//! `ferricheck incidents` against a real control plane on a socket: working
//! an incident by its number from a shell.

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
async fn incidents_are_worked_by_number_from_the_cli(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .expect("connecting to the test database");
  let scratch = std::env::temp_dir().join(format!("ferricheck-cli-incidents-{}", uuid::Uuid::now_v7()));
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

  let opened = cli
    .json(&[
      "incidents",
      "open",
      "Card declines spiking",
      "--severity",
      "critical",
      "--note",
      "Support reports declines since 14:05.",
      "--project",
      "web",
    ])
    .await;
  assert_eq!(opened["number"], 1, "{opened}");
  let listed = cli.json(&["incidents", "list"]).await;
  assert_eq!(listed["items"][0]["title"], "Card declines spiking");
  let acked = cli.json(&["incidents", "acknowledge", "INC-1"]).await;
  assert_eq!(acked["status"], "acknowledged");
  cli
    .json(&["incidents", "comment", "1", "The acquirer confirms an outage."])
    .await;
  let renamed = cli
    .json(&["incidents", "update", "#1", "--title", "Card acquirer outage"])
    .await;
  assert_eq!(renamed["title"], "Card acquirer outage");
  let page = http
    .post(format!("{base}/api/v1/orgs/{}/status-pages", cli.org))
    .header("authorization", format!("Bearer {}", cli.key))
    .json(&json!({ "title": "Acme status", "slug": "acme-status" }))
    .send()
    .await
    .unwrap();
  assert!(page.status().is_success(), "{}", page.text().await.unwrap());
  let page: Value = page.json().await.unwrap();
  let component = http
    .post(format!(
      "{base}/api/v1/orgs/{}/status-pages/{}/components",
      cli.org,
      page["id"].as_str().unwrap()
    ))
    .header("authorization", format!("Bearer {}", cli.key))
    .json(&json!({ "name": "Card payments" }))
    .send()
    .await
    .unwrap();
  assert!(component.status().is_success(), "{}", component.text().await.unwrap());
  let published = cli
    .json(&[
      "incidents",
      "publish",
      "1",
      "--page",
      "acme-status",
      "--title",
      "Card payments failing",
      "--state",
      "investigating",
      "--message",
      "We are looking into failed card payments.",
      "--component",
      "Card payments=major_outage",
    ])
    .await;
  assert_eq!(published["components"][0]["impact"], "major_outage", "{published}");
  let updated = cli
    .json(&[
      "incidents",
      "status-update",
      "INC-1",
      "--state",
      "identified",
      "--message",
      "Our acquirer has an outage.",
    ])
    .await;
  assert_eq!(updated[0]["state"], "identified", "{updated}");
  let shown_page = cli.run(&["status-pages", "get", "acme-status"]).await;
  assert_eq!(shown_page.code, 0, "{}", shown_page.stderr);
  assert!(
    shown_page.stdout.contains("Card payments failing") && shown_page.stdout.contains("major outage"),
    "{}",
    shown_page.stdout
  );
  let resolved = cli.json(&["incidents", "resolve", "1", "--not-an-incident"]).await;
  assert_eq!(resolved["resolution"], "not_an_incident");
  let shown = cli.run(&["incidents", "get", "INC-1"]).await;
  assert_eq!(shown.code, 0, "{}", shown.stderr);
  assert!(
    shown.stdout.contains("INC-1 Card acquirer outage") && shown.stdout.contains("The acquirer confirms an outage."),
    "{}",
    shown.stdout
  );
  let open = cli.json(&["incidents", "list"]).await;
  assert_eq!(open["items"], json!([]), "a resolved incident leaves the default list");
  let all = cli.json(&["incidents", "list", "--all"]).await;
  assert_eq!(all["items"].as_array().unwrap().len(), 1);
  let missing = cli.run(&["incidents", "get", "INC-9", "--output", "json"]).await;
  assert_ne!(missing.code, 0);
  assert!(missing.stdout.contains("no incident INC-9"), "{}", missing.stdout);

  cli
    .json(&["incidents", "open", "Card acquirer is down", "--project", "web"])
    .await;
  cli
    .json(&["incidents", "open", "Refunds are failing", "--project", "web"])
    .await;
  let attached = cli.json(&["incidents", "attach", "INC-3", "--to", "2"]).await;
  assert_eq!(attached["parentNumber"], 2, "{attached}");
  let shown = cli.run(&["incidents", "get", "2"]).await;
  assert!(
    shown.stdout.contains("Attached: INC-3 Refunds are failing"),
    "{}",
    shown.stdout
  );
  let child = cli.run(&["incidents", "get", "3"]).await;
  assert!(child.stdout.contains("stopped, attached to INC-2"), "{}", child.stdout);
  let detached = cli.json(&["incidents", "attach", "3", "--detach"]).await;
  assert_eq!(detached["parentId"], Value::Null, "{detached}");

  let logo = scratch.join("logo.svg");
  std::fs::write(&logo, r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"/>"#).unwrap();
  let styled = cli
    .json(&[
      "status-pages",
      "appearance",
      "acme-status",
      "--logo",
      logo.to_str().unwrap(),
      "--accent",
      "#1d4ed8",
      "--timezone",
      "Europe/Berlin",
    ])
    .await;
  assert_eq!(styled["accent"], "#1d4ed8", "{styled}");
  assert_eq!(styled["timezone"], "Europe/Berlin");
  assert!(styled["logoUrl"].is_string(), "{styled}");

  let starts = chrono::Utc::now() + chrono::Duration::hours(2);
  let window = http
    .post(format!("{base}/api/v1/orgs/{}/maintenance", cli.org))
    .header("authorization", format!("Bearer {}", cli.key))
    .json(&json!({ "name": "Database upgrade", "startsAt": starts, "endsAt": starts + chrono::Duration::hours(1) }))
    .send()
    .await
    .unwrap();
  assert!(window.status().is_success(), "{}", window.text().await.unwrap());
  let announced = cli
    .json(&[
      "status-pages",
      "announce",
      "acme-status",
      "--window",
      "database upgrade",
      "--component",
      "Card payments",
      "--message",
      "Card payments are read only for an hour.",
    ])
    .await;
  assert_eq!(announced["title"], "Database upgrade", "{announced}");
  assert_eq!(announced["componentIds"].as_array().unwrap().len(), 1);
  assert!(announced["reportId"].is_string());
}
