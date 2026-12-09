#![cfg(test)]

//! A command given no API key, in a CI job: the CLI finds the provider's
//! id token (GitHub's request endpoint, GitLab's declared variable), asks
//! for it with the control plane as audience, exchanges it, and carries on
//! with the token it got. The provider is a stand-in on a real socket whose
//! signing key this test makes.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferricheck_server::config::{Edition, EgressConfig, Email, Role, ServerConfig, Signup};
use openidconnect::core::{CoreJsonWebKeySet, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{JsonWebKeyId, PrivateSigningKey};
use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const ORIGIN: &str = "http://localhost:3000";
const REQUEST_TOKEN: &str = "github-request-token";

fn config(storage: &std::path::Path) -> ServerConfig {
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

fn key() -> CoreRsaPrivateSigningKey {
  static PEM: OnceLock<String> = OnceLock::new();
  let pem = PEM.get_or_init(|| {
    rsa::PrivateKey::new(&mut rand::rngs::SysRng, 2048)
      .unwrap()
      .to_pkcs1_pem(LineEnding::LF)
      .unwrap()
      .to_string()
  });
  CoreRsaPrivateSigningKey::from_pem(pem, Some(JsonWebKeyId::new("ci".to_owned()))).unwrap()
}

fn sign(issuer: &str, audience: &str, git_ref: &str) -> String {
  let now = chrono::Utc::now().timestamp();
  let payload = json!({ "iss": issuer, "aud": audience, "sub": format!("repo:acme/web:ref:{git_ref}"),
                        "iat": now, "exp": now + 300, "repository": "acme/web", "ref": git_ref });
  let header = json!({ "alg": "RS256", "typ": "JWT", "kid": "ci" });
  let signed = format!(
    "{}.{}",
    URL_SAFE_NO_PAD.encode(header.to_string()),
    URL_SAFE_NO_PAD.encode(payload.to_string())
  );
  let signature = key()
    .sign(&CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256, signed.as_bytes())
    .unwrap();
  format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
}

#[derive(Clone)]
struct Provider {
  url: String,
  audiences: Arc<Mutex<Vec<String>>>,
}

async fn discovery(State(provider): State<Provider>) -> Json<Value> {
  Json(json!({ "issuer": provider.url, "jwks_uri": format!("{}/keys", provider.url) }))
}

async fn keys() -> Json<CoreJsonWebKeySet> {
  Json(CoreJsonWebKeySet::new(vec![key().as_verification_key()]))
}

/// GitHub's id token endpoint: the runner's request token as a bearer, the
/// audience as a query parameter, the token as `value`.
async fn request_token(
  State(provider): State<Provider>,
  headers: HeaderMap,
  Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
  let bearer = headers.get("authorization").and_then(|v| v.to_str().ok());
  if bearer != Some(&format!("Bearer {REQUEST_TOKEN}")) || query.get("api-version").map(String::as_str) != Some("2.0") {
    return Err(StatusCode::UNAUTHORIZED);
  }
  let audience = query.get("audience").cloned().unwrap_or_default();
  provider.audiences.lock().unwrap().push(audience.clone());
  Ok(Json(
    json!({ "value": sign(&provider.url, &audience, "refs/heads/main"), "count": 1 }),
  ))
}

async fn start_provider() -> Provider {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let provider = Provider {
    url: format!("http://{}", listener.local_addr().unwrap()),
    audiences: Arc::new(Mutex::new(Vec::new())),
  };
  let app = Router::new()
    .route("/.well-known/openid-configuration", get(discovery))
    .route("/keys", get(keys))
    .route("/token", get(request_token))
    .with_state(provider.clone());
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  provider
}

struct Ran {
  code: i32,
  stdout: String,
  stderr: String,
}

async fn export(base: &str, org: &str, env: &[(&str, String)]) -> Ran {
  let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ferricheck"));
  command
    .args(["export", "--project", "web"])
    .env("FERRICHECK_URL", base)
    .env("FERRICHECK_ORG", org)
    .env_remove("FERRICHECK_API_KEY")
    .env_remove("FERRICHECK_ID_TOKEN")
    .env_remove("ACTIONS_ID_TOKEN_REQUEST_URL")
    .env_remove("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
    .env_remove("GITHUB_ACTIONS")
    .env_remove("GITLAB_CI")
    .env_remove("BUILDKITE");
  for (name, value) in env {
    command.env(name, value);
  }
  let output = command.output().await.expect("running ferricheck export");
  Ran {
    code: output.status.code().unwrap_or(-1),
    stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn commands_without_a_key_exchange_the_ci_jobs_id_token(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = PgPoolOptions::new()
    .max_connections(5)
    .connect_with(connect)
    .await
    .unwrap();
  let scratch = std::env::temp_dir().join(format!("ferricheck-oidc-{}", uuid::Uuid::now_v7()));
  let state = ferricheck_server::AppState::new(pool.clone(), config(&scratch)).unwrap();
  let router = ferricheck_server::api::router(state.clone(), None);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  let provider = start_provider().await;
  let http = reqwest::Client::new();
  let signup = http
    .post(format!("{base}/api/v1/auth/signup"))
    .header("origin", ORIGIN)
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
  let created: Value = http
    .post(format!("{base}/api/v1/orgs/{org}/projects"))
    .header("origin", ORIGIN)
    .header("cookie", &cookie)
    .json(&json!({ "name": "Web" }))
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
  let project = created["id"].as_str().unwrap();
  let policy = http
    .post(format!("{base}/api/v1/orgs/{org}/projects/{project}/trust-policies"))
    .header("origin", ORIGIN)
    .header("cookie", &cookie)
    .json(
      &json!({ "name": "main", "provider": "custom", "issuer": provider.url, "audience": base,
                   "scopes": ["checks:write"],
                   "conditions": [{ "claim": "repository", "value": "acme/web" },
                                  { "claim": "ref", "value": "refs/heads/main" }] }),
    )
    .send()
    .await
    .unwrap();
  assert_eq!(policy.status(), StatusCode::CREATED, "{}", policy.text().await.unwrap());

  let github = [
    ("GITHUB_ACTIONS", "true".to_owned()),
    (
      "ACTIONS_ID_TOKEN_REQUEST_URL",
      format!("{}/token?api-version=2.0", provider.url),
    ),
    ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", REQUEST_TOKEN.to_owned()),
  ];
  let ran = export(&base, &org, &github).await;
  assert_eq!(ran.code, 0, "{}\n{}", ran.stdout, ran.stderr);
  assert!(ran.stdout.contains("project = \"web\""), "{}", ran.stdout);
  assert_eq!(
    *provider.audiences.lock().unwrap(),
    vec![base.clone()],
    "asked for the control plane"
  );

  let gitlab = [
    ("GITLAB_CI", "true".to_owned()),
    ("FERRICHECK_ID_TOKEN", sign(&provider.url, &base, "refs/heads/main")),
  ];
  let ran = export(&base, &org, &gitlab).await;
  assert_eq!(ran.code, 0, "{}\n{}", ran.stdout, ran.stderr);

  let undeclared = export(&base, &org, &[("GITLAB_CI", "true".to_owned())]).await;
  assert_eq!(undeclared.code, 1);
  assert!(
    undeclared.stderr.contains("id_tokens: FERRICHECK_ID_TOKEN"),
    "{}",
    undeclared.stderr
  );

  let feature = [
    ("GITLAB_CI", "true".to_owned()),
    ("FERRICHECK_ID_TOKEN", sign(&provider.url, &base, "refs/heads/feature")),
  ];
  let denied = export(&base, &org, &feature).await;
  assert_eq!(denied.code, 1);
  assert!(denied.stderr.contains("requires ref"), "{}", denied.stderr);

  let nothing = export(&base, &org, &[]).await;
  assert_eq!(nothing.code, 1);
  assert!(nothing.stderr.contains("FERRICHECK_API_KEY"), "{}", nothing.stderr);
  state.shutdown.cancel();
  pool.close().await;
}
