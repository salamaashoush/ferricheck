#![cfg(test)]

//! Multi-tenant `SaaS` hardening integration tests: member quotas, verified-email
//! abuse gates, Free-plan org cap, Stripe trial-chaining & double-subscription
//! safety, legal slug reservation, `/readyz` shutdown draining, SLO quotas,
//! `change_events` retention, GDPR data export of Wave A-C tables, and inbound
//! change-event rate limiting.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::Path;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use common::TestApp;
use ferricheck_server::ai::Error as AiError;
use ferricheck_server::cloud::Plan;
use ferricheck_server::cloud::billing::subscription::{Snapshot, apply as apply_subscription};
use ferricheck_server::config::Edition;
use ferricheck_server::engine::maintenance::apply_org_retention;
use ferricheck_server::engine::scheduler::schedule_due;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn cloud_app(pool: PgPool, smtp: bool, ai_key: bool) -> TestApp {
  TestApp::with(pool, |cfg| {
    cfg.edition = Edition::Cloud;
    if smtp {
      cfg.smtp_url = Some("smtp://127.0.0.1:2525".to_owned());
    }
    if ai_key {
      cfg.anthropic_api_key = Some("sk-ant-test-key".to_owned());
    }
  })
}

async fn verify_email(pool: &PgPool, email: &str) {
  sqlx::query("UPDATE users SET email_verified_at = now() WHERE email = $1")
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
}

async fn org_id_of(pool: &PgPool, slug: &str) -> Uuid {
  sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(slug)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn max_members_enforced_across_invite_join_and_scim(pool: PgPool) {
  let app = cloud_app(pool.clone(), false, false);
  let (owner_cookie, org) = app.signup("owner@quota.test", "Quota Org").await;
  let org_id = org_id_of(&pool, &org).await;

  // Free plan allows 3 members (owner is #1). Two invitations fill slots #2 and #3.
  let inv2 = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner_cookie,
      json!({ "email": "m2@quota.test", "role": "member" }),
    )
    .await;
  assert_eq!(inv2.status, StatusCode::CREATED);

  let inv3 = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner_cookie,
      json!({ "email": "m3@quota.test", "role": "member" }),
    )
    .await;
  assert_eq!(inv3.status, StatusCode::CREATED);

  // Fourth invite is refused because active (1) + pending (2) == 3.
  let inv4 = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner_cookie,
      json!({ "email": "m4@quota.test", "role": "member" }),
    )
    .await;
  assert_eq!(inv4.status, StatusCode::PAYMENT_REQUIRED);
  assert_eq!(inv4.body["error"]["code"], "plan_limit");

  // Fill active memberships directly to 3 (owner + 2 active members).
  for email in ["m2@quota.test", "m3@quota.test"] {
    let uid: Uuid =
      sqlx::query_scalar("INSERT INTO users (email, name, email_verified_at) VALUES ($1, 'M', now()) RETURNING id")
        .bind(email)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, 'member')")
      .bind(org_id)
      .bind(uid)
      .execute(&pool)
      .await
      .unwrap();
  }
  sqlx::query("DELETE FROM invitations WHERE org_id = $1")
    .bind(org_id)
    .execute(&pool)
    .await
    .unwrap();

  // Direct join via `orgs::join` (used by accept_invitation & SSO JIT) must also reject with 402 plan_limit.
  let m4_id: Uuid = sqlx::query_scalar(
    "INSERT INTO users (email, name, email_verified_at) VALUES ('m4@quota.test', 'M4', now()) RETURNING id",
  )
  .fetch_one(&pool)
  .await
  .unwrap();
  // Create a token invitation directly in DB to simulate a stale invitation accepted after slots filled.
  let raw_token = "fci_stale_quota_token_000000000000";
  let token_hash = ferricheck_server::crypto::hash_token(raw_token);
  sqlx::query(
    "INSERT INTO invitations (org_id, email, role, token_hash, expires_at)
     VALUES ($1, 'm4@quota.test', 'member', $2, now() + interval '1 day')",
  )
  .bind(org_id)
  .bind(token_hash)
  .execute(&pool)
  .await
  .unwrap();
  // Sign in as m4 by creating a session directly.
  let session_token = "fcs_m4_session_token_for_quota_test";
  sqlx::query(
    "INSERT INTO sessions (user_id, token_hash, method, expires_at)
     VALUES ($1, $2, 'password', now() + interval '1 day')",
  )
  .bind(m4_id)
  .bind(ferricheck_server::crypto::hash_token(session_token))
  .execute(&pool)
  .await
  .unwrap();
  let m4_session_cookie = format!("fc_session={session_token}");
  let accepted = app
    .post(
      "/api/v1/invitations/accept",
      &m4_session_cookie,
      json!({ "token": raw_token }),
    )
    .await;
  assert_eq!(accepted.status, StatusCode::PAYMENT_REQUIRED);
  assert_eq!(accepted.body["error"]["code"], "plan_limit");

  // SCIM provisioning must also refuse with 402 Payment Required once active == max_members.
  sqlx::query("INSERT INTO org_domains (org_id, domain, token, verified_at) VALUES ($1, 'quota.test', 'tok', now())")
    .bind(org_id)
    .execute(&pool)
    .await
    .unwrap();
  let scim_created = app
    .post(
      &format!("/api/v1/orgs/{org}/scim-tokens"),
      &owner_cookie,
      json!({ "name": "Okta" }),
    )
    .await;
  assert_eq!(scim_created.status, StatusCode::CREATED);
  let scim_secret = scim_created.body["secret"].as_str().unwrap().to_owned();
  let scim_res = app
    .request_with(
      Method::POST,
      "/scim/v2/Users",
      None,
      Some(json!({ "userName": "m5@quota.test", "displayName": "Member Five" })),
      &[("authorization", &format!("Bearer {scim_secret}"))],
    )
    .await;
  assert_eq!(scim_res.status, StatusCode::PAYMENT_REQUIRED);

  // Self-hosted (`Edition::SelfHosted`) stays unrestricted.
  let self_hosted = TestApp::with(pool.clone(), |cfg| {
    cfg.edition = Edition::SelfHosted;
  });
  let sh_inv = self_hosted
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner_cookie,
      json!({ "email": "m6@quota.test", "role": "member" }),
    )
    .await;
  assert_eq!(sh_inv.status, StatusCode::CREATED);
}

