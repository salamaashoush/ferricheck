#![cfg(test)]

//! The execution core: what runners advertise, what jobs need, the offer,
//! acknowledge, lease handshake, heartbeats with pushed cancellation, job
//! tokens and streamed artifacts.

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::TestApp;
use ferricheck_core::CheckKind;
use ferricheck_server::engine::scheduler::{expire_offers, reap, schedule_due};
use ferricheck_server::events::EventKind;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  location: Uuid,
  runner: String,
}

/// An organization with a private location and one runner.
async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let org = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Place {
    app,
    cookie,
    slug,
    org,
    location: location.parse().unwrap(),
    runner,
  }
}

/// What a runner of the current protocol says about itself.
fn capabilities(browsers: &[&str], labels: &[&str], cpu: u32, browser: u32) -> Value {
  json!({
    "kinds": ["run", "trial"],
    "browsers": browsers.iter().map(|name| json!({ "name": name, "version": "1.0" })).collect::<Vec<_>>(),
    "browsersProbed": true,
    "os": "linux",
    "arch": "x86_64",
    "slots": { "cpu": { "total": cpu, "free": cpu }, "browser": { "total": browser.max(1), "free": browser } },
    "labels": labels,
    "isolation": "process",
  })
}

async fn claim(app: &TestApp, runner: &str, capabilities: &Value) -> Vec<Value> {
  let free = capabilities["slots"]["cpu"]["free"].clone();
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": free, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": capabilities }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  assert_eq!(claimed.body["protocol"], 5);
  claimed.body["offers"].as_array().cloned().unwrap_or_default()
}

fn offered(offers: &[Value]) -> Vec<Uuid> {
  let mut ids: Vec<Uuid> = offers
    .iter()
    .map(|o| o["id"].as_str().unwrap().parse().unwrap())
    .collect();
  ids.sort();
  ids
}

fn token_for(offers: &[Value], job: Uuid) -> String {
  offers
    .iter()
    .find(|o| o["id"] == job.to_string())
    .and_then(|o| o["token"].as_str())
    .unwrap()
    .to_owned()
}

/// A test of a definition, queued at `location` the way the API queues
/// one, with an explicit priority when given.
async fn trial(app: &TestApp, org: Uuid, location: Uuid, config: Value, priority: Option<i16>) -> Uuid {
  sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, priority, scheduled_at)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb, 'timeoutMs', 10000), $4,
             now() - interval '1 second')
     RETURNING id",
  )
  .bind(org)
  .bind(location)
  .bind(config)
  .bind(priority)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

fn http() -> Value {
  json!({ "kind": "http", "config": { "url": "https://example.com/health" } })
}

fn browser(name: &str) -> Value {
  json!({ "kind": "browser", "config": { "script": "test('x', async () => {})", "browser": name } })
}

