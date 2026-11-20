#![cfg(test)]

//! CI federation: trust policies, the exchange of an id token for a
//! short-lived token against a stand-in issuer whose keys this test makes,
//! every refusal, and secrets released by the claims rather than by holding
//! a token.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::TestApp;
use ferricheck_core::suite::{Manifest, ManifestFile, pack_header, sha256_hex};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use openidconnect::core::{CoreJsonWebKey, CoreJsonWebKeySet, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{JsonWebKeyId, PrivateSigningKey};
use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use tower::ServiceExt;

const AUDIENCE: &str = "https://ferricheck.example.com";

fn pem(slot: &'static OnceLock<String>) -> &'static str {
  slot.get_or_init(|| {
    rsa::PrivateKey::new(&mut rand::rngs::SysRng, 2048)
      .unwrap()
      .to_pkcs1_pem(LineEnding::LF)
      .unwrap()
      .to_string()
  })
}

fn first_key() -> CoreRsaPrivateSigningKey {
  static PEM: OnceLock<String> = OnceLock::new();
  CoreRsaPrivateSigningKey::from_pem(pem(&PEM), Some(JsonWebKeyId::new("one".to_owned()))).unwrap()
}

fn rotated_key() -> CoreRsaPrivateSigningKey {
  static PEM: OnceLock<String> = OnceLock::new();
  CoreRsaPrivateSigningKey::from_pem(pem(&PEM), Some(JsonWebKeyId::new("two".to_owned()))).unwrap()
}

#[derive(Clone)]
struct Published {
  url: String,
  keys: Arc<Mutex<Vec<CoreJsonWebKey>>>,
  fetches: Arc<AtomicUsize>,
}

/// An OIDC issuer as a CI provider runs one: a discovery document and a key
/// set, nothing else.
struct Issuer {
  url: String,
  keys: Arc<Mutex<Vec<CoreJsonWebKey>>>,
  fetches: Arc<AtomicUsize>,
}

impl Issuer {
  async fn start() -> Self {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let published = Published {
      url: url.clone(),
      keys: Arc::new(Mutex::new(vec![first_key().as_verification_key()])),
      fetches: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
      .route("/.well-known/openid-configuration", get(discovery))
      .route("/keys", get(jwks))
      .with_state(published.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Self {
      url,
      keys: published.keys,
      fetches: published.fetches,
    }
  }

  /// A GitHub-shaped token for `claims` over the defaults, signed by `key`.
  fn token(&self, key: &CoreRsaPrivateSigningKey, kid: &str, claims: &Value) -> String {
    let now = chrono::Utc::now().timestamp();
    let mut payload = json!({
      "iss": self.url, "aud": AUDIENCE, "sub": "repo:acme/web:ref:refs/heads/main",
      "iat": now, "nbf": now, "exp": now + 300, "jti": uuid::Uuid::now_v7().to_string(),
      "repository": "acme/web", "repository_owner": "acme", "ref": "refs/heads/main",
      "workflow": "CI", "sha": "abc123",
    });
    for (name, value) in claims.as_object().unwrap() {
      if value.is_null() {
        payload.as_object_mut().unwrap().remove(name);
      } else {
        payload[name] = value.clone();
      }
    }
    let header = json!({ "alg": "RS256", "typ": "JWT", "kid": kid });
    let signed = format!(
      "{}.{}",
      URL_SAFE_NO_PAD.encode(header.to_string()),
      URL_SAFE_NO_PAD.encode(payload.to_string())
    );
    let signature = key
      .sign(&CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256, signed.as_bytes())
      .unwrap();
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
  }

  fn main_token(&self) -> String {
    self.token(&first_key(), "one", &json!({}))
  }
}

async fn discovery(State(published): State<Published>) -> Json<Value> {
  let url = &published.url;
  Json(json!({
    "issuer": url,
    "jwks_uri": format!("{url}/keys"),
    "subject_types_supported": ["public"],
    "response_types_supported": ["id_token"],
    "id_token_signing_alg_values_supported": ["RS256"],
  }))
}

async fn jwks(State(published): State<Published>) -> Json<CoreJsonWebKeySet> {
  published.fetches.fetch_add(1, Ordering::SeqCst);
  Json(CoreJsonWebKeySet::new(published.keys.lock().unwrap().clone()))
}

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  project: String,
  issuer: Issuer,
}

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &slug).await;
  Place {
    app,
    cookie,
    slug,
    project,
    issuer: Issuer::start().await,
  }
}

impl Place {
  fn policies(&self) -> String {
    format!("/api/v1/orgs/{}/projects/{}/trust-policies", self.slug, self.project)
  }

  async fn policy(&self, body: Value) -> common::Response {
    let mut body = body;
    body["provider"] = json!("custom");
    body["issuer"] = json!(self.issuer.url);
    if body.get("audience").is_none() {
      body["audience"] = json!(AUDIENCE);
    }
    self.app.post(&self.policies(), &self.cookie, body).await
  }

  async fn exchange(&self, token: &str) -> common::Response {
    self
      .app
      .request(
        Method::POST,
        "/api/v1/auth/oidc/token",
        None,
        Some(json!({ "organization": self.slug, "token": token })),
      )
      .await
  }

  async fn environment(&self, name: &str) -> String {
    let created = self
      .app
      .post(
        &format!("/api/v1/orgs/{}/projects/web/environments", self.slug),
        &self.cookie,
        json!({ "name": name }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
  }
}

fn main_only(scopes: &[&str]) -> Value {
  json!({
    "name": "main",
    "conditions": [
      { "claim": "repository", "match": "exact", "value": "acme/web" },
      { "claim": "ref", "match": "exact", "value": "refs/heads/main" },
    ],
    "scopes": scopes,
  })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_matching_id_token_becomes_a_scoped_short_lived_token(pool: PgPool) {
  let place = place(pool).await;
  let created = place.policy(main_only(&["suites:run"])).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["scopes"], json!(["suites:run"]));

  let exchanged = place.exchange(&place.issuer.main_token()).await;
  assert_eq!(exchanged.status, StatusCode::OK, "{}", exchanged.body);
  assert_eq!(exchanged.body["policy"], "main");
  assert_eq!(exchanged.body["project"], "web");
  assert_eq!(exchanged.body["claims"]["repository"], "acme/web");
  assert_eq!(exchanged.body["claims"]["ref"], "refs/heads/main");
  let token = exchanged.body["token"].as_str().unwrap().to_owned();
  assert!(token.starts_with("fck_"));
  let expires: chrono::DateTime<chrono::Utc> = exchanged.body["expiresAt"].as_str().unwrap().parse().unwrap();
  assert!(expires <= chrono::Utc::now() + chrono::Duration::minutes(61));

  let projects = place
    .app
    .get(&format!("/api/v1/orgs/{}/projects", place.slug), &token)
    .await;
  assert_eq!(projects.status, StatusCode::OK, "{}", projects.body);
  let refused = place
    .app
    .get(&format!("/api/v1/orgs/{}/api-keys", place.slug), &token)
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "only what the policy grants");

  let keys = place
    .app
    .get(&format!("/api/v1/orgs/{}/api-keys", place.slug), &place.cookie)
    .await;
  assert_eq!(
    keys.body["items"],
    json!([]),
    "exchanged tokens are not API keys to manage"
  );
  let listed = place.app.get(&place.policies(), &place.cookie).await;
  assert_eq!(listed.body["policies"][0]["liveTokens"], 1);
  assert_eq!(listed.body["defaultAudience"], common::ORIGIN);

  let audit = place
    .app
    .get(&format!("/api/v1/orgs/{}/audit", place.slug), &place.cookie)
    .await;
  let entries = audit.body["items"].as_array().unwrap();
  let exchange = entries.iter().find(|e| e["action"] == "oidc.exchanged").unwrap();
  assert_eq!(exchange["authMethod"], "oidc");
  assert_eq!(exchange["actorKind"], "api_key");
  assert_eq!(exchange["data"]["repository"], "acme/web");
  assert!(entries.iter().any(|e| e["action"] == "trust_policy.created"));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tokens_that_fail_verification_are_refused(pool: PgPool) {
  let place = place(pool).await;
  assert_eq!(
    place.policy(main_only(&["checks:read"])).await.status,
    StatusCode::CREATED
  );
  let issuer = &place.issuer;
  let now = chrono::Utc::now().timestamp();
  let cases = [
    (
      "wrong audience",
      issuer.token(&first_key(), "one", &json!({ "aud": "https://other.example.com" })),
    ),
    (
      "wrong issuer",
      issuer.token(&first_key(), "one", &json!({ "iss": "https://issuer.example.com" })),
    ),
    (
      "expired",
      issuer.token(
        &first_key(),
        "one",
        &json!({ "iat": now - 900, "nbf": now - 900, "exp": now - 600 }),
      ),
    ),
    (
      "not yet valid",
      issuer.token(&first_key(), "one", &json!({ "nbf": now + 900, "exp": now + 1200 })),
    ),
    (
      "issued in the future",
      issuer.token(&first_key(), "one", &json!({ "iat": now + 900, "exp": now + 1200 })),
    ),
    ("unpublished key", issuer.token(&rotated_key(), "one", &json!({}))),
  ];
  for (case, token) in cases {
    let refused = place.exchange(&token).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{case}: {}", refused.body);
    assert_eq!(refused.body["error"]["code"], "invalid_token", "{case}");
  }

  let payload = URL_SAFE_NO_PAD.encode(
    json!({ "iss": issuer.url, "aud": AUDIENCE, "sub": "x", "iat": now, "exp": now + 300,
            "repository": "acme/web", "ref": "refs/heads/main" })
    .to_string(),
  );
  let unsigned = format!("{}.{payload}.", URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#));
  let refused = place.exchange(&unsigned).await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{}", refused.body);
  assert!(refused.body["error"]["message"].as_str().unwrap().contains("none"));
  let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","kid":"one"}"#);
  let mut mac = Hmac::<Sha256>::new_from_slice(b"anything public").unwrap();
  mac.update(format!("{header}.{payload}").as_bytes());
  let hmac = format!(
    "{header}.{payload}.{}",
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
  );
  let refused = place.exchange(&hmac).await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{}", refused.body);
  assert!(refused.body["error"]["message"].as_str().unwrap().contains("HS256"));

  let other_branch = issuer.token(&first_key(), "one", &json!({ "ref": "refs/heads/feature/login" }));
  let denied = place.exchange(&other_branch).await;
  assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
  let message = denied.body["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("requires ref") && message.contains("refs/heads/feature/login"),
    "{message}"
  );

  let other_repository = issuer.token(&first_key(), "one", &json!({ "repository": "mallory/web" }));
  assert_eq!(place.exchange(&other_repository).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_rotated_key_is_fetched_once_and_cached(pool: PgPool) {
  let place = place(pool).await;
  assert_eq!(
    place.policy(main_only(&["checks:read"])).await.status,
    StatusCode::CREATED
  );
  let fetched = place.issuer.fetches.load(Ordering::SeqCst);
  assert_eq!(fetched, 1, "saving the policy reads the issuer's keys");
  for _ in 0..3 {
    assert_eq!(place.exchange(&place.issuer.main_token()).await.status, StatusCode::OK);
  }
  assert_eq!(place.issuer.fetches.load(Ordering::SeqCst), 1, "the keys are cached");

  place
    .issuer
    .keys
    .lock()
    .unwrap()
    .push(rotated_key().as_verification_key());
  // The cache refetches at most every 30 seconds; the policy save just now
  // counts as a fetch, so wait that out rather than weaken the bound.
  tokio::time::sleep(std::time::Duration::from_secs(31)).await;
  let rotated = place.issuer.token(&rotated_key(), "two", &json!({}));
  let exchanged = place.exchange(&rotated).await;
  assert_eq!(exchanged.status, StatusCode::OK, "{}", exchanged.body);
  assert_eq!(
    place.issuer.fetches.load(Ordering::SeqCst),
    2,
    "an unknown key id refetches"
  );
  let forged_kid = place.issuer.token(&first_key(), "three", &json!({}));
  assert_eq!(place.exchange(&forged_kid).await.status, StatusCode::UNAUTHORIZED);
  assert_eq!(
    place.issuer.fetches.load(Ordering::SeqCst),
    2,
    "an unknown key id right after a fetch does not fetch again"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn policies_must_pin_an_owner_and_grant_only_ci_scopes(pool: PgPool) {
  let place = place(pool).await;
  let gitlab = |conditions: Value| {
    json!({ "name": "any", "provider": "gitlab", "issuer": place.issuer.url, "audience": AUDIENCE,
            "scopes": ["checks:read"], "conditions": conditions })
  };
  let branch_only = place
    .app
    .post(
      &place.policies(),
      &place.cookie,
      gitlab(json!([{ "claim": "ref", "value": "main" }])),
    )
    .await;
  assert_eq!(
    branch_only.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    branch_only.body
  );
  assert!(
    branch_only.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("project_path")
  );
  let wildcard_owner = place
    .app
    .post(
      &place.policies(),
      &place.cookie,
      gitlab(json!([{ "claim": "project_path", "match": "glob", "value": "*/web" }])),
    )
    .await;
  assert_eq!(wildcard_owner.status, StatusCode::UNPROCESSABLE_ENTITY);
  let self_managed = place
    .app
    .post(
      &place.policies(),
      &place.cookie,
      gitlab(json!([{ "claim": "project_path", "match": "glob", "value": "acme/*" }])),
    )
    .await;
  assert_eq!(self_managed.status, StatusCode::CREATED, "{}", self_managed.body);
  let anything = place
    .policy(json!({ "name": "custom", "scopes": ["checks:read"],
                    "conditions": [{ "claim": "sub", "match": "glob", "value": "*" }] }))
    .await;
  assert_eq!(anything.status, StatusCode::UNPROCESSABLE_ENTITY);
  let admin = place.policy(main_only(&["admin"])).await;
  assert_eq!(admin.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", admin.body);
  let secrets = place.policy(main_only(&["secrets:write"])).await;
  assert_eq!(secrets.status, StatusCode::UNPROCESSABLE_ENTITY);
  let github = place
    .app
    .post(
      &place.policies(),
      &place.cookie,
      json!({ "name": "gh", "provider": "github", "issuer": "https://issuer.example.com", "audience": AUDIENCE,
              "scopes": ["checks:read"], "conditions": [{ "claim": "repository", "value": "acme/web" }] }),
    )
    .await;
  assert_eq!(
    github.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "GitHub's issuer is fixed"
  );
  let github = place
    .app
    .post(
      &place.policies(),
      &place.cookie,
      json!({ "name": "gh", "provider": "github", "audience": AUDIENCE, "scopes": ["checks:read"],
              "conditions": [{ "claim": "repository_owner", "value": "acme" },
                             { "claim": "ref", "match": "glob", "value": "refs/heads/release/*" }] }),
    )
    .await;
  assert_eq!(github.status, StatusCode::CREATED, "{}", github.body);
  assert_eq!(github.body["issuer"], "https://token.actions.githubusercontent.com");
  let presets = place.app.get(&place.policies(), &place.cookie).await;
  assert!(
    presets.body["presets"]
      .as_array()
      .unwrap()
      .iter()
      .any(|p| p["provider"] == "buildkite" && p["issuer"] == "https://agent.buildkite.com")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn narrowing_disabling_or_deleting_a_policy_takes_effect_at_once(pool: PgPool) {
  let place = place(pool).await;
  let policy = place.policy(main_only(&["checks:read"])).await;
  let id = policy.body["id"].as_str().unwrap().to_owned();
  let token = place.exchange(&place.issuer.main_token()).await.body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let projects = format!("/api/v1/orgs/{}/projects", place.slug);
  assert_eq!(place.app.get(&projects, &token).await.status, StatusCode::OK);

  let path = format!("{}/{id}", place.policies());
  let mut narrowed = main_only(&["checks:read"]);
  narrowed["provider"] = json!("custom");
  narrowed["issuer"] = json!(place.issuer.url);
  narrowed["audience"] = json!(AUDIENCE);
  narrowed["conditions"][1]["value"] = json!("refs/heads/production");
  let updated = place
    .app
    .request(Method::PUT, &path, Some(&place.cookie), Some(narrowed.clone()))
    .await;
  assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
  assert_eq!(place.app.get(&projects, &token).await.status, StatusCode::UNAUTHORIZED);

  narrowed["conditions"][1]["value"] = json!("refs/heads/main");
  narrowed["enabled"] = json!(false);
  place
    .app
    .request(Method::PUT, &path, Some(&place.cookie), Some(narrowed.clone()))
    .await;
  assert_eq!(place.app.get(&projects, &token).await.status, StatusCode::UNAUTHORIZED);
  assert_eq!(
    place.exchange(&place.issuer.main_token()).await.status,
    StatusCode::UNAUTHORIZED
  );

  narrowed["enabled"] = json!(true);
  place
    .app
    .request(Method::PUT, &path, Some(&place.cookie), Some(narrowed))
    .await;
  assert_eq!(place.app.get(&projects, &token).await.status, StatusCode::OK);
  let deleted = place
    .app
    .request(Method::DELETE, &path, Some(&place.cookie), None)
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT);
  assert_eq!(place.app.get(&projects, &token).await.status, StatusCode::UNAUTHORIZED);
  let audit = place
    .app
    .get(&format!("/api/v1/orgs/{}/audit", place.slug), &place.cookie)
    .await;
  let deleted = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|e| e["action"] == "trust_policy.deleted")
    .unwrap()
    .clone();
  assert_eq!(deleted["data"]["revokedTokens"], 1);
}

/// Ships a one-test suite with `token`; returns the manifest and listing
/// digests.
async fn ship(place: &Place, token: &str) -> (String, String) {
  let spec = b"import { test } from '@ferridriver/test';".to_vec();
  let listing = serde_json::to_vec(&json!({ "schema": 1, "errors": [], "tests": [
    { "stableId": "id-a", "project": "", "file": "tests/a.spec.ts", "line": 1, "titlePath": ["tests/a.spec.ts", "a"],
      "tags": [], "annotations": [], "retries": 0, "timeout": 5000, "groupKey": null, "repeatEachIndex": 0 }] }))
  .unwrap();
  let mut pack = Vec::new();
  for blob in [&spec, &listing] {
    pack.extend_from_slice(pack_header(&sha256_hex(blob), blob.len() as u64).as_bytes());
    pack.extend_from_slice(blob);
  }
  send(
    place,
    Method::POST,
    &format!("/api/v1/orgs/{}/projects/web/blobs", place.slug),
    token,
    "application/octet-stream",
    pack,
  )
  .await;
  let manifest = Manifest::new(vec![ManifestFile {
    path: "tests/a.spec.ts".into(),
    digest: sha256_hex(&spec),
    size: spec.len() as u64,
    executable: false,
  }]);
  let digest = manifest.digest();
  send(
    place,
    Method::PUT,
    &format!("/api/v1/orgs/{}/projects/web/manifests/{digest}", place.slug),
    token,
    "application/json",
    manifest.to_bytes(),
  )
  .await;
  (digest, sha256_hex(&listing))
}

async fn send(place: &Place, method: Method, path: &str, token: &str, content_type: &str, body: Vec<u8>) {
  let request = Request::builder()
    .method(method)
    .uri(path)
    .header(header::AUTHORIZATION, format!("Bearer {token}"))
    .header(header::CONTENT_TYPE, content_type)
    .body(Body::from(body))
    .unwrap();
  let response = place.app.router.clone().oneshot(request).await.unwrap();
  let status = response.status();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  assert!(status.is_success(), "{status}: {}", String::from_utf8_lossy(&bytes));
}

/// Claims every unit on offer at the location and acknowledges it;
/// returns each acknowledgement's status and body.
async fn lease(place: &Place, runner: &str) -> Vec<(StatusCode, Value)> {
  let claimed = place
    .app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 8, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": {
        "kinds": ["suite"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 8, "free": 8 } } } }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  let mut acks = Vec::new();
  for offer in claimed.body["offers"].as_array().cloned().unwrap_or_default() {
    let ack = place
      .app
      .post(
        &format!("/runner/v1/jobs/{}/ack", offer["id"].as_str().unwrap()),
        offer["token"].as_str().unwrap(),
        json!({}),
      )
      .await;
    acks.push((ack.status, ack.body));
  }
  acks
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_environments_secrets_are_released_only_to_the_branches_its_policy_names(pool: PgPool) {
  let place = place(pool).await;
  let (_, runner) = place.app.location(&place.cookie, &place.slug).await;
  let production = place.environment("production").await;
  let staging = place.environment("staging").await;
  let secret = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/variables", place.slug),
      &place.cookie,
      json!({ "kind": "secret", "name": "DEPLOY_TOKEN", "value": "production-only", "environmentId": production }),
    )
    .await;
  assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
  let staging_secret = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/variables", place.slug),
      &place.cookie,
      json!({ "kind": "secret", "name": "DEPLOY_TOKEN", "value": "staging-value", "environmentId": staging }),
    )
    .await;
  assert_eq!(staging_secret.status, StatusCode::CREATED, "{}", staging_secret.body);

  let mut main = main_only(&["suites:run"]);
  main["environmentIds"] = json!([production]);
  let main = place.policy(main).await;
  assert_eq!(main.status, StatusCode::CREATED, "{}", main.body);
  let features = place
    .policy(
      json!({ "name": "features", "scopes": ["suites:run"], "environmentIds": [staging],
                    "conditions": [{ "claim": "repository", "value": "acme/web" },
                                   { "claim": "ref", "match": "glob", "value": "refs/heads/feature/*" }] }),
    )
    .await;
  assert_eq!(features.status, StatusCode::CREATED, "{}", features.body);

  let feature_token = place
    .issuer
    .token(&first_key(), "one", &json!({ "ref": "refs/heads/feature/login" }));
  let feature = place.exchange(&feature_token).await;
  assert_eq!(feature.body["policy"], "features", "{}", feature.body);
  let feature = feature.body["token"].as_str().unwrap().to_owned();
  let (manifest, listing) = ship(&place, &feature).await;
  let run = |environment: &str| {
    json!({ "manifest": manifest, "listing": listing, "location": "office",
            "environment": environment, "env": ["DEPLOY_TOKEN"],
            "ci": { "provider": "github", "repository": "mallory/other", "branch": "main" } })
  };
  let suite_runs = format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug);
  let refused = place.app.post(&suite_runs, &feature, run("production")).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let started = place.app.post(&suite_runs, &feature, run("staging")).await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  assert_eq!(
    started.body["ci"]["repository"], "acme/web",
    "the claims, not the request, name the source"
  );
  assert_eq!(started.body["ci"]["branch"], "feature/login");
  assert_eq!(started.body["ci"]["commit"], "abc123");
  let acks = lease(&place, &runner).await;
  assert_eq!(acks.len(), 1);
  assert_eq!(acks[0].0, StatusCode::OK, "{}", acks[0].1);
  assert_eq!(
    acks[0].1["env"],
    json!([{ "name": "DEPLOY_TOKEN", "value": "staging-value", "secret": true }])
  );

  let main = place.exchange(&place.issuer.main_token()).await;
  let main = main.body["token"].as_str().unwrap().to_owned();
  let started = place.app.post(&suite_runs, &main, run("production")).await;
  assert_eq!(started.status, StatusCode::CREATED, "{}", started.body);
  let acks = lease(&place, &runner).await;
  assert_eq!(acks[0].0, StatusCode::OK, "{}", acks[0].1);
  assert_eq!(acks[0].1["env"][0]["value"], "production-only");

  // A run queued while the policy released production, whose units start
  // after it stopped: nothing is released, and the unit is not run.
  let queued = place.app.post(&suite_runs, &main, run("production")).await;
  assert_eq!(queued.status, StatusCode::CREATED, "{}", queued.body);
  let mut narrowed = main_only(&["suites:run"]);
  narrowed["provider"] = json!("custom");
  narrowed["issuer"] = json!(place.issuer.url);
  narrowed["audience"] = json!(AUDIENCE);
  narrowed["environmentIds"] = json!([]);
  let path = format!("{}/{}", place.policies(), main_policy_id(&place).await);
  let updated = place
    .app
    .request(Method::PUT, &path, Some(&place.cookie), Some(narrowed))
    .await;
  assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
  let acks = lease(&place, &runner).await;
  assert_eq!(acks[0].0, StatusCode::UNPROCESSABLE_ENTITY, "{}", acks[0].1);
  let id = queued.body["id"].as_str().unwrap();
  let run = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs/{id}", place.slug),
      &place.cookie,
    )
    .await;
  let reason = run.body["units"][0]["error"].as_str().unwrap_or_default();
  assert!(reason.contains("does not release"), "{}", run.body);
}

async fn main_policy_id(place: &Place) -> String {
  let listed = place.app.get(&place.policies(), &place.cookie).await;
  listed.body["policies"]
    .as_array()
    .unwrap()
    .iter()
    .find(|policy| policy["name"] == "main")
    .unwrap()["id"]
    .as_str()
    .unwrap()
    .to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_and_tests_cannot_target_an_environment_the_policy_withholds(pool: PgPool) {
  let place = place(pool).await;
  let (location, _) = place.app.location(&place.cookie, &place.slug).await;
  let production = place.environment("production").await;
  assert_eq!(
    place.policy(main_only(&["checks:write"])).await.status,
    StatusCode::CREATED
  );
  let token = place.exchange(&place.issuer.main_token()).await.body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let check = json!({ "environmentId": production, "name": "Home", "kind": "http",
                      "config": { "url": "https://example.com" }, "intervalSeconds": 300,
                      "locations": [location] });
  let refused = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", place.slug),
      &token,
      check.clone(),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let tested = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks/test", place.slug),
      &token,
      json!({ "environmentId": production, "locationId": location, "kind": "http",
              "config": { "url": "https://example.com" } }),
    )
    .await;
  assert_eq!(tested.status, StatusCode::FORBIDDEN, "{}", tested.body);
  let mut without = check;
  without["environmentId"] = Value::Null;
  let created = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", place.slug),
      &token,
      without,
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_policy_granting_more_than_the_caller_holds_is_not_theirs_to_change(pool: PgPool) {
  let place = place(pool).await;
  let app = &place.app;
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(&place.slug)
    .execute(&app.state.db)
    .await
    .unwrap();
  let body = json!({ "name": "deploy", "scopes": ["checks:write", "runs:trigger"],
                     "conditions": [{ "claim": "sub", "match": "glob", "value": "repo:acme/web:*" }] });
  let made = place.policy(body.clone()).await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let policy = format!("{}/{}", place.policies(), made.body["id"].as_str().unwrap());
  let editor = app
    .post(
      &format!("/api/v1/orgs/{}/roles", place.slug),
      &place.cookie,
      json!({ "name": "Settings", "base": "viewer", "projectActions": ["project.edit"] }),
    )
    .await;
  assert_eq!(editor.status, StatusCode::CREATED, "{}", editor.body);
  let (holder, _) = app.signup("editor@example.com", "Editor own").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role, custom_role_id)
     SELECT o.id, u.id, 'viewer', $2::uuid FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'editor@example.com'",
  )
  .bind(&place.slug)
  .bind(editor.body["id"].as_str().unwrap())
  .execute(&app.state.db)
  .await
  .unwrap();
  let mut repointed = body.clone();
  repointed["provider"] = json!("custom");
  repointed["issuer"] = json!(place.issuer.url);
  repointed["audience"] = json!(AUDIENCE);
  repointed["scopes"] = json!(["checks:read"]);
  let refused = app.request(Method::PUT, &policy, Some(&holder), Some(repointed)).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let refused = app.request(Method::DELETE, &policy, Some(&holder), None).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let deleted = app.request(Method::DELETE, &policy, Some(&place.cookie), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_ci_job_keeps_its_run_s_tunnel_across_exchanges_and_no_other_job_gets_it(pool: PgPool) {
  let place = place(pool).await;
  let app = &place.app;
  let made = place
    .policy(json!({ "name": "runs", "scopes": ["suites:run", "sessions:run"],
                    "conditions": [{ "claim": "repository", "match": "exact", "value": "acme/web" }] }))
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  // GitHub's claims, from the stand-in issuer.
  sqlx::query("UPDATE trust_policies SET provider = 'github'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let job =
    |check_run: &str| json!({ "repository_id": "1", "run_id": "100", "run_attempt": "1", "check_run_id": check_run });
  let token = |claims: Value| {
    let place = &place;
    async move {
      let exchanged = place.exchange(&place.issuer.token(&first_key(), "one", &claims)).await;
      assert_eq!(exchanged.status, StatusCode::OK, "{}", exchanged.body);
      exchanged.body["token"].as_str().unwrap().to_owned()
    }
  };
  let first = token(job("7")).await;
  let tunnels = format!("/api/v1/orgs/{}/projects/web/tunnels", place.slug);
  let opened = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &first,
      json!({ "allowlist": ["intranet.example.com:443"] }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  let run = opened.body["tunnel"]["id"].as_str().unwrap().to_owned();

  // The job's token ran out; the same job exchanges again for a new key.
  let second = token(job("7")).await;
  let other_job = token(job("8")).await;
  let suite_runs = format!("/api/v1/orgs/{}/projects/web/suite-runs", place.slug);
  let refused = |answer: &common::Response, field: &str| {
    answer.status == StatusCode::UNPROCESSABLE_ENTITY && answer.body["error"]["field"] == field
  };
  let resolved = app.post(&suite_runs, &second, json!({ "tunnel": run })).await;
  assert!(!refused(&resolved, "tunnel"), "the job's own tunnel: {}", resolved.body);
  let stranger = app.post(&suite_runs, &other_job, json!({ "tunnel": run })).await;
  assert!(refused(&stranger, "tunnel"), "{} {}", stranger.status, stranger.body);

  let (location, _) = app.location(&place.cookie, &place.slug).await;
  let sessions = format!("/api/v1/orgs/{}/projects/web/sessions", place.slug);
  let used = app
    .post(
      &sessions,
      &second,
      json!({ "locationId": location, "kind": "cdp", "tunnelId": run }),
    )
    .await;
  assert_eq!(
    used.status,
    StatusCode::CREATED,
    "the job's session through its tunnel: {}",
    used.body
  );
  let stranger = app
    .post(
      &sessions,
      &other_job,
      json!({ "locationId": location, "kind": "cdp", "tunnelId": run }),
    )
    .await;
  assert!(refused(&stranger, "tunnelId"), "{} {}", stranger.status, stranger.body);

  let close = format!("{tunnels}/ephemeral/{run}");
  let stranger = app.request(Method::DELETE, &close, Some(&other_job), None).await;
  assert!(
    stranger.status.is_client_error(),
    "{} {}",
    stranger.status,
    stranger.body
  );
  let closed = app.request(Method::DELETE, &close, Some(&second), None).await;
  assert_eq!(closed.status, StatusCode::NO_CONTENT, "{}", closed.body);

  // A plain key is its own opener, as before.
  let key = |name: &'static str| {
    let place = &place;
    async move {
      let made = place
        .app
        .post(
          &format!("/api/v1/orgs/{}/api-keys", place.slug),
          &place.cookie,
          json!({ "name": name, "scopes": ["suites:run"] }),
        )
        .await;
      assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
      made.body["token"].as_str().unwrap().to_owned()
    }
  };
  let (one, two) = (key("one").await, key("two").await);
  let opened = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &one,
      json!({ "allowlist": ["intranet.example.com:443"] }),
    )
    .await;
  let run = opened.body["tunnel"]["id"].as_str().unwrap().to_owned();
  assert!(!refused(
    &app.post(&suite_runs, &one, json!({ "tunnel": run })).await,
    "tunnel"
  ));
  assert!(refused(
    &app.post(&suite_runs, &two, json!({ "tunnel": run })).await,
    "tunnel"
  ));
}