#[sqlx::test(migrations = "../../migrations")]
async fn verified_email_gates_and_free_org_cap(pool: PgPool) {
  let app = cloud_app(pool.clone(), true, true);
  let (cookie, org) = app.signup("unverified@gates.test", "First Org").await;
  let org_id = org_id_of(&pool, &org).await;

  // Confirm owner starts unverified (SMTP is configured and plans are active).
  let is_verified: bool =
    sqlx::query_scalar("SELECT email_verified_at IS NOT NULL FROM users WHERE email = 'unverified@gates.test'")
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(!is_verified);

  // 1. Creating a 2nd org while unverified is refused with 403.
  let second_blocked = app.post("/api/v1/orgs", &cookie, json!({ "name": "Second Org" })).await;
  assert_eq!(second_blocked.status, StatusCode::FORBIDDEN);

  // 2. Inviting a member while unverified is refused with 403.
  let invite_blocked = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &cookie,
      json!({ "email": "friend@gates.test", "role": "member" }),
    )
    .await;
  assert_eq!(invite_blocked.status, StatusCode::FORBIDDEN);

  // 3. Testing an email channel while unverified is refused with 403.
  let chan = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({
        "name": "Ops Mail",
        "config": { "kind": "email", "to": ["ops@gates.test"] }
      }),
    )
    .await;
  assert_eq!(chan.status, StatusCode::CREATED);
  let chan_id = chan.body["id"].as_str().unwrap();
  let test_mail = app
    .post(
      &format!("/api/v1/orgs/{org}/channels/{chan_id}/test"),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(test_mail.status, StatusCode::FORBIDDEN);

  // 4. Server AI key (non-BYOK) refuses unverified owner in both `Ai::allowance` and `billing::agent::credit`.
  assert!(matches!(
    app.state.ai.allowance(org_id).await,
    Err(AiError::EmailVerificationRequired)
  ));
  assert!(matches!(
    app.state.billing.agent_credit(&app.state, org_id).await,
    Err(AiError::EmailVerificationRequired)
  ));

  // 5. Public-location browser check is not scheduled while owner is unverified.
  let pub_loc: Uuid = sqlx::query_scalar(
    "INSERT INTO locations (slug, name, region) VALUES ('pub-gates', 'Public Gates', 'us-east') RETURNING id",
  )
  .fetch_one(&pool)
  .await
  .unwrap();
  let project_id: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1 LIMIT 1")
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
  let check_id: Uuid = sqlx::query_scalar(
    "INSERT INTO checks (org_id, project_id, name, kind, interval_seconds, timeout_ms, config)
     VALUES ($1, $2, 'Home Browser', 'browser', 900, 30000, '{\"script\":\"await page.goto(\\\"https://example.com\\\");\"}')
     RETURNING id",
  )
  .bind(org_id)
  .bind(project_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  sqlx::query("INSERT INTO check_locations (check_id, location_id) VALUES ($1, $2)")
    .bind(check_id)
    .bind(pub_loc)
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO schedules (check_id, location_id, next_run_at) VALUES ($1, $2, now() - interval '1 minute')",
  )
  .bind(check_id)
  .bind(pub_loc)
  .execute(&pool)
  .await
  .unwrap();

  let scheduled_unverified = schedule_due(&app.state).await.unwrap();
  assert_eq!(
    scheduled_unverified, 0,
    "unverified owner must not enqueue public browser jobs"
  );

  // Verify the owner's email and re-check all gates.
  verify_email(&pool, "unverified@gates.test").await;

  // Scheduler now enqueues the due public browser check.
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 minute' WHERE check_id = $1")
    .bind(check_id)
    .execute(&pool)
    .await
    .unwrap();
  let scheduled_verified = schedule_due(&app.state).await.unwrap();
  assert_eq!(scheduled_verified, 1);

  // Server AI allowance now succeeds.
  assert!(app.state.ai.allowance(org_id).await.is_ok());

  // Invite now succeeds.
  let invite_ok = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &cookie,
      json!({ "email": "friend@gates.test", "role": "member" }),
    )
    .await;
  assert_eq!(invite_ok.status, StatusCode::CREATED);

  // Creating a 2nd Free org succeeds, but a 3rd Free org hits the per-user cap (max 2).
  let second_ok = app.post("/api/v1/orgs", &cookie, json!({ "name": "Second Org" })).await;
  assert_eq!(second_ok.status, StatusCode::CREATED);

  let third_capped = app.post("/api/v1/orgs", &cookie, json!({ "name": "Third Org" })).await;
  assert_eq!(third_capped.status, StatusCode::PAYMENT_REQUIRED);
  assert_eq!(third_capped.body["error"]["code"], "plan_limit");
}