async fn status(app: &TestApp, job: Uuid) -> String {
  sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
  ids.sort();
  ids
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runners_are_offered_only_work_they_can_run(pool: PgPool) {
  let p = place(pool).await;
  let (app, org, at) = (&p.app, p.org, p.location);
  let plain = trial(app, org, at, http(), None).await;
  let chromium = trial(app, org, at, browser("chromium"), None).await;
  let firefox = trial(app, org, at, browser("firefox"), None).await;
  let gpu: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, labels)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb), '{gpu}') RETURNING id",
  )
  .bind(org)
  .bind(at)
  .bind(http())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let sandboxed: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, isolation)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb), 'sandbox') RETURNING id",
  )
  .bind(org)
  .bind(at)
  .bind(http())
  .fetch_one(&app.state.db)
  .await
  .unwrap();

  let offers = claim(app, &p.runner, &capabilities(&["chromium"], &[], 8, 2)).await;
  assert_eq!(offered(&offers), sorted(vec![plain, chromium]));
  let browser_offer = offers.iter().find(|o| o["id"] == chromium.to_string()).unwrap();
  assert_eq!(browser_offer["requirements"]["resource"], "browser");
  assert_eq!(browser_offer["requirements"]["browser"], "chromium");
  assert!(browser_offer["token"].as_str().unwrap().starts_with("fcj_"));
  assert_eq!(status(app, chromium).await, "offered");

  let offers = claim(app, &p.runner, &capabilities(&["chromium", "firefox"], &["gpu"], 8, 2)).await;
  assert_eq!(offered(&offers), sorted(vec![firefox, gpu]));
  let offers = claim(
    app,
    &p.runner,
    &capabilities(&["chromium", "firefox", "webkit"], &["gpu"], 8, 2),
  )
  .await;
  assert!(
    offers.is_empty(),
    "a process runner never takes sandboxed work: {offers:?}"
  );
  assert_eq!(status(app, sandboxed).await, "queued");

  let stored: Value = sqlx::query_scalar("SELECT capabilities FROM runners WHERE location_id = $1")
    .bind(at)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(stored["labels"], json!(["gpu"]), "the latest advertisement is kept");
  let runners = app
    .get(&format!("/api/v1/orgs/{}/locations/{at}/runners", p.slug), &p.cookie)
    .await;
  assert_eq!(runners.body["items"][0]["protocol"], 5);
  assert_eq!(runners.body["items"][0]["capabilities"]["slots"]["browser"]["total"], 2);

  let bad = app
    .post(
      "/runner/v1/claim",
      &p.runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 5,
              "capabilities": capabilities(&[], &["Not A Label"], 1, 1) }),
    )
    .await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn claims_take_no_more_browser_work_than_free_browser_slots(pool: PgPool) {
  let p = place(pool).await;
  let (app, org, at) = (&p.app, p.org, p.location);
  let mut browsers = Vec::new();
  let mut plain = Vec::new();
  for _ in 0..3 {
    browsers.push(trial(app, org, at, browser("chromium"), None).await);
    plain.push(trial(app, org, at, http(), None).await);
  }
  plain.push(trial(app, org, at, http(), None).await);
  let offers = claim(app, &p.runner, &capabilities(&["chromium"], &[], 4, 1)).await;
  let ids = offered(&offers);
  assert_eq!(ids.len(), 4, "{offers:?}");
  assert_eq!(
    ids.iter().filter(|id| browsers.contains(id)).count(),
    1,
    "one free browser slot"
  );

  // Browser slots all busy: only the CPU work left.
  let mut busy = capabilities(&["chromium"], &[], 4, 0);
  busy["slots"]["browser"]["total"] = json!(2);
  let offers = claim(app, &p.runner, &busy).await;
  let ids = offered(&offers);
  assert_eq!(ids.len(), 1, "{offers:?}");
  assert!(plain.contains(&ids[0]));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_queue_orders_by_priority_then_fairness_then_deadline(pool: PgPool) {
  let app = TestApp::new(pool);
  let (_, first) = app.signup("salama@example.com", "Acme").await;
  let (_, second) = app.signup("salama+globex@example.com", "Globex").await;
  let org = |slug: String| {
    let db = app.state.db.clone();
    async move {
      sqlx::query_scalar::<_, Uuid>("SELECT id FROM organizations WHERE slug = $1")
        .bind(slug)
        .fetch_one(&db)
        .await
        .unwrap()
    }
  };
  let (a, b) = (org(first).await, org(second).await);
  // A public location every organization's work shares.
  let at: Uuid = sqlx::query_scalar("INSERT INTO locations (slug, name) VALUES ('shared', 'Shared') RETURNING id")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let token = ferricheck_server::crypto::new_token("fcr");
  sqlx::query("INSERT INTO runners (location_id, name, token_hash) VALUES ($1, 'shared-1', $2)")
    .bind(at)
    .bind(ferricheck_server::crypto::hash_token(&token))
    .execute(&app.state.db)
    .await
    .unwrap();
  let queue = |org: Uuid, priority: i16, ago: i32, deadline_in: Option<i32>| {
    let db = app.state.db.clone();
    async move {
      sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, priority, scheduled_at, deadline)
         VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb), $4,
                 now() - make_interval(secs => $5), now() + make_interval(secs => $6))
         RETURNING id",
      )
      .bind(org)
      .bind(at)
      .bind(http())
      .bind(priority)
      .bind(f64::from(ago))
      .bind(deadline_in.map(f64::from))
      .fetch_one(&db)
      .await
      .unwrap()
    }
  };
  // Acme already has a job running here.
  let running = queue(a, 20, 100, None).await;
  sqlx::query("UPDATE jobs SET status = 'leased', lease_until = now() + interval '1 minute' WHERE id = $1")
    .bind(running)
    .execute(&app.state.db)
    .await
    .unwrap();
  let a1 = queue(a, 20, 30, None).await;
  let a2 = queue(a, 20, 20, None).await;
  let a_monitor = queue(a, 30, 10, None).await;
  let b1 = queue(b, 20, 5, None).await;
  let late = queue(b, 30, 5, Some(-1)).await;

  // A public pool's workers sandbox what they run.
  let sandboxed = |cpu: u32| {
    let mut capabilities = capabilities(&[], &[], cpu, 0);
    capabilities["isolation"] = json!("sandbox");
    capabilities
  };
  let mut order = Vec::new();
  for _ in 0..5 {
    let offers = claim(&app, &token, &sandboxed(1)).await;
    order.extend(offered(&offers));
  }
  assert_eq!(
    order,
    [a_monitor, b1, a1, a2],
    "monitors first, then the organization holding the least, then the oldest; never past a deadline"
  );
  assert_eq!(status(&app, late).await, "queued");

  // One claim shares itself between organizations rather than emptying
  // one organization's queue first.
  sqlx::query("UPDATE jobs SET status = 'cancelled' WHERE location_id = $1")
    .bind(at)
    .execute(&app.state.db)
    .await
    .unwrap();
  let mut acme = Vec::new();
  let mut globex = Vec::new();
  for ago in [40, 30, 20] {
    acme.push(queue(a, 20, ago, None).await);
  }
  for ago in [10, 5, 1] {
    globex.push(queue(b, 20, ago, None).await);
  }
  let ids = offered(&claim(&app, &token, &sandboxed(4)).await);
  assert_eq!(ids.iter().filter(|id| acme.contains(id)).count(), 2, "{ids:?}");
  assert_eq!(ids.iter().filter(|id| globex.contains(id)).count(), 2, "{ids:?}");

  // At one priority and one organization, whichever must start soonest.
  sqlx::query("UPDATE jobs SET status = 'cancelled' WHERE location_id = $1")
    .bind(at)
    .execute(&app.state.db)
    .await
    .unwrap();
  let _relaxed = queue(a, 30, 60, Some(300)).await;
  let urgent = queue(a, 30, 10, Some(30)).await;
  let ids = offered(&claim(&app, &token, &sandboxed(1)).await);
  assert_eq!(ids, [urgent]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_old_low_priority_job_is_taken_ahead_of_newer_monitors(pool: PgPool) {
  let p = place(pool).await;
  let (app, org, at) = (&p.app, p.org, p.location);
  let queue = |priority: i16, ago: f64| {
    let db = app.state.db.clone();
    async move {
      sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, priority, scheduled_at)
         VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual',
                 jsonb_build_object('config', $3::jsonb), $4, now() - make_interval(secs => $5))
         RETURNING id",
      )
      .bind(org)
      .bind(at)
      .bind(http())
      .bind(priority)
      .bind(ago)
      .fetch_one(&db)
      .await
      .unwrap()
    }
  };
  let recent = queue(10, 30.0).await;
  let old = queue(10, 600.0).await;
  let mut monitors = Vec::new();
  for ago in 0..5 {
    monitors.push(queue(30, f64::from(ago)).await);
  }

  let ids = offered(&claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await);
  assert_eq!(ids, [old], "ten minutes in the queue outranks a monitor due now");
  let ids = offered(&claim(app, &p.runner, &capabilities(&[], &[], 5, 0)).await);
  assert_eq!(ids, sorted(monitors), "a recent low-priority job still waits");
  let ids = offered(&claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await);
  assert_eq!(ids, [recent]);
}

