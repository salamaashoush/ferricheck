#![cfg(test)]
//! Identity and access: the rule that decides a principal's role in each
//! project (organization role, default access, memberships held directly,
//! through a group or by a key), `can` against every project route, scoped
//! API keys, two-factor sign-in, single sign-on against a stand-in identity
//! provider, and SCIM provisioning. Every check here has its refusal tested beside
//! what it allows.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use common::{ORIGIN, TestApp};
use ferricheck_core::Role;
use ferricheck_server::access;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// A request with every cookie given, answering status, headers and JSON.
async fn send(
  app: &TestApp,
  method: Method,
  path: &str,
  cookies: &[&str],
  bearer: Option<&str>,
  body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
  let mut builder = Request::builder()
    .method(method)
    .uri(path)
    .header(header::ORIGIN, ORIGIN);
  let cookies: Vec<&str> = cookies.iter().copied().filter(|c| !c.is_empty()).collect();
  if !cookies.is_empty() {
    builder = builder.header(header::COOKIE, cookies.join("; "));
  }
  if let Some(token) = bearer {
    builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
  }
  let request = match body {
    Some(body) => builder
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(body.to_string())),
    None => builder.body(Body::empty()),
  }
  .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let (status, headers) = (response.status(), response.headers().clone());
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `name=value` of a cookie the response set, if it set it to something.
fn cookie_of(headers: &HeaderMap, name: &str) -> Option<String> {
  headers
    .get_all(header::SET_COOKIE)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .map(|value| value.split(';').next().unwrap_or_default().to_owned())
    .find(|pair| pair.starts_with(&format!("{name}=")) && pair.len() > name.len() + 1)
}

fn location(headers: &HeaderMap) -> String {
  headers
    .get(header::LOCATION)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .to_owned()
}

/// Signs someone up with their own organization, then adds them to `org`
/// in `role`. Returns their session cookie and user id.
async fn join(app: &TestApp, org: &str, email: &str, role: &str) -> (String, Uuid) {
  let (cookie, _) = app.signup(email, &format!("{email} own")).await;
  let user: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  sqlx::query("INSERT INTO memberships (org_id, user_id, role) SELECT id, $2, $3 FROM organizations WHERE slug = $1")
    .bind(org)
    .bind(user)
    .bind(role)
    .execute(&app.state.db)
    .await
    .unwrap();
  (cookie, user)
}

async fn org_id(app: &TestApp, org: &str) -> Uuid {
  sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(org)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

async fn heartbeat(app: &TestApp, cookie: &str, org: &str, project: &str, name: &str) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/{project}/checks"),
      cookie,
      json!({ "name": name, "kind": "heartbeat", "config": { "periodSeconds": 3600 },
              "intervalSeconds": 300, "tags": ["smoke"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

/// A failed run of the check, with an open incident on it.
async fn failure(app: &TestApp, org: Uuid, check: &str) -> (Uuid, Uuid) {
  let check: Uuid = check.parse().unwrap();
  let run: Uuid = sqlx::query_scalar(
    "INSERT INTO runs (org_id, check_id, location_id, trigger, status, started_at, duration_ms)
     VALUES ($1, $2, '00000000-0000-0000-0000-000000000001', 'schedule', 'failed', now(), 10) RETURNING id",
  )
  .bind(org)
  .bind(check)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let incident: Uuid = sqlx::query_scalar(
    "INSERT INTO incidents (org_id, project_id, check_id, status, title, first_run_id, last_run_id)
     SELECT $1, c.project_id, $2, 'open', 'Down', $3, $3 FROM checks c WHERE c.id = $2 RETURNING id",
  )
  .bind(org)
  .bind(check)
  .bind(run)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  (run, incident)
}

fn ids(value: &Value) -> Vec<String> {
  let items = value["items"]
    .as_array()
    .or_else(|| value.as_array())
    .cloned()
    .unwrap_or_default();
  items
    .iter()
    .filter_map(|item| {
      item["id"]
        .as_str()
        .or_else(|| item["checkId"].as_str())
        .map(str::to_owned)
    })
    .collect()
}

/// A project with this default access, made by `cookie`.
async fn new_project(app: &TestApp, cookie: &str, org: &str, name: &str, default: &str) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      cookie,
      json!({ "name": name, "defaultAccess": default }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

/// Gives a person, group or key (named in `principal`) `role` in `project`.
async fn grant(app: &TestApp, cookie: &str, org: &str, project: &str, principal: Value, role: &str) {
  let mut body = principal;
  body["role"] = json!(role);
  let granted = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/projects/{project}/members"),
      Some(cookie),
      Some(body),
    )
    .await;
  assert_eq!(granted.status, StatusCode::NO_CONTENT, "{}", granted.body);
}

/// Each project the caller reaches, by id, with its role there.
async fn reached(app: &TestApp, cookie: &str, org: &str) -> BTreeMap<String, String> {
  let projects = app.get(&format!("/api/v1/orgs/{org}/projects"), cookie).await;
  assert_eq!(projects.status, StatusCode::OK, "{}", projects.body);
  projects.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|p| {
      (
        p["id"].as_str().unwrap().to_owned(),
        p["role"].as_str().unwrap().to_owned(),
      )
    })
    .collect()
}

const MEMBER_ACTIONS: [&str; 7] = [
  "checks.edit",
  "checks.run",
  "incidents.respond",
  "suites.run",
  "sessions.run",
  "visual.review",
  "share_links.manage",
];
const ADMIN_ACTIONS: [&str; 8] = [
  "values.edit",
  "tunnels.edit",
  "alerts.edit",
  "project.edit",
  "project.archive",
  "access.edit",
  "project.delete",
  "audit.read",
];

fn can_of(role: &str) -> Vec<&'static str> {
  match role {
    "admin" => MEMBER_ACTIONS.iter().chain(&ADMIN_ACTIONS).copied().collect(),
    "member" => MEMBER_ACTIONS.to_vec(),
    _ => Vec::new(),
  }
}

/// An organization's owners and admins are admins of every project, a
/// private one included, whatever memberships say.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn owners_and_admins_are_admins_of_every_project(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let private = new_project(&app, &owner, &org, "Vault", "none").await;
  let (admin, admin_id) = join(&app, &org, "ada@example.com", "admin").await;
  let (member, _) = join(&app, &org, "ben@example.com", "member").await;
  grant(&app, &owner, &org, &private, json!({ "userId": admin_id }), "viewer").await;
  for cookie in [&owner, &admin] {
    let roles = reached(&app, cookie, &org).await;
    assert_eq!(roles.len(), 2, "{roles:?}");
    assert!(roles.values().all(|role| role == "admin"), "{roles:?}");
    let project = app.get(&format!("/api/v1/orgs/{org}/projects/{private}"), cookie).await;
    assert_eq!(project.body["can"], json!(can_of("admin")), "{}", project.body);
    let renamed = app
      .request(
        Method::PATCH,
        &format!("/api/v1/orgs/{org}/projects/{private}"),
        Some(cookie),
        Some(json!({ "name": "Vault" })),
      )
      .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  }
  let access = app
    .get(&format!("/api/v1/orgs/{org}/projects/{private}/members"), &owner)
    .await;
  let ada = access.body["people"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["userId"] == json!(admin_id))
    .unwrap()
    .clone();
  assert_eq!(ada["role"], "admin");
  assert_eq!(ada["source"], json!({ "kind": "organization", "role": "admin" }));
  assert_eq!(ada["membership"]["role"], "viewer", "the membership stays, outranked");
  assert!(!reached(&app, &member, &org).await.contains_key(&private));
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/{private}"), &member)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
}

/// Default access reaches everyone in the organization, capped by their
/// role: a member gets it all, a viewer views, a guest gets nothing.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn default_access_is_capped_by_the_organization_role(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let mut projects = BTreeMap::new();
  for default in ["none", "viewer", "member", "admin"] {
    projects.insert(
      default,
      new_project(&app, &owner, &org, &format!("By {default}"), default).await,
    );
  }
  let expected: [(&str, [Option<&str>; 4]); 3] = [
    ("member", [None, Some("viewer"), Some("member"), Some("admin")]),
    ("viewer", [None, Some("viewer"), Some("viewer"), Some("viewer")]),
    ("guest", [None, None, None, None]),
  ];
  for (role, wanted) in expected {
    let (cookie, _) = join(&app, &org, &format!("{role}@example.com"), role).await;
    let roles = reached(&app, &cookie, &org).await;
    for (default, want) in ["none", "viewer", "member", "admin"].iter().zip(wanted) {
      assert_eq!(
        roles.get(&projects[default]).map(String::as_str),
        want,
        "a {role} in a project whose default is {default}"
      );
      let project = app
        .get(&format!("/api/v1/orgs/{org}/projects/{}", projects[default]), &cookie)
        .await;
      match want {
        Some(held) => assert_eq!(project.body["can"], json!(can_of(held)), "{role} in {default}"),
        None => assert_eq!(project.status, StatusCode::NOT_FOUND, "{role} in {default}"),
      }
    }
    // The handlers agree: a viewer cannot rename what default admin gives a
    // member, and a member can.
    let renamed = app
      .request(
        Method::PATCH,
        &format!("/api/v1/orgs/{org}/projects/{}", projects["admin"]),
        Some(&cookie),
        Some(json!({ "name": "By admin" })),
      )
      .await;
    let status = match role {
      "member" => StatusCode::OK,
      "viewer" => StatusCode::FORBIDDEN,
      _ => StatusCode::NOT_FOUND,
    };
    assert_eq!(renamed.status, status, "{role}: {}", renamed.body);
  }
  // Changing the default changes who reaches the project at once.
  let (viewer, _) = join(&app, &org, "vic@example.com", "viewer").await;
  assert!(!reached(&app, &viewer, &org).await.contains_key(&projects["none"]));
  let opened = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/{}", projects["none"]),
      Some(&owner),
      Some(json!({ "defaultAccess": "member" })),
    )
    .await;
  assert_eq!(opened.body["defaultAccess"], "member", "{}", opened.body);
  assert_eq!(
    reached(&app, &viewer, &org)
      .await
      .get(&projects["none"])
      .map(String::as_str),
    Some("viewer")
  );
}