#[derive(Default)]
struct FakeStripe {
  idempotency_keys: Vec<(String, Option<String>)>,
  checkout_forms: Vec<HashMap<String, String>>,
}

fn fake_price_json(id: &str) -> Value {
  match id {
    "price_pro" => json!({
      "id": id, "currency": "usd", "billing_scheme": "per_unit", "unit_amount": 2900,
      "unit_amount_decimal": "2900", "recurring": { "interval": "month", "usage_type": "licensed" }
    }),
    "price_pro_usage" => json!({
      "id": id, "currency": "usd", "billing_scheme": "tiered", "tiers_mode": "graduated",
      "unit_amount": null, "unit_amount_decimal": null,
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_browser" },
      "tiers": [
        { "up_to": 2000, "unit_amount_decimal": "0", "flat_amount": null },
        { "up_to": null, "unit_amount_decimal": "0.25", "flat_amount": null }
      ]
    }),
    "price_team" => json!({
      "id": id, "currency": "usd", "billing_scheme": "per_unit", "unit_amount": 9900,
      "unit_amount_decimal": "9900", "recurring": { "interval": "month", "usage_type": "licensed" }
    }),
    "price_team_usage" => json!({
      "id": id, "currency": "usd", "billing_scheme": "tiered", "tiers_mode": "graduated",
      "unit_amount": null, "unit_amount_decimal": null,
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_browser" },
      "tiers": [
        { "up_to": 10000, "unit_amount_decimal": "0", "flat_amount": null },
        { "up_to": null, "unit_amount_decimal": "0.2", "flat_amount": null }
      ]
    }),
    _ => json!({ "error": { "code": "resource_missing", "message": "No such price" } }),
  }
}