/// A runner long-polling for work at `p.location` with one CPU slot.
fn parked_claim(app: &TestApp, token: &str, capabilities: Value) -> tokio::task::JoinHandle<Vec<Uuid>> {
  let router = app.router.clone();
  let token = token.to_owned();
  tokio::spawn(async move {
    let request = Request::builder()
      .method(Method::POST)
      .uri("/runner/v1/claim")
      .header(header::AUTHORIZATION, format!("Bearer {token}"))
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(
        json!({ "capacity": 1, "waitMs": 20_000, "version": "test", "protocol": 5, "capabilities": capabilities })
          .to_string(),
      ))
      .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let body: Value = serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    offered(body["offers"].as_array().unwrap())
  })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn queued_work_wakes_as_many_parked_runners_as_it_needs(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = listening(connect).await;
  let p = place(pool.clone()).await;
  let app = &p.app;
  ferricheck_server::engine::spawn_hub(&app.state);
  let mut events = app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(&app.state.db, p.org, None, EventKind::ConfigUpdated, json!({}))
      .await
      .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  let browser_runner = ferricheck_server::crypto::new_token("fcr");
  sqlx::query("INSERT INTO runners (location_id, name, token_hash) VALUES ($1, 'browser-1', $2)")
    .bind(p.location)
    .bind(ferricheck_server::crypto::hash_token(&browser_runner))
    .execute(&app.state.db)
    .await
    .unwrap();
  let queue_together = |configs: Vec<Value>| {
    let db = app.state.db.clone();
    let (org, at) = (p.org, p.location);
    async move {
      let mut tx = db.begin().await.unwrap();
      let mut ids = Vec::new();
      for config in configs {
        ids.push(
          sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload)
             VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual',
                     jsonb_build_object('config', $3::jsonb))
             RETURNING id",
          )
          .bind(org)
          .bind(at)
          .bind(config)
          .fetch_one(&mut *tx)
          .await
          .unwrap(),
        );
      }
      ferricheck_server::events::wake_location(&mut *tx, at).await.unwrap();
      tx.commit().await.unwrap();
      sorted(ids)
    }
  };
  let settle = || tokio::time::sleep(Duration::from_millis(300));

  // The first in line runs no browser: the wakeup is passed on to the
  // runner that does.
  let plain = parked_claim(app, &p.runner, capabilities(&[], &[], 1, 0));
  settle().await;
  let with_browser = parked_claim(app, &browser_runner, capabilities(&["chromium"], &[], 1, 1));
  settle().await;
  let job = queue_together(vec![browser("chromium")]).await;
  let taken = tokio::time::timeout(Duration::from_secs(5), with_browser)
    .await
    .expect("the browser runner is woken")
    .unwrap();
  assert_eq!(taken, job);
  assert!(!plain.is_finished(), "the runner it does not fit keeps waiting");

  // Three jobs queued at once reach three runners, one each.
  let more = [
    parked_claim(app, &p.runner, capabilities(&[], &[], 1, 0)),
    parked_claim(app, &p.runner, capabilities(&[], &[], 1, 0)),
  ];
  settle().await;
  let jobs = queue_together(vec![http(), http(), http()]).await;
  let mut taken = tokio::time::timeout(Duration::from_secs(5), plain)
    .await
    .expect("woken")
    .unwrap();
  for claim in more {
    taken.extend(
      tokio::time::timeout(Duration::from_secs(5), claim)
        .await
        .expect("woken")
        .unwrap(),
    );
  }
  assert_eq!(sorted(taken), jobs);
  drop(p);
  pool.close().await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn acknowledging_starts_the_lease_and_unanswered_offers_go_back(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let job = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 2, 0)).await;
  let token = token_for(&offers, job);

  // Not acknowledged in time: back to the queue, nothing delivered.
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(expire_offers(&app.state).await.unwrap(), 1);
  let (state, delivery, runner): (String, i16, Option<Uuid>) =
    sqlx::query_as("SELECT status, delivery, runner_id FROM jobs WHERE id = $1")
      .bind(job)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!((state.as_str(), delivery, runner), ("queued", 0, None));
  let stale = app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  assert_eq!(stale.status, StatusCode::CONFLICT, "{}", stale.body);

  let offers = claim(app, &p.runner, &capabilities(&[], &[], 2, 0)).await;
  let token = token_for(&offers, job);
  let by_runner = app
    .post(&format!("/runner/v1/jobs/{job}/ack"), &p.runner, json!({}))
    .await;
  assert_eq!(
    by_runner.status,
    StatusCode::UNAUTHORIZED,
    "only the job's token starts it"
  );
  let started = app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  assert_eq!(started.body["id"], job.to_string());
  assert_eq!(started.body["task"]["kind"], "http");
  assert_eq!(started.body["attempt"], 0);
  assert_eq!(started.body["delivery"], 1);
  let leased: (String, bool) =
    sqlx::query_as("SELECT status, lease_until > now() + interval '60 seconds' FROM jobs WHERE id = $1")
      .bind(job)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(leased, ("leased".to_owned(), true));
  let again = app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  assert_eq!(again.status, StatusCode::CONFLICT);

  // An offer the runner has no room for goes straight back.
  let other = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 2, 0)).await;
  let released = app
    .post(
      &format!("/runner/v1/jobs/{other}/release"),
      &token_for(&offers, other),
      json!({}),
    )
    .await;
  assert_eq!(released.status, StatusCode::NO_CONTENT, "{}", released.body);
  assert_eq!(status(app, other).await, "queued");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn heartbeats_renew_leases_and_say_which_jobs_to_stop(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let job = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 2, 0)).await;
  app
    .post(
      &format!("/runner/v1/jobs/{job}/ack"),
      &token_for(&offers, job),
      json!({}),
    )
    .await;
  sqlx::query("UPDATE jobs SET lease_until = now() + interval '5 seconds' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  let gone = Uuid::now_v7();
  let beat = app
    .post(
      "/runner/v1/heartbeat",
      &p.runner,
      json!({ "protocol": 5, "version": "test", "running": [job, gone], "waitMs": 0,
              "capabilities": capabilities(&[], &["region:eu"], 2, 0) }),
    )
    .await;
  assert_eq!(beat.status, StatusCode::OK, "{}", beat.body);
  assert_eq!(beat.body["cancelled"], json!([gone]));
  assert_eq!(beat.body["leaseMs"], 90_000);
  let renewed: bool = sqlx::query_scalar("SELECT lease_until > now() + interval '60 seconds' FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(renewed, "the heartbeat renews, not the next claim");
  let labels: Value = sqlx::query_scalar("SELECT capabilities->'labels' FROM runners WHERE location_id = $1")
    .bind(p.location)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(labels, json!(["region:eu"]));
}

/// A pool of the test's own: the event listener holds a connection.
async fn listening(connect: PgConnectOptions) -> PgPool {
  PgPoolOptions::new()
    .max_connections(10)
    .connect_with(connect)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_cancel_reaches_the_runner_while_its_heartbeat_waits(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = listening(connect).await;
  let p = place(pool.clone()).await;
  let app = &p.app;
  ferricheck_server::engine::spawn_hub(&app.state);
  // The listener is up once an event makes the round trip.
  let mut events = app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(&app.state.db, p.org, None, EventKind::ConfigUpdated, json!({}))
      .await
      .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", p.slug),
      &p.cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 300,
              "config": { "url": "https://example.com/health" }, "locations": [p.location] }),
    )
    .await;
  let check = check.body["id"].as_str().unwrap().to_owned();
  let job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
     SELECT $1, c.project_id, c.id, $3, 'run', 'manual' FROM checks c WHERE c.id = $2::uuid RETURNING id",
  )
  .bind(p.org)
  .bind(&check)
  .bind(p.location)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 2, 0)).await;
  app
    .post(
      &format!("/runner/v1/jobs/{job}/ack"),
      &token_for(&offers, job),
      json!({}),
    )
    .await;

  let started = tokio::time::Instant::now();
  let heartbeat = app.post(
    "/runner/v1/heartbeat",
    &p.runner,
    json!({ "protocol": 5, "version": "test", "running": [job], "waitMs": 20_000, "capabilities": capabilities(&[], &[], 2, 0) }),
  );
  let delete = async {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let deleted = app
      .request(
        Method::DELETE,
        &format!("/api/v1/orgs/{}/projects/web/checks/{check}", p.slug),
        Some(&p.cookie),
        None,
      )
      .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  };
  let (beat, ()) = tokio::join!(heartbeat, delete);
  assert_eq!(beat.status, StatusCode::OK, "{}", beat.body);
  assert_eq!(beat.body["cancelled"], json!([job]));
  assert!(
    started.elapsed() < Duration::from_secs(5),
    "pushed, not found on the next heartbeat: {:?}",
    started.elapsed()
  );
  drop(p);
  pool.close().await;
}

