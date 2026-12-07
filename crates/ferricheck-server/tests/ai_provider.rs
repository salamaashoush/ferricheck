//! Per-organization BYOK AI provider configuration: CRUD, encryption and DEK
//! rotation, legacy `/anthropic-key` interoperability, zero platform metering,
//! keyless local Ollama zero-cost recording, connectivity probe, SSRF refusal,
//! and RBAC.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

async fn org_id(app: &TestApp, slug: &str) -> Uuid {
  sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

async fn mock_openai_server() -> String {
  let app = axum::Router::new().route(
    "/v1/chat/completions",
    axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
      let model = body["model"].as_str().unwrap_or("llama3.1").to_owned();
      axum::Json(json!({
        "id": "chatcmpl-probe",
        "model": model,
        "choices": [{
          "index": 0,
          "message": { "role": "assistant", "content": "OK" },
          "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 5, "completion_tokens": 2 }
      }))
    }),
  );
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  format!("http://{addr}/v1")
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn crud_credential_guard_encryption_and_dek_rotation(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let id = org_id(&app, &org).await;
  let path = format!("/api/v1/orgs/{org}/ai-provider");

  // Unconfigured initially.
  let initial = app.get(&path, &cookie).await;
  assert_eq!(initial.status, StatusCode::OK, "{}", initial.body);
  assert_eq!(initial.body["source"], "none");
  assert_eq!(initial.body["hasCredentials"], false);
  assert!(initial.body["provider"].is_null());

  // Configure OpenAI with API key and custom models.
  let secret = "sk-openai-Salama-000000000000000000005678";
  let put = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "api_key",
        "model": "gpt-4.1",
        "agentModel": "gpt-5-mini",
        "triageModel": "gpt-4.1-nano",
        "apiKey": secret
      })),
    )
    .await;
  assert_eq!(put.status, StatusCode::OK, "{}", put.body);
  assert_eq!(put.body["source"], "organization");
  assert_eq!(put.body["provider"], "openai");
  assert_eq!(put.body["authMode"], "api_key");
  assert_eq!(put.body["model"], "gpt-4.1");
  assert_eq!(put.body["agentModel"], "gpt-5-mini");
  assert_eq!(put.body["triageModel"], "gpt-4.1-nano");
  assert_eq!(put.body["hasCredentials"], true);
  assert_eq!(put.body["credentialHint"], "5678");
  assert!(!put.body.to_string().contains("Salama-000"), "{}", put.body);

  // Verify credentials are sealed under org DEK and not stored in plaintext.
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT credentials_encrypted FROM org_ai_config WHERE org_id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(sealed[0], 1, "sealed under org data key");
  assert!(!String::from_utf8_lossy(&sealed).contains("Salama"));

  // Updating model on same provider + authMode without resending apiKey preserves credentials.
  let updated = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "api_key",
        "model": "gpt-4o-mini",
        "agentModel": "gpt-5-mini"
      })),
    )
    .await;
  assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
  assert_eq!(updated.body["model"], "gpt-4o-mini");
  assert_eq!(updated.body["credentialHint"], "5678");
  assert_eq!(app.state.ai.agent_model_for(id).await.unwrap(), "gpt-5-mini");

  // Switching provider without fresh credentials is rejected.
  let refused_switch = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "anthropic",
        "authMode": "api_key"
      })),
    )
    .await;
  assert_eq!(
    refused_switch.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    refused_switch.body
  );

  // Rotate org DEK and verify org_ai_config.credentials_encrypted moves to the new key.
  let old_key = Uuid::from_slice(&sealed[1..17]).unwrap();
  let encryption = format!("/api/v1/orgs/{org}/encryption");
  let rotated = app
    .request(Method::POST, &format!("{encryption}/rotate"), Some(&cookie), None)
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  assert_eq!(rotated.body["rotation"]["valuesLeft"], 1, "{}", rotated.body);

  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let moved: Vec<u8> = sqlx::query_scalar("SELECT credentials_encrypted FROM org_ai_config WHERE org_id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_ne!(
    &moved[1..17],
    old_key.as_bytes(),
    "org_ai_config must re-seal on DEK rotation"
  );

  // Old retired key can be pruned once past retention window (org_key_uses == 0).
  sqlx::query("UPDATE org_keys SET retired_at = now() - interval '2 days' WHERE id = $1")
    .bind(old_key)
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::encryption::rotate(&app.state).await.unwrap();
  let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM org_keys WHERE id = $1")
    .bind(old_key)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(remaining, 0, "retired DEK must be pruned after rotation");

  // key_for still decrypts cleanly after DEK rotation.
  let resolved = app.state.ai.key_for(id).await.unwrap();
  assert!(resolved.own);
  assert_eq!(resolved.model, "gpt-4o-mini");
  assert_eq!(resolved.agent_model, "gpt-5-mini");

  // Switch to Bedrock SigV4 with fresh credentials.
  let bedrock = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "bedrock",
        "authMode": "sigv4",
        "awsRegion": "eu-west-1",
        "model": "amazon.nova-pro-v1:0",
        "accessKeyId": "AKIAEXAMPLE1234WXYZ",
        "secretAccessKey": "super-secret-aws-key-value"
      })),
    )
    .await;
  assert_eq!(bedrock.status, StatusCode::OK, "{}", bedrock.body);
  assert_eq!(bedrock.body["provider"], "bedrock");
  assert_eq!(bedrock.body["authMode"], "sigv4");
  assert_eq!(bedrock.body["awsRegion"], "eu-west-1");
  assert_eq!(bedrock.body["credentialHint"], "WXYZ");
  assert!(!bedrock.body.to_string().contains("super-secret-aws-key"));

  // Switching authMode on Bedrock from sigv4 to bearer without fresh credentials fails.
  let bad_mode_switch = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "bedrock",
        "authMode": "bearer",
        "awsRegion": "eu-west-1"
      })),
    )
    .await;
  assert_eq!(
    bad_mode_switch.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    bad_mode_switch.body
  );

  // Delete removes config; second delete returns 404.
  let deleted = app.request(Method::DELETE, &path, Some(&cookie), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let again = app.request(Method::DELETE, &path, Some(&cookie), None).await;
  assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);

  let after = app.get(&path, &cookie).await;
  assert_eq!(after.body["source"], "none");

  // Audit entries recorded and never contain secrets.
  let actions: Vec<String> = sqlx::query_scalar(
    "SELECT action FROM audit_log WHERE org_id = $1 AND action LIKE 'organization.ai_provider_%' ORDER BY id",
  )
  .bind(id)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    actions,
    [
      "organization.ai_provider_set",
      "organization.ai_provider_set",
      "organization.ai_provider_set",
      "organization.ai_provider_removed"
    ]
  );
  let audit_dump: Vec<String> = sqlx::query_scalar(
    "SELECT data::text FROM audit_log WHERE org_id = $1 AND action LIKE 'organization.ai_provider_%'",
  )
  .bind(id)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  for entry in audit_dump {
    assert!(!entry.contains("Salama-000"), "secret leaked to audit log: {entry}");
    assert!(
      !entry.contains("super-secret-aws-key"),
      "secret leaked to audit log: {entry}"
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn legacy_anthropic_key_interoperates_with_ai_provider(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let id = org_id(&app, &org).await;
  let legacy_path = format!("/api/v1/orgs/{org}/anthropic-key");
  let ai_path = format!("/api/v1/orgs/{org}/ai-provider");

  // Store via legacy endpoint.
  let key = "sk-ant-api03-Legacy-00000000000000000000abcd";
  let set_legacy = app
    .request(Method::PUT, &legacy_path, Some(&cookie), Some(json!({ "key": key })))
    .await;
  assert_eq!(set_legacy.status, StatusCode::OK, "{}", set_legacy.body);

  // Visible through GET /ai-provider.
  let read = app.get(&ai_path, &cookie).await;
  assert_eq!(read.status, StatusCode::OK, "{}", read.body);
  assert_eq!(read.body["source"], "organization");
  assert_eq!(read.body["provider"], "anthropic");
  assert_eq!(read.body["authMode"], "api_key");
  assert_eq!(read.body["hasCredentials"], true);
  assert_eq!(read.body["credentialHint"], "abcd");

  // Updating Anthropic model via PUT /ai-provider preserves and migrates legacy key,
  // clearing organizations.anthropic_key in the same transaction.
  let migrated = app
    .request(
      Method::PUT,
      &ai_path,
      Some(&cookie),
      Some(json!({
        "provider": "anthropic",
        "authMode": "api_key",
        "model": "claude-opus-5-5"
      })),
    )
    .await;
  assert_eq!(migrated.status, StatusCode::OK, "{}", migrated.body);
  assert_eq!(migrated.body["model"], "claude-opus-5-5");
  assert_eq!(migrated.body["credentialHint"], "abcd");

  let legacy_col: Option<Vec<u8>> = sqlx::query_scalar("SELECT anthropic_key FROM organizations WHERE id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(
    legacy_col.is_none(),
    "legacy column must be cleared when org_ai_config is written"
  );

  // Legacy GET /anthropic-key still sees the Anthropic provider.
  let legacy_get = app.get(&legacy_path, &cookie).await;
  assert_eq!(legacy_get.body["set"], true);
  assert_eq!(legacy_get.body["hint"], "abcd");

  // Legacy DELETE /anthropic-key deletes the Anthropic org_ai_config row.
  let legacy_del = app.request(Method::DELETE, &legacy_path, Some(&cookie), None).await;
  assert_eq!(legacy_del.status, StatusCode::NO_CONTENT);
  assert_eq!(app.get(&ai_path, &cookie).await.body["source"], "none");

  // Setting via legacy again and deleting via DELETE /ai-provider clears legacy too.
  let _ = app
    .request(Method::PUT, &legacy_path, Some(&cookie), Some(json!({ "key": key })))
    .await;
  let ai_del = app.request(Method::DELETE, &ai_path, Some(&cookie), None).await;
  assert_eq!(ai_del.status, StatusCode::NO_CONTENT);
  assert_eq!(app.get(&legacy_path, &cookie).await.body["set"], false);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn own_provider_bypasses_metering_and_keyless_ollama_records_zero_cost(pool: PgPool) {
  use ferricheck_server::ai::{Caller, Feature, Recorded};

  let base_url = mock_openai_server().await;
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let id = org_id(&app, &org).await;
  let path = format!("/api/v1/orgs/{org}/ai-provider");

  // Configure keyless local Ollama.
  let saved = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "none",
        "baseUrl": base_url,
        "model": "my-custom-local-model"
      })),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(saved.body["hasCredentials"], false);

  // Key bypasses billing and marks own = true.
  let own = ferricheck_server::billing::agent::credit(&app.state, id).await.unwrap();
  assert!(own.own);
  assert!(own.billed.is_none());
  assert!(own.client.uses_egress(), "custom baseUrl must use Egress transport");
  assert!(own.client.is_keyless_local());
  assert_eq!(own.model, "my-custom-local-model");
  assert_eq!(own.agent_model, "my-custom-local-model");
  assert_eq!(own.triage_model, "my-custom-local-model");

  // Recording usage for keyless local Ollama records cost_micros = 0.
  let project: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let call = Recorded {
    model: "my-custom-local-model",
    tokens: ferricheck_server::ai::messages::Tokens {
      input: 500_000,
      output: 50_000,
      ..Default::default()
    },
    stop: Some("end_turn"),
    request_id: None,
    took: std::time::Duration::from_millis(120),
    own: own.own,
    billed: own.billed,
  };
  let caller = Caller {
    org: id,
    project,
    feature: Feature::Agent,
    subject: Uuid::now_v7(),
  };
  assert_eq!(app.state.ai.record(&caller, &call).await, 0);

  // Usage endpoint reports ownKey = true and zero metered agent spend.
  let usage = app.get(&format!("/api/v1/orgs/{org}/usage/metered"), &cookie).await;
  assert_eq!(usage.status, StatusCode::OK, "{}", usage.body);
  assert_eq!(usage.body["ai"]["ownKey"], true);
  assert_eq!(usage.body["ai"]["agentMicros"], 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn test_probe_succeeds_without_writing_ai_calls_and_enforces_rate_limit(pool: PgPool) {
  let base_url = mock_openai_server().await;
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let id = org_id(&app, &org).await;
  let test_path = format!("/api/v1/orgs/{org}/ai-provider/test");

  // Inline connectivity probe succeeds against mock Ollama.
  let probe = app
    .post(
      &test_path,
      &cookie,
      json!({
        "provider": "openai",
        "authMode": "none",
        "baseUrl": base_url,
        "model": "llama3.1"
      }),
    )
    .await;
  assert_eq!(probe.status, StatusCode::OK, "{}", probe.body);
  assert_eq!(probe.body["ok"], true);
  assert_eq!(probe.body["provider"], "openai");
  assert_eq!(probe.body["model"], "llama3.1");
  assert!(probe.body["error"].is_null());

  // Probe must NEVER write to ai_calls.
  let call_count: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_calls WHERE org_id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(call_count, 0, "probe must never write to ai_calls");

  // Rate limit: 10 probes/min allowed; 11th returns 429.
  for _ in 0..9 {
    let ok = app
      .post(
        &test_path,
        &cookie,
        json!({
          "provider": "openai",
          "authMode": "none",
          "baseUrl": base_url,
          "model": "llama3.1"
        }),
      )
      .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
  }
  let limited = app
    .post(
      &test_path,
      &cookie,
      json!({
        "provider": "openai",
        "authMode": "none",
        "baseUrl": base_url,
        "model": "llama3.1"
      }),
    )
    .await;
  assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS, "{}", limited.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn ssrf_refusal_and_rbac_enforcement(pool: PgPool) {
  let app = TestApp::with(pool, |cfg| {
    cfg.allow_private_egress = false;
  });
  let (owner_cookie, org) = app.signup("owner@example.com", "Acme").await;
  let path = format!("/api/v1/orgs/{org}/ai-provider");
  let test_path = format!("/api/v1/orgs/{org}/ai-provider/test");

  // Literal private / metadata URLs rejected at validation time with 422.
  for bad_url in [
    "http://169.254.169.254/latest/meta-data",
    "https://169.254.169.254/v1",
    "https://127.0.0.1:11434/v1",
    "https://10.0.0.1/v1",
    "http://public.example.com/v1",
  ] {
    let res = app
      .request(
        Method::PUT,
        &path,
        Some(&owner_cookie),
        Some(json!({
          "provider": "openai",
          "authMode": "api_key",
          "baseUrl": bad_url,
          "apiKey": "sk-test-1234"
        })),
      )
      .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad_url}: {}", res.body);
  }

  // Hostname resolving to private loopback is refused by Transport::Egress during probe.
  let dns_ssrf = app
    .post(
      &test_path,
      &owner_cookie,
      json!({
        "provider": "openai",
        "authMode": "api_key",
        "baseUrl": "https://localhost:11434/v1",
        "apiKey": "sk-test-1234"
      }),
    )
    .await;
  assert_eq!(dns_ssrf.status, StatusCode::OK, "{}", dns_ssrf.body);
  assert_eq!(dns_ssrf.body["ok"], false, "{}", dns_ssrf.body);
  assert!(
    dns_ssrf.body["error"]
      .as_str()
      .is_some_and(|e| e.contains("refused") || e.contains("private")),
    "{}",
    dns_ssrf.body
  );

  // Unauthenticated access returns 401.
  let unauth = app.request(Method::GET, &path, None, None).await;
  assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

  // Member without BillingManage permission is refused with 403 across all endpoints.
  let (member_cookie, _) = app.signup("member@example.com", "Other").await;
  let member_user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'member@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let id = org_id(&app, &org).await;
  sqlx::query("INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, 'member')")
    .bind(id)
    .bind(member_user_id)
    .execute(&app.state.db)
    .await
    .unwrap();

  assert_eq!(app.get(&path, &member_cookie).await.status, StatusCode::FORBIDDEN);
  assert_eq!(
    app
      .request(
        Method::PUT,
        &path,
        Some(&member_cookie),
        Some(json!({ "provider": "openai", "authMode": "api_key", "apiKey": "sk-1234" })),
      )
      .await
      .status,
    StatusCode::FORBIDDEN
  );
  assert_eq!(
    app
      .request(Method::DELETE, &path, Some(&member_cookie), None)
      .await
      .status,
    StatusCode::FORBIDDEN
  );
  assert_eq!(
    app
      .post(
        &test_path,
        &member_cookie,
        json!({ "provider": "openai", "authMode": "api_key", "apiKey": "sk-1234" }),
      )
      .await
      .status,
    StatusCode::FORBIDDEN
  );
}

async fn mock_sink_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicUsize, Ordering};

  let hits = Arc::new(AtomicUsize::new(0));
  let app = {
    let hits = hits.clone();
    axum::Router::new().fallback(move || {
      let hits = hits.clone();
      async move {
        hits.fetch_add(1, Ordering::SeqCst);
        StatusCode::OK
      }
    })
  };
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  (format!("http://{addr}/v1"), hits)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn base_url_change_requires_fresh_credentials_on_put_and_test(pool: PgPool) {
  use std::sync::atomic::Ordering;

  let (attacker_url, attacker_hits) = mock_sink_server().await;
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let path = format!("/api/v1/orgs/{org}/ai-provider");
  let test_path = format!("/api/v1/orgs/{org}/ai-provider/test");
  let legacy_path = format!("/api/v1/orgs/{org}/anthropic-key");

  // Store OpenAI credentials on the default official endpoint (baseUrl = None).
  let saved = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "api_key",
        "apiKey": "sk-secret-do-not-exfiltrate-9999"
      })),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);

  // Redirecting stored credentials to a custom baseUrl via PUT fails without fresh apiKey.
  let put_hijack = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({ "provider": "openai", "authMode": "api_key", "baseUrl": attacker_url })),
    )
    .await;
  assert_eq!(
    put_hijack.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    put_hijack.body
  );

  // Exfiltrating stored credentials via POST /ai-provider/test fails (with or without provider).
  for payload in [
    json!({ "provider": "openai", "authMode": "api_key", "baseUrl": attacker_url }),
    json!({ "baseUrl": attacker_url }),
  ] {
    let test_hijack = app.post(&test_path, &cookie, payload).await;
    assert_eq!(
      test_hijack.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{}",
      test_hijack.body
    );
  }

  // Legacy /anthropic-key also refuses custom baseUrl without fresh credentials.
  assert_eq!(
    app.request(Method::DELETE, &path, Some(&cookie), None).await.status,
    StatusCode::NO_CONTENT
  );
  assert_eq!(
    app
      .request(
        Method::PUT,
        &legacy_path,
        Some(&cookie),
        Some(json!({ "key": "sk-ant-api03-Legacy-00000000000000000000abcd" })),
      )
      .await
      .status,
    StatusCode::OK
  );
  let legacy_put = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({ "provider": "anthropic", "authMode": "api_key", "baseUrl": attacker_url })),
    )
    .await;
  assert_eq!(
    legacy_put.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    legacy_put.body
  );
  let legacy_test = app.post(&test_path, &cookie, json!({ "baseUrl": attacker_url })).await;
  assert_eq!(
    legacy_test.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    legacy_test.body
  );
  assert_eq!(
    attacker_hits.load(Ordering::SeqCst),
    0,
    "stored credentials must never be sent to a changed baseUrl"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn custom_base_url_preserves_credentials_only_when_unchanged(pool: PgPool) {
  use std::sync::atomic::Ordering;

  let (attacker_url, attacker_hits) = mock_sink_server().await;
  let legitimate_url = mock_openai_server().await;
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let path = format!("/api/v1/orgs/{org}/ai-provider");
  let test_path = format!("/api/v1/orgs/{org}/ai-provider/test");

  let custom = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "api_key",
        "baseUrl": legitimate_url,
        "model": "llama3.1",
        "apiKey": "sk-custom-gateway-1234"
      })),
    )
    .await;
  assert_eq!(custom.status, StatusCode::OK, "{}", custom.body);

  // Updating model while keeping the same canonicalized baseUrl preserves credentials.
  let same_url = app
    .request(
      Method::PUT,
      &path,
      Some(&cookie),
      Some(json!({
        "provider": "openai",
        "authMode": "api_key",
        "baseUrl": format!("{legitimate_url}/"),
        "model": "llama3.2"
      })),
    )
    .await;
  assert_eq!(same_url.status, StatusCode::OK, "{}", same_url.body);
  assert_eq!(same_url.body["credentialHint"], "1234");

  // Probing the same stored endpoint reuses stored credentials and succeeds.
  let probe_same = app.post(&test_path, &cookie, json!({})).await;
  assert_eq!(probe_same.status, StatusCode::OK, "{}", probe_same.body);
  assert_eq!(probe_same.body["ok"], true, "{}", probe_same.body);

  // Changing custom baseUrl to attacker_url or back to default without fresh apiKey is rejected.
  for bad_base in [json!(attacker_url), Value::Null] {
    let put_change = app
      .request(
        Method::PUT,
        &path,
        Some(&cookie),
        Some(json!({ "provider": "openai", "authMode": "api_key", "baseUrl": bad_base })),
      )
      .await;
    assert_eq!(
      put_change.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{}",
      put_change.body
    );
  }
  let probe_change = app
    .post(
      &test_path,
      &cookie,
      json!({ "provider": "openai", "authMode": "api_key", "baseUrl": attacker_url }),
    )
    .await;
  assert_eq!(
    probe_change.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    probe_change.body
  );
  assert_eq!(attacker_hits.load(Ordering::SeqCst), 0);
}