fn fake_subscription_json(id: &str, status: &str, cancel_at_period_end: bool) -> Value {
  json!({
    "id": id,
    "customer": "cus_test_1",
    "status": status,
    "start_date": Utc::now().timestamp(),
    "trial_end": (status == "trialing").then(|| (Utc::now() + Duration::days(14)).timestamp()),
    "cancel_at": null,
    "cancel_at_period_end": cancel_at_period_end,
    "items": {
      "data": [
        { "id": "si_base", "price": { "id": "price_pro" },
          "current_period_start": Utc::now().timestamp(),
          "current_period_end": (Utc::now() + Duration::days(30)).timestamp() },
        { "id": "si_usage", "price": { "id": "price_pro_usage" } }
      ]
    }
  })
}

async fn start_fake_stripe() -> (String, Arc<Mutex<FakeStripe>>) {
  let state: Arc<Mutex<FakeStripe>> = Arc::default();
  let router =
    Router::new()
      .route(
        "/v1/prices/{id}",
        get(|Path(id): Path<String>| async move { Json(fake_price_json(&id)).into_response() }),
      )
      .route(
        "/v1/billing/meters/{id}",
        get(|Path(id): Path<String>| async move {
          Json(json!({
            "id": id,
            "status": "active",
            "event_name": "browser_minutes",
            "default_aggregation": { "formula": "sum" },
            "customer_mapping": { "type": "by_id", "event_payload_key": "stripe_customer_id" },
            "value_settings": { "event_payload_key": "value" }
          }))
          .into_response()
        }),
      )
      .route(
        "/v1/checkout/sessions",
        post(
          |axum::extract::State(fake): axum::extract::State<Arc<Mutex<FakeStripe>>>,
           headers: HeaderMap,
           body: String| async move {
            let key = headers
              .get("idempotency-key")
              .and_then(|v| v.to_str().ok())
              .map(str::to_owned);
            let parsed: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
            let mut guard = fake.lock().unwrap();
            guard.idempotency_keys.push(("checkout/sessions".to_owned(), key));
            guard.checkout_forms.push(parsed);
            Json(json!({ "id": "cs_test_1", "url": "https://checkout.stripe.test/session/1" })).into_response()
          },
        ),
      )
      .route(
        "/v1/subscriptions/{id}",
        get(
          |Path(id): Path<String>| async move { Json(fake_subscription_json(&id, "trialing", false)).into_response() },
        )
        .post(
          |axum::extract::State(fake): axum::extract::State<Arc<Mutex<FakeStripe>>>,
           Path(id): Path<String>,
           headers: HeaderMap| async move {
            let key = headers
              .get("idempotency-key")
              .and_then(|v| v.to_str().ok())
              .map(str::to_owned);
            fake
              .lock()
              .unwrap()
              .idempotency_keys
              .push((format!("subscriptions/{id}"), key));
            let body: Response = Json(fake_subscription_json(&id, "active", true)).into_response();
            body
          },
        ),
      )
      .with_state(state.clone());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (format!("http://{addr}"), state)
}