/// The access a guest has, and has not, across every endpoint that lists
/// or touches checks, runs, incidents, jobs, agent runs, secrets, reports and
/// status pages: only what its memberships give.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn guests_reach_only_their_memberships(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let alpha = app.project(&owner, &org).await;
  let beta = new_project(&app, &owner, &org, "Beta", "member").await;
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha backups").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta backups").await;
  let (my_run, my_incident) = failure(&app, acme, &mine).await;
  let (their_run, their_incident) = failure(&app, acme, &theirs).await;
  let their_draft: Uuid = sqlx::query_scalar(
    "INSERT INTO agent_runs (org_id, project_id, kind, goal, url, model, max_turns, max_seconds, max_micros)
     VALUES ($1, $2, 'author', 'log in', 'https://example.com', 'test', 1, 60, 10000) RETURNING id",
  )
  .bind(acme)
  .bind(beta.parse::<Uuid>().unwrap())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let their_job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger)
     VALUES ($1, $2::uuid, '00000000-0000-0000-0000-000000000001', 'trial', 'manual') RETURNING id",
  )
  .bind(acme)
  .bind(&beta)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  for (project, name) in [(&alpha, "ALPHA_TOKEN"), (&beta, "BETA_TOKEN")] {
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/{project}/variables"),
        &owner,
        json!({ "kind": "secret", "name": name, "value": "hunter2" }),
      )
      .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{}", secret.body);
  }
  let mut pages = Vec::new();
  for (check, slug) in [(&mine, "alpha-status"), (&theirs, "beta-status")] {
    let page = app
      .post(
        &format!("/api/v1/orgs/{org}/status-pages"),
        &owner,
        json!({ "title": slug, "slug": slug }),
      )
      .await;
    let page_id = page.body["page"]["id"]
      .as_str()
      .or_else(|| page.body["id"].as_str())
      .unwrap()
      .to_owned();
    let set = app
      .post(
        &format!("/api/v1/orgs/{org}/status-pages/{page_id}/components"),
        &owner,
        json!({ "name": "Backups", "checkIds": [check] }),
      )
      .await;
    assert_eq!(set.status, StatusCode::CREATED, "{}", set.body);
    pages.push(page_id);
  }

  let (pat, pat_id) = join(&app, &org, "pat@example.com", "guest").await;
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/{alpha}/checks"), &pat)
      .await
      .status,
    StatusCode::NOT_FOUND,
    "a guest reaches no project before a membership"
  );
  grant(&app, &owner, &org, &alpha, json!({ "userId": pat_id }), "member").await;
  let base = format!("/api/v1/orgs/{org}");
  let (mine_at, theirs_at) = (format!("{base}/projects/{alpha}"), format!("{base}/projects/{beta}"));

  // Lists hold only the guest's project.
  let projects = app.get(&format!("{base}/projects"), &pat).await;
  assert_eq!(ids(&projects.body), vec![alpha.clone()]);
  assert_eq!(projects.body["items"][0]["role"], "member");
  assert_eq!(
    ids(&app.get(&format!("{mine_at}/checks"), &pat).await.body),
    vec![mine.clone()]
  );
  assert_eq!(
    ids(&app.get(&format!("{mine_at}/runs"), &pat).await.body),
    vec![my_run.to_string()]
  );
  assert_eq!(
    ids(&app.get(&format!("{mine_at}/incidents"), &pat).await.body),
    vec![my_incident.to_string()]
  );
  assert_eq!(
    ids(&app.get(&format!("{base}/incidents"), &pat).await.body),
    vec![my_incident.to_string()],
    "the inbox holds the projects the guest reaches"
  );
  assert_eq!(
    app.get(&format!("{base}/incidents?project={beta}"), &pat).await.status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    app.get(&format!("{mine_at}/agent-runs"), &pat).await.body["items"],
    json!([])
  );
  let secrets: Vec<String> = app.get(&format!("{mine_at}/variables"), &pat).await.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|s| s["kind"] == "secret" && s["level"] != "organization")
    .map(|s| s["name"].as_str().unwrap().to_owned())
    .collect();
  assert_eq!(secrets, vec!["ALPHA_TOKEN"]);
  let overview = app.get(&format!("{base}/overview"), &pat).await;
  assert_eq!(overview.body["checks"]["total"], 1, "{}", overview.body);
  assert_eq!(overview.body["openIncidents"], 1);
  assert_eq!(overview.body["recentIncidents"].as_array().unwrap().len(), 1);
  assert_eq!(
    app.get(&format!("{base}/overview?project={beta}"), &pat).await.status,
    StatusCode::NOT_FOUND
  );
  let sla = app.get(&format!("{base}/reports/sla"), &pat).await;
  assert!(!sla.body.to_string().contains(&theirs), "{}", sla.body);
  let status_pages = app.get(&format!("{base}/status-pages"), &pat).await;
  assert_eq!(ids(&status_pages.body), vec![pages[0].clone()]);
  let notices = app.get(&format!("{base}/deliveries"), &pat).await;
  assert_eq!(notices.status, StatusCode::OK);
  let members = app.get(&format!("{base}/members"), &pat).await;
  assert_eq!(members.status, StatusCode::OK);
  assert!(
    !members.body.to_string().contains(&beta),
    "memberships in projects the guest does not reach stay unknown: {}",
    members.body
  );

  // Anything in the other project is not found, through its own path or
  // through the guest's project.
  for at in [&theirs_at, &mine_at] {
    for path in [
      format!("{at}/checks/{theirs}"),
      format!("{at}/checks/{theirs}/runs"),
      format!("{at}/checks/{theirs}/stats"),
      format!("{at}/checks/{theirs}/versions"),
      format!("{at}/checks/{theirs}/vitals"),
      format!("{at}/runs/{their_run}"),
      format!("{at}/runs/{their_run}/network"),
      format!("{at}/runs/{their_run}/context"),
      format!("{at}/runs/{their_run}/artifacts/trace.zip"),
      format!("{at}/incidents/{their_incident}"),
      format!("{at}/agent-runs/{their_draft}"),
      format!("{at}/jobs/{their_job}"),
    ] {
      let response = app.get(&path, &pat).await;
      assert_eq!(response.status, StatusCode::NOT_FOUND, "GET {path}: {}", response.body);
    }
  }
  for path in [
    theirs_at.clone(),
    format!("{theirs_at}/members"),
    format!("{theirs_at}/checks"),
    format!("{theirs_at}/runs"),
    format!("{theirs_at}/incidents"),
    format!("{theirs_at}/variables"),
    format!("{base}/status-pages/{}", pages[1]),
    format!("{base}/status-pages/{}/reports", pages[1]),
  ] {
    let response = app.get(&path, &pat).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND, "GET {path}: {}", response.body);
  }
  // The same details in the guest's own project answer.
  for path in [
    mine_at.clone(),
    format!("{mine_at}/checks/{mine}"),
    format!("{mine_at}/runs/{my_run}"),
    format!("{mine_at}/incidents/{my_incident}"),
    format!("{base}/status-pages/{}", pages[0]),
  ] {
    assert_eq!(app.get(&path, &pat).await.status, StatusCode::OK, "GET {path}");
  }

  // Changes to the other project are refused as if it were not there.
  let (location, _) = app.location(&owner, &org).await;
  let input =
    json!({ "name": "Sneaky", "kind": "heartbeat", "config": { "periodSeconds": 60 }, "intervalSeconds": 60 });
  for (method, path, body) in [
    (Method::POST, format!("{theirs_at}/checks"), Some(input.clone())),
    (Method::PUT, format!("{mine_at}/checks/{theirs}"), Some(input.clone())),
    (
      Method::PATCH,
      format!("{theirs_at}/checks/{theirs}"),
      Some(json!({ "name": "Renamed" })),
    ),
    (
      Method::PATCH,
      format!("{mine_at}/checks/{theirs}"),
      Some(json!({ "name": "Renamed" })),
    ),
    (Method::DELETE, format!("{mine_at}/checks/{theirs}"), None),
    (Method::POST, format!("{mine_at}/checks/{theirs}/run"), Some(json!({}))),
    (
      Method::POST,
      format!("{mine_at}/checks/{theirs}/mute"),
      Some(json!({ "until": null })),
    ),
    (Method::POST, format!("{mine_at}/checks/{theirs}/duplicate"), None),
    (
      Method::POST,
      format!("{theirs_at}/checks/test"),
      Some(json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": location })),
    ),
    (Method::POST, format!("{mine_at}/runs/{their_run}/diagnose"), None),
    (
      Method::POST,
      format!("{mine_at}/incidents/{their_incident}/acknowledge"),
      None,
    ),
    (
      Method::POST,
      format!("{mine_at}/incidents/{their_incident}/resolve"),
      Some(json!({})),
    ),
    (
      Method::POST,
      format!("{mine_at}/incidents/{their_incident}/comments"),
      Some(json!({ "body": "hi" })),
    ),
    (Method::PATCH, theirs_at.clone(), Some(json!({ "name": "Mine" }))),
    (
      Method::PUT,
      format!("{theirs_at}/members"),
      Some(json!({ "userId": pat_id, "role": "admin" })),
    ),
    (Method::POST, format!("{mine_at}/jobs/{their_job}/cancel"), None),
    (Method::POST, format!("{mine_at}/agent-runs/{their_draft}/cancel"), None),
    (
      Method::POST,
      format!("{theirs_at}/deploy"),
      Some(json!({ "checks": [] })),
    ),
    (Method::POST, format!("{theirs_at}/export"), Some(json!({}))),
    (
      Method::POST,
      format!("{theirs_at}/batches"),
      Some(json!({ "checks": [theirs] })),
    ),
    (
      Method::POST,
      format!("{theirs_at}/variables"),
      Some(json!({ "kind": "secret", "name": "MINE", "value": "x" })),
    ),
  ] {
    let response = app.request(method.clone(), &path, Some(&pat), body).await;
    assert_eq!(
      response.status,
      StatusCode::NOT_FOUND,
      "{method} {path}: {}",
      response.body
    );
  }
  let bulk = app
    .post(
      &format!("{mine_at}/checks/bulk"),
      &pat,
      json!({ "ids": [mine, theirs], "action": "pause" }),
    )
    .await;
  assert_eq!(bulk.status, StatusCode::NOT_FOUND, "{}", bulk.body);
  let mine_still_enabled = app.get(&format!("{mine_at}/checks/{mine}"), &owner).await;
  assert_eq!(mine_still_enabled.body["enabled"], true, "all or nothing");
  for (path, body) in [
    (format!("{mine_at}/batches"), json!({ "checks": [theirs] })),
    (
      format!("{mine_at}/incidents"),
      json!({ "title": "Their outage", "checkId": theirs }),
    ),
  ] {
    let response = app.post(&path, &pat, body).await;
    assert_eq!(
      response.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "POST {path}: {}",
      response.body
    );
  }
  // A batch by tag runs only the guest's own checks.
  let batch = app
    .post(&format!("{mine_at}/batches"), &pat, json!({ "tags": ["smoke"] }))
    .await;
  assert_eq!(
    batch.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "heartbeats only: nothing to run"
  );
  // What belongs to the organization and no project, a guest changes none of.
  for (path, body) in [
    (
      format!("{base}/maintenance"),
      json!({ "name": "w", "startsAt": "2030-01-01T00:00:00Z", "endsAt": "2030-01-01T01:00:00Z" }),
    ),
    (
      format!("{base}/escalation-policies"),
      json!({ "name": "p", "steps": [] }),
    ),
    (format!("{base}/projects"), json!({ "name": "Gamma" })),
  ] {
    let response = app.post(&path, &pat, body).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "POST {path}: {}", response.body);
  }
  let org_view = app.get(&base, &pat).await;
  assert_eq!(org_view.body["role"], "guest");
  assert_eq!(org_view.body["can"], json!([]));

  // Within their project they work as a member.
  let renamed = app
    .request(
      Method::PATCH,
      &format!("{mine_at}/checks/{mine}"),
      Some(&pat),
      Some(json!({ "name": "Alpha nightly" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  let acked = app
    .request(
      Method::POST,
      &format!("{mine_at}/incidents/{my_incident}/acknowledge"),
      Some(&pat),
      None,
    )
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);

  // As a viewer in the project they can look and not touch.
  grant(&app, &owner, &org, &alpha, json!({ "userId": pat_id }), "viewer").await;
  assert_eq!(
    app.get(&format!("{mine_at}/checks/{mine}"), &pat).await.status,
    StatusCode::OK
  );
  let refused = app
    .request(
      Method::PATCH,
      &format!("{mine_at}/checks/{mine}"),
      Some(&pat),
      Some(json!({ "name": "Nope" })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN);

  // Losing their last membership leaves them with nothing, not everything.
  sqlx::query("DELETE FROM project_members WHERE user_id = $1")
    .bind(pat_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(
    app.get(&format!("{mine_at}/checks"), &pat).await.status,
    StatusCode::NOT_FOUND
  );

  // Made a member of the organization, they get what default access gives.
  let promoted = app
    .request(
      Method::PATCH,
      &format!("{base}/members/{pat_id}"),
      Some(&owner),
      Some(json!({ "role": "member" })),
    )
    .await;
  assert_eq!(promoted.status, StatusCode::NO_CONTENT, "{}", promoted.body);
  for at in [&mine_at, &theirs_at] {
    assert_eq!(
      app.get(&format!("{at}/checks"), &pat).await.body["items"]
        .as_array()
        .unwrap()
        .len(),
      1
    );
  }
  // Only a project's admins say who reaches it.
  let by_member = app
    .request(
      Method::PUT,
      &format!("{base}/projects/{alpha}/members"),
      Some(&pat),
      Some(json!({ "userId": pat_id, "role": "admin" })),
    )
    .await;
  assert_eq!(by_member.status, StatusCode::FORBIDDEN, "{}", by_member.body);
}

/// Memberships held through an identity-provider group, and API keys as
/// principals, made at organization level or from a project.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn groups_and_keys_hold_memberships(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let alpha = new_project(&app, &owner, &org, "Alpha", "none").await;
  let beta = new_project(&app, &owner, &org, "Beta", "none").await;
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha backups").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta backups").await;

  // A group's membership reaches whoever the provider last said is in it,
  // by the groups claim or by SCIM.
  let (dana, dana_id) = join(&app, &org, "dana@example.com", "guest").await;
  let (eli, eli_id) = join(&app, &org, "eli@example.com", "guest").await;
  sqlx::query(
    "INSERT INTO sso_identities (org_id, subject, user_id, email, groups) VALUES ($1, 'idp-dana', $2, 'dana@example.com', '{storefront-devs}')",
  )
  .bind(acme)
  .bind(dana_id)
  .execute(&app.state.db)
  .await
  .unwrap();
  let qa: Uuid = sqlx::query_scalar("INSERT INTO scim_groups (org_id, display_name) VALUES ($1, 'qa') RETURNING id")
    .bind(acme)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  sqlx::query("INSERT INTO scim_group_members (group_id, user_id) VALUES ($1, $2)")
    .bind(qa)
    .bind(eli_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert!(reached(&app, &dana, &org).await.is_empty());
  grant(
    &app,
    &owner,
    &org,
    &alpha,
    json!({ "groupName": "storefront-devs" }),
    "member",
  )
  .await;
  grant(&app, &owner, &org, &alpha, json!({ "groupName": "qa" }), "viewer").await;
  assert_eq!(
    reached(&app, &dana, &org).await,
    BTreeMap::from([(alpha.clone(), "member".to_owned())])
  );
  assert_eq!(
    reached(&app, &eli, &org).await,
    BTreeMap::from([(alpha.clone(), "viewer".to_owned())])
  );
  let edit = |cookie: &str, project: &str, check: &str| {
    let (app, path, cookie) = (
      &app,
      format!("{base}/projects/{project}/checks/{check}"),
      cookie.to_owned(),
    );
    async move {
      app
        .request(Method::PATCH, &path, Some(&cookie), Some(json!({ "name": "Renamed" })))
        .await
    }
  };
  assert_eq!(edit(&dana, &alpha, &mine).await.status, StatusCode::OK);
  assert_eq!(edit(&eli, &alpha, &mine).await.status, StatusCode::FORBIDDEN);
  assert_eq!(edit(&dana, &beta, &theirs).await.status, StatusCode::NOT_FOUND);
  let access = app.get(&format!("{base}/projects/{alpha}/members"), &owner).await;
  let groups: Vec<(String, String, u64)> = access.body["groups"]
    .as_array()
    .unwrap()
    .iter()
    .map(|g| {
      (
        g["name"].as_str().unwrap().to_owned(),
        g["membership"]["role"].as_str().unwrap().to_owned(),
        g["people"].as_u64().unwrap(),
      )
    })
    .collect();
  assert_eq!(
    groups,
    vec![
      ("qa".to_owned(), "viewer".to_owned(), 1),
      ("storefront-devs".to_owned(), "member".to_owned(), 1)
    ]
  );
  let dana_here = access.body["people"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["userId"] == json!(dana_id))
    .unwrap()
    .clone();
  assert_eq!(
    dana_here["source"],
    json!({ "kind": "group", "name": "storefront-devs" })
  );
  assert_eq!(dana_here["membership"], Value::Null);
  // Leaving the group takes the access with it, on the next request.
  sqlx::query("DELETE FROM scim_group_members WHERE user_id = $1")
    .bind(eli_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert!(reached(&app, &eli, &org).await.is_empty());

  // A guest key made at organization level holds what its memberships give.
  let made = app
    .post(
      &format!("{base}/api-keys"),
      &owner,
      json!({ "name": "ci-alpha", "role": "guest", "projects": [{ "projectId": alpha, "role": "member" }] }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  assert_eq!(made.body["key"]["role"], "guest");
  assert_eq!(
    made.body["key"]["projects"],
    json!([{ "projectId": alpha, "role": "member" }])
  );
  let ci = made.body["token"].as_str().unwrap().to_owned();
  assert_eq!(
    ids(&app.get(&format!("{base}/projects/{alpha}/checks"), &ci).await.body),
    vec![mine.clone()]
  );
  assert_eq!(edit(&ci, &alpha, &mine).await.status, StatusCode::OK);
  assert_eq!(edit(&ci, &beta, &theirs).await.status, StatusCode::NOT_FOUND);
  let who = app.get("/api/v1/whoami", &ci).await;
  assert_eq!(
    who.body["organizations"][0]["projects"],
    json!([{ "projectId": alpha, "role": "member" }])
  );
  assert!(
    who.body["organizations"][0]["scopes"]
      .as_array()
      .unwrap()
      .contains(&json!("checks:write")),
    "a member's scopes, from its membership: {}",
    who.body
  );

  // A key made from a project is a guest holding that project alone, and
  // only the project's admins make one.
  let (pat, pat_id) = join(&app, &org, "pat@example.com", "guest").await;
  grant(&app, &owner, &org, &beta, json!({ "userId": pat_id }), "member").await;
  let refused = app
    .post(
      &format!("{base}/projects/{beta}/api-keys"),
      &pat,
      json!({ "name": "beta-reader", "role": "viewer" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  grant(&app, &owner, &org, &beta, json!({ "userId": pat_id }), "admin").await;
  let made = app
    .post(
      &format!("{base}/projects/{beta}/api-keys"),
      &pat,
      json!({ "name": "beta-reader", "role": "viewer" }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  assert_eq!(made.body["key"]["role"], "guest");
  let reader = made.body["token"].as_str().unwrap().to_owned();
  let key_id = made.body["key"]["id"].as_str().unwrap().to_owned();
  assert_eq!(
    ids(&app.get(&format!("{base}/projects/{beta}/checks"), &reader).await.body),
    vec![theirs.clone()]
  );
  assert_eq!(edit(&reader, &beta, &theirs).await.status, StatusCode::FORBIDDEN);
  let keys = app.get(&format!("{base}/projects/{beta}/members"), &pat).await;
  let listed = keys.body["keys"]
    .as_array()
    .unwrap()
    .iter()
    .find(|k| k["keyId"] == json!(key_id))
    .unwrap()
    .clone();
  assert_eq!(listed["role"], "viewer");
  assert_eq!(listed["source"], json!({ "kind": "membership" }));
  // A project admin can raise an existing key's role there.
  grant(&app, &pat, &org, &beta, json!({ "keyId": key_id }), "member").await;
  assert_eq!(edit(&reader, &beta, &theirs).await.status, StatusCode::OK);
  // Revoking the key takes its memberships with it.
  let revoked = app
    .request(Method::DELETE, &format!("{base}/api-keys/{key_id}"), Some(&owner), None)
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  assert_eq!(
    app.get(&format!("{base}/projects/{beta}/checks"), &reader).await.status,
    StatusCode::UNAUTHORIZED
  );
}

/// A principal's role in a project is its highest grant.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_highest_grant_wins(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let open = new_project(&app, &owner, &org, "Open", "member").await;
  let wide = new_project(&app, &owner, &org, "Wide", "admin").await;
  let closed = new_project(&app, &owner, &org, "Closed", "none").await;

  // A viewer made a member of a project is a member there, uncapped.
  let (vic, vic_id) = join(&app, &org, "vic@example.com", "viewer").await;
  grant(&app, &owner, &org, &open, json!({ "userId": vic_id }), "member").await;
  // A member's own viewer membership does not lower what the default gives.
  let (meg, meg_id) = join(&app, &org, "meg@example.com", "member").await;
  grant(&app, &owner, &org, &wide, json!({ "userId": meg_id }), "viewer").await;
  // A guest's own viewer membership and its group's admin one: admin.
  let (gus, gus_id) = join(&app, &org, "gus@example.com", "guest").await;
  sqlx::query(
    "INSERT INTO sso_identities (org_id, subject, user_id, email, groups) VALUES ($1, 'idp-gus', $2, 'gus@example.com', '{ops}')",
  )
  .bind(acme)
  .bind(gus_id)
  .execute(&app.state.db)
  .await
  .unwrap();
  grant(&app, &owner, &org, &closed, json!({ "userId": gus_id }), "viewer").await;
  grant(&app, &owner, &org, &closed, json!({ "groupName": "ops" }), "admin").await;

  assert_eq!(reached(&app, &vic, &org).await[&open], "member");
  assert_eq!(reached(&app, &vic, &org).await[&wide], "viewer");
  assert_eq!(reached(&app, &meg, &org).await[&wide], "admin");
  assert_eq!(
    reached(&app, &gus, &org).await,
    BTreeMap::from([(closed.clone(), "admin".to_owned())])
  );
  let access = app
    .get(&format!("/api/v1/orgs/{org}/projects/{wide}/members"), &owner)
    .await;
  let meg_here = access.body["people"]
    .as_array()
    .unwrap()
    .iter()
    .find(|p| p["userId"] == json!(meg_id))
    .unwrap()
    .clone();
  assert_eq!(meg_here["role"], "admin");
  assert_eq!(meg_here["source"], json!({ "kind": "defaultAccess" }));
  // And the handlers follow the same answer.
  let renamed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/{closed}"),
      Some(&gus),
      Some(json!({ "name": "Closed" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  heartbeat(&app, &vic, &org, &open, "By a viewer").await;
}

/// The live event stream carries only events about the projects the
/// subscriber reaches, and follows its access as it changes.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn live_events_reach_only_the_projects_a_member_sees(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool));
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let alpha = app.project(&owner, &org).await;
  let beta = new_project(&app, &owner, &org, "Beta", "member").await;
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta").await;
  let (pat, pat_id) = join(&app, &org, "pat@example.com", "guest").await;
  grant(&app, &owner, &org, &alpha, json!({ "userId": pat_id }), "viewer").await;
  let request = Request::builder()
    .uri(format!("/api/v1/orgs/{org}/events"))
    .header(header::COOKIE, &pat)
    .body(Body::empty())
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  assert_eq!(response.status(), StatusCode::OK);
  let mut body = response.into_body();
  // The listener connects in the background; give it a moment.
  tokio::time::sleep(std::time::Duration::from_millis(500)).await;
  let mute = |project: &str, check: String, until: &'static str| {
    let (app, org, owner, project) = (&app, &org, &owner, project.to_owned());
    async move {
      let muted = app
        .post(
          &format!("/api/v1/orgs/{org}/projects/{project}/checks/{check}/mute"),
          owner,
          json!({ "until": until }),
        )
        .await;
      assert_eq!(muted.status, StatusCode::NO_CONTENT);
    }
  };
  mute(&beta, theirs.clone(), "2030-01-01T00:00:00Z").await;
  mute(&alpha, mine.clone(), "2030-01-01T00:00:00Z").await;
  let mut seen = String::new();
  assert!(
    read_until(&mut body, &mut seen, &mine).await,
    "no event for the guest's own check arrived: {seen}"
  );
  assert!(!seen.contains(&theirs), "an event about another project leaked: {seen}");

  // Given the other project while listening, the stream carries it from then on.
  grant(&app, &owner, &org, &beta, json!({ "userId": pat_id }), "viewer").await;
  mute(&beta, theirs.clone(), "2031-01-01T00:00:00Z").await;
  let mut more = String::new();
  assert!(
    read_until(&mut body, &mut more, &theirs).await,
    "the new project's event did not arrive: {more}"
  );
  assert!(more.contains("access.updated"), "{more}");
}

/// A role a SCIM group sync takes away is taken from an open event stream
/// at once: it stops carrying the projects only that role reached.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_group_sync_demotion_narrows_an_open_event_stream(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool));
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let open = app.project(&owner, &org).await;
  let closed = new_project(&app, &owner, &org, "Ledger", "none").await;
  let mine = heartbeat(&app, &owner, &org, &open, "Open").await;
  let theirs = heartbeat(&app, &owner, &org, &closed, "Ledger").await;
  let mapped = app
    .post(
      &format!("{base}/group-roles"),
      &owner,
      json!({ "groupName": "leads", "role": "admin" }),
    )
    .await;
  assert_eq!(mapped.status, StatusCode::CREATED, "{}", mapped.body);
  let token = app
    .post(&format!("{base}/scim-tokens"), &owner, json!({ "name": "Okta" }))
    .await
    .body["secret"]
    .as_str()
    .unwrap()
    .to_owned();
  let (pat, pat_id) = join(&app, &org, "pat@example.com", "member").await;
  let (status, group) = scim(
    &app,
    Method::POST,
    "/scim/v2/Groups",
    &token,
    Some(
      json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "leads",
                 "members": [{ "value": pat_id }] }),
    ),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{group}");
  assert!(
    reached(&app, &pat, &org).await.contains_key(&closed),
    "the group made Pat an admin"
  );

  let request = Request::builder()
    .uri(format!("{base}/events"))
    .header(header::COOKIE, &pat)
    .body(Body::empty())
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  assert_eq!(response.status(), StatusCode::OK);
  let mut body = response.into_body();
  tokio::time::sleep(std::time::Duration::from_millis(500)).await;
  let mute = |project: &str, check: &str, until: &'static str| {
    let (app, base, owner) = (&app, &base, &owner);
    let path = format!("{base}/projects/{project}/checks/{check}/mute");
    async move {
      let muted = app.post(&path, owner, json!({ "until": until })).await;
      assert_eq!(muted.status, StatusCode::NO_CONTENT);
    }
  };
  mute(&closed, &theirs, "2030-01-01T00:00:00Z").await;
  let mut seen = String::new();
  assert!(
    read_until(&mut body, &mut seen, &theirs).await,
    "an admin hears of every project: {seen}"
  );

  let (status, removed) = scim(
    &app,
    Method::PATCH,
    &format!("/scim/v2/Groups/{}", group["id"].as_str().unwrap()),
    &token,
    Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                 "Operations": [{ "op": "remove", "path": format!("members[value eq \"{pat_id}\"]") }] })),
  )
  .await;
  assert_eq!(status, StatusCode::OK, "{removed}");
  assert!(!reached(&app, &pat, &org).await.contains_key(&closed));
  mute(&closed, &theirs, "2031-01-01T00:00:00Z").await;
  mute(&open, &mine, "2031-01-01T00:00:00Z").await;
  let mut more = String::new();
  assert!(
    read_until(&mut body, &mut more, &mine).await,
    "the project still reached is heard of: {more}"
  );
  assert!(more.contains("access.updated"), "{more}");
  assert!(!more.contains(&theirs), "the project the demotion took leaked: {more}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_group_of_five_hundred_syncs_in_one_change(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let token = app
    .post(&format!("{base}/scim-tokens"), &owner, json!({ "name": "Okta" }))
    .await
    .body["secret"]
    .as_str()
    .unwrap()
    .to_owned();
  let people: Vec<Uuid> = sqlx::query_scalar(
    "WITH made AS (
       INSERT INTO users (email, name)
       SELECT 'salama+' || n || '@example.com', 'Salama ' || n FROM generate_series(1, 500) n RETURNING id
     )
     INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, made.id, 'member' FROM made, organizations o WHERE o.slug = $1
     RETURNING user_id",
  )
  .bind(&org)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  let members: Vec<Value> = people.iter().map(|id| json!({ "value": id })).collect();
  let (status, group) = scim(
    &app,
    Method::POST,
    "/scim/v2/Groups",
    &token,
    Some(
      json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "everyone",
                 "members": members }),
    ),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{group}");
  assert_eq!(group["members"].as_array().map(Vec::len), Some(500));
}

/// Whether the event stream ends within ten seconds, well before its
/// periodic recheck would end it.
async fn ends(body: &mut Body) -> bool {
  tokio::time::timeout(std::time::Duration::from_secs(10), async {
    while let Some(Ok(_)) = body.frame().await {}
  })
  .await
  .is_ok()
}

/// Marks an address proven, as its verification link would.
async fn verify_address(app: &TestApp, email: &str) {
  sqlx::query("UPDATE users SET email_verified_at = now() WHERE email = $1")
    .bind(email)
    .execute(&app.state.db)
    .await
    .unwrap();
}

/// Reads the event stream until `wanted` shows, for up to ten seconds.
async fn read_until(body: &mut Body, seen: &mut String, wanted: &str) -> bool {
  tokio::time::timeout(std::time::Duration::from_secs(10), async {
    while !seen.contains(wanted) {
      let Some(Ok(frame)) = body.frame().await else {
        break;
      };
      if let Ok(data) = frame.into_data() {
        seen.push_str(&String::from_utf8_lossy(&data));
      }
    }
  })
  .await
  .is_ok()
    && seen.contains(wanted)
}

/// Scopes decide what a key reaches, route by route, and its role and
/// memberships narrow it further, as for anyone. Keys made with a role
/// keep working with the scopes that role implies.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn scoped_keys_reach_only_what_their_scopes_and_projects_allow(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let alpha = app.project(&owner, &org).await;
  let beta = new_project(&app, &owner, &org, "Beta", "member").await;
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta").await;
  let (_, incident) = failure(&app, acme, &mine).await;
  let base = format!("/api/v1/orgs/{org}");
  let (mine_at, theirs_at) = (format!("{base}/projects/{alpha}"), format!("{base}/projects/{beta}"));
  let key = |body: Value| {
    let app = &app;
    let owner = owner.clone();
    let base = base.clone();
    async move {
      let created = app.post(&format!("{base}/api-keys"), &owner, body).await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
      created.body
    }
  };

  let reader = key(json!({ "name": "reader", "scopes": ["checks:read"] })).await;
  assert_eq!(reader["key"]["role"], "viewer");
  assert_eq!(reader["key"]["scoped"], true);
  let reader = reader["token"].as_str().unwrap().to_owned();
  assert_eq!(
    app.get(&format!("{mine_at}/checks"), &reader).await.status,
    StatusCode::OK
  );
  for (method, path) in [
    (Method::GET, format!("{base}/incidents")),
    (Method::GET, format!("{base}/api-keys")),
    (Method::GET, format!("{base}/channels")),
    (Method::POST, format!("{mine_at}/checks/{mine}/run")),
    (Method::DELETE, format!("{mine_at}/checks/{mine}")),
  ] {
    let response = app.request(method.clone(), &path, Some(&reader), None).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "{method} {path}");
    assert_eq!(
      response.body["error"]["code"], "insufficient_scope",
      "{}",
      response.body
    );
  }

  let triage = key(json!({ "name": "triage", "scopes": ["incidents:write"] })).await["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let acked = app
    .request(
      Method::POST,
      &format!("{mine_at}/incidents/{incident}/acknowledge"),
      Some(&triage),
      None,
    )
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);
  assert_eq!(
    app.get(&format!("{mine_at}/checks"), &triage).await.status,
    StatusCode::FORBIDDEN
  );

  let runner = key(json!({ "name": "ci", "scopes": ["runs:trigger"] })).await["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let ran = app
    .post(&format!("{mine_at}/checks/{mine}/run"), &runner, json!({}))
    .await;
  assert_eq!(
    ran.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "allowed, but heartbeats do not run: {}",
    ran.body
  );
  let edit = app
    .request(
      Method::PATCH,
      &format!("{mine_at}/checks/{mine}"),
      Some(&runner),
      Some(json!({ "name": "x" })),
    )
    .await;
  assert_eq!(edit.status, StatusCode::FORBIDDEN);

  // A bulk action that runs checks needs the run scope, not only checks:write.
  let writer = key(json!({ "name": "writer", "scopes": ["checks:write"] })).await["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let bulk_run = app
    .post(
      &format!("{mine_at}/checks/bulk"),
      &writer,
      json!({ "ids": [mine], "action": "run" }),
    )
    .await;
  assert_eq!(
    bulk_run.body["error"]["code"], "insufficient_scope",
    "{}",
    bulk_run.body
  );
  let bulk_pause = app
    .post(
      &format!("{mine_at}/checks/bulk"),
      &writer,
      json!({ "ids": [mine], "action": "pause" }),
    )
    .await;
  assert_eq!(bulk_pause.status, StatusCode::OK, "{}", bulk_pause.body);

  // A guest key, scoped and a member of one project, sees and changes
  // nothing outside it.
  let alpha_only = key(json!({ "name": "alpha", "role": "guest", "scopes": ["checks:write"],
                               "projects": [{ "projectId": alpha, "role": "member" }] }))
  .await;
  assert_eq!(
    alpha_only["key"]["projects"],
    json!([{ "projectId": alpha, "role": "member" }])
  );
  let alpha_only = alpha_only["token"].as_str().unwrap().to_owned();
  assert_eq!(
    ids(&app.get(&format!("{mine_at}/checks"), &alpha_only).await.body),
    vec![mine.clone()]
  );
  assert_eq!(
    app.get(&format!("{mine_at}/checks/{theirs}"), &alpha_only).await.status,
    StatusCode::NOT_FOUND
  );
  let elsewhere = app
    .request(
      Method::PATCH,
      &format!("{theirs_at}/checks/{theirs}"),
      Some(&alpha_only),
      Some(json!({ "name": "x" })),
    )
    .await;
  assert_eq!(elsewhere.status, StatusCode::NOT_FOUND);
  let who = app.get("/api/v1/whoami", &alpha_only).await;
  assert_eq!(
    who.body["organizations"][0]["projects"],
    json!([{ "projectId": alpha, "role": "member" }])
  );
  assert!(
    who.body["organizations"][0]["scopes"]
      .as_array()
      .unwrap()
      .contains(&json!("checks:read")),
    "implied"
  );
  // Its scopes still bound it inside its project.
  let refused = app
    .post(&format!("{mine_at}/checks/{mine}/run"), &alpha_only, json!({}))
    .await;
  assert_eq!(refused.body["error"]["code"], "insufficient_scope", "{}", refused.body);

  // Keys made with a role hold that role's scopes.
  let legacy = key(json!({ "name": "old", "role": "viewer" })).await;
  assert_eq!(legacy["key"]["scoped"], false);
  let legacy = legacy["token"].as_str().unwrap().to_owned();
  let who = app.get("/api/v1/whoami", &legacy).await;
  assert_eq!(
    who.body["organizations"][0]["scopes"],
    json!(["checks:read", "incidents:read", "alerting:read", "status_pages:read"])
  );
  assert_eq!(
    app.get(&format!("{base}/incidents"), &legacy).await.status,
    StatusCode::OK
  );

  // Malformed requests for keys.
  for body in [
    json!({ "name": "twice", "role": "guest", "projects": [{ "projectId": alpha, "role": "member" },
                                                           { "projectId": alpha, "role": "viewer" }] }),
    json!({ "name": "none", "scopes": [] }),
    json!({ "name": "neither" }),
    json!({ "name": "elsewhere", "role": "guest", "projects": [{ "projectId": Uuid::now_v7(), "role": "viewer" }] }),
    json!({ "name": "owner", "role": "owner" }),
    json!({ "name": "unknown", "scopes": ["checks:delete"] }),
    json!({ "name": "misspelt", "scopes": ["checks:read"], "projectIds": [alpha] }),
  ] {
    let refused = app.post(&format!("{base}/api-keys"), &owner, body.clone()).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{body}: {}",
      refused.body
    );
  }
  // A key cannot create keys, even an admin-scoped one.
  let admin = key(json!({ "name": "admin", "scopes": ["admin"] })).await["token"]
    .as_str()
    .unwrap()
    .to_owned();
  assert_eq!(
    app.get(&format!("{base}/api-keys"), &admin).await.status,
    StatusCode::OK
  );
  // Another organization's project cannot be named.
  let (other, other_org) = app.signup("bob@example.com", "Globex").await;
  let globex_project = app.project(&other, &other_org).await;
  let cross = app
    .post(
      &format!("{base}/api-keys"),
      &owner,
      json!({ "name": "cross", "role": "guest", "projects": [{ "projectId": globex_project, "role": "viewer" }] }),
    )
    .await;
  assert_eq!(cross.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    app
      .get(
        &format!("/api/v1/orgs/{other_org}/projects/{globex_project}/checks"),
        &reader
      )
      .await
      .status,
    StatusCode::NOT_FOUND,
    "a key never reaches another organization"
  );
}

/// An invitation carrying memberships lands the invitee in those projects,
/// a guest reaching nothing else.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn invitations_carry_project_memberships(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let alpha = new_project(&app, &owner, &org, "Alpha", "member").await;
  let beta = new_project(&app, &owner, &org, "Beta", "member").await;
  for body in [
    json!({ "email": "x@example.com", "role": "guest", "projects": [{ "projectId": Uuid::now_v7(), "role": "member" }] }),
    json!({ "email": "x@example.com", "role": "guest", "projects": [{ "projectId": alpha, "role": "member" },
                                                                    { "projectId": alpha, "role": "admin" }] }),
  ] {
    let refused = app.post(&format!("{base}/invitations"), &owner, body).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  }
  let invited = app
    .post(
      &format!("{base}/invitations"),
      &owner,
      json!({ "email": "cy@example.com", "role": "guest", "projects": [{ "projectId": alpha, "role": "admin" }] }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  assert_eq!(
    invited.body["projects"],
    json!([{ "projectId": alpha, "role": "admin" }])
  );
  let listed = app.get(&format!("{base}/invitations"), &owner).await;
  assert_eq!(listed.body["items"][0]["projects"], invited.body["projects"]);
  let (cookie, _) = app.signup("cy@example.com", "Cy's own").await;
  let token: String = {
    let id: Uuid = invited.body["id"].as_str().unwrap().parse().unwrap();
    let raw = format!("fci_test_{id}");
    sqlx::query("UPDATE invitations SET token_hash = sha256(convert_to($1, 'UTF8')) WHERE id = $2")
      .bind(&raw)
      .bind(id)
      .execute(&app.state.db)
      .await
      .unwrap();
    raw
  };
  let accepted = app
    .post("/api/v1/invitations/accept", &cookie, json!({ "token": token }))
    .await;
  assert_eq!(accepted.status, StatusCode::OK, "{}", accepted.body);
  assert_eq!(accepted.body["role"], "guest");
  assert_eq!(
    reached(&app, &cookie, &org).await,
    BTreeMap::from([(alpha.clone(), "admin".to_owned())])
  );
  assert!(!reached(&app, &cookie, &org).await.contains_key(&beta));
}

/// Everything in one project a subject may act on, made by its owner.
struct Fixture {
  org: String,
  project: String,
  location: String,
  check: String,
  doomed: String,
  run: Uuid,
  incident: Uuid,
  draft: Uuid,
  environment: String,
  doomed_environment: String,
  variable: String,
  secret: String,
  file: String,
  tunnel: String,
  doomed_tunnel: String,
  ephemeral: String,
  policy: String,
  job: String,
  session: String,
  recording: String,
  suite_run: Uuid,
  suite: Uuid,
  test: Uuid,
  comparison: Uuid,
  outsider: Uuid,
  membership: Uuid,
  visual: Value,
  window: String,
  channel: String,
  route: String,
  profile: String,
  share: String,
}

async fn created_id(app: &TestApp, cookie: &str, path: &str, body: Value) -> Value {
  let created = app.post(path, cookie, body).await;
  assert!(created.status.is_success(), "POST {path}: {}", created.body);
  created.body
}

/// A channel of the organization, a route of the project sending to it
/// and a maintenance window of the project.
async fn routed(app: &TestApp, owner: &str, base: &str, project: &str) -> (String, String, String) {
  let channel = created_id(
    app,
    owner,
    &format!("{base}/channels"),
    json!({ "name": "Storefront team", "config": { "kind": "email", "to": ["salama@example.com"] } }),
  )
  .await["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let route = created_id(
    app,
    owner,
    &format!("{base}/projects/{project}/alert-routes"),
    json!({ "channelId": channel }),
  )
  .await["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let window = created_id(
    app,
    owner,
    &format!("{base}/projects/{project}/maintenance"),
    json!({ "name": "Deploy", "startsAt": "2030-01-01T00:00:00Z", "endsAt": "2030-01-01T01:00:00Z" }),
  )
  .await["id"]
    .as_str()
    .unwrap()
    .to_owned();
  (channel, route, window)
}

/// A browser profile of the project, and a link sharing `run`.
async fn profile_and_share(app: &TestApp, owner: &str, base: &str, project: &str, run: Uuid) -> (String, String) {
  let made = |path: &'static str, body: Value| async move {
    created_id(app, owner, &format!("{base}/projects/{project}/{path}"), body).await["id"]
      .as_str()
      .unwrap()
      .to_owned()
  };
  (
    made("browser-profiles", json!({ "name": "shop" })).await,
    made("share-links", json!({ "kind": "run", "objectId": run })).await,
  )
}

async fn fixture(app: &TestApp, label: &str) -> (String, Fixture) {
  let (owner, org) = app
    .signup(&format!("owner-{label}@example.com"), &format!("Acme {label}"))
    .await;
  let acme = org_id(app, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let project = new_project(app, &owner, &org, "Storefront", "none").await;
  let (location, runner) = app.location(&owner, &org).await;
  let advertised = app
    .post(
      "/runner/v1/heartbeat",
      &runner,
      json!({ "protocol": 5, "running": [], "waitMs": 0, "version": "test", "capabilities": {
        "kinds": ["session", "recording"], "browsers": [{ "name": "chromium", "version": "1.0" }], "browsersProbed": true,
        "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
        "slots": { "cpu": { "total": 8, "free": 8 }, "browser": { "total": 8, "free": 8 } } } }),
    )
    .await;
  assert!(advertised.status.is_success(), "{}", advertised.body);
  let check = heartbeat(app, &owner, &org, &project, "Checkout").await;
  let doomed = heartbeat(app, &owner, &org, &project, "Doomed").await;
  let (run, incident) = failure(app, acme, &check).await;
  let (draft, suite_run) = draft_and_suite_run(app, acme, &project, &location).await;
  let (environment, doomed_environment, variable, secret, file) = values(app, &owner, &base, &project).await;
  let opened = opened_by_owner(app, &owner, &base, &project, &location).await;
  let Opened {
    session,
    recording,
    ephemeral,
  } = opened;
  let (tunnel, doomed_tunnel, policy, job) = tunnels_and_work(app, &owner, &base, &project, &location).await;
  let comparison = comparison(app, acme, &project, suite_run).await;
  let (suite, test): (Uuid, Uuid) = sqlx::query_as(
    "SELECT r.suite_id, c.test_id FROM visual_comparisons c JOIN suite_runs r ON r.id = c.suite_run_id WHERE c.id = $1",
  )
  .bind(comparison)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let (_, outsider) = join(app, &org, &format!("outsider-{label}@example.com"), "member").await;
  grant(app, &owner, &org, &project, json!({ "userId": outsider }), "viewer").await;
  let membership: Uuid = sqlx::query_scalar("SELECT id FROM project_members WHERE user_id = $1 AND project_id = $2")
    .bind(outsider)
    .bind(project.parse::<Uuid>().unwrap())
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let visual = app
    .get(&format!("{base}/projects/{project}/visual/settings"), &owner)
    .await
    .body;
  let (channel, route, window) = routed(app, &owner, &base, &project).await;
  let (profile, share) = profile_and_share(app, &owner, &base, &project, run).await;
  (
    owner,
    Fixture {
      org,
      project,
      location,
      check,
      doomed,
      run,
      incident,
      draft,
      environment,
      doomed_environment,
      variable,
      secret,
      file,
      tunnel,
      doomed_tunnel,
      ephemeral,
      policy,
      job,
      session,
      recording,
      suite_run,
      suite,
      test,
      comparison,
      outsider,
      membership,
      visual,
      window,
      channel,
      route,
      profile,
      share,
    },
  )
}

/// An agent run and a suite run of the project, written straight to the
/// tables since making either through the API needs a model or a CLI upload.
async fn draft_and_suite_run(app: &TestApp, org: Uuid, project: &str, location: &str) -> (Uuid, Uuid) {
  let project: Uuid = project.parse().unwrap();
  let draft: Uuid = sqlx::query_scalar(
    "INSERT INTO agent_runs (org_id, project_id, kind, goal, url, model, max_turns, max_seconds, max_micros)
     VALUES ($1, $2, 'author', 'log in', 'https://example.com', 'test', 1, 60, 10000) RETURNING id",
  )
  .bind(org)
  .bind(project)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let suite_run: Uuid = sqlx::query_scalar(
    "WITH s AS (INSERT INTO suites (org_id, project_id, source, name) VALUES ($1, $2, 'cli', 'cli') RETURNING id)
     INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, suite_id, total)
     SELECT $1, $2, $3, 'test', 'm', 'l', s.id, 0 FROM s RETURNING suite_runs.id",
  )
  .bind(org)
  .bind(project)
  .bind(location.parse::<Uuid>().unwrap())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  (draft, suite_run)
}

/// A project's environments, values and browser file: two environments, a
/// variable, a secret and a file.
async fn values(app: &TestApp, owner: &str, base: &str, project: &str) -> (String, String, String, String, String) {
  let id = |value: &Value| value["id"].as_str().unwrap().to_owned();
  let environment = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/environments"),
      json!({ "name": "staging" }),
    )
    .await,
  );
  let doomed_environment = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/environments"),
      json!({ "name": "preview" }),
    )
    .await,
  );
  let variable = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/variables"),
      json!({ "kind": "plain", "name": "BASE_URL", "value": "https://example.com" }),
    )
    .await,
  );
  let secret = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/variables"),
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "hunter2" }),
    )
    .await,
  );
  let file = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/browser-files"),
      json!({ "kind": "storage_state", "name": "signed-in", "content": STORAGE_STATE }),
    )
    .await,
  );
  (environment, doomed_environment, variable, secret, file)
}

