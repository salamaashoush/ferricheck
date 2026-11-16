//! Paging by text and call against a stand-in for Twilio's API: a number
//! proved by a texted code, pages texted and called, a reply or a key that
//! acknowledges, status callbacks on the incident's timeline, STOP, the
//! monthly allowance, and a server without Twilio offering none of it.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use common::TestApp;
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

const ACCOUNT: &str = "AC00000000000000000000000000000000";
const TOKEN: &str = "twilio-auth-token";
const FROM: &str = "+15005550006";
const MINE: &str = "+15550100001";

type Form = Vec<(String, String)>;

#[derive(Clone, Default)]
struct Twilio {
  messages: Arc<Mutex<Vec<Form>>>,
  calls: Arc<Mutex<Vec<Form>>>,
}

impl Twilio {
  fn messages(&self) -> Vec<Form> {
    self.messages.lock().unwrap().clone()
  }
  fn calls(&self) -> Vec<Form> {
    self.calls.lock().unwrap().clone()
  }
}

fn field<'a>(form: &'a Form, name: &str) -> &'a str {
  form
    .iter()
    .find(|(key, _)| key == name)
    .map_or("", |(_, value)| value.as_str())
}

fn authorized(headers: &HeaderMap) -> bool {
  use base64::Engine as _;
  let expected = base64::engine::general_purpose::STANDARD.encode(format!("{ACCOUNT}:{TOKEN}"));
  headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(&format!("Basic {expected}"))
}

async fn create(
  State(twilio): State<Twilio>,
  Path((account, resource)): Path<(String, String)>,
  headers: HeaderMap,
  body: Bytes,
) -> axum::response::Response {
  if account != ACCOUNT || !authorized(&headers) {
    return (
      StatusCode::UNAUTHORIZED,
      axum::Json(json!({ "code": 20003, "message": "Authenticate" })),
    )
      .into_response();
  }
  let form: Form = url::form_urlencoded::parse(&body).into_owned().collect();
  let (list, prefix) = match resource.as_str() {
    "Messages.json" => (&twilio.messages, "SM"),
    "Calls.json" => (&twilio.calls, "CA"),
    _ => return StatusCode::NOT_FOUND.into_response(),
  };
  let mut list = list.lock().unwrap();
  list.push(form);
  let sid = format!("{prefix}{:032}", list.len());
  (
    StatusCode::CREATED,
    axum::Json(json!({ "sid": sid, "status": "queued" })),
  )
    .into_response()
}

async fn fake_twilio() -> (SocketAddr, Twilio) {
  let twilio = Twilio::default();
  let router = Router::new()
    .route("/2010-04-01/Accounts/{account}/{resource}", post(create))
    .with_state(twilio.clone());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, twilio)
}

/// Posts `form` to `url` as Twilio would, signed with `token`.
async fn webhook(app: &TestApp, url: &str, form: &[(&str, &str)], token: &str) -> (StatusCode, String) {
  let params: Form = form.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
  let signature = ferricheck_server::phone::signature(token, url, &params);
  let body = url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(form)
    .finish();
  let path = url.strip_prefix(common::ORIGIN).unwrap_or(url);
  let request = Request::builder()
    .method(Method::POST)
    .uri(path)
    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
    .header("x-twilio-signature", signature)
    .body(Body::from(body))
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let status = response.status();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  (status, String::from_utf8_lossy(&bytes).into_owned())
}

struct World {
  app: TestApp,
  twilio: Twilio,
  mail: common::MailSink,
  cookie: String,
  slug: String,
}

async fn world(pool: PgPool) -> World {
  let (address, twilio) = fake_twilio().await;
  let (mail, smtp) = common::MailSink::start().await;
  let app = TestApp::with(pool, |config| {
    config.smtp_url = Some(smtp);
    config.twilio.account_sid = Some(ACCOUNT.to_owned());
    config.twilio.auth_token = Some(TOKEN.to_owned());
    config.twilio.from_number = Some(FROM.to_owned());
    config.twilio.api_base = Some(format!("http://{address}").parse().unwrap());
  });
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  // Free pages by email and push only; texts and calls start with Pro.
  sqlx::query("UPDATE organizations SET assigned_plan = 'pro' WHERE slug = $1")
    .bind(&slug)
    .execute(&app.state.db)
    .await
    .unwrap();
  World {
    app,
    twilio,
    mail,
    cookie,
    slug,
  }
}