#[sqlx::test(migrations = "../../migrations")]
async fn stripe_idempotency_trial_chaining_and_double_subscription_safety(pool: PgPool) {
  let (stripe_url, fake) = start_fake_stripe().await;
  let app = TestApp::with(pool.clone(), |cfg| {
    cfg.edition = Edition::Cloud;
    cfg.stripe_api_base = stripe_url.parse().unwrap();
    cfg.stripe_secret_key = Some("sk_test_hardening".to_owned());
    cfg.stripe_webhook_secret = Some("whsec_hardening".to_owned());
    cfg.stripe_pro_price = Some("price_pro".to_owned());
    cfg.stripe_pro_usage_price = Some("price_pro_usage".to_owned());
    cfg.stripe_team_price = Some("price_team".to_owned());
    cfg.stripe_team_usage_price = Some("price_team_usage".to_owned());
    cfg.stripe_trial_days = 14;
  });

  let (cookie, org1) = app.signup("trial@billing.test", "Org One").await;
  let org1_id = org_id_of(&pool, &org1).await;

  // First org gets a 14-day trial and sends an Idempotency-Key.
  let co1 = app
    .post(
      &format!("/api/v1/orgs/{org1}/billing/checkout"),
      &cookie,
      json!({ "plan": "pro" }),
    )
    .await;
  assert_eq!(co1.status, StatusCode::OK);
  {
    let guard = fake.lock().unwrap();
    assert_eq!(guard.checkout_forms.len(), 1);
    assert_eq!(
      guard.checkout_forms[0]
        .get("subscription_data[trial_period_days]")
        .map(String::as_str),
      Some("14")
    );
    assert!(
      guard.idempotency_keys[0].1.as_deref().is_some_and(|k| !k.is_empty()),
      "checkout must pass Idempotency-Key"
    );
  }

  // Simulate org1 completing checkout (now holds a stripe_customer_id & active subscription sub_1).
  let now = Utc::now();
  let snap1 = Snapshot {
    id: "sub_first".to_owned(),
    customer: "cus_test_1".to_owned(),
    status: "trialing".to_owned(),
    plan: Some(Plan::Pro),
    period_start: Some(now),
    period_end: Some(now + Duration::days(30)),
    trial_end: Some(now + Duration::days(14)),
    cancel_at: None,
    started: Some(now),
    org: Some(org1_id),
    items: vec![
      ("si_base".to_owned(), "price_pro".to_owned()),
      ("si_usage".to_owned(), "price_pro_usage".to_owned()),
    ],
    agent_metered: false,
  };
  apply_subscription(&app.state, org1_id, &snap1, "checkout.session.completed")
    .await
    .unwrap();

  // Creating a second org owned by the same user must NOT get another free trial.
  let org2_res = app.post("/api/v1/orgs", &cookie, json!({ "name": "Org Two" })).await;
  assert_eq!(org2_res.status, StatusCode::CREATED);
  let org2 = org2_res.body["slug"].as_str().unwrap().to_owned();
  let co2 = app
    .post(
      &format!("/api/v1/orgs/{org2}/billing/checkout"),
      &cookie,
      json!({ "plan": "pro" }),
    )
    .await;
  assert_eq!(co2.status, StatusCode::OK);
  {
    let guard = fake.lock().unwrap();
    assert_eq!(guard.checkout_forms.len(), 2);
    assert!(
      !guard.checkout_forms[1].contains_key("subscription_data[trial_period_days]"),
      "user who already owns a Stripe customer org must not receive a second trial"
    );
  }

  // Cancel sends an Idempotency-Key header on the subscription update POST.
  let cancel_res = app
    .post(&format!("/api/v1/orgs/{org1}/billing/cancel"), &cookie, json!({}))
    .await;
  assert_eq!(cancel_res.status, StatusCode::OK);
  {
    let guard = fake.lock().unwrap();
    assert!(
      guard
        .idempotency_keys
        .iter()
        .any(|(path, key)| path == "subscriptions/sub_first" && key.as_deref().is_some_and(|k| !k.is_empty())),
      "subscription update must pass Idempotency-Key"
    );
  }

  // Concurrent Checkout completion: applying a second active subscription `sub_second`
  // onto org1 must automatically queue `sub_first` into `billing_cancellations`.
  let snap2 = Snapshot {
    id: "sub_second".to_owned(),
    status: "active".to_owned(),
    ..snap1
  };
  apply_subscription(&app.state, org1_id, &snap2, "checkout.session.completed")
    .await
    .unwrap();

  let queued: Option<(Uuid, String)> =
    sqlx::query_as("SELECT org_id, status FROM billing_cancellations WHERE subscription = 'sub_first'")
      .fetch_optional(&pool)
      .await
      .unwrap();
  assert_eq!(queued, Some((org1_id, "pending".to_owned())));
}