/// An HTTP check with one retry at two locations, each with a runner.
struct Retrying {
  place: Place,
  check: Uuid,
  other: Uuid,
}

async fn retrying(pool: PgPool) -> Retrying {
  let place = place(pool).await;
  let app = &place.app;
  // The check runs from two locations, past Free's one.
  common::assign_plan_by_slug(&app.state.db, &place.slug, "team").await;
  let other = app
    .post(
      &format!("/api/v1/orgs/{}/locations", place.slug),
      &place.cookie,
      json!({ "name": "Branch office" }),
    )
    .await;
  let other: Uuid = other.body["id"].as_str().unwrap().parse().unwrap();
  let key = app.location_key(&place.cookie, &place.slug, &other.to_string()).await;
  app.register(&key, "branch-1").await;
  sqlx::query("UPDATE runners SET last_seen_at = now()")
    .execute(&app.state.db)
    .await
    .unwrap();
  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", place.slug),
      &place.cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 300, "retries": 1,
              "config": { "url": "https://example.com/health" }, "locations": [place.location, other] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  Retrying {
    check: check.body["id"].as_str().unwrap().parse().unwrap(),
    other,
    place,
  }
}

/// Claims and starts `job`, returning what the runner was handed and the
/// job's token.
async fn start(p: &Place, job: Uuid) -> (Value, String) {
  let offers = claim(&p.app, &p.runner, &capabilities(&[], &[], 4, 0)).await;
  let token = token_for(&offers, job);
  let started = p
    .app
    .post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({}))
    .await;
  assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  (started.body, token)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_lost_runner_costs_a_delivery_never_a_retry(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  let job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
     SELECT $1, c.project_id, c.id, $3, 'run', 'schedule' FROM checks c WHERE c.id = $2 RETURNING id",
  )
  .bind(p.org)
  .bind(r.check)
  .bind(p.location)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  start(p, job).await;
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  reap(&app.state).await.unwrap();
  let (state, attempt, delivery): (String, i16, i16) =
    sqlx::query_as("SELECT status, attempt, delivery FROM jobs WHERE id = $1")
      .bind(job)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!((state.as_str(), attempt, delivery), ("queued", 0, 1));

  let (handed, token) = start(p, job).await;
  assert_eq!(handed["attempt"], 0, "still the check's first attempt");
  assert_eq!(handed["delivery"], 2);
  let failed = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &token,
      json!({ "status": "failed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80, "error": "503" }),
    )
    .await;
  assert_eq!(failed.status, StatusCode::NO_CONTENT, "{}", failed.body);
  let run_attempt: i16 = sqlx::query_scalar("SELECT attempt FROM runs WHERE job_id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(run_attempt, 0);
  let retry: (i16, i16) = sqlx::query_as(
    "SELECT attempt, delivery FROM jobs WHERE check_id = $1 AND trigger = 'retry' AND status = 'queued'",
  )
  .bind(r.check)
  .fetch_one(&app.state.db)
  .await
  .expect("the check's one retry is still there to spend");
  assert_eq!(retry, (1, 0));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_platform_error_is_delivered_again_as_the_same_attempt(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  let job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
     SELECT $1, c.project_id, c.id, $3, 'run', 'schedule' FROM checks c WHERE c.id = $2 RETURNING id",
  )
  .bind(p.org)
  .bind(r.check)
  .bind(p.location)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let (_, token) = start(p, job).await;
  let lost = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &token,
      json!({ "status": "error", "cause": "platform", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 0,
              "error": "ferridriver would not start" }),
    )
    .await;
  assert_eq!(lost.status, StatusCode::NO_CONTENT, "{}", lost.body);
  let again: (Uuid, i16, i16) = sqlx::query_as(
    "SELECT location_id, attempt, delivery FROM jobs WHERE check_id = $1 AND trigger = 'retry' AND status = 'queued'",
  )
  .bind(r.check)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    again,
    (r.other, 0, 1),
    "elsewhere, as the same attempt, its delivery carried"
  );
}

async fn scheduled_job(r: &Retrying) -> Uuid {
  sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
     SELECT $1, c.project_id, c.id, $3, 'run', 'schedule' FROM checks c WHERE c.id = $2 RETURNING id",
  )
  .bind(r.place.org)
  .bind(r.check)
  .bind(r.place.location)
  .fetch_one(&r.place.app.state.db)
  .await
  .unwrap()
}

