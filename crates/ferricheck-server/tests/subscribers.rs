#![cfg(test)]
//! Status page subscribers: subscribing by email and webhook, confirming,
//! choosing components, unsubscribing, the deliveries each update owes, and
//! the feeds.

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{MailSink, TestApp};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;

#[derive(Debug, Clone)]
struct Received {
  headers: HeaderMap,
  body: Bytes,
}

type Log = Arc<Mutex<Vec<Received>>>;

/// A webhook receiver answering `status` to everything, recording what came.
async fn receiver(status: StatusCode) -> (SocketAddr, Log) {
  let log: Log = Arc::default();
  let recorded = log.clone();
  let router = Router::new().fallback(move |_: Uri, headers: HeaderMap, body: Bytes| {
    let recorded = recorded.clone();
    async move {
      recorded.lock().unwrap().push(Received { headers, body });
      status
    }
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, log)
}

fn verifies(secret: &str, request: &Received) -> bool {
  let header = |name: &str| request.headers.get(name).map_or("", |v| v.to_str().unwrap());
  let key = STANDARD.decode(secret.trim_start_matches("whsec_")).unwrap();
  let signed = format!(
    "{}.{}.{}",
    header("webhook-id"),
    header("webhook-timestamp"),
    String::from_utf8_lossy(&request.body)
  );
  let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
  mac.update(signed.as_bytes());
  let expected = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));
  header("webhook-signature").split(' ').any(|sig| sig == expected)
}

struct Fixture {
  app: TestApp,
  mail: MailSink,
  owner: String,
  base: String,
  slug: String,
  payments: String,
  website: String,
}

async fn fixture(pool: PgPool) -> Fixture {
  let (mail, smtp) = MailSink::start().await;
  let app = TestApp::with(pool, |config| config.smtp_url = Some(smtp));
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}/status-pages");
  let page = app.post(&base, &owner, json!({ "title": "Acme status" })).await.body;
  let id = page["id"].as_str().unwrap().to_owned();
  let published = app
    .request(
      Method::PATCH,
      &format!("{base}/{id}"),
      Some(&owner),
      Some(json!({ "published": true })),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK, "{}", published.body);
  let payments = app
    .post(
      &format!("{base}/{id}/components"),
      &owner,
      json!({ "name": "Card payments" }),
    )
    .await
    .body["items"][0]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let website = app
    .post(&format!("{base}/{id}/components"), &owner, json!({ "name": "Website" }))
    .await
    .body["items"][1]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  Fixture {
    app,
    mail,
    owner,
    base: format!("{base}/{id}"),
    slug: page["slug"].as_str().unwrap().to_owned(),
    payments,
    website,
  }
}

impl Fixture {
  async fn subscribe(&self, body: Value) -> common::Response {
    self
      .app
      .request(
        Method::POST,
        &format!("/api/v1/public/status/{}/subscriptions", self.slug),
        None,
        Some(body),
      )
      .await
  }

  /// The manage token of the subscriber with this address, as its emails carry it.
  async fn token(&self, address: &str) -> String {
    let (org, sealed): (uuid::Uuid, Vec<u8>) = sqlx::query_as(
      "SELECT p.org_id, s.token_sealed FROM status_subscribers s JOIN status_pages p ON p.id = s.page_id
       WHERE coalesce(s.email, s.webhook_label) LIKE $1",
    )
    .bind(format!("{address}%"))
    .fetch_one(&self.app.state.db)
    .await
    .unwrap();
    let token = self
      .app
      .state
      .keys
      .open(org, ferricheck_server::crypto::Purpose::StatusSubscriberToken, &sealed)
      .await
      .unwrap();
    String::from_utf8(token).unwrap()
  }

  async fn report(&self, component: &str, message: &str) -> String {
    let report = self
      .app
      .post(
        &format!("{}/reports", self.base),
        &self.owner,
        json!({ "title": "Card payments failing", "state": "investigating", "message": message,
                "components": [{ "componentId": component, "impact": "major_outage" }] }),
      )
      .await;
    assert_eq!(report.status, StatusCode::CREATED, "{}", report.body);
    report.body["id"].as_str().unwrap().to_owned()
  }

  /// Delivers until nothing is due, as the loop would over several ticks.
  async fn drain(&self) {
    for _ in 0..20 {
      if ferricheck_server::api::status::deliver::deliver_due(&self.app.state)
        .await
        .unwrap()
        == 0
      {
        return;
      }
    }
    panic!("the deliveries never emptied");
  }

