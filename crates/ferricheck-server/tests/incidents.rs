#![cfg(test)]
//! The incident lifecycle: numbers, filters, rights, resolutions, the
//! timeline, and what status pages show of them.

mod common;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{RunInput, record_run};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Org {
  app: TestApp,
  owner: String,
  slug: String,
  id: Uuid,
}

impl Org {
  async fn new(pool: PgPool) -> Self {
    let app = TestApp::new(pool);
    let (owner, slug) = app.signup("salama@example.com", "Acme").await;
    // Some checks here run from two locations, past Free's one.
    common::assign_plan_by_slug(&app.state.db, &slug, "team").await;
    let id = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
      .bind(&slug)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
    Self { app, owner, slug, id }
  }

  fn path(&self, rest: &str) -> String {
    format!("/api/v1/orgs/{}/{rest}", self.slug)
  }

  async fn send(&self, who: &str, method: Method, rest: &str, body: Option<Value>) -> common::Response {
    self.app.request(method, &self.path(rest), Some(who), body).await
  }

  async fn created(&self, rest: &str, body: Value) -> Value {
    let response = self.send(&self.owner, Method::POST, rest, Some(body)).await;
    assert!(response.status.is_success(), "POST {rest}: {}", response.body);
    response.body
  }

  async fn location(&self, name: &str) -> Uuid {
    self.created("locations", json!({ "name": name })).await["id"]
      .as_str()
      .unwrap()
      .parse()
      .unwrap()
  }

  async fn check(&self, project: &str, name: &str, locations: &[Uuid]) -> Uuid {
    self
      .created(
        &format!("projects/{project}/checks"),
        json!({ "name": name, "kind": "http", "intervalSeconds": 300, "config": { "url": "https://example.com/" },
                "locations": locations, "failureThreshold": 1, "recoveryThreshold": 1 }),
      )
      .await["id"]
      .as_str()
      .unwrap()
      .parse()
      .unwrap()
  }

  /// A person in the organization with `role`, and their cookie.
  async fn person(&self, email: &str, role: &str) -> (String, Uuid) {
    let (cookie, _) = self.app.signup(email, &format!("{email} own")).await;
    let user: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
      .bind(email)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap();
    sqlx::query("INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, $3)")
      .bind(self.id)
      .bind(user)
      .bind(role)
      .execute(&self.app.state.db)
      .await
      .unwrap();
    (cookie, user)
  }

  async fn run(&self, check: Uuid, location: Uuid, status: RunStatus) {
    record_run(
      &self.app.state,
      RunInput {
        org_id: self.id,
        check_id: check,
        location_id: location,
        runner_id: None,
        job: None,
        trigger: Trigger::Schedule,
        attempt: 0,
        delivery: 0,
        retry_of: None,
        judged_location_id: None,
        report: RunReport {
          status,
          started_at: Utc::now(),
          duration_ms: 120,
          error: status
            .is_failure()
            .then(|| "Expected status code equals 200, got 503".to_owned()),
          cause: None,
          detail: RunDetail::default(),
          artifacts: Vec::new(),
          trace: None,
          browser: None,
          results: None,
        },
      },
    )
    .await
    .unwrap();
  }

  async fn incident(&self, title: &str, severity: &str) -> Value {
    self
      .created(
        &format!("projects/{}/incidents", common::PROJECT),
        json!({ "title": title, "severity": severity }),
      )
      .await
  }
}