async fn count(app: &TestApp, sql: &'static str, id: Uuid) -> i64 {
  sqlx::query_scalar(sql).bind(id).fetch_one(&app.state.db).await.unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_report_sent_again_records_one_run(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  let job = scheduled_job(&r).await;
  let (_, token) = start(p, job).await;
  let report = json!({ "status": "failed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80, "error": "503" });
  let path = format!("/runner/v1/jobs/{job}/report");
  let send = || app.post(&path, &token, report.clone());

  // Both reports are past the lease check before either records: the
  // check's row is held, so each waits at the start of its recording.
  let mut hold = app.state.db.begin().await.unwrap();
  sqlx::query("SELECT 1 FROM checks WHERE id = $1 FOR UPDATE")
    .bind(r.check)
    .execute(&mut *hold)
    .await
    .unwrap();
  let release = async {
    loop {
      let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database()
           AND wait_event_type = 'Lock'
           AND query LIKE 'SELECT c.name,c.kind,c.project_id%'",
      )
      .fetch_one(&app.state.db)
      .await
      .unwrap();
      if waiting == 2 {
        break;
      }
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hold.commit().await.unwrap();
  };
  let (first, second, ()) = tokio::join!(send(), send(), release);
  assert_eq!(first.status, StatusCode::NO_CONTENT, "{}", first.body);
  assert_eq!(second.status, StatusCode::NO_CONTENT, "{}", second.body);
  let again = send().await;
  assert_eq!(
    again.status,
    StatusCode::NO_CONTENT,
    "a report whose answer was lost is taken again: {}",
    again.body
  );

  assert_eq!(count(app, "SELECT count(*) FROM runs WHERE job_id = $1", job).await, 1);
  assert_eq!(
    count(
      app,
      "SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'",
      r.check
    )
    .await,
    1,
    "one retry queued"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_report_after_the_platform_settled_the_job_is_refused(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  let job = scheduled_job(&r).await;
  let (_, token) = start(p, job).await;
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second', delivery = 3 WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  reap(&app.state).await.unwrap();
  let late = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &token,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80 }),
    )
    .await;
  assert_eq!(late.status, StatusCode::CONFLICT, "{}", late.body);
  let error: String = sqlx::query_scalar("SELECT error FROM runs WHERE job_id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(error.contains("stopped responding"), "{error}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_job_whose_stored_settings_cannot_be_read_is_not_sent(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  sqlx::query("UPDATE locations SET tls = '{\"caBundle\": 5}' WHERE id = $1")
    .bind(p.location)
    .execute(&app.state.db)
    .await
    .unwrap();
  let job = scheduled_job(&r).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 4, 0)).await;
  let started = app
    .post(
      &format!("/runner/v1/jobs/{job}/ack"),
      &token_for(&offers, job),
      json!({}),
    )
    .await;
  assert_eq!(
    started.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "not run without its location's CA: {}",
    started.body
  );
  let (error, cause): (String, String) = sqlx::query_as("SELECT error, error_cause FROM runs WHERE job_id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(cause, "platform");
  assert!(
    error.contains("the location's TLS settings could not be read"),
    "{error}"
  );

  let test = trial(app, p.org, p.location, http(), None).await;
  sqlx::query("UPDATE locations SET tls = '{}' WHERE id = $1")
    .bind(p.location)
    .execute(&app.state.db)
    .await
    .unwrap();
  sqlx::query("UPDATE jobs SET payload = payload || '{\"variables\": [\"API_TOKEN\"]}' WHERE id = $1")
    .bind(test)
    .execute(&app.state.db)
    .await
    .unwrap();
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 4, 0)).await;
  let started = app
    .post(
      &format!("/runner/v1/jobs/{test}/ack"),
      &token_for(&offers, test),
      json!({}),
    )
    .await;
  assert_eq!(
    started.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "not run without its variables: {}",
    started.body
  );
  assert_eq!(status(app, test).await, "cancelled");
}

/// Makes recording any run fail, as a database error part way through would.
async fn refuse_runs(app: &TestApp, refuse: bool) {
  let statements: &[&'static str] = if refuse {
    &[
      "CREATE FUNCTION refuse_run() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
      "CREATE TRIGGER refuse_run BEFORE INSERT ON runs FOR EACH ROW EXECUTE FUNCTION refuse_run()",
    ]
  } else {
    &["DROP TRIGGER refuse_run ON runs"]
  };
  for statement in statements {
    sqlx::query(*statement).execute(&app.state.db).await.unwrap();
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_sweep_that_cannot_record_leaves_the_job_for_the_next(pool: PgPool) {
  let r = retrying(pool).await;
  let p = &r.place;
  let app = &p.app;
  let abandoned = scheduled_job(&r).await;
  start(p, abandoned).await;
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second', delivery = 3 WHERE id = $1")
    .bind(abandoned)
    .execute(&app.state.db)
    .await
    .unwrap();
  let late: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, deadline)
     SELECT $1, c.project_id, c.id, $3, 'run', 'schedule', now() - interval '1 second' FROM checks c WHERE c.id = $2
     RETURNING id",
  )
  .bind(p.org)
  .bind(r.check)
  .bind(r.other)
  .fetch_one(&app.state.db)
  .await
  .unwrap();

  refuse_runs(app, true).await;
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, abandoned).await, "leased", "not done without its run");
  assert_eq!(status(app, late).await, "queued", "not done without its run");

  refuse_runs(app, false).await;
  reap(&app.state).await.unwrap();
  for job in [abandoned, late] {
    assert_eq!(status(app, job).await, "done");
    assert_eq!(count(app, "SELECT count(*) FROM runs WHERE job_id = $1", job).await, 1);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_missed_heartbeat_that_cannot_be_recorded_stays_due(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", p.slug),
      &p.cookie,
      json!({ "name": "Nightly backup", "kind": "heartbeat",
              "config": { "periodSeconds": 3600, "graceSeconds": 300 }, "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let check: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  sqlx::query("UPDATE heartbeat_deadlines SET deadline_at = now() - interval '1 second' WHERE check_id = $1")
    .bind(check)
    .execute(&app.state.db)
    .await
    .unwrap();

  refuse_runs(app, true).await;
  let missed = ferricheck_server::engine::scheduler::missed_heartbeats(&app.state)
    .await
    .unwrap();
  assert_eq!(missed, 0);
  let due: bool = sqlx::query_scalar("SELECT deadline_at <= now() FROM heartbeat_deadlines WHERE check_id = $1")
    .bind(check)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(due, "the miss is still to be recorded");

  refuse_runs(app, false).await;
  let missed = ferricheck_server::engine::scheduler::missed_heartbeats(&app.state)
    .await
    .unwrap();
  assert_eq!(missed, 1);
  assert_eq!(
    count(app, "SELECT count(*) FROM runs WHERE check_id = $1", check).await,
    1
  );
}

async fn upload(
  app: &TestApp,
  token: &str,
  job: Uuid,
  name: &str,
  body: Vec<u8>,
  declared: Option<u64>,
) -> (StatusCode, Value) {
  let request = Request::builder()
    .method(Method::PUT)
    .uri(format!("/runner/v1/jobs/{job}/artifacts/{name}"))
    .header(header::AUTHORIZATION, format!("Bearer {token}"))
    .header(header::CONTENT_TYPE, "application/zip")
    .header(header::CONTENT_LENGTH, declared.unwrap_or(body.len() as u64))
    .body(Body::from(body))
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let status = response.status();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn job_tokens_reach_only_their_own_job(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let mine = trial(app, p.org, p.location, http(), None).await;
  let theirs = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 4, 0)).await;
  let (token, other_token) = (token_for(&offers, mine), token_for(&offers, theirs));
  for (job, token) in [(mine, &token), (theirs, &other_token)] {
    let started = app.post(&format!("/runner/v1/jobs/{job}/ack"), token, json!({})).await;
    assert_eq!(started.status, StatusCode::OK);
  }
  let report = json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 5 });

  let (status, _) = upload(app, &token, theirs, "trace.zip", b"PK".to_vec(), None).await;
  assert_eq!(status, StatusCode::CONFLICT, "another job's artifacts");
  let crossed = app
    .post(&format!("/runner/v1/jobs/{theirs}/report"), &token, report.clone())
    .await;
  assert_eq!(crossed.status, StatusCode::CONFLICT, "another job's report");
  let crossed = app
    .post(
      &format!("/runner/v1/jobs/{theirs}/artifacts"),
      &token,
      json!({ "name": "trace.zip", "contentType": "application/zip", "size": 2 }),
    )
    .await;
  assert_eq!(crossed.status, StatusCode::CONFLICT);
  let as_runner = app
    .post(&format!("/runner/v1/jobs/{mine}/report"), &p.runner, report.clone())
    .await;
  assert_eq!(
    as_runner.status,
    StatusCode::UNAUTHORIZED,
    "a runner's own token acts on no job"
  );
  let claimed = app
    .post(
      "/runner/v1/claim",
      &token,
      json!({ "capacity": 1, "waitMs": 0, "version": "test", "protocol": 5,
              "capabilities": capabilities(&[], &[], 1, 0) }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::UNAUTHORIZED, "a job token cannot claim");
  let beat = app
    .post(
      "/runner/v1/heartbeat",
      &token,
      json!({ "protocol": 5, "version": "test", "waitMs": 0, "capabilities": capabilities(&[], &[], 1, 0) }),
    )
    .await;
  assert_eq!(beat.status, StatusCode::UNAUTHORIZED, "nor send heartbeats");

  let steps = json!([{ "title": "open", "category": "pw:api", "depth": 0, "status": "running" }]);
  app
    .request(
      Method::PUT,
      &format!("/runner/v1/jobs/{theirs}/progress"),
      Some(&token),
      Some(steps.clone()),
    )
    .await;
  app
    .request(
      Method::PUT,
      &format!("/runner/v1/jobs/{mine}/progress"),
      Some(&token),
      Some(steps),
    )
    .await;
  let progress: Vec<(Uuid, bool)> = sqlx::query_as("SELECT id, progress IS NOT NULL FROM jobs WHERE id = ANY($1)")
    .bind(vec![mine, theirs])
    .fetch_all(&app.state.db)
    .await
    .unwrap();
  assert!(
    progress.contains(&(mine, true)) && progress.contains(&(theirs, false)),
    "{progress:?}"
  );

  let done = app
    .post(&format!("/runner/v1/jobs/{mine}/report"), &token, report)
    .await;
  assert_eq!(done.status, StatusCode::NO_CONTENT, "{}", done.body);
  let (status, _) = upload(app, &token, mine, "late.zip", b"PK".to_vec(), None).await;
  assert_eq!(status, StatusCode::CONFLICT, "the token ends with the job");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn artifacts_stream_in_and_missing_or_oversize_ones_say_why(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let job = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await;
  let token = token_for(&offers, job);
  app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;

  let target = app
    .post(
      &format!("/runner/v1/jobs/{job}/artifacts"),
      &token,
      json!({ "name": "trace.zip", "contentType": "application/zip", "size": 1_000_000 }),
    )
    .await;
  assert_eq!(target.status, StatusCode::OK, "{}", target.body);
  assert!(
    target.body["presigned"].is_null(),
    "a local store takes uploads through the control plane"
  );
  let body: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
  let (status, artifact) = upload(app, &token, job, "trace.zip", body.clone(), None).await;
  assert_eq!(status, StatusCode::OK, "{artifact}");
  assert_eq!(artifact["size"], 1_000_000);
  let key = artifact["key"].as_str().unwrap();
  let stored = app.state.storage.get(key).await.unwrap().bytes().await.unwrap();
  assert_eq!(stored.as_ref(), body.as_slice());

  // Videos have a limit of their own, below this one (see the next test).
  let over = ferricheck_server::api::runner::MAX_ARTIFACT + 1;
  let refused = app
    .post(
      &format!("/runner/v1/jobs/{job}/artifacts"),
      &token,
      json!({ "name": "trace-2.zip", "contentType": "application/zip", "size": over }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("trace-2.zip is over the 512 MiB"),
    "{}",
    refused.body
  );
  let (status, _) = upload(app, &token, job, "trace-2.zip", b"tiny".to_vec(), Some(over)).await;
  assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

  let missing_key = key.replace("trace.zip", "missing.zip");
  let reported = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &token,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 5,
              "artifacts": [artifact, { "name": "missing.zip", "key": missing_key, "contentType": "application/zip", "size": 9 }] }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let result: Value = sqlx::query_scalar("SELECT result FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let names: Vec<&str> = result["artifacts"]
    .as_array()
    .unwrap()
    .iter()
    .map(|a| a["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["trace.zip"]);
  assert_eq!(result["detail"]["captureNote"], "Not uploaded: missing.zip.");
}

/// A video is held to its organization's plan, at the presign, while it
/// streams in, and when a presigned upload is reported.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn videos_past_the_plans_limit_are_refused_and_say_why(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let job = trial(app, p.org, p.location, http(), None).await;
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await;
  let token = token_for(&offers, job);
  app.post(&format!("/runner/v1/jobs/{job}/ack"), &token, json!({})).await;
  let limit = ferricheck_server::cloud::QuotaPolicy::cloud(90)
    .limits("free")
    .max_video_bytes();
  assert!(limit < ferricheck_server::api::runner::MAX_ARTIFACT);

  let artifacts = format!("/runner/v1/jobs/{job}/artifacts");
  let declare = |name: &str, size: u64| {
    app.post(
      &artifacts,
      &token,
      json!({ "name": name, "contentType": "video/webm", "size": size }),
    )
  };
  let refused = declare("video.webm", limit + 1).await;
  assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", refused.body);
  assert_eq!(
    refused.body["error"]["message"],
    "video.webm is over the 50 MiB video limit"
  );
  assert_eq!(declare("video.webm", limit).await.status, StatusCode::OK);
  let trace = app
    .post(
      &format!("/runner/v1/jobs/{job}/artifacts"),
      &token,
      json!({ "name": "trace.zip", "contentType": "application/zip", "size": limit + 1 }),
    )
    .await;
  assert_eq!(trace.status, StatusCode::OK, "other files keep the store's limit");

  let stream = |declared: u64| {
    let request = Request::builder()
      .method(Method::PUT)
      .uri(format!("/runner/v1/jobs/{job}/artifacts/video.webm"))
      .header(header::AUTHORIZATION, format!("Bearer {token}"))
      .header(header::CONTENT_TYPE, "video/webm")
      .header(header::CONTENT_LENGTH, declared)
      .body(Body::from(vec![0x1a_u8; usize::try_from(declared.min(64)).unwrap()]))
      .unwrap();
    app.router.clone().oneshot(request)
  };
  assert_eq!(stream(limit + 1).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
  let kept = stream(64).await.unwrap();
  assert_eq!(kept.status(), StatusCode::OK);
  let video: Value = serde_json::from_slice(&kept.into_body().collect().await.unwrap().to_bytes()).unwrap();

  // A presigned upload never passes through here, so the report is held to
  // the limit by the size the store holds.
  let key = video["key"].as_str().unwrap().replace("video.webm", "video-2.webm");
  app
    .state
    .storage
    .put(&key, vec![0_u8; usize::try_from(limit + 1).unwrap()].into())
    .await
    .unwrap();
  let reported = app
    .post(
      &format!("/runner/v1/jobs/{job}/report"),
      &token,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 5,
              "artifacts": [video, { "name": "video-2.webm", "key": key, "contentType": "video/webm", "size": 1 }] }),
    )
    .await;
  assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
  let result: Value = sqlx::query_scalar("SELECT result FROM jobs WHERE id = $1")
    .bind(job)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let names: Vec<&str> = result["artifacts"]
    .as_array()
    .unwrap()
    .iter()
    .map(|a| a["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["video.webm"]);
  assert_eq!(
    result["detail"]["captureNote"],
    "video-2.webm is over the 50 MiB video limit, so it was not kept."
  );
  assert!(
    app.state.storage.size(&key).await.is_err(),
    "the oversize video is deleted"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn scheduled_runs_that_cannot_start_in_time_are_recorded_as_not_run(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", p.slug),
      &p.cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 300, "retries": 2,
              "config": { "url": "https://example.com/health" }, "locations": [p.location] }),
    )
    .await;
  let check: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();

  // A scheduled job must start within one interval.
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 second' WHERE check_id = $1")
    .bind(check)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(schedule_due(&app.state).await.unwrap(), 1);
  let (job, window): (Uuid, f64) = sqlx::query_as(
    "SELECT id, extract(epoch FROM deadline - now())::float8 FROM jobs WHERE check_id = $1 AND trigger = 'schedule'",
  )
  .bind(check)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert!((295.0..=301.0).contains(&window), "{window}");

  // Offered in time but acknowledged after the deadline: it does not start.
  let offers = claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await;
  sqlx::query("UPDATE jobs SET deadline = now() - interval '1 second' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  let late = app
    .post(
      &format!("/runner/v1/jobs/{job}/ack"),
      &token_for(&offers, job),
      json!({}),
    )
    .await;
  assert_eq!(late.status, StatusCode::GONE, "{}", late.body);
  sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();
  expire_offers(&app.state).await.unwrap();
  assert!(
    claim(app, &p.runner, &capabilities(&[], &[], 1, 0)).await.is_empty(),
    "nothing past its deadline is offered"
  );

  // The next one is queued anyway, and the late one recorded as not run.
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 second' WHERE check_id = $1")
    .bind(check)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    schedule_due(&app.state).await.unwrap(),
    1,
    "a late job holds up nothing"
  );
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, job).await, "done");
  let (state, cause, error): (String, Option<String>, Option<String>) =
    sqlx::query_as("SELECT status, error_cause, error FROM runs WHERE job_id = $1")
      .bind(job)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!((state.as_str(), cause.as_deref()), ("error", Some("platform")));
  assert!(error.unwrap().starts_with("Not run"));
  let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE check_id = $1 AND trigger = 'retry'")
    .bind(check)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(retries, 0, "a run that would start late is not retried either");
  let judged: i64 = sqlx::query_scalar("SELECT count(*) FROM check_state WHERE check_id = $1")
    .bind(check)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(judged, 0, "and never judged");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn work_no_runner_can_run_is_settled_with_what_it_needs(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let firefox = trial(app, p.org, p.location, browser("firefox"), None).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", p.slug),
      &p.cookie,
      json!({ "name": "Checkout", "kind": "browser", "intervalSeconds": 900,
              "config": { "script": "test('x', async () => {})", "browser": "webkit" }, "locations": [p.location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let check: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  let run: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
     SELECT $1, c.project_id, c.id, $3, 'run', 'schedule' FROM checks c WHERE c.id = $2 RETURNING id",
  )
  .bind(p.org)
  .bind(check)
  .bind(p.location)
  .fetch_one(&app.state.db)
  .await
  .unwrap();

  // No runner here has said what it can do yet: the work waits.
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '1 minute' WHERE location_id = $1")
    .bind(p.location)
    .execute(&app.state.db)
    .await
    .unwrap();
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, firefox).await, "queued");

  let offers = claim(app, &p.runner, &capabilities(&["chromium"], &[], 4, 2)).await;
  assert!(offers.is_empty(), "neither needs Chromium: {offers:?}");
  let queue = app
    .get(
      &format!("/api/v1/orgs/{}/locations/{}/queue", p.slug, p.location),
      &p.cookie,
    )
    .await;
  assert_eq!(queue.status, StatusCode::OK, "{}", queue.body);
  let rows = queue.body["items"].as_array().unwrap();
  assert_eq!(rows.len(), 2, "{}", queue.body);
  assert!(
    rows.iter().all(|row| row["satisfiable"] == false && row["queued"] == 1),
    "{}",
    queue.body
  );
  assert!(
    rows
      .iter()
      .any(|row| row["browser"] == "webkit" && row["priority"] == 30 && row["kind"] == "run")
  );

  // Settled once the grace has passed since the runner said what it can
  // do, as well as since the work fell due.
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, firefox).await, "queued", "the runner has only just said");
  sqlx::query("UPDATE runners SET capabilities_changed_at = now() - interval '31 seconds' WHERE location_id = $1")
    .bind(p.location)
    .execute(&app.state.db)
    .await
    .unwrap();
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, firefox).await, "cancelled");
  let reason: String = sqlx::query_scalar("SELECT result->>'error' FROM jobs WHERE id = $1")
    .bind(firefox)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(reason.contains("a runner with Firefox"), "{reason}");
  let (cause, error): (Option<String>, Option<String>) =
    sqlx::query_as("SELECT error_cause, error FROM runs WHERE job_id = $1")
      .bind(run)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(cause.as_deref(), Some("platform"));
  assert!(error.unwrap().contains("WebKit"));
}

