//! Secrets read from a customer's own store when a job is claimed: Vault
//! signing in with ferricheck's token, AWS assuming a role with it, a
//! store that refuses leaving the run not judged, and a store in use kept.
//! The stores are stand-ins speaking each provider's documented API.
#![cfg(test)]

mod common;

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::TestApp;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::signature::Verifier as _;
use rsa::{BigUint, RsaPublicKey};
use serde_json::{Value, json};
use sqlx::PgPool;

/// The tokens a stand-in store was given.
type Seen = Arc<Mutex<Vec<String>>>;

async fn serve(router: Router) -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  format!("http://{address}")
}

/// Vault's JWT login and KV version 2 read.
async fn vault(seen: Seen) -> String {
  let router = Router::new()
    .route(
      "/v1/auth/jwt/login",
      post(|State(seen): State<Seen>, Json(body): Json<Value>| async move {
        seen
          .lock()
          .unwrap()
          .push(body["jwt"].as_str().unwrap_or_default().to_owned());
        if body["role"] != "ferricheck" {
          return (StatusCode::BAD_REQUEST, Json(json!({ "errors": ["role not found"] })));
        }
        (
          StatusCode::OK,
          Json(json!({ "auth": { "client_token": "vault-session" } })),
        )
      }),
    )
    .route(
      "/v1/secret/data/web/stripe",
      get(|headers: HeaderMap| async move {
        if headers.get("x-vault-token").and_then(|v| v.to_str().ok()) != Some("vault-session") {
          return (StatusCode::FORBIDDEN, Json(json!({ "errors": ["permission denied"] })));
        }
        (
          StatusCode::OK,
          Json(json!({ "data": { "data": { "api_key": "sk-vault-value", "account": "acme" } } })),
        )
      }),
    )
    .with_state(seen);
  serve(router).await
}

