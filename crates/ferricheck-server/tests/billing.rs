#![cfg(test)]

//! Plans, metering and billing against a stand-in for Stripe: the plan
//! catalogue read from its prices, Checkout per plan, the trial, changing
//! plan, cancelling, a failed payment, each closed hour reported exactly
//! once whoever sends it and whatever fails, the pace following Stripe's
//! rate-limit answers, the allowance and spend limit refusing browser
//! work on public locations only, and the agent's cost past its credit
//! billed on a meter of its own.

mod common;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, DurationRound, Utc};
use common::TestApp;
use ferricheck_server::cloud::billing::report::deliver_next;
use ferricheck_server::engine::metering::meter;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// What the next meter event is answered with instead of being taken.
enum Scripted {
  /// Refused before anything is recorded.
  Status(u16, Value),
  Limited {
    reason: &'static str,
    retry_after: u64,
  },
  /// Recorded, then answered 500: the answer Stripe keeps for the key.
  Lost,
}

#[derive(Default)]
struct Fake {
  subscriptions: HashMap<String, Value>,
  forms: Vec<(String, HashMap<String, String>)>,
  events: Vec<HashMap<String, String>>,
  identifiers: HashSet<String>,
  kept: HashMap<String, (u16, Value)>,
  script: VecDeque<Scripted>,
  in_flight: HashSet<String>,
  overlaps: usize,
  unversioned: usize,
  /// Summaries asked for while this is above zero come back empty, as
  /// Stripe's do until it has aggregated an event.
  summary_lag: usize,
  /// Statuses the next cancellations are answered with instead of done.
  cancel_script: VecDeque<u16>,
  /// Each cancellation done, with its query.
  cancelled: Vec<(String, String)>,
}

type Stripe = Arc<Mutex<Fake>>;

fn form(body: &str) -> HashMap<String, String> {
  url::form_urlencoded::parse(body.as_bytes()).into_owned().collect()
}

fn refused(status: u16, code: &str, message: &str) -> Response {
  (
    StatusCode::from_u16(status).unwrap(),
    Json(json!({ "error": { "code": code, "message": message } })),
  )
    .into_response()
}

