#![cfg(test)]

//! The life of a location and its runners: one status vocabulary computed
//! on the server, connection history, pausing a runner or a location, the
//! soft delete that keeps history and refuses while a check runs only
//! there, the alert for a location whose runners never connected, and the
//! events that keep the web app live.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::TestApp;
use ferricheck_server::engine::locations::check_locations;
use ferricheck_server::engine::scheduler::schedule_due;
use ferricheck_server::events::EventKind;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  project: String,
  location: Uuid,
  runner: String,
}

/// A location with a runner from before location keys, which, unlike one
/// that registers, can exist without having called in yet; the runners
/// that join with a key have tests of their own below.
async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  // Checks here run from two locations, past Free's one.
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&slug)
    .execute(&app.state.db)
    .await
    .unwrap();
  let project = app.project(&cookie, &slug).await;
  let location = app.new_location(&cookie, &slug).await;
  let runner = app.runner_from_before_keys(&location, "runner-1").await;
  let org = sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Place {
    app,
    cookie,
    slug,
    org,
    project,
    location: location.parse().unwrap(),
    runner,
  }
}

fn capabilities() -> Value {
  json!({
    "kinds": ["run", "trial"], "browsers": [], "browsersProbed": true, "os": "linux", "arch": "x86_64",
    "slots": { "cpu": { "total": 4, "free": 4 }, "browser": { "total": 0, "free": 0 } },
    "labels": [], "isolation": "process",
  })
}

impl Place {
  fn path(&self, rest: &str) -> String {
    common::org_path(&self.slug, rest)
  }

  async fn get(&self, rest: &str) -> common::Response {
    self.app.get(&self.path(rest), &self.cookie).await
  }

  async fn send(&self, method: Method, rest: &str, body: Option<Value>) -> common::Response {
    self
      .app
      .request(method, &self.path(rest), Some(&self.cookie), body)
      .await
  }

  async fn location(&self) -> Value {
    let location = self.get(&format!("locations/{}", self.location)).await;
    assert_eq!(location.status, StatusCode::OK, "{}", location.body);
    location.body
  }

  async fn runners(&self, revoked: bool) -> Vec<Value> {
    let runners = self
      .get(&format!("locations/{}/runners?revoked={revoked}", self.location))
      .await;
    assert_eq!(runners.status, StatusCode::OK, "{}", runners.body);
    runners.body["items"].as_array().unwrap().clone()
  }

  /// Offers the runner gets from one claim.
  async fn claim(&self, token: &str) -> Vec<Value> {
    let claimed = self
      .app
      .post(
        "/runner/v1/claim",
        token,
        json!({ "capacity": 4, "waitMs": 0, "version": "0.1.0", "protocol": 5, "capabilities": capabilities() }),
      )
      .await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    claimed.body["offers"].as_array().cloned().unwrap_or_default()
  }

  async fn check(&self, name: &str, locations: &[Uuid]) -> Uuid {
    let check = self
      .app
      .post(
        &self.path("checks"),
        &self.cookie,
        json!({ "name": name, "kind": "http", "intervalSeconds": 300,
                "config": { "url": "https://example.com/health" }, "locations": locations }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    check.body["id"].as_str().unwrap().parse().unwrap()
  }

  /// A test of a definition queued at the location, as the API queues one.
  async fn trial(&self) -> Uuid {
    sqlx::query_scalar(
      "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, scheduled_at)
       VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb, 'timeoutMs', 10000),
               now() - interval '1 second')
       RETURNING id",
    )
    .bind(self.org)
    .bind(self.location)
    .bind(json!({ "kind": "http", "config": { "url": "https://example.com/health" } }))
    .fetch_one(&self.app.state.db)
    .await
    .unwrap()
  }

  async fn job_status(&self, job: Uuid) -> String {
    sqlx::query_scalar!("SELECT status FROM jobs WHERE id = $1", job)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap()
  }

  /// A shared location every organization may run checks from.
  async fn shared(&self) -> Uuid {
    sqlx::query_scalar!("INSERT INTO locations (slug, name) VALUES ('shared', 'Shared') RETURNING id")
      .fetch_one(&self.app.state.db)
      .await
      .unwrap()
  }

  /// Makes every runner here read as last heard from `ago`.
  async fn silent_for(&self, ago: &str) {
    sqlx::query("UPDATE runners SET last_seen_at = now() - $2::interval WHERE location_id = $1")
      .bind(self.location)
      .bind(ago)
      .execute(&self.app.state.db)
      .await
      .unwrap();
  }
}