#[sqlx::test(migrations = "../../migrations")]
async fn legal_slugs_readyz_slo_quota_retention_export_and_inbound_rate_limit(pool: PgPool) {
  let app = cloud_app(pool.clone(), false, false);
  let (cookie, org) = app.signup("ops@hardening.test", "Hardening Org").await;
  let org_id = org_id_of(&pool, &org).await;
  let project_id: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1 LIMIT 1")
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();

  // 1. Reserved app-route slugs are refused, while reclaimed marketing slugs
  // (moved to ferricheck.com) are now usable by organizations.
  for slug in ["api", "account", "login", "signup", "status"] {
    let res = app
      .post("/api/v1/orgs", &cookie, json!({ "name": "Reserved Co", "slug": slug }))
      .await;
    assert_eq!(
      res.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "reserved slug {slug} must be refused"
    );
  }
  for reclaimed in [
    "terms",
    "privacy",
    "security",
    "pricing",
    "dpa",
    "legal",
    "product",
    "self-hosting",
    "site",
  ] {
    assert!(
      !ferricheck_server::api::orgs::RESERVED_ORG_SLUGS.contains(&reclaimed),
      "reclaimed marketing/legal slug {reclaimed} must no longer be reserved"
    );
  }

  // 2. SLO quota on Free plan (5 max; 6th returns 402 plan_limit).
  for i in 1..=5 {
    let res = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/slos"),
        &cookie,
        json!({ "name": format!("SLO {i}"), "targetPct": 99.9 }),
      )
      .await;
    assert_eq!(res.status, StatusCode::CREATED, "SLO {i} should succeed");
  }
  let sixth = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/slos"),
      &cookie,
      json!({ "name": "SLO 6", "targetPct": 99.9 }),
    )
    .await;
  assert_eq!(sixth.status, StatusCode::PAYMENT_REQUIRED);
  assert_eq!(sixth.body["error"]["code"], "plan_limit");

  // 3. Seed Wave A-C rows (change_events, change_event_sources, audit_destinations, visual_masks)
  // and verify retention pruning + GDPR data export.
  sqlx::query(
    "INSERT INTO change_events (org_id, project_id, kind, title, occurred_at)
     VALUES ($1, $2, 'deploy', 'Ancient Deploy', now() - interval '60 days'),
            ($1, $2, 'deploy', 'Fresh Deploy', now() - interval '1 hour')",
  )
  .bind(org_id)
  .bind(project_id)
  .execute(&pool)
  .await
  .unwrap();

  // Free plan retention is 30 days -> Ancient Deploy (60d) pruned, Fresh Deploy kept.
  apply_org_retention(&app.state).await.unwrap();
  let remaining_titles: Vec<String> = sqlx::query_scalar("SELECT title FROM change_events WHERE org_id = $1")
    .bind(org_id)
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(remaining_titles, vec!["Fresh Deploy".to_owned()]);

  // Seed change_event_source via the API, plus audit_destination and visual_mask for data-export check.
  let source_res = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/change-events/sources"),
      &cookie,
      json!({ "name": "GitHub Prod", "provider": "github" }),
    )
    .await;
  assert_eq!(source_res.status, StatusCode::CREATED);
  let source_id: Uuid = source_res.body["id"].as_str().unwrap().parse().unwrap();
  let source_secret = source_res.body["signingSecret"].as_str().unwrap().to_owned();

  let dest_secret = app
    .state
    .keys
    .seal(
      org_id,
      ferricheck_server::crypto::Purpose::AuditDestination,
      b"hec-secret",
    )
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO audit_destinations (org_id, name, kind, config, secret)
     VALUES ($1, 'Splunk', 'splunk', '{\"url\":\"https://splunk.example.com\"}', $2)",
  )
  .bind(org_id)
  .bind(&dest_secret)
  .execute(&pool)
  .await
  .unwrap();

  let test_id: Uuid = sqlx::query_scalar(
    "INSERT INTO tests (org_id, project_id, source, stable_id, title_path, file)
     VALUES ($1, $2, 'suite', 'home-1', ARRAY['renders home'], 'home.spec.ts') RETURNING id",
  )
  .bind(org_id)
  .bind(project_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  sqlx::query(
    "INSERT INTO visual_masks (org_id, project_id, test_id, name, browser, regions)
     VALUES ($1, $2, $3, 'hero', 'chromium', '[{\"x\":1,\"y\":2,\"width\":10,\"height\":10}]')",
  )
  .bind(org_id)
  .bind(project_id)
  .bind(test_id)
  .execute(&pool)
  .await
  .unwrap();

  let (status, _, body) = app
    .send_raw(Method::GET, &format!("/api/v1/orgs/{org}/data-export"), &cookie, None)
    .await;
  assert_eq!(status, StatusCode::OK);
  let text = String::from_utf8(body.to_vec()).unwrap();
  let kinds: std::collections::BTreeSet<String> = text
    .lines()
    .map(|line| {
      serde_json::from_str::<Value>(line).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_owned()
    })
    .collect();
  for expected in [
    "slo",
    "change_event",
    "change_event_source",
    "audit_destination",
    "visual_mask",
  ] {
    assert!(kinds.contains(expected), "missing {expected} in data-export: {kinds:?}");
  }
  assert!(!text.contains("secret_ciphertext"));
  assert!(!text.contains(&source_secret));
  assert!(!text.contains("hec-secret"));

  // 4. Inbound change-event endpoint rate limiting (120/min).
  // Pre-fill the bucket to its limit and verify the next request returns 429.
  let quota = ferricheck_server::limiter::Quota::per_minute("inbound-changes-source", 120);
  let key = format!("inbound-changes-source:{source_id}");
  for _ in 0..120 {
    let d = ferricheck_server::limiter::take(&pool, &[(key.clone(), quota)])
      .await
      .unwrap();
    assert!(d.allowed);
  }
  let limited = app
    .request(
      Method::POST,
      &format!("/api/v1/inbound/changes/{source_id}"),
      None,
      Some(json!({ "title": "Flood" })),
    )
    .await;
  assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);

  // 5. `/readyz` returns 200 before shutdown and 503 immediately once `shutdown` is cancelled.
  let health_router = ferricheck_server::api::health::router(&app.state.config, None).with_state(app.state.clone());
  let ok_resp = tower::ServiceExt::oneshot(
    health_router.clone(),
    http::Request::builder()
      .uri("/readyz")
      .body(axum::body::Body::empty())
      .unwrap(),
  )
  .await
  .unwrap();
  assert_eq!(ok_resp.status(), StatusCode::OK);

  app.state.shutdown.cancel();
  let shutting_down = tower::ServiceExt::oneshot(
    health_router,
    http::Request::builder()
      .uri("/readyz")
      .body(axum::body::Body::empty())
      .unwrap(),
  )
  .await
  .unwrap();
  assert_eq!(shutting_down.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// Regression test for B2: in `Edition::SelfHosted` with a server-wide AI key,
/// spending more than `$1.00` on agent calls MUST NEVER hit `402 PaymentRequired`
/// (`Error::CreditSpent`), and commercial billing / admin plan routes MUST NOT
/// be mounted.
#[sqlx::test(migrations = "../../migrations")]
async fn self_hosted_server_ai_key_never_hits_dollar_paywall_and_billing_routes_unmounted(pool: PgPool) {
  let app = TestApp::with(pool.clone(), |cfg| {
    cfg.edition = Edition::SelfHosted;
    cfg.anthropic_api_key = Some("sk-ant-selfhost-server-key".to_owned());
  });
  let (cookie, org) = app.signup("owner@selfhost.test", "SelfHost Org").await;
  let org_id = org_id_of(&pool, &org).await;
  let project_id: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1 LIMIT 1")
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();

  // Record $5.00 of prior server-key agent spend in the current month (5x the
  // Cloud Free $1.00 agent credit cap).
  sqlx::query(
    "INSERT INTO ai_calls (org_id, project_id, feature, subject_id, model, input_tokens, output_tokens,
                           cache_write_tokens, cache_read_tokens, cost_micros, own_key, latency_ms)
     VALUES ($1, $2, 'agent', $3, 'claude-sonnet-5-5', 100000, 50000, 0, 0, 5000000, false, 1200)",
  )
  .bind(org_id)
  .bind(project_id)
  .bind(Uuid::now_v7())
  .execute(&pool)
  .await
  .unwrap();

  // Neither pre-flight `agent_credit` nor turn-level `agent_allowance` may refuse.
  let preflight = app
    .state
    .billing
    .agent_credit(&app.state, org_id)
    .await
    .expect("self-hosted server AI key must never hit the $1.00 paywall");
  assert!(!preflight.own);
  assert!(preflight.billed.is_none());

  let turn = app
    .state
    .billing
    .agent_allowance(&app.state, org_id)
    .await
    .expect("self-hosted agent_allowance must never hit CreditSpent");
  assert!(!turn.own);

  // Commercial billing routes and cloud-only admin plan routes are unmounted in SelfHosted.
  let billing_get = app.get(&format!("/api/v1/orgs/{org}/billing"), &cookie).await;
  assert_eq!(billing_get.status, StatusCode::NOT_FOUND);
  let admin_plan = app
    .request(
      Method::PATCH,
      &format!("/api/v1/admin/organizations/{org_id}/plan"),
      Some(&cookie),
      Some(json!({ "plan": "team" })),
    )
    .await;
  assert_eq!(admin_plan.status, StatusCode::NOT_FOUND);
}