/// STS `AssumeRoleWithWebIdentity` and Secrets Manager `GetSecretValue`, told
/// apart by the target header the latter carries.
async fn aws(seen: Seen) -> String {
  let router = Router::new()
    .route(
      "/",
      post(
        |State(seen): State<Seen>, headers: HeaderMap, body: axum::body::Bytes| async move {
          if headers.contains_key("x-amz-target") {
            let signed = headers
              .get("authorization")
              .and_then(|v| v.to_str().ok())
              .is_some_and(|auth| auth.starts_with("AWS4-HMAC-SHA256 Credential=ASIATEST/"));
            let request: Value = serde_json::from_slice(&body).unwrap_or_default();
            if !signed || request["SecretId"] != "prod/db" {
              return (StatusCode::BAD_REQUEST, r#"{"message":"bad request"}"#.to_owned());
            }
            return (
              StatusCode::OK,
              json!({ "SecretString": "{\"password\":\"pw-aws-value\"}" }).to_string(),
            );
          }
          let token = url::form_urlencoded::parse(&body)
            .find(|(name, _)| name == "WebIdentityToken")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
          seen.lock().unwrap().push(token);
          (
            StatusCode::OK,
            "<AssumeRoleWithWebIdentityResponse><Credentials><AccessKeyId>ASIATEST</AccessKeyId>\
             <SecretAccessKey>secret</SecretAccessKey><SessionToken>session</SessionToken>\
             </Credentials></AssumeRoleWithWebIdentityResponse>"
              .to_owned(),
          )
        },
      ),
    )
    .with_state(seen);
  serve(router).await
}

fn claims(token: &str) -> Value {
  let payload = token.split('.').nth(1).unwrap();
  serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

/// Whether `token` is signed by a key ferricheck publishes.
fn verified(token: &str, jwks: &Value) -> bool {
  let parts: Vec<&str> = token.split('.').collect();
  let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
  let key = jwks["keys"]
    .as_array()
    .unwrap()
    .iter()
    .find(|key| key["kid"] == header["kid"])
    .unwrap();
  let number = |field: &str| BigUint::from_bytes_be(&URL_SAFE_NO_PAD.decode(key[field].as_str().unwrap()).unwrap());
  let public = RsaPublicKey::new(number("n"), number("e")).unwrap();
  let signature = Signature::try_from(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().as_slice()).unwrap();
  VerifyingKey::<rsa::sha2::Sha256>::new(public)
    .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
    .is_ok()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn secrets_are_read_from_vault_and_aws_with_ferricheck_s_own_token(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let (vault_seen, aws_seen) = (Seen::default(), Seen::default());
  let (vault_url, aws_url) = (vault(vault_seen.clone()).await, aws(aws_seen.clone()).await);

  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      json!({ "name": "vault-prod", "config": { "provider": "vault", "address": vault_url, "role": "ferricheck" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let vault_store = created.body["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["audience"], "vault");
  assert!(
    created.body["subject"]
      .as_str()
      .unwrap()
      .ends_with(&format!(":store:{vault_store}"))
  );
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      json!({ "name": "aws-prod", "config": { "provider": "aws", "region": "eu-west-1",
              "roleArn": "arn:aws:iam::123456789012:role/ferricheck", "endpoint": aws_url, "stsEndpoint": aws_url } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);

  let tested = app
    .post(
      &format!("{base}/secret-stores/{vault_store}/test"),
      &cookie,
      json!({ "reference": "web/stripe#api_key" }),
    )
    .await;
  assert_eq!(tested.body["ok"], true, "{}", tested.body);
  assert!(!tested.body.to_string().contains("sk-vault-value"));

  for (name, store, reference) in [
    ("STRIPE_KEY", "vault-prod", "web/stripe#api_key"),
    ("DB_PASSWORD", "aws-prod", "prod/db#password"),
  ] {
    let variable = app
      .post(
        &format!("{base}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": name, "store": store, "reference": reference }),
      )
      .await;
    assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
    assert_eq!(variable.body["store"], store);
    assert_eq!(variable.body["reference"], reference);
  }

  let check = app
    .post(
      &format!("{base}/projects/web/checks"),
      &cookie,
      json!({ "name": "Payments", "kind": "http", "intervalSeconds": 300, "locations": [location],
              "config": { "url": "https://example.com", "headers": [
                { "name": "Authorization", "value": "Bearer {{STRIPE_KEY}}" },
                { "name": "X-Db", "value": "{{DB_PASSWORD}}" }] } }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap();
  let run = app
    .request(
      Method::POST,
      &format!("{base}/projects/web/checks/{id}/run"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 5, "waitMs": 0, "version": "test" }),
    )
    .await;
  let env = &claimed.body["jobs"][0]["env"];
  let value = |name: &str| {
    env
      .as_array()
      .unwrap()
      .iter()
      .find(|var| var["name"] == name)
      .cloned()
      .unwrap_or_else(|| panic!("{name}: {env}"))
  };
  assert_eq!(value("STRIPE_KEY")["value"], "sk-vault-value");
  assert_eq!(value("STRIPE_KEY")["secret"], true);
  assert_eq!(value("DB_PASSWORD")["value"], "pw-aws-value");

  // Each store was given a token ferricheck signed, for it alone.
  let jwks = app
    .request(Method::GET, "/.well-known/jwks.json", None, None)
    .await
    .body;
  let discovery = app
    .request(Method::GET, "/.well-known/openid-configuration", None, None)
    .await
    .body;
  for (seen, audience) in [(&vault_seen, "vault"), (&aws_seen, "sts.amazonaws.com")] {
    let token = seen.lock().unwrap().last().cloned().unwrap();
    assert!(verified(&token, &jwks), "{token}");
    let claims = claims(&token);
    assert_eq!(claims["aud"], audience);
    assert_eq!(claims["iss"], discovery["issuer"]);
    assert!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap() <= 300);
  }

  // A store in use is kept.
  let refused = app
    .request(
      Method::DELETE,
      &format!("{base}/secret-stores/{vault_store}"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("STRIPE_KEY read from vault-prod")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_secret_its_store_will_not_give_leaves_the_run_not_judged(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let vault_url = vault(Seen::default()).await;
  let created = app
    .post(
      &format!("{base}/secret-stores"),
      &cookie,
      json!({ "name": "vault-prod", "config": { "provider": "vault", "address": vault_url, "role": "ferricheck" } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let variable = app
    .post(
      &format!("{base}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "STRIPE_KEY", "store": "vault-prod", "reference": "web/stripe#missing" }),
    )
    .await;
  assert_eq!(variable.status, StatusCode::CREATED, "{}", variable.body);
  let check = app
    .post(
      &format!("{base}/projects/web/checks"),
      &cookie,
      json!({ "name": "Payments", "kind": "http", "intervalSeconds": 300, "locations": [location],
              "config": { "url": "https://example.com", "headers": [{ "name": "X", "value": "{{STRIPE_KEY}}" }] } }),
    )
    .await;
  let id = check.body["id"].as_str().unwrap();
  app
    .request(
      Method::POST,
      &format!("{base}/projects/web/checks/{id}/run"),
      Some(&cookie),
      None,
    )
    .await;
  let claimed = app
    .post(
      "/runner/v1/claim",
      &runner,
      json!({ "capacity": 5, "waitMs": 0, "version": "test" }),
    )
    .await;
  assert_eq!(claimed.body["jobs"], json!([]), "nothing is sent");
  let runs = app.get(&format!("{base}/projects/web/checks/{id}/runs"), &cookie).await;
  let run = &runs.body["items"][0];
  assert_eq!(run["errorCause"], "configuration", "{run}");
  assert_eq!(
    run["error"],
    "STRIPE_KEY could not be read from vault-prod: web/stripe has no field missing"
  );
  let store = app.get(&format!("{base}/secret-stores"), &cookie).await;
  assert_eq!(store.body[0]["lastError"], "web/stripe has no field missing");
}