impl Place {
  /// A location key here, and its token.
  async fn key(&self, name: &str, labels: &[&str]) -> (String, String) {
    let created = self
      .send(
        Method::POST,
        &format!("locations/{}/keys", self.location),
        Some(json!({ "name": name, "labels": labels })),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    (
      created.body["key"]["id"].as_str().unwrap().to_owned(),
      created.body["token"].as_str().unwrap().to_owned(),
    )
  }

  async fn keys(&self) -> Vec<Value> {
    let keys = self.get(&format!("locations/{}/keys", self.location)).await;
    assert_eq!(keys.status, StatusCode::OK, "{}", keys.body);
    keys.body["items"].as_array().unwrap().clone()
  }

  /// A process registering with `key` as `instance`, the way a runner does.
  async fn register(&self, key: &str, instance: Uuid, hostname: &str) -> common::Response {
    self
      .app
      .post(
        "/runner/v1/register",
        key,
        json!({ "instance": instance, "hostname": hostname, "version": "0.1.0", "protocol": 5,
                "capabilities": capabilities() }),
      )
      .await
  }

  /// Registers and returns the runner's id and session token.
  async fn joined(&self, key: &str, instance: Uuid, hostname: &str) -> (String, String) {
    let registered = self.register(key, instance, hostname).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    (
      registered.body["runnerId"].as_str().unwrap().to_owned(),
      registered.body["sessionToken"].as_str().unwrap().to_owned(),
    )
  }

  async fn claim_as(&self, token: &str) -> common::Response {
    self
      .app
      .post(
        "/runner/v1/claim",
        token,
        json!({ "capacity": 4, "waitMs": 0, "version": "0.1.0", "protocol": 5, "capabilities": capabilities() }),
      )
      .await
  }

  async fn heartbeat_as(&self, token: &str) -> common::Response {
    self
      .app
      .post(
        "/runner/v1/heartbeat",
        token,
        json!({ "version": "0.1.0", "protocol": 5, "running": [], "waitMs": 0, "capabilities": capabilities() }),
      )
      .await
  }

  async fn runner(&self, id: &str) -> common::Response {
    self.get(&format!("runners/{id}")).await
  }
}

fn offered(offers: &[Value]) -> Vec<Uuid> {
  offers
    .iter()
    .map(|o| o["id"].as_str().unwrap().parse().unwrap())
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn status_reads_never_connected_then_online_then_offline_for_the_location_and_its_runner(pool: PgPool) {
  let p = place(pool).await;
  let location = p.location().await;
  assert_eq!(location["status"], "never_connected");
  assert_eq!(location["attention"], false, "being set up is not a problem");
  assert_eq!(p.runners(false).await[0]["status"], "never_connected");

  p.claim(&p.runner).await;
  let location = p.location().await;
  assert_eq!(location["status"], "online");
  assert_eq!(location["runnersOnline"], 1);
  let runner = &p.runners(false).await[0];
  assert_eq!(runner["status"], "online");
  assert!(runner["connectedAt"].is_string(), "{runner}");
  let id = runner["id"].as_str().unwrap().to_owned();
  let connections = p.get(&format!("runners/{id}/connections")).await;
  assert_eq!(connections.body["items"].as_array().unwrap().len(), 1);
  assert!(connections.body["items"][0]["disconnectedAt"].is_null());

  // A second call while connected opens no second connection.
  p.claim(&p.runner).await;
  let connections = p.get(&format!("runners/{id}/connections")).await;
  assert_eq!(connections.body["items"].as_array().unwrap().len(), 1);

  // Online means heard from within two minutes.
  p.silent_for("119 seconds").await;
  assert_eq!(p.location().await["status"], "online");
  p.silent_for("121 seconds").await;
  let location = p.location().await;
  assert_eq!(location["status"], "offline");
  assert_eq!(location["attention"], true, "its offline alert is on");
  assert_eq!(
    p.runners(false).await[0]["status"],
    "lost",
    "silent without saying goodbye"
  );
  p.send(
    Method::PATCH,
    &format!("locations/{}", p.location),
    Some(json!({ "offlineAlertMinutes": null })),
  )
  .await;
  assert_eq!(
    p.location().await["attention"],
    false,
    "nothing runs here and its alert is off"
  );

  // The health loop closes the connection at the time it was last heard from.
  check_locations(&p.app.state).await.unwrap();
  let connections = p.get(&format!("runners/{id}/connections")).await;
  let closed = &connections.body["items"][0];
  assert!(closed["disconnectedAt"].is_string(), "{closed}");

  // An offline location is a problem once a check runs there.
  p.check("Intranet", &[p.location]).await;
  assert_eq!(p.location().await["attention"], true);

  // Calling in again starts a new connection.
  p.claim(&p.runner).await;
  let connections = p.get(&format!("runners/{id}/connections")).await;
  assert_eq!(connections.body["items"].as_array().unwrap().len(), 2);
  assert!(connections.body["onlineShare7d"].as_f64().is_some());
  let location = p.location().await;
  assert_eq!(location["status"], "online");
  assert_eq!(location["attention"], false);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_paused_runner_takes_no_work_and_keeps_its_leases_until_resumed(pool: PgPool) {
  let p = place(pool).await;
  let runner = p.runners(false).await[0]["id"].as_str().unwrap().to_owned();
  let held = p.trial().await;
  let offers = p.claim(&p.runner).await;
  assert_eq!(offered(&offers), vec![held]);
  let token = offers[0]["token"].as_str().unwrap().to_owned();
  let acked = p
    .app
    .post(&format!("/runner/v1/jobs/{held}/ack"), &token, json!({}))
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);

  let paused = p
    .send(
      Method::PATCH,
      &format!("runners/{runner}"),
      Some(json!({ "paused": true })),
    )
    .await;
  assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  assert_eq!(paused.body["status"], "paused");

  let waiting = p.trial().await;
  assert!(
    p.claim(&p.runner).await.is_empty(),
    "a paused runner is offered nothing"
  );
  // It stays connected and keeps what it holds.
  let beat = p
    .app
    .post(
      "/runner/v1/heartbeat",
      &p.runner,
      json!({ "protocol": 5, "version": "0.1.0", "running": [held], "waitMs": 0, "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(beat.status, StatusCode::OK, "{}", beat.body);
  assert_eq!(beat.body["cancelled"], json!([]), "its lease was renewed");
  assert_eq!(p.job_status(held).await, "leased");
  assert_eq!(p.job_status(waiting).await, "queued");

  let renamed = p
    .send(
      Method::PATCH,
      &format!("runners/{runner}"),
      Some(json!({ "name": "office-1" })),
    )
    .await;
  assert_eq!(renamed.body["name"], "office-1");
  assert_eq!(renamed.body["status"], "paused", "renaming leaves it paused");

  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "paused": false })),
  )
  .await;
  assert_eq!(offered(&p.claim(&p.runner).await), vec![waiting]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_paused_location_skips_scheduled_runs_and_refuses_work_asked_for_there(pool: PgPool) {
  let p = place(pool).await;
  let shared = p.shared().await;
  let only_here = p.check("Intranet", &[p.location]).await;
  let both = p.check("Gateway", &[p.location, shared]).await;
  let waiting = p.trial().await;

  let paused = p
    .send(
      Method::PATCH,
      &format!("locations/{}", p.location),
      Some(json!({ "paused": true })),
    )
    .await;
  assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  assert_eq!(paused.body["status"], "paused");
  assert!(paused.body["pausedAt"].is_string());
  assert_eq!(p.job_status(waiting).await, "cancelled", "queued work is called off");

  // The schedule moves on and queues nothing here; the shared location runs.
  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '1 second'")
    .execute(&p.app.state.db)
    .await
    .unwrap();
  schedule_due(&p.app.state).await.unwrap();
  let queued: Vec<Uuid> = sqlx::query_scalar("SELECT location_id FROM jobs WHERE status = 'queued' AND kind = 'run'")
    .fetch_all(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(queued, vec![shared]);
  let ahead: bool = sqlx::query_scalar("SELECT bool_and(next_run_at > now()) FROM schedules WHERE location_id = $1")
    .bind(p.location)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert!(ahead, "a skipped turn still moves the schedule on");

  // Asked for here, work is refused; run from every location, a check
  // skips this one.
  let refused = p.send(Method::POST, &format!("checks/{only_here}/run"), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "location_paused");
  let named = p
    .send(
      Method::POST,
      &format!("checks/{both}/run"),
      Some(json!({ "locations": [p.location] })),
    )
    .await;
  assert_eq!(named.body["error"]["code"], "location_paused");
  let elsewhere = p.send(Method::POST, &format!("checks/{both}/run"), None).await;
  assert_eq!(elsewhere.status, StatusCode::ACCEPTED, "{}", elsewhere.body);
  assert_eq!(elsewhere.body["jobs"].as_array().unwrap().len(), 1);
  let test = p
    .send(
      Method::POST,
      "checks/test",
      Some(json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": p.location })),
    )
    .await;
  assert_eq!(test.body["error"]["code"], "location_paused", "{}", test.body);

  // Its runner stays connected and is offered nothing.
  let trial = p.trial().await;
  assert!(
    p.claim(&p.runner).await.is_empty(),
    "a paused location's runner is offered nothing"
  );
  let resumed = p
    .send(
      Method::PATCH,
      &format!("locations/{}", p.location),
      Some(json!({ "paused": false })),
    )
    .await;
  assert_eq!(resumed.body["status"], "online");
  assert_eq!(offered(&p.claim(&p.runner).await), vec![trial]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deleting_a_location_is_refused_while_a_check_runs_only_there(pool: PgPool) {
  let p = place(pool).await;
  let shared = p.shared().await;
  p.check("Intranet login", &[p.location]).await;
  p.check("VPN gateway", &[p.location]).await;
  let both = p.check("Status API", &[p.location, shared]).await;

  let location = p.location().await;
  assert_eq!(location["checks"], 3);
  assert_eq!(location["exclusiveChecks"], 2);
  let checks = p.get(&format!("locations/{}/checks", p.location)).await;
  let names: Vec<(&str, bool)> = checks.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| (c["name"].as_str().unwrap(), c["exclusive"].as_bool().unwrap()))
    .collect();
  assert_eq!(
    names,
    vec![("Intranet login", true), ("VPN gateway", true), ("Status API", false)]
  );

  let refused = p.send(Method::DELETE, &format!("locations/{}", p.location), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  let message = refused.body["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("2 checks run only here: Intranet login, VPN gateway"),
    "{message}"
  );
  assert_eq!(p.location().await["status"], "never_connected", "nothing changed");
  let still: i64 = sqlx::query_scalar("SELECT count(*) FROM check_locations WHERE check_id = $1")
    .bind(both)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(still, 2);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_deleted_location_keeps_its_history_frees_its_slug_and_stops_its_runners(pool: PgPool) {
  let p = place(pool).await;
  let shared = p.shared().await;
  let check = p.check("Status API", &[p.location, shared]).await;
  p.claim(&p.runner).await;
  sqlx::query(
    "INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram)
     VALUES ($1, $2, date_trunc('hour', now()), 12, 1, 0, 1200, '{}')",
  )
  .bind(check)
  .bind(p.location)
  .execute(&p.app.state.db)
  .await
  .unwrap();
  let project: Uuid = p.project.parse().unwrap();
  sqlx::query(
    "WITH s AS (INSERT INTO suites (org_id, project_id, source, name) VALUES ($1, $2, 'cli', 'cli') RETURNING id)
     INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, suite_id, total)
     SELECT $1, $2, $3, 'test', 'm', 'l', s.id, 0 FROM s",
  )
  .bind(p.org)
  .bind(project)
  .bind(p.location)
  .execute(&p.app.state.db)
  .await
  .unwrap();
  let waiting = p.trial().await;

  let deleted = p.send(Method::DELETE, &format!("locations/{}", p.location), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);

  let history: (i64, i64) = sqlx::query_as(
    "SELECT (SELECT count(*) FROM check_stats_hourly WHERE location_id = $1),
            (SELECT count(*) FROM suite_runs WHERE location_id = $1)",
  )
  .bind(p.location)
  .fetch_one(&p.app.state.db)
  .await
  .unwrap();
  assert_eq!(history, (1, 1), "reports and suite runs still name it");
  assert_eq!(p.job_status(waiting).await, "cancelled");

  let check = p.get(&format!("checks/{check}")).await;
  assert_eq!(check.body["locations"], json!([shared]), "{}", check.body);
  let listed = p.get("locations").await;
  assert!(
    !listed.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|l| l["id"] == p.location.to_string()),
    "gone from every list"
  );
  let named = p.get("locations?deleted=true").await;
  let kept = named.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|l| l["id"] == p.location.to_string())
    .unwrap();
  assert!(kept["deletedAt"].is_string(), "history can still name it");
  assert_eq!(
    p.get(&format!("locations/{}", p.location)).await.status,
    StatusCode::NOT_FOUND
  );

  let refused = p
    .app
    .post(
      "/runner/v1/claim",
      &p.runner,
      json!({ "capacity": 1, "waitMs": 0, "version": "0.1.0", "protocol": 5, "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::GONE, "its runners are told to stop");
  assert_eq!(refused.body["error"]["message"], "the runner's location was deleted");

  let again = p
    .app
    .post(&p.path("locations"), &p.cookie, json!({ "name": "Office" }))
    .await;
  assert_eq!(again.status, StatusCode::CREATED, "{}", again.body);
  assert_eq!(again.body["slug"], "office", "the slug is free again");

  // A stray hard delete fails rather than erasing the history.
  let erased = sqlx::query("DELETE FROM locations WHERE id = $1")
    .bind(p.location)
    .execute(&p.app.state.db)
    .await;
  assert!(erased.is_err());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_removed_runner_stays_listed_as_removed(pool: PgPool) {
  let p = place(pool).await;
  p.claim(&p.runner).await;
  let runner = p.runners(false).await[0]["id"].as_str().unwrap().to_owned();
  let revoked = p.send(Method::DELETE, &format!("runners/{runner}"), None).await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  assert!(p.runners(false).await.is_empty(), "the default list keeps its shape");
  let listed = p.runners(true).await;
  assert_eq!(listed.len(), 1);
  assert_eq!(listed[0]["status"], "removed");
  assert_eq!(listed[0]["online"], false);
  let one = p.get(&format!("runners/{runner}")).await;
  assert_eq!(one.body["status"], "removed");
  let refused = p
    .send(
      Method::PATCH,
      &format!("runners/{runner}"),
      Some(json!({ "paused": true })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::CONFLICT);
  let connections = p.get(&format!("runners/{runner}/connections")).await;
  assert!(connections.body["items"][0]["disconnectedAt"].is_string());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_location_whose_runners_never_connected_alerts_once_checks_run_there(pool: PgPool) {
  let p = place(pool).await;
  sqlx::query(
    "UPDATE locations SET offline_alert_minutes = 10, created_at = now() - interval '11 minutes' WHERE id = $1",
  )
  .bind(p.location)
  .execute(&p.app.state.db)
  .await
  .unwrap();
  check_locations(&p.app.state).await.unwrap();
  assert!(
    p.location().await["offlineSince"].is_null(),
    "with no check here it is still being set up"
  );

  p.check("Intranet", &[p.location]).await;
  assert_eq!(check_locations(&p.app.state).await.unwrap(), 1);
  let location = p.location().await;
  assert_eq!(location["status"], "never_connected");
  assert!(location["offlineSince"].is_string());
  assert_eq!(location["attention"], true);
  let title: String =
    sqlx::query_scalar("SELECT payload->>'title' FROM notifications WHERE org_id = $1 AND event = 'location.offline'")
      .bind(p.org)
      .fetch_one(&p.app.state.db)
      .await
      .unwrap();
  assert_eq!(
    title,
    "No runner has ever connected to Office, so the 1 check there has never run."
  );
  assert_eq!(check_locations(&p.app.state).await.unwrap(), 0, "reported once");

  p.claim(&p.runner).await;
  assert_eq!(check_locations(&p.app.state).await.unwrap(), 1, "the recovery");
  assert!(p.location().await["offlineSince"].is_null());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_paused_location_is_not_reported_offline(pool: PgPool) {
  let p = place(pool).await;
  p.check("Intranet", &[p.location]).await;
  p.claim(&p.runner).await;
  sqlx::query("UPDATE locations SET offline_alert_minutes = 2 WHERE id = $1")
    .bind(p.location)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  p.send(
    Method::PATCH,
    &format!("locations/{}", p.location),
    Some(json!({ "paused": true })),
  )
  .await;
  p.silent_for("1 hour").await;
  assert_eq!(check_locations(&p.app.state).await.unwrap(), 0);
  let location = p.location().await;
  assert_eq!(location["status"], "paused");
  assert_eq!(location["attention"], false);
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
async fn runner_and_location_changes_reach_the_web_app_as_events(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = listening(connect).await;
  let p = place(pool).await;
  ferricheck_server::engine::spawn_hub(&p.app.state);
  let mut events = p.app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(
      &p.app.state.db,
      p.org,
      None,
      EventKind::ConfigUpdated,
      json!({ "ping": true }),
    )
    .await
    .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  let mut next = async || loop {
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
      .await
      .expect("an event")
      .unwrap();
    if event.data.get("ping").is_none() {
      return (event.kind, event.data["change"].as_str().unwrap_or_default().to_owned());
    }
  };

  let key = p.app.location_key(&p.cookie, &p.slug, &p.location.to_string()).await;
  assert_eq!(next().await, (EventKind::LocationUpdated, "key_created".to_owned()));
  let token = p.app.register(&key, "office-2").await;
  assert_eq!(next().await, (EventKind::RunnerUpdated, "registered".to_owned()));
  assert_eq!(next().await, (EventKind::RunnerUpdated, "connected".to_owned()));
  p.claim(&token).await;
  let runner: Uuid = sqlx::query_scalar!("SELECT id FROM runners WHERE name = 'office-2'")
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "paused": true })),
  )
  .await;
  assert_eq!(next().await, (EventKind::RunnerUpdated, "paused".to_owned()));
  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "name": "office-two" })),
  )
  .await;
  assert_eq!(next().await, (EventKind::RunnerUpdated, "renamed".to_owned()));
  p.silent_for("3 minutes").await;
  check_locations(&p.app.state).await.unwrap();
  assert_eq!(next().await, (EventKind::RunnerUpdated, "disconnected".to_owned()));
  p.send(Method::DELETE, &format!("runners/{runner}"), None).await;
  assert_eq!(next().await, (EventKind::RunnerUpdated, "removed".to_owned()));

  p.send(
    Method::PATCH,
    &format!("locations/{}", p.location),
    Some(json!({ "paused": true })),
  )
  .await;
  assert_eq!(next().await, (EventKind::LocationUpdated, "paused".to_owned()));
  p.send(Method::DELETE, &format!("locations/{}", p.location), None).await;
  assert_eq!(next().await, (EventKind::LocationUpdated, "deleted".to_owned()));
}

/// Runners join with a location key; adding one by hand with a token of
/// its own is gone from the API and its document, while a runner that has
/// such a token from before keeps working.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_runner_is_no_longer_added_by_hand(pool: PgPool) {
  let p = place(pool).await;
  let added = p
    .send(
      Method::POST,
      &format!("locations/{}/runners", p.location),
      Some(json!({ "name": "office-2" })),
    )
    .await;
  assert_eq!(added.status, StatusCode::METHOD_NOT_ALLOWED, "{}", added.body);
  let doc = serde_json::to_value(ferricheck_server::api::openapi()).unwrap();
  let runners = &doc["paths"]["/api/v1/orgs/{org}/locations/{id}/runners"];
  assert!(runners["get"].is_object(), "the list stays");
  assert!(runners["post"].is_null(), "{runners}");

  let token = p.app.runner_from_before_keys(&p.location.to_string(), "office-1").await;
  p.claim(&token).await;
  let names: Vec<String> = p
    .runners(false)
    .await
    .iter()
    .map(|runner| runner["name"].as_str().unwrap().to_owned())
    .collect();
  assert!(names.contains(&"office-1".to_owned()), "{names:?}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_process_with_a_key_registers_as_a_runner_of_its_own(pool: PgPool) {
  let p = place(pool).await;
  let (key, token) = p.key("k8s-prod", &["gpu", "region:eu"]).await;
  assert!(token.starts_with("fcl_"));
  let keys = p.keys().await;
  assert_eq!(keys.len(), 1);
  assert_eq!(keys[0]["lastFour"], token[token.len() - 4..]);
  assert_eq!(keys[0]["labels"], json!(["gpu", "region:eu"]));
  assert_eq!(keys[0]["createdBy"], "Salama");
  assert!(keys[0]["lastUsedAt"].is_null());
  assert!(keys[0].get("token").is_none(), "shown once");

  let (pod_a, pod_b) = (Uuid::now_v7(), Uuid::now_v7());
  let registered = p.register(&token, pod_a, "office-1").await;
  assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
  let first = registered.body["runnerId"].as_str().unwrap().to_owned();
  let session = registered.body["sessionToken"].as_str().unwrap().to_owned();
  assert!(session.starts_with("fcs_"));
  assert_eq!(registered.body["sessionTtlMs"], 600_000);

  let (again, renewed) = p.joined(&token, pod_a, "office-1").await;
  assert_eq!(again, first, "the same instance is the same runner");
  assert_eq!(
    p.claim_as(&session).await.status,
    StatusCode::UNAUTHORIZED,
    "registering again replaces the session"
  );
  assert_eq!(p.claim_as(&renewed).await.status, StatusCode::OK);
  let (second, _) = p.joined(&token, pod_b, "office-2").await;
  assert_ne!(second, first, "another instance is another runner");

  let runner = p.runner(&first).await.body;
  assert_eq!(runner["name"], "office-1", "named after its host");
  assert_eq!(runner["hostname"], "office-1");
  assert_eq!(runner["registered"], true);
  assert_eq!(runner["keyId"], key);
  assert_eq!(runner["keyName"], "k8s-prod");
  assert_eq!(runner["status"], "online");
  assert_eq!(
    runner["capabilities"]["labels"],
    json!(["gpu", "region:eu"]),
    "the key's labels are merged into the runner's"
  );

  let location = p.location().await;
  assert_eq!(
    location["runnersTotal"], 3,
    "two processes and the runner added by hand"
  );
  assert_eq!(location["runnersOnline"], 2);
  assert_eq!(location["keys"], 1);
  let keys = p.keys().await;
  assert_eq!(keys[0]["runners"], 2);
  assert!(keys[0]["lastUsedAt"].is_string());

  // A job needing a key's label goes to a runner that joined with it.
  let job = p.trial().await;
  sqlx::query("UPDATE jobs SET labels = '{gpu}' WHERE id = $1")
    .bind(job)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  assert!(
    p.claim(&p.runner).await.is_empty(),
    "the runner added by hand lacks the label"
  );
  let claimed = p.claim_as(&renewed).await;
  assert_eq!(
    offered(claimed.body["offers"].as_array().unwrap()),
    vec![job],
    "{}",
    claimed.body
  );

  let unknown = p.register("fcl_unknown", Uuid::now_v7(), "office-3").await;
  assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
  let old = p
    .app
    .post(
      "/runner/v1/register",
      &token,
      json!({ "instance": Uuid::now_v7(), "hostname": "office-3", "version": "0.1.0", "protocol": 4,
              "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(old.status, StatusCode::UPGRADE_REQUIRED, "{}", old.body);
  assert!(
    old.body["error"]["message"].as_str().unwrap().contains("needs 5"),
    "{}",
    old.body
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_session_expires_without_heartbeats_and_a_heartbeat_renews_it(pool: PgPool) {
  let p = place(pool).await;
  let (_, key) = p.key("default", &[]).await;
  let instance = Uuid::now_v7();
  let (runner, session) = p.joined(&key, instance, "office-1").await;

  let beat = p.heartbeat_as(&session).await;
  assert_eq!(beat.status, StatusCode::OK, "{}", beat.body);
  assert!(beat.body.get("session").is_none(), "a fresh session is kept");

  // Less than half its life left: the heartbeat hands over the next one.
  sqlx::query("UPDATE runners SET session_expires_at = now() + interval '4 minutes' WHERE id = $1::uuid")
    .bind(&runner)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  let beat = p.heartbeat_as(&session).await;
  let next = beat.body["session"]["token"].as_str().unwrap().to_owned();
  assert!(next.starts_with("fcs_"));
  assert_ne!(next, session);
  assert_eq!(beat.body["session"]["ttlMs"], 600_000);
  assert_eq!(
    p.claim_as(&session).await.status,
    StatusCode::OK,
    "a claim sent with the old one still goes through"
  );
  assert_eq!(p.claim_as(&next).await.status, StatusCode::OK);

  // Ten minutes without a heartbeat.
  sqlx::query(
    "UPDATE runners SET session_expires_at = now() - interval '1 second',
                        previous_session_expires_at = now() - interval '1 second' WHERE id = $1::uuid",
  )
  .bind(&runner)
  .execute(&p.app.state.db)
  .await
  .unwrap();
  assert_eq!(p.claim_as(&next).await.status, StatusCode::UNAUTHORIZED);
  assert_eq!(p.heartbeat_as(&next).await.status, StatusCode::UNAUTHORIZED);
  let (again, fresh) = p.joined(&key, instance, "office-1").await;
  assert_eq!(again, runner, "registering again keeps the runner");
  assert_eq!(p.claim_as(&fresh).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_removed_runner_and_a_deleted_location_are_told_to_stop(pool: PgPool) {
  let p = place(pool).await;
  let (_, key) = p.key("default", &[]).await;
  let instance = Uuid::now_v7();
  let (runner, session) = p.joined(&key, instance, "office-1").await;

  let removed = p.send(Method::DELETE, &format!("runners/{runner}"), None).await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT);
  for refused in [p.claim_as(&session).await, p.heartbeat_as(&session).await] {
    assert_eq!(refused.status, StatusCode::GONE, "{}", refused.body);
    assert_eq!(
      refused.body["error"]["message"],
      "the runner was removed from its location"
    );
  }
  assert_eq!(p.runner(&runner).await.body["status"], "removed");

  // Its key still works, so the process can come back, as a new runner.
  let (back, session) = p.joined(&key, instance, "office-1").await;
  assert_ne!(back, runner);
  assert_eq!(p.claim_as(&session).await.status, StatusCode::OK);

  let deleted = p.send(Method::DELETE, &format!("locations/{}", p.location), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let refused = p.heartbeat_as(&session).await;
  assert_eq!(refused.status, StatusCode::GONE);
  assert_eq!(refused.body["error"]["message"], "the runner's location was deleted");
  let refused = p.register(&key, Uuid::now_v7(), "office-2").await;
  assert_eq!(refused.status, StatusCode::GONE);
  assert_eq!(refused.body["error"]["message"], "the key's location was deleted");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn revoking_a_key_blocks_registering_and_can_disconnect_its_runners(pool: PgPool) {
  let p = place(pool).await;
  let (old, old_token) = p.key("old", &[]).await;
  let (leaked, leaked_token) = p.key("leaked", &[]).await;
  let (_, kept) = p.joined(&old_token, Uuid::now_v7(), "office-1").await;
  let (gone, cut) = p.joined(&leaked_token, Uuid::now_v7(), "office-2").await;

  // Rotation: revoked, its runners keep working.
  let revoked = p
    .send(Method::DELETE, &format!("locations/{}/keys/{old}", p.location), None)
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  assert_eq!(p.claim_as(&kept).await.status, StatusCode::OK);
  let refused = p.register(&old_token, Uuid::now_v7(), "office-3").await;
  assert_eq!(refused.status, StatusCode::GONE);
  assert_eq!(refused.body["error"]["message"], "the location key was revoked");

  // A leak: its runners go too.
  let revoked = p
    .send(
      Method::DELETE,
      &format!("locations/{}/keys/{leaked}?disconnect=true", p.location),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  let refused = p.claim_as(&cut).await;
  assert_eq!(refused.status, StatusCode::GONE);
  assert_eq!(
    refused.body["error"]["message"],
    "the key the runner joined with was revoked"
  );
  assert_eq!(p.runner(&gone).await.body["status"], "removed");
  assert!(p.keys().await.is_empty(), "revoked keys leave the list");
  assert_eq!(
    p.send(Method::DELETE, &format!("locations/{}/keys/{old}", p.location), None)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_expired_key_registers_no_one(pool: PgPool) {
  let p = place(pool).await;
  let past = p
    .send(
      Method::POST,
      &format!("locations/{}/keys", p.location),
      Some(json!({ "name": "late", "expiresAt": "2020-01-01T00:00:00Z" })),
    )
    .await;
  assert_eq!(past.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", past.body);
  let bad = p
    .send(
      Method::POST,
      &format!("locations/{}/keys", p.location),
      Some(json!({ "name": "loud", "labels": ["GPU"] })),
    )
    .await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.body);

  let created = p
    .send(
      Method::POST,
      &format!("locations/{}/keys", p.location),
      Some(json!({ "name": "short-lived", "expiresAt": "2099-01-01T00:00:00Z" })),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["key"]["expiresAt"], "2099-01-01T00:00:00Z");
  let token = created.body["token"].as_str().unwrap().to_owned();
  let (_, session) = p.joined(&token, Uuid::now_v7(), "office-1").await;
  sqlx::query("UPDATE location_keys SET expires_at = now() - interval '1 second'")
    .execute(&p.app.state.db)
    .await
    .unwrap();
  let refused = p.register(&token, Uuid::now_v7(), "office-2").await;
  assert_eq!(refused.status, StatusCode::GONE);
  assert_eq!(refused.body["error"]["message"], "the location key has expired");
  assert_eq!(
    p.claim_as(&session).await.status,
    StatusCode::OK,
    "runners that already joined keep working"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn registered_runners_long_offline_are_pruned_and_runners_added_by_hand_never(pool: PgPool) {
  let p = place(pool).await;
  let (_, key) = p.key("default", &[]).await;
  let (stale, _) = p.joined(&key, Uuid::now_v7(), "office-1").await;
  let (removed, _) = p.joined(&key, Uuid::now_v7(), "office-2").await;
  p.send(Method::DELETE, &format!("runners/{removed}"), None).await;
  p.claim(&p.runner).await;
  p.silent_for("8 days").await;
  sqlx::query("UPDATE runners SET revoked_at = now() - interval '31 days' WHERE id = $1::uuid")
    .bind(&removed)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  let (fresh, _) = p.joined(&key, Uuid::now_v7(), "office-3").await;

  check_locations(&p.app.state).await.unwrap();
  assert_eq!(p.runner(&stale).await.status, StatusCode::NOT_FOUND);
  assert_eq!(p.runner(&removed).await.status, StatusCode::NOT_FOUND);
  assert_eq!(p.runner(&fresh).await.status, StatusCode::OK);
  let by_hand = p.runners(false).await;
  assert!(
    by_hand.iter().any(|runner| runner["registered"] == false),
    "the runner added by hand stays however long it is offline"
  );

  // The period is the server's to set.
  sqlx::query("UPDATE runners SET last_seen_at = now() - interval '2 days' WHERE id = $1::uuid")
    .bind(&fresh)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  let strict = TestApp::with(p.app.state.db.clone(), |config| config.runner_prune_days = 1);
  check_locations(&strict.state).await.unwrap();
  assert_eq!(p.runner(&fresh).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn pausing_and_draining_reach_the_runner_and_goodbye_reads_as_disconnected(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  let pool = listening(connect).await;
  let p = place(pool).await;
  ferricheck_server::engine::spawn_hub(&p.app.state);
  let (_, key) = p.key("default", &[]).await;
  let (runner, session) = p.joined(&key, Uuid::now_v7(), "office-1").await;
  let answer = p.claim_as(&session).await.body;
  assert_eq!(
    (answer["paused"].clone(), answer["drain"].clone()),
    (json!(false), json!(false))
  );

  // A heartbeat waiting on the control plane answers as soon as an admin
  // pauses the runner.
  let started = std::time::Instant::now();
  let heartbeat = p.app.post(
    "/runner/v1/heartbeat",
    &session,
    json!({ "version": "0.1.0", "protocol": 5, "running": [], "waitMs": 20_000, "capabilities": capabilities() }),
  );
  let pause = async {
    tokio::time::sleep(Duration::from_millis(500)).await;
    p.send(
      Method::PATCH,
      &format!("runners/{runner}"),
      Some(json!({ "paused": true })),
    )
    .await
  };
  let (beat, paused) = tokio::join!(heartbeat, pause);
  assert!(
    started.elapsed() < Duration::from_secs(10),
    "the heartbeat answered early"
  );
  assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
  assert_eq!(paused.body["status"], "paused");
  assert_eq!(beat.body["paused"], true, "{}", beat.body);
  let job = p.trial().await;
  let answer = p.claim_as(&session).await.body;
  assert_eq!(answer["paused"], true);
  assert_eq!(answer["offers"], Value::Null, "{answer}");

  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "paused": false })),
  )
  .await;
  let drained = p.send(Method::POST, &format!("runners/{runner}/drain"), None).await;
  assert_eq!(drained.status, StatusCode::OK, "{}", drained.body);
  assert_eq!(drained.body["status"], "draining");
  assert!(drained.body["drainAt"].is_string());
  let answer = p.claim_as(&session).await.body;
  assert_eq!(answer["drain"], true);
  assert_eq!(answer["offers"], Value::Null, "a draining runner takes nothing");
  assert_eq!(p.job_status(job).await, "queued");
  assert_eq!(p.heartbeat_as(&session).await.body["drain"], true);

  let left = p.app.post("/runner/v1/goodbye", &session, json!({})).await;
  assert_eq!(left.status, StatusCode::NO_CONTENT, "{}", left.body);
  let gone = p.runner(&runner).await.body;
  assert_eq!(gone["status"], "disconnected", "{gone}");
  assert!(gone["drainAt"].is_null(), "the drain is done");
  let connections = p.get(&format!("runners/{runner}/connections")).await;
  assert!(connections.body["items"][0]["disconnectedAt"].is_string());
  assert_eq!(p.location().await["runnersOnline"], 0);
  assert_eq!(
    p.claim_as(&session).await.status,
    StatusCode::UNAUTHORIZED,
    "its session ended with it"
  );
}

/// A call let in before the runner's goodbye but handled after it, as a
/// claim or heartbeat still in flight when the process stops, must not
/// mark the runner online again or hand it a new session. The goodbye is
/// stamped in the future here to stand for one recorded after the call
/// was let in, with the session still live as it is in that window.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_call_from_before_a_goodbye_does_not_bring_the_runner_back(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = listening(connect).await;
  let p = place(pool).await;
  ferricheck_server::engine::spawn_hub(&p.app.state);
  let (_, key) = p.key("default", &[]).await;
  let instance = Uuid::now_v7();
  let (runner, session) = p.joined(&key, instance, "office-1").await;
  assert_eq!(p.runner(&runner).await.body["status"], "online");

  sqlx::query("UPDATE runners SET goodbye_at = now() + interval '1 minute' WHERE id = $1::uuid")
    .bind(&runner)
    .execute(&p.app.state.db)
    .await
    .unwrap();
  let late = p.claim_as(&session).await;
  assert_eq!(late.status, StatusCode::UNAUTHORIZED, "{}", late.body);
  let beat = p.heartbeat_as(&session).await;
  assert_eq!(beat.status, StatusCode::UNAUTHORIZED, "{}", beat.body);
  let after = p.runner(&runner).await.body;
  assert_eq!(after["status"], "disconnected", "{after}");

  // Starting again registers afresh, which a goodbye never blocks.
  let (again, _) = p.joined(&key, instance, "office-1").await;
  assert_eq!(again, runner, "the same process is the same runner");
  assert_eq!(p.runner(&runner).await.body["status"], "online");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keys_and_registrations_reach_the_web_app_as_events(_: PgPoolOptions, connect: PgConnectOptions) {
  let pool = listening(connect).await;
  let p = place(pool).await;
  ferricheck_server::engine::spawn_hub(&p.app.state);
  let mut events = p.app.state.hub.subscribe();
  loop {
    ferricheck_server::events::publish(
      &p.app.state.db,
      p.org,
      None,
      EventKind::ConfigUpdated,
      json!({ "ping": true }),
    )
    .await
    .unwrap();
    if tokio::time::timeout(Duration::from_millis(200), events.recv())
      .await
      .is_ok()
    {
      break;
    }
  }
  let mut next = async || loop {
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
      .await
      .expect("an event")
      .unwrap();
    if event.data.get("ping").is_none() {
      return (event.kind, event.data["change"].as_str().unwrap_or_default().to_owned());
    }
  };
  let event = |kind: &str, change: &str| (serde_json::from_value(json!(kind)).unwrap(), change.to_owned());

  let (key, token) = p.key("default", &[]).await;
  assert_eq!(next().await, event("location.updated", "key_created"));
  let (runner, session) = p.joined(&token, Uuid::now_v7(), "office-1").await;
  assert_eq!(next().await, event("runner.updated", "registered"));
  assert_eq!(next().await, event("runner.updated", "connected"));
  p.send(Method::POST, &format!("runners/{runner}/drain"), None).await;
  assert_eq!(next().await, event("runner.updated", "draining"));
  p.app.post("/runner/v1/goodbye", &session, json!({})).await;
  assert_eq!(next().await, event("runner.updated", "disconnected"));
  let (_, session) = p.joined(&token, Uuid::now_v7(), "office-2").await;
  assert_eq!(next().await, event("runner.updated", "registered"));
  assert_eq!(next().await, event("runner.updated", "connected"));
  p.send(
    Method::DELETE,
    &format!("locations/{}/keys/{key}?disconnect=true", p.location),
    None,
  )
  .await;
  // Both runners that joined with it, the one that left included.
  assert_eq!(next().await, event("runner.updated", "removed"));
  assert_eq!(next().await, event("runner.updated", "removed"));
  assert_eq!(next().await, event("location.updated", "key_revoked"));
  assert_eq!(p.claim_as(&session).await.status, StatusCode::GONE);
}

impl Place {
  async fn queued_trials(&self, n: usize) -> Vec<Uuid> {
    let mut jobs = Vec::with_capacity(n);
    for _ in 0..n {
      jobs.push(self.trial().await);
    }
    jobs
  }

  async fn held(&self) -> i64 {
    sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM jobs WHERE location_id = $1 AND status IN ('offered', 'leased')"#,
      self.location
    )
    .fetch_one(&self.app.state.db)
    .await
    .unwrap()
  }

  async fn cap(&self, cap: Value) -> common::Response {
    self
      .send(
        Method::PATCH,
        &format!("locations/{}", self.location),
        Some(json!({ "maxRunning": cap })),
      )
      .await
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_require_runner_labels_and_their_jobs_carry_them(pool: PgPool) {
  let p = place(pool).await;
  let refused = p
    .send(
      Method::POST,
      "checks",
      Some(json!({ "name": "API", "kind": "http", "intervalSeconds": 300,
                   "config": { "url": "https://example.com/health" }, "locations": [p.location],
                   "runnerLabels": ["GPU"] })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(refused.body["error"]["field"], "runnerLabels");

  let created = p
    .send(
      Method::POST,
      "checks",
      Some(json!({ "name": "API", "kind": "http", "intervalSeconds": 300,
                   "config": { "url": "https://example.com/health" }, "locations": [p.location],
                   "runnerLabels": [" region:eu ", "gpu", "gpu", ""] })),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["runnerLabels"], json!(["gpu", "region:eu"]));
  let check = created.body["id"].as_str().unwrap().to_owned();

  // The scheduled run it queues carries its labels.
  schedule_due(&p.app.state).await.unwrap();
  let labels = sqlx::query_scalar!(
    "SELECT labels FROM jobs WHERE check_id = $1 AND status = 'queued'",
    check.parse::<Uuid>().unwrap()
  )
  .fetch_all(&p.app.state.db)
  .await
  .unwrap();
  assert!(!labels.is_empty(), "the check queued no run");
  assert!(labels.iter().all(|l| *l == ["gpu", "region:eu"]), "{labels:?}");

  let patched = p
    .send(
      Method::PATCH,
      &format!("checks/{check}"),
      Some(json!({ "runnerLabels": ["gpu"] })),
    )
    .await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
  assert_eq!(patched.body["runnerLabels"], json!(["gpu"]));
  let labels = sqlx::query_scalar!(
    "SELECT labels FROM jobs WHERE check_id = $1 AND status = 'queued'",
    check.parse::<Uuid>().unwrap()
  )
  .fetch_all(&p.app.state.db)
  .await
  .unwrap();
  assert!(
    labels.iter().all(|l| *l == ["gpu"]),
    "waiting work takes the new labels: {labels:?}"
  );

  let ran = p
    .send(Method::POST, &format!("checks/{check}/run"), Some(json!({})))
    .await;
  assert!(ran.status.is_success(), "{}", ran.body);
  let job: Uuid = ran.body["jobs"][0].as_str().unwrap().parse().unwrap();
  let labels = sqlx::query_scalar!("SELECT labels FROM jobs WHERE id = $1", job)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(labels, ["gpu"], "a run asked for now needs them too");

  let versions = p.get(&format!("checks/{check}/versions")).await;
  assert_eq!(versions.body["items"][0]["definition"]["runnerLabels"], json!(["gpu"]));

  // A test of an unsaved definition asks for its labels too.
  let tested = p
    .send(
      Method::POST,
      "checks/test",
      Some(
        json!({ "kind": "http", "config": { "url": "https://example.com/health" },
                   "locationId": p.location, "runnerLabels": ["gpu"] }),
      ),
    )
    .await;
  assert_eq!(tested.status, StatusCode::ACCEPTED, "{}", tested.body);
  let trial: Uuid = tested.body["id"].as_str().unwrap().parse().unwrap();
  let labels = sqlx::query_scalar!("SELECT labels FROM jobs WHERE id = $1", trial)
    .fetch_one(&p.app.state.db)
    .await
    .unwrap();
  assert_eq!(labels, ["gpu"]);

  // The location says which labels its runners carry, so the check form
  // can tell a location with no runner for the check.
  p.claim(&p.runner).await;
  let (_, token) = p.key("gpu", &["gpu"]).await;
  p.joined(&token, Uuid::now_v7(), "gpu-1").await;
  let location = p.location().await;
  let mut sets: Vec<Value> = location["runnerLabels"].as_array().unwrap().clone();
  sets.sort_by_key(ToString::to_string);
  assert_eq!(sets, vec![json!(["gpu"]), json!([])]);

  let heartbeat = p
    .send(
      Method::POST,
      "checks",
      Some(json!({ "name": "Cron", "kind": "heartbeat", "intervalSeconds": 60,
                   "config": { "periodSeconds": 300, "graceSeconds": 60 }, "runnerLabels": ["gpu"] })),
    )
    .await;
  assert_eq!(heartbeat.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", heartbeat.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_cap_holds_exactly_with_serial_claims(pool: PgPool) {
  let p = place(pool).await;
  let refused = p.cap(json!(0)).await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(refused.body["error"]["field"], "maxRunning");
  let capped = p.cap(json!(2)).await;
  assert_eq!(capped.status, StatusCode::OK, "{}", capped.body);
  assert_eq!(capped.body["maxRunning"], 2);
  p.queued_trials(5).await;

  let first = p.claim(&p.runner).await;
  assert_eq!(first.len(), 2, "four free slots, two left under the cap");
  assert!(p.claim(&p.runner).await.is_empty(), "nothing past the cap");
  assert_eq!(p.held().await, 2);
  let location = p.location().await;
  assert_eq!(location["running"], 2);
  assert_eq!(location["queued"], 3);
  let queue = p.get(&format!("locations/{}/queue", p.location)).await;
  assert_eq!(queue.status, StatusCode::OK, "{}", queue.body);
  assert_eq!(queue.body["items"][0]["capped"], true, "{}", queue.body);
  assert_eq!(queue.body["items"][0]["queued"], 3);

  // One offer handed back frees one place, and only one.
  let (job, token) = (first[0]["id"].as_str().unwrap(), first[0]["token"].as_str().unwrap());
  let released = p
    .app
    .post(&format!("/runner/v1/jobs/{job}/release"), token, json!({}))
    .await;
  assert!(released.status.is_success(), "{}", released.body);
  assert_eq!(p.claim(&p.runner).await.len(), 1);
  assert!(
    p.claim(&p.runner).await.is_empty(),
    "the place the release freed is taken"
  );
  assert_eq!(p.held().await, 2);

  let removed = p.cap(Value::Null).await;
  assert!(removed.body["maxRunning"].is_null());
  assert_eq!(p.claim(&p.runner).await.len(), 3, "without a cap the rest are offered");
  let queue = p.get(&format!("locations/{}/queue", p.location)).await;
  assert_eq!(queue.body["items"], json!([]));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_cap_holds_within_one_batch_under_concurrent_claims(pool: PgPool) {
  let p = place(pool).await;
  let (_, key) = p.key("pool", &[]).await;
  let (_, a) = p.joined(&key, Uuid::now_v7(), "pool-1").await;
  let (_, b) = p.joined(&key, Uuid::now_v7(), "pool-2").await;
  p.cap(json!(3)).await;
  p.queued_trials(20).await;

  for _ in 0..5 {
    let (first, second) = tokio::join!(p.claim_as(&a), p.claim_as(&b));
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
  }
  let held = p.held().await;
  // Each claim reads what the location holds without locking it, so two
  // at once may each take what the cap leaves: one claim's batch, at most
  // the cap, over it.
  assert!((3..=6).contains(&held), "{held} held under a cap of 3");
  for token in [&a, &b] {
    let claimed = p.claim_as(token).await;
    assert_eq!(claimed.status, StatusCode::OK);
    assert!(
      offered(claimed.body["offers"].as_array().map_or(&[], Vec::as_slice)).is_empty(),
      "{}",
      claimed.body
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runners_older_than_the_minimum_are_refused_with_426(pool: PgPool) {
  let p = place(pool).await;
  let (_, key) = p.key("default", &[]).await;
  let old = |instance: Uuid| {
    json!({ "instance": instance, "hostname": "office-old", "version": "0.0.9", "protocol": 5,
            "capabilities": capabilities() })
  };
  let claim = json!({ "capacity": 4, "waitMs": 0, "version": "0.0.9", "protocol": 5,
                      "capabilities": capabilities() });

  // Unset, nothing is refused: an older runner only reads outdated.
  let registered = p.app.post("/runner/v1/register", &key, old(Uuid::now_v7())).await;
  assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
  let runner = registered.body["runnerId"].as_str().unwrap().to_owned();
  let session = registered.body["sessionToken"].as_str().unwrap().to_owned();
  assert_eq!(
    p.app.post("/runner/v1/claim", &session, claim.clone()).await.status,
    StatusCode::OK
  );
  let read = p.runner(&runner).await.body;
  assert_eq!(read["versionStatus"], "outdated");
  assert_eq!(read["outdated"], true);
  let location = p.location().await;
  assert!(location["minRunnerVersion"].is_null());
  assert_eq!(location["unsupportedRunners"], 0);

  let strict = TestApp::with(p.app.state.db.clone(), |config| {
    config.min_runner_version = Some("0.1.0".to_owned());
  });
  let refused = strict.post("/runner/v1/register", &key, old(Uuid::now_v7())).await;
  assert_eq!(refused.status, StatusCode::UPGRADE_REQUIRED, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "upgrade_required");
  let message = refused.body["error"]["message"].as_str().unwrap();
  assert!(message.contains("0.1.0") && message.contains("0.0.9"), "{message}");
  assert!(message.contains("Upgrade it"), "{message}");
  let claimed = strict.post("/runner/v1/claim", &session, claim).await;
  assert_eq!(claimed.status, StatusCode::UPGRADE_REQUIRED, "{}", claimed.body);
  let current = strict
    .post(
      "/runner/v1/register",
      &key,
      json!({ "instance": Uuid::now_v7(), "hostname": "office-new", "version": "0.1.0", "protocol": 5,
              "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(current.status, StatusCode::OK, "the minimum itself is accepted");

  let read = strict.get(&p.path(&format!("runners/{runner}")), &p.cookie).await.body;
  assert_eq!(read["versionStatus"], "unsupported");
  let location = strict
    .get(&p.path(&format!("locations/{}", p.location)), &p.cookie)
    .await
    .body;
  assert_eq!(location["minRunnerVersion"], "0.1.0");
  assert_eq!(location["unsupportedRunners"], 1);
}

/// Every location route takes the slug wherever it takes the ID, and a slug
/// names only the caller's own locations and the public ones.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_location_route_takes_the_slug_as_well_as_the_id(pool: PgPool) {
  let p = place(pool).await;
  let id = p.location.to_string();
  let by_id = p.get(&format!("locations/{id}")).await;
  let by_slug = p.get("locations/office").await;
  assert_eq!(by_slug.status, StatusCode::OK, "{}", by_slug.body);
  assert_eq!(by_slug.body["id"], by_id.body["id"]);

  for rest in ["checks", "install", "runners", "keys", "queue", "signals"] {
    let answer = p.get(&format!("locations/office/{rest}")).await;
    assert_eq!(answer.status, StatusCode::OK, "{rest}: {}", answer.body);
  }
  let renamed = p
    .send(Method::PATCH, "locations/office", Some(json!({ "name": "Office HQ" })))
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["id"], id.as_str());
  let key = p
    .send(
      Method::POST,
      "locations/office/keys",
      Some(json!({ "name": "by slug" })),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let revoked = p
    .send(
      Method::DELETE,
      &format!("locations/office/keys/{}", key.body["key"]["id"].as_str().unwrap()),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);

  p.app.make_staff(&p.cookie).await;
  let made = p
    .send(
      Method::POST,
      "locations",
      Some(json!({ "name": "EU West", "public": true })),
    )
    .await;
  assert_eq!(
    made.status,
    StatusCode::CREATED,
    "staff add public locations: {}",
    made.body
  );
  let public = p.get("locations/eu-west").await;
  assert_eq!(
    public.status,
    StatusCode::OK,
    "a public location by its slug: {}",
    public.body
  );
  assert_eq!(public.body["private"], false);
  assert_eq!(p.get("locations/nowhere").await.status, StatusCode::NOT_FOUND);

  let (other, other_org) = p.app.signup("bob@example.com", "Globex").await;
  let foreign = p
    .app
    .get(&format!("/api/v1/orgs/{other_org}/locations/office"), &other)
    .await;
  assert_eq!(foreign.status, StatusCode::NOT_FOUND, "another organization's slug");

  let deleted = p.send(Method::DELETE, "locations/office", None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  assert_eq!(p.get("locations/office").await.status, StatusCode::NOT_FOUND);
}

/// The platform's own pools, declared with their keys in the control
/// plane's settings: made once whatever the number of replicas starting or
/// restarts, public and sandboxed, joined by a runner with the declared
/// key, and refused a key another location already has.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn declared_public_locations_are_made_and_take_their_key(pool: PgPool) {
  use ferricheck_server::config::PublicLocation;
  use ferricheck_server::engine::public_locations::declare;
  let key = ferricheck_server::crypto::new_token("fcl");
  let declared = [PublicLocation {
    slug: "hel1".into(),
    key: key.clone(),
  }];
  let (first, second) = tokio::join!(declare(&pool, &declared), declare(&pool, &declared));
  first.unwrap();
  second.unwrap();
  declare(&pool, &declared).await.unwrap();
  let made = sqlx::query!(
    r#"SELECT l.isolation, l.org_id IS NULL AS "public!",
              (SELECT count(*) FROM location_keys k WHERE k.location_id = l.id) AS "keys!"
       FROM locations l WHERE l.slug = 'hel1'"#
  )
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(made.len(), 1, "one location, however many starts");
  assert!(made[0].public);
  assert_eq!(made[0].isolation, "sandbox");
  assert_eq!(made[0].keys, 1);

  let app = TestApp::new(pool.clone());
  let mut sandboxed = capabilities();
  sandboxed["isolation"] = json!("sandbox");
  let joined = app
    .post(
      "/runner/v1/register",
      &key,
      json!({ "instance": Uuid::now_v7(), "hostname": "runner-hel1", "version": "0.1.0", "protocol": 5,
              "capabilities": sandboxed }),
    )
    .await;
  assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);

  let taken = [PublicLocation {
    slug: "fsn1".into(),
    key,
  }];
  let refused = declare(&pool, &taken).await.unwrap_err();
  assert!(refused.to_string().contains("belongs to another location"), "{refused}");
}