/// Regression test for B3: `evaluate_all_slos` claims due rows with
/// `FOR UPDATE OF s SKIP LOCKED` and stamps `last_evaluated_at = now()`,
/// preventing duplicate back-to-back evaluations across replicas.
#[sqlx::test(migrations = "../../migrations")]
async fn slo_evaluation_stamps_last_evaluated_at_and_skips_recently_evaluated(pool: PgPool) {
  let app = TestApp::with(pool.clone(), |cfg| {
    cfg.edition = Edition::SelfHosted;
  });
  let (cookie, org) = app.signup("slo@replicas.test", "SLO Replicas Org").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/slos"),
      &cookie,
      json!({ "name": "Checkout Availability", "targetPct": 99.9 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED);
  let slo_id: Uuid = created.body["id"].as_str().unwrap().parse().unwrap();

  let before: Option<chrono::DateTime<Utc>> = sqlx::query_scalar("SELECT last_evaluated_at FROM slos WHERE id = $1")
    .bind(slo_id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(before.is_none());

  let _first = ferricheck_server::engine::slos::evaluate_all_slos(&pool).await.unwrap();

  let after: Option<chrono::DateTime<Utc>> = sqlx::query_scalar("SELECT last_evaluated_at FROM slos WHERE id = $1")
    .bind(slo_id)
    .fetch_one(&pool)
    .await
    .unwrap();
  let after = after.expect("evaluate_all_slos must stamp last_evaluated_at");

  // Second immediate call (simulating a second replica ticking right after)
  // skips the recently evaluated SLO and leaves last_evaluated_at unchanged.
  tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  let _second = ferricheck_server::engine::slos::evaluate_all_slos(&pool).await.unwrap();
  let after_second: Option<chrono::DateTime<Utc>> =
    sqlx::query_scalar("SELECT last_evaluated_at FROM slos WHERE id = $1")
      .bind(slo_id)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(after_second, Some(after));
}
