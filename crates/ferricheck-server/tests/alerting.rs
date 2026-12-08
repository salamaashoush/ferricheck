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
    common::org_path(&self.slug, rest)
  }

  async fn post(&self, rest: &str, body: Value) -> common::Response {
    self.app.post(&self.path(rest), &self.cookie, body).await
  }

  async fn get(&self, rest: &str) -> common::Response {
    self.app.get(&self.path(rest), &self.cookie).await
  }

  async fn send(&self, method: http::Method, rest: &str, body: Value) -> common::Response {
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
    let created = self
      .post(
        "checks",
        json!({ "name": name, "kind": "http", "intervalSeconds": 300,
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
      json!({ "name": "On call", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": channel }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  let policy = policy.body["id"].as_str().unwrap().to_owned();

  let refused = [
    (json!({ "channelId": channel, "policyId": policy }), Some("channelId")),
    (json!({}), Some("channelId")),
    (json!({ "policyId": policy, "events": ["resolved"] }), Some("events")),
    (
      json!({ "channelId": channel, "checkId": org.check("Checkout", &[]).await, "tags": ["db"] }),
      Some("checkId"),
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

  let project = org.app.project(&org.cookie, &org.slug).await;
  let one_check_and_tags = org
    .post(
      &format!("projects/{project}/alert-routes"),
      json!({ "channelId": channel, "checkId": org.check("Refunds", &[]).await, "tags": ["db"] }),
    )
    .await;
  assert_eq!(
    one_check_and_tags.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    one_check_and_tags.body
  );
  assert_eq!(one_check_and_tags.body["error"]["field"], Value::Null);

  let created = org
    .post(
      "alert-routes",
      json!({ "policyId": policy, "tags": [" Payments", "payments", "billing"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["tags"], json!(["billing", "payments"]));
  assert_eq!(created.body["policyId"], policy.as_str());
  assert_eq!(created.body["channelId"], Value::Null);

  let id = created.body["id"].as_str().unwrap();
  let moved = org
    .send(
      http::Method::PUT,
      &format!("alert-routes/{id}"),
      json!({ "channelId": channel, "events": ["opened", "resolved"] }),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(moved.body["policyId"], Value::Null);
  assert_eq!(moved.body["tags"], json!([]));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn escalation_policies_keep_their_steps_in_order(pool: PgPool) {
  let org = Org::new(pool).await;
  let first = org.channel("First line").await;
  let second = org.channel("Second line").await;

  let slow = org
    .post(
      "escalation-policies",
      json!({ "name": "Slow", "steps": [
        { "delayMinutes": 15, "targets": [{ "channel": first }] },
        { "delayMinutes": 1441, "targets": [{ "channel": second }] },
      ] }),
    )
    .await;
  assert_eq!(slow.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(slow.body["error"]["field"], "steps.1.delayMinutes");

  let stranger = org
    .post(
      "escalation-policies",
      json!({ "name": "Stranger", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": Uuid::now_v7() }] }] }),
    )
    .await;
  assert_eq!(stranger.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(stranger.body["error"]["field"], "steps.0.targets");

  for (body, field) in [
    (json!({ "repeat": 10 }), "repeat"),
    (json!({ "repeatAfterMinutes": 0 }), "repeatAfterMinutes"),
    (json!({ "ackTimeoutMinutes": 10 }), "ackTimeoutMinutes"),
  ] {
    let mut policy =
      json!({ "name": "Out of range", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": first }] }] });
    policy
      .as_object_mut()
      .unwrap()
      .extend(body.as_object().unwrap().clone());
    let refused = org.post("escalation-policies", policy).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(refused.body["error"]["field"], field, "{body}");
  }

  let created = org
    .post(
      "escalation-policies",
      json!({ "name": "Payments on call", "repeat": 2, "repeatAfterMinutes": 20, "steps": [
        { "delayMinutes": 0, "targets": [{ "channel": first }, { "channel": first }] },
        { "delayMinutes": 15, "targets": [{ "channel": second }, { "channel": first }] },
      ] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let id = created.body["id"].as_str().unwrap().to_owned();
  assert_eq!(
    created.body["steps"][0]["targets"],
    json!([{ "channel": first }]),
    "duplicates go"
  );
  assert_eq!(created.body["steps"][1]["delayMinutes"], 15);
  assert_eq!(
    created.body["steps"][1]["targets"],
    json!([{ "channel": second }, { "channel": first }]),
    "targets keep their order"
  );
  assert_eq!(created.body["repeat"], 2);
  assert_eq!(created.body["repeatAfterMinutes"], 20);

  let taken = org
    .post(
      "escalation-policies",
      json!({ "name": "payments ON CALL", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": first }] }] }),
    )
    .await;
  assert_eq!(taken.status, StatusCode::CONFLICT, "{}", taken.body);
  assert_eq!(taken.body["error"]["field"], "name");

  let deleted = org
    .send(http::Method::DELETE, &format!("channels/{first}"), Value::Null)
    .await;
  assert_eq!(deleted.status, StatusCode::CONFLICT, "{}", deleted.body);
  assert_eq!(
    deleted.body["error"]["message"],
    "First line is used by the escalation policy Payments on call; send them elsewhere first",
    "a channel a step pages is never quietly taken out of it"
  );
  let policy = org.get(&format!("escalation-policies/{id}")).await;
  assert_eq!(policy.body["steps"][0]["targets"], json!([{ "channel": first }]));

  org
    .post("alert-routes", json!({ "policyId": id, "tags": ["payments"] }))
    .await;
  let in_use = org
    .send(http::Method::DELETE, &format!("escalation-policies/{id}"), Value::Null)
    .await;
  assert_eq!(in_use.status, StatusCode::CONFLICT, "{}", in_use.body);
  assert_eq!(
    in_use.body["error"]["message"],
    "Payments on call is used by the route for incidents tagged payments in every project; send it elsewhere first"
  );

  let renamed = org
    .send(
      http::Method::PUT,
      &format!("escalation-policies/{id}"),
      json!({ "name": "Payments", "steps": [{ "delayMinutes": 5, "targets": [{ "channel": second }] }] }),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  assert_eq!(renamed.body["steps"].as_array().unwrap().len(), 1);
  assert_eq!(
    renamed.body["repeat"], 0,
    "a replaced policy repeats only if it says so"
  );
  assert_eq!(
    org.get("escalation-policies").await.body["items"][0]["name"],
    "Payments"
  );

  let unused = org
    .send(http::Method::DELETE, &format!("channels/{first}"), Value::Null)
    .await;
  assert_eq!(unused.status, StatusCode::NO_CONTENT, "{}", unused.body);
  assert_eq!(
    org.get("channels").await.body["items"].as_array().unwrap().len(),
    1,
    "a deleted channel leaves the list"
  );
  let deleted = org.get("channels?deleted=true").await;
  assert_eq!(deleted.body["items"][0]["name"], "First line");
  let restored = org.post(&format!("channels/{first}/restore"), json!({})).await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  assert_eq!(
    restored.body["enabled"], false,
    "a restored channel waits to be turned on"
  );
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
      http::Method::PATCH,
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
    [
      ("assigned", "Salama"),
      ("paged", "Paged Owners and admins"),
      ("severity", "critical"),
      ("assigned", "")
    ],
    "with no route of its own, the fallback emails the owners and admins"
  );

  let unchanged = org
    .send(
      http::Method::PATCH,
      &format!("incidents/{id}"),
      json!({ "severity": "critical" }),
    )
    .await;
  assert_eq!(
    unchanged.body["events"].as_array().unwrap().len(),
    5,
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
      http::Method::PATCH,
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
    lines[1].starts_with("check,\"Checkout, EU\",Web,http,payments,1000,1,60,99.9000,"),
    "{}",
    lines[1]
  );
  assert!(lines[6].starts_with("overall,"));
}

/// The baseline schema enforces that organization-level maintenance windows
/// cannot name checks and that a check-scoped alert route stays in its check's
/// project.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn window_and_route_project_constraints_are_enforced_by_schema(pool: PgPool) {
  let org: Uuid = sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ('acme', 'Acme') RETURNING id")
    .fetch_one(&pool)
    .await
    .unwrap();
  let project = |slug: &'static str| {
    let pool = &pool;
    async move {
      sqlx::query_scalar::<_, Uuid>("INSERT INTO projects (org_id, slug, name) VALUES ($1, $2, $2) RETURNING id")
        .bind(org)
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
    }
  };
  let storefront = project("storefront").await;
  let payments = project("payments").await;
  let refunds: Uuid = sqlx::query_scalar(
    "INSERT INTO checks (org_id, project_id, name, kind, config, interval_seconds, timeout_ms)
     VALUES ($1, $2, 'Refunds', 'heartbeat', '{}', 60, 10000) RETURNING id",
  )
  .bind(org)
  .bind(payments)
  .fetch_one(&pool)
  .await
  .unwrap();
  let everything: Uuid = sqlx::query_scalar(
    "INSERT INTO maintenance_windows (org_id, name, starts_at, ends_at, tags, recurrence, timezone)
     VALUES ($1, 'Freeze', now(), now() + interval '1 hour', '{}', 'daily', 'Europe/Berlin') RETURNING id",
  )
  .bind(org)
  .fetch_one(&pool)
  .await
  .unwrap();
  let channel: Uuid = sqlx::query_scalar(
    "INSERT INTO alert_channels (org_id, kind, name, config, summary) VALUES ($1, 'email', 'Ops', '{}', 'x') RETURNING id",
  )
  .bind(org)
  .fetch_one(&pool)
  .await
  .unwrap();
  let for_refunds: Uuid = sqlx::query_scalar(
    "INSERT INTO alert_routes (org_id, project_id, channel_id, check_id, tags)
     VALUES ($1, $2, $3, $4, '{}') RETURNING id",
  )
  .bind(org)
  .bind(payments)
  .bind(channel)
  .bind(refunds)
  .fetch_one(&pool)
  .await
  .unwrap();

  let named_elsewhere =
    sqlx::query("INSERT INTO maintenance_window_checks (window_id, project_id, check_id) VALUES ($1, $2, $3)")
      .bind(everything)
      .bind(payments)
      .bind(refunds)
      .execute(&pool)
      .await;
  assert!(named_elsewhere.is_err(), "an organization window names no check");
  let other_project = sqlx::query("UPDATE alert_routes SET project_id = $2 WHERE id = $1")
    .bind(for_refunds)
    .bind(storefront)
    .execute(&pool)
    .await;
  assert!(other_project.is_err(), "a route's check is its project's");
}

/// Someone else in the organization with `role`, signed in.
async fn member(org: &Org, email: &str, role: &str) -> String {
  let (cookie, _) = org.app.signup(email, &format!("{email} own")).await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, $3 FROM organizations o, users u WHERE o.slug = $1 AND u.email = $2",
  )
  .bind(&org.slug)
  .bind(email)
  .bind(role)
  .execute(&org.app.state.db)
  .await
  .unwrap();
  cookie
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn viewers_read_channels_and_policies_and_guests_do_not(pool: PgPool) {
  let org = Org::new(pool).await;
  let channel = org.channel("Ops").await;
  let policy = org
    .post(
      "escalation-policies",
      json!({ "name": "On call", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": channel }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  assert_eq!(policy.body["can"], json!(["alerts.edit"]));

  let viewer = member(&org, "viewer@example.com", "viewer").await;
  let guest = member(&org, "guest@example.com", "guest").await;
  for rest in ["channels", "escalation-policies", &format!("channels/{channel}")] {
    let read = org.app.get(&org.path(rest), &viewer).await;
    assert_eq!(read.status, StatusCode::OK, "{rest}: {}", read.body);
    let refused = org.app.get(&org.path(rest), &guest).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{rest}: {}", refused.body);
  }
  let deliveries = org.app.get(&org.path("deliveries"), &guest).await;
  assert_eq!(
    deliveries.status,
    StatusCode::OK,
    "a guest reads the deliveries of the projects it reaches"
  );
  let listed = org.app.get(&org.path("channels"), &viewer).await;
  assert_eq!(
    listed.body["items"][0]["can"],
    json!([]),
    "a viewer reads but changes nothing"
  );
  let me = org.app.get(&format!("/api/v1/orgs/{}", org.slug), &viewer).await;
  assert!(
    me.body["can"].as_array().unwrap().contains(&json!("alerts.read")),
    "{}",
    me.body
  );
}

async fn user_id(org: &Org, email: &str) -> String {
  sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(&org.app.state.db)
    .await
    .unwrap()
    .to_string()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn schedules_rotate_stack_and_let_members_take_cover(pool: PgPool) {
  let org = Org::new(pool).await;
  let ana = member(&org, "ana@example.com", "member").await;
  let (me, ana_id) = (
    user_id(&org, "salama@example.com").await,
    user_id(&org, "ana@example.com").await,
  );
  let created = org
    .post(
      "schedules",
      json!({ "name": "Payments primary", "timeZone": "UTC", "layers": [
        { "name": "Days", "startsAt": "2037-11-02T09:00:00Z", "shiftMinutes": 1440, "members": [me, ana_id] },
        { "name": "Evenings", "startsAt": "2037-11-02T09:00:00Z", "shiftMinutes": 10080, "members": [ana_id],
          "hours": [{ "day": 0, "from": "18:00", "to": "22:00" }] },
      ] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let schedule = created.body["id"].as_str().unwrap().to_owned();
  sqlx::query("UPDATE on_call_layers SET effective_from = '2037-11-01T00:00:00Z' WHERE schedule_id = $1::uuid")
    .bind(&schedule)
    .execute(&org.app.state.db)
    .await
    .unwrap();

  let shifts = org
    .get(&format!(
      "schedules/{schedule}/shifts?from=2037-11-02T08:00:00Z&to=2037-11-04T09:00:00Z"
    ))
    .await;
  assert_eq!(shifts.status, StatusCode::OK, "{}", shifts.body);
  let who: Vec<(String, String)> = shifts.body["onCall"]
    .as_array()
    .unwrap()
    .iter()
    .map(|s| {
      (
        s["userId"].as_str().unwrap().to_owned(),
        s["startsAt"].as_str().unwrap().to_owned(),
      )
    })
    .collect();
  let at = |user: &str, when: &str| (user.to_owned(), when.to_owned());
  assert_eq!(
    who,
    vec![
      at(&me, "2037-11-02T09:00:00Z"),
      at(&ana_id, "2037-11-02T18:00:00Z"),
      at(&me, "2037-11-02T22:00:00Z"),
      at(&ana_id, "2037-11-03T09:00:00Z"),
    ],
    "days take turns and the evening layer wins on Monday evening"
  );
  assert_eq!(
    shifts.body["gaps"],
    json!([{ "startsAt": "2037-11-02T08:00:00Z", "endsAt": "2037-11-02T09:00:00Z" }]),
    "nobody is on call before the first handoff"
  );

  let from = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339();
  let to = (chrono::Utc::now() + chrono::Duration::days(2)).to_rfc3339();
  let path = org.path(&format!("schedules/{schedule}/overrides"));
  let cover = org
    .app
    .post(&path, &ana, json!({ "userId": ana_id, "startsAt": from, "endsAt": to }))
    .await;
  assert_eq!(
    cover.status,
    StatusCode::CREATED,
    "someone in the rotations takes cover themselves: {}",
    cover.body
  );
  let other = org
    .app
    .post(&path, &ana, json!({ "userId": me, "startsAt": from, "endsAt": to }))
    .await;
  assert_eq!(other.status, StatusCode::FORBIDDEN, "but puts nobody else on call");

  let policy = org
    .post(
      "escalation-policies",
      json!({ "name": "Payments", "steps": [{ "delayMinutes": 0, "targets": [{ "schedule": schedule }] }] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  let detail = org.get(&format!("schedules/{schedule}")).await;
  assert_eq!(detail.body["usedBy"][0]["name"], "Payments");
  let refused = org
    .send(http::Method::DELETE, &format!("schedules/{schedule}"), json!({}))
    .await;
  assert_eq!(
    refused.status,
    StatusCode::CONFLICT,
    "a schedule a policy pages is not deleted under it: {}",
    refused.body
  );
  let removed = org
    .send(
      http::Method::DELETE,
      &format!("escalation-policies/{}", policy.body["id"].as_str().unwrap()),
      json!({}),
    )
    .await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  let deleted = org
    .send(http::Method::DELETE, &format!("schedules/{schedule}"), json!({}))
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let restored = org.post(&format!("schedules/{schedule}/restore"), json!({})).await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);

  let deleted = org
    .send(http::Method::DELETE, &format!("schedules/{schedule}"), json!({}))
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  sqlx::query("UPDATE on_call_schedules SET deleted_at = now() - interval '31 days' WHERE id = $1::uuid")
    .bind(&schedule)
    .execute(&org.app.state.db)
    .await
    .unwrap();
  ferricheck_server::engine::maintenance::maintain(&org.app.state)
    .await
    .unwrap();
  let gone = org.get(&format!("schedules/{schedule}")).await;
  assert_eq!(gone.status, StatusCode::NOT_FOUND, "past restoring, it is purged");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn someone_leaving_leaves_the_rotations_and_the_admins_hear_of_it(pool: PgPool) {
  let org = Org::new(pool).await;
  member(&org, "ana@example.com", "member").await;
  let (me, ana) = (
    user_id(&org, "salama@example.com").await,
    user_id(&org, "ana@example.com").await,
  );
  let created = org
    .post(
      "schedules",
      json!({ "name": "Payments primary", "layers": [
        { "name": "Weekly", "startsAt": "2037-11-02T09:00:00Z", "shiftMinutes": 10080, "members": [me, ana] },
      ] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let schedule = created.body["id"].as_str().unwrap().to_owned();
  sqlx::query("DELETE FROM memberships WHERE user_id = $1::uuid")
    .bind(&ana)
    .execute(&org.app.state.db)
    .await
    .unwrap();

  let detail = org.get(&format!("schedules/{schedule}")).await;
  let members: Vec<&str> = detail.body["layers"][0]["members"]
    .as_array()
    .unwrap()
    .iter()
    .map(|m| m["userId"].as_str().unwrap())
    .collect();
  assert_eq!(members, vec![me.as_str()]);
  let told: Vec<(String, Option<String>)> =
    sqlx::query_as("SELECT payload->>'title', kind FROM notifications WHERE event = 'schedule.left'")
      .fetch_all(&org.app.state.db)
      .await
      .unwrap();
  assert_eq!(
    told,
    vec![(
      "Payments primary lost Salama, who left the organization".to_owned(),
      Some("infrastructure".to_owned())
    )]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn people_choose_how_they_are_paged_and_subscribe_to_their_shifts(pool: PgPool) {
  use base64::Engine;
  use base64::engine::general_purpose::URL_SAFE_NO_PAD;
  use p256::elliptic_curve::sec1::ToSec1Point;

  let org = Org::new(pool).await;
  let put_rules = |rules: Value| {
    org.app.request(
      http::Method::PUT,
      "/api/v1/me/paging/rules",
      Some(&org.cookie),
      Some(rules),
    )
  };
  let paging = org.app.get("/api/v1/me/paging", &org.cookie).await;
  assert_eq!(paging.status, StatusCode::OK, "{}", paging.body);
  assert_eq!(
    paging.body["rules"]["urgent"],
    json!([{ "method": "email", "afterMinutes": 0 }]),
    "with no rules of their own a person is emailed at once"
  );
  let push_only = json!({ "urgent": [{ "method": "push", "afterMinutes": 0 }],
                          "notUrgent": [{ "method": "email", "afterMinutes": 0 }] });
  let refused = put_rules(push_only.clone()).await;
  assert_eq!(
    refused.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "push alone with no browser reaches nobody: {}",
    refused.body
  );

  let added = org
    .app
    .post(
      "/api/v1/me/paging/browsers",
      &org.cookie,
      json!({ "endpoint": "https://push.example.com/send/abc", "label": "Firefox on a laptop",
              "keys": { "p256dh": "bm90IGEga2V5", "auth": "c2VjcmV0" } }),
    )
    .await;
  assert_eq!(
    added.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "keys that are not a browser's are refused"
  );
  let browser = p256::SecretKey::from_slice(&[9_u8; 32]).unwrap();
  let added = org
    .app
    .post(
      "/api/v1/me/paging/browsers",
      &org.cookie,
      json!({ "endpoint": "https://push.example.com/send/abc", "label": "Firefox on a laptop",
              "keys": { "p256dh": URL_SAFE_NO_PAD.encode(browser.public_key().to_sec1_point(false).as_bytes()),
                        "auth": URL_SAFE_NO_PAD.encode([3_u8; 16]) } }),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  assert_eq!(added.body["browsers"][0]["label"], "Firefox on a laptop");
  assert!(added.body["pushKey"].as_str().is_some_and(|key| key.len() > 80));
  let saved = put_rules(push_only).await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(
    saved.body["rules"]["urgent"],
    json!([{ "method": "push", "afterMinutes": 0 }])
  );

  let feed = org.app.post("/api/v1/me/calendar-token", &org.cookie, json!({})).await;
  assert_eq!(feed.status, StatusCode::OK, "{}", feed.body);
  let url = feed.body["url"].as_str().unwrap();
  let path = &url[url.find("/api/v1/calendar/").unwrap()..];
  let calendar = org.app.request(http::Method::GET, path, None, None).await;
  assert_eq!(calendar.status, StatusCode::OK);
  assert_eq!(calendar.headers[header::CONTENT_TYPE], "text/calendar; charset=utf-8");
  let renewed = org.app.post("/api/v1/me/calendar-token", &org.cookie, json!({})).await;
  assert_ne!(renewed.body["url"], feed.body["url"]);
  let old = org.app.request(http::Method::GET, path, None, None).await;
  assert_eq!(old.status, StatusCode::NOT_FOUND, "a new feed retires the old one");
}