/// A runner starting again, or one whose browser failed to launch once,
/// says for a moment that it cannot run work it ran a minute before. That
/// work waits out the grace from the change, not only from falling due.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn work_waits_out_the_grace_after_its_runner_changes_what_it_can_do(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let with_chromium = capabilities(&["chromium"], &[], 4, 2);
  let without = capabilities(&[], &[], 4, 2);
  assert_eq!(claim(app, &p.runner, &with_chromium).await, Vec::<Value>::new());
  let changed: Option<chrono::DateTime<chrono::Utc>> =
    sqlx::query_scalar("SELECT capabilities_changed_at FROM runners WHERE location_id = $1")
      .bind(p.location)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert!(changed.is_some(), "its first word is a change");
  let back = |interval: &'static str| {
    let db = app.state.db.clone();
    async move {
      sqlx::query("UPDATE runners SET capabilities_changed_at = now() - $2::interval WHERE location_id = $1")
        .bind(p.location)
        .bind(interval)
        .execute(&db)
        .await
        .unwrap();
    }
  };
  back("1 hour").await;
  assert_eq!(claim(app, &p.runner, &with_chromium).await, Vec::<Value>::new());
  let unchanged: Option<chrono::DateTime<chrono::Utc>> =
    sqlx::query_scalar("SELECT capabilities_changed_at FROM runners WHERE location_id = $1")
      .bind(p.location)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert!(
    unchanged.unwrap() < chrono::Utc::now() - chrono::TimeDelta::minutes(59),
    "free slots changing is no change"
  );
  let job = trial(app, p.org, p.location, browser("chromium"), None).await;
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '1 minute' WHERE id = $1")
    .bind(job)
    .execute(&app.state.db)
    .await
    .unwrap();

  // Restarted, it has not found its browsers yet.
  assert_eq!(claim(app, &p.runner, &without).await, Vec::<Value>::new());
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, job).await, "queued", "settled at the runner's first word");
  let offers = claim(app, &p.runner, &with_chromium).await;
  assert_eq!(offered(&offers), [job], "Chromium came back and took it");

  // Had it never come back, the work is settled once the grace has passed.
  let again = trial(app, p.org, p.location, browser("chromium"), None).await;
  sqlx::query("UPDATE jobs SET scheduled_at = now() - interval '1 minute' WHERE id = $1")
    .bind(again)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(claim(app, &p.runner, &without).await, Vec::<Value>::new());
  back("31 seconds").await;
  reap(&app.state).await.unwrap();
  assert_eq!(status(app, again).await, "cancelled");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn requirements_and_priority_follow_from_the_work(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let requirements = |job: Uuid| {
    let db = app.state.db.clone();
    async move {
      sqlx::query_as::<_, (String, Option<String>, i16)>("SELECT resource, browser, priority FROM jobs WHERE id = $1")
        .bind(job)
        .fetch_one(&db)
        .await
        .unwrap()
    }
  };
  for kind in CheckKind::ALL.iter().filter(|kind| kind.needs_runner()) {
    let job = trial(
      app,
      p.org,
      p.location,
      json!({ "kind": kind.as_str(), "config": {} }),
      None,
    )
    .await;
    let (resource, browser, priority) = requirements(job).await;
    assert_eq!(resource == "browser", kind.uses_browser(), "{kind}");
    assert_eq!(browser.is_some(), kind.uses_browser(), "{kind}");
    assert_eq!(priority, 20, "a test is work a person waits on");
  }
  let firefox = trial(app, p.org, p.location, browser("firefox"), None).await;
  assert_eq!(requirements(firefox).await.1.as_deref(), Some("firefox"));
  // A session, a draft's exploration among them, needs Chromium now.
  let session: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger)
     VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'session', 'manual') RETURNING id",
  )
  .bind(p.org)
  .bind(p.location)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    requirements(session).await,
    ("browser".to_owned(), Some("chromium".to_owned()), 20)
  );

  let check = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/checks", p.slug),
      &p.cookie,
      json!({ "name": "Health", "kind": "http", "intervalSeconds": 300,
              "config": { "url": "https://example.com/health" }, "locations": [p.location] }),
    )
    .await;
  let check: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  for (trigger, expected) in [("schedule", 30), ("retry", 30), ("manual", 20), ("api", 10)] {
    let job: Uuid = sqlx::query_scalar(
      "INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger)
       SELECT $1, c.project_id, c.id, $3, 'run', $4 FROM checks c WHERE c.id = $2 RETURNING id",
    )
    .bind(p.org)
    .bind(check)
    .bind(p.location)
    .bind(trigger)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(requirements(job).await, ("cpu".to_owned(), None, expected), "{trigger}");
  }
}