async fn price(Path(id): Path<String>, RawQuery(query): RawQuery) -> Response {
  if id == "price_agent" {
    return Json(
      json!({ "id": id, "currency": "usd", "billing_scheme": "per_unit", "unit_amount": null,
      "unit_amount_decimal": "1.3",
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_agent" } }),
    )
    .into_response();
  }
  let (plan, usage) = match id.as_str() {
    "price_pro" => ("pro", false),
    "price_pro_usage" => ("pro", true),
    "price_team" => ("team", false),
    "price_team_usage" => ("team", true),
    _ => return refused(404, "resource_missing", "No such price"),
  };
  let (base, included, rate) = if plan == "pro" {
    (2900, 2000, "0.25")
  } else {
    (9900, 10_000, "0.2")
  };
  let body = if usage {
    let mut price = json!({ "id": id, "currency": "usd", "billing_scheme": "tiered", "tiers_mode": "graduated",
      "unit_amount": null, "unit_amount_decimal": null,
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_browser" } });
    // Stripe leaves tiers out unless they are asked for.
    if query.is_some_and(|query| query.contains("expand")) {
      price["tiers"] = json!([
        { "up_to": included, "unit_amount_decimal": "0", "flat_amount": null },
        { "up_to": null, "unit_amount_decimal": rate, "flat_amount": null },
      ]);
    }
    price
  } else {
    json!({ "id": id, "currency": "usd", "billing_scheme": "per_unit", "unit_amount": base,
      "unit_amount_decimal": base.to_string(), "recurring": { "interval": "month", "usage_type": "licensed" } })
  };
  Json(body).into_response()
}

/// The event name of each meter: browser minutes, and the agent's cents.
fn event_name(meter: &str) -> &'static str {
  if meter == "mtr_agent" {
    "agent_cents"
  } else {
    "browser_minutes"
  }
}

async fn meter_object(Path(id): Path<String>) -> Json<Value> {
  Json(json!({ "id": id, "status": "active", "event_name": event_name(&id),
    "default_aggregation": { "formula": "sum" },
    "customer_mapping": { "type": "by_id", "event_payload_key": "stripe_customer_id" },
    "value_settings": { "event_payload_key": "value" } }))
}

async fn checkout_session(State(stripe): State<Stripe>, body: String) -> Json<Value> {
  stripe
    .lock()
    .unwrap()
    .forms
    .push(("checkout/sessions".to_owned(), form(&body)));
  Json(json!({ "id": "cs_test", "url": "https://checkout.stripe.example/cs_test" }))
}

async fn portal_session(State(stripe): State<Stripe>, body: String) -> Json<Value> {
  stripe
    .lock()
    .unwrap()
    .forms
    .push(("billing_portal/sessions".to_owned(), form(&body)));
  Json(json!({ "id": "bps_test", "url": "https://billing.stripe.example/session" }))
}

async fn subscription_get(State(stripe): State<Stripe>, Path(id): Path<String>) -> Response {
  match stripe.lock().unwrap().subscriptions.get(&id) {
    Some(subscription) => Json(subscription.clone()).into_response(),
    None => refused(404, "resource_missing", "No such subscription"),
  }
}

async fn subscription_update(State(stripe): State<Stripe>, Path(id): Path<String>, body: String) -> Response {
  let form = form(&body);
  let mut stripe = stripe.lock().unwrap();
  stripe.forms.push((format!("subscriptions/{id}"), form.clone()));
  let Some(subscription) = stripe.subscriptions.get_mut(&id) else {
    return refused(404, "resource_missing", "No such subscription");
  };
  for index in 0..3 {
    let Some(price) = form.get(&format!("items[{index}][price]")) else {
      continue;
    };
    let items = subscription["items"]["data"].as_array_mut().unwrap();
    if let Some(item) = form.get(&format!("items[{index}][id]")) {
      for held in items.iter_mut() {
        if held["id"] == json!(item) {
          held["price"]["id"] = json!(price);
        }
      }
    } else {
      // An item without an id is a price the subscription takes on.
      let period = (
        items[0]["current_period_start"].clone(),
        items[0]["current_period_end"].clone(),
      );
      items.push(json!({ "id": format!("si_{id}_{index}"), "price": { "id": price },
        "current_period_start": period.0, "current_period_end": period.1 }));
    }
  }
  match form.get("cancel_at_period_end").map(String::as_str) {
    Some("true") => {
      subscription["cancel_at_period_end"] = json!(true);
      subscription["cancel_at"] = subscription["items"]["data"][0]["current_period_end"].clone();
    },
    Some(_) => {
      subscription["cancel_at_period_end"] = json!(false);
      subscription["cancel_at"] = Value::Null;
    },
    None => {},
  }
  if form.get("trial_end").map(String::as_str) == Some("now") {
    let now = Utc::now().timestamp();
    subscription["status"] = json!("active");
    subscription["trial_end"] = json!(now);
    for item in subscription["items"]["data"].as_array_mut().unwrap() {
      item["current_period_start"] = json!(now);
      item["current_period_end"] = json!(now + 30 * 86_400);
    }
  }
  Json(subscription.clone()).into_response()
}

async fn meter_event(State(stripe): State<Stripe>, headers: HeaderMap, body: String) -> Response {
  let form = form(&body);
  let key = headers
    .get("idempotency-key")
    .and_then(|key| key.to_str().ok())
    .map(str::to_owned);
  let customer = form.get("payload[stripe_customer_id]").cloned().unwrap_or_default();
  {
    let mut stripe = stripe.lock().unwrap();
    if !headers.contains_key("stripe-version") {
      stripe.unversioned += 1;
    }
    if let Some((status, kept)) = key.as_ref().and_then(|key| stripe.kept.get(key)) {
      let mut response = (StatusCode::from_u16(*status).unwrap(), Json(kept.clone())).into_response();
      response
        .headers_mut()
        .insert("idempotent-replayed", HeaderValue::from_static("true"));
      return response;
    }
    // Stripe allows one call at a time for a customer on a meter.
    if !stripe.in_flight.insert(customer.clone()) {
      stripe.overlaps += 1;
      let mut response = refused(429, "rate_limit", "Too many concurrent requests");
      response.headers_mut().insert(
        "stripe-rate-limited-reason",
        HeaderValue::from_static("endpoint-concurrency"),
      );
      return response;
    }
  }
  tokio::time::sleep(std::time::Duration::from_millis(30)).await;
  let mut stripe = stripe.lock().unwrap();
  stripe.in_flight.remove(&customer);
  let failure = json!({ "error": { "message": "An unexpected error occurred" } });
  match stripe.script.pop_front() {
    Some(Scripted::Status(status, body)) => {
      return (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
    },
    Some(Scripted::Limited { reason, retry_after }) => {
      let mut response = refused(429, "rate_limit", "Too many requests");
      response
        .headers_mut()
        .insert("stripe-rate-limited-reason", HeaderValue::from_static(reason));
      response
        .headers_mut()
        .insert("retry-after", HeaderValue::from(retry_after));
      return response;
    },
    Some(Scripted::Lost) => {
      stripe.identifiers.insert(form["identifier"].clone());
      stripe.events.push(form);
      if let Some(key) = key {
        stripe.kept.insert(key, (500, failure.clone()));
      }
      return (StatusCode::INTERNAL_SERVER_ERROR, Json(failure)).into_response();
    },
    None => {},
  }
  if !stripe.identifiers.insert(form["identifier"].clone()) {
    // What Stripe answers here is not documented, and nothing may depend
    // on it: a refusal that says nothing of why.
    return refused(400, "invalid_request", "Invalid request");
  }
  let taken = json!({ "object": "billing.meter_event", "identifier": form["identifier"] });
  if let Some(key) = key {
    stripe.kept.insert(key, (200, taken.clone()));
  }
  stripe.events.push(form);
  Json(taken).into_response()
}

#[derive(serde::Deserialize)]
struct SummaryQuery {
  customer: String,
  start_time: i64,
  end_time: i64,
}

/// The sum of a customer's events on a meter in a window, once Stripe has
/// aggregated them.
async fn event_summaries(
  State(stripe): State<Stripe>,
  Path(meter): Path<String>,
  axum::extract::Query(query): axum::extract::Query<SummaryQuery>,
) -> Json<Value> {
  let mut stripe = stripe.lock().unwrap();
  if stripe.summary_lag > 0 {
    stripe.summary_lag -= 1;
    return Json(json!({ "object": "list", "data": [] }));
  }
  let total: f64 = stripe
    .events
    .iter()
    .filter(|event| {
      let at: i64 = event["timestamp"].parse().unwrap();
      event["payload[stripe_customer_id]"] == query.customer
        && event["event_name"] == event_name(&meter)
        && (query.start_time..query.end_time).contains(&at)
    })
    .map(|event| event["payload[value]"].parse::<f64>().unwrap())
    .sum();
  let data = if total > 0.0 {
    json!([{ "object": "billing.meter_event_summary", "aggregated_value": total,
             "start_time": query.start_time, "end_time": query.end_time }])
  } else {
    json!([])
  };
  Json(json!({ "object": "list", "data": data }))
}

async fn subscription_cancel(
  State(stripe): State<Stripe>,
  Path(id): Path<String>,
  RawQuery(query): RawQuery,
) -> Response {
  let mut stripe = stripe.lock().unwrap();
  if let Some(status) = stripe.cancel_script.pop_front() {
    return refused(status, "api_error", "An unexpected error occurred");
  }
  let Some(subscription) = stripe.subscriptions.get_mut(&id) else {
    return refused(404, "resource_missing", "No such subscription");
  };
  subscription["status"] = json!("canceled");
  let cancelled = subscription.clone();
  stripe.cancelled.push((id, query.unwrap_or_default()));
  Json(cancelled).into_response()
}

async fn fake_stripe() -> (SocketAddr, Stripe) {
  let stripe = Stripe::default();
  let router = Router::new()
    .route("/v1/prices/{id}", get(price))
    .route("/v1/billing/meters/{id}", get(meter_object))
    .route("/v1/checkout/sessions", post(checkout_session))
    .route("/v1/billing_portal/sessions", post(portal_session))
    .route(
      "/v1/subscriptions/{id}",
      get(subscription_get)
        .post(subscription_update)
        .delete(subscription_cancel),
    )
    .route("/v1/billing/meters/{id}/event_summaries", get(event_summaries))
    .route("/v1/billing/meter_events", post(meter_event))
    .with_state(stripe.clone());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, stripe)
}

async fn closed_port() -> u16 {
  tokio::net::TcpListener::bind("127.0.0.1:0")
    .await
    .unwrap()
    .local_addr()
    .unwrap()
    .port()
}

struct World {
  app: TestApp,
  stripe: Stripe,
  cookie: String,
  slug: String,
  org: Uuid,
  /// A pool ferricheck operates, and one of the organization's own.
  public: Uuid,
  private: Uuid,
}

/// A server that takes payments, a verified owner's organization on the
/// Free plan, a public pool and a private one.
async fn world(pool: PgPool) -> World {
  let (address, stripe) = fake_stripe().await;
  let smtp = closed_port().await;
  let app = TestApp::with(pool, |config| {
    config.stripe_secret_key = Some("sk_test".to_owned());
    config.stripe_webhook_secret = Some("whsec_test".to_owned());
    config.stripe_pro_price = Some("price_pro".to_owned());
    config.stripe_pro_usage_price = Some("price_pro_usage".to_owned());
    config.stripe_team_price = Some("price_team".to_owned());
    config.stripe_team_usage_price = Some("price_team_usage".to_owned());
    config.stripe_agent_price = Some("price_agent".to_owned());
    config.anthropic_api_key = Some("test-key".to_owned());
    config.stripe_api_base = format!("http://{address}").parse().unwrap();
    config.smtp_url = Some(format!("smtp://127.0.0.1:{smtp}"));
  });
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE users SET email_verified_at = now()")
    .execute(&app.state.db)
    .await
    .unwrap();
  let (private, _) = app.location(&cookie, &slug).await;
  app.make_staff(&cookie).await;
  let public = app
    .post(
      &format!("/api/v1/orgs/{slug}/locations"),
      &cookie,
      json!({ "name": "EU West", "public": true }),
    )
    .await;
  assert_eq!(public.status, StatusCode::CREATED, "{}", public.body);
  let org = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  World {
    public: public.body["id"].as_str().unwrap().parse().unwrap(),
    private: private.parse().unwrap(),
    app,
    stripe,
    cookie,
    slug,
    org,
  }
}

fn this_hour() -> DateTime<Utc> {
  Utc::now().duration_trunc(Duration::hours(1)).unwrap()
}

/// A subscription as Stripe would hold it, for `org` on `plan`.
fn subscription(id: &str, org: Uuid, plan: &str, status: &str, started: DateTime<Utc>) -> Value {
  let (start, end) = (started.timestamp(), (started + Duration::days(30)).timestamp());
  json!({ "id": id, "object": "subscription", "customer": format!("cus_{org}"), "status": status,
    "start_date": start, "trial_end": if status == "trialing" { json!(end) } else { Value::Null },
    "cancel_at": null, "cancel_at_period_end": false, "metadata": { "org_id": org },
    "items": { "data": [
      { "id": format!("si_{id}_base"), "price": { "id": format!("price_{plan}") },
        "current_period_start": start, "current_period_end": end },
      { "id": format!("si_{id}_usage"), "price": { "id": format!("price_{plan}_usage") },
        "current_period_start": start, "current_period_end": end },
      { "id": format!("si_{id}_agent"), "price": { "id": "price_agent" },
        "current_period_start": start, "current_period_end": end },
    ] } })
}

impl World {
  async fn event(&self, kind: &str, object: Value) -> StatusCode {
    use hmac::{KeyInit, Mac};
    let body = json!({ "type": kind, "data": { "object": object } }).to_string();
    let timestamp = Utc::now().timestamp();
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"whsec_test").unwrap();
    mac.update(format!("{timestamp}.{body}").as_bytes());
    let signature = format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes()));
    let request = http::Request::post("/api/v1/billing/webhook")
      .header("stripe-signature", signature)
      .header("content-type", "application/json")
      .body(axum::body::Body::from(body))
      .unwrap();
    tower::ServiceExt::oneshot(self.app.router.clone(), request)
      .await
      .unwrap()
      .status()
  }

  /// Puts a subscription in Stripe and tells the server, as a completed
  /// Checkout does.
  async fn subscribe(&self, id: &str, plan: &str, status: &str, started: DateTime<Utc>) {
    let held = subscription(id, self.org, plan, status, started);
    self.stripe.lock().unwrap().subscriptions.insert(id.to_owned(), held);
    let completed = json!({ "id": "cs_test", "client_reference_id": self.org, "subscription": id });
    assert_eq!(
      self.event("checkout.session.completed", completed).await,
      StatusCode::NO_CONTENT
    );
  }

  fn set(&self, id: &str, field: &str, value: Value) {
    self.stripe.lock().unwrap().subscriptions.get_mut(id).unwrap()[field] = value;
  }

  async fn billing(&self) -> Value {
    let summary = self
      .app
      .get(&format!("/api/v1/orgs/{}/billing", self.slug), &self.cookie)
      .await;
    assert_eq!(summary.status, StatusCode::OK, "{}", summary.body);
    summary.body
  }

  async fn act(&self, action: &str, body: Value) -> common::Response {
    self
      .app
      .post(
        &format!("/api/v1/orgs/{}/billing/{action}", self.slug),
        &self.cookie,
        body,
      )
      .await
  }

  /// A finished job at `location` that held `browser`, if any, for
  /// `seconds` from `started`.
  async fn work(&self, location: Uuid, browser: Option<&str>, started: DateTime<Utc>, seconds: i64) {
    work(&self.app, self.org, location, browser, started, seconds).await;
  }

  /// Tries a check of `kind` from `location` without saving it.
  async fn test(&self, kind: &str, location: Uuid) -> common::Response {
    let config = if kind == "browser" {
      json!({ "script": "await page.goto('https://example.com');" })
    } else {
      json!({ "url": "https://example.com" })
    };
    self
      .app
      .post(
        &format!("/api/v1/orgs/{}/projects/web/checks/test", self.slug),
        &self.cookie,
        json!({ "kind": kind, "config": config, "locationId": location }),
      )
      .await
  }

  async fn reports(&self) -> Vec<(Uuid, DateTime<Utc>, i64, String, i32)> {
    sqlx::query_as("SELECT org_id, hour, seconds, status, attempts FROM billing_usage_reports ORDER BY org_id, hour")
      .fetch_all(&self.app.state.db)
      .await
      .unwrap()
  }

  /// Counts jobs into the hourly rollup and closes `hours`, as the meter
  /// does once each is over.
  async fn close(&self, hours: &[DateTime<Utc>]) {
    for hour in hours {
      sqlx::query("INSERT INTO usage_hours (hour) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(hour)
        .execute(&self.app.state.db)
        .await
        .unwrap();
    }
    meter(&self.app.state).await.unwrap();
  }

  async fn limit(&self, minor: Value) -> common::Response {
    self
      .app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{}/billing/spend-limit", self.slug),
        Some(&self.cookie),
        Some(json!({ "limitMinor": minor })),
      )
      .await
  }

  /// Assigns the organization a plan, as the server's staff do.
  async fn assign(&self, plan: &str) -> common::Response {
    self
      .app
      .request(
        Method::PUT,
        &format!("/api/v1/admin/organizations/{}/plan", self.org),
        Some(&self.cookie),
        Some(json!({ "plan": plan })),
      )
      .await
  }

  /// Closes `hour` as if it were the next to end.
  async fn close_again(&self, hour: DateTime<Utc>) {
    sqlx::query("INSERT INTO usage_hours (hour) VALUES ($1) ON CONFLICT (hour) DO UPDATE SET closed_at = NULL")
      .bind(hour)
      .execute(&self.app.state.db)
      .await
      .unwrap();
    meter(&self.app.state).await.unwrap();
  }

  /// Makes every waiting report and cancellation due now.
  async fn retry(&self) {
    for statement in [
      "UPDATE billing_usage_reports SET next_attempt_at = now() WHERE status = 'pending'",
      "UPDATE billing_cancellations SET next_attempt_at = now() WHERE status = 'pending'",
    ] {
      sqlx::query(statement).execute(&self.app.state.db).await.unwrap();
    }
  }

  async fn billing_mails(&self) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM mail_outbox WHERE kind = 'billing' AND recipient = 'salama@example.com'")
      .fetch_one(&self.app.state.db)
      .await
      .unwrap()
  }

  async fn audited(&self) -> Vec<String> {
    sqlx::query_scalar("SELECT action FROM audit_log WHERE org_id = $1 AND action LIKE 'billing.%' ORDER BY id")
      .bind(self.org)
      .fetch_all(&self.app.state.db)
      .await
      .unwrap()
  }
}

