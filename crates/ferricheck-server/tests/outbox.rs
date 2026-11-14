#![cfg(test)]

//! The notification outbox under load: one organization's backlog and one
//! slow endpoint against another organization's page.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// A webhook endpoint answering after `delay`, counting how many requests
/// it holds at once and the most it ever held.
async fn endpoint(delay: Duration) -> (SocketAddr, Arc<AtomicUsize>) {
  let (holding, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
  let seen = most.clone();
  let handler = move || {
    let (holding, most) = (holding.clone(), most.clone());
    async move {
      let now = holding.fetch_add(1, Ordering::SeqCst) + 1;
      most.fetch_max(now, Ordering::SeqCst);
      tokio::time::sleep(delay).await;
      holding.fetch_sub(1, Ordering::SeqCst);
      StatusCode::OK
    }
  };
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move {
    axum::serve(listener, Router::new().route("/hook", post(handler)))
      .await
      .unwrap();
  });
  (address, seen)
}

struct Org {
  id: Uuid,
  channel: Uuid,
  incident: Uuid,
}

async fn org(app: &TestApp, email: &str, name: &str, hook: SocketAddr) -> Org {
  let (cookie, slug) = app.signup(email, name).await;
  let channel = app
    .post(
      &format!("/api/v1/orgs/{slug}/channels"),
      &cookie,
      json!({ "name": "Hook", "config": { "kind": "webhook", "url": format!("http://{hook}/hook") } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let incident = app
    .post(
      &format!("/api/v1/orgs/{slug}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Checkout is down" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  // Whatever opening it queued is not what this test measures.
  sqlx::query("DELETE FROM notifications")
    .execute(&app.state.db)
    .await
    .unwrap();
  Org {
    id: sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
      .bind(&slug)
      .fetch_one(&app.state.db)
      .await
      .unwrap(),
    channel: channel.body["id"].as_str().unwrap().parse().unwrap(),
    incident: incident.body["id"].as_str().unwrap().parse().unwrap(),
  }
}

async fn page(app: &TestApp, org: &Org) -> Uuid {
  sqlx::query_scalar(
    "INSERT INTO notifications (org_id, channel_id, incident_id, event, payload)
     VALUES ($1, $2, $3, 'opened', '{}') RETURNING id",
  )
  .bind(org.id)
  .bind(org.channel)
  .bind(org.incident)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

async fn status(app: &TestApp, id: Uuid) -> String {
  sqlx::query_scalar("SELECT status FROM notifications WHERE id = $1")
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

async fn pending(app: &TestApp, org: Uuid) -> i64 {
  sqlx::query_scalar("SELECT count(*) FROM notifications WHERE org_id = $1 AND status = 'pending'")
    .bind(org)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_backlog_and_a_slow_endpoint_do_not_hold_up_another_organization_s_page(pool: PgPool) {
  let app = TestApp::new(pool);
  let (slow, held) = endpoint(Duration::from_millis(500)).await;
  let (fast, _) = endpoint(Duration::ZERO).await;
  let busy = org(&app, "salama@example.com", "Acme", slow).await;
  let quiet = org(&app, "salama+globex@example.com", "Globex", fast).await;
  // Acme's run failures fill the outbox, all due before anything else.
  sqlx::query(
    "INSERT INTO notifications (org_id, channel_id, event, payload, next_attempt_at)
     SELECT $1, $2, 'run.failed', '{}', now() - interval '1 minute' FROM generate_series(1, 400)",
  )
  .bind(busy.id)
  .bind(busy.channel)
  .execute(&app.state.db)
  .await
  .unwrap();
  let theirs = page(&app, &quiet).await;
  let own = page(&app, &busy).await;

  let started = Instant::now();
  let notifier = tokio::spawn(ferricheck_server::notify::run_notifier(app.state.clone()));
  while status(&app, theirs).await != "sent" {
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "Globex's page waited behind Acme's backlog"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  let waited = started.elapsed();
  while status(&app, own).await != "sent" {
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "Acme's own page waited behind its run failures"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  assert!(
    pending(&app, busy.id).await > 300,
    "the backlog is still draining: pages went first"
  );
  notifier.abort();
  assert!(
    held.load(Ordering::SeqCst) <= 4,
    "one slow endpoint held {} deliveries at once",
    held.load(Ordering::SeqCst)
  );
  println!(
    "Globex's page was sent after {waited:?}, Acme's slow endpoint held {} at most",
    held.load(Ordering::SeqCst)
  );
}
