//! Encryption at rest: an organization's values under its own data key,
//! rotating that key, rotating the operator key, and moving values sealed
//! before data keys existed.
#![cfg(test)]

mod common;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use axum::http::{Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// The key `common::config` starts every app with.
const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

fn other_key() -> String {
  STANDARD.encode([9_u8; 32])
}

async fn secret(app: &TestApp, cookie: &str, org: &str, name: &str, value: &str) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      cookie,
      json!({ "kind": "secret", "name": name, "value": value }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

async fn ciphertext(app: &TestApp, id: &str) -> Vec<u8> {
  sqlx::query_scalar("SELECT ciphertext FROM variables WHERE id = $1::uuid")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

/// The value the claim sends for `name`, from a test of a check reading it.
async fn delivered(app: &TestApp, cookie: &str, org: &str, name: &str, at: &(String, String)) -> String {
  let (location, runner) = at;
  let trial = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/test"),
      cookie,
      json!({ "kind": "http", "locationId": location,
              "config": { "url": "https://example.com", "headers": [{ "name": "X", "value": format!("{{{{{name}}}}}") }] } }),
    )
    .await;
  assert_eq!(trial.status, StatusCode::ACCEPTED, "{}", trial.body);
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 5, "waitMs": 0, "version": "test" }),
    )
    .await;
  claimed.body["jobs"][0]["env"]
    .as_array()
    .unwrap()
    .iter()
    .find(|var| var["name"] == name)
    .map_or_else(
      || panic!("{name} not sent: {}", claimed.body),
      |var| var["value"].as_str().unwrap().to_owned(),
    )
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organizations_values_are_sealed_with_its_own_key_which_it_can_rotate(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let at = app.location(&cookie, &org).await;
  let id = secret(&app, &cookie, &org, "API_TOKEN", "t0k3n-value").await;
  let sealed = ciphertext(&app, &id).await;
  assert_eq!(sealed[0], 1, "sealed under a data key");
  let key: Uuid =
    sqlx::query_scalar("SELECT k.id FROM org_keys k JOIN organizations o ON o.id = k.org_id WHERE o.slug = $1")
      .bind(&org)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(&sealed[1..17], key.as_bytes());
  let (other_cookie, other) = app.signup("cy@example.com", "Other").await;
  let theirs = secret(&app, &other_cookie, &other, "API_TOKEN", "t0k3n-value").await;
  assert_ne!(
    &ciphertext(&app, &theirs).await[1..17],
    key.as_bytes(),
    "each organization has its own key"
  );

  let encryption = format!("/api/v1/orgs/{org}/encryption");
  let rotated = app
    .request(Method::POST, &format!("{encryption}/rotate"), Some(&cookie), None)
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  assert_eq!(rotated.body["rotation"]["valuesLeft"], 2, "the value and its version");
  let again = app
    .request(Method::POST, &format!("{encryption}/rotate"), Some(&cookie), None)
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
  // A value saved meanwhile already uses the new key.
  let fresh = secret(&app, &cookie, &org, "SIGNING_KEY", "s1gn").await;
  assert_ne!(&ciphertext(&app, &fresh).await[1..17], key.as_bytes());

  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let after = app.get(&encryption, &cookie).await;
  assert!(after.body["rotation"].is_null(), "{}", after.body);
  assert_ne!(&ciphertext(&app, &id).await[1..17], key.as_bytes());
  assert_eq!(delivered(&app, &cookie, &org, "API_TOKEN", &at).await, "t0k3n-value");

  // The retired key goes a day after nothing uses it.
  sqlx::query("UPDATE org_keys SET retired_at = now() - interval '2 days' WHERE id = $1")
    .bind(key)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let left: i64 = sqlx::query_scalar("SELECT count(*) FROM org_keys WHERE id = $1")
    .bind(key)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(left, 0);

  let viewer = app.request(Method::GET, &encryption, None, None).await;
  assert_eq!(viewer.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_new_operator_key_rewraps_data_keys_and_a_replica_without_it_is_not_ready(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let at = app.location(&cookie, &org).await;
  secret(&app, &cookie, &org, "API_TOKEN", "t0k3n-value").await;

  let new = other_key();
  let rotated = TestApp::with(pool.clone(), |config| {
    config.secret_key.clone_from(&new);
    config.secret_keys_previous = KEY.to_owned();
  });
  assert_eq!(
    rotated.request(Method::GET, "/readyz", None, None).await.status,
    StatusCode::OK
  );
  assert_eq!(
    delivered(&rotated, &cookie, &org, "API_TOKEN", &at).await,
    "t0k3n-value"
  );
  ferricheck_server::engine::encryption::rotate(&rotated.state)
    .await
    .unwrap();
  let status = ferricheck_server::engine::encryption::status(&rotated.state.db, &rotated.state.crypto)
    .await
    .unwrap();
  assert!(
    status.data_keys.iter().all(|(id, _)| *id == status.active),
    "{status:?}"
  );

  // The old key alone no longer opens anything: a replica holding only it is not ready.
  let stale = TestApp::new(pool.clone());
  let ready = stale.request(Method::GET, "/readyz", None, None).await;
  assert_eq!(ready.status, StatusCode::SERVICE_UNAVAILABLE);
  let only_new = TestApp::with(pool, |config| config.secret_key.clone_from(&new));
  assert_eq!(
    only_new.request(Method::GET, "/readyz", None, None).await.status,
    StatusCode::OK
  );
  assert_eq!(
    delivered(&only_new, &cookie, &org, "API_TOKEN", &at).await,
    "t0k3n-value"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn values_sealed_before_data_keys_are_resealed_once(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let at = app.location(&cookie, &org).await;
  let id = secret(&app, &cookie, &org, "API_TOKEN", "placeholder").await;
  // The format before data keys: nonce || ciphertext under the operator key.
  let cipher = Aes256Gcm::new_from_slice(&STANDARD.decode(KEY).unwrap()).unwrap();
  let nonce = [4_u8; 12];
  let mut legacy = nonce.to_vec();
  legacy.extend(cipher.encrypt(&Nonce::from(nonce), b"legacy-token".as_ref()).unwrap());
  sqlx::query("UPDATE variables SET ciphertext = $2 WHERE id = $1::uuid")
    .bind(&id)
    .bind(&legacy)
    .execute(&app.state.db)
    .await
    .unwrap();
  sqlx::query("DELETE FROM variable_versions")
    .execute(&app.state.db)
    .await
    .unwrap();

  ferricheck_server::data_migrations::run(&pool, &app.state.crypto)
    .await
    .unwrap();
  let sealed = ciphertext(&app, &id).await;
  assert_eq!(sealed[0], 1);
  assert_eq!(delivered(&app, &cookie, &org, "API_TOKEN", &at).await, "legacy-token");
  let steps: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(name) FROM data_migrations ORDER BY name")
    .fetch_all(&app.state.db)
    .await
    .unwrap();
  assert_eq!(steps, [json!("data_keys"), json!("reads")]);
  // Run again, nothing is read as the old format a second time.
  ferricheck_server::data_migrations::run(&pool, &app.state.crypto)
    .await
    .unwrap();
  assert_eq!(ciphertext(&app, &id).await, sealed);
}