/// The owner's tunnels, trust policy and test job.
async fn tunnels_and_work(
  app: &TestApp,
  owner: &str,
  base: &str,
  project: &str,
  location: &str,
) -> (String, String, String, String) {
  let id = |value: &Value| value["id"].as_str().unwrap().to_owned();
  let tunnel = created_id(
    app,
    owner,
    &format!("{base}/projects/{project}/tunnels"),
    json!({ "name": "office", "allowlist": ["localhost:3000"] }),
  )
  .await["tunnel"]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let doomed_tunnel = created_id(
    app,
    owner,
    &format!("{base}/projects/{project}/tunnels"),
    json!({ "name": "lab", "allowlist": ["localhost:3000"] }),
  )
  .await["tunnel"]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let policy = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/trust-policies"),
      trust_policy(),
    )
    .await,
  );
  let job = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/checks/test"),
      json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": location }),
    )
    .await,
  );
  (tunnel, doomed_tunnel, policy, job)
}

/// A session, a recording and an ephemeral tunnel the owner opened.
async fn opened_by_owner(app: &TestApp, owner: &str, base: &str, project: &str, location: &str) -> Opened {
  let id = |value: &Value| value["id"].as_str().unwrap().to_owned();
  let ephemeral = created_id(
    app,
    owner,
    &format!("{base}/projects/{project}/tunnels/ephemeral"),
    json!({ "allowlist": ["localhost:3000"] }),
  )
  .await["tunnel"]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let session = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/sessions"),
      json!({ "locationId": location, "kind": "cdp" }),
    )
    .await,
  );
  let recording = id(
    &created_id(
      app,
      owner,
      &format!("{base}/projects/{project}/sessions"),
      json!({ "locationId": location, "url": "https://example.com", "recorder": true }),
    )
    .await,
  );
  Opened {
    session,
    recording,
    ephemeral,
  }
}

/// A changed screenshot of a suite run, waiting for review.
async fn comparison(app: &TestApp, org: Uuid, project: &str, suite_run: Uuid) -> Uuid {
  sqlx::query_scalar(
    "WITH t AS (INSERT INTO tests (org_id, project_id, source, stable_id, title_path, file)
                VALUES ($1, $2, 'cli', 'home', '{home}', 'home.test.ts') RETURNING id),
          r AS (INSERT INTO test_results (org_id, test_id, suite_run_id, seq, attempt, final, status, duration_ms)
                SELECT $1, t.id, $3, 1, 1, true, 'passed', 1 FROM t RETURNING id, test_id)
     INSERT INTO visual_comparisons (org_id, project_id, test_id, test_result_id, suite_run_id, name, browser, platform,
                                     branch, managed, status, review)
     SELECT $1, $2, r.test_id, r.id, $3, 'home.png', 'chromium', 'linux', 'main', false, 'changed', 'unreviewed' FROM r
     RETURNING id",
  )
  .bind(org)
  .bind(project.parse::<Uuid>().unwrap())
  .bind(suite_run)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

const STORAGE_STATE: &str =
  r#"{"cookies":[{"name":"session","value":"s3cret","domain":".shop.example.com","path":"/"}],"origins":[]}"#;

fn trust_policy() -> Value {
  json!({ "name": "gh", "provider": "github", "audience": "https://ferricheck.example.com", "scopes": ["checks:read"],
          "conditions": [{ "claim": "repository_owner", "value": "acme" }] })
}

/// One request a subject makes: the action it takes (none for reading),
/// the method, the route as the API documents it, and the path and body
/// with `{name}` standing for the fixture's ids.
type Row = (
  Option<&'static str>,
  &'static str,
  &'static str,
  &'static str,
  Option<&'static str>,
);

const CHECK: &str =
  r#"{"name": "Checkout", "kind": "heartbeat", "config": {"periodSeconds": 3600}, "intervalSeconds": 60}"#;
const WINDOW: &str = r#"{"name": "Deploy", "startsAt": "2030-01-01T00:00:00Z", "endsAt": "2030-01-01T02:00:00Z"}"#;

