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
        json!({ "name": name, "kind": "http", "intervalSeconds": 60, "config": { "url": "https://example.com/" },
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
        job_id: None,
        trigger: Trigger::Schedule,
        attempt: 0,
        delivery: 0,
        retry_of: None,
        judged_location_id: None,
        missed_deadline: false,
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
  assert_eq!(incident["can"], json!(["acknowledge", "resolve", "edit", "comment"]));
  let seen = org.send(&viewer, Method::GET, &path, None).await;
  assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
  assert_eq!(seen.body["can"], json!([]), "a viewer reads, nothing more");
  let acked = org
    .send(&org.owner, Method::POST, &format!("{path}/acknowledge"), None)
    .await;
  assert_eq!(acked.body["can"], json!(["resolve", "edit", "comment"]));
  let resolved = org
    .send(&org.owner, Method::POST, &format!("{path}/resolve"), Some(json!({})))
    .await;
  assert_eq!(resolved.body["can"], json!(["edit", "comment"]));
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
  assert_eq!(kinds, vec!["opened", "location_failing", "location_recovered"]);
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
  assert_eq!(listed.body[0]["checks"].as_array().unwrap().len(), 2);
  assert_eq!(listed.body[1]["name"], "Support line");

  org.run(charge, office, RunStatus::Failed).await;
  let failing = org.send(&org.owner, Method::GET, &components, None).await;
  let charge_row = failing.body[0]["checks"]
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
    "1 check is shown on a status page (Card charge as Card payments on Acme status); remove it from the page first"
  );
  let component = listed.body[0]["id"].as_str().unwrap();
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