fn titles(page: &Value) -> Vec<String> {
  page["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| item["title"].as_str().unwrap().to_owned())
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn incidents_are_numbered_and_filtered_on_the_server(pool: PgPool) {
  let org = Org::new(pool).await;
  let declines = org.incident("Card declines spiking", "critical").await;
  let cdn = org.incident("Stale assets from the CDN", "minor").await;
  let login = org.incident("Slow logins", "major").await;
  assert_eq!(
    [&declines, &cdn, &login].map(|i| i["number"].as_i64().unwrap()),
    [1, 2, 3],
    "numbered per organization in the order they opened"
  );
  let incidents = format!("projects/{}/incidents", common::PROJECT);
  let at = |id: &Value, action: &str| format!("{incidents}/{}/{action}", id.as_str().unwrap());
  let acked = org
    .send(&org.owner, Method::POST, &at(&declines["id"], "acknowledge"), None)
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);
  let resolved = org
    .send(
      &org.owner,
      Method::POST,
      &at(&cdn["id"], "resolve"),
      Some(json!({ "resolution": "not_an_incident" })),
    )
    .await;
  assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.body);
  assert_eq!(resolved.body["resolution"], "not_an_incident");
  assert_eq!(
    resolved.body["events"].as_array().unwrap().last().unwrap()["body"],
    "Not an incident"
  );

  let list = |query: &str| {
    let path = format!("{incidents}?{query}");
    let org = &org;
    async move { org.send(&org.owner, Method::GET, &path, None).await }
  };
  assert_eq!(
    titles(&list("status=open&status=acknowledged").await.body),
    vec!["Slow logins", "Card declines spiking"]
  );
  assert_eq!(titles(&list("status=open").await.body), vec!["Slow logins"]);
  assert_eq!(
    titles(&list("severity=critical&severity=minor").await.body),
    vec!["Stale assets from the CDN", "Card declines spiking"]
  );
  assert_eq!(titles(&list("q=INC-2").await.body), vec!["Stale assets from the CDN"]);
  assert_eq!(titles(&list("q=%2342").await.body), Vec::<String>::new());
  assert_eq!(titles(&list("q=declines").await.body), vec!["Card declines spiking"]);
  assert_eq!(
    titles(&list("q=100%25").await.body),
    Vec::<String>::new(),
    "a percent sign is a character, not a wildcard"
  );
  let inbox = org
    .send(&org.owner, Method::GET, "incidents?status=resolved", None)
    .await;
  assert_eq!(titles(&inbox.body), vec!["Stale assets from the CDN"]);
  assert!(
    list("status=all").await.status.is_client_error(),
    "an unknown state is refused, not read as open"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_says_what_the_caller_may_do_with_it(pool: PgPool) {
  let org = Org::new(pool).await;
  let (viewer, _) = org.person("viewer@example.com", "viewer").await;
  let incident = org.incident("Card declines spiking", "critical").await;
  let path = format!(
    "projects/{}/incidents/{}",
    common::PROJECT,
    incident["id"].as_str().unwrap()
  );
  assert_eq!(
    incident["can"],
    json!(["acknowledge", "resolve", "edit", "comment", "publish", "attach"])
  );
  let seen = org.send(&viewer, Method::GET, &path, None).await;
  assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
  assert_eq!(seen.body["can"], json!([]), "a viewer reads, nothing more");
  let acked = org
    .send(&org.owner, Method::POST, &format!("{path}/acknowledge"), None)
    .await;
  assert_eq!(
    acked.body["can"],
    json!(["resolve", "edit", "comment", "publish", "attach"])
  );
  let resolved = org
    .send(&org.owner, Method::POST, &format!("{path}/resolve"), Some(json!({})))
    .await;
  assert_eq!(resolved.body["can"], json!(["edit", "comment", "publish"]));
  assert_eq!(resolved.body["resolution"], "fixed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn only_someone_who_reaches_the_project_can_own_its_incident(pool: PgPool) {
  let org = Org::new(pool).await;
  org
    .created(
      "projects",
      json!({ "name": "Payments", "slug": "payments", "defaultAccess": "none" }),
    )
    .await;
  let (_, outsider) = org.person("outsider@example.com", "member").await;
  let incident = org
    .created("projects/payments/incidents", json!({ "title": "Card declines" }))
    .await;
  let path = format!("projects/payments/incidents/{}", incident["id"].as_str().unwrap());
  let refused = org
    .send(
      &org.owner,
      Method::PATCH,
      &path,
      Some(json!({ "assigneeId": outsider })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "assigneeId");
  let granted = org
    .send(
      &org.owner,
      Method::PUT,
      "projects/payments/members",
      Some(json!({ "userId": outsider, "role": "viewer" })),
    )
    .await;
  assert_eq!(granted.status, StatusCode::NO_CONTENT, "{}", granted.body);
  let assigned = org
    .send(
      &org.owner,
      Method::PATCH,
      &path,
      Some(json!({ "assigneeId": outsider })),
    )
    .await;
  assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.body);
  assert_eq!(assigned.body["assigneeId"], json!(outsider));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_location_recovering_lands_on_the_timeline(pool: PgPool) {
  let org = Org::new(pool).await;
  let office = org.location("Office").await;
  let lab = org.location("Lab").await;
  let check = org.check(common::PROJECT, "Checkout", &[office, lab]).await;
  org.run(check, office, RunStatus::Failed).await;
  org.run(check, lab, RunStatus::Failed).await;
  org.run(check, office, RunStatus::Passed).await;
  let open = org
    .send(
      &org.owner,
      Method::GET,
      &format!("projects/{}/incidents?check={check}", common::PROJECT),
      None,
    )
    .await;
  let id = open.body["items"][0]["id"].as_str().unwrap().to_owned();
  let detail = org
    .send(
      &org.owner,
      Method::GET,
      &format!("projects/{}/incidents/{id}", common::PROJECT),
      None,
    )
    .await;
  let kinds: Vec<&str> = detail.body["events"]
    .as_array()
    .unwrap()
    .iter()
    .map(|event| event["kind"].as_str().unwrap())
    .collect();
  assert_eq!(kinds, vec!["opened", "paged", "location_failing", "location_recovered"]);
  assert_eq!(detail.body["status"], "open");
  assert_eq!(detail.body["failingLocations"], json!([lab]));

  org.run(check, lab, RunStatus::Passed).await;
  let resolved = org
    .send(
      &org.owner,
      Method::GET,
      &format!("projects/{}/incidents/{id}", common::PROJECT),
      None,
    )
    .await;
  assert_eq!(resolved.body["status"], "resolved");
  assert_eq!(resolved.body["resolution"], "fixed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn components_follow_several_checks_and_keep_them(pool: PgPool) {
  let org = Org::new(pool).await;
  let office = org.location("Office").await;
  let charge = org.check(common::PROJECT, "Card charge", &[office]).await;
  let refunds = org.check(common::PROJECT, "Refunds", &[office]).await;
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let components = format!("status-pages/{}/components", page["id"].as_str().unwrap());
  let added = org
    .send(
      &org.owner,
      Method::POST,
      &components,
      Some(json!({ "name": "Card payments", "groupName": "Payments", "checkIds": [charge, refunds] })),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  let support = org
    .send(
      &org.owner,
      Method::POST,
      &components,
      Some(json!({ "name": "Support line" })),
    )
    .await;
  assert_eq!(support.status, StatusCode::CREATED, "a component may follow no check");
  let listed = org.send(&org.owner, Method::GET, &components, None).await;
  assert_eq!(listed.body["items"][0]["checks"].as_array().unwrap().len(), 2);
  assert_eq!(listed.body["items"][1]["name"], "Support line");

  org.run(charge, office, RunStatus::Failed).await;
  let failing = org.send(&org.owner, Method::GET, &components, None).await;
  let charge_row = failing.body["items"][0]["checks"]
    .as_array()
    .unwrap()
    .iter()
    .find(|check| check["id"] == json!(charge))
    .unwrap()
    .clone();
  assert_eq!(
    charge_row["incidentNumber"], 1,
    "the editor sees which check has an incident"
  );

  let check_path = format!("projects/{}/checks/{charge}", common::PROJECT);
  let refused = org.send(&org.owner, Method::DELETE, &check_path, None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert_eq!(
    refused.body["error"]["message"],
    "Card charge is used by Card payments on Acme status; take it off that component first"
  );
  let component = listed.body["items"][0]["id"].as_str().unwrap();
  let kept = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{components}/{component}"),
      Some(json!({ "name": "Card payments", "groupName": "Payments", "checkIds": [refunds] })),
    )
    .await;
  assert_eq!(kept.status, StatusCode::OK, "{}", kept.body);
  let deleted = org.send(&org.owner, Method::DELETE, &check_path, None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_draft_page_previews_for_its_organization_only(pool: PgPool) {
  let org = Org::new(pool).await;
  let (guest, _) = org.person("guest@example.com", "guest").await;
  let (stranger, _) = org.app.signup("stranger@example.com", "Elsewhere").await;
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let public = format!("/api/v1/public/status/{}", page["slug"].as_str().unwrap());
  let preview = format!("{public}?preview=true");
  let anyone = org.app.request(Method::GET, &public, None, None).await;
  assert_eq!(anyone.status, StatusCode::NOT_FOUND, "a draft is not public");
  assert_eq!(
    org.app.request(Method::GET, &preview, None, None).await.status,
    StatusCode::NOT_FOUND
  );
  for outsider in [&guest, &stranger] {
    assert_eq!(
      org
        .app
        .request(Method::GET, &preview, Some(outsider), None)
        .await
        .status,
      StatusCode::NOT_FOUND
    );
  }
  let shown = org.app.request(Method::GET, &preview, Some(&org.owner), None).await;
  assert_eq!(shown.status, StatusCode::OK, "{}", shown.body);
  assert_eq!(shown.body["preview"], true);
  assert_eq!(shown.body["title"], "Acme status");
}

/// A page with one component following `checks`, automated as `mode`.
async fn page_with(org: &Org, checks: &[Uuid], mode: &str) -> (String, String, String) {
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let id = page["id"].as_str().unwrap().to_owned();
  let slug = page["slug"].as_str().unwrap().to_owned();
  let published = org
    .send(
      &org.owner,
      Method::PATCH,
      &format!("status-pages/{id}"),
      Some(json!({ "published": true })),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK, "{}", published.body);
  let components = org
    .created(
      &format!("status-pages/{id}/components"),
      json!({ "name": "Card payments", "checkIds": checks,
              "automation": { "mode": mode, "impact": "major_outage", "cooldownMinutes": 30,
                              "firstMessage": "", "lastMessage": "", "notify": true } }),
    )
    .await;
  let component = components["items"][0]["id"].as_str().unwrap().to_owned();
  (id, slug, component)
}

async fn public(org: &Org, slug: &str) -> Value {
  org.app.state.status_cache.clear();
  let response = org
    .app
    .request(Method::GET, &format!("/api/v1/public/status/{slug}"), None, None)
    .await;
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  response.body
}

async fn reports_of(org: &Org, page: &str) -> Vec<Value> {
  org
    .send(&org.owner, Method::GET, &format!("status-pages/{page}/reports"), None)
    .await
    .body["items"]
    .as_array()
    .unwrap()
    .clone()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_report_tells_an_incident_from_first_update_to_resolved(pool: PgPool) {
  let org = Org::new(pool).await;
  let (viewer, _) = org.person("viewer@example.com", "viewer").await;
  let office = org.location("Office").await;
  let charge = org.check(common::PROJECT, "Card charge", &[office]).await;
  let (page, slug, component) = page_with(&org, &[charge], "off").await;
  let incident = org.incident("Card declines spiking", "critical").await;
  let incident_id = incident["id"].as_str().unwrap();
  let report_body = json!({
    "title": "Card payments failing",
    "state": "investigating",
    "message": "We are looking into failed card payments.",
    "components": [{ "componentId": component, "impact": "major_outage" }],
    "incidentIds": [incident_id],
  });
  let refused = org
    .send(
      &viewer,
      Method::POST,
      &format!("status-pages/{page}/reports"),
      Some(report_body.clone()),
    )
    .await;
  assert_eq!(
    refused.status,
    StatusCode::FORBIDDEN,
    "a viewer does not speak for the organization"
  );
  let report = org.created(&format!("status-pages/{page}/reports"), report_body).await;
  let report_id = report["id"].as_str().unwrap().to_owned();
  assert_eq!(report["incidents"][0]["number"], 1);

  let shown = public(&org, &slug).await;
  assert_eq!(shown["status"], "major_outage");
  assert_eq!(shown["components"][0]["status"], "major_outage");
  assert_eq!(
    shown["reports"][0]["updates"][0]["message"],
    "We are looking into failed card payments."
  );
  assert_eq!(
    shown["components"][0]["days"][89]["reports"][0]["title"],
    "Card payments failing"
  );

  let incident_path = format!("projects/{}/incidents/{incident_id}", common::PROJECT);
  let told = org.send(&org.owner, Method::GET, &incident_path, None).await;
  assert_eq!(told.body["reports"][0]["state"], "investigating");
  assert_eq!(
    told.body["events"].as_array().unwrap().last().unwrap()["kind"],
    "status_update"
  );
  assert!(told.body["can"].as_array().unwrap().contains(&json!("publish")));

  let wrong = org
    .send(
      &org.owner,
      Method::POST,
      &format!("status-pages/{page}/reports/{report_id}/updates"),
      Some(json!({ "state": "completed", "message": "Done." })),
    )
    .await;
  assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.body);
  for (state, message, impact) in [
    (
      "identified",
      "Our acquirer has an outage; we are moving traffic.",
      "partial_outage",
    ),
    ("resolved", "Card payments work again.", "partial_outage"),
  ] {
    let posted = org
      .send(
        &org.owner,
        Method::POST,
        &format!("status-pages/{page}/reports/{report_id}/updates"),
        Some(json!({ "state": state, "message": message,
                     "components": [{ "componentId": component, "impact": impact }] })),
      )
      .await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.body);
  }
  let after = public(&org, &slug).await;
  assert_eq!(after["status"], "operational");
  assert_eq!(after["reports"], json!([]));
  assert_eq!(after["recent"][0]["updates"].as_array().unwrap().len(), 3);
  assert_eq!(after["recent"][0]["affected"], json!(["Card payments"]));
  let uptime = after["components"][0]["uptime90d"].as_f64().unwrap();
  assert!(uptime < 100.0, "a major outage cost uptime: {uptime}");

  let history = org
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/status/{slug}/history"),
      None,
      None,
    )
    .await;
  assert_eq!(history.body["items"][0]["title"], "Card payments failing");
  let permalink = org
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/status/{slug}/reports/{report_id}"),
      None,
      None,
    )
    .await;
  assert_eq!(permalink.body["state"], "resolved");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn automation_drafts_a_report_and_resolves_it_with_its_incident(pool: PgPool) {
  let org = Org::new(pool).await;
  let office = org.location("Office").await;
  let charge = org.check(common::PROJECT, "Card charge", &[office]).await;
  let (page, slug, _) = page_with(&org, &[charge], "draft").await;
  org.run(charge, office, RunStatus::Failed).await;
  let drafted = reports_of(&org, &page).await;
  assert_eq!(drafted.len(), 1);
  assert_eq!(drafted[0]["draft"], true);
  assert_eq!(drafted[0]["title"], "Problems with Card payments");
  assert_eq!(drafted[0]["incidents"][0]["number"], 1);
  let quiet = public(&org, &slug).await;
  assert_eq!(quiet["status"], "operational", "a draft tells nobody");
  assert_eq!(quiet["reports"], json!([]));

  let report = drafted[0]["id"].as_str().unwrap();
  let published = org
    .send(
      &org.owner,
      Method::POST,
      &format!("status-pages/{page}/reports/{report}/publish"),
      Some(json!({})),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK, "{}", published.body);
  let loud = public(&org, &slug).await;
  assert_eq!(loud["status"], "major_outage");
  assert_eq!(
    loud["reports"][0]["updates"][0]["message"],
    "We are investigating problems with Card payments."
  );

  org.run(charge, office, RunStatus::Passed).await;
  let resolved = public(&org, &slug).await;
  assert_eq!(resolved["status"], "operational");
  assert_eq!(
    resolved["recent"][0]["updates"][0]["message"],
    "Card payments is working normally again."
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failure_within_the_cool_down_reopens_the_report(pool: PgPool) {
  let org = Org::new(pool).await;
  // Disable the project's 5-minute incident reopen cooldown so the second
  // failure opens a distinct incident within the status report's cooldown.
  sqlx::query("UPDATE projects SET reopen_cooldown_seconds = 0")
    .execute(&org.app.state.db)
    .await
    .unwrap();
  let office = org.location("Office").await;
  let charge = org.check(common::PROJECT, "Card charge", &[office]).await;
  let (page, _, _) = page_with(&org, &[charge], "publish").await;
  org.run(charge, office, RunStatus::Failed).await;
  org.run(charge, office, RunStatus::Passed).await;
  let first = reports_of(&org, &page).await;
  assert_eq!(first[0]["state"], "resolved");
  org.run(charge, office, RunStatus::Failed).await;
  let again = reports_of(&org, &page).await;
  assert_eq!(again.len(), 1, "one report for a flapping check: {again:?}");
  assert_eq!(again[0]["state"], "investigating");
  assert_eq!(again[0]["incidents"].as_array().unwrap().len(), 2);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_person_writing_takes_a_report_out_of_automation(pool: PgPool) {
  let org = Org::new(pool).await;
  let office = org.location("Office").await;
  let charge = org.check(common::PROJECT, "Card charge", &[office]).await;
  let (page, _, _) = page_with(&org, &[charge], "publish").await;
  org.run(charge, office, RunStatus::Failed).await;
  let report = reports_of(&org, &page).await[0]["id"].as_str().unwrap().to_owned();
  let posted = org
    .send(
      &org.owner,
      Method::POST,
      &format!("status-pages/{page}/reports/{report}/updates"),
      Some(json!({ "state": "monitoring", "message": "A fix is out; we are watching." })),
    )
    .await;
  assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.body);
  assert_eq!(posted.body["automatic"], false);
  org.run(charge, office, RunStatus::Passed).await;
  let still = reports_of(&org, &page).await;
  assert_eq!(still[0]["state"], "monitoring", "a person closes what a person touched");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_postmortem_is_written_followed_up_and_published(pool: PgPool) {
  let org = Org::new(pool).await;
  let owner: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&org.app.state.db)
    .await
    .unwrap();
  let incident = org.incident("Card declines spiking", "critical").await;
  let id = incident["id"].as_str().unwrap();
  let base = format!("projects/{}/incidents/{id}", common::PROJECT);
  let fresh = org
    .send(&org.owner, Method::GET, &format!("{base}/postmortem"), None)
    .await;
  assert_eq!(fresh.body["state"], "none");
  assert!(fresh.body["body"].as_str().unwrap().contains("## Root cause"));

  let event = incident["events"][0]["id"].as_str().unwrap();
  let keyed = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{base}/events/{event}/key"),
      Some(json!({ "key": true })),
    )
    .await;
  assert_eq!(keyed.status, StatusCode::NO_CONTENT, "{}", keyed.body);
  let saved = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{base}/postmortem"),
      Some(json!({ "body": "## Summary\n\nThe acquirer failed.", "state": "draft" })),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(saved.body["keyEvents"][0]["kind"], "opened");

  let added = org
    .send(
      &org.owner,
      Method::POST,
      &format!("{base}/follow-ups"),
      Some(json!({ "title": "Alert on the acquirer's error rate", "ownerId": owner, "dueOn": "2026-11-07" })),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  let follow_up = added.body["items"][0]["id"].as_str().unwrap();
  let open = org.send(&org.owner, Method::GET, "follow-ups?state=open", None).await;
  assert_eq!(open.body["items"][0]["incidentNumber"], 1);
  let done = org
    .send(
      &org.owner,
      Method::PATCH,
      &format!("{base}/follow-ups/{follow_up}"),
      Some(json!({ "state": "done", "dueOn": null })),
    )
    .await;
  assert_eq!(done.body["items"][0]["state"], "done", "{}", done.body);
  assert!(done.body["items"][0]["dueOn"].is_null());
  assert_eq!(done.body["items"][0]["owner"], "Salama", "an omitted owner stays");
  let open = org.send(&org.owner, Method::GET, "follow-ups?state=open", None).await;
  assert_eq!(open.body["items"], json!([]));

  let nothing = org
    .send(
      &org.owner,
      Method::POST,
      &format!("{base}/postmortem/publish"),
      Some(json!({})),
    )
    .await;
  assert_eq!(nothing.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", nothing.body);
  org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{base}/postmortem"),
      Some(
        json!({ "body": "## Summary\n\nThe acquirer failed.", "state": "completed",
                   "publicBody": "Our card acquirer failed; we now fail over to a second one." }),
      ),
    )
    .await;
  let nowhere = org
    .send(
      &org.owner,
      Method::POST,
      &format!("{base}/postmortem/publish"),
      Some(json!({})),
    )
    .await;
  assert_eq!(nowhere.status, StatusCode::CONFLICT, "no report to put it on");
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let page_id = page["id"].as_str().unwrap();
  org
    .send(
      &org.owner,
      Method::PATCH,
      &format!("status-pages/{page_id}"),
      Some(json!({ "published": true })),
    )
    .await;
  let report = org
    .created(
      &format!("status-pages/{page_id}/reports"),
      json!({ "title": "Card payments failing", "state": "resolved", "message": "Fixed.", "incidentIds": [id] }),
    )
    .await;
  let published = org
    .send(
      &org.owner,
      Method::POST,
      &format!("{base}/postmortem/publish"),
      Some(json!({})),
    )
    .await;
  assert_eq!(published.status, StatusCode::OK, "{}", published.body);
  let public = org
    .app
    .request(
      Method::GET,
      &format!(
        "/api/v1/public/status/{}/reports/{}",
        page["slug"].as_str().unwrap(),
        report["id"].as_str().unwrap()
      ),
      None,
      None,
    )
    .await;
  assert_eq!(
    public.body["postmortem"],
    "Our card acquirer failed; we now fail over to a second one."
  );
  let locked = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{base}/postmortem"),
      Some(json!({ "body": "changed", "state": "completed" })),
    )
    .await;
  assert_eq!(
    locked.status,
    StatusCode::CONFLICT,
    "a completed postmortem is reopened first"
  );
  let listed = org
    .send(
      &org.owner,
      Method::GET,
      &format!("projects/{}/incidents", common::PROJECT),
      None,
    )
    .await;
  assert_eq!(listed.body["items"][0]["postmortem"], "completed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_attaches_to_one_open_parent_across_projects(pool: PgPool) {
  let org = Org::new(pool).await;
  org
    .created("projects", json!({ "name": "Payments", "slug": "payments" }))
    .await;
  let parent = org
    .created(
      "projects/payments/incidents",
      json!({ "title": "Card acquirer is down" }),
    )
    .await;
  let child = org.incident("Card charge is failing", "major").await;
  let other = org.incident("Refunds are failing", "minor").await;
  let id = |incident: &Value| incident["id"].as_str().unwrap().to_owned();
  let at = |incident: &Value| {
    format!(
      "projects/{}/incidents/{}",
      incident["projectSlug"].as_str().unwrap(),
      id(incident)
    )
  };
  let patch = |incident: &Value, parent: Value| {
    let path = at(incident);
    let org = &org;
    async move {
      org
        .send(&org.owner, Method::PATCH, &path, Some(json!({ "parentId": parent })))
        .await
    }
  };

  let itself = patch(&child, json!(id(&child))).await;
  assert_eq!(itself.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", itself.body);
  let attached = patch(&child, json!(id(&parent))).await;
  assert_eq!(attached.status, StatusCode::OK, "{}", attached.body);
  assert_eq!(attached.body["parentId"], json!(id(&parent)));
  assert_eq!(attached.body["parentNumber"], parent["number"]);
  assert_eq!(attached.body["parent"]["title"], "Card acquirer is down");
  assert_eq!(attached.body["parent"]["projectSlug"], "payments");
  assert_eq!(
    attached.body["events"].as_array().unwrap().last().unwrap()["kind"],
    "attached"
  );

  let onto_child = patch(&other, json!(id(&child))).await;
  assert_eq!(
    onto_child.status,
    StatusCode::CONFLICT,
    "one level only: {}",
    onto_child.body
  );
  patch(&other, json!(id(&parent))).await;
  let shown = org.send(&org.owner, Method::GET, &at(&parent), None).await;
  assert_eq!(shown.body["childCount"], 2);
  let attached: Vec<&str> = shown.body["attached"]
    .as_array()
    .unwrap()
    .iter()
    .map(|related| related["title"].as_str().unwrap())
    .collect();
  assert_eq!(attached, vec!["Card charge is failing", "Refunds are failing"]);
  assert_eq!(
    shown.body["can"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|can| *can == "attach")
      .count(),
    0,
    "a parent cannot itself be attached"
  );
  let parent_elsewhere = patch(&parent, json!(id(&other))).await;
  assert_eq!(
    parent_elsewhere.status,
    StatusCode::CONFLICT,
    "{}",
    parent_elsewhere.body
  );

  let listed = org
    .send(
      &org.owner,
      Method::GET,
      &format!("incidents?parent={}", id(&parent)),
      None,
    )
    .await;
  assert_eq!(
    titles(&listed.body),
    vec!["Refunds are failing", "Card charge is failing"]
  );

  let detached = patch(&other, Value::Null).await;
  assert_eq!(detached.status, StatusCode::OK, "{}", detached.body);
  assert_eq!(detached.body["parentId"], Value::Null);
  let kinds: Vec<String> = org.send(&org.owner, Method::GET, &at(&parent), None).await.body["events"]
    .as_array()
    .unwrap()
    .iter()
    .map(|event| event["kind"].as_str().unwrap().to_owned())
    .collect();
  assert_eq!(
    kinds,
    vec!["opened", "paged", "child_attached", "child_attached", "child_detached"]
  );

  let resolved = org
    .send(
      &org.owner,
      Method::POST,
      &format!("{}/resolve", at(&parent)),
      Some(json!({})),
    )
    .await;
  assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.body);
  let to_resolved = patch(&other, json!(id(&parent))).await;
  assert_eq!(to_resolved.status, StatusCode::CONFLICT, "{}", to_resolved.body);
  let child_after = org.send(&org.owner, Method::GET, &at(&child), None).await;
  assert_eq!(
    child_after.body["status"], "open",
    "resolving the parent leaves its children to resolve on their own"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn attaching_needs_respond_rights_in_the_parents_project(pool: PgPool) {
  let org = Org::new(pool).await;
  org
    .created(
      "projects",
      json!({ "name": "Payments", "slug": "payments", "defaultAccess": "none" }),
    )
    .await;
  let parent = org
    .created(
      "projects/payments/incidents",
      json!({ "title": "Card acquirer is down" }),
    )
    .await;
  let (member, user) = org.person("member@example.com", "member").await;
  let child = org.incident("Card charge is failing", "major").await;
  let path = format!(
    "projects/{}/incidents/{}",
    common::PROJECT,
    child["id"].as_str().unwrap()
  );
  let unseen = org
    .send(&member, Method::PATCH, &path, Some(json!({ "parentId": parent["id"] })))
    .await;
  assert_eq!(unseen.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unseen.body);
  assert_eq!(unseen.body["error"]["field"], "parentId");
  let attached = org
    .send(
      &org.owner,
      Method::PATCH,
      &path,
      Some(json!({ "parentId": parent["id"] })),
    )
    .await;
  assert_eq!(attached.status, StatusCode::OK, "{}", attached.body);
  let seen = org.send(&member, Method::GET, &path, None).await;
  assert_eq!(seen.body["parentId"], parent["id"]);
  assert_eq!(seen.body["parent"], Value::Null, "the parent's project is out of reach");

  org
    .send(
      &org.owner,
      Method::PUT,
      "projects/payments/members",
      Some(json!({ "userId": user, "role": "viewer" })),
    )
    .await;
  let other = org.incident("Refunds are failing", "minor").await;
  let viewer = org
    .send(
      &member,
      Method::PATCH,
      &format!(
        "projects/{}/incidents/{}",
        common::PROJECT,
        other["id"].as_str().unwrap()
      ),
      Some(json!({ "parentId": parent["id"] })),
    )
    .await;
  assert_eq!(viewer.status, StatusCode::FORBIDDEN, "{}", viewer.body);
}

async fn by_host(org: &Org, host: &str) -> common::Response {
  org.app.state.status_cache.clear();
  org
    .app
    .request(Method::GET, &format!("/api/v1/public/status/~{host}"), None, None)
    .await
}

async fn domain_check(org: &Org, host: &str) -> StatusCode {
  org
    .app
    .request(
      Method::GET,
      &format!("/api/v1/public/domains/check?domain={host}"),
      None,
      None,
    )
    .await
    .status
}

async fn upload(org: &Org, path: &str, content: Vec<u8>) -> (StatusCode, Value) {
  org
    .app
    .send_bytes(Method::PUT, path, &org.owner, "application/octet-stream", content)
    .await
}

/// A nameserver answering CNAME queries from a table, and nothing else.
async fn cname_server(
  records: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
) -> std::net::SocketAddr {
  use hickory_resolver::proto::op::Message;
  use hickory_resolver::proto::rr::rdata::CNAME;
  use hickory_resolver::proto::rr::{Name, RData, Record, RecordType};

  let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
  let address = socket.local_addr().unwrap();
  tokio::spawn(async move {
    let mut buffer = [0_u8; 4096];
    loop {
      let Ok((len, peer)) = socket.recv_from(&mut buffer).await else {
        break;
      };
      let Ok(request) = Message::from_vec(&buffer[..len]) else {
        continue;
      };
      let mut response = Message::response(request.metadata.id, request.metadata.op_code);
      response.metadata.recursion_desired = request.metadata.recursion_desired;
      response.metadata.recursion_available = true;
      response.metadata.authoritative = true;
      for query in &request.queries {
        response.add_query(query.clone());
        let name = query.name().to_ascii().trim_end_matches('.').to_lowercase();
        let target = records.lock().unwrap().get(&name).cloned();
        if let (RecordType::CNAME, Some(target)) = (query.query_type(), target) {
          response.add_answer(Record::from_rdata(
            query.name().clone(),
            60,
            RData::CNAME(CNAME(Name::from_ascii(format!("{target}.")).unwrap())),
          ));
        }
      }
      let _ = socket.send_to(&response.to_vec().unwrap(), peer).await;
    }
  });
  address
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_custom_domain_answers_once_its_dns_points_here(pool: PgPool) {
  let records = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
  let resolver = cname_server(records.clone()).await;
  let app = TestApp::with(pool, |config| config.dns_resolver = Some(resolver.to_string()));
  let (owner, slug) = app.signup("salama@example.com", "Acme").await;
  let id = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let org = Org { app, owner, slug, id };
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let path = format!("status-pages/{}", page["id"].as_str().unwrap());
  let set = org
    .send(
      &org.owner,
      Method::PATCH,
      &path,
      Some(json!({ "customDomain": "Status.Acme.test", "published": true })),
    )
    .await;
  assert_eq!(set.body["customDomain"], "status.acme.test");
  assert_eq!(set.body["domainVerifiedAt"], Value::Null);
  assert_eq!(
    by_host(&org, "status.acme.test").await.status,
    StatusCode::NOT_FOUND,
    "an unverified domain answers nothing"
  );
  assert_eq!(domain_check(&org, "status.acme.test").await, StatusCode::NOT_FOUND);

  let verify = format!("{path}/domain/verify");
  let missing = org.send(&org.owner, Method::POST, &verify, None).await;
  assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", missing.body);
  assert!(
    missing.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("add a CNAME record"),
    "{}",
    missing.body
  );
  records
    .lock()
    .unwrap()
    .insert("status.acme.test".to_owned(), "elsewhere.example.com".to_owned());
  let elsewhere = org.send(&org.owner, Method::POST, &verify, None).await;
  assert!(
    elsewhere.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("CNAME for elsewhere.example.com"),
    "{}",
    elsewhere.body
  );
  records
    .lock()
    .unwrap()
    .insert("status.acme.test".to_owned(), "localhost".to_owned());
  let verified = org.send(&org.owner, Method::POST, &verify, None).await;
  assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
  assert!(verified.body["domainVerifiedAt"].is_string());
  assert_eq!(verified.body["url"], "https://status.acme.test/");
  let served = by_host(&org, "status.acme.test").await;
  assert_eq!(served.status, StatusCode::OK, "{}", served.body);
  assert_eq!(served.body["domain"], "status.acme.test");
  assert_eq!(domain_check(&org, "status.acme.test").await, StatusCode::OK);

  let moved = org
    .send(
      &org.owner,
      Method::PATCH,
      &path,
      Some(json!({ "customDomain": "status.acme.example" })),
    )
    .await;
  assert_eq!(
    moved.body["domainVerifiedAt"],
    Value::Null,
    "a new domain is verified afresh"
  );
  assert_eq!(by_host(&org, "status.acme.test").await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_page_carries_its_logo_accent_and_time_zone(pool: PgPool) {
  let org = Org::new(pool).await;
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let path = format!("status-pages/{}", page["id"].as_str().unwrap());
  let slug = page["slug"].as_str().unwrap().to_owned();
  let patch = |body: Value| org.send(&org.owner, Method::PATCH, &path, Some(body));
  let pale = patch(json!({ "accent": "#ffcc00" })).await;
  assert_eq!(pale.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", pale.body);
  assert_eq!(pale.body["error"]["field"], "accent");
  let zone = patch(json!({ "timezone": "Mars/Olympus" })).await;
  assert_eq!(zone.body["error"]["field"], "timezone");
  let set = patch(json!({ "accent": "#1D4ED8", "timezone": "Europe/Berlin", "published": true })).await;
  assert_eq!(set.status, StatusCode::OK, "{}", set.body);
  assert_eq!(set.body["accent"], "#1d4ed8");
  assert_eq!(set.body["timezone"], "Europe/Berlin");

  let logo_path = org.path(&format!("{path}/logo"));
  let (status, body) = upload(&org, &logo_path, b"not an image".to_vec()).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
  let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><rect width=\"1\" height=\"1\"/></svg>";
  let (status, body) = upload(&org, &logo_path, svg.to_vec()).await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let logo = body["logoUrl"].as_str().unwrap().to_owned();
  assert!(
    logo.starts_with(&format!("/api/v1/public/status/{slug}/logo?v=")),
    "{logo}"
  );

  let shown = public(&org, &slug).await;
  assert_eq!(shown["logoUrl"], json!(logo));
  assert_eq!(shown["accent"], "#1d4ed8");
  assert_eq!(shown["timezone"], "Europe/Berlin");
  assert_eq!(shown["domain"], Value::Null);
  let (status, headers, bytes) = org.app.raw(&logo, "", None).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers["content-type"], "image/svg+xml");
  assert!(headers["content-security-policy"].to_str().unwrap().contains("sandbox"));
  assert_eq!(&bytes[..], &svg[..]);

  let removed = org
    .send(&org.owner, Method::DELETE, &format!("{path}/logo"), None)
    .await;
  assert_eq!(removed.body["logoUrl"], Value::Null);
}

/// A window from `from` to `to` minutes from now, for every check.
fn window_body(from: i64, to: i64, recurrence: &str) -> Value {
  let now = Utc::now();
  json!({ "name": "Database upgrade", "startsAt": now + chrono::Duration::minutes(from),
          "endsAt": now + chrono::Duration::minutes(to), "recurrence": recurrence })
}

async fn announced_report(org: &Org, page: &str, report: &str) -> Value {
  let detail = org
    .send(
      &org.owner,
      Method::GET,
      &format!("status-pages/{page}/reports/{report}"),
      None,
    )
    .await;
  assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
  detail.body
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn announced_maintenance_is_scheduled_started_and_completed_with_its_window(pool: PgPool) {
  let org = Org::new(pool).await;
  let (page, slug, component) = page_with(&org, &[], "off").await;
  let window = org.created("maintenance", window_body(120, 180, "none")).await;
  let window_path = format!("maintenance/{}", window["id"].as_str().unwrap());
  let announced = org
    .created(
      &format!("status-pages/{page}/announcements"),
      json!({ "windowId": window["id"], "title": "Database upgrade", "componentIds": [component],
              "message": "Card payments are read only for an hour." }),
    )
    .await;
  let report = announced["reportId"].as_str().unwrap().to_owned();
  assert_eq!(announced["startsAt"], window["startsAt"]);
  let again = org
    .send(
      &org.owner,
      Method::POST,
      &format!("status-pages/{page}/announcements"),
      Some(json!({ "windowId": window["id"], "title": "Twice", "message": "Twice." })),
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
  assert_eq!(again.body["error"]["field"], "windowId");

  let shown = public(&org, &slug).await;
  assert_eq!(shown["maintenance"][0]["state"], "scheduled");
  assert_eq!(shown["maintenance"][0]["affected"], json!(["Card payments"]));
  assert_eq!(
    shown["components"][0]["status"], "operational",
    "nothing is down before it starts"
  );

  let started = org
    .send(&org.owner, Method::PUT, &window_path, Some(window_body(-5, 55, "none")))
    .await;
  assert_eq!(started.status, StatusCode::OK, "{}", started.body);
  ferricheck_server::api::status::announcements::advance_all(&org.app.state)
    .await
    .unwrap();
  let running = public(&org, &slug).await;
  assert_eq!(running["maintenance"][0]["state"], "in_progress");
  assert_eq!(running["components"][0]["status"], "maintenance");

  org
    .send(&org.owner, Method::PUT, &window_path, Some(window_body(-5, -1, "none")))
    .await;
  ferricheck_server::api::status::announcements::advance_all(&org.app.state)
    .await
    .unwrap();
  let states: Vec<String> = announced_report(&org, &page, &report).await["updatesList"]
    .as_array()
    .unwrap()
    .iter()
    .rev()
    .map(|update| update["state"].as_str().unwrap().to_owned())
    .collect();
  assert_eq!(states, vec!["scheduled", "scheduled", "in_progress", "completed"]);
  let after = public(&org, &slug).await;
  assert_eq!(after["maintenance"], json!([]));
  assert_eq!(after["components"][0]["status"], "operational");
  ferricheck_server::api::status::announcements::advance_all(&org.app.state)
    .await
    .unwrap();
  assert_eq!(
    reports_of(&org, &page).await.len(),
    1,
    "a completed one-off window is told once"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_repeating_window_is_told_one_occurrence_at_a_time_and_cancelled_with_it(pool: PgPool) {
  let org = Org::new(pool).await;
  let (page, slug, _) = page_with(&org, &[], "off").await;
  let window = org
    .created("maintenance", window_body(-24 * 60 - 30, -24 * 60 + 30, "daily"))
    .await;
  let announced = org
    .created(
      &format!("status-pages/{page}/announcements"),
      json!({ "windowId": window["id"], "title": "Nightly backup", "message": "Exports pause." }),
    )
    .await;
  let starts: chrono::DateTime<Utc> = serde_json::from_value(announced["startsAt"].clone()).unwrap();
  let ago = Utc::now() - starts;
  assert!(
    ago > chrono::Duration::minutes(29) && ago < chrono::Duration::minutes(31),
    "today's occurrence, not the first: {starts}"
  );
  assert_eq!(public(&org, &slug).await["maintenance"][0]["state"], "in_progress");

  let deleted = org
    .send(
      &org.owner,
      Method::DELETE,
      &format!("maintenance/{}", window["id"].as_str().unwrap()),
      None,
    )
    .await;
  assert!(deleted.status.is_success(), "{}", deleted.body);
  ferricheck_server::api::status::announcements::advance_all(&org.app.state)
    .await
    .unwrap();
  assert_eq!(
    public(&org, &slug).await["maintenance"],
    json!([]),
    "a deleted window's maintenance is cancelled"
  );
  let left = org
    .send(
      &org.owner,
      Method::GET,
      &format!("status-pages/{page}/announcements"),
      None,
    )
    .await;
  assert_eq!(left.body["items"], json!([]));
}
