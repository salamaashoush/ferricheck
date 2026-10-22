#![cfg(test)]

mod common;

use axum::http::{StatusCode, header};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Org {
  app: TestApp,
  cookie: String,
  slug: String,
  location: String,
}

impl Org {
  async fn new(pool: PgPool) -> Self {
    let app = TestApp::new(pool);
    let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
    let (location, _) = app.location(&cookie, &slug).await;
    Self {
      app,
      cookie,
      slug,
      location,
    }
  }

  fn path(&self, rest: &str) -> String {
    format!("/api/v1/orgs/{}/{rest}", self.slug)
  }

  async fn post(&self, rest: &str, body: Value) -> common::Response {
    self.app.post(&self.path(rest), &self.cookie, body).await
  }

  async fn get(&self, rest: &str) -> common::Response {
    self.app.get(&self.path(rest), &self.cookie).await
  }

  async fn send(&self, method: axum::http::Method, rest: &str, body: Value) -> common::Response {
    self
      .app
      .request(method, &self.path(rest), Some(&self.cookie), Some(body))
      .await
  }

  async fn channel(&self, name: &str) -> String {
    let created = self
      .post(
        "channels",
        json!({ "name": name, "config": { "kind": "webhook", "url": "https://example.com/hook" }, "routeAll": false }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
  }

  async fn check(&self, name: &str, tags: &[&str]) -> String {
    let project = self.app.project(&self.cookie, &self.slug).await;
    let created = self
      .post(
        "checks",
        json!({ "projectId": project, "name": name, "kind": "http", "intervalSeconds": 60,
                "config": { "url": "https://example.com/" }, "locations": [self.location], "tags": tags }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn routes_send_to_one_target_and_cover_one_scope(pool: PgPool) {
  let org = Org::new(pool).await;
  let channel = org.channel("Ops").await;
  let policy = org
    .post(
      "escalation-policies",
      json!({ "name": "On call", "steps": [{ "delayMinutes": 0, "channelIds": [channel] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  let policy = policy.body["id"].as_str().unwrap().to_owned();

  let refused = [
    (json!({ "channelId": channel, "policyId": policy }), Some("channelId")),
    (json!({}), Some("channelId")),
    (json!({ "policyId": policy, "events": ["resolved"] }), Some("events")),
    (
      json!({ "channelId": channel, "remindMinutes": 2 }),
      Some("remindMinutes"),
    ),
    (
      json!({ "channelId": channel, "events": ["resolved"], "remindMinutes": 30 }),
      Some("remindMinutes"),
    ),
    (
      json!({ "channelId": channel, "projectId": org.app.project(&org.cookie, &org.slug).await, "tags": ["db"] }),
      None,
    ),
  ];
  for (body, field) in refused {
    let response = org.post("alert-routes", body.clone()).await;
    assert_eq!(
      response.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{body}: {}",
      response.body
    );
    assert_eq!(response.body["error"]["field"].as_str(), field, "{body}");
  }

  let created = org
    .post(
      "alert-routes",
      json!({ "policyId": policy, "tags": [" Payments", "payments", "billing"], "remindMinutes": 15 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["tags"], json!(["billing", "payments"]));
  assert_eq!(created.body["remindMinutes"], 15);
  assert_eq!(created.body["channelId"], Value::Null);

  let id = created.body["id"].as_str().unwrap();
  let moved = org
    .send(
      axum::http::Method::PUT,
      &format!("alert-routes/{id}"),
      json!({ "channelId": channel, "events": ["opened", "resolved"] }),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(moved.body["policyId"], Value::Null);
  assert_eq!(moved.body["tags"], json!([]));
  assert_eq!(moved.body["remindMinutes"], Value::Null);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn escalation_policies_keep_their_steps_in_order(pool: PgPool) {
  let org = Org::new(pool).await;
  let first = org.channel("First line").await;
  let second = org.channel("Second line").await;

  let backwards = org
    .post(
      "escalation-policies",
      json!({ "name": "Backwards", "steps": [
        { "delayMinutes": 15, "channelIds": [first] },
        { "delayMinutes": 5, "channelIds": [second] },
      ] }),
    )
    .await;
  assert_eq!(backwards.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(backwards.body["error"]["field"], "steps.1.delayMinutes");

  let stranger = org
    .post(
      "escalation-policies",
      json!({ "name": "Stranger", "steps": [{ "delayMinutes": 0, "channelIds": [Uuid::now_v7()] }] }),
    )
    .await;
  assert_eq!(stranger.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(stranger.body["error"]["field"], "steps.0.channelIds");

  let created = org
    .post(
      "escalation-policies",
      json!({ "name": "Payments on call", "steps": [
        { "delayMinutes": 0, "channelIds": [first, first] },
        { "delayMinutes": 15, "channelIds": [second, first] },
      ] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["steps"][0]["channelIds"], json!([first]), "duplicates go");
  assert_eq!(created.body["steps"][1]["delayMinutes"], 15);

  let deleted = org
    .send(axum::http::Method::DELETE, &format!("channels/{first}"), Value::Null)
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT);
  let policy = org.get(&format!("escalation-policies/{id}")).await;
  assert_eq!(
    policy.body["steps"][0]["channelIds"],
    json!([]),
    "a deleted channel leaves its steps"
  );
  assert_eq!(policy.body["steps"][1]["channelIds"], json!([second]));

  let renamed = org
    .send(
      axum::http::Method::PUT,
      &format!("escalation-policies/{id}"),
      json!({ "name": "Payments", "steps": [{ "delayMinutes": 5, "channelIds": [second] }] }),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["steps"].as_array().unwrap().len(), 1);
  assert_eq!(org.get("escalation-policies").await.body[0]["name"], "Payments");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn incidents_open_by_hand_and_record_who_changed_what(pool: PgPool) {
  let org = Org::new(pool).await;
  let me = org.app.get("/api/v1/me", &org.cookie).await.body["user"]["id"]
    .as_str()
    .unwrap()
    .to_owned();

  let stranger = org
    .post(
      "incidents",
      json!({ "title": "Checkout is down", "assigneeId": Uuid::now_v7() }),
    )
    .await;
  assert_eq!(stranger.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(stranger.body["error"]["field"], "assigneeId");

  let opened = org
    .post(
      "incidents",
      json!({ "title": "Checkout is down", "note": "Card payments fail at the last step.", "assigneeId": me }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  assert_eq!(opened.body["manual"], true);
  assert_eq!(opened.body["severity"], "major");
  assert_eq!(opened.body["checkId"], Value::Null);
  assert_eq!(opened.body["assignee"], "Salama");
  assert_eq!(opened.body["events"][0]["kind"], "opened");
  assert_eq!(opened.body["events"][0]["body"], "Card payments fail at the last step.");
  let id = opened.body["id"].as_str().unwrap().to_owned();

  let changed = org
    .send(
      axum::http::Method::PATCH,
      &format!("incidents/{id}"),
      json!({ "severity": "critical", "assigneeId": null }),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["severity"], "critical");
  assert_eq!(changed.body["assigneeId"], Value::Null);
  let kinds: Vec<(&str, &str)> = changed.body["events"]
    .as_array()
    .unwrap()
    .iter()
    .map(|event| (event["kind"].as_str().unwrap(), event["body"].as_str().unwrap()))
    .collect();
  assert_eq!(
    kinds[1..],
    [("assigned", "Salama"), ("severity", "critical"), ("assigned", "")]
  );

  let unchanged = org
    .send(
      axum::http::Method::PATCH,
      &format!("incidents/{id}"),
      json!({ "severity": "critical" }),
    )
    .await;
  assert_eq!(
    unchanged.body["events"].as_array().unwrap().len(),
    4,
    "no change, no event"
  );

  let filtered = org.get("incidents?severity=critical").await;
  assert_eq!(filtered.body["items"].as_array().unwrap().len(), 1);
  assert_eq!(org.get("incidents?severity=minor").await.body["items"], json!([]));

  let resolved = org
    .post(
      &format!("incidents/{id}/resolve"),
      json!({ "note": "Rolled back the payment provider SDK." }),
    )
    .await;
  assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.body);
  let last = resolved.body["events"].as_array().unwrap().last().unwrap().clone();
  assert_eq!(last["kind"], "resolved");
  assert_eq!(last["body"], "Rolled back the payment provider SDK.");
  assert_eq!(last["author"], "Salama");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_check_opens_one_incident_by_hand_at_a_time(pool: PgPool) {
  let org = Org::new(pool).await;
  let check = org.check("Checkout", &[]).await;
  let patched = org
    .send(
      axum::http::Method::PATCH,
      &format!("checks/{check}"),
      json!({ "severity": "minor" }),
    )
    .await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
  assert_eq!(patched.body["severity"], "minor");

  let first = org
    .post("incidents", json!({ "title": "Slow checkout", "checkId": check }))
    .await;
  assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
  assert_eq!(first.body["severity"], "minor", "the check's severity is the default");
  assert_eq!(first.body["checkName"], "Checkout");
  let second = org
    .post("incidents", json!({ "title": "Still slow", "checkId": check }))
    .await;
  assert_eq!(second.status, StatusCode::CONFLICT);
}

/// One hour of rollup for the check, at its only location.
async fn rollup(org: &Org, check: &str, hour: &str, runs: i32, failures: i32, maintenance: (i32, i32)) {
  sqlx::query(
    "INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram,
                                     maintenance_runs, maintenance_failures)
     SELECT $1::uuid, cl.location_id, $2::timestamptz, $3, $4, 0, 0, '{}', $5, $6
     FROM check_locations cl WHERE cl.check_id = $1::uuid",
  )
  .bind(check)
  .bind(hour)
  .bind(runs)
  .bind(failures)
  .bind(maintenance.0)
  .bind(maintenance.1)
  .execute(&org.app.state.db)
  .await
  .unwrap();
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sla_reports_leave_out_maintenance_and_group_by_tag(pool: PgPool) {
  let org = Org::new(pool).await;
  let checkout = org.check("Checkout, EU", &["payments"]).await;
  let refunds = org.check("Refunds", &["payments", "search"]).await;
  let idle = org.check("Idle", &[]).await;
  rollup(&org, &checkout, "2026-09-10T10:00:00Z", 1000, 1, (0, 0)).await;
  rollup(&org, &checkout, "2026-09-12T02:00:00Z", 60, 60, (60, 60)).await;
  rollup(&org, &checkout, "2026-08-31T23:00:00Z", 60, 60, (0, 0)).await;
  rollup(&org, &checkout, "2026-10-01T00:00:00Z", 60, 60, (0, 0)).await;
  rollup(&org, &refunds, "2026-09-20T08:00:00Z", 100, 2, (0, 0)).await;

  let report = org.get("reports/sla?month=2026-09&target=99.9").await;
  assert_eq!(report.status, StatusCode::OK, "{}", report.body);
  assert_eq!(report.body["from"], "2026-09-01T00:00:00Z");
  assert_eq!(report.body["to"], "2026-10-01T00:00:00Z");
  assert!((report.body["budgetMinutes"].as_f64().unwrap() - 43.2).abs() < 1e-9);

  let check = |id: &str| {
    report.body["checks"]
      .as_array()
      .unwrap()
      .iter()
      .find(|c| c["checkId"] == id)
      .cloned()
      .unwrap()
  };
  let checkout = check(&checkout);
  assert_eq!(checkout["runs"], 1000, "maintenance and other months are left out");
  assert_eq!(checkout["maintenanceRuns"], 60);
  assert!((checkout["availability"].as_f64().unwrap() - 99.9).abs() < 1e-9);
  assert_eq!(checkout["met"], true);
  let refunds = check(&refunds);
  assert!((refunds["availability"].as_f64().unwrap() - 98.0).abs() < 1e-9);
  assert_eq!(refunds["met"], false);
  assert!(refunds["budgetRemaining"].as_f64().unwrap() < 0.0);
  assert_eq!(check(&idle)["availability"], Value::Null, "no runs, no figure");

  let tags = report.body["tags"].as_array().unwrap();
  assert_eq!(tags[0]["tag"], "payments");
  assert_eq!(tags[0]["checks"], 2);
  assert!(
    (tags[0]["availability"].as_f64().unwrap() - 98.95).abs() < 1e-9,
    "a tag is the mean of its checks"
  );
  assert_eq!(tags[1]["tag"], "search");
  assert!((report.body["overall"]["availability"].as_f64().unwrap() - 98.95).abs() < 1e-9);

  let tagged = org.get("reports/sla?month=2026-09&tag=search").await;
  assert_eq!(tagged.body["checks"].as_array().unwrap().len(), 1);

  let kolkata = org.get("reports/sla?month=2026-09&timezone=Asia/Kolkata").await;
  assert_eq!(kolkata.body["from"], "2026-08-31T18:30:00Z");
  let range = org
    .get("reports/sla?from=2026-09-10T00:00:00Z&to=2026-09-11T00:00:00Z")
    .await;
  assert_eq!(range.status, StatusCode::OK, "{}", range.body);
  assert_eq!(range.body["checks"][0]["runs"], 1000);
  for bad in [
    "month=2026-13",
    "timezone=Mars/Olympus",
    "from=2026-09-10T00:00:00Z",
    "from=2026-09-11T00:00:00Z&to=2026-09-10T00:00:00Z",
    "target=120",
  ] {
    assert_eq!(
      org.get(&format!("reports/sla?{bad}")).await.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{bad}"
    );
  }

  let (status, headers, body) = org
    .app
    .raw(&org.path("reports/sla.csv?month=2026-09"), &org.cookie, None)
    .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
  assert_eq!(
    headers[header::CONTENT_DISPOSITION],
    "attachment; filename=\"sla-2026-09.csv\""
  );
  let csv = String::from_utf8(body.to_vec()).unwrap();
  let lines: Vec<&str> = csv.lines().collect();
  assert!(lines[0].starts_with("type,name,project,kind,tags,runs,failures,maintenance_runs,availability_percent"));
  assert_eq!(lines.len(), 1 + 3 + 2 + 1, "checks, then tags, then overall");
  assert!(
    lines[1].starts_with("check,\"Checkout, EU\",Default,http,payments,1000,1,60,99.9000,"),
    "{}",
    lines[1]
  );
  assert!(lines[6].starts_with("overall,"));
}