  async fn deliveries(&self, kind: &str, status: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM status_deliveries WHERE kind = $1 AND status = $2")
      .bind(kind)
      .bind(status)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap()
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn email_subscribers_confirm_then_hear_about_their_components(pool: PgPool) {
  let page = fixture(pool).await;
  let refused = page.subscribe(json!({ "email": "not an address" })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  for _ in 0..2 {
    let subscribed = page.subscribe(json!({ "email": "Reader@Example.com" })).await;
    assert_eq!(subscribed.status, StatusCode::ACCEPTED, "{}", subscribed.body);
    assert_eq!(subscribed.body["message"], "Check your inbox for a link to confirm.");
  }
  let picky = page
    .subscribe(json!({ "email": "picky@example.com", "componentIds": [page.website] }))
    .await;
  assert_eq!(picky.status, StatusCode::ACCEPTED, "{}", picky.body);
  page.drain().await;
  assert_eq!(
    page.deliveries("confirm", "sent").await,
    2,
    "asked once each, not twice"
  );
  assert_eq!(page.mail.messages().len(), 2);

  page.report(&page.payments, "Nothing is sent before confirming.").await;
  assert_eq!(page.deliveries("update", "pending").await, 0);

  for address in ["reader@example.com", "picky@example.com"] {
    let token = page.token(address).await;
    let confirmed = page
      .app
      .request(
        Method::POST,
        &format!("/api/v1/public/subscriptions/{token}/confirm"),
        None,
        None,
      )
      .await;
    assert_eq!(confirmed.body["confirmed"], true, "{}", confirmed.body);
  }
  page
    .report(&page.payments, "We are looking into failed card payments.")
    .await;
  assert_eq!(
    page.deliveries("update", "pending").await,
    1,
    "only the subscriber to every component hears about Card payments"
  );
  page.report(&page.website, "The shop is slow.").await;
  assert_eq!(page.deliveries("update", "pending").await, 3);
  page.drain().await;
  assert_eq!(page.deliveries("update", "sent").await, 3);

  let token = page.token("picky@example.com").await;
  let managed = page
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/subscriptions/{token}"),
      None,
      None,
    )
    .await;
  assert_eq!(managed.body["allComponents"], false);
  assert_eq!(managed.body["components"][1]["chosen"], true);
  let everything = page
    .app
    .request(
      Method::PATCH,
      &format!("/api/v1/public/subscriptions/{token}"),
      None,
      Some(json!({ "componentIds": [] })),
    )
    .await;
  assert_eq!(everything.body["allComponents"], true);
  for _ in 0..2 {
    let gone = page
      .app
      .request(
        Method::POST,
        &format!("/api/v1/public/subscriptions/{token}/unsubscribe"),
        None,
        None,
      )
      .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "unsubscribing twice is fine");
  }
  let listed = page.app.get(&format!("{}/subscribers", page.base), &page.owner).await;
  let addresses: Vec<&str> = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|s| s["address"].as_str().unwrap())
    .collect();
  assert_eq!(addresses, vec!["reader@example.com"]);
  let csv = page
    .app
    .raw(&format!("{}/subscribers.csv", page.base), &page.owner, None)
    .await;
  assert!(
    String::from_utf8_lossy(&csv.2).contains("email,\"reader@example.com\",confirmed,\"all\""),
    "{:?}",
    csv.2
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn webhook_subscribers_get_signed_deliveries_and_stop_when_they_fail(pool: PgPool) {
  let page = fixture(pool).await;
  let (good, received) = receiver(StatusCode::OK).await;
  let subscribed = page
    .subscribe(json!({ "webhookUrl": format!("http://{good}/status") }))
    .await;
  assert_eq!(subscribed.status, StatusCode::ACCEPTED, "{}", subscribed.body);
  let secret = subscribed.body["secret"].as_str().unwrap().to_owned();
  page.drain().await;
  let report = page
    .report(&page.payments, "We are looking into failed card payments.")
    .await;
  page.drain().await;
  let got = received.lock().unwrap().clone();
  assert_eq!(got.len(), 2, "a confirmation, then the update");
  assert!(got.iter().all(|request| verifies(&secret, request)));
  let body: Value = serde_json::from_slice(&got[1].body).unwrap();
  assert_eq!(body["incident"]["id"], report.as_str());
  assert_eq!(body["incident"]["status"], "investigating");
  assert!(body["meta"]["unsubscribe"].as_str().unwrap().contains("/unsubscribe"));

  let (bad, _) = receiver(StatusCode::INTERNAL_SERVER_ERROR).await;
  page
    .subscribe(json!({ "webhookUrl": format!("http://{bad}/hook") }))
    .await;
  for _ in 0..10 {
    sqlx::query("UPDATE status_deliveries SET next_attempt_at = now() WHERE status = 'pending'")
      .execute(&page.app.state.db)
      .await
      .unwrap();
    page.drain().await;
  }
  let listed = page
    .app
    .get(&format!("{}/subscribers?state=failing", page.base), &page.owner)
    .await;
  assert_eq!(listed.body["items"][0]["address"], format!("{bad}/hook"));
  assert_eq!(page.deliveries("confirm", "failed").await, 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn feeds_carry_every_update_and_only_where_offered(pool: PgPool) {
  let page = fixture(pool).await;
  page
    .report(&page.payments, "We are looking into <failed> card payments.")
    .await;
  let feed = page
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/status/{}/feed.atom", page.slug),
      None,
      None,
    )
    .await;
  assert_eq!(feed.status, StatusCode::OK);
  let rss = page
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/status/{}/feed.rss", page.slug),
      None,
      None,
    )
    .await;
  assert_eq!(rss.status, StatusCode::OK);
  let off = page
    .app
    .request(
      Method::PATCH,
      &page.base,
      Some(&page.owner),
      Some(json!({ "feeds": false, "emailSubscriptions": false })),
    )
    .await;
  assert_eq!(off.body["subscriptions"]["feeds"], false, "{}", off.body);
  let gone = page
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/status/{}/feed.atom", page.slug),
      None,
      None,
    )
    .await;
  assert_eq!(gone.status, StatusCode::NOT_FOUND);
  let refused = page.subscribe(json!({ "email": "reader@example.com" })).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
}