async fn put(world: &World, path: &str, body: Value) -> common::Response {
  world
    .app
    .request(Method::PUT, path, Some(&world.cookie), Some(body))
    .await
}

/// A policy paging the caller, routed for every incident, and the caller's
/// id.
async fn paged_by_policy(world: &World) -> Uuid {
  let me: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&world.app.state.db)
    .await
    .unwrap();
  let policy = world
    .app
    .post(
      &format!("/api/v1/orgs/{}/escalation-policies", world.slug),
      &world.cookie,
      json!({ "name": "Me", "steps": [{ "delayMinutes": 0, "targets": [{ "member": me }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  let route = world
    .app
    .post(
      &format!("/api/v1/orgs/{}/alert-routes", world.slug),
      &world.cookie,
      json!({ "policyId": policy.body["id"], "events": ["opened", "acknowledged"] }),
    )
    .await;
  assert_eq!(route.status, StatusCode::CREATED, "{}", route.body);
  me
}

async fn open_incident(world: &World, title: &str) -> Uuid {
  let opened = world
    .app
    .post(
      &common::org_path(&world.slug, "incidents"),
      &world.cookie,
      json!({ "title": title, "severity": "critical" }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  ferricheck_server::notify::deliver_due(&world.app.state).await.unwrap();
  opened.body["id"].as_str().unwrap().parse().unwrap()
}

async fn incident(world: &World, id: Uuid) -> Value {
  world
    .app
    .get(
      &common::org_path(&world.slug, &format!("incidents/{id}")),
      &world.cookie,
    )
    .await
    .body
}

fn reply_code(text: &str) -> String {
  let at = text.find("Reply ").expect("a reply code") + "Reply ".len();
  text[at..at + 4].to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn people_are_paged_by_text_and_call_and_answer_from_the_phone(pool: PgPool) {
  let world = world(pool).await;
  let paging = world.app.get("/api/v1/me/paging", &world.cookie).await;
  assert_eq!(paging.body["phonePaging"], true);
  assert_eq!(paging.body["phone"], Value::Null);
  let catalogue = world.app.get("/api/v1/public/plans", &world.cookie).await;
  assert_eq!(catalogue.body["phonePaging"], true, "{}", catalogue.body);

  // A number is proved by the code texted to it before anything else.
  let refused = put(&world, "/api/v1/me/paging/phone", json!({ "number": "555 0100" })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  let added = put(
    &world,
    "/api/v1/me/paging/phone",
    json!({ "number": "+1 555 010 0001" }),
  )
  .await;
  assert_eq!(added.status, StatusCode::OK, "{}", added.body);
  assert_eq!(
    added.body["phone"],
    json!({ "number": MINE, "verified": false, "optedOut": false })
  );
  let texted = world.twilio.messages();
  assert_eq!(texted.len(), 1);
  assert_eq!(field(&texted[0], "To"), MINE);
  assert_eq!(field(&texted[0], "From"), FROM);
  let body = field(&texted[0], "Body");
  let code: String = body.chars().filter(char::is_ascii_digit).take(6).collect();
  assert_eq!(code.len(), 6, "{body}");
  let early = put(
    &world,
    "/api/v1/me/paging/rules",
    json!({ "urgent": [{ "method": "sms", "afterMinutes": 0 }], "notUrgent": [{ "method": "email", "afterMinutes": 0 }] }),
  )
  .await;
  assert_eq!(
    early.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "an unproved number pages nobody"
  );
  let wrong = world
    .app
    .post(
      "/api/v1/me/paging/phone/verify",
      &world.cookie,
      json!({ "code": "000000" }),
    )
    .await;
  assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.body);
  let verified = world
    .app
    .post("/api/v1/me/paging/phone/verify", &world.cookie, json!({ "code": code }))
    .await;
  assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
  assert_eq!(verified.body["phone"]["verified"], true);
  let rules = put(
    &world,
    "/api/v1/me/paging/rules",
    json!({ "urgent": [{ "method": "sms", "afterMinutes": 0 }, { "method": "voice", "afterMinutes": 0 }],
            "notUrgent": [{ "method": "email", "afterMinutes": 0 }] }),
  )
  .await;
  assert_eq!(rules.status, StatusCode::OK, "{}", rules.body);
  paged_by_policy(&world).await;

  // A page is texted with a code and called with a key to press.
  let first = open_incident(&world, "Checkout is down").await;
  let texted = world.twilio.messages();
  assert_eq!(texted.len(), 2);
  let page = &texted[1];
  assert_eq!(field(page, "To"), MINE);
  let text = field(page, "Body");
  assert!(text.starts_with("ferricheck CRITICAL: Checkout is down"), "{text}");
  assert!(text.contains("/respond/"), "a respond link: {text}");
  let code = reply_code(text);
  let callback = field(page, "StatusCallback").to_owned();
  assert!(
    callback.starts_with(&format!("{}/api/v1/twilio/pages/", common::ORIGIN)),
    "{callback}"
  );
  let calls = world.twilio.calls();
  assert_eq!(calls.len(), 1);
  let twiml = field(&calls[0], "Twiml");
  assert!(twiml.contains("Press 1 to acknowledge"), "{twiml}");
  assert!(twiml.contains("<Gather input=\"dtmf\" numDigits=\"1\""), "{twiml}");

  // Status callbacks: a forged one is refused, a failure lands on the timeline.
  let sid = format!("SM{:032}", 2);
  let undelivered = [
    ("MessageSid", sid.as_str()),
    ("MessageStatus", "undelivered"),
    ("ErrorCode", "30003"),
  ];
  let (status, _) = webhook(&world.app, &callback, &undelivered, "not-the-token").await;
  assert_eq!(status, StatusCode::FORBIDDEN);
  let (status, _) = webhook(&world.app, &callback, &undelivered, TOKEN).await;
  assert_eq!(status, StatusCode::NO_CONTENT);
  let detail = incident(&world, first).await;
  assert!(
    detail["events"]
      .as_array()
      .unwrap()
      .iter()
      .any(|event| event["kind"] == "page_failed"
        && event["body"] == "Salama did not get the page by text: undelivered (Twilio error 30003)"),
    "{}",
    detail["events"]
  );

  // A reply with the page's code acknowledges, as the person, by phone.
  let sms = format!("{}/api/v1/twilio/sms", common::ORIGIN);
  let (status, answer) = webhook(
    &world.app,
    &sms,
    &[("From", MINE), ("To", FROM), ("Body", &format!("ack {code}"))],
    TOKEN,
  )
  .await;
  assert_eq!(status, StatusCode::OK, "{answer}");
  assert!(
    answer.contains("<Message>Acknowledged: Checkout is down</Message>"),
    "{answer}"
  );
  assert_eq!(incident(&world, first).await["status"], "acknowledged");
  let method: String = sqlx::query_scalar(
    "SELECT auth_method FROM audit_log WHERE action = 'incident.acknowledged' AND target = $1::text",
  )
  .bind(first)
  .fetch_one(&world.app.state.db)
  .await
  .unwrap();
  assert_eq!(method, "phone");
  let (_, stranger) = webhook(
    &world.app,
    &sms,
    &[("From", "+15550199999"), ("To", FROM), ("Body", "ack")],
    TOKEN,
  )
  .await;
  assert!(
    !stranger.contains("<Message>"),
    "a number nobody verified hears nothing: {stranger}"
  );

  // Pressing 1 in the call acknowledges the next one.
  let second = open_incident(&world, "Payments are slow").await;
  let call = world.twilio.calls().last().unwrap().clone();
  let twiml = field(&call, "Twiml");
  let at = twiml.find("action=\"").unwrap() + "action=\"".len();
  let action = twiml[at..].split('"').next().unwrap().replace("&amp;", "&");
  let call_sid = format!("CA{:032}", 2);
  let (status, _) = webhook(
    &world.app,
    &action,
    &[("CallSid", "CA-someone-else"), ("Digits", "1")],
    TOKEN,
  )
  .await;
  assert_eq!(status, StatusCode::NOT_FOUND, "a key from another call");
  let (status, said) = webhook(&world.app, &action, &[("CallSid", &call_sid), ("Digits", "1")], TOKEN).await;
  assert_eq!(status, StatusCode::OK, "{said}");
  assert!(
    said.contains("<Say>Acknowledged: Payments are slow. Goodbye.</Say>"),
    "{said}"
  );
  assert_eq!(incident(&world, second).await["status"], "acknowledged");

  // STOP stops texts to the number, which still gets calls.
  let (status, _) = webhook(
    &world.app,
    &sms,
    &[("From", MINE), ("To", FROM), ("Body", "STOP"), ("OptOutType", "STOP")],
    TOKEN,
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  let paging = world.app.get("/api/v1/me/paging", &world.cookie).await;
  assert_eq!(paging.body["phone"]["optedOut"], true);
  let before = world.twilio.messages().len();
  open_incident(&world, "Search is down").await;
  assert_eq!(world.twilio.messages().len(), before, "nothing texted after STOP");
  assert_eq!(world.twilio.calls().len(), 3, "the call still goes");
  let skipped: String = sqlx::query_scalar(
    "SELECT response_excerpt FROM notifications WHERE method = 'sms' AND status = 'not_sent' ORDER BY id DESC LIMIT 1",
  )
  .fetch_one(&world.app.state.db)
  .await
  .unwrap();
  assert!(skipped.contains("STOP"), "{skipped}");
  webhook(
    &world.app,
    &sms,
    &[("From", MINE), ("To", FROM), ("Body", "START"), ("OptOutType", "START")],
    TOKEN,
  )
  .await;

  // Past the plan's texts and calls for the month, pages go by email.
  sqlx::query("UPDATE phone_usage SET pages = 100")
    .execute(&world.app.state.db)
    .await
    .unwrap();
  let (texts, calls) = (world.twilio.messages().len(), world.twilio.calls().len());
  open_incident(&world, "Login is down").await;
  assert_eq!(
    (world.twilio.messages().len(), world.twilio.calls().len()),
    (texts, calls),
    "nothing texted or called over the allowance"
  );
  let instead: Vec<String> = sqlx::query_scalar(
    "SELECT response_excerpt FROM notifications WHERE method IN ('sms', 'voice') AND status = 'sent'
     AND response_excerpt LIKE '%used up%'",
  )
  .fetch_all(&world.app.state.db)
  .await
  .unwrap();
  assert_eq!(instead.len(), 2, "both went by email instead");
  assert!(
    world.mail.messages().iter().any(|mail| mail.contains("Login is down")),
    "the page arrived by email"
  );

  // Removing the number takes texts and calls off the rules.
  let removed = world
    .app
    .request(Method::DELETE, "/api/v1/me/paging/phone", Some(&world.cookie), None)
    .await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT);
  let paging = world.app.get("/api/v1/me/paging", &world.cookie).await;
  assert_eq!(paging.body["phone"], Value::Null);
  assert_eq!(
    paging.body["rules"]["urgent"],
    json!([{ "method": "email", "afterMinutes": 0 }])
  );
  let audited: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_log WHERE action LIKE 'phone.%' ORDER BY id")
    .fetch_all(&world.app.state.db)
    .await
    .unwrap();
  assert_eq!(audited, ["phone.added", "phone.verified", "phone.removed"]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_server_without_twilio_offers_no_texts_or_calls(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, _) = app.signup("salama@example.com", "Acme").await;
  let paging = app.get("/api/v1/me/paging", &cookie).await;
  assert_eq!(paging.body["phonePaging"], false);
  assert_eq!(paging.body["phone"], Value::Null);
  let catalogue = app.get("/api/v1/public/plans", &cookie).await;
  assert_eq!(catalogue.body["phonePaging"], false);
  let number = app
    .request(
      Method::PUT,
      "/api/v1/me/paging/phone",
      Some(&cookie),
      Some(json!({ "number": MINE })),
    )
    .await;
  assert_eq!(number.status, StatusCode::NOT_FOUND);
  let rules = app
    .request(
      Method::PUT,
      "/api/v1/me/paging/rules",
      Some(&cookie),
      Some(json!({ "urgent": [{ "method": "voice", "afterMinutes": 0 }],
                   "notUrgent": [{ "method": "email", "afterMinutes": 0 }] })),
    )
    .await;
  assert_eq!(rules.status, StatusCode::UNPROCESSABLE_ENTITY);
  let (status, _) = webhook(
    &app,
    &format!("{}/api/v1/twilio/sms", common::ORIGIN),
    &[("From", MINE), ("Body", "ack")],
    TOKEN,
  )
  .await;
  assert_eq!(status, StatusCode::NOT_FOUND);
}
