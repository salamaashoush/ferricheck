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

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &slug).await;
  let (location, runner) = app.location(&cookie, &slug).await;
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
    format!("/api/v1/orgs/{}/{rest}", self.slug)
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
    runners.body.as_array().unwrap().clone()
  }

  /// Offers the runner gets from one claim.
  async fn claim(&self, token: &str) -> Vec<Value> {
    let claimed = self
      .app
      .post(
        "/runner/v1/claim",
        token,
        json!({ "capacity": 4, "waitMs": 0, "version": "0.1.0", "protocol": 2, "capabilities": capabilities() }),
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
        json!({ "projectId": self.project, "name": name, "kind": "http", "intervalSeconds": 60,
                "config": { "url": "https://example.com/health" }, "locations": locations }),
      )
      .await;
    assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
    check.body["id"].as_str().unwrap().parse().unwrap()
  }

  /// A test of a definition queued at the location, as the API queues one.
  async fn trial(&self) -> Uuid {
    sqlx::query_scalar(
      "INSERT INTO jobs (org_id, location_id, kind, trigger, payload, scheduled_at)
       VALUES ($1, $2, 'trial', 'manual', jsonb_build_object('config', $3::jsonb, 'timeoutMs', 10000),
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
  assert_eq!(p.runners(false).await[0]["status"], "offline");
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
      json!({ "version": "0.1.0", "running": [held], "waitMs": 0, "capabilities": capabilities() }),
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
  let names: Vec<(&str, bool)> = checks
    .body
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
    "INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, source, total)
     VALUES ($1, $2, $3, 'test', 'm', 'l', 'cli', 0)",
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
    !listed
      .body
      .as_array()
      .unwrap()
      .iter()
      .any(|l| l["id"] == p.location.to_string()),
    "gone from every list"
  );
  let named = p.get("locations?deleted=true").await;
  let kept = named
    .body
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
      json!({ "capacity": 1, "waitMs": 0, "version": "0.1.0", "protocol": 2, "capabilities": capabilities() }),
    )
    .await;
  assert_eq!(
    refused.status,
    StatusCode::UNAUTHORIZED,
    "its runners' tokens stop working"
  );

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
async fn a_revoked_runner_stays_listed_as_revoked(pool: PgPool) {
  let p = place(pool).await;
  p.claim(&p.runner).await;
  let runner = p.runners(false).await[0]["id"].as_str().unwrap().to_owned();
  let revoked = p.send(Method::DELETE, &format!("runners/{runner}"), None).await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  assert!(p.runners(false).await.is_empty(), "the default list keeps its shape");
  let listed = p.runners(true).await;
  assert_eq!(listed.len(), 1);
  assert_eq!(listed[0]["status"], "revoked");
  assert_eq!(listed[0]["online"], false);
  let one = p.get(&format!("runners/{runner}")).await;
  assert_eq!(one.body["status"], "revoked");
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
    ferricheck_server::events::publish(&p.app.state.db, p.org, "test.ping", json!({}))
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
    if event.kind != "test.ping" {
      return (
        event.kind.clone(),
        event.data["change"].as_str().unwrap_or_default().to_owned(),
      );
    }
  };

  let created = p
    .app
    .post(
      &p.path(&format!("locations/{}/runners", p.location)),
      &p.cookie,
      json!({ "name": "office-2" }),
    )
    .await;
  let runner = created.body["runner"]["id"].as_str().unwrap().to_owned();
  let token = created.body["token"].as_str().unwrap().to_owned();
  assert_eq!(next().await, ("runner.updated".to_owned(), "created".to_owned()));
  p.claim(&token).await;
  assert_eq!(next().await, ("runner.updated".to_owned(), "connected".to_owned()));
  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "paused": true })),
  )
  .await;
  assert_eq!(next().await, ("runner.updated".to_owned(), "paused".to_owned()));
  p.send(
    Method::PATCH,
    &format!("runners/{runner}"),
    Some(json!({ "name": "office-two" })),
  )
  .await;
  assert_eq!(next().await, ("runner.updated".to_owned(), "renamed".to_owned()));
  p.silent_for("3 minutes").await;
  check_locations(&p.app.state).await.unwrap();
  assert_eq!(next().await, ("runner.updated".to_owned(), "disconnected".to_owned()));
  p.send(Method::DELETE, &format!("runners/{runner}"), None).await;
  assert_eq!(next().await, ("runner.updated".to_owned(), "revoked".to_owned()));

  p.send(
    Method::PATCH,
    &format!("locations/{}", p.location),
    Some(json!({ "paused": true })),
  )
  .await;
  assert_eq!(next().await, ("location.updated".to_owned(), "paused".to_owned()));
  p.send(Method::DELETE, &format!("locations/{}", p.location), None).await;
  assert_eq!(next().await, ("location.updated".to_owned(), "deleted".to_owned()));
}