async fn work(app: &TestApp, org: Uuid, location: Uuid, browser: Option<&str>, started: DateTime<Utc>, seconds: i64) {
  let job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, status, resource, browser,
                       scheduled_at, leased_at)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial',
             'manual', '{}', 'leased', $3, $4, $5, $5)
     RETURNING id",
  )
  .bind(org)
  .bind(location)
  .bind(if browser.is_some() { "browser" } else { "cpu" })
  .bind(browser)
  .bind(started)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  sqlx::query("UPDATE jobs SET status = 'done' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  sqlx::query("UPDATE jobs SET finished_at = $2 WHERE id = $1")
    .bind(job)
    .bind(started + Duration::seconds(seconds))
    .execute(&app.state.db)
    .await
    .unwrap();
}

async fn drain(app: &TestApp) {
  while deliver_next(&app.state).await.unwrap() {}
}

/// One turn of the agent that costs four dollars at the model's list
/// prices, on the key the organization's credit gives; or why it may not.
async fn agent_turn(app: &TestApp, org: Uuid) -> Result<i64, String> {
  use ferricheck_server::ai::{Caller, Feature, Recorded};
  let key = app
    .state
    .billing
    .agent_credit(&app.state, org)
    .await
    .map_err(|error| error.to_string())?;
  let project = sqlx::query_scalar("SELECT id FROM projects WHERE org_id = $1 LIMIT 1")
    .bind(org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let caller = Caller {
    org,
    project,
    feature: Feature::Agent,
    subject: Uuid::now_v7(),
  };
  let call = Recorded {
    model: "claude-sonnet-5-5",
    tokens: ferricheck_server::ai::messages::Tokens {
      input: 2_000_000,
      ..Default::default()
    },
    stop: Some("tool_use"),
    request_id: None,
    took: std::time::Duration::from_secs(1),
    own: key.own,
    billed: key.billed,
  };
  Ok(app.state.ai.record(&caller, &call).await)
}

/// The agent carries on past a paid plan's credit; what it costs beyond
/// is reported once, on the agent's own meter in cents, counts toward the
/// spend limit, and goes in the final report when the organization is
/// deleted.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_agent_past_its_credit_is_billed_once_on_its_own_meter(pool: PgPool) {
  let world = world(pool).await;
  world
    .subscribe("sub_1", "pro", "active", this_hour() - Duration::days(2))
    .await;
  for _ in 0..4 {
    assert_eq!(agent_turn(&world.app, world.org).await, Ok(4_000_000));
  }
  let summary = world.billing().await;
  assert_eq!(
    summary["agent"],
    json!({ "creditCents": 1_000, "spentMicros": 16_000_000, "billedMicros": 6_000_000, "billed": true }),
    "16 dollars against Pro's 10: the third turn's last 2 and the fourth's 4 are billed"
  );
  assert_eq!(summary["projected"]["agentMinor"], 780, "6 dollars at 1.3 cents a cent");
  assert_eq!(summary["projected"]["totalMinor"], 2_900 + 780);

  // Two hours back: the last hour closes only minutes after it ends.
  sqlx::query("UPDATE ai_calls SET at = at - interval '2 hours' WHERE org_id = $1")
    .bind(world.org)
    .execute(&world.app.state.db)
    .await
    .unwrap();
  let hour = this_hour() - Duration::hours(2);
  world.close(&[hour]).await;
  drain(&world.app).await;
  world.close_again(hour).await;
  drain(&world.app).await;
  let events = world.stripe.lock().unwrap().events.clone();
  let agent: Vec<_> = events
    .iter()
    .filter(|event| event["event_name"] == "agent_cents")
    .collect();
  assert_eq!(
    agent.len(),
    1,
    "one event for the hour, however often it closes: {events:?}"
  );
  assert_eq!(agent[0]["payload[value]"], "600.0000", "6 dollars in cents");
  assert_eq!(agent[0]["payload[stripe_customer_id]"], format!("cus_{}", world.org));
  assert_eq!(
    agent[0]["identifier"],
    format!("ferricheck-agent-{}-{}", world.org.simple(), hour.timestamp())
  );
  assert!(
    events.iter().all(|event| event["event_name"] != "browser_minutes"),
    "no browser time was used"
  );

  // The agent's 7.80 counts against the spend limit beside browser time.
  assert_eq!(world.limit(json!(780)).await.status, StatusCode::OK);
  let stopped = agent_turn(&world.app, world.org).await.unwrap_err();
  assert!(stopped.contains("spend limit"), "{stopped}");
  assert_eq!(world.limit(Value::Null).await.status, StatusCode::OK);
  assert_eq!(agent_turn(&world.app, world.org).await, Ok(4_000_000));

  let deleted = world
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}", world.slug),
      Some(&world.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  let last: Vec<(DateTime<Utc>, i64, String)> =
    sqlx::query_as("SELECT hour, micros, status FROM billing_usage_reports WHERE meter = 'agent' ORDER BY hour")
      .fetch_all(&world.app.state.db)
      .await
      .unwrap();
  assert_eq!(
    last,
    [
      (hour, 6_000_000, "sent".to_owned()),
      (this_hour(), 4_000_000, "pending".to_owned())
    ],
    "the turn after the last close goes in the final report"
  );
}

