#![cfg(test)]
//! What a project owns of its alerting and what it inherits from the
//! organization: routes and maintenance windows at both levels, who edits
//! which, how the engine applies them, the deploy file declaring a
//! project's, and the aggregates across projects (the incidents inbox, the
//! audit log's project facet, status pages over a deleted project).

mod common;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use common::TestApp;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use ferricheck_server::engine::record::{Outcome, RunInput, record_run};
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

  async fn project(&self, name: &str, slug: &str) -> Uuid {
    let created = self
      .created(
        "projects",
        json!({ "name": name, "slug": slug, "defaultAccess": "none" }),
      )
      .await;
    created["id"].as_str().unwrap().parse().unwrap()
  }

  async fn channel(&self, name: &str) -> String {
    self
      .created(
        "channels",
        json!({ "name": name, "config": { "kind": "email", "to": ["salama@example.com"] } }),
      )
      .await["id"]
      .as_str()
      .unwrap()
      .to_owned()
  }

  async fn check(&self, project: &str, name: &str, tags: &[&str], location: &str) -> Uuid {
    self
      .created(
        &format!("projects/{project}/checks"),
        json!({ "name": name, "kind": "http", "intervalSeconds": 300, "config": { "url": "https://example.com/" },
                "locations": [location], "tags": tags }),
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

  async fn grant(&self, project: &str, user: Uuid, role: &str) {
    let granted = self
      .send(
        &self.owner,
        Method::PUT,
        &format!("projects/{project}/members"),
        Some(json!({ "userId": user, "role": role })),
      )
      .await;
    assert_eq!(granted.status, StatusCode::NO_CONTENT, "{}", granted.body);
  }

  async fn run(&self, check: Uuid, location: Uuid, status: RunStatus) -> Outcome {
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
    .unwrap()
  }

  async fn in_maintenance(&self, check: Uuid) -> bool {
    sqlx::query_scalar("SELECT in_maintenance FROM runs WHERE check_id = $1 ORDER BY id DESC LIMIT 1")
      .bind(check)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap()
  }
}

fn now_window(name: &str) -> Value {
  let start = Utc::now() - chrono::Duration::minutes(5);
  json!({ "name": name, "startsAt": start, "endsAt": start + chrono::Duration::hours(1) })
}

fn ids(list: &Value) -> Vec<String> {
  list["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| item["id"].as_str().unwrap().to_owned())
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn project_admins_edit_their_projects_routes_and_windows_only(pool: PgPool) {
  let org = Org::new(pool).await;
  org.project("Storefront", "storefront").await;
  org.project("Payments", "payments").await;
  let channel = org.channel("Storefront team").await;
  let ours = org
    .created("projects/storefront/alert-routes", json!({ "channelId": channel }))
    .await;
  let theirs = org
    .created("projects/payments/alert-routes", json!({ "channelId": channel }))
    .await;
  let everyone = org.created("alert-routes", json!({ "channelId": channel })).await;
  let our_window = org
    .created("projects/storefront/maintenance", now_window("Deploy"))
    .await;
  let their_window = org.created("projects/payments/maintenance", now_window("Deploy")).await;
  let org_window = org.created("maintenance", now_window("Network change")).await;

  let (admin, user) = org.person("admin@example.com", "member").await;
  org.grant("storefront", user, "admin").await;
  org.grant("payments", user, "viewer").await;

  let listed = org
    .send(&admin, Method::GET, "projects/storefront/alert-routes", None)
    .await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(
    ids(&listed.body)[..2],
    [ours["id"].as_str().unwrap(), everyone["id"].as_str().unwrap()],
    "its own routes, then the organization's it inherits"
  );
  assert_eq!(listed.body["items"][1]["projectId"], Value::Null);
  assert_eq!(
    listed.body["items"][2]["fallback"], true,
    "and last the organization's fallback, for what no route covers"
  );
  let windows = org
    .send(&admin, Method::GET, "projects/storefront/maintenance", None)
    .await;
  assert_eq!(
    ids(&windows.body),
    vec![our_window["id"].as_str().unwrap(), org_window["id"].as_str().unwrap()]
  );

  let added = org
    .send(
      &admin,
      Method::POST,
      "projects/storefront/alert-routes",
      Some(json!({ "channelId": channel, "tags": ["checkout"], "events": ["opened"] })),
    )
    .await;
  assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
  let route = format!("projects/storefront/alert-routes/{}", ours["id"].as_str().unwrap());
  let changed = org
    .send(
      &admin,
      Method::PUT,
      &route,
      Some(json!({ "channelId": channel, "events": ["opened", "acknowledged", "resolved"] })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["events"], json!(["opened", "acknowledged", "resolved"]));
  let window = format!("projects/storefront/maintenance/{}", our_window["id"].as_str().unwrap());
  let moved = org
    .send(&admin, Method::PUT, &window, Some(now_window("Longer deploy")))
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert_eq!(
    org.send(&admin, Method::DELETE, &window, None).await.status,
    StatusCode::NO_CONTENT
  );

  // The organization's are its admins'.
  let org_route = format!("alert-routes/{}", everyone["id"].as_str().unwrap());
  for (method, rest, body) in [
    (
      Method::POST,
      "alert-routes".to_owned(),
      Some(json!({ "channelId": channel })),
    ),
    (Method::PUT, org_route.clone(), Some(json!({ "channelId": channel }))),
    (Method::DELETE, org_route, None),
    (Method::POST, "maintenance".to_owned(), Some(now_window("Mine"))),
    (
      Method::DELETE,
      format!("maintenance/{}", org_window["id"].as_str().unwrap()),
      None,
    ),
  ] {
    let refused = org.send(&admin, method.clone(), &rest, body).await;
    assert_eq!(
      refused.status,
      StatusCode::FORBIDDEN,
      "{method} {rest}: {}",
      refused.body
    );
  }
  // Nor through the project: an inherited route is not the project's.
  let inherited = format!("projects/storefront/alert-routes/{}", everyone["id"].as_str().unwrap());
  for method in [Method::GET, Method::PUT, Method::DELETE] {
    let body = (method == Method::PUT).then(|| json!({ "channelId": channel }));
    let missing = org.send(&admin, method.clone(), &inherited, body).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{method}: {}", missing.body);
  }

  // Another project's, named under this one, is not found; under its own
  // project a viewer may not change it.
  let foreign = format!("projects/storefront/alert-routes/{}", theirs["id"].as_str().unwrap());
  let foreign_window = format!(
    "projects/storefront/maintenance/{}",
    their_window["id"].as_str().unwrap()
  );
  for (method, rest) in [
    (Method::PUT, &foreign),
    (Method::DELETE, &foreign),
    (Method::PUT, &foreign_window),
    (Method::DELETE, &foreign_window),
  ] {
    let body = match method {
      Method::PUT if rest.contains("alert-routes") => Some(json!({ "channelId": channel })),
      Method::PUT => Some(now_window("Elsewhere")),
      _ => None,
    };
    let missing = org.send(&admin, method.clone(), rest, body).await;
    assert_eq!(
      missing.status,
      StatusCode::NOT_FOUND,
      "{method} {rest}: {}",
      missing.body
    );
  }
  let viewing = org
    .send(
      &admin,
      Method::DELETE,
      &format!("projects/payments/alert-routes/{}", theirs["id"].as_str().unwrap()),
      None,
    )
    .await;
  assert_eq!(viewing.status, StatusCode::FORBIDDEN, "{}", viewing.body);

  // A route for one check is its project's, and only a project's window
  // names checks.
  let (location, _) = org.app.location(&org.owner, &org.slug).await;
  let check = org.check("storefront", "Checkout", &[], &location).await;
  let at_org = org
    .send(
      &org.owner,
      Method::POST,
      "alert-routes",
      Some(json!({ "channelId": channel, "checkId": check })),
    )
    .await;
  assert_eq!(at_org.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", at_org.body);
  assert_eq!(at_org.body["error"]["field"], "checkId");
  let mut naming = now_window("Checkout only");
  naming["checkIds"] = json!([check]);
  let org_naming = org
    .send(&org.owner, Method::POST, "maintenance", Some(naming.clone()))
    .await;
  assert_eq!(
    org_naming.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    org_naming.body
  );
  assert_eq!(org_naming.body["error"]["field"], "checkIds");
  let elsewhere = org
    .send(
      &org.owner,
      Method::POST,
      "projects/payments/maintenance",
      Some(naming.clone()),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", elsewhere.body);
  let for_check = org
    .send(
      &admin,
      Method::POST,
      "projects/storefront/alert-routes",
      Some(json!({ "channelId": channel, "checkId": check })),
    )
    .await;
  assert_eq!(for_check.status, StatusCode::CREATED, "{}", for_check.body);
  assert_eq!(
    org
      .send(&admin, Method::POST, "projects/storefront/maintenance", Some(naming))
      .await
      .status,
    StatusCode::CREATED
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organization_window_silences_every_project_and_a_projects_only_its_own(pool: PgPool) {
  let org = Org::new(pool).await;
  org.project("Storefront", "storefront").await;
  org.project("Payments", "payments").await;
  let (location, _) = org.app.location(&org.owner, &org.slug).await;
  let at: Uuid = location.parse().unwrap();
  let checkout = org.check("storefront", "Checkout", &[], &location).await;
  let refunds = org.check("payments", "Refunds", &["db"], &location).await;

  let project_window = org
    .created("projects/storefront/maintenance", now_window("Deploy"))
    .await;
  org.run(checkout, at, RunStatus::Failed).await;
  org.run(refunds, at, RunStatus::Failed).await;
  assert!(
    org.in_maintenance(checkout).await,
    "the project's window covers its checks"
  );
  assert!(!org.in_maintenance(refunds).await, "and no other project's");

  org
    .send(
      &org.owner,
      Method::DELETE,
      &format!(
        "projects/storefront/maintenance/{}",
        project_window["id"].as_str().unwrap()
      ),
      None,
    )
    .await;
  let mut tagged = now_window("Database upgrade");
  tagged["tags"] = json!(["db"]);
  org.created("maintenance", tagged).await;
  org.run(checkout, at, RunStatus::Failed).await;
  org.run(refunds, at, RunStatus::Failed).await;
  assert!(!org.in_maintenance(checkout).await);
  assert!(
    org.in_maintenance(refunds).await,
    "an organization window's tags reach every project"
  );

  let everything = org.created("maintenance", now_window("Network change")).await;
  org.run(checkout, at, RunStatus::Failed).await;
  org.run(refunds, at, RunStatus::Failed).await;
  assert!(
    org.in_maintenance(checkout).await,
    "an organization window covers every project"
  );
  assert!(org.in_maintenance(refunds).await);
  for project in ["storefront", "payments"] {
    let listed = org
      .send(
        &org.owner,
        Method::GET,
        &format!("projects/{project}/maintenance"),
        None,
      )
      .await;
    let inherited: Vec<&Value> = listed.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|w| w["projectId"].is_null())
      .collect();
    assert!(
      inherited.iter().any(|w| w["id"] == everything["id"]),
      "{project} lists the organization's window inherited"
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_incident_notifies_its_projects_routes_and_the_organizations(pool: PgPool) {
  let org = Org::new(pool).await;
  org.project("Storefront", "storefront").await;
  org.project("Payments", "payments").await;
  let (location, _) = org.app.location(&org.owner, &org.slug).await;
  let checkout = org.check("storefront", "Checkout", &["checkout"], &location).await;
  let refunds = org.check("payments", "Refunds", &["checkout"], &location).await;
  let mut channels = std::collections::BTreeMap::new();
  for name in [
    "storefront",
    "storefront-tag",
    "storefront-other-tag",
    "storefront-other-check",
    "payments",
    "everyone",
    "everyone-tag",
  ] {
    channels.insert(name, org.channel(name).await);
  }
  let route = |rest: &'static str, body: Value| org.created(rest, body);
  route(
    "projects/storefront/alert-routes",
    json!({ "channelId": channels["storefront"] }),
  )
  .await;
  route(
    "projects/storefront/alert-routes",
    json!({ "channelId": channels["storefront-tag"], "tags": ["checkout"] }),
  )
  .await;
  route(
    "projects/storefront/alert-routes",
    json!({ "channelId": channels["storefront-other-tag"], "tags": ["search"] }),
  )
  .await;
  let other = org.check("storefront", "Search", &[], &location).await;
  route(
    "projects/storefront/alert-routes",
    json!({ "channelId": channels["storefront-other-check"], "checkId": other }),
  )
  .await;
  route(
    "projects/payments/alert-routes",
    json!({ "channelId": channels["payments"] }),
  )
  .await;
  route("alert-routes", json!({ "channelId": channels["everyone"] })).await;
  route(
    "alert-routes",
    json!({ "channelId": channels["everyone-tag"], "tags": ["checkout"] }),
  )
  .await;

  let incident = org
    .run(checkout, location.parse().unwrap(), RunStatus::Failed)
    .await
    .opened_incident
    .expect("the failure opens an incident");
  let notified = |incident: Uuid| {
    let db = org.app.state.db.clone();
    async move {
      let mut names: Vec<String> = sqlx::query_scalar(
        "SELECT ch.name FROM notifications n JOIN alert_channels ch ON ch.id = n.channel_id
         WHERE n.incident_id = $1 AND n.event = 'opened'",
      )
      .bind(incident)
      .fetch_all(&db)
      .await
      .unwrap();
      names.sort();
      names
    }
  };
  assert_eq!(
    notified(incident).await,
    vec!["everyone", "everyone-tag", "storefront", "storefront-tag"],
    "its project's routes covering the check and the organization's, never another project's"
  );

  let theirs = org
    .run(refunds, location.parse().unwrap(), RunStatus::Failed)
    .await
    .opened_incident
    .unwrap();
  assert_eq!(notified(theirs).await, vec!["everyone", "everyone-tag", "payments"]);

  let by_hand = org
    .created(
      "projects/storefront/incidents",
      json!({ "title": "Card payments fail" }),
    )
    .await;
  assert_eq!(
    notified(by_hand["id"].as_str().unwrap().parse().unwrap()).await,
    vec!["everyone", "storefront"],
    "an incident no check raised reaches the routes for every check"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_inbox_lists_the_projects_each_person_reaches(pool: PgPool) {
  let org = Org::new(pool).await;
  org.project("Storefront", "storefront").await;
  org.project("Payments", "payments").await;
  for project in ["storefront", "payments", common::PROJECT] {
    org
      .created(
        &format!("projects/{project}/incidents"),
        json!({ "title": format!("{project} is down") }),
      )
      .await;
  }
  let projects_of = |page: &Value| {
    let mut slugs: Vec<String> = page["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|i| i["projectSlug"].as_str().unwrap().to_owned())
      .collect();
    slugs.sort();
    slugs
  };
  let all = org.send(&org.owner, Method::GET, "incidents", None).await;
  assert_eq!(projects_of(&all.body), vec!["payments", "storefront", "web"]);
  let faceted = org
    .send(
      &org.owner,
      Method::GET,
      "incidents?project=storefront&project=payments",
      None,
    )
    .await;
  assert_eq!(faceted.status, StatusCode::OK, "{}", faceted.body);
  assert_eq!(projects_of(&faceted.body), vec!["payments", "storefront"]);

  let (guest, user) = org.person("guest@example.com", "guest").await;
  org.grant("payments", user, "member").await;
  let reached = org.send(&guest, Method::GET, "incidents", None).await;
  assert_eq!(reached.status, StatusCode::OK, "{}", reached.body);
  assert_eq!(
    projects_of(&reached.body),
    vec!["payments"],
    "a guest sees only its projects"
  );
  let elsewhere = org
    .send(&guest, Method::GET, "incidents?project=storefront", None)
    .await;
  assert_eq!(
    elsewhere.status,
    StatusCode::NOT_FOUND,
    "a project it does not reach is not a facet"
  );

  let (member, _) = org.person("member@example.com", "member").await;
  let open = org.send(&member, Method::GET, "incidents", None).await;
  assert_eq!(
    projects_of(&open.body),
    vec!["web"],
    "a member reaches the open project, not the private ones"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_audit_log_names_each_entrys_project_and_filters_by_it(pool: PgPool) {
  let org = Org::new(pool).await;
  let storefront = org.project("Storefront", "storefront").await;
  let payments = org.project("Payments", "payments").await;
  let channel = org.channel("Ops").await;
  org
    .created("projects/storefront/alert-routes", json!({ "channelId": channel }))
    .await;
  org.created("projects/payments/maintenance", now_window("Deploy")).await;
  org.created("alert-routes", json!({ "channelId": channel })).await;

  let entries = |rest: &'static str| {
    let org = &org;
    async move {
      let page = org.send(&org.owner, Method::GET, rest, None).await;
      assert_eq!(page.status, StatusCode::OK, "{}", page.body);
      page.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
          (
            e["action"].as_str().unwrap().to_owned(),
            e["projectSlug"].as_str().map(str::to_owned),
          )
        })
        .collect::<Vec<_>>()
    }
  };
  let all = entries("audit").await;
  assert!(all.contains(&("project.created".to_owned(), Some("storefront".to_owned()))));
  assert!(all.contains(&("alert_route.created".to_owned(), Some("storefront".to_owned()))));
  assert!(
    all.contains(&("alert_route.created".to_owned(), None)),
    "the organization's has none"
  );
  let faceted = entries("audit?project=storefront&project=payments").await;
  assert!(faceted.iter().all(|(_, project)| project.is_some()), "{faceted:?}");
  assert!(faceted.contains(&("maintenance.created".to_owned(), Some("payments".to_owned()))));
  let ours = entries("projects/storefront/audit").await;
  assert!(ours.contains(&("alert_route.created".to_owned(), Some("storefront".to_owned()))));
  assert!(
    ours.iter().all(|(_, project)| project.as_deref() == Some("storefront")),
    "{ours:?}"
  );
  let stored: Vec<Option<Uuid>> =
    sqlx::query_scalar("SELECT project_id FROM audit_log WHERE action = 'project.created'")
      .fetch_all(&org.app.state.db)
      .await
      .unwrap();
  assert!(stored.contains(&Some(storefront)) && stored.contains(&Some(payments)));
}

fn deploy_file(routes: &Value, windows: &Value) -> Value {
  json!({ "checks": [
            { "key": "backups", "name": "Backups", "kind": "heartbeat", "intervalSeconds": 60,
              "config": { "periodSeconds": 3600 }, "tags": ["checkout"] } ],
          "alerts": { "routes": routes },
          "maintenance": windows })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deploying_routes_and_windows_is_idempotent_and_prunes(pool: PgPool) {
  let org = Org::new(pool).await;
  org.channel("#storefront").await;
  org
    .created(
      "escalation-policies",
      json!({ "name": "Primary on call", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": org.channel("Pager").await }] }] }),
    )
    .await;
  let web_made = org
    .created(
      &format!("projects/{}/alert-routes", common::PROJECT),
      json!({ "channelId": org.channel("Web team").await }),
    )
    .await;
  let routes = json!([
    { "key": "team", "channel": "#storefront" },
    { "key": "on-call", "policy": "Primary on call", "tags": ["Checkout"] },
  ]);
  let windows = json!([
    { "key": "weekly-deploy", "name": "Weekly deploy", "startsAt": "2030-01-07T22:00:00Z",
      "endsAt": "2030-01-07T22:30:00Z", "recurrence": "weekly", "timezone": "Europe/Berlin" },
  ]);
  let deploy = |body: Value| org.send(&org.owner, Method::POST, "projects/web/deploy", Some(body));
  let first = deploy(deploy_file(&routes, &windows)).await;
  assert_eq!(first.status, StatusCode::OK, "{}", first.body);
  assert_eq!(first.body["routes"]["created"], json!(["team", "on-call"]));
  assert_eq!(first.body["maintenance"]["created"], json!(["weekly-deploy"]));

  let listed = org
    .send(&org.owner, Method::GET, "projects/web/alert-routes", None)
    .await;
  let keyed: Vec<&Value> = listed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|r| !r["key"].is_null())
    .collect();
  assert_eq!(keyed.len(), 2, "a route a deploy made carries its key");
  let changes = || async {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_log WHERE action <> 'checks.deployed'")
      .fetch_one(&org.app.state.db)
      .await
      .unwrap()
  };
  let before = changes().await;

  let second = deploy(deploy_file(&routes, &windows)).await;
  assert_eq!(second.status, StatusCode::OK, "{}", second.body);
  assert_eq!(second.body["routes"]["unchanged"], json!(["team", "on-call"]));
  assert_eq!(second.body["routes"]["created"], json!([]));
  assert_eq!(second.body["routes"]["updated"], json!([]));
  assert_eq!(second.body["maintenance"]["unchanged"], json!(["weekly-deploy"]));
  assert_eq!(second.body["unchanged"], json!(["backups"]));
  assert_eq!(
    changes().await,
    before,
    "a deploy that changes nothing records only that it ran"
  );

  let third = deploy(deploy_file(
    &json!([{ "key": "team", "channel": "#storefront" }]),
    &json!([]),
  ))
  .await;
  assert_eq!(third.status, StatusCode::OK, "{}", third.body);
  assert_eq!(third.body["routes"]["deleted"], json!(["on-call"]));
  assert_eq!(third.body["maintenance"]["deleted"], json!(["weekly-deploy"]));
  let left = org
    .send(&org.owner, Method::GET, "projects/web/alert-routes", None)
    .await;
  let left_ids = ids(&left.body);
  assert!(
    left_ids.contains(&web_made["id"].as_str().unwrap().to_owned()),
    "a route made in the web app is not the deploy's to remove"
  );
  assert_eq!(
    left_ids.len(),
    3,
    "the web app's route, the inherited one and the fallback"
  );

  let unknown = deploy(deploy_file(&json!([{ "key": "x", "channel": "#nowhere" }]), &json!([]))).await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.body);
  assert!(unknown.body["error"]["message"].as_str().unwrap().contains("#nowhere"));

  // Export hands the web's route to the file, and deploying what it wrote
  // changes nothing.
  let exported = org
    .send(&org.owner, Method::POST, "projects/web/export", Some(json!({})))
    .await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  let exported_routes = exported.body["alerts"]["routes"].as_array().unwrap();
  assert_eq!(exported_routes.len(), 2, "{}", exported.body);
  assert!(
    exported_routes
      .iter()
      .any(|r| r["key"] == "web-team" && r["channel"] == "Web team")
  );
  let mut again = exported.body.clone();
  again.as_object_mut().unwrap().remove("project");
  let round = deploy(again).await;
  assert_eq!(round.status, StatusCode::OK, "{}", round.body);
  assert_eq!(round.body["routes"]["created"], json!([]));
  assert_eq!(round.body["routes"]["updated"], json!([]));
  assert_eq!(round.body["routes"]["deleted"], json!([]));
  assert_eq!(round.body["updated"], json!([]));

  // A member deploys checks but not routes.
  let (member, user) = org.person("member@example.com", "member").await;
  org.grant(common::PROJECT, user, "member").await;
  let refused = org
    .send(
      &member,
      Method::POST,
      "projects/web/deploy",
      Some(deploy_file(&json!([]), &json!([]))),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_status_page_keeps_a_deleted_projects_components_through_a_save(pool: PgPool) {
  let org = Org::new(pool).await;
  org.project("Storefront", "storefront").await;
  let (location, _) = org.app.location(&org.owner, &org.slug).await;
  let home = org.check(common::PROJECT, "Home", &[], &location).await;
  let checkout = org.check("storefront", "Checkout", &[], &location).await;
  let api = org.check(common::PROJECT, "API", &[], &location).await;
  let page = org.created("status-pages", json!({ "title": "Acme status" })).await;
  let id = page["id"].as_str().unwrap();
  let components = format!("status-pages/{id}/components");
  let mut component_ids = Vec::new();
  for (name, group, check) in [("Home", "", &home), ("Checkout", "Shop", &checkout), ("API", "", &api)] {
    let added = org
      .send(
        &org.owner,
        Method::POST,
        &components,
        Some(json!({ "name": name, "groupName": group, "checkIds": [check] })),
      )
      .await;
    assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
    component_ids.push(
      added.body["items"].as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned(),
    );
  }
  let [home_id, _, api_id] = [&component_ids[0], &component_ids[1], &component_ids[2]];

  let deleted = org.send(&org.owner, Method::DELETE, "projects/storefront", None).await;
  assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
  let shown = org.send(&org.owner, Method::GET, &components, None).await;
  let names = |list: &Value| -> Vec<String> {
    list["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|c| c["name"].as_str().unwrap().to_owned())
      .collect()
  };
  assert_eq!(
    names(&shown.body),
    vec!["Home", "API"],
    "a deleted project's components are hidden"
  );
  let renamed = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{components}/{api_id}"),
      Some(json!({ "name": "Public API", "checkIds": [api] })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  let saved = org
    .send(
      &org.owner,
      Method::PUT,
      &format!("{components}/order"),
      Some(json!([api_id, home_id])),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);

  let project: Uuid = sqlx::query_scalar("SELECT id FROM projects WHERE slug = 'storefront'")
    .fetch_one(&org.app.state.db)
    .await
    .unwrap();
  let restored = org
    .send(
      &org.owner,
      Method::POST,
      &format!("deleted-projects/{project}/restore"),
      Some(json!({})),
    )
    .await;
  assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
  let back = org.send(&org.owner, Method::GET, &components, None).await;
  assert_eq!(
    names(&back.body),
    vec!["Public API", "Home", "Checkout"],
    "the hidden component kept its place after the one it followed"
  );
  assert_eq!(back.body["items"][2]["groupName"], "Shop");
}