/// Every project route, in an order that leaves each later one something
/// to act on: reads, changes, then deletes, then the project itself.
const ROWS: &[Row] = &[
  (None, "GET", "/projects/{project}", "/projects/{project}", None),
  (
    None,
    "PUT",
    "/projects/{project}/visit",
    "/projects/{project}/visit",
    None,
  ),
  // Hiding the setup guide, and showing it again, are the caller's own.
  (
    None,
    "PUT",
    "/projects/{project}/setup/dismissal",
    "/projects/{project}/setup/dismissal",
    None,
  ),
  (
    None,
    "DELETE",
    "/projects/{project}/setup/dismissal",
    "/projects/{project}/setup/dismissal",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/members",
    "/projects/{project}/members",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/trust-policies",
    "/projects/{project}/trust-policies",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/visual/settings",
    "/projects/{project}/visual/settings",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/checks/{id}",
    "/projects/{project}/checks/{check}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/checks/{id}/runs",
    "/projects/{project}/checks/{check}/runs",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/runs/{id}",
    "/projects/{project}/runs/{run}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/incidents/{id}",
    "/projects/{project}/incidents/{incident}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/agent-runs/{id}",
    "/projects/{project}/agent-runs/{draft}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/agent-settings",
    "/projects/{project}/agent-settings",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/tunnels/{id}",
    "/projects/{project}/tunnels/{tunnel}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/suite-runs/{id}",
    "/projects/{project}/suite-runs/{suite_run}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/sessions/{id}",
    "/projects/{project}/sessions/{session}",
    None,
  ),
  (
    None,
    "GET",
    "/projects/{project}/jobs/{id}",
    "/projects/{project}/jobs/{job}",
    None,
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks",
    "/projects/{project}/checks",
    Some(CHECK),
  ),
  (
    Some("checks.edit"),
    "PUT",
    "/projects/{project}/checks/{id}",
    "/projects/{project}/checks/{check}",
    Some(CHECK),
  ),
  (
    Some("checks.edit"),
    "PATCH",
    "/projects/{project}/checks/{id}",
    "/projects/{project}/checks/{check}",
    Some(r#"{"name": "Checkout"}"#),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks/{id}/duplicate",
    "/projects/{project}/checks/{check}/duplicate",
    None,
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks/{id}/mute",
    "/projects/{project}/checks/{check}/mute",
    Some(r#"{"until": null}"#),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks/bulk",
    "/projects/{project}/checks/bulk",
    Some(r#"{"ids": ["{check}"], "action": "add_tags", "tags": ["smoke"]}"#),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks/test",
    "/projects/{project}/checks/test",
    Some(r#"{"kind": "http", "config": {"url": "https://example.com"}, "locationId": "{location}"}"#),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/deploy",
    "/projects/{project}/deploy",
    Some(r#"{"checks": []}"#),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/export",
    "/projects/{project}/export",
    Some("{}"),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/agent-runs",
    "/projects/{project}/agent-runs",
    Some(r#"{"goal": "log in", "url": "https://example.com", "locationId": "{location}"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/agent-runs/{id}/take-over",
    "/projects/{project}/agent-runs/{draft}/take-over",
    None,
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/agent-runs/{id}/hand-back",
    "/projects/{project}/agent-runs/{draft}/hand-back",
    Some("{}"),
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/agent-runs/{id}/cancel",
    "/projects/{project}/agent-runs/{draft}/cancel",
    None,
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents/{id}/agent",
    "/projects/{project}/incidents/{incident}/agent",
    None,
  ),
  (
    Some("project.edit"),
    "PUT",
    "/projects/{project}/agent-settings",
    "/projects/{project}/agent-settings",
    Some(
      r#"{"incidents": false, "autonomy": "suggest", "authorBudget": {"turns": 10, "minutes": 5, "cents": 50}, "incidentBudget": {"turns": 10, "minutes": 5, "cents": 50}}"#,
    ),
  ),
  // What an ended recording wrote is changed by whoever may write checks;
  // this one has not ended, which is a conflict and not a refusal.
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/sessions/{id}/secrets",
    "/projects/{project}/sessions/{recording}/secrets",
    Some(r#"{"step": 0, "name": "PASSWORD"}"#),
  ),
  (
    Some("checks.edit"),
    "DELETE",
    "/projects/{project}/sessions/{id}/secrets/{name}",
    "/projects/{project}/sessions/{recording}/secrets/PASSWORD",
    None,
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/sessions/{id}/secrets/{name}/save",
    "/projects/{project}/sessions/{recording}/secrets/PASSWORD/save",
    Some("{}"),
  ),
  // A recording is ended by whoever may write checks.
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/sessions/{id}/end",
    "/projects/{project}/sessions/{recording}/end",
    None,
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/sessions/{id}/end",
    "/projects/{project}/sessions/{recording}/end",
    Some(r#"{"discard": true}"#),
  ),
  (
    Some("checks.run"),
    "POST",
    "/projects/{project}/checks/{id}/run",
    "/projects/{project}/checks/{check}/run",
    Some("{}"),
  ),
  (
    Some("checks.run"),
    "POST",
    "/projects/{project}/checks/bulk",
    "/projects/{project}/checks/bulk",
    Some(r#"{"ids": ["{check}"], "action": "run"}"#),
  ),
  (
    Some("checks.run"),
    "POST",
    "/projects/{project}/batches",
    "/projects/{project}/batches",
    Some(r#"{"checks": ["{check}"]}"#),
  ),
  (
    Some("checks.run"),
    "POST",
    "/projects/{project}/jobs/{id}/cancel",
    "/projects/{project}/jobs/{job}/cancel",
    None,
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents",
    "/projects/{project}/incidents",
    Some(r#"{"title": "Down", "checkId": "{check}"}"#),
  ),
  (
    Some("incidents.respond"),
    "PATCH",
    "/projects/{project}/incidents/{id}",
    "/projects/{project}/incidents/{incident}",
    Some(r#"{"severity": "minor"}"#),
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents/{id}/acknowledge",
    "/projects/{project}/incidents/{incident}/acknowledge",
    None,
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents/{id}/comments",
    "/projects/{project}/incidents/{incident}/comments",
    Some(r#"{"body": "on it"}"#),
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents/{id}/resolve",
    "/projects/{project}/incidents/{incident}/resolve",
    Some("{}"),
  ),
  (
    Some("incidents.respond"),
    "PUT",
    "/projects/{project}/incidents/{id}/postmortem",
    "/projects/{project}/incidents/{incident}/postmortem",
    Some(r#"{"body": "What happened", "state": "draft"}"#),
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/incidents/{id}/follow-ups",
    "/projects/{project}/incidents/{incident}/follow-ups",
    Some(r#"{"title": "Alert sooner"}"#),
  ),
  (
    Some("incidents.respond"),
    "POST",
    "/projects/{project}/runs/{id}/diagnose",
    "/projects/{project}/runs/{run}/diagnose",
    None,
  ),
  (
    Some("suites.run"),
    "POST",
    "/projects/{project}/blobs/missing",
    "/projects/{project}/blobs/missing",
    Some(r#"{"digests": []}"#),
  ),
  (
    Some("suites.run"),
    "PUT",
    "/projects/{project}/manifests/{digest}",
    "/projects/{project}/manifests/{digest}",
    Some(r#"{"files": []}"#),
  ),
  (
    Some("suites.run"),
    "POST",
    "/projects/{project}/suite-runs",
    "/projects/{project}/suite-runs",
    Some(r#"{"manifest": "{digest}", "listing": "{digest}", "location": "office"}"#),
  ),
  (
    Some("suites.run"),
    "POST",
    "/projects/{project}/suite-listings",
    "/projects/{project}/suite-listings",
    Some(r#"{"manifest": "{digest}", "location": "office"}"#),
  ),
  (
    Some("suites.run"),
    "POST",
    "/projects/{project}/suite-runs/{id}/cancel",
    "/projects/{project}/suite-runs/{suite_run}/cancel",
    None,
  ),
  (
    Some("suites.run"),
    "POST",
    "/projects/{project}/tests/{id}/mute",
    "/projects/{project}/tests/{test}/mute",
    Some(r#"{"reason": "Flaky on the payments sandbox"}"#),
  ),
  (
    Some("suites.run"),
    "DELETE",
    "/projects/{project}/tests/{id}/mute",
    "/projects/{project}/tests/{test}/mute",
    None,
  ),
  (
    Some("project.edit"),
    "PATCH",
    "/projects/{project}/suites/{id}",
    "/projects/{project}/suites/{suite}",
    Some(r#"{"defaultBranch": "main"}"#),
  ),
  (
    Some("suites.run"),
    "DELETE",
    "/projects/{project}/tunnels/ephemeral/{id}",
    "/projects/{project}/tunnels/ephemeral/{ephemeral}",
    None,
  ),
  // Ended first: an MCP request to a session still starting waits for it.
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/end",
    "/projects/{project}/sessions/{session}/end",
    None,
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/keepalive",
    "/projects/{project}/sessions/{session}/keepalive",
    None,
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/extend",
    "/projects/{project}/sessions/{session}/extend",
    Some(r#"{"seconds": 60}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/control",
    "/projects/{project}/sessions/{session}/control",
    None,
  ),
  (
    Some("sessions.run"),
    "DELETE",
    "/projects/{project}/sessions/{id}/control",
    "/projects/{project}/sessions/{session}/control",
    None,
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/sessions/{id}/state",
    "/projects/{project}/sessions/{session}/state",
    Some(r#"{"name": "signed-in"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/human",
    "/projects/{project}/sessions/{session}/human",
    Some(r#"{"instructions": "Sign in with the code"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/human/{request}/answer",
    "/projects/{project}/sessions/{session}/human/0192a3b4-0000-7000-8000-000000000000/answer",
    Some(r#"{"answer": "done"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/end",
    "/projects/{project}/sessions/end",
    Some(r#"{"labels": {"ci_run": "1234"}}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/browser-profiles",
    "/projects/{project}/browser-profiles",
    Some(r#"{"name": "admin"}"#),
  ),
  (
    Some("sessions.run"),
    "PATCH",
    "/projects/{project}/browser-profiles/{id}",
    "/projects/{project}/browser-profiles/{profile}",
    Some(r#"{"name": "storefront"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/browser-profiles/{id}/clear",
    "/projects/{project}/browser-profiles/{profile}/clear",
    None,
  ),
  (
    Some("share_links.manage"),
    "POST",
    "/projects/{project}/share-links",
    "/projects/{project}/share-links",
    Some(r#"{"kind": "incident", "objectId": "{incident}"}"#),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/connect",
    "/projects/{project}/sessions/{session}/connect",
    Some("{}"),
  ),
  (
    Some("sessions.run"),
    "POST",
    "/projects/{project}/sessions/{id}/mcp",
    "/projects/{project}/sessions/{session}/mcp",
    Some("{}"),
  ),
  (
    Some("sessions.run"),
    "DELETE",
    "/projects/{project}/sessions/{id}/mcp",
    "/projects/{project}/sessions/{session}/mcp",
    None,
  ),
  (
    Some("visual.review"),
    "POST",
    "/projects/{project}/visual/review",
    "/projects/{project}/visual/review",
    Some(r#"{"comparisons": ["{comparison}"], "decision": "approve"}"#),
  ),
  (
    Some("visual.review"),
    "POST",
    "/projects/{project}/visual/merge",
    "/projects/{project}/visual/merge",
    Some(r#"{"branch": "feature", "dryRun": true}"#),
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/environments",
    "/projects/{project}/environments",
    Some(r#"{"name": "qa"}"#),
  ),
  (
    Some("values.edit"),
    "PATCH",
    "/projects/{project}/environments/{id}",
    "/projects/{project}/environments/{environment}",
    Some(r#"{"name": "staging"}"#),
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/variables",
    "/projects/{project}/variables",
    Some(r#"{"kind": "plain", "name": "TEAM", "value": "web"}"#),
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/variables/{id}/versions/{version}/restore",
    "/projects/{project}/variables/{variable}/versions/1/restore",
    None,
  ),
  (
    Some("values.edit"),
    "PATCH",
    "/projects/{project}/variables/{id}",
    "/projects/{project}/variables/{variable}",
    Some(r#"{"value": "https://shop.example.com"}"#),
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/variables",
    "/projects/{project}/variables",
    Some(r#"{"kind": "secret", "name": "PASSWORD", "value": "x"}"#),
  ),
  (
    Some("values.edit"),
    "PATCH",
    "/projects/{project}/variables/{id}",
    "/projects/{project}/variables/{secret}",
    Some(r#"{"value": "hunter3"}"#),
  ),
  (
    Some("values.edit"),
    "POST",
    "/projects/{project}/browser-files",
    "/projects/{project}/browser-files",
    Some(r#"{"kind": "storage_state", "name": "other", "content": {storage}}"#),
  ),
  (
    Some("values.edit"),
    "PUT",
    "/projects/{project}/browser-files/{id}",
    "/projects/{project}/browser-files/{file}",
    Some(r#"{"content": {storage}}"#),
  ),
  (
    Some("tunnels.edit"),
    "POST",
    "/projects/{project}/tunnels",
    "/projects/{project}/tunnels",
    Some(r#"{"name": "branch", "allowlist": ["localhost:3000"]}"#),
  ),
  (
    Some("tunnels.edit"),
    "PATCH",
    "/projects/{project}/tunnels/{id}",
    "/projects/{project}/tunnels/{tunnel}",
    Some(r#"{"allowlist": ["localhost:4000"]}"#),
  ),
  (
    Some("tunnels.edit"),
    "POST",
    "/projects/{project}/tunnels/{id}/keys",
    "/projects/{project}/tunnels/{tunnel}/keys",
    Some(r#"{"name": "rotated"}"#),
  ),
  (
    Some("project.edit"),
    "PATCH",
    "/projects/{project}",
    "/projects/{project}",
    Some(r#"{"name": "Storefront", "slug": "storefront-shop"}"#),
  ),
  (
    Some("project.edit"),
    "DELETE",
    "/projects/{project}/slugs/{slug}",
    "/projects/{project}/slugs/storefront",
    None,
  ),
  (
    Some("project.edit"),
    "PUT",
    "/projects/{project}/visual/settings",
    "/projects/{project}/visual/settings",
    Some("{visual}"),
  ),
  (
    Some("project.edit"),
    "POST",
    "/projects/{project}/trust-policies",
    "/projects/{project}/trust-policies",
    Some(
      r#"{"name": "gl", "provider": "gitlab", "audience": "https://ferricheck.example.com", "scopes": ["checks:read"],
             "conditions": [{"claim": "namespace_path", "value": "acme"}]}"#,
    ),
  ),
  (
    Some("project.edit"),
    "PUT",
    "/projects/{project}/trust-policies/{policy}",
    "/projects/{project}/trust-policies/{policy}",
    Some("{trust}"),
  ),
  (
    Some("access.edit"),
    "PUT",
    "/projects/{project}/members",
    "/projects/{project}/members",
    Some(r#"{"userId": "{outsider}", "role": "viewer"}"#),
  ),
  (
    Some("access.edit"),
    "POST",
    "/projects/{project}/api-keys",
    "/projects/{project}/api-keys",
    Some(r#"{"name": "storefront-ci", "role": "member"}"#),
  ),
  (
    Some("alerts.edit"),
    "POST",
    "/projects/{project}/maintenance",
    "/projects/{project}/maintenance",
    Some(WINDOW),
  ),
  (
    Some("alerts.edit"),
    "PUT",
    "/projects/{project}/maintenance/{id}",
    "/projects/{project}/maintenance/{window}",
    Some(WINDOW),
  ),
  (
    Some("alerts.edit"),
    "POST",
    "/projects/{project}/alert-routes",
    "/projects/{project}/alert-routes",
    Some(r#"{"channelId": "{channel}", "tags": ["checkout"]}"#),
  ),
  (
    Some("alerts.edit"),
    "PUT",
    "/projects/{project}/alert-routes/{id}",
    "/projects/{project}/alert-routes/{route}",
    Some(r#"{"channelId": "{channel}", "events": ["opened"]}"#),
  ),
  // Deletes, once nothing later needs what they remove.
  (
    Some("checks.edit"),
    "DELETE",
    "/projects/{project}/checks/{id}",
    "/projects/{project}/checks/{doomed}",
    None,
  ),
  (
    Some("values.edit"),
    "DELETE",
    "/projects/{project}/environments/{id}",
    "/projects/{project}/environments/{doomed_environment}",
    None,
  ),
  (
    Some("values.edit"),
    "DELETE",
    "/projects/{project}/variables/{id}",
    "/projects/{project}/variables/{variable}",
    None,
  ),
  (
    Some("values.edit"),
    "DELETE",
    "/projects/{project}/variables/{id}",
    "/projects/{project}/variables/{secret}",
    None,
  ),
  (
    Some("values.edit"),
    "DELETE",
    "/projects/{project}/browser-files/{id}",
    "/projects/{project}/browser-files/{file}",
    None,
  ),
  (
    Some("sessions.run"),
    "DELETE",
    "/projects/{project}/browser-profiles/{id}",
    "/projects/{project}/browser-profiles/{profile}",
    None,
  ),
  (
    Some("share_links.manage"),
    "DELETE",
    "/projects/{project}/share-links/{id}",
    "/projects/{project}/share-links/{share}",
    None,
  ),
  (
    Some("tunnels.edit"),
    "DELETE",
    "/projects/{project}/tunnels/{id}",
    "/projects/{project}/tunnels/{doomed_tunnel}",
    None,
  ),
  (
    Some("project.edit"),
    "DELETE",
    "/projects/{project}/trust-policies/{policy}",
    "/projects/{project}/trust-policies/{policy}",
    None,
  ),
  (
    Some("access.edit"),
    "DELETE",
    "/projects/{project}/members/{member}",
    "/projects/{project}/members/{membership}",
    None,
  ),
  (
    Some("alerts.edit"),
    "DELETE",
    "/projects/{project}/maintenance/{id}",
    "/projects/{project}/maintenance/{window}",
    None,
  ),
  (
    Some("alerts.edit"),
    "DELETE",
    "/projects/{project}/alert-routes/{id}",
    "/projects/{project}/alert-routes/{route}",
    None,
  ),
  (
    Some("checks.edit"),
    "POST",
    "/projects/{project}/checks/move",
    "/projects/{project}/checks/move",
    Some(r#"{"checks": ["{check}"], "to": "{project}", "dryRun": true}"#),
  ),
  (
    Some("project.archive"),
    "POST",
    "/projects/{project}/archive",
    "/projects/{project}/archive",
    None,
  ),
  (
    Some("project.archive"),
    "POST",
    "/projects/{project}/unarchive",
    "/projects/{project}/unarchive",
    None,
  ),
  (
    Some("project.delete"),
    "DELETE",
    "/projects/{project}",
    "/projects/{project}",
    None,
  ),
];

/// `text` with every `{name}` standing for one of the fixture's ids, or
/// for what the subject opened itself, put in.
fn fill(text: &str, fx: &Fixture, opened: &Opened) -> String {
  let ids = [
    ("project", fx.project.clone()),
    ("location", fx.location.clone()),
    ("check", fx.check.clone()),
    ("doomed", fx.doomed.clone()),
    ("run", fx.run.to_string()),
    ("incident", fx.incident.to_string()),
    ("draft", fx.draft.to_string()),
    ("environment", fx.environment.clone()),
    ("doomed_environment", fx.doomed_environment.clone()),
    ("variable", fx.variable.clone()),
    ("secret", fx.secret.clone()),
    ("file", fx.file.clone()),
    ("tunnel", fx.tunnel.clone()),
    ("doomed_tunnel", fx.doomed_tunnel.clone()),
    ("policy", fx.policy.clone()),
    ("job", fx.job.clone()),
    ("suite_run", fx.suite_run.to_string()),
    ("suite", fx.suite.to_string()),
    ("test", fx.test.to_string()),
    ("comparison", fx.comparison.to_string()),
    ("outsider", fx.outsider.to_string()),
    ("membership", fx.membership.to_string()),
    ("window", fx.window.clone()),
    ("channel", fx.channel.clone()),
    ("route", fx.route.clone()),
    ("session", opened.session.clone()),
    ("recording", opened.recording.clone()),
    ("ephemeral", opened.ephemeral.clone()),
    ("digest", "0".repeat(64)),
    ("storage", serde_json::to_string(STORAGE_STATE).unwrap()),
    ("visual", fx.visual.to_string()),
    ("trust", trust_policy().to_string()),
    ("profile", fx.profile.clone()),
    ("share", fx.share.clone()),
  ];
  ids.iter().fold(text.to_owned(), |text, (name, value)| {
    text.replace(&format!("{{{name}}}"), value)
  })
}

/// Routes no row above takes, and the row that shows the same check: they
/// differ only in a body this test cannot send as JSON or in creating the
/// session or recording the rows then act on.
const ALSO: [(&str, &str, &str); 11] = [
  ("POST", "/projects/{project}/blobs", "/projects/{project}/blobs/missing"),
  // Deciding an agent's proposal asks for the right its action needs, of a
  // proposal this fixture has none of; cancelling the run shows the rest.
  (
    "POST",
    "/projects/{project}/agent-runs/{id}/actions/{action}/approve",
    "/projects/{project}/agent-runs/{id}/cancel",
  ),
  (
    "POST",
    "/projects/{project}/agent-runs/{id}/actions/{action}/reject",
    "/projects/{project}/agent-runs/{id}/cancel",
  ),
  // Revoking a key and dropping an agent ask for the right making a key
  // does, and each works once, so the key row shows them.
  (
    "DELETE",
    "/projects/{project}/tunnels/{id}/keys/{key}",
    "/projects/{project}/tunnels/{id}/keys",
  ),
  (
    "POST",
    "/projects/{project}/tunnels/{id}/agents/{agent}/disconnect",
    "/projects/{project}/tunnels/{id}/keys",
  ),
  (
    "POST",
    "/projects/{project}/sessions",
    "/projects/{project}/sessions/{id}/end",
  ),
  (
    "POST",
    "/projects/{project}/tunnels/ephemeral",
    "/projects/{project}/tunnels/ephemeral/{id}",
  ),
  // Marking a key event, and changing or deleting a follow-up, ask for the
  // right writing the postmortem or adding the follow-up does.
  (
    "PUT",
    "/projects/{project}/incidents/{id}/events/{event}/key",
    "/projects/{project}/incidents/{id}/postmortem",
  ),
  (
    "PATCH",
    "/projects/{project}/incidents/{id}/follow-ups/{follow_up}",
    "/projects/{project}/incidents/{id}/follow-ups",
  ),
  (
    "DELETE",
    "/projects/{project}/incidents/{id}/follow-ups/{follow_up}",
    "/projects/{project}/incidents/{id}/follow-ups",
  ),
  // Publishing the public postmortem asks for the postmortem's right and,
  // since it speaks on status pages, the organization's status_reports.post;
  // tests/incidents.rs covers it.
  (
    "POST",
    "/projects/{project}/incidents/{id}/postmortem/publish",
    "/projects/{project}/incidents/{id}/postmortem",
  ),
];

/// What the subject opened itself, or the owner's when it may not: a
/// session, a recording and an ephemeral tunnel are driven and closed by
/// whoever opened them.
struct Opened {
  session: String,
  recording: String,
  ephemeral: String,
}

/// Every kind of object a project holds, named by id under another project
/// the caller reaches as well: the path's project is the scope, so the id
/// is not found there, read or written, while its own project serves it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn another_projects_object_is_not_found_under_this_one(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, fx) = fixture(&app, "foreign").await;
  let opened = Opened {
    session: fx.session.clone(),
    recording: fx.recording.clone(),
    ephemeral: fx.ephemeral.clone(),
  };
  let reads = [
    "checks/{check}",
    "checks/{check}/runs",
    "checks/{check}/versions",
    "runs/{run}",
    "incidents/{incident}",
    "agent-runs/{draft}",
    "tunnels/{tunnel}",
    "jobs/{job}",
    "sessions/{session}",
    "sessions/{recording}",
    "suite-runs/{suite_run}",
    "visual/comparisons/{comparison}",
    "maintenance/{window}",
    "alert-routes/{route}",
  ];
  let writes: [(Method, &str, Value); 10] = [
    (Method::PATCH, "checks/{check}", json!({ "name": "Moved" })),
    (Method::POST, "checks/{check}/run", json!({})),
    (Method::POST, "incidents/{incident}/acknowledge", json!({})),
    (
      Method::PATCH,
      "environments/{environment}",
      json!({ "name": "elsewhere" }),
    ),
    (Method::PATCH, "variables/{variable}", json!({ "value": "other" })),
    (Method::PATCH, "variables/{secret}", json!({ "value": "other" })),
    (Method::PUT, "browser-files/{file}", json!({ "content": STORAGE_STATE })),
    (Method::PUT, "trust-policies/{policy}", trust_policy()),
    (Method::POST, "suite-runs/{suite_run}/cancel", json!({})),
    (Method::DELETE, "tunnels/{tunnel}", Value::Null),
  ];
  let under = |project: &str, rest: &str| {
    fill(
      &format!("/api/v1/orgs/{}/projects/{project}/{rest}", fx.org),
      &fx,
      &opened,
    )
  };
  for rest in reads {
    let (status, _, body) = send(&app, Method::GET, &under(&fx.project, rest), &[&owner], None, None).await;
    assert!(status.is_success(), "GET {rest} in its own project: {status} {body}");
    let (status, _, body) = send(&app, Method::GET, &under(common::PROJECT, rest), &[&owner], None, None).await;
    assert_eq!(
      status,
      StatusCode::NOT_FOUND,
      "GET {rest} under another project: {body}"
    );
  }
  for (method, rest, body) in writes {
    let body = (!body.is_null()).then_some(body);
    let (status, _, answer) = send(
      &app,
      method.clone(),
      &under(common::PROJECT, rest),
      &[&owner],
      None,
      body,
    )
    .await;
    assert_eq!(
      status,
      StatusCode::NOT_FOUND,
      "{method} {rest} under another project: {answer}"
    );
  }
  let (status, _, body) = send(
    &app,
    Method::GET,
    &under(&fx.project, "checks/{check}"),
    &[&owner],
    None,
    None,
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    body["name"], "Checkout",
    "nothing written under the other project reached the check"
  );
}

/// `/resolve` answers the project each kind of object is in now, for a
/// link that names another project or none, and not found to whoever does
/// not reach that project.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn resolve_names_each_kind_of_objects_project(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, fx) = fixture(&app, "resolve").await;
  let test: Uuid = sqlx::query_scalar("SELECT test_id FROM visual_comparisons WHERE id = $1")
    .bind(fx.comparison)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let slug = app
    .get(&format!("/api/v1/orgs/{}/projects/{}", fx.org, fx.project), &owner)
    .await
    .body["slug"]
    .clone();
  let kinds = [
    ("check", fx.check.clone()),
    ("run", fx.run.to_string()),
    ("incident", fx.incident.to_string()),
    ("suite_run", fx.suite_run.to_string()),
    ("test", test.to_string()),
    ("session", fx.session.clone()),
    ("recording", fx.recording.clone()),
    ("agent_run", fx.draft.to_string()),
    ("tunnel", fx.tunnel.clone()),
  ];
  let resolve = |cookie: &str, kind: &str, id: &str| {
    let (path, cookie) = (
      format!("/api/v1/orgs/{}/resolve?kind={kind}&id={id}", fx.org),
      cookie.to_owned(),
    );
    let app = &app;
    async move { app.get(&path, &cookie).await }
  };
  for (kind, id) in &kinds {
    let found = resolve(&owner, kind, id).await;
    assert_eq!(found.status, StatusCode::OK, "{kind}: {}", found.body);
    assert_eq!(found.body["projectId"], fx.project.as_str(), "{kind}");
    assert_eq!(found.body["projectSlug"], slug, "{kind}");
  }
  let crossed = resolve(&owner, "recording", &fx.session).await;
  assert_eq!(crossed.status, StatusCode::NOT_FOUND, "a session is not a recording");
  let unknown = resolve(&owner, "check", &Uuid::now_v7().to_string()).await;
  assert_eq!(unknown.status, StatusCode::NOT_FOUND);

  // The fixture's project is private: a member of the organization who
  // holds no membership in it reaches none of it.
  let (member, _) = join(&app, &fx.org, "member-resolve@example.com", "member").await;
  for (kind, id) in &kinds {
    let hidden = resolve(&member, kind, id).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND, "{kind}: {}", hidden.body);
  }
}

/// `can` on a project names exactly what its handlers let the caller do,
/// for every project role over every project route, and a guest who does
/// not reach the project is refused them all.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn can_matches_what_every_project_route_allows(pool: PgPool) {
  let app = TestApp::new(pool);
  let mut covered: BTreeSet<(String, String)> = BTreeSet::new();
  for role in ["viewer", "member", "admin"] {
    let (_, fx) = fixture(&app, role).await;
    let base = format!("/api/v1/orgs/{}", fx.org);
    // The walk opens more sessions at once than the Free plan holds.
    sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
      .bind(&fx.org)
      .execute(&app.state.db)
      .await
      .unwrap();
    let (outside, _) = join(&app, &fx.org, &format!("outside-{role}@example.com"), "guest").await;
    let (subject, subject_id) = join(&app, &fx.org, &format!("{role}@example.com"), "guest").await;
    sqlx::query("INSERT INTO project_members (org_id, project_id, user_id, role) SELECT org_id, id, $2, $3 FROM projects WHERE id = $1")
      .bind(fx.project.parse::<Uuid>().unwrap())
      .bind(subject_id)
      .bind(role)
      .execute(&app.state.db)
      .await
      .unwrap();
    let project = app.get(&format!("{base}/projects/{}", fx.project), &subject).await;
    assert_eq!(project.body["role"], role, "{}", project.body);
    let can: Vec<String> = serde_json::from_value(project.body["can"].clone()).unwrap();
    assert_eq!(can, can_of(role), "{role}");

    let opened = open(&app, &fx, &subject, &can).await;
    for (action, method, template, path, body) in ROWS {
      covered.insert(((*method).to_owned(), (*template).to_owned()));
      let method: Method = method.parse().unwrap();
      let path = format!("{base}{}", fill(path, &fx, &opened));
      let body: Option<Value> = body.map(|body| serde_json::from_str(&fill(body, &fx, &opened)).unwrap());
      // A project it does not reach is not there for a guest; the
      // organization's routes that serve project work refuse it.
      let unreached = app.request(method.clone(), &path, Some(&outside), body.clone()).await;
      let refused = if template.starts_with("/projects/") {
        StatusCode::NOT_FOUND
      } else {
        StatusCode::FORBIDDEN
      };
      assert_eq!(
        unreached.status, refused,
        "a guest outside the project: {method} {template}: {}",
        unreached.body
      );
      let response = app.request(method.clone(), &path, Some(&subject), body).await;
      let allowed = action.is_none_or(|action| can.iter().any(|a| a == action));
      if allowed {
        assert!(
          !matches!(response.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
          "{role} may {action:?} but {method} {template} answered {} {}",
          response.status,
          response.body
        );
      } else {
        assert_eq!(
          response.status,
          StatusCode::FORBIDDEN,
          "{role} may not {action:?}, yet {method} {template} answered {}",
          response.body
        );
      }
    }
  }
  covers_every_project_route(covered);
}

/// Opens a session, a recording and an ephemeral tunnel as `subject`,
/// which succeeds exactly when `can` says it may.
async fn open(app: &TestApp, fx: &Fixture, subject: &str, can: &[String]) -> Opened {
  let base = format!("/api/v1/orgs/{}", fx.org);
  let may = |action: &str| can.iter().any(|a| a == action);
  let mut opened = Opened {
    session: fx.session.clone(),
    recording: fx.recording.clone(),
    ephemeral: fx.ephemeral.clone(),
  };
  for (path, body, action, slot) in [
    (
      "/sessions",
      json!({ "locationId": fx.location, "kind": "mcp" }),
      "sessions.run",
      &mut opened.session,
    ),
    (
      "/sessions",
      json!({ "locationId": fx.location, "url": "https://example.com", "recorder": true }),
      "checks.edit",
      &mut opened.recording,
    ),
    (
      "/tunnels/ephemeral",
      json!({ "allowlist": ["localhost:3000"] }),
      "suites.run",
      &mut opened.ephemeral,
    ),
  ] {
    let response = app
      .post(&format!("{base}/projects/{}{path}", fx.project), subject, body)
      .await;
    if may(action) {
      assert!(response.status.is_success(), "POST {path}: {}", response.body);
      let id = response.body["id"]
        .as_str()
        .or_else(|| response.body["tunnel"]["id"].as_str())
        .unwrap();
      *slot = id.to_owned();
    } else {
      assert_eq!(response.status, StatusCode::FORBIDDEN, "POST {path}: {}", response.body);
    }
  }
  opened
}

/// Every route acting inside a project, as the API documents it, is in the
/// table or shown by a row that makes the same check.
fn covers_every_project_route(mut covered: BTreeSet<(String, String)>) {
  for (method, template, shown_by) in ALSO {
    assert!(covered.iter().any(|(_, t)| t == shown_by), "{shown_by}");
    covered.insert((method.to_owned(), template.to_owned()));
  }
  let doc = serde_json::to_value(ferricheck_server::api::openapi()).unwrap();
  for (path, item) in doc["paths"].as_object().unwrap() {
    let Some(rest) = path.strip_prefix("/api/v1/orgs/{org}") else {
      continue;
    };
    if !rest.starts_with("/projects/{project}") {
      continue;
    }
    for method in item.as_object().unwrap().keys() {
      let method = method.to_uppercase();
      if method == "GET" {
        continue;
      }
      assert!(
        covered.contains(&(method.clone(), rest.to_owned())),
        "{method} {rest} is a project route the table does not cover"
      );
    }
  }
}

/// A database at the migration before the access model, holding a
/// restricted member, keys limited to projects and a group's project role,
/// migrates into memberships that give each the access it had.
#[sqlx::test(migrations = false)]
async fn restrictions_migrate_into_memberships(pool: PgPool) {
  ferricheck_server::MIGRATOR.run_to(37, &pool).await.unwrap();
  let one = |sql: &'static str| sqlx::query_scalar::<_, Uuid>(sql);
  let org = one("INSERT INTO organizations (slug, name) VALUES ('acme', 'Acme') RETURNING id")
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
  let alpha = project("alpha").await;
  let beta = project("beta").await;
  let gone = project("gone").await;
  let person = |email: &'static str, role: &'static str, restricted: bool| {
    let pool = &pool;
    async move {
      let user = sqlx::query_scalar::<_, Uuid>("INSERT INTO users (email, name) VALUES ($1, $1) RETURNING id")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap();
      sqlx::query("INSERT INTO memberships (org_id, user_id, role, restricted) VALUES ($1, $2, $3, $4)")
        .bind(org)
        .bind(user)
        .bind(role)
        .bind(restricted)
        .execute(pool)
        .await
        .unwrap();
      user
    }
  };
  let pat = person("pat@example.com", "member", true).await;
  let vic = person("vic@example.com", "viewer", false).await;
  let restrict = |user: Uuid, project: Uuid, role: &'static str| {
    let pool = &pool;
    async move {
      sqlx::query("INSERT INTO member_projects (org_id, user_id, project_id, role) VALUES ($1, $2, $3, $4)")
        .bind(org)
        .bind(user)
        .bind(project)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    }
  };
  restrict(pat, alpha, "admin").await;
  let key = |name: &'static str, role: &'static str, projects: Option<Vec<Uuid>>| {
    let pool = &pool;
    async move {
      sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO api_keys (org_id, name, prefix, token_hash, role, project_ids)
         VALUES ($1, $2, $2, sha256(convert_to($2, 'UTF8')), $3, $4) RETURNING id",
      )
      .bind(org)
      .bind(name)
      .bind(role)
      .bind(projects)
      .fetch_one(pool)
      .await
      .unwrap()
    }
  };
  let limited = key("limited", "member", Some(vec![beta, gone])).await;
  let everywhere = key("everywhere", "viewer", None).await;
  sqlx::query("DELETE FROM projects WHERE id = $1")
    .bind(gone)
    .execute(&pool)
    .await
    .unwrap();
  for (group, role, project) in [("platform", "admin", None), ("ops", "viewer", Some(beta))] {
    sqlx::query("INSERT INTO group_roles (org_id, group_name, role, project_id) VALUES ($1, $2, $3, $4)")
      .bind(org)
      .bind(group)
      .bind(role)
      .bind(project)
      .execute(&pool)
      .await
      .unwrap();
  }
  // What signing in through the provider made of the group's project role.
  let ops = person("ops@example.com", "viewer", true).await;
  restrict(ops, beta, "viewer").await;
  sqlx::query(
    "INSERT INTO sso_identities (org_id, subject, user_id, email, groups) VALUES ($1, 'idp-ops', $2, 'ops@example.com', '{ops}')",
  )
  .bind(org)
  .bind(ops)
  .execute(&pool)
  .await
  .unwrap();

  ferricheck_server::MIGRATOR.run(&pool).await.unwrap();

  let role_of = |user: Uuid| {
    let pool = &pool;
    async move {
      sqlx::query_scalar::<_, String>("SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2")
        .bind(org)
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
    }
  };
  let reach = |reach: access::Reach| match reach {
    access::Reach::Every(role) => vec![(Uuid::nil(), role.to_string())],
    access::Reach::Only { ids, roles, .. } => ids
      .into_iter()
      .zip(roles.into_iter().map(|role| role.to_string()))
      .collect(),
  };
  // The restricted member is a guest with the membership it had.
  assert_eq!(role_of(pat).await, "guest");
  assert_eq!(
    reach(access::person_reach(&pool, org, pat, Role::Guest).await.unwrap()),
    vec![(alpha, "admin".to_owned())]
  );
  // An unrestricted viewer views every project, as it did.
  assert_eq!(role_of(vic).await, "viewer");
  let mut both = vec![(alpha, "viewer".to_owned()), (beta, "viewer".to_owned())];
  both.sort();
  assert_eq!(
    reach(access::person_reach(&pool, org, vic, Role::Viewer).await.unwrap()),
    both
  );
  // The limited key is a guest key holding its role where it was limited
  // to, the deleted project dropped; the other key keeps its role.
  let roles: Vec<(String, String)> = sqlx::query_as("SELECT name, role FROM api_keys WHERE org_id = $1 ORDER BY name")
    .bind(org)
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(
    roles,
    vec![
      ("everywhere".to_owned(), "viewer".to_owned()),
      ("limited".to_owned(), "guest".to_owned())
    ]
  );
  assert_eq!(
    reach(access::key_reach(&pool, org, limited, Role::Guest).await.unwrap()),
    vec![(beta, "member".to_owned())]
  );
  assert_eq!(
    reach(access::key_reach(&pool, org, everywhere, Role::Viewer).await.unwrap()).len(),
    2
  );
  // The group's project role is the group's membership, reaching whoever is
  // in it; the organization-wide mapping stays a mapping.
  let groups: Vec<(String, String)> = sqlx::query_as("SELECT group_name, role FROM group_roles WHERE org_id = $1")
    .bind(org)
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(groups, vec![("platform".to_owned(), "admin".to_owned())]);
  let membership: (String, String) =
    sqlx::query_as("SELECT group_name, role FROM project_members WHERE project_id = $1 AND group_name IS NOT NULL")
      .bind(beta)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert_eq!(membership, ("ops".to_owned(), "viewer".to_owned()));
  assert_eq!(role_of(ops).await, "guest");
  assert_eq!(
    reach(access::person_reach(&pool, org, ops, Role::Guest).await.unwrap()),
    vec![(beta, "viewer".to_owned())]
  );
  let defaults: Vec<String> = sqlx::query_scalar("SELECT default_access FROM projects WHERE org_id = $1")
    .bind(org)
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(
    defaults,
    vec!["member", "member"],
    "every member keeps reaching every project"
  );
}

/// The MCP server lists only what a key's scopes let it call.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mcp_hides_tools_a_key_cannot_call(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "triage", "scopes": ["incidents:write"] }),
    )
    .await;
  let token = created.body["token"].as_str().unwrap();
  let tools = mcp_tools(&app, token).await;
  assert_eq!(
    tools,
    vec![
      "acknowledge_incident",
      "add_follow_up",
      "comment_on_incident",
      "diagnose_run",
      "get_incident",
      "get_incident_paging",
      "get_postmortem",
      "list_follow_ups",
      "list_incidents",
      "list_org_incidents",
      "list_organizations",
      "open_incident",
      "resolve_incident",
      "update_incident",
      "write_postmortem"
    ]
  );
  assert_eq!(mcp_tools(&app, "fck_not-a-key").await, Vec::<String>::new());
}

async fn mcp_tools(app: &TestApp, token: &str) -> Vec<String> {
  let rpc = |body: Value, session: Option<String>| {
    let mut request = Request::builder()
      .method(Method::POST)
      .uri("/mcp")
      .header("host", "ferricheck.example.com")
      .header("authorization", format!("Bearer {token}"))
      .header("content-type", "application/json")
      .header("accept", "application/json, text/event-stream");
    if let Some(session) = &session {
      request = request.header("mcp-session-id", session);
    }
    let request = request.body(Body::from(body.to_string())).unwrap();
    let router = app.router.clone();
    async move {
      let response = router.oneshot(request).await.unwrap();
      let session = response
        .headers()
        .get("mcp-session-id")
        .map(|v| v.to_str().unwrap().to_owned());
      let bytes = response.into_body().collect().await.unwrap().to_bytes();
      let text = String::from_utf8_lossy(&bytes).into_owned();
      let json = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .find_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
        .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or_default());
      (session, json)
    }
  };
  let (session, _) = rpc(
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
    None,
  )
  .await;
  rpc(
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    session.clone(),
  )
  .await;
  let (_, listed) = rpc(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }), session).await;
  let mut names: Vec<String> = listed["result"]["tools"]
    .as_array()
    .cloned()
    .unwrap_or_default()
    .iter()
    .map(|tool| tool["name"].as_str().unwrap().to_owned())
    .collect();
  names.sort();
  names
}

fn current_code(secret: &str, offset: i64) -> String {
  code_at(
    secret,
    ferricheck_server::totp::step_at(chrono::Utc::now().timestamp()) + offset,
  )
}

fn code_at(secret: &str, step: i64) -> String {
  let secret = data_encoding::BASE32_NOPAD.decode(secret.as_bytes()).unwrap();
  ferricheck_server::totp::code(&secret, step)
}

/// The time step of the last code the account accepted.
async fn last_step(app: &TestApp, email: &str) -> i64 {
  sqlx::query_scalar("SELECT totp_last_step FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
}

async fn login(app: &TestApp, email: &str) -> (StatusCode, HeaderMap, Value) {
  send(
    app,
    Method::POST,
    "/api/v1/auth/login",
    &[],
    None,
    Some(json!({ "email": email, "password": "correct horse battery" })),
  )
  .await
}

/// Turns on TOTP for the account behind `cookie`; returns the secret and
/// the recovery codes.
async fn enroll(app: &TestApp, cookie: &str) -> (String, Vec<String>) {
  let setup = app
    .post(
      "/api/v1/me/mfa/totp",
      cookie,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
  let secret = setup.body["secret"].as_str().unwrap().to_owned();
  let confirmed = app
    .post(
      "/api/v1/me/mfa/totp/confirm",
      cookie,
      json!({ "code": current_code(&secret, 0) }),
    )
    .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  let codes = confirmed.body["recoveryCodes"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c.as_str().unwrap().to_owned())
    .collect();
  (secret, codes)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn totp_guards_password_sign_in_and_refuses_replays(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (_, _, _) = login(&app, "salama@example.com").await;
  let (_, other_headers, _) = login(&app, "salama@example.com").await;
  let other_session = cookie_of(&other_headers, "fc_session").unwrap();

  let wrong_password = app
    .post("/api/v1/me/mfa/totp", &cookie, json!({ "password": "not my password" }))
    .await;
  assert_eq!(wrong_password.status, StatusCode::UNPROCESSABLE_ENTITY);
  let setup = app
    .post(
      "/api/v1/me/mfa/totp",
      &cookie,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  let secret = setup.body["secret"].as_str().unwrap().to_owned();
  assert!(
    setup.body["uri"]
      .as_str()
      .unwrap()
      .starts_with("otpauth://totp/ferricheck")
  );
  assert!(
    setup.body["qr"]
      .as_str()
      .unwrap()
      .starts_with("data:image/svg+xml;base64,")
  );
  let wrong = app
    .post("/api/v1/me/mfa/totp/confirm", &cookie, json!({ "code": "000000" }))
    .await;
  assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
  let confirmed = app
    .post(
      "/api/v1/me/mfa/totp/confirm",
      &cookie,
      json!({ "code": current_code(&secret, 0) }),
    )
    .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  let recovery: Vec<String> = confirmed.body["recoveryCodes"]
    .as_array()
    .unwrap()
    .iter()
    .map(|c| c.as_str().unwrap().to_owned())
    .collect();
  assert_eq!(recovery.len(), 10);
  assert_eq!(
    app.get("/api/v1/me", &other_session).await.status,
    StatusCode::UNAUTHORIZED,
    "turning it on signs out every other session"
  );
  assert_eq!(app.get("/api/v1/me", &cookie).await.status, StatusCode::OK);
  let again = app
    .post(
      "/api/v1/me/mfa/totp",
      &cookie,
      json!({ "password": "correct horse battery" }),
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT);

  // The password alone starts no session.
  let (status, headers, body) = login(&app, "salama@example.com").await;
  assert_eq!(status, StatusCode::ACCEPTED, "{body}");
  assert_eq!(body["mfaRequired"], true);
  assert!(cookie_of(&headers, "fc_session").is_none());
  let challenge = cookie_of(&headers, "fc_mfa").unwrap();
  let answer = |code: String, challenge: String| {
    let app = &app;
    async move {
      send(
        app,
        Method::POST,
        "/api/v1/auth/mfa",
        &[&challenge],
        None,
        Some(json!({ "code": code })),
      )
      .await
    }
  };
  let (status, _, _) = answer("123456".to_owned(), challenge.clone()).await;
  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
  // The code that turned TOTP on was used for its step, so it cannot sign
  // in while it is still valid.
  let confirmed_step = last_step(&app, "salama@example.com").await;
  let (status, _, body) = answer(code_at(&secret, confirmed_step), challenge.clone()).await;
  assert_eq!(
    status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "replayed within its window: {body}"
  );
  // The next step's code is within the allowed drift.
  let next = code_at(&secret, confirmed_step + 1);
  let (status, headers, body) = answer(next.clone(), challenge.clone()).await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let session = cookie_of(&headers, "fc_session").unwrap();
  assert_eq!(app.get("/api/v1/me", &session).await.status, StatusCode::OK);
  let (status, _, _) = answer(next.clone(), challenge.clone()).await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "a challenge is single use");

  // The same code is refused on a fresh challenge too.
  let (_, headers, _) = login(&app, "salama@example.com").await;
  let fresh = cookie_of(&headers, "fc_mfa").unwrap();
  let (status, _, _) = answer(next, fresh.clone()).await;
  assert_eq!(
    status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "replayed on another challenge"
  );
  // A recovery code signs in once.
  let (status, _, body) = answer(recovery[0].to_uppercase(), fresh.clone()).await;
  assert_eq!(status, StatusCode::OK, "{body}");
  let (_, headers, _) = login(&app, "salama@example.com").await;
  let (status, _, _) = answer(recovery[0].clone(), cookie_of(&headers, "fc_mfa").unwrap()).await;
  assert_eq!(
    status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "a recovery code is single use"
  );
  let mfa = app.get("/api/v1/me/mfa", &cookie).await;
  assert_eq!(mfa.body["recoveryCodesLeft"], 9);

  // Guessing ends the challenge.
  let (_, headers, _) = login(&app, "salama@example.com").await;
  let guessed = cookie_of(&headers, "fc_mfa").unwrap();
  for _ in 0..5 {
    answer("000000".to_owned(), guessed.clone()).await;
  }
  let (status, _, _) = answer(current_code(&secret, -1), guessed.clone()).await;
  assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
  let (status, _, _) = answer(current_code(&secret, -1), guessed).await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "gone after too many tries");

  // An expired challenge is refused, and so is a forged cookie.
  let (_, headers, _) = login(&app, "salama@example.com").await;
  let late = cookie_of(&headers, "fc_mfa").unwrap();
  sqlx::query("UPDATE mfa_challenges SET expires_at = now() - interval '1 second'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let (status, _, _) = answer(current_code(&secret, -1), late).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  let (status, _, _) = answer(current_code(&secret, -1), "fc_mfa=fcm_forged".to_owned()).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  // An organization that requires a second factor refuses members without one.
  let (dev, _) = join(&app, &org, "dev@example.com", "member").await;
  let required = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}"),
      Some(&cookie),
      Some(json!({ "requireMfa": true })),
    )
    .await;
  assert_eq!(required.status, StatusCode::OK, "{}", required.body);
  let blocked = app.get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &dev).await;
  assert_eq!(blocked.status, StatusCode::FORBIDDEN);
  assert_eq!(blocked.body["error"]["code"], "mfa_required");
  assert_eq!(
    app.get("/api/v1/me", &dev).await.status,
    StatusCode::OK,
    "the account still works"
  );
  enroll(&app, &dev).await;
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{org}/projects/web/checks"), &dev)
      .await
      .status,
    StatusCode::OK
  );
  let off = send(
    &app,
    Method::DELETE,
    "/api/v1/me/mfa/totp",
    &[&cookie],
    None,
    Some(json!({ "code": recovery[1] })),
  )
  .await;
  assert_eq!(off.0, StatusCode::CONFLICT, "the organization requires it: {}", off.2);
  // Only someone who has a second factor can require one.
  let (lone, lone_org) = app.signup("lone@example.com", "Lone").await;
  let refused = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{lone_org}"),
      Some(&lone),
      Some(json!({ "requireMfa": true })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
}

// A stand-in OpenID provider. -----------------------------------------------

mod issuer {
  use std::collections::HashMap;
  use std::sync::{Arc, Mutex, OnceLock};

  use axum::extract::{Form, State};
  use axum::http::{HeaderMap, StatusCode, header};
  use axum::response::{IntoResponse, Response};
  use axum::routing::{get, post};
  use axum::{Json, Router};
  use base64::Engine;
  use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
  use openidconnect::core::{
    CoreGenderClaim, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
    CoreRsaPrivateSigningKey,
  };
  use openidconnect::{
    AccessToken, AdditionalClaims, Audience, EndUserEmail, EndUserName, IdToken, IdTokenClaims, IssuerUrl,
    JsonWebKeyId, LocalizedClaim, Nonce, PrivateSigningKey, StandardClaims, SubjectIdentifier,
  };
  use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
  use serde::{Deserialize, Serialize};
  use serde_json::json;
  use sha2::{Digest, Sha256};

  pub const CLIENT_ID: &str = "ferricheck";
  pub const CLIENT_SECRET: &str = "issuer-client-secret";

  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  struct Groups {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    groups: Vec<String>,
  }

  impl AdditionalClaims for Groups {}

  /// What the provider will say about the person behind a code.
  #[derive(Debug, Clone)]
  pub struct Grant {
    pub nonce: String,
    pub challenge: String,
    pub subject: String,
    pub email: String,
    pub email_verified: Option<bool>,
    pub groups: Vec<String>,
    /// Overrides, to forge or spoil a token.
    pub audience: Option<String>,
    pub issuer: Option<String>,
    pub forged: bool,
  }

  impl Grant {
    pub fn new(nonce: &str, challenge: &str, subject: &str, email: &str) -> Self {
      Self {
        nonce: nonce.to_owned(),
        challenge: challenge.to_owned(),
        subject: subject.to_owned(),
        email: email.to_owned(),
        email_verified: Some(true),
        groups: Vec::new(),
        audience: None,
        issuer: None,
        forged: false,
      }
    }
  }

  #[derive(Clone)]
  struct Shared {
    url: String,
    redirect: String,
    grants: Arc<Mutex<HashMap<String, Grant>>>,
  }

  pub struct Issuer {
    pub url: String,
    grants: Arc<Mutex<HashMap<String, Grant>>>,
  }

  fn key(slot: &'static OnceLock<String>, id: &str) -> CoreRsaPrivateSigningKey {
    let pem = slot.get_or_init(|| {
      rsa::PrivateKey::new(&mut rand::rngs::SysRng, 2048)
        .unwrap()
        .to_pkcs1_pem(LineEnding::LF)
        .unwrap()
        .to_string()
    });
    CoreRsaPrivateSigningKey::from_pem(pem, Some(JsonWebKeyId::new(id.to_owned()))).unwrap()
  }

  fn signing_key() -> CoreRsaPrivateSigningKey {
    static PEM: OnceLock<String> = OnceLock::new();
    key(&PEM, "issuer")
  }

  /// A key the provider never published, under the same key id.
  fn forger_key() -> CoreRsaPrivateSigningKey {
    static PEM: OnceLock<String> = OnceLock::new();
    key(&PEM, "issuer")
  }

  impl Issuer {
    pub async fn start(redirect: &str) -> Self {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
      let url = format!("http://{}", listener.local_addr().unwrap());
      let grants = Arc::new(Mutex::new(HashMap::new()));
      let shared = Shared {
        url: url.clone(),
        redirect: redirect.to_owned(),
        grants: grants.clone(),
      };
      let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/token", post(token))
        .with_state(shared);
      tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
      Self { url, grants }
    }

    pub fn grant(&self, code: &str, grant: Grant) {
      self.grants.lock().unwrap().insert(code.to_owned(), grant);
    }
  }

  async fn discovery(State(shared): State<Shared>) -> Json<serde_json::Value> {
    let url = &shared.url;
    Json(json!({
      "issuer": url,
      "authorization_endpoint": format!("{url}/authorize"),
      "token_endpoint": format!("{url}/token"),
      "jwks_uri": format!("{url}/jwks"),
      "response_types_supported": ["code"],
      "subject_types_supported": ["public"],
      "id_token_signing_alg_values_supported": ["RS256"],
      "code_challenge_methods_supported": ["S256"],
    }))
  }

  async fn jwks() -> Json<CoreJsonWebKeySet> {
    Json(CoreJsonWebKeySet::new(vec![signing_key().as_verification_key()]))
  }

  fn refuse(error: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response()
  }

  /// The code exchange, checked as a provider would: client credentials,
  /// redirect URI, single-use code and the PKCE verifier.
  async fn token(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
  ) -> Response {
    let expected = format!("Basic {}", STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}")));
    if headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) != Some(expected.as_str()) {
      return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid_client" }))).into_response();
    }
    if form.get("grant_type").map(String::as_str) != Some("authorization_code")
      || form.get("redirect_uri") != Some(&shared.redirect)
    {
      return refuse("invalid_request");
    }
    let Some(grant) = form
      .get("code")
      .and_then(|code| shared.grants.lock().unwrap().remove(code))
    else {
      return refuse("invalid_grant");
    };
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    if URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != grant.challenge {
      return refuse("invalid_grant");
    }
    let now = chrono::Utc::now();
    let claims = IdTokenClaims::new(
      IssuerUrl::new(grant.issuer.clone().unwrap_or_else(|| shared.url.clone())).unwrap(),
      vec![Audience::new(
        grant.audience.clone().unwrap_or_else(|| CLIENT_ID.to_owned()),
      )],
      now + chrono::Duration::minutes(5),
      now,
      StandardClaims::<CoreGenderClaim>::new(SubjectIdentifier::new(grant.subject.clone()))
        .set_email(Some(EndUserEmail::new(grant.email.clone())))
        .set_email_verified(grant.email_verified)
        .set_name(Some(LocalizedClaim::from(EndUserName::new(
          "Salama Ashoush".to_owned(),
        )))),
      Groups {
        groups: grant.groups.clone(),
      },
    )
    .set_nonce(Some(Nonce::new(grant.nonce.clone())));
    let access = AccessToken::new("issuer-access-token".to_owned());
    let key = if grant.forged { forger_key() } else { signing_key() };
    let id_token = IdToken::<Groups, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>::new(
      claims,
      &key,
      CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
      Some(&access),
      None,
    )
    .unwrap();
    Json(json!({
      "access_token": access.secret(),
      "token_type": "Bearer",
      "expires_in": 300,
      "id_token": id_token.to_string(),
    }))
    .into_response()
  }
}

/// A nameserver answering TXT queries from a table; nothing else.
async fn nameserver(records: Arc<std::sync::Mutex<HashMap<String, String>>>) -> SocketAddr {
  use hickory_resolver::proto::op::Message;
  use hickory_resolver::proto::rr::rdata::TXT;
  use hickory_resolver::proto::rr::{RData, Record};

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
        if let Some(value) = records.lock().unwrap().get(&name) {
          response.add_answer(Record::from_rdata(
            query.name().clone(),
            60,
            RData::TXT(TXT::try_new(std::iter::once(value.as_bytes())).unwrap()),
          ));
        }
      }
      let _ = socket.send_to(&response.to_vec().unwrap(), peer).await;
    }
  });
  address
}

const CALLBACK: &str = "http://localhost:3000/api/v1/auth/sso/callback";

/// Spoils a token the provider is about to mint.
type Spoil = fn(&mut issuer::Grant);

/// A sign-in started through ferricheck: the browser cookie, the state, and
/// the nonce and PKCE challenge the provider would be asked to bind.
struct Started {
  browser: String,
  state: String,
  nonce: String,
  challenge: String,
}

async fn start_sso(app: &TestApp, org: &str) -> Started {
  let (status, headers, body) = send(
    app,
    Method::GET,
    &format!("/api/v1/auth/sso/{org}/start?redirect=/acme&email=dana%40acme.example"),
    &[],
    None,
    None,
  )
  .await;
  assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
  let to = url::Url::parse(&location(&headers)).unwrap();
  let query: HashMap<String, String> = to.query_pairs().into_owned().collect();
  assert_eq!(query["response_type"], "code");
  assert_eq!(query["code_challenge_method"], "S256");
  assert_eq!(query["redirect_uri"], CALLBACK);
  assert_eq!(query["login_hint"], "dana@acme.example");
  assert!(query["scope"].split(' ').any(|s| s == "openid"));
  Started {
    browser: cookie_of(&headers, "fc_sso").unwrap(),
    state: query["state"].clone(),
    nonce: query["nonce"].clone(),
    challenge: query["code_challenge"].clone(),
  }
}

/// Where the callback sends the browser, and the session it set if any.
async fn finish_sso(app: &TestApp, started: &Started, code: &str) -> (String, Option<String>) {
  let (status, headers, _) = send(
    app,
    Method::GET,
    &format!("/api/v1/auth/sso/callback?code={code}&state={}", started.state),
    &[&started.browser],
    None,
    None,
  )
  .await;
  assert_eq!(status, StatusCode::SEE_OTHER);
  (location(&headers), cookie_of(&headers, "fc_session"))
}

fn refused(location: &str) -> String {
  assert!(
    location.contains("/login?error="),
    "expected a refusal, went to {location}"
  );
  url::Url::parse(location)
    .unwrap()
    .query_pairs()
    .find(|(k, _)| k == "error")
    .map_or_default(|(_, v)| v.into_owned())
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sso_signs_in_through_the_organizations_provider_and_refuses_forgeries(pool: PgPool) {
  let records = Arc::new(std::sync::Mutex::new(HashMap::new()));
  let resolver = nameserver(records.clone()).await;
  let app = TestApp::with(pool, |config| config.dns_resolver = Some(resolver.to_string()));
  let issuer = issuer::Issuer::start(CALLBACK).await;
  let (owner, org) = app.signup("owner@acme.example", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let base = format!("/api/v1/orgs/{org}");

  // Prove the domain over DNS.
  let claimed = app
    .post(&format!("{base}/domains"), &owner, json!({ "domain": "Acme.Example" }))
    .await;
  assert_eq!(claimed.status, StatusCode::CREATED, "{}", claimed.body);
  assert_eq!(claimed.body["domain"], "acme.example");
  let domain_id = claimed.body["id"].as_str().unwrap().to_owned();
  let verify = format!("{base}/domains/{domain_id}/verify");
  assert_eq!(
    app.post(&verify, &owner, json!({})).await.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "no record yet"
  );
  records.lock().unwrap().insert(
    claimed.body["recordName"].as_str().unwrap().to_owned(),
    "ferricheck-domain-verification=somebody-elses-token".to_owned(),
  );
  assert_eq!(
    app.post(&verify, &owner, json!({})).await.status,
    StatusCode::UNPROCESSABLE_ENTITY
  );
  records.lock().unwrap().insert(
    claimed.body["recordName"].as_str().unwrap().to_owned(),
    claimed.body["recordValue"].as_str().unwrap().to_owned(),
  );
  let verified = app.post(&verify, &owner, json!({})).await;
  assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
  assert!(verified.body["verifiedAt"].is_string());
  // Nobody else can prove the same domain now.
  let (rival, rival_org) = app.signup("rival@example.com", "Rival").await;
  let rival_claim = app
    .post(
      &format!("/api/v1/orgs/{rival_org}/domains"),
      &rival,
      json!({ "domain": "acme.example" }),
    )
    .await;
  let rival_verify = format!(
    "/api/v1/orgs/{rival_org}/domains/{}/verify",
    rival_claim.body["id"].as_str().unwrap()
  );
  records.lock().unwrap().insert(
    rival_claim.body["recordName"].as_str().unwrap().to_owned(),
    rival_claim.body["recordValue"].as_str().unwrap().to_owned(),
  );
  assert_eq!(
    app.post(&rival_verify, &rival, json!({})).await.status,
    StatusCode::CONFLICT
  );

  // Configure the provider; discovery runs when it is turned on.
  let broken = app
    .request(
      Method::PUT,
      &format!("{base}/sso"),
      Some(&owner),
      Some(
        json!({ "issuer": format!("{}/wrong", issuer.url), "clientId": issuer::CLIENT_ID,
                   "clientSecret": issuer::CLIENT_SECRET, "enabled": true }),
      ),
    )
    .await;
  assert_eq!(broken.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", broken.body);
  let configured = app
    .request(
      Method::PUT,
      &format!("{base}/sso"),
      Some(&owner),
      Some(
        json!({ "issuer": issuer.url, "clientId": issuer::CLIENT_ID, "clientSecret": issuer::CLIENT_SECRET,
                   "enabled": true, "defaultRole": "viewer" }),
      ),
    )
    .await;
  assert_eq!(configured.status, StatusCode::OK, "{}", configured.body);
  assert_eq!(configured.body["callbackUrl"], CALLBACK);
  assert!(
    !configured.body.to_string().contains(issuer::CLIENT_SECRET),
    "the secret never comes back"
  );
  let sealed: Vec<u8> = sqlx::query_scalar("SELECT client_secret FROM sso_connections")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(
    !String::from_utf8_lossy(&sealed).contains(issuer::CLIENT_SECRET),
    "stored sealed"
  );

  // The login page finds the provider by the address's domain.
  let found = app
    .request(
      Method::POST,
      "/api/v1/auth/sso/discover",
      None,
      Some(json!({ "email": "Dana@Acme.Example", "redirect": "/acme" })),
    )
    .await;
  assert_eq!(found.status, StatusCode::OK, "{}", found.body);
  assert!(
    found.body["url"]
      .as_str()
      .unwrap()
      .starts_with(&format!("/api/v1/auth/sso/{org}/start?"))
  );
  let unknown = app
    .request(
      Method::POST,
      "/api/v1/auth/sso/discover",
      None,
      Some(json!({ "email": "dana@gmail.example" })),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::NOT_FOUND);

  // A first sign-in makes the account and the membership in the default role.
  let first = start_sso(&app, &org).await;
  let mut grant = issuer::Grant::new(&first.nonce, &first.challenge, "idp-dana", "dana@acme.example");
  grant.groups = vec!["everyone".to_owned()];
  issuer.grant("code-1", grant);
  let (to, session) = finish_sso(&app, &first, "code-1").await;
  assert_eq!(to, "http://localhost:3000/acme");
  let session = session.unwrap();
  let me = app.get("/api/v1/me", &session).await;
  assert_eq!(me.body["user"]["email"], "dana@acme.example");
  assert_eq!(me.body["user"]["emailVerified"], true);
  assert_eq!(me.body["organizations"][0]["role"], "viewer");
  let method: String = sqlx::query_scalar(
    "SELECT method FROM sessions WHERE user_id = (SELECT id FROM users WHERE email = 'dana@acme.example')",
  )
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(method, "sso");

  // The same callback again: the state was used.
  let (to, session) = finish_sso(&app, &first, "code-1").await;
  assert!(session.is_none());
  assert!(refused(&to).contains("already used"), "{to}");

  // A state nobody issued.
  let forged = Started {
    state: "forged-state".to_owned(),
    ..start_sso(&app, &org).await
  };
  let (to, session) = finish_sso(&app, &forged, "code-x").await;
  assert!(session.is_none());
  assert!(refused(&to).contains("expired or was already used"), "{to}");

  // An expired state.
  let late = start_sso(&app, &org).await;
  sqlx::query("UPDATE sso_logins SET expires_at = now() - interval '1 second' WHERE used_at IS NULL")
    .execute(&app.state.db)
    .await
    .unwrap();
  issuer.grant(
    "code-late",
    issuer::Grant::new(&late.nonce, &late.challenge, "idp-dana", "dana@acme.example"),
  );
  let (to, session) = finish_sso(&app, &late, "code-late").await;
  assert!(session.is_none());
  assert!(refused(&to).contains("expired"), "{to}");

  // A callback from another browser (login CSRF): no cookie, or the wrong one.
  for browser in ["", "fc_sso=someone-elses-browser"] {
    let started = start_sso(&app, &org).await;
    issuer.grant(
      "code-csrf",
      issuer::Grant::new(&started.nonce, &started.challenge, "idp-dana", "dana@acme.example"),
    );
    let other = Started {
      browser: browser.to_owned(),
      ..started
    };
    let (to, session) = finish_sso(&app, &other, "code-csrf").await;
    assert!(session.is_none());
    assert!(refused(&to).contains("another browser"), "{to}");
  }

  // A replayed nonce: a token minted for an earlier sign-in.
  let replay = start_sso(&app, &org).await;
  issuer.grant(
    "code-replay",
    issuer::Grant::new(&first.nonce, &replay.challenge, "idp-dana", "dana@acme.example"),
  );
  let (to, session) = finish_sso(&app, &replay, "code-replay").await;
  assert!(session.is_none());
  assert!(refused(&to).to_lowercase().contains("nonce"), "{to}");

  // A code redeemed without the verifier this sign-in made (PKCE).
  let pkce = start_sso(&app, &org).await;
  issuer.grant(
    "code-pkce",
    issuer::Grant::new(&pkce.nonce, "a-different-challenge", "idp-dana", "dana@acme.example"),
  );
  let (to, session) = finish_sso(&app, &pkce, "code-pkce").await;
  assert!(session.is_none());
  assert!(refused(&to).contains("did not accept"), "{to}");

  // Tokens for someone else, from someone else, or signed by someone else.
  let spoilers: [(&str, Spoil); 5] = [
    ("audience", |g| g.audience = Some("another-client".to_owned())),
    ("issuer", |g| g.issuer = Some("https://evil.example".to_owned())),
    ("signature", |g| g.forged = true),
    ("verified", |g| g.email_verified = Some(false)),
    ("domain", |g| g.email = "eve@evil.example".to_owned()),
  ];
  for (what, spoil) in spoilers {
    let started = start_sso(&app, &org).await;
    let mut grant = issuer::Grant::new(
      &started.nonce,
      &started.challenge,
      &format!("idp-{what}"),
      "dana@acme.example",
    );
    spoil(&mut grant);
    issuer.grant(&format!("code-{what}"), grant);
    let (to, session) = finish_sso(&app, &started, &format!("code-{what}")).await;
    assert!(session.is_none(), "a token with a bad {what} signed someone in");
    refused(&to);
  }
  let eve: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE email = 'eve@evil.example'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(eve, 0, "no account for an address outside the verified domains");

  // Groups map to an organization role, or hold memberships in projects,
  // which leave a member in no other group a guest.
  let alpha = app.project(&owner, &org).await;
  let mapped = app
    .post(
      &format!("{base}/group-roles"),
      &owner,
      json!({ "groupName": "platform", "role": "admin" }),
    )
    .await;
  assert_eq!(mapped.status, StatusCode::CREATED, "{}", mapped.body);
  let ops = app
    .request(
      Method::PUT,
      &format!("{base}/projects/{alpha}/members"),
      Some(&owner),
      Some(json!({ "groupName": "ops", "role": "member" })),
    )
    .await;
  assert_eq!(ops.status, StatusCode::NO_CONTENT, "{}", ops.body);
  let cross = app
    .post(
      &format!("{base}/group-roles"),
      &owner,
      json!({ "groupName": "x", "role": "owner" }),
    )
    .await;
  assert_eq!(
    cross.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "owners are made by hand"
  );
  let sign_in = |subject: &'static str, email: &'static str, groups: Vec<&'static str>| {
    let app = &app;
    let issuer = &issuer;
    let org = org.clone();
    async move {
      let started = start_sso(app, &org).await;
      let mut grant = issuer::Grant::new(&started.nonce, &started.challenge, subject, email);
      grant.groups = groups.into_iter().map(str::to_owned).collect();
      let code = format!("code-{subject}-{}", Uuid::now_v7());
      issuer.grant(&code, grant);
      finish_sso(app, &started, &code).await.1.unwrap()
    }
  };
  let dana = sign_in("idp-dana", "dana@acme.example", vec!["platform"]).await;
  assert_eq!(
    app.get("/api/v1/me", &dana).await.body["organizations"][0]["role"],
    "admin"
  );
  let dana = sign_in("idp-dana", "dana@acme.example", vec!["ops"]).await;
  let org_view = app.get(&base, &dana).await;
  assert_eq!(org_view.body["role"], "guest", "{}", org_view.body);
  let projects = app.get(&format!("{base}/projects"), &dana).await;
  assert_eq!(ids(&projects.body), vec![alpha.clone()]);
  assert_eq!(projects.body["items"][0]["role"], "member", "through the group");
  let dana = sign_in("idp-dana", "dana@acme.example", vec![]).await;
  let org_view = app.get(&base, &dana).await;
  assert_eq!(org_view.body["role"], "viewer", "the default role, with no groups");

  // An account with no password sets up TOTP only from a fresh sign-in.
  let setup = app.post("/api/v1/me/mfa/totp", &dana, json!({})).await;
  assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
  sqlx::query("UPDATE sessions SET created_at = now() - interval '1 hour'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let stale = app.post("/api/v1/me/mfa/totp", &dana, json!({})).await;
  assert_eq!(stale.status, StatusCode::FORBIDDEN, "{}", stale.body);

  // An existing account with the address links on first sign-in, keeping
  // what it has when its address was proven.
  let (lee_before, _) = app.signup("lee@acme.example", "Lee's").await;
  verify_address(&app, "lee@acme.example").await;
  let lee = sign_in("idp-lee", "lee@acme.example", vec![]).await;
  assert_eq!(
    app.get("/api/v1/me", &lee).await.body["user"]["email"],
    "lee@acme.example"
  );
  assert_eq!(
    app.get("/api/v1/me", &lee_before).await.status,
    StatusCode::OK,
    "a verified account keeps its sessions"
  );
  let (status, _, body) = login(&app, "lee@acme.example").await;
  assert_eq!(status, StatusCode::OK, "and its password: {body}");

  // An account whose address was never proven may have been made by anyone,
  // so linking it ends everything its maker set up.
  let (pat_before, pat_org) = app.signup("pat@acme.example", "Pat's").await;
  enroll(&app, &pat_before).await;
  let pat_key = app
    .post(
      &format!("/api/v1/orgs/{pat_org}/api-keys"),
      &pat_before,
      json!({ "name": "pat's", "scopes": ["checks:read"] }),
    )
    .await
    .body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let pat = sign_in("idp-pat", "pat@acme.example", vec![]).await;
  assert_eq!(
    app.get("/api/v1/me", &pat_before).await.status,
    StatusCode::UNAUTHORIZED,
    "the maker's session ended"
  );
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{pat_org}/projects/web/checks"), &pat_key)
      .await
      .status,
    StatusCode::UNAUTHORIZED,
    "the maker's key is revoked"
  );
  let (status, _, _) = login(&app, "pat@acme.example").await;
  assert_eq!(status, StatusCode::UNAUTHORIZED, "the maker's password is gone");
  let me = app.get("/api/v1/me", &pat).await;
  assert_eq!(me.body["user"]["hasPassword"], false);
  assert_eq!(me.body["user"]["emailVerified"], true);
  let mfa = app.get("/api/v1/me/mfa", &pat).await;
  assert_eq!(mfa.body["enabled"], false, "the maker's authenticator is gone");
  assert_eq!(mfa.body["recoveryCodesLeft"], 0);
  let claimed: i64 =
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.unproven_account_claimed'")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert!(claimed > 0, "the claim is audited");

  // Requiring SSO closes passwords to the domain, except for the owners.
  let required = app
    .request(
      Method::PUT,
      &format!("{base}/sso"),
      Some(&owner),
      Some(
        json!({ "issuer": issuer.url, "clientId": issuer::CLIENT_ID, "enabled": true, "requireSso": true,
                   "defaultRole": "viewer" }),
      ),
    )
    .await;
  assert_eq!(
    required.status,
    StatusCode::OK,
    "the stored secret stays: {}",
    required.body
  );
  let (status, _, body) = login(&app, "lee@acme.example").await;
  assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
  assert_eq!(body["error"]["code"], "sso_required");
  let (status, _, body) = login(&app, "owner@acme.example").await;
  assert_eq!(status, StatusCode::OK, "owners keep a way in: {body}");
  let signup = app
    .request(
      Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "New", "email": "new@acme.example", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(signup.body["error"]["code"], "sso_required", "{}", signup.body);
  let (status, _, _) = login(&app, "rival@example.com").await;
  assert_eq!(status, StatusCode::OK, "other domains are untouched");
  let removed = app
    .request(
      Method::DELETE,
      &format!("{base}/domains/{domain_id}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(
    removed.status,
    StatusCode::CONFLICT,
    "the last verified domain while SSO is required"
  );

  // Without just-in-time provisioning, strangers are turned away.
  let strict = app
    .request(
      Method::PUT,
      &format!("{base}/sso"),
      Some(&owner),
      Some(json!({ "issuer": issuer.url, "clientId": issuer::CLIENT_ID, "enabled": true, "jit": false })),
    )
    .await;
  assert_eq!(strict.status, StatusCode::OK, "{}", strict.body);
  let started = start_sso(&app, &org).await;
  issuer.grant(
    "code-new",
    issuer::Grant::new(&started.nonce, &started.challenge, "idp-new", "new@acme.example"),
  );
  let (to, session) = finish_sso(&app, &started, "code-new").await;
  assert!(session.is_none());
  assert!(refused(&to).contains("no account"), "{to}");

  // An SSO session from the organization's provider satisfies its MFA policy.
  enroll(&app, &owner).await;
  let policy = app
    .request(Method::PATCH, &base, Some(&owner), Some(json!({ "requireMfa": true })))
    .await;
  assert_eq!(policy.status, StatusCode::OK, "{}", policy.body);
  assert_eq!(
    app.get(&format!("{base}/projects/web/checks"), &dana).await.status,
    StatusCode::OK
  );

  // Elsewhere it vouches for nothing, and having TOTP on is not presenting
  // it: only a session in which a code was given meets another
  // organization's requirement.
  let rival_checks = format!("/api/v1/orgs/{rival_org}/projects/web/checks");
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'member' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'dana@acme.example'",
  )
  .bind(&rival_org)
  .execute(&app.state.db)
  .await
  .unwrap();
  enroll(&app, &rival).await;
  let rival_policy = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{rival_org}"),
      Some(&rival),
      Some(json!({ "requireMfa": true })),
    )
    .await;
  assert_eq!(rival_policy.status, StatusCode::OK, "{}", rival_policy.body);
  let enrolling = sign_in("idp-dana", "dana@acme.example", vec![]).await;
  enroll(&app, &enrolling).await;
  assert_eq!(
    app.get(&rival_checks, &enrolling).await.status,
    StatusCode::OK,
    "the code that turned TOTP on was given in this session"
  );
  let sso_only = sign_in("idp-dana", "dana@acme.example", vec![]).await;
  let refused = app.get(&rival_checks, &sso_only).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert_eq!(refused.body["error"]["code"], "mfa_required");
  assert_eq!(
    app.get(&format!("{base}/projects/web/checks"), &sso_only).await.status,
    StatusCode::OK,
    "its own provider still vouches for it"
  );

  // Only admins see or change the configuration.
  let (member, _) = join(&app, &org, "mo@example.com", "member").await;
  enroll(&app, &member).await;
  assert_eq!(
    app.get(&format!("{base}/sso"), &member).await.status,
    StatusCode::FORBIDDEN
  );
  let audit = app.get(&format!("{base}/audit"), &owner).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["action"].as_str().unwrap())
    .collect();
  for action in ["sso.updated", "domain.verified", "sso.signed_in", "member.joined"] {
    assert!(actions.contains(&action), "{action} missing from {actions:?}");
  }
}

// SCIM. ----------------------------------------------------------------------

async fn scim(app: &TestApp, method: Method, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
  let (status, headers, body) = send(app, method, path, &[], Some(token), body).await;
  if status != StatusCode::NO_CONTENT {
    assert_eq!(
      headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
      Some("application/scim+json"),
      "{path}"
    );
  }
  (status, body)
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn scim_provisions_members_and_deprovisioning_cuts_them_off(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool));
  let (owner, org) = app.signup("owner@acme.example", "Acme").await;
  let acme = org_id(&app, &org).await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE id = $1")
    .bind(acme)
    .execute(&app.state.db)
    .await
    .unwrap();
  let base = format!("/api/v1/orgs/{org}");
  sqlx::query("INSERT INTO org_domains (org_id, domain, token, verified_at) VALUES ($1, 'acme.example', 't', now())")
    .bind(acme)
    .execute(&app.state.db)
    .await
    .unwrap();
  let created = app
    .post(&format!("{base}/scim-tokens"), &owner, json!({ "name": "Okta" }))
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["baseUrl"], "http://localhost:3000/scim/v2");
  let token = created.body["secret"].as_str().unwrap().to_owned();
  let users = "/scim/v2/Users";

  // Without a valid token there is nothing.
  for bad in ["fcscim_nope", "fck_not-a-scim-token"] {
    let (status, body) = scim(&app, Method::GET, users, bad, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["schemas"][0], "urn:ietf:params:scim:api:messages:2.0:Error");
  }
  let (status, config) = scim(&app, Method::GET, "/scim/v2/ServiceProviderConfig", &token, None).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(config["patch"]["supported"], true);

  // Addresses outside the verified domains are refused.
  let (status, body) = scim(
    &app,
    Method::POST,
    users,
    &token,
    Some(json!({ "userName": "eve@evil.example" })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

  // An existing account joins; a new address gets an account. Kim proved
  // her address, so her account joins as it is.
  let (kim_password, kim_org) = app.signup("kim@acme.example", "Kim's").await;
  verify_address(&app, "kim@acme.example").await;
  let (status, kim) = scim(
    &app,
    Method::POST,
    users,
    &token,
    Some(
      json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": "kim@acme.example",
                 "externalId": "okta-kim", "name": { "givenName": "Kim", "familyName": "Lee" }, "active": true }),
    ),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{kim}");
  let kim_id = kim["id"].as_str().unwrap().to_owned();
  assert_eq!(kim["active"], true);
  let (status, sam) = scim(
    &app,
    Method::POST,
    users,
    &token,
    Some(json!({ "userName": "sam@acme.example" })),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{sam}");
  let (status, _) = scim(
    &app,
    Method::POST,
    users,
    &token,
    Some(json!({ "userName": "kim@acme.example" })),
  )
  .await;
  assert_eq!(status, StatusCode::CONFLICT);
  let (_, found) = scim(
    &app,
    Method::GET,
    &format!("{users}?filter=userName%20eq%20%22KIM@acme.example%22"),
    &token,
    None,
  )
  .await;
  assert_eq!(found["totalResults"], 1, "{found}");
  assert_eq!(found["Resources"][0]["externalId"], "okta-kim");
  let (_, all) = scim(
    &app,
    Method::GET,
    &format!("{users}?startIndex=2&count=1"),
    &token,
    None,
  )
  .await;
  assert_eq!(
    (all["totalResults"].clone(), all["itemsPerPage"].clone()),
    (json!(3), json!(1))
  );

  // An account whose address was never proven is claimed as it joins.
  let (rae_before, _) = app.signup("rae@acme.example", "Rae's").await;
  let (status, rae) = scim(
    &app,
    Method::POST,
    users,
    &token,
    Some(json!({ "userName": "rae@acme.example" })),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{rae}");
  assert_eq!(
    app.get("/api/v1/me", &rae_before).await.status,
    StatusCode::UNAUTHORIZED
  );
  let (status, _, _) = login(&app, "rae@acme.example").await;
  assert_eq!(status, StatusCode::UNAUTHORIZED, "the maker's password is gone");
  let (status, _) = scim(
    &app,
    Method::GET,
    &format!("{users}?filter=title%20co%20%22x%22"),
    &token,
    None,
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  // Groups map to roles as the organization says.
  app
    .post(
      &format!("{base}/group-roles"),
      &owner,
      json!({ "groupName": "Platform", "role": "admin" }),
    )
    .await;
  let (status, group) = scim(
    &app,
    Method::POST,
    "/scim/v2/Groups",
    &token,
    Some(json!({ "displayName": "Platform", "members": [{ "value": kim_id }, { "value": Uuid::now_v7() }] })),
  )
  .await;
  assert_eq!(status, StatusCode::CREATED, "{group}");
  assert_eq!(group["members"].as_array().unwrap().len(), 1, "strangers are skipped");
  let group_id = group["id"].as_str().unwrap().to_owned();
  let role = |user: &str| {
    let app = &app;
    let user: Uuid = user.parse().unwrap();
    async move {
      sqlx::query_scalar::<_, String>("SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2")
        .bind(acme)
        .bind(user)
        .fetch_one(&app.state.db)
        .await
        .unwrap()
    }
  };
  assert_eq!(role(&kim_id).await, "admin");
  let (status, _) = scim(
    &app,
    Method::PATCH,
    &format!("/scim/v2/Groups/{group_id}"),
    &token,
    Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                 "Operations": [{ "op": "add", "path": "members", "value": [{ "value": sam["id"] }] },
                                { "op": "remove", "path": format!("members[value eq \"{kim_id}\"]") }] })),
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(role(&kim_id).await, "member", "back to the default role");
  assert_eq!(role(sam["id"].as_str().unwrap()).await, "admin");

  // Kim signs in with a password and makes an API key.
  let kim_session = kim_password;
  sqlx::query("UPDATE memberships SET role = 'admin' WHERE user_id = $1")
    .bind(kim_id.parse::<Uuid>().unwrap())
    .execute(&app.state.db)
    .await
    .unwrap();
  let key = app
    .post(
      &format!("{base}/api-keys"),
      &kim_session,
      json!({ "name": "kim's", "scopes": ["checks:read"] }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let kim_key = key.body["token"].as_str().unwrap().to_owned();
  let owners_key = app
    .post(
      &format!("{base}/api-keys"),
      &owner,
      json!({ "name": "owner's", "scopes": ["checks:read"] }),
    )
    .await
    .body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  assert_eq!(
    app.get(&format!("{base}/projects/web/checks"), &kim_key).await.status,
    StatusCode::OK
  );

  // Deactivation (as Entra sends it) revokes Kim's keys here and refuses
  // her here at once, the event stream too, but leaves her signed in to
  // her other organizations.
  let request = Request::builder()
    .uri(format!("{base}/events"))
    .header(header::COOKIE, &kim_session)
    .body(Body::empty())
    .unwrap();
  let stream = app.router.clone().oneshot(request).await.unwrap();
  assert_eq!(stream.status(), StatusCode::OK);
  let mut stream = stream.into_body();
  tokio::time::sleep(std::time::Duration::from_millis(500)).await;
  let (status, deactivated) = scim(
    &app,
    Method::PATCH,
    &format!("{users}/{kim_id}"),
    &token,
    Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                 "Operations": [{ "op": "Replace", "path": "active", "value": "False" }] })),
  )
  .await;
  assert_eq!(status, StatusCode::OK, "{deactivated}");
  assert_eq!(deactivated["active"], false);
  assert!(ends(&mut stream).await, "the event stream ended");
  assert_eq!(app.get(&base, &kim_session).await.status, StatusCode::NOT_FOUND);
  assert_eq!(
    app
      .get(&format!("{base}/projects/web/checks"), &kim_session)
      .await
      .status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{kim_org}/projects/web/checks"), &kim_session)
      .await
      .status,
    StatusCode::OK,
    "her own organization is untouched"
  );
  assert_eq!(
    app.get(&format!("{base}/projects/web/checks"), &kim_key).await.status,
    StatusCode::UNAUTHORIZED
  );
  assert_eq!(
    app
      .get(&format!("{base}/projects/web/checks"), &owners_key)
      .await
      .status,
    StatusCode::OK,
    "other people's keys stay"
  );
  let (status, headers, _) = login(&app, "kim@acme.example").await;
  assert_eq!(status, StatusCode::OK);
  let kim_again = cookie_of(&headers, "fc_session").unwrap();
  assert_eq!(
    app.get(&base, &kim_again).await.status,
    StatusCode::NOT_FOUND,
    "a suspended member reaches nothing"
  );
  let members = app.get(&format!("{base}/members"), &owner).await;
  assert!(
    members.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .any(|m| m["email"] == "kim@acme.example" && m["suspended"] == true),
    "{}",
    members.body
  );
  let (status, active) = scim(
    &app,
    Method::PUT,
    &format!("{users}/{kim_id}"),
    &token,
    Some(json!({ "userName": "kim@acme.example", "displayName": "Kim Lee", "active": true })),
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(active["active"], true);
  assert_eq!(active["displayName"], "Kim Lee");
  assert_eq!(app.get(&base, &kim_again).await.status, StatusCode::OK);

  // Renaming an account to an address the organization does not own is refused.
  let (status, _) = scim(
    &app,
    Method::PATCH,
    &format!("{users}/{kim_id}"),
    &token,
    Some(json!({ "Operations": [{ "op": "replace", "path": "userName", "value": "kim@evil.example" }] })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  // Deleting removes the membership, not the account.
  let (status, _) = scim(&app, Method::DELETE, &format!("{users}/{kim_id}"), &token, None).await;
  assert_eq!(status, StatusCode::NO_CONTENT);
  let (status, _) = scim(&app, Method::GET, &format!("{users}/{kim_id}"), &token, None).await;
  assert_eq!(status, StatusCode::NOT_FOUND);
  assert_eq!(
    app.get(&base, &kim_again).await.status,
    StatusCode::NOT_FOUND,
    "no longer a member"
  );
  assert_eq!(
    app.get("/api/v1/me", &kim_again).await.status,
    StatusCode::OK,
    "still signed in"
  );
  let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE email = 'kim@acme.example'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(accounts, 1);

  // The last owner cannot be deprovisioned.
  let owner_id: String = sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE email = 'owner@acme.example'")
    .fetch_one(&app.state.db)
    .await
    .unwrap()
    .to_string();
  let (status, _) = scim(&app, Method::DELETE, &format!("{users}/{owner_id}"), &token, None).await;
  assert_eq!(status, StatusCode::CONFLICT);

  // A token cannot outrank whoever made it: an admin's changes no owner,
  // least of all the address a password reset goes to.
  let (admin, _) = join(&app, &org, "ada@acme.example", "admin").await;
  let admins_token = app
    .post(&format!("{base}/scim-tokens"), &admin, json!({ "name": "Entra" }))
    .await
    .body["secret"]
    .as_str()
    .unwrap()
    .to_owned();
  let owner_user = format!("{users}/{owner_id}");
  for operation in [
    json!({ "op": "replace", "path": "userName", "value": "taken@acme.example" }),
    json!({ "op": "replace", "path": "displayName", "value": "Not Salama" }),
    json!({ "op": "replace", "path": "active", "value": false }),
  ] {
    let (status, body) = scim(
      &app,
      Method::PATCH,
      &owner_user,
      &admins_token,
      Some(json!({ "Operations": [operation] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
  }
  let (status, _) = scim(
    &app,
    Method::PUT,
    &owner_user,
    &admins_token,
    Some(json!({ "userName": "taken@acme.example" })),
  )
  .await;
  assert_eq!(status, StatusCode::FORBIDDEN);
  let (status, _) = scim(&app, Method::DELETE, &owner_user, &admins_token, None).await;
  assert_eq!(status, StatusCode::FORBIDDEN);
  let (_, owner_now) = scim(&app, Method::GET, &owner_user, &admins_token, None).await;
  assert_eq!(owner_now["userName"], "owner@acme.example");
  assert_eq!(owner_now["active"], true);
  let (status, renamed) = scim(
    &app,
    Method::PATCH,
    &owner_user,
    &token,
    Some(json!({ "Operations": [{ "op": "replace", "path": "displayName", "value": "Salama" }] })),
  )
  .await;
  assert_eq!(status, StatusCode::OK, "an owner's token may: {renamed}");

  // Nor does a token reach a member whose address is outside the verified
  // domains.
  let (lou, lou_id) = join(&app, &org, "lou@example.com", "member").await;
  let lou_user = format!("{users}/{lou_id}");
  for operation in [
    json!({ "op": "replace", "path": "displayName", "value": "Somebody Else" }),
    json!({ "op": "replace", "path": "active", "value": false }),
  ] {
    let (status, body) = scim(
      &app,
      Method::PATCH,
      &lou_user,
      &token,
      Some(json!({ "Operations": [operation] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
  }
  let (status, _) = scim(&app, Method::DELETE, &lou_user, &token, None).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(app.get(&base, &lou).await.status, StatusCode::OK, "Lou is untouched");

  // One organization's token sees nothing of another's.
  let (other, other_org) = app.signup("bob@globex.example", "Globex").await;
  let other_token = app
    .post(
      &format!("/api/v1/orgs/{other_org}/scim-tokens"),
      &other,
      json!({ "name": "x" }),
    )
    .await
    .body["secret"]
    .as_str()
    .unwrap()
    .to_owned();
  let sam_id = sam["id"].as_str().unwrap();
  let (status, _) = scim(&app, Method::GET, &format!("{users}/{sam_id}"), &other_token, None).await;
  assert_eq!(status, StatusCode::NOT_FOUND);
  let (status, _) = scim(
    &app,
    Method::DELETE,
    &format!("/scim/v2/Groups/{group_id}"),
    &other_token,
    None,
  )
  .await;
  assert_eq!(status, StatusCode::NOT_FOUND);

  // A revoked token stops working; only admins manage tokens.
  let tokens = app.get(&format!("{base}/scim-tokens"), &owner).await;
  let token_id = tokens.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|t| t["name"] == "Okta")
    .unwrap()["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let revoked = app
    .request(
      Method::DELETE,
      &format!("{base}/scim-tokens/{token_id}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  let (status, _) = scim(&app, Method::GET, users, &token, None).await;
  assert_eq!(status, StatusCode::UNAUTHORIZED);
  let audit = app.get(&format!("{base}/audit"), &owner).await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["action"].as_str().unwrap())
    .collect();
  for action in [
    "scim.user_created",
    "scim.user_deactivated",
    "scim.user_deleted",
    "scim.group_created",
  ] {
    assert!(actions.contains(&action), "{action} missing from {actions:?}");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn leaving_or_being_removed_revokes_the_keys_a_member_made(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let checks = format!("{base}/projects/web/checks");
  let key = |cookie: String, name: &'static str| {
    let (app, base) = (&app, base.clone());
    async move {
      let made = app
        .post(
          &format!("{base}/api-keys"),
          &cookie,
          json!({ "name": name, "scopes": ["checks:read"] }),
        )
        .await;
      assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
      made.body["token"].as_str().unwrap().to_owned()
    }
  };
  let owners = key(owner.clone(), "owner's").await;
  for (email, left) in [("ana@example.com", false), ("ben@example.com", true)] {
    let (cookie, user) = join(&app, &org, email, "admin").await;
    let theirs = key(cookie.clone(), "theirs").await;
    assert_eq!(app.get(&checks, &theirs).await.status, StatusCode::OK);
    let gone = if left {
      app.post(&format!("{base}/leave"), &cookie, json!({})).await
    } else {
      app
        .request(Method::DELETE, &format!("{base}/members/{user}"), Some(&owner), None)
        .await
    };
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
    assert_eq!(
      app.get(&checks, &theirs).await.status,
      StatusCode::UNAUTHORIZED,
      "{email}'s key outlived the membership"
    );
    assert_eq!(app.get(&base, &cookie).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
      app.get("/api/v1/me", &cookie).await.status,
      StatusCode::OK,
      "the session is not the organization's to end"
    );
  }
  assert_eq!(
    app.get(&checks, &owners).await.status,
    StatusCode::OK,
    "other people's keys stay"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn changing_a_password_ends_other_sessions_and_agents(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (_, headers, _) = login(&app, "salama@example.com").await;
  let other = cookie_of(&headers, "fc_session").unwrap();
  let grant: Uuid = sqlx::query_scalar(
    "WITH g AS (
       INSERT INTO oauth_grants (user_id, client_id, client_name, redirect_uri, scopes, resource)
       SELECT u.id, 'ferricheck-cli', 'ferricheck', 'http://127.0.0.1/callback', '{checks:read}',
              'http://localhost:3000/api'
       FROM users u WHERE u.email = 'salama@example.com' RETURNING id, user_id)
     INSERT INTO oauth_grant_orgs (grant_id, org_id, user_id, scopes)
     SELECT g.id, o.id, g.user_id, '{checks:read}' FROM g, organizations o WHERE o.slug = $1 RETURNING grant_id",
  )
  .bind(&org)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let change = |cookie: String, current: &'static str| {
    let app = &app;
    async move {
      app
        .post(
          "/api/v1/me/password",
          &cookie,
          json!({ "currentPassword": current, "newPassword": "a better horse battery" }),
        )
        .await
    }
  };
  let wrong = change(cookie.clone(), "not my password").await;
  assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
  let changed = change(cookie.clone(), "correct horse battery").await;
  assert_eq!(changed.status, StatusCode::NO_CONTENT, "{}", changed.body);
  assert_eq!(app.get("/api/v1/me", &cookie).await.status, StatusCode::OK);
  assert_eq!(app.get("/api/v1/me", &other).await.status, StatusCode::UNAUTHORIZED);
  let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM oauth_grants WHERE id = $1")
    .bind(grant)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(revoked, "the agent was disconnected");

  // An account with no password gets one through the emailed link only: a
  // session alone, which may be borrowed, cannot set one.
  let (bare, _) = app.signup("noor@example.com", "Noor's").await;
  sqlx::query("UPDATE users SET password_hash = NULL WHERE email = 'noor@example.com'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let refused = change(bare.clone(), "").await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  let hash: Option<String> = sqlx::query_scalar("SELECT password_hash FROM users WHERE email = 'noor@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(hash.is_none());
  let asked = app
    .request(
      Method::POST,
      "/api/v1/auth/forgot-password",
      None,
      Some(json!({ "email": "noor@example.com" })),
    )
    .await;
  assert_eq!(asked.status, StatusCode::NO_CONTENT);
  let raw = "fce_test_noor";
  sqlx::query(
    "UPDATE email_tokens SET token_hash = sha256(convert_to($1, 'UTF8'))
     WHERE purpose = 'reset' AND user_id = (SELECT id FROM users WHERE email = 'noor@example.com')",
  )
  .bind(raw)
  .execute(&app.state.db)
  .await
  .unwrap();
  let reset = app
    .request(
      Method::POST,
      "/api/v1/auth/reset-password",
      None,
      Some(json!({ "token": raw, "password": "noor's own horse battery" })),
    )
    .await;
  assert_eq!(reset.status, StatusCode::NO_CONTENT, "{}", reset.body);
  let signed_in = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "noor@example.com", "password": "noor's own horse battery" })),
    )
    .await;
  assert_eq!(signed_in.status, StatusCode::OK, "{}", signed_in.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_invitation_admits_only_the_address_it_was_sent_to(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let invite = |email: &'static str| {
    let (app, owner, base) = (&app, owner.clone(), base.clone());
    async move {
      let invited = app
        .post(
          &format!("{base}/invitations"),
          &owner,
          json!({ "email": email, "role": "member" }),
        )
        .await;
      assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
      let id: Uuid = invited.body["id"].as_str().unwrap().parse().unwrap();
      let raw = format!("fci_test_{id}");
      sqlx::query("UPDATE invitations SET token_hash = sha256(convert_to($1, 'UTF8')) WHERE id = $2")
        .bind(&raw)
        .bind(id)
        .execute(&app.state.db)
        .await
        .unwrap();
      raw
    }
  };

  // Someone else holding the link cannot accept it from their own account.
  let token = invite("ivy@example.com").await;
  let (mallory, _) = app.signup("mallory@example.com", "Mallory's").await;
  let refused = app
    .post("/api/v1/invitations/accept", &mallory, json!({ "token": token }))
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert_eq!(app.get(&base, &mallory).await.status, StatusCode::NOT_FOUND);
  // Nor sign up through it with another address.
  let signup = |email: &'static str, token: String| {
    let app = &app;
    async move {
      app
        .request(
          Method::POST,
          "/api/v1/auth/signup",
          None,
          Some(json!({ "name": "Ivy", "email": email, "password": "correct horse battery", "invitation": token })),
        )
        .await
    }
  };
  let wrong = signup("not-ivy@example.com", token.clone()).await;
  assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.body);
  assert_eq!(wrong.body["error"]["field"], "email", "{}", wrong.body);
  let ivy = signup("Ivy@Example.com", token.clone()).await;
  assert_eq!(ivy.status, StatusCode::CREATED, "{}", ivy.body);
  assert_eq!(ivy.body["organizations"][0]["slug"], org.as_str());
  assert_eq!(ivy.body["user"]["emailVerified"], true);

  // The account with the address accepts it.
  let token = invite("jo@example.com").await;
  let (jo, _) = app.signup("jo@example.com", "Jo's").await;
  let accepted = app
    .post("/api/v1/invitations/accept", &jo, json!({ "token": token }))
    .await;
  assert_eq!(accepted.status, StatusCode::OK, "{}", accepted.body);
  assert_eq!(app.get(&base, &jo).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sign_in_is_limited_per_account_and_by_the_address_the_proxy_saw(pool: PgPool) {
  let app = TestApp::with(pool.clone(), |config| {
    config.auth_attempts = 3;
    config.trust_proxy = true;
  });
  app.signup("salama@example.com", "Acme").await;
  app.signup("kai@example.com", "Kai's").await;
  let post = |path: &'static str, body: Value, cookie: Option<String>, from: String| {
    let app = &app;
    async move {
      app
        .request_with(
          Method::POST,
          path,
          cookie.as_deref(),
          Some(body),
          &[("x-forwarded-for", from.as_str())],
        )
        .await
    }
  };
  let password = |email: &str, password: &str| json!({ "email": email, "password": password });

  // Each new address gets its own tries, but the account does not.
  for n in 1..=3 {
    let wrong = post(
      "/api/v1/auth/login",
      password("salama@example.com", "wrong password"),
      None,
      format!("198.51.100.{n}"),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{}", wrong.body);
  }
  for attempt in ["wrong password", "correct horse battery"] {
    let refused = post(
      "/api/v1/auth/login",
      password("salama@example.com", attempt),
      None,
      "198.51.100.200".to_owned(),
    )
    .await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);
  }
  let other = post(
    "/api/v1/auth/login",
    password("kai@example.com", "wrong password"),
    None,
    "198.51.100.1".to_owned(),
  )
  .await;
  assert_eq!(other.status, StatusCode::UNAUTHORIZED, "another account is its own");

  // The address is the right-most entry, the one the proxy appended; what
  // the client put left of it changes nothing.
  for n in 1..=3 {
    let asked = post(
      "/api/v1/auth/forgot-password",
      json!({ "email": "nobody@example.com" }),
      None,
      format!("10.0.0.{n}, 203.0.113.7"),
    )
    .await;
    assert_eq!(asked.status, StatusCode::NO_CONTENT);
  }
  let spoofed = post(
    "/api/v1/auth/forgot-password",
    json!({ "email": "nobody@example.com" }),
    None,
    "10.0.0.99, 203.0.113.7".to_owned(),
  )
  .await;
  assert_eq!(spoofed.status, StatusCode::TOO_MANY_REQUESTS);
  // An IPv6 address counts as its /64.
  for host in ["1", "2", "3", "99"] {
    let asked = post(
      "/api/v1/auth/forgot-password",
      json!({ "email": "nobody@example.com" }),
      None,
      format!("2001:db8:1:2::{host}"),
    )
    .await;
    let expected = if host == "99" {
      StatusCode::TOO_MANY_REQUESTS
    } else {
      StatusCode::NO_CONTENT
    };
    assert_eq!(asked.status, expected, "2001:db8:1:2::{host}");
  }
  let elsewhere = post(
    "/api/v1/auth/forgot-password",
    json!({ "email": "nobody@example.com" }),
    None,
    "2001:db8:1:3::1".to_owned(),
  )
  .await;
  assert_eq!(elsewhere.status, StatusCode::NO_CONTENT, "another /64 is its own");

  // Wrong codes count against the account across challenges: the right
  // password mints a fresh challenge, but not fresh tries.
  let kai = app
    .request_with(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(password("kai@example.com", "correct horse battery")),
      &[("x-forwarded-for", "192.0.2.250")],
    )
    .await
    .set_cookie
    .unwrap();
  let (secret, _) = enroll(&app, &kai).await;
  let mut address = 0;
  let mut next = || {
    address += 1;
    format!("192.0.2.{address}")
  };
  let challenge = |from: String| {
    let app = &app;
    async move {
      let started = app
        .request_with(
          Method::POST,
          "/api/v1/auth/login",
          None,
          Some(json!({ "email": "kai@example.com", "password": "correct horse battery" })),
          &[("x-forwarded-for", from.as_str())],
        )
        .await;
      assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.body);
      started.set_cookie.unwrap()
    }
  };
  for _ in 0..5 {
    let cookie = challenge(next()).await;
    for _ in 0..2 {
      let wrong = post(
        "/api/v1/auth/mfa",
        json!({ "code": "000000" }),
        Some(cookie.clone()),
        next(),
      )
      .await;
      assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.body);
    }
  }
  let good = code_at(&secret, last_step(&app, "kai@example.com").await + 1);
  let cookie = challenge(next()).await;
  let refused = post(
    "/api/v1/auth/mfa",
    json!({ "code": good.clone() }),
    Some(cookie.clone()),
    next(),
  )
  .await;
  assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);
  let kai_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'kai@example.com'")
    .fetch_one(&pool)
    .await
    .unwrap();
  ferricheck_server::limiter::forget(&pool, &format!("factor:{kai_id}"))
    .await
    .unwrap();
  let passed = post("/api/v1/auth/mfa", json!({ "code": good }), Some(cookie), next()).await;
  assert_eq!(
    passed.status,
    StatusCode::OK,
    "only the account's limit stood in the way: {}",
    passed.body
  );
}

/// The stream's recheck fails closed: when the check cannot run, the
/// stream ends and the client reconnects through the extractor.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_event_stream_ends_when_its_recheck_cannot_run(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool.clone()));
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&pool)
    .await
    .unwrap();
  let request = Request::builder()
    .uri(format!("/api/v1/orgs/{org}/events"))
    .header(header::COOKIE, &owner)
    .body(Body::empty())
    .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  assert_eq!(response.status(), StatusCode::OK);
  let mut body = response.into_body();
  let mut seen = String::new();
  assert!(read_until(&mut body, &mut seen, "ready").await, "{seen}");
  tokio::time::sleep(std::time::Duration::from_millis(500)).await;
  // The check reads sessions; with the table gone it cannot run.
  sqlx::query("ALTER TABLE sessions RENAME TO sessions_away")
    .execute(&pool)
    .await
    .unwrap();
  ferricheck_server::events::publish(
    &pool,
    org_id,
    None,
    ferricheck_server::events::EventKind::AccessUpdated,
    json!({}),
  )
  .await
  .unwrap();
  let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
    use http_body_util::BodyExt as _;
    loop {
      match body.frame().await {
        None | Some(Err(_)) => return true,
        Some(Ok(_)) => {},
      }
    }
  })
  .await;
  sqlx::query("ALTER TABLE sessions_away RENAME TO sessions")
    .execute(&pool)
    .await
    .unwrap();
  assert_eq!(ended, Ok(true), "the stream went on after a check that could not run");
}