/// A trial's agent stops at the plan's credit, and nothing of it is billed.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_trial_s_agent_stops_at_its_credit(pool: PgPool) {
  let world = world(pool).await;
  world
    .subscribe("sub_1", "pro", "trialing", this_hour() - Duration::days(2))
    .await;
  for _ in 0..3 {
    assert_eq!(agent_turn(&world.app, world.org).await, Ok(4_000_000));
  }
  let stopped = agent_turn(&world.app, world.org).await.unwrap_err();
  assert!(stopped.contains("used its agent credit"), "{stopped}");
  let summary = world.billing().await;
  assert_eq!(summary["agent"]["billedMicros"], 0);
  assert_eq!(summary["agent"]["billed"], false);
  let billed: i64 = sqlx::query_scalar("SELECT coalesce(sum(overage_micros), 0)::bigint FROM ai_calls")
    .fetch_one(&world.app.state.db)
    .await
    .unwrap();
  assert_eq!(billed, 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_catalogue_reads_its_prices_from_stripe(pool: PgPool) {
  let world = world(pool.clone()).await;
  let request = http::Request::get("/api/v1/public/plans")
    .body(axum::body::Body::empty())
    .unwrap();
  let response = tower::ServiceExt::oneshot(world.app.router.clone(), request)
    .await
    .unwrap();
  assert_eq!(response.status(), StatusCode::OK, "no credentials needed");
  assert_eq!(response.headers()["cache-control"], "public, max-age=300");
  let plans = world.app.get("/api/v1/public/plans", &world.cookie).await.body;
  assert_eq!(plans["billing"], true);
  assert_eq!(plans["trialDays"], 14);
  let ids: Vec<&str> = plans["plans"]
    .as_array()
    .unwrap()
    .iter()
    .map(|plan| plan["id"].as_str().unwrap())
    .collect();
  assert_eq!(ids, ["free", "pro", "team", "enterprise"]);
  let [free, pro, team, enterprise] = plans["plans"].as_array().unwrap().as_slice() else {
    panic!("four plans")
  };
  assert_eq!((&free["browserMinutes"], &free["price"]), (&json!(60), &Value::Null));
  assert_eq!(free["limits"]["maxSessions"], 2);
  assert_eq!(
    pro["price"],
    json!({ "currency": "usd", "baseMinor": 2900, "interval": "month", "includedMinutes": 2000,
            "overagePerMinute": "0.25", "agentPerCent": "1.3" })
  );
  assert_eq!(
    (&pro["browserMinutes"], &pro["purchasable"]),
    (&json!(2000), &json!(true))
  );
  assert_eq!(pro["limits"]["maxChecks"], 100);
  assert_eq!(pro["limits"]["aiMonthlyCalls"], 500);
  assert_eq!(pro["limits"]["agentMonthlyCents"], 1_000);
  assert!(
    pro["limits"].get("aiMonthlyCents").is_none(),
    "the explanations' cost guard is never shown"
  );
  assert_eq!(team["price"]["overagePerMinute"], "0.2");
  assert_eq!(team["limits"]["maxSessions"], 30);
  assert_eq!(
    (
      &enterprise["assigned"],
      &enterprise["purchasable"],
      &enterprise["price"]
    ),
    (&json!(true), &json!(false), &Value::Null)
  );

  // A server that takes no payments has plans and limits, and no prices
  // or allowance.
  let plain = TestApp::new(pool);
  let plans = plain.get("/api/v1/public/plans", &world.cookie).await.body;
  assert_eq!(plans["billing"], false);
  for plan in plans["plans"].as_array().unwrap() {
    assert_eq!(
      (&plan["price"], &plan["browserMinutes"], &plan["purchasable"]),
      (&Value::Null, &Value::Null, &json!(false)),
      "{plan}"
    );
  }
  let checkout = plain
    .post(
      &format!("/api/v1/orgs/{}/billing/checkout", world.slug),
      &world.cookie,
      json!({ "plan": "pro" }),
    )
    .await;
  assert_eq!(checkout.status, StatusCode::NOT_IMPLEMENTED, "{}", checkout.body);
  assert_eq!(checkout.body["error"]["code"], "not_configured");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checkout_buys_either_plan_with_one_trial(pool: PgPool) {
  let world = world(pool).await;
  let refused = world.act("checkout", json!({ "plan": "enterprise" })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "plan");

  for plan in ["pro", "team"] {
    let checkout = world.act("checkout", json!({ "plan": plan })).await;
    assert_eq!(checkout.status, StatusCode::OK, "{}", checkout.body);
    assert_eq!(checkout.body["url"], "https://checkout.stripe.example/cs_test");
    let (_, form) = world.stripe.lock().unwrap().forms.pop().unwrap();
    assert_eq!(form["mode"], "subscription");
    assert_eq!(form["line_items[0][price]"], format!("price_{plan}"));
    assert_eq!(form["line_items[0][quantity]"], "1");
    assert_eq!(form["line_items[1][price]"], format!("price_{plan}_usage"));
    assert!(
      !form.contains_key("line_items[1][quantity]"),
      "a metered price takes no quantity"
    );
    assert_eq!(
      form["line_items[2][price]"], "price_agent",
      "the agent's usage past its credit"
    );
    assert_eq!(form["subscription_data[trial_period_days]"], "14");
    assert_eq!(form["subscription_data[metadata][org_id]"], world.org.to_string());
    assert_eq!(form["customer_email"], "salama@example.com");
    assert!(
      !form.contains_key("payment_method_collection"),
      "a card is collected before the trial"
    );
  }
  assert_eq!(
    world.billing().await["plan"],
    "free",
    "starting a checkout changes nothing"
  );

  world.subscribe("sub_1", "pro", "trialing", this_hour()).await;
  let summary = world.billing().await;
  assert_eq!(
    (&summary["plan"], &summary["source"], &summary["status"]),
    (&json!("pro"), &json!("subscription"), &json!("trialing"))
  );
  assert!(summary["trialEnd"].is_string(), "{summary}");
  assert_eq!(summary["usage"]["includedSeconds"], 2000 * 60);
  assert_eq!(summary["projected"]["baseMinor"], 2900);
  let usage = world
    .app
    .get(&format!("/api/v1/orgs/{}/usage", world.slug), &world.cookie)
    .await;
  assert_eq!(usage.body["limits"]["maxChecks"], 100, "the plan's limits apply");

  let again = world.act("checkout", json!({ "plan": "team" })).await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);

  // Once the subscription has ended, the next checkout is for the same
  // customer and has no second trial.
  world.set("sub_1", "status", json!("canceled"));
  assert_eq!(
    world
      .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
      .await,
    StatusCode::NO_CONTENT
  );
  assert_eq!(world.billing().await["plan"], "free");
  let checkout = world.act("checkout", json!({ "plan": "team" })).await;
  assert_eq!(checkout.status, StatusCode::OK, "{}", checkout.body);
  let (_, form) = world.stripe.lock().unwrap().forms.pop().unwrap();
  assert_eq!(form["customer"], format!("cus_{}", world.org));
  assert!(!form.contains_key("subscription_data[trial_period_days]"));
  assert!(!form.contains_key("customer_email"));
  assert_eq!(
    world.audited().await,
    [
      "billing.checkout_started",
      "billing.checkout_started",
      "billing.changed",
      "billing.changed",
      "billing.checkout_started"
    ]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_webhook_is_trusted_for_its_signature_and_stripes_own_word(pool: PgPool) {
  let world = world(pool).await;
  let held = subscription("sub_1", world.org, "team", "active", this_hour());
  world
    .stripe
    .lock()
    .unwrap()
    .subscriptions
    .insert("sub_1".to_owned(), held);
  let unsigned = http::Request::post("/api/v1/billing/webhook")
    .header("stripe-signature", "t=1,v1=00")
    .header("content-type", "application/json")
    .body(axum::body::Body::from(
      json!({ "type": "customer.subscription.updated", "data": { "object": { "id": "sub_1" } } }).to_string(),
    ))
    .unwrap();
  let response = tower::ServiceExt::oneshot(world.app.router.clone(), unsigned)
    .await
    .unwrap();
  assert_eq!(response.status(), StatusCode::BAD_REQUEST);
  assert_eq!(world.billing().await["plan"], "free");

  // The event claims Enterprise and another status; what Stripe holds decides.
  let forged = json!({ "id": "sub_1", "status": "canceled", "plan": "enterprise",
    "items": { "data": [{ "id": "si_x", "price": { "id": "price_enterprise" } }] } });
  assert_eq!(
    world.event("customer.subscription.updated", forged).await,
    StatusCode::NO_CONTENT
  );
  let summary = world.billing().await;
  assert_eq!(
    (&summary["plan"], &summary["status"]),
    (&json!("team"), &json!("active"))
  );

  // A subscription Stripe does not have changes nothing.
  assert_eq!(
    world
      .event("customer.subscription.updated", json!({ "id": "sub_unknown" }))
      .await,
    StatusCode::NO_CONTENT
  );
  assert_eq!(
    world.event("customer.created", json!({ "id": "cus_1" })).await,
    StatusCode::NO_CONTENT
  );
  assert_eq!(world.billing().await["plan"], "team");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_plan_changes_cancels_and_resumes_through_stripe(pool: PgPool) {
  let world = world(pool).await;
  let none = world.act("plan", json!({ "plan": "team" })).await;
  assert_eq!(none.status, StatusCode::CONFLICT, "nothing to change: {}", none.body);
  world.subscribe("sub_1", "pro", "active", this_hour()).await;

  let same = world.act("plan", json!({ "plan": "pro" })).await;
  assert_eq!(same.status, StatusCode::CONFLICT, "{}", same.body);
  let changed = world.act("plan", json!({ "plan": "team" })).await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["plan"], "team");
  assert_eq!(changed.body["usage"]["includedSeconds"], 10_000 * 60);
  assert_eq!(changed.body["projected"]["baseMinor"], 9900);
  let (path, form) = world.stripe.lock().unwrap().forms.pop().unwrap();
  assert_eq!(path, "subscriptions/sub_1");
  assert_eq!(form["items[0][id]"], "si_sub_1_base");
  assert_eq!(form["items[0][price]"], "price_team");
  assert_eq!(form["items[1][id]"], "si_sub_1_usage");
  assert_eq!(form["items[1][price]"], "price_team_usage");
  assert_eq!(form["proration_behavior"], "create_prorations");
  assert!(
    !form.contains_key("items[2][price]"),
    "it carries the agent's price already"
  );

  // A subscription from before the agent's price takes it on with its next
  // change of plan.
  world.stripe.lock().unwrap().subscriptions.get_mut("sub_1").unwrap()["items"]["data"]
    .as_array_mut()
    .unwrap()
    .retain(|item| item["price"]["id"] != "price_agent");
  let down = world.act("plan", json!({ "plan": "pro" })).await;
  assert_eq!(down.body["plan"], "pro", "{}", down.body);
  assert_eq!(down.body["agent"]["billed"], true, "{}", down.body);
  let (_, form) = world.stripe.lock().unwrap().forms.pop().unwrap();
  assert_eq!(form["items[2][price]"], "price_agent");
  assert!(!form.contains_key("items[2][id]"));

  let cancelled = world.act("cancel", json!({})).await;
  assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
  assert_eq!(cancelled.body["plan"], "pro", "the plan holds until the period ends");
  assert_eq!(cancelled.body["cancelAt"], cancelled.body["periodEnd"]);
  let resumed = world.act("resume", json!({})).await;
  assert_eq!(resumed.body["cancelAt"], Value::Null, "{}", resumed.body);
  world.act("cancel", json!({})).await;

  // The period ends: Stripe deletes the subscription.
  world.set("sub_1", "status", json!("canceled"));
  world
    .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
    .await;
  let summary = world.billing().await;
  assert_eq!(
    (
      &summary["plan"],
      &summary["source"],
      &summary["status"],
      &summary["cancelAt"]
    ),
    (&json!("free"), &json!("default"), &Value::Null, &Value::Null)
  );
  assert_eq!(summary["usage"]["includedSeconds"], 3600, "the Free allowance");

  // A later subscription is not undone by a late event about the old one.
  world.subscribe("sub_2", "team", "active", this_hour()).await;
  world
    .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
    .await;
  assert_eq!(world.billing().await["plan"], "team");

  let portal = world.act("portal", json!({})).await;
  assert_eq!(
    portal.body["url"], "https://billing.stripe.example/session",
    "{}",
    portal.body
  );
  let audited = world.audited().await;
  for action in [
    "billing.plan_changed",
    "billing.cancel_scheduled",
    "billing.resumed",
    "billing.changed",
    "billing.portal_opened",
  ] {
    assert!(audited.iter().any(|seen| seen == action), "{action} in {audited:?}");
  }

  // A member who is not an owner reads the summary and changes nothing.
  let invited = world
    .app
    .post(
      &format!("/api/v1/orgs/{}/api-keys", world.slug),
      &world.cookie,
      json!({ "name": "reader", "role": "viewer" }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  let key = invited.body["token"].as_str().unwrap().to_owned();
  let read = world
    .app
    .get(&format!("/api/v1/orgs/{}/billing", world.slug), &key)
    .await;
  assert_eq!(read.status, StatusCode::OK, "{}", read.body);
  let refused = world
    .app
    .post(&format!("/api/v1/orgs/{}/billing/cancel", world.slug), &key, json!({}))
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failed_payment_keeps_the_plan_until_stripe_gives_up(pool: PgPool) {
  let world = world(pool).await;
  world
    .subscribe("sub_1", "team", "active", this_hour() - Duration::days(31))
    .await;
  world.set("sub_1", "status", json!("past_due"));
  let invoice = json!({ "id": "in_1", "parent": { "subscription_details": { "subscription": "sub_1" } } });
  assert_eq!(
    world.event("invoice.payment_failed", invoice.clone()).await,
    StatusCode::NO_CONTENT
  );
  let summary = world.billing().await;
  assert_eq!(
    (&summary["plan"], &summary["status"]),
    (&json!("team"), &json!("past_due"))
  );
  assert!(summary["pastDueSince"].is_string(), "{summary}");
  assert_eq!(world.billing_mails().await, 1, "the owner is told");
  world.event("invoice.payment_failed", invoice.clone()).await;
  assert_eq!(world.billing_mails().await, 1, "once");

  // The retry succeeds.
  world.set("sub_1", "status", json!("active"));
  world.event("invoice.paid", invoice.clone()).await;
  let summary = world.billing().await;
  assert_eq!(
    (&summary["status"], &summary["pastDueSince"]),
    (&json!("active"), &Value::Null)
  );

  // Another month fails for good: Stripe marks the subscription unpaid.
  world.set("sub_1", "status", json!("unpaid"));
  world
    .event("customer.subscription.updated", json!({ "id": "sub_1" }))
    .await;
  let summary = world.billing().await;
  assert_eq!(
    (&summary["plan"], &summary["source"]),
    (&json!("free"), &json!("default"))
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn only_browser_time_on_public_pools_inside_a_subscription_is_reported(pool: PgPool) {
  let world = world(pool).await;
  let before = this_hour() - Duration::hours(6);
  let since = this_hour() - Duration::hours(4);
  world.subscribe("sub_1", "pro", "active", since).await;

  world.work(world.public, Some("chromium"), before, 600).await;
  world
    .work(world.public, Some("chromium"), since + Duration::minutes(10), 300)
    .await;
  world.work(world.private, Some("chromium"), since, 400).await;
  world.work(world.public, None, since, 200).await;

  // Another organization on the Free plan, and one an operator assigned a
  // plan though it has a Stripe customer.
  let (_, free_slug) = world.app.signup("salama+free@example.com", "Globex").await;
  let (assigned_cookie, assigned_slug) = world.app.signup("salama+assigned@example.com", "Initech").await;
  for slug in [&free_slug, &assigned_slug] {
    let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
      .bind(slug)
      .fetch_one(&world.app.state.db)
      .await
      .unwrap();
    work(&world.app, org, world.public, Some("chromium"), since, 500).await;
  }
  sqlx::query(
    "INSERT INTO organization_billing (org_id, assigned_plan, stripe_customer_id, billing_usage_from)
     SELECT id, 'enterprise', 'cus_initech', $2 FROM organizations WHERE slug = $1
     ON CONFLICT (org_id) DO UPDATE SET
       assigned_plan = EXCLUDED.assigned_plan,
       stripe_customer_id = EXCLUDED.stripe_customer_id,
       billing_usage_from = EXCLUDED.billing_usage_from",
  )
  .bind(&assigned_slug)
  .bind(before)
  .execute(&world.app.state.db)
  .await
  .unwrap();

  world.close(&[before, since]).await;
  assert_eq!(
    world.reports().await,
    [(world.org, since, 300, "pending".to_owned(), 0)],
    "one hour of one organization"
  );
  let summary = world.billing().await;
  assert_eq!(summary["usage"]["browserSeconds"], 300);

  drain(&world.app).await;
  {
    let stripe = world.stripe.lock().unwrap();
    assert_eq!(stripe.events.len(), 1);
    let event = &stripe.events[0];
    assert_eq!(event["event_name"], "browser_minutes");
    assert_eq!(event["payload[stripe_customer_id]"], format!("cus_{}", world.org));
    assert_eq!(event["payload[value]"], "5.0000");
    assert_eq!(event["timestamp"], (since.timestamp() + 3599).to_string());
    assert_eq!(
      event["identifier"],
      format!("ferricheck-{}-{}", world.org.simple(), since.timestamp())
    );
    assert_eq!(stripe.unversioned, 0, "every call pins the API version");
  }
  assert_eq!(world.reports().await[0].3, "sent");
  assert_eq!(world.billing().await["usage"]["browserSeconds"], 300, "reported or not");

  let assigned = world
    .app
    .get(&format!("/api/v1/orgs/{assigned_slug}/billing"), &assigned_cookie)
    .await;
  assert_eq!(
    (&assigned.body["source"], &assigned.body["usage"]["includedSeconds"]),
    (&json!("operator"), &Value::Null),
    "{}",
    assigned.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_hour_is_reported_once_by_two_reporters_through_failures(pool: PgPool) {
  let world = world(pool).await;
  let first = this_hour() - Duration::hours(9);
  world
    .subscribe("sub_1", "team", "active", first - Duration::days(2))
    .await;
  let hours: Vec<DateTime<Utc>> = (0..6).map(|n| first + Duration::hours(n)).collect();
  for hour in &hours {
    world
      .work(world.public, Some("chromium"), *hour + Duration::minutes(5), 120)
      .await;
  }
  world.close(&hours).await;
  assert_eq!(world.reports().await.len(), 6);

  // One send fails outright, and one lands while its answer is lost.
  world.stripe.lock().unwrap().script.extend([
    Scripted::Status(503, json!({ "error": { "message": "Service unavailable" } })),
    Scripted::Lost,
  ]);
  tokio::join!(drain(&world.app), drain(&world.app));
  let reports = world.reports().await;
  let waiting: Vec<_> = reports.iter().filter(|report| report.3 == "pending").collect();
  assert_eq!(waiting.len(), 2, "{reports:?}");
  assert!(
    waiting.iter().all(|report| report.4 == 1),
    "each tried once: {reports:?}"
  );
  assert_eq!(
    world.stripe.lock().unwrap().overlaps,
    0,
    "never two calls for one customer at once"
  );

  // Their retries: one is sent again and taken. The lost one is found in
  // Stripe's summary of its hour and is not sent a second time.
  world.retry().await;
  tokio::join!(drain(&world.app), drain(&world.app));
  let reports = world.reports().await;
  assert!(reports.iter().all(|report| report.3 == "sent"), "{reports:?}");
  {
    let stripe = world.stripe.lock().unwrap();
    let mut identifiers: Vec<&String> = stripe.events.iter().map(|event| &event["identifier"]).collect();
    assert_eq!(identifiers.len(), 6, "every hour once");
    identifiers.sort();
    identifiers.dedup();
    assert_eq!(identifiers.len(), 6);
    assert!(stripe.events.iter().all(|event| event["payload[value]"] == "2.0000"));
    assert_eq!(stripe.overlaps, 0);
  }

  // Time a long job adds to hours already closed goes out with the next
  // hour, once.
  let late = first + Duration::hours(6);
  world
    .work(world.public, Some("chromium"), first + Duration::minutes(30), 6 * 3600)
    .await;
  world.close_again(late).await;
  let reports = world.reports().await;
  assert_eq!(reports.len(), 7);
  assert_eq!((reports[6].1, reports[6].2), (late, 6 * 3600), "{reports:?}");
  world.close_again(late + Duration::hours(1)).await;
  assert_eq!(world.reports().await.len(), 7, "nothing is handed over twice");
  assert_eq!(world.billing().await["usage"]["browserSeconds"], 6 * 120 + 6 * 3600);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_reporters_slow_down_when_stripe_limits_them(pool: PgPool) {
  let world = world(pool).await;
  let hour = this_hour() - Duration::hours(3);
  world
    .subscribe("sub_1", "pro", "active", hour - Duration::days(1))
    .await;
  world.work(world.public, Some("chromium"), hour, 60).await;
  world.close(&[hour]).await;
  let pace = |world: &World| {
    let db = world.app.state.db.clone();
    async move {
      sqlx::query_as::<_, (i32, f64, Option<String>)>(
        "SELECT interval_ms, extract(epoch FROM next_send_at - now())::float8, limited_reason FROM billing_pacing",
      )
      .fetch_one(&db)
      .await
      .unwrap()
    }
  };
  let (interval, _, limited) = pace(&world).await;
  assert_eq!((interval, limited), (100, None));

  world.stripe.lock().unwrap().script.push_back(Scripted::Limited {
    reason: "endpoint-rate",
    retry_after: 2,
  });
  assert!(deliver_next(&world.app.state).await.unwrap());
  let (interval, wait, limited) = pace(&world).await;
  assert_eq!(interval, 200, "half as fast");
  assert_eq!(limited.as_deref(), Some("endpoint-rate"));
  assert!(wait > 1.0, "not before Stripe said: {wait}");
  let reports = world.reports().await;
  assert_eq!(
    (reports[0].3.as_str(), reports[0].4),
    ("pending", 0),
    "being limited is not a failed attempt"
  );

  let asked = std::time::Instant::now();
  assert!(deliver_next(&world.app.state).await.unwrap());
  assert!(
    asked.elapsed() >= std::time::Duration::from_millis(1500),
    "every reporter waits its turn: {:?}",
    asked.elapsed()
  );
  assert_eq!(world.reports().await[0].3, "sent");
  assert_eq!(world.stripe.lock().unwrap().events.len(), 1);
  let (interval, _, _) = pace(&world).await;
  assert!(interval < 200, "and recovers as sends go through: {interval}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_report_stripe_refuses_stays_for_the_operator(pool: PgPool) {
  let world = world(pool).await;
  let hour = this_hour() - Duration::hours(3);
  world
    .subscribe("sub_1", "pro", "active", hour - Duration::days(1))
    .await;
  world.work(world.public, Some("chromium"), hour, 60).await;
  world.close(&[hour]).await;
  world.stripe.lock().unwrap().script.push_back(Scripted::Status(
    400,
    json!({ "error": { "code": "resource_missing", "message": "No such customer" } }),
  ));
  drain(&world.app).await;
  let reports = world.reports().await;
  assert_eq!(reports[0].3, "rejected", "{reports:?}");
  assert_eq!(world.stripe.lock().unwrap().events.len(), 0);

  let measured = ferricheck_server::engine::platform::measure(&world.app.state)
    .await
    .unwrap();
  assert_eq!(measured.usage_reports.rejected, 1);
  let (bad, _) = ferricheck_server::engine::platform::judge(
    ferricheck_server::engine::platform::Condition::UsageReportsStuck,
    &measured,
    &Value::Null,
    Utc::now(),
  );
  let bad = bad.expect("the platform alerts");
  assert_eq!(bad.severity, "critical");
  assert!(bad.title.contains("No such customer"), "{}", bad.title);
  let metrics = ferricheck_server::engine::platform::render(&world.app.state)
    .await
    .unwrap();
  assert!(
    metrics.contains("ferricheck_billing_reports{state=\"rejected\"} 1"),
    "{metrics}"
  );

  let retried = world
    .app
    .post("/api/v1/admin/billing/reports/retry", &world.cookie, json!({}))
    .await;
  assert_eq!(retried.status, StatusCode::OK, "{}", retried.body);
  assert_eq!(retried.body["reports"], 1);
  drain(&world.app).await;
  assert_eq!(world.reports().await[0].3, "sent");
  let measured = ferricheck_server::engine::platform::measure(&world.app.state)
    .await
    .unwrap();
  let (bad, _) = ferricheck_server::engine::platform::judge(
    ferricheck_server::engine::platform::Condition::UsageReportsStuck,
    &measured,
    &Value::Null,
    Utc::now(),
  );
  assert_eq!(bad, None);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_free_allowance_refuses_browser_work_until_the_next_month(pool: PgPool) {
  let world = world(pool).await;
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);

  // 48 of the 60 minutes: the owner hears at 80%.
  let now = Utc::now();
  for _ in 0..29 {
    world
      .work(world.public, Some("chromium"), now - Duration::seconds(100), 100)
      .await;
  }
  meter(&world.app.state).await.unwrap();
  let summary = world.billing().await;
  assert_eq!(summary["usage"]["browserSeconds"], 2900);
  assert_eq!(summary["blocked"], Value::Null);
  assert_eq!(world.billing_mails().await, 1);

  for _ in 0..8 {
    world
      .work(world.public, Some("chromium"), now - Duration::seconds(100), 100)
      .await;
  }
  meter(&world.app.state).await.unwrap();
  meter(&world.app.state).await.unwrap();
  let summary = world.billing().await;
  assert_eq!(summary["blocked"]["reason"], "allowance", "{summary}");
  assert_eq!(summary["blocked"]["until"], summary["periodEnd"]);
  assert_eq!(world.billing_mails().await, 2, "told once that work is refused");

  let refused = world.test("browser", world.public).await;
  assert_eq!(refused.status, StatusCode::PAYMENT_REQUIRED, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "browser_allowance_reached");
  let message = refused.body["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("Upgrade") && message.contains("private location"),
    "says how to continue: {message}"
  );
  assert_eq!(
    world.test("http", world.public).await.status,
    StatusCode::ACCEPTED,
    "checks without a browser keep running"
  );
  assert_eq!(
    world.test("browser", world.private).await.status,
    StatusCode::ACCEPTED,
    "and browsers on the organization's own runners"
  );
  let session = world
    .app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/sessions", world.slug),
      &world.cookie,
      json!({ "locationId": world.public, "kind": "mcp" }),
    )
    .await;
  assert_eq!(session.status, StatusCode::PAYMENT_REQUIRED, "{}", session.body);

  // The scheduler skips the browser check's turn and runs the other.
  let checks = format!("/api/v1/orgs/{}/projects/web/checks", world.slug);
  for (name, kind, config) in [
    (
      "Journey",
      "browser",
      json!({ "script": "await page.goto('https://example.com');" }),
    ),
    ("Home", "http", json!({ "url": "https://example.com" })),
  ] {
    let created = world
      .app
      .post(
        &checks,
        &world.cookie,
        json!({ "name": name, "kind": kind, "intervalSeconds": 900, "config": config,
                "locations": [world.public] }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }
  sqlx::query("UPDATE schedules SET next_run_at = now()")
    .execute(&world.app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::scheduler::schedule_due(&world.app.state)
    .await
    .unwrap();
  let scheduled: Vec<String> = sqlx::query_scalar(
    "SELECT c.kind FROM jobs j JOIN checks c ON c.id = j.check_id WHERE j.trigger = 'schedule' ORDER BY c.kind",
  )
  .fetch_all(&world.app.state.db)
  .await
  .unwrap();
  assert_eq!(scheduled, ["http"]);

  // Upgrading lifts it at once.
  world
    .subscribe("sub_1", "pro", "active", this_hour() + Duration::hours(1))
    .await;
  assert_eq!(world.billing().await["blocked"], Value::Null);
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);
  world.set("sub_1", "status", json!("canceled"));
  world
    .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
    .await;
  sqlx::query("UPDATE organization_billing SET billing_usage_until = NULL WHERE org_id = $1")
    .bind(world.org)
    .execute(&world.app.state.db)
    .await
    .unwrap();
  ferricheck_server::cloud::billing::meter::recompute(&world.app.state, world.org)
    .await
    .unwrap();
  assert_eq!(world.billing().await["blocked"]["reason"], "allowance");

  // A month on: the refusal has run out and last month's time is not
  // this month's.
  sqlx::query("UPDATE usage_hourly SET hour = hour - interval '1 month' WHERE org_id = $1")
    .bind(world.org)
    .execute(&world.app.state.db)
    .await
    .unwrap();
  sqlx::query(
    "UPDATE organization_billing SET browser_blocked_until = browser_blocked_until - interval '1 month' WHERE org_id = $1",
  )
  .bind(world.org)
  .execute(&world.app.state.db)
  .await
  .unwrap();
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);
  world
    .work(world.public, Some("chromium"), now - Duration::seconds(100), 100)
    .await;
  meter(&world.app.state).await.unwrap();
  let summary = world.billing().await;
  assert_eq!(
    (&summary["blocked"], &summary["usage"]["browserSeconds"]),
    (&Value::Null, &json!(100))
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_trial_stops_at_its_minutes_and_none_of_its_usage_is_ever_billed(pool: PgPool) {
  let world = world(pool).await;
  world
    .subscribe("sub_1", "pro", "trialing", this_hour() - Duration::days(10))
    .await;

  // 2,000 minutes on a plan that includes 2,000: most in hours since
  // closed, the rest in hours still open when the trial ends.
  let earlier = this_hour() - Duration::hours(12);
  for _ in 0..4 {
    world.work(world.public, Some("chromium"), earlier, 27_000).await;
  }
  let spanned: Vec<DateTime<Utc>> = (0..8).map(|n| earlier + Duration::hours(n)).collect();
  world.close(&spanned).await;
  for _ in 0..4 {
    world
      .work(
        world.public,
        Some("chromium"),
        Utc::now() - Duration::seconds(3_000),
        3_000,
      )
      .await;
  }
  meter(&world.app.state).await.unwrap();
  let summary = world.billing().await;
  assert_eq!(summary["usage"]["browserSeconds"], 120_000);
  assert_eq!(summary["blocked"]["reason"], "trial_allowance", "{summary}");
  assert_eq!(summary["projected"]["overageMinor"], 0);
  assert_eq!(world.reports().await, [], "a trial's hours are not handed to billing");
  let refused = world.test("browser", world.public).await;
  assert_eq!(refused.status, StatusCode::PAYMENT_REQUIRED, "{}", refused.body);

  // The trial ends early. Browsers run again, and what was used before,
  // in closed hours and open ones alike, stays out of the paid period.
  let ended = world.act("end-trial", json!({})).await;
  assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
  assert_eq!(
    (&ended.body["status"], &ended.body["blocked"]),
    (&json!("active"), &Value::Null)
  );
  assert_eq!(ended.body["usage"]["browserSeconds"], 0, "{}", ended.body);
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);

  // The hours that were open close after the trial's end: still nothing
  // to report, and nothing was sent.
  world.close_again(this_hour() - Duration::hours(1)).await;
  world.close_again(this_hour()).await;
  drain(&world.app).await;
  assert_eq!(world.reports().await, []);
  assert_eq!(world.stripe.lock().unwrap().events.len(), 0);
  let summary = world.billing().await;
  assert_eq!(
    (
      &summary["usage"]["browserSeconds"],
      &summary["projected"]["overageMinor"]
    ),
    (&json!(0), &json!(0)),
    "{summary}"
  );
  assert!(
    world
      .audited()
      .await
      .iter()
      .any(|action| action == "billing.trial_ended")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_spend_limit_stops_usage_beyond_the_included_minutes(pool: PgPool) {
  let world = world(pool).await;
  let free = world.limit(json!(100)).await;
  assert_eq!(free.status, StatusCode::OK, "{}", free.body);
  world
    .subscribe("sub_1", "pro", "active", this_hour() - Duration::days(10))
    .await;

  // 2,100 minutes on a plan that includes 2,000: 100 over at 0.25 cents,
  // under the limit of a dollar.
  for _ in 0..4 {
    world
      .work(
        world.public,
        Some("chromium"),
        Utc::now() - Duration::seconds(31_500),
        31_500,
      )
      .await;
  }
  meter(&world.app.state).await.unwrap();
  let summary = world.billing().await;
  assert_eq!(summary["blocked"], Value::Null, "{summary}");
  assert_eq!(
    summary["projected"],
    json!({ "currency": "usd", "baseMinor": 2900, "overageMinor": 25, "agentMinor": 0, "totalMinor": 2925 })
  );
  assert_eq!(summary["spendLimitMinor"], 100);

  let lowered = world.limit(json!(15)).await;
  assert_eq!(lowered.body["blocked"]["reason"], "spend_limit", "{}", lowered.body);
  let refused = world.test("browser", world.public).await;
  assert_eq!(refused.status, StatusCode::PAYMENT_REQUIRED, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "spend_limit_reached");
  assert_eq!(world.test("http", world.public).await.status, StatusCode::ACCEPTED);
  assert_eq!(world.test("browser", world.private).await.status, StatusCode::ACCEPTED);

  let raised = world.limit(json!(2000)).await;
  assert_eq!(raised.body["blocked"], Value::Null, "{}", raised.body);
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);
  let zero = world.limit(json!(0)).await;
  assert_eq!(zero.body["blocked"]["reason"], "spend_limit", "{}", zero.body);
  let none = world.limit(Value::Null).await;
  assert_eq!(
    (&none.body["blocked"], &none.body["spendLimitMinor"]),
    (&Value::Null, &Value::Null),
    "{}",
    none.body
  );
  let negative = world.limit(json!(-1)).await;
  assert_eq!(negative.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", negative.body);
  assert!(
    world
      .audited()
      .await
      .iter()
      .any(|action| action == "billing.spend_limit_set")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_lost_answer_is_settled_by_stripes_summary_not_by_what_it_refuses(pool: PgPool) {
  let world = world(pool).await;
  let hour = this_hour() - Duration::hours(3);
  world
    .subscribe("sub_1", "pro", "active", hour - Duration::days(1))
    .await;
  world.work(world.public, Some("chromium"), hour, 90).await;
  world.close(&[hour]).await;

  // The event lands, its answer is lost, and Stripe's summary does not
  // show it for a while.
  {
    let mut stripe = world.stripe.lock().unwrap();
    stripe.script.push_back(Scripted::Lost);
    stripe.summary_lag = 2;
  }
  drain(&world.app).await;
  // Sent again under the same key: Stripe replays the failure it kept.
  world.retry().await;
  drain(&world.app).await;
  // Sent under a new key: Stripe refuses the identifier it holds, in words
  // of its own. That is neither a delivery nor a rejection yet.
  world.retry().await;
  drain(&world.app).await;
  let waiting: (String, i32, String) = sqlx::query_as("SELECT status, attempts, last_error FROM billing_usage_reports")
    .fetch_one(&world.app.state.db)
    .await
    .unwrap();
  assert_eq!((waiting.0.as_str(), waiting.1), ("pending", 3), "{waiting:?}");
  assert!(waiting.2.contains("waiting for Stripe's summary"), "{waiting:?}");

  // The summary has caught up: the hour's minutes are there, so the report
  // is delivered without being sent again.
  world.retry().await;
  drain(&world.app).await;
  assert_eq!(world.reports().await[0].3, "sent");
  let stripe = world.stripe.lock().unwrap();
  assert_eq!(stripe.events.len(), 1, "counted once");
  assert_eq!(stripe.events[0]["payload[value]"], "1.5000");
}

/// A deleted organization whose last report is still waiting holds up the
/// cancellation of no other's subscription behind it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_cancellation_waiting_on_its_report_holds_up_no_other(pool: PgPool) {
  use ferricheck_server::cloud::billing::report::cancel_next;
  let world = world(pool).await;
  world
    .subscribe("sub_1", "team", "active", this_hour() - Duration::days(2))
    .await;
  let (_, other) = world.app.signup("other@example.com", "Other").await;
  let other: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&other)
    .fetch_one(&world.app.state.db)
    .await
    .unwrap();
  for statement in [
    "INSERT INTO billing_usage_reports (org_id, hour, seconds, customer) VALUES ($1, date_trunc('hour', now()), 60, 'cus_x')",
    "INSERT INTO billing_cancellations (subscription, org_id, next_attempt_at) VALUES ('sub_waiting', $1, now() - interval '1 minute')",
  ] {
    sqlx::query(statement)
      .bind(other)
      .execute(&world.app.state.db)
      .await
      .unwrap();
  }
  sqlx::query(
    "INSERT INTO billing_cancellations (subscription, org_id, next_attempt_at) VALUES ('sub_1', $1, now() - interval '30 seconds')",
  )
  .bind(world.org)
  .execute(&world.app.state.db)
  .await
  .unwrap();

  assert!(
    cancel_next(&world.app.state).await.unwrap(),
    "the one not waiting is tried"
  );
  assert_eq!(
    world.stripe.lock().unwrap().cancelled,
    [("sub_1".to_owned(), "invoice_now=true".to_owned())]
  );
  let waiting: String =
    sqlx::query_scalar("SELECT status FROM billing_cancellations WHERE subscription = 'sub_waiting'")
      .fetch_one(&world.app.state.db)
      .await
      .unwrap();
  assert_eq!(waiting, "pending", "still waiting on its report");
}

/// A job that ended moments before the organization was deleted, which the
/// meter has not counted yet, is in the final report all the same.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_job_the_meter_has_not_counted_is_in_the_final_report(pool: PgPool) {
  let world = world(pool).await;
  world
    .subscribe("sub_1", "team", "active", this_hour() - Duration::days(2))
    .await;
  world
    .work(world.public, Some("chromium"), this_hour() - Duration::seconds(90), 60)
    .await;
  let deleted = world
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}", world.slug),
      Some(&world.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  assert_eq!(
    world.reports().await,
    [(world.org, this_hour() - Duration::hours(1), 60, "pending".to_owned(), 0)],
    "the last full hour's report has the job's minute"
  );
  let uncounted: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE org_id = $1 AND metered_at IS NULL")
    .bind(world.org)
    .fetch_one(&world.app.state.db)
    .await
    .unwrap();
  assert_eq!(uncounted, 0, "counted once, so the meter does not count it again");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deleting_an_organization_cancels_its_subscription_once_its_last_hours_are_reported(pool: PgPool) {
  use ferricheck_server::cloud::billing::report::cancel_next;
  let world = world(pool).await;
  world
    .subscribe("sub_1", "team", "active", this_hour() - Duration::days(2))
    .await;
  // Time in an hour long over and in the last full hour, neither closed,
  // and in the hour the organization is deleted in.
  world
    .work(world.public, Some("chromium"), this_hour() - Duration::hours(3), 300)
    .await;
  world
    .work(world.public, Some("chromium"), this_hour() - Duration::minutes(50), 120)
    .await;
  world
    .work(world.public, Some("chromium"), Utc::now() - Duration::seconds(1), 1)
    .await;
  ferricheck_server::engine::metering::accrue_jobs(&world.app.state)
    .await
    .unwrap();

  let deleted = world
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}", world.slug),
      Some(&world.cookie),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  assert_eq!(
    world.reports().await,
    [(
      world.org,
      this_hour() - Duration::hours(1),
      420,
      "pending".to_owned(),
      0
    )],
    "every full hour before the deletion, in one report"
  );
  let held: (Option<String>, Option<String>, String) =
    sqlx::query_as("SELECT billing_plan, stripe_subscription_id, plan FROM organization_billing WHERE org_id = $1")
      .bind(world.org)
      .fetch_one(&world.app.state.db)
      .await
      .unwrap();
  assert_eq!(held, (None, None, "free".to_owned()));
  assert!(
    world
      .audited()
      .await
      .iter()
      .any(|action| action == "billing.cancellation_requested")
  );

  // The subscription is not cancelled while a report waits: the final
  // invoice carries only what Stripe has by then.
  assert!(!cancel_next(&world.app.state).await.unwrap());
  assert_eq!(world.stripe.lock().unwrap().cancelled.len(), 0);
  drain(&world.app).await;
  assert_eq!(world.stripe.lock().unwrap().events[0]["payload[value]"], "7.0000");

  // Stripe fails the cancellation once; it is tried again and done.
  world.stripe.lock().unwrap().cancel_script.push_back(500);
  world.retry().await;
  assert!(cancel_next(&world.app.state).await.unwrap());
  let waiting: (String, i32, Option<String>) =
    sqlx::query_as("SELECT status, attempts, last_error FROM billing_cancellations")
      .fetch_one(&world.app.state.db)
      .await
      .unwrap();
  assert_eq!((waiting.0.as_str(), waiting.1), ("pending", 1), "{waiting:?}");
  assert!(waiting.2.is_some());
  assert!(!cancel_next(&world.app.state).await.unwrap(), "not before its backoff");
  world.retry().await;
  assert!(cancel_next(&world.app.state).await.unwrap());
  assert_eq!(
    world.stripe.lock().unwrap().cancelled,
    [("sub_1".to_owned(), "invoice_now=true".to_owned())]
  );
  assert!(
    world
      .audited()
      .await
      .iter()
      .any(|action| action == "billing.subscription_cancelled")
  );
  assert!(!cancel_next(&world.app.state).await.unwrap(), "once");

  // Stripe's own event about it, and the purge, leave the records of what
  // was reported and cancelled.
  assert_eq!(
    world
      .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
      .await,
    StatusCode::NO_CONTENT
  );
  sqlx::query("UPDATE organizations SET deletion_requested_at = now() - interval '2 hours' WHERE id = $1")
    .bind(world.org)
    .execute(&world.app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::maintenance::purge_deleted_orgs(&world.app.state)
    .await
    .unwrap();
  let left: (i64, i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM organizations WHERE id = $1),
            (SELECT count(*) FROM billing_usage_reports WHERE org_id = $1 AND status = 'sent'),
            (SELECT count(*) FROM billing_cancellations WHERE org_id = $1 AND status = 'done')",
  )
  .bind(world.org)
  .fetch_one(&world.app.state.db)
  .await
  .unwrap();
  assert_eq!(left, (0, 1, 1));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_cancellation_stripe_refuses_alerts_the_operator(pool: PgPool) {
  use ferricheck_server::cloud::billing::report::cancel_next;
  use ferricheck_server::engine::platform::{Condition, judge, measure};
  let world = world(pool).await;
  world.subscribe("sub_1", "pro", "active", this_hour()).await;
  // A second organization whose subscription Stripe no longer has.
  let (cookie, slug) = world.app.signup("salama+gone@example.com", "Globex").await;
  sqlx::query(
    "INSERT INTO organization_billing (org_id, stripe_subscription_id, billing_plan)
     SELECT id, 'sub_gone', 'pro' FROM organizations WHERE slug = $1
     ON CONFLICT (org_id) DO UPDATE SET
       stripe_subscription_id = EXCLUDED.stripe_subscription_id,
       billing_plan = EXCLUDED.billing_plan",
  )
  .bind(&slug)
  .execute(&world.app.state.db)
  .await
  .unwrap();
  for (slug, cookie) in [(&world.slug, &world.cookie), (&slug, &cookie)] {
    let deleted = world
      .app
      .request(Method::DELETE, &format!("/api/v1/orgs/{slug}"), Some(cookie), None)
      .await;
    assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  }
  world.stripe.lock().unwrap().cancel_script.push_back(403);
  while cancel_next(&world.app.state).await.unwrap() {}
  let states: Vec<(String, String)> =
    sqlx::query_as("SELECT subscription, status FROM billing_cancellations ORDER BY subscription")
      .fetch_all(&world.app.state.db)
      .await
      .unwrap();
  assert_eq!(
    states,
    [
      ("sub_1".to_owned(), "rejected".to_owned()),
      ("sub_gone".to_owned(), "done".to_owned())
    ],
    "refused stays for the operator; a subscription already gone is cancelled"
  );
  let measured = measure(&world.app.state).await.unwrap();
  let (bad, _) = judge(Condition::UsageReportsStuck, &measured, &Value::Null, Utc::now());
  let bad = bad.expect("the platform alerts");
  assert_eq!(bad.severity, "critical");
  assert!(bad.title.contains("still being charged"), "{}", bad.title);

  world.app.make_staff(&world.cookie).await;
  let staff = world.app.signup("salama+staff@example.com", "Initech").await.0;
  world.app.make_staff(&staff).await;
  let retried = world
    .app
    .post("/api/v1/admin/billing/reports/retry", &staff, json!({}))
    .await;
  assert_eq!(retried.status, StatusCode::OK, "{}", retried.body);
  assert!(cancel_next(&world.app.state).await.unwrap());
  assert_eq!(world.stripe.lock().unwrap().cancelled.len(), 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn browsers_on_public_pools_wait_for_a_verified_owner(pool: PgPool) {
  let world = world(pool.clone()).await;
  sqlx::query("UPDATE users SET email_verified_at = NULL")
    .execute(&world.app.state.db)
    .await
    .unwrap();
  let refused = world.test("browser", world.public).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("confirmed their email"),
    "{}",
    refused.body
  );
  assert_eq!(world.test("http", world.public).await.status, StatusCode::ACCEPTED);
  assert_eq!(world.test("browser", world.private).await.status, StatusCode::ACCEPTED);
  sqlx::query("UPDATE users SET email_verified_at = now()")
    .execute(&world.app.state.db)
    .await
    .unwrap();
  assert_eq!(world.test("browser", world.public).await.status, StatusCode::ACCEPTED);

  // A server that takes no payments holds nobody to it, nor to an
  // allowance.
  sqlx::query("UPDATE users SET email_verified_at = NULL")
    .execute(&world.app.state.db)
    .await
    .unwrap();
  let plain = TestApp::new(pool);
  for _ in 0..40 {
    work(
      &plain,
      world.org,
      world.public,
      Some("chromium"),
      Utc::now() - Duration::seconds(100),
      100,
    )
    .await;
  }
  meter(&plain.state).await.unwrap();
  let tested = plain
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks/test", world.slug),
      &world.cookie,
      json!({ "kind": "browser", "config": { "script": "await page.goto('https://example.com');" },
              "locationId": world.public }),
    )
    .await;
  assert_eq!(tested.status, StatusCode::ACCEPTED, "{}", tested.body);
  let summary = plain
    .get(&format!("/api/v1/orgs/{}/billing", world.slug), &world.cookie)
    .await
    .body;
  assert_eq!(
    (
      &summary["billingConfigured"],
      &summary["blocked"],
      &summary["usage"]["includedSeconds"]
    ),
    (&json!(false), &Value::Null, &Value::Null),
    "{summary}"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_operator_assigns_a_plan_over_the_subscription(pool: PgPool) {
  let world = world(pool).await;
  world.subscribe("sub_1", "pro", "active", this_hour()).await;
  assert_eq!(world.assign("enterprise").await.status, StatusCode::NO_CONTENT);
  let summary = world.billing().await;
  assert_eq!(
    (
      &summary["plan"],
      &summary["source"],
      &summary["usage"]["includedSeconds"]
    ),
    (&json!("enterprise"), &json!("operator"), &Value::Null)
  );
  let refused = world.act("plan", json!({ "plan": "team" })).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);

  // Stripe's word does not move an assigned plan.
  world.set("sub_1", "status", json!("canceled"));
  world
    .event("customer.subscription.deleted", json!({ "id": "sub_1" }))
    .await;
  assert_eq!(world.billing().await["plan"], "enterprise");
  assert_eq!(world.assign("free").await.status, StatusCode::NO_CONTENT);
  assert_eq!(world.billing().await["plan"], "free");
  let unknown = world.assign("gold").await;
  assert!(unknown.status.is_client_error(), "{}", unknown.body);
}