/// A runner older than the current protocol is refused every job, told
/// which protocol it needs, so a verdict always comes from a runner that
/// judges it the current way.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runners_below_the_current_protocol_are_refused(pool: PgPool) {
  let p = place(pool).await;
  let app = &p.app;
  let job = trial(app, p.org, p.location, browser("chromium"), None).await;
  // A runner this old is one from before location keys, with a token of its own.
  let old = app.runner_from_before_keys(&p.location.to_string(), "old-1").await;
  let first = app
    .post(
      "/runner/v1/claim",
      &old,
      json!({ "capacity": 2, "waitMs": 0, "version": "0.1.0", "slots": 2 }),
    )
    .await;
  assert_eq!(first.status, StatusCode::UPGRADE_REQUIRED, "{}", first.body);
  let message = first.body["error"]["message"].as_str().unwrap();
  assert!(
    message.starts_with("this runner speaks runner protocol 1, and this control plane needs 5."),
    "{message}"
  );
  assert!(message.contains("Upgrade it to"), "{message}");
  let older = app
    .post(
      "/runner/v1/claim",
      &old,
      json!({ "capacity": 2, "waitMs": 0, "version": "0.1.0", "protocol": 4,
              "capabilities": capabilities(&["chromium"], &[], 2, 1) }),
    )
    .await;
  assert_eq!(older.status, StatusCode::UPGRADE_REQUIRED, "{}", older.body);
  assert!(
    older.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("runner protocol 4"),
    "{}",
    older.body
  );
  let beat = app
    .post(
      "/runner/v1/heartbeat",
      &old,
      json!({ "version": "0.1.0", "protocol": 4, "running": [], "waitMs": 0,
              "capabilities": capabilities(&["chromium"], &[], 2, 1) }),
    )
    .await;
  assert_eq!(beat.status, StatusCode::UPGRADE_REQUIRED, "{}", beat.body);
  assert_eq!(status(app, job).await, "queued", "nothing was handed out");
  let stored: (Option<Value>, i16) =
    sqlx::query_as("SELECT capabilities, protocol FROM runners WHERE location_id = $1 AND name = 'old-1'")
      .bind(p.location)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(stored, (None, 1), "a refused runner is not recorded as calling in");

  let plain = json!({ "kind": "browser",
                      "config": { "script": "await page.goto('https://example.com/');", "style": "script" } });
  let script = trial(app, p.org, p.location, plain, None).await;
  let offers = claim(app, &p.runner, &capabilities(&["chromium"], &[], 4, 2)).await;
  let token = token_for(&offers, script);
  let started = app
    .post(&format!("/runner/v1/jobs/{script}/ack"), &token, json!({}))
    .await;
  assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  assert_eq!(started.body["task"]["config"]["style"], "script", "{}", started.body);
}
