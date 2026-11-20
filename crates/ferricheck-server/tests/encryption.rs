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
  let started = app.start_jobs(runner, 5).await;
  started[0].job["env"]
    .as_array()
    .unwrap()
    .iter()
    .find(|var| var["name"] == name)
    .map_or_else(
      || panic!("{name} not sent: {}", started[0].job),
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

/// A secret store's credential moves to the new key like every value, so
/// the retired key can go.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_rotation_moves_a_secret_store_s_credential_too(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let sealed = app
    .state
    .keys
    .seal(org_id, ferricheck_server::crypto::Purpose::SecretStore, b"vault-token")
    .await
    .unwrap();
  let store: Uuid = sqlx::query_scalar(
    "INSERT INTO secret_stores (org_id, name, provider, config, credential)
     VALUES ($1, 'vault-prod', 'vault', '{}', $2) RETURNING id",
  )
  .bind(org_id)
  .bind(&sealed)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let key = Uuid::from_slice(&sealed[1..17]).unwrap();

  let encryption = format!("/api/v1/orgs/{org}/encryption");
  let rotated = app
    .request(Method::POST, &format!("{encryption}/rotate"), Some(&cookie), None)
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let moved: Vec<u8> = sqlx::query_scalar("SELECT credential FROM secret_stores WHERE id = $1")
    .bind(store)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_ne!(&moved[1..17], key.as_bytes(), "the credential moved to the new key");
  let opened = app
    .state
    .keys
    .open(org_id, ferricheck_server::crypto::Purpose::SecretStore, &moved)
    .await
    .unwrap();
  assert_eq!(opened, b"vault-token");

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
  assert_eq!(left, 0, "nothing holds the retired key any more");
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

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn push_keeps_working_across_an_operator_key_rotation(pool: PgPool) {
  use base64::engine::general_purpose::URL_SAFE_NO_PAD;
  use p256::elliptic_curve::sec1::ToSec1Point;

  let app = TestApp::new(pool.clone());
  let (cookie, _) = app.signup("salama@example.com", "Acme").await;
  let browser = p256::SecretKey::from_slice(&[9_u8; 32]).unwrap();
  let added = app
    .post(
      "/api/v1/me/paging/browsers",
      &cookie,
      json!({ "endpoint": "https://push.example.com/send/abc", "label": "Firefox on a laptop",
              "keys": { "p256dh": URL_SAFE_NO_PAD.encode(browser.public_key().to_sec1_point(false).as_bytes()),
                        "auth": URL_SAFE_NO_PAD.encode([3_u8; 16]) } }),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  let subscribed_to = added.body["pushKey"].clone();

  let new = other_key();
  let rotated = TestApp::with(pool.clone(), |config| {
    config.secret_key.clone_from(&new);
    config.secret_keys_previous = KEY.to_owned();
  });
  ferricheck_server::engine::encryption::rotate(&rotated.state)
    .await
    .unwrap();
  let status = ferricheck_server::engine::encryption::status(&rotated.state.db, &rotated.state.crypto)
    .await
    .unwrap();
  assert_eq!(status.stale_push_keys, 0, "{status:?}");

  let only_new = TestApp::with(pool, |config| config.secret_key.clone_from(&new));
  let paging = only_new.get("/api/v1/me/paging", &cookie).await;
  assert_eq!(paging.status, StatusCode::OK, "{}", paging.body);
  assert_eq!(
    paging.body["pushKey"], subscribed_to,
    "browsers subscribed to the server's key, so it stays the same"
  );
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT keys FROM push_subscriptions")
    .fetch_one(&only_new.state.db)
    .await
    .unwrap();
  only_new
    .state
    .crypto
    .open(ferricheck_server::crypto::Purpose::PushSubscription, &sealed)
    .expect("the browser's keys open under the new operator key alone");
}

/// An organization's own Anthropic key is write-only: only its last four
/// characters come back. Its model calls go out with it and count against
/// nothing, past the plan's credit too, and a rotation moves it to the new
/// data key like every value.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organizations_anthropic_key_is_write_only_unmetered_and_rotates(pool: PgPool) {
  use ferricheck_server::ai::{Caller, Feature, Recorded};
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let path = format!("/api/v1/orgs/{org}/anthropic-key");
  let refused = app
    .request(Method::PUT, &path, Some(&cookie), Some(json!({ "key": "not-a-key" })))
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  let key = "sk-ant-api03-Salama-000000000000000000000000abcd";
  let stored = app
    .request(Method::PUT, &path, Some(&cookie), Some(json!({ "key": key })))
    .await;
  assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
  assert_eq!(
    (&stored.body["set"], &stored.body["hint"]),
    (&json!(true), &json!("abcd"))
  );
  let read = app.get(&path, &cookie).await;
  assert!(!read.body.to_string().contains("Salama-000"), "{}", read.body);
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT anthropic_key FROM organizations WHERE id = $1")
    .bind(org_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(
    !String::from_utf8_lossy(&sealed).contains("Salama"),
    "sealed, not kept as it came"
  );

  // Free's credit is a dollar; four dollars on the organization's own key
  // count against none of it.
  let project: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1")
    .bind(org_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  for _ in 0..2 {
    let own = ferricheck_server::billing::agent::credit(&app.state, org_id)
      .await
      .unwrap();
    assert!(own.own && own.billed.is_none());
    let call = Recorded {
      model: "claude-sonnet-5-5",
      tokens: ferricheck_server::ai::messages::Tokens {
        input: 1_000_000,
        ..Default::default()
      },
      stop: Some("end_turn"),
      request_id: None,
      took: std::time::Duration::from_secs(1),
      own: own.own,
      billed: own.billed,
    };
    let caller = Caller {
      org: org_id,
      project,
      feature: Feature::Agent,
      subject: Uuid::now_v7(),
    };
    assert_eq!(app.state.ai.record(&caller, &call).await, 2_000_000);
  }
  let usage = app.get(&format!("/api/v1/orgs/{org}/usage/metered"), &cookie).await;
  assert_eq!(
    (&usage.body["ai"]["ownKey"], &usage.body["ai"]["agentMicros"]),
    (&json!(true), &json!(0)),
    "{}",
    usage.body["ai"]
  );

  let old = Uuid::from_slice(&sealed[1..17]).unwrap();
  let encryption = format!("/api/v1/orgs/{org}/encryption");
  let rotated = app
    .request(Method::POST, &format!("{encryption}/rotate"), Some(&cookie), None)
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let moved: Vec<u8> = sqlx::query_scalar("SELECT anthropic_key FROM organizations WHERE id = $1")
    .bind(org_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_ne!(&moved[1..17], old.as_bytes(), "the key moved to the new data key");
  assert!(app.state.ai.key_for(org_id).await.unwrap().own);

  let removed = app.request(Method::DELETE, &path, Some(&cookie), None).await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  let again = app.request(Method::DELETE, &path, Some(&cookie), None).await;
  assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);
  let audited: Vec<String> = sqlx::query_scalar(
    "SELECT action FROM audit_log WHERE org_id = $1 AND action LIKE 'organization.anthropic%' ORDER BY id",
  )
  .bind(org_id)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    audited,
    ["organization.anthropic_key_set", "organization.anthropic_key_removed"]
  );
}

/// An audit destination's secret moves to the new key while audit writes
/// are queuing rows that name it: the move waits on none of them, and is
/// not skipped for them.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_rotation_moves_a_destination_s_secret_past_audit_writes(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/audit-destinations"),
      &cookie,
      serde_json::json!({ "name": "SIEM", "secret": "hec-token",
                          "config": { "kind": "splunk", "url": "https://splunk.example.com" } }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let id: Uuid = made.body["id"].as_str().unwrap().parse().unwrap();
  let before: Vec<u8> = sqlx::query_scalar("SELECT secret FROM audit_destinations WHERE id = $1")
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
  let rotated = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/encryption/rotate"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);

  // A transaction writing an entry holds the destination as its queued
  // row's key does, for as long as it runs.
  let mut writing = pool.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM audit_destinations WHERE id = $1 FOR KEY SHARE")
    .bind(id)
    .execute(&mut *writing)
    .await
    .unwrap();
  tokio::time::timeout(
    std::time::Duration::from_secs(10),
    ferricheck_server::engine::encryption::rotate(&app.state),
  )
  .await
  .expect("the move waited on an audit write")
  .unwrap();
  let after: Vec<u8> = sqlx::query_scalar("SELECT secret FROM audit_destinations WHERE id = $1")
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
  writing.rollback().await.unwrap();
  assert_ne!(after[1..17], before[1..17], "the secret moved to the new key");
}

/// A destination whose lease is written all the time still has its secret
/// moved: the move finds its row by its key, not where the row lies.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_rotation_moves_the_secret_of_a_destination_written_all_the_time(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/audit-destinations"),
      &cookie,
      serde_json::json!({ "name": "SIEM", "secret": "hec-token",
                          "config": { "kind": "splunk", "url": "https://splunk.example.com" } }),
    )
    .await;
  let id: Uuid = made.body["id"].as_str().unwrap().parse().unwrap();
  let before: Vec<u8> = sqlx::query_scalar("SELECT secret FROM audit_destinations WHERE id = $1")
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
  let rotated = app
    .request(
      Method::POST,
      &format!("/api/v1/orgs/{org}/encryption/rotate"),
      Some(&cookie),
      None,
    )
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  // Delivery writes the row's lease over and over, each write a new row
  // version somewhere else in the table.
  let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
  let writer = {
    let (pool, stop) = (pool.clone(), stop.clone());
    tokio::spawn(async move {
      while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        sqlx::query("UPDATE audit_destinations SET leased_until = clock_timestamp() WHERE id = $1")
          .bind(id)
          .execute(&pool)
          .await
          .unwrap();
      }
    })
  };
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;
  for _ in 0..3 {
    ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  }
  stop.store(true, std::sync::atomic::Ordering::SeqCst);
  writer.await.unwrap();
  let after: Vec<u8> = sqlx::query_scalar("SELECT secret FROM audit_destinations WHERE id = $1")
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_ne!(after[1..17], before[1..17], "the secret moved to the new key");
}
