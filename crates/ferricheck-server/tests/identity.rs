#![cfg(test)]
//! Identity and access: project-scoped members and keys, scoped API keys,
//! two-factor sign-in, single sign-on against a stand-in identity provider,
//! and SCIM provisioning. Every check here has its refusal tested beside
//! what it allows.

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use common::{ORIGIN, TestApp};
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
      &format!("/api/v1/orgs/{org}/checks"),
      cookie,
      json!({ "projectId": project, "name": name, "kind": "heartbeat", "config": { "periodSeconds": 3600 },
              "intervalSeconds": 60, "tags": ["smoke"] }),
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
    "INSERT INTO incidents (org_id, check_id, status, title, first_run_id, last_run_id)
     VALUES ($1, $2, 'open', 'Down', $3, $3) RETURNING id",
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

/// The access a project-restricted member has, and has not, across every
/// endpoint that lists or touches checks, runs, incidents, jobs, drafts,
/// secrets, reports and status pages.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn project_restricted_members_see_and_change_only_their_projects(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let alpha = app.project(&owner, &org).await;
  let beta = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &owner,
      json!({ "name": "Beta" }),
    )
    .await
    .body["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha backups").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta backups").await;
  let (my_run, my_incident) = failure(&app, acme, &mine).await;
  let (their_run, their_incident) = failure(&app, acme, &theirs).await;
  let their_draft: Uuid = sqlx::query_scalar(
    "INSERT INTO check_drafts (org_id, project_id, goal, url, status) VALUES ($1, $2, 'log in', 'https://example.com', 'ready') RETURNING id",
  )
  .bind(acme)
  .bind(beta.parse::<Uuid>().unwrap())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let their_job: Uuid = sqlx::query_scalar(
    "INSERT INTO jobs (org_id, location_id, kind, trigger, payload)
     VALUES ($1, '00000000-0000-0000-0000-000000000001', 'trial', 'manual', jsonb_build_object('projectId', $2::text)) RETURNING id",
  )
  .bind(acme)
  .bind(&beta)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  for (project, name) in [(&alpha, "ALPHA_TOKEN"), (&beta, "BETA_TOKEN")] {
    let secret = app
      .post(
        &format!("/api/v1/orgs/{org}/secrets"),
        &owner,
        json!({ "name": name, "value": "hunter2", "projectId": project }),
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
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{org}/status-pages/{page_id}/components"),
        Some(&owner),
        Some(json!([{ "checkId": check, "name": "Backups" }])),
      )
      .await;
    assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.body);
    pages.push(page_id);
  }

  let (pat, pat_id) = join(&app, &org, "pat@example.com", "member").await;
  let restrict = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/members/{pat_id}/projects"),
      Some(&owner),
      Some(json!({ "projects": [{ "projectId": alpha, "role": "member" }] })),
    )
    .await;
  assert_eq!(restrict.status, StatusCode::NO_CONTENT, "{}", restrict.body);
  let base = format!("/api/v1/orgs/{org}");

  // Lists hold only the member's project.
  let projects = app.get(&format!("{base}/projects"), &pat).await;
  assert_eq!(ids(&projects.body), vec![alpha.clone()]);
  assert_eq!(
    ids(&app.get(&format!("{base}/checks"), &pat).await.body),
    vec![mine.clone()]
  );
  assert_eq!(
    ids(&app.get(&format!("{base}/checks?project={beta}"), &pat).await.body),
    Vec::<String>::new()
  );
  assert_eq!(
    ids(&app.get(&format!("{base}/runs"), &pat).await.body),
    vec![my_run.to_string()]
  );
  assert_eq!(
    ids(&app.get(&format!("{base}/checks/{theirs}/runs"), &pat).await.body),
    Vec::<String>::new()
  );
  assert_eq!(
    ids(&app.get(&format!("{base}/incidents"), &pat).await.body),
    vec![my_incident.to_string()]
  );
  assert_eq!(app.get(&format!("{base}/drafts"), &pat).await.body["items"], json!([]));
  let secrets: Vec<String> = app
    .get(&format!("{base}/secrets"), &pat)
    .await
    .body
    .as_array()
    .unwrap()
    .iter()
    .map(|s| s["name"].as_str().unwrap().to_owned())
    .collect();
  assert_eq!(secrets, vec!["ALPHA_TOKEN"]);
  let overview = app.get(&format!("{base}/overview"), &pat).await;
  assert_eq!(overview.body["checks"]["total"], 1, "{}", overview.body);
  assert_eq!(overview.body["openIncidents"], 1);
  assert_eq!(overview.body["recentIncidents"].as_array().unwrap().len(), 1);
  let sla = app.get(&format!("{base}/reports/sla"), &pat).await;
  assert!(!sla.body.to_string().contains(&theirs), "{}", sla.body);
  let status_pages = app.get(&format!("{base}/status-pages"), &pat).await;
  assert_eq!(ids(&status_pages.body), vec![pages[0].clone()]);
  let notices = app.get(&format!("{base}/notifications"), &pat).await;
  assert_eq!(notices.status, StatusCode::OK);

  // Details of anything in the other project are not found.
  for path in [
    format!("{base}/checks/{theirs}"),
    format!("{base}/checks/{theirs}/stats"),
    format!("{base}/checks/{theirs}/versions"),
    format!("{base}/runs/{their_run}"),
    format!("{base}/runs/{their_run}/network"),
    format!("{base}/runs/{their_run}/context"),
    format!("{base}/runs/{their_run}/artifacts/trace.zip"),
    format!("{base}/incidents/{their_incident}"),
    format!("{base}/drafts/{their_draft}"),
    format!("{base}/jobs/{their_job}"),
    format!("{base}/status-pages/{}", pages[1]),
    format!("{base}/status-pages/{}/notices", pages[1]),
  ] {
    let response = app.get(&path, &pat).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND, "GET {path}: {}", response.body);
  }
  assert_eq!(
    app.get(&format!("{base}/checks/{theirs}/vitals"), &pat).await.body,
    json!([])
  );
  // The same details in the member's own project answer.
  for path in [
    format!("{base}/checks/{mine}"),
    format!("{base}/runs/{my_run}"),
    format!("{base}/incidents/{my_incident}"),
    format!("{base}/status-pages/{}", pages[0]),
  ] {
    assert_eq!(app.get(&path, &pat).await.status, StatusCode::OK, "GET {path}");
  }

  // Changes to the other project are refused as if it were not there.
  let input = json!({ "projectId": beta, "name": "Sneaky", "kind": "heartbeat", "config": { "periodSeconds": 60 }, "intervalSeconds": 60 });
  for (method, path, body) in [
    (Method::POST, format!("{base}/checks"), Some(input.clone())),
    (
      Method::PUT,
      format!("{base}/checks/{theirs}"),
      Some(
        json!({ "projectId": alpha, "name": "Mine now", "kind": "heartbeat", "config": { "periodSeconds": 60 }, "intervalSeconds": 60 }),
      ),
    ),
    (
      Method::PATCH,
      format!("{base}/checks/{theirs}"),
      Some(json!({ "name": "Renamed" })),
    ),
    (
      Method::PATCH,
      format!("{base}/checks/{mine}"),
      Some(json!({ "projectId": beta })),
    ),
    (Method::DELETE, format!("{base}/checks/{theirs}"), None),
    (Method::POST, format!("{base}/checks/{theirs}/run"), Some(json!({}))),
    (
      Method::POST,
      format!("{base}/checks/{theirs}/mute"),
      Some(json!({ "until": null })),
    ),
    (Method::POST, format!("{base}/checks/{theirs}/duplicate"), None),
    (Method::POST, format!("{base}/runs/{their_run}/diagnose"), None),
    (
      Method::POST,
      format!("{base}/incidents/{their_incident}/acknowledge"),
      None,
    ),
    (
      Method::POST,
      format!("{base}/incidents/{their_incident}/resolve"),
      Some(json!({})),
    ),
    (
      Method::POST,
      format!("{base}/incidents/{their_incident}/comments"),
      Some(json!({ "body": "hi" })),
    ),
    (
      Method::PATCH,
      format!("{base}/projects/{beta}"),
      Some(json!({ "name": "Mine" })),
    ),
    (Method::POST, format!("{base}/drafts/{their_draft}/retry"), None),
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
      &format!("{base}/checks/bulk"),
      &pat,
      json!({ "ids": [mine, theirs], "action": "pause" }),
    )
    .await;
  assert_eq!(bulk.status, StatusCode::NOT_FOUND, "{}", bulk.body);
  let mine_still_enabled = app.get(&format!("{base}/checks/{mine}"), &owner).await;
  assert_eq!(mine_still_enabled.body["enabled"], true, "all or nothing");
  for (path, body) in [
    (format!("{base}/deploy"), json!({ "project": "beta", "checks": [] })),
    (format!("{base}/export"), json!({ "project": "beta" })),
    (format!("{base}/batches"), json!({ "checks": [theirs] })),
    (
      format!("{base}/incidents"),
      json!({ "title": "Their outage", "checkId": theirs }),
    ),
    (
      format!("{base}/secrets"),
      json!({ "name": "MINE", "value": "x", "projectId": beta }),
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
  // A batch by tag runs only the member's own checks.
  let batch = app
    .post(&format!("{base}/batches"), &pat, json!({ "tags": ["smoke"] }))
    .await;
  assert_eq!(
    batch.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "heartbeats only: nothing to run"
  );
  // Organization-wide settings are read-only to them.
  for (path, body) in [
    (format!("{base}/incidents"), json!({ "title": "Org-wide" })),
    (
      format!("{base}/maintenance"),
      json!({ "name": "w", "startsAt": "2030-01-01T00:00:00Z", "endsAt": "2030-01-01T01:00:00Z" }),
    ),
    (
      format!("{base}/escalation-policies"),
      json!({ "name": "p", "steps": [] }),
    ),
    (
      format!("{base}/checks/test"),
      json!({ "kind": "http", "config": { "url": "https://example.com" }, "locationId": Uuid::nil() }),
    ),
  ] {
    let response = app.post(&path, &pat, body).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "POST {path}: {}", response.body);
  }
  assert_eq!(app.get(&format!("{base}/members"), &pat).await.status, StatusCode::OK);
  let org_view = app.get(&base, &pat).await;
  assert_eq!(org_view.body["restricted"], true);

  // Within their project they work as a member.
  let renamed = app
    .request(
      Method::PATCH,
      &format!("{base}/checks/{mine}"),
      Some(&pat),
      Some(json!({ "name": "Alpha nightly" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
  let acked = app
    .request(
      Method::POST,
      &format!("{base}/incidents/{my_incident}/acknowledge"),
      Some(&pat),
      None,
    )
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);

  // As a viewer in the project they can look and not touch.
  app
    .request(
      Method::PUT,
      &format!("{base}/members/{pat_id}/projects"),
      Some(&owner),
      Some(json!({ "projects": [{ "projectId": alpha, "role": "viewer" }] })),
    )
    .await;
  assert_eq!(
    app.get(&format!("{base}/checks/{mine}"), &pat).await.status,
    StatusCode::OK
  );
  let refused = app
    .request(
      Method::PATCH,
      &format!("{base}/checks/{mine}"),
      Some(&pat),
      Some(json!({ "name": "Nope" })),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN);

  // Deleting their last project leaves them with nothing, not everything.
  sqlx::query("DELETE FROM member_projects WHERE user_id = $1")
    .bind(pat_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  assert_eq!(app.get(&format!("{base}/checks"), &pat).await.body, json!([]));

  // Admins cannot be restricted; lifting the restriction restores the org role.
  let members = app.get(&format!("{base}/members"), &owner).await;
  let owner_id = members.body[0]["userId"].as_str().unwrap().to_owned();
  let admins = app
    .request(
      Method::PUT,
      &format!("{base}/members/{owner_id}/projects"),
      Some(&owner),
      Some(json!({ "projects": [{ "projectId": alpha, "role": "member" }] })),
    )
    .await;
  assert_eq!(admins.status, StatusCode::UNPROCESSABLE_ENTITY);
  let lifted = app
    .request(
      Method::PUT,
      &format!("{base}/members/{pat_id}/projects"),
      Some(&owner),
      Some(json!({ "projects": null })),
    )
    .await;
  assert_eq!(lifted.status, StatusCode::NO_CONTENT);
  assert_eq!(
    app
      .get(&format!("{base}/checks"), &pat)
      .await
      .body
      .as_array()
      .unwrap()
      .len(),
    2
  );
  // Only admins restrict anyone.
  let by_member = app
    .request(
      Method::PUT,
      &format!("{base}/members/{pat_id}/projects"),
      Some(&pat),
      Some(json!({ "projects": null })),
    )
    .await;
  assert_eq!(by_member.status, StatusCode::FORBIDDEN);
}

/// The live event stream carries only events about the member's projects.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn live_events_reach_only_the_projects_a_member_sees(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool));
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let alpha = app.project(&owner, &org).await;
  let beta = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &owner,
      json!({ "name": "Beta" }),
    )
    .await
    .body["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta").await;
  let (pat, pat_id) = join(&app, &org, "pat@example.com", "member").await;
  app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/members/{pat_id}/projects"),
      Some(&owner),
      Some(json!({ "projects": [{ "projectId": alpha, "role": "viewer" }] })),
    )
    .await;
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
  for check in [&theirs, &mine] {
    let muted = app
      .post(
        &format!("/api/v1/orgs/{org}/checks/{check}/mute"),
        &owner,
        json!({ "until": "2030-01-01T00:00:00Z" }),
      )
      .await;
    assert_eq!(muted.status, StatusCode::NO_CONTENT);
  }
  let mut seen = String::new();
  let read = tokio::time::timeout(std::time::Duration::from_secs(10), async {
    while !seen.contains(&mine) {
      let Some(Ok(frame)) = body.frame().await else {
        break;
      };
      if let Ok(data) = frame.into_data() {
        seen.push_str(&String::from_utf8_lossy(&data));
      }
    }
  })
  .await;
  assert!(read.is_ok(), "no event for the member's own check arrived: {seen}");
  assert!(seen.contains(&mine));
  assert!(!seen.contains(&theirs), "an event about another project leaked: {seen}");
}

/// Scopes decide what a key reaches, route by route, and a project list
/// narrows it further. Keys made with a role keep working with the scopes
/// that role implies.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn scoped_keys_reach_only_what_their_scopes_and_projects_allow(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let acme = org_id(&app, &org).await;
  let alpha = app.project(&owner, &org).await;
  let beta = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &owner,
      json!({ "name": "Beta" }),
    )
    .await
    .body["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let mine = heartbeat(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = heartbeat(&app, &owner, &org, &beta, "Beta").await;
  let (_, incident) = failure(&app, acme, &mine).await;
  let base = format!("/api/v1/orgs/{org}");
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
  assert_eq!(app.get(&format!("{base}/checks"), &reader).await.status, StatusCode::OK);
  for (method, path) in [
    (Method::GET, format!("{base}/incidents")),
    (Method::GET, format!("{base}/api-keys")),
    (Method::GET, format!("{base}/channels")),
    (Method::POST, format!("{base}/checks/{mine}/run")),
    (Method::DELETE, format!("{base}/checks/{mine}")),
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
      &format!("{base}/incidents/{incident}/acknowledge"),
      Some(&triage),
      None,
    )
    .await;
  assert_eq!(acked.status, StatusCode::OK, "{}", acked.body);
  assert_eq!(
    app.get(&format!("{base}/checks"), &triage).await.status,
    StatusCode::FORBIDDEN
  );

  let runner = key(json!({ "name": "ci", "scopes": ["runs:trigger"] })).await["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let ran = app.post(&format!("{base}/checks/{mine}/run"), &runner, json!({})).await;
  assert_eq!(
    ran.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "allowed, but heartbeats do not run: {}",
    ran.body
  );
  let edit = app
    .request(
      Method::PATCH,
      &format!("{base}/checks/{mine}"),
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
      &format!("{base}/checks/bulk"),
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
      &format!("{base}/checks/bulk"),
      &writer,
      json!({ "ids": [mine], "action": "pause" }),
    )
    .await;
  assert_eq!(bulk_pause.status, StatusCode::OK, "{}", bulk_pause.body);

  // Limited to a project, a key sees and changes nothing outside it.
  let alpha_only = key(json!({ "name": "alpha", "scopes": ["checks:write"], "projectIds": [alpha] })).await;
  assert_eq!(alpha_only["key"]["projectIds"], json!([alpha]));
  let alpha_only = alpha_only["token"].as_str().unwrap().to_owned();
  assert_eq!(
    ids(&app.get(&format!("{base}/checks"), &alpha_only).await.body),
    vec![mine.clone()]
  );
  assert_eq!(
    app.get(&format!("{base}/checks/{theirs}"), &alpha_only).await.status,
    StatusCode::NOT_FOUND
  );
  let moved = app
    .request(
      Method::PATCH,
      &format!("{base}/checks/{mine}"),
      Some(&alpha_only),
      Some(json!({ "projectId": beta })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::NOT_FOUND);
  let who = app.get("/api/v1/whoami", &alpha_only).await;
  assert_eq!(who.body["projectIds"], json!([alpha]));
  assert!(
    who.body["scopes"].as_array().unwrap().contains(&json!("checks:read")),
    "implied"
  );

  // Keys made with a role hold that role's scopes.
  let legacy = key(json!({ "name": "old", "role": "viewer" })).await;
  assert_eq!(legacy["key"]["scoped"], false);
  let legacy = legacy["token"].as_str().unwrap().to_owned();
  let who = app.get("/api/v1/whoami", &legacy).await;
  assert_eq!(
    who.body["scopes"],
    json!(["checks:read", "incidents:read", "alerting:read", "status_pages:read"])
  );
  assert_eq!(
    app.get(&format!("{base}/incidents"), &legacy).await.status,
    StatusCode::OK
  );

  // Malformed requests for keys.
  for body in [
    json!({ "name": "both", "role": "viewer", "scopes": ["checks:read"] }),
    json!({ "name": "none", "scopes": [] }),
    json!({ "name": "neither" }),
    json!({ "name": "elsewhere", "scopes": ["checks:read"], "projectIds": [Uuid::now_v7()] }),
    json!({ "name": "owner", "role": "owner" }),
    json!({ "name": "unknown", "scopes": ["checks:delete"] }),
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
      json!({ "name": "cross", "scopes": ["checks:read"], "projectIds": [globex_project] }),
    )
    .await;
  assert_eq!(cross.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    app
      .get(&format!("/api/v1/orgs/{other_org}/checks"), &reader)
      .await
      .status,
    StatusCode::NOT_FOUND,
    "a key never reaches another organization"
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
      "diagnose_run",
      "get_incident",
      "list_incidents",
      "resolve_incident"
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
  let blocked = app.get(&format!("/api/v1/orgs/{org}/checks"), &dev).await;
  assert_eq!(blocked.status, StatusCode::FORBIDDEN);
  assert_eq!(blocked.body["error"]["code"], "mfa_required");
  assert_eq!(
    app.get("/api/v1/me", &dev).await.status,
    StatusCode::OK,
    "the account still works"
  );
  enroll(&app, &dev).await;
  assert_eq!(
    app.get(&format!("/api/v1/orgs/{org}/checks"), &dev).await.status,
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
      rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048)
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
            RData::TXT(TXT::new(vec![value.clone()])),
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
    .map(|(_, v)| v.into_owned())
    .unwrap_or_default()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sso_signs_in_through_the_organizations_provider_and_refuses_forgeries(pool: PgPool) {
  let records = Arc::new(std::sync::Mutex::new(HashMap::new()));
  let resolver = nameserver(records.clone()).await;
  let app = TestApp::with(pool, |config| config.dns_resolver = Some(resolver.to_string()));
  let issuer = issuer::Issuer::start(CALLBACK).await;
  let (owner, org) = app.signup("owner@acme.example", "Acme").await;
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

  // Groups map to roles: an organization role, or roles in projects only.
  let alpha = app.project(&owner, &org).await;
  for body in [
    json!({ "groupName": "platform", "role": "admin" }),
    json!({ "groupName": "ops", "role": "member", "projectId": alpha }),
  ] {
    let mapped = app.post(&format!("{base}/group-roles"), &owner, body).await;
    assert_eq!(mapped.status, StatusCode::CREATED, "{}", mapped.body);
  }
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
  assert_eq!(org_view.body["restricted"], true, "{}", org_view.body);
  assert_eq!(
    ids(&app.get(&format!("{base}/projects"), &dana).await.body),
    vec![alpha.clone()]
  );
  let dana = sign_in("idp-dana", "dana@acme.example", vec![]).await;
  let org_view = app.get(&base, &dana).await;
  assert_eq!(
    (org_view.body["role"].clone(), org_view.body["restricted"].clone()),
    (json!("viewer"), json!(false))
  );

  // An account with no password sets up TOTP only from a fresh sign-in.
  let setup = app.post("/api/v1/me/mfa/totp", &dana, json!({})).await;
  assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
  sqlx::query("UPDATE sessions SET created_at = now() - interval '1 hour'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let stale = app.post("/api/v1/me/mfa/totp", &dana, json!({})).await;
  assert_eq!(stale.status, StatusCode::FORBIDDEN, "{}", stale.body);

  // An existing account with the address links on first sign-in.
  app.signup("lee@acme.example", "Lee's").await;
  let lee = sign_in("idp-lee", "lee@acme.example", vec![]).await;
  assert_eq!(
    app.get("/api/v1/me", &lee).await.body["user"]["email"],
    "lee@acme.example"
  );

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
      Some(json!({ "name": "New", "email": "new@acme.example", "password": "correct horse battery", "organization": "New" })),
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
  assert_eq!(app.get(&format!("{base}/checks"), &dana).await.status, StatusCode::OK);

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
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("owner@acme.example", "Acme").await;
  let acme = org_id(&app, &org).await;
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

  // An existing account joins; a new address gets an account.
  let (kim_password, _) = app.signup("kim@acme.example", "Kim's").await;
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
    app.get(&format!("{base}/checks"), &kim_key).await.status,
    StatusCode::OK
  );

  // Deactivation (as Entra sends it) ends Kim's sessions and keys here.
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
  assert_eq!(
    app.get("/api/v1/me", &kim_session).await.status,
    StatusCode::UNAUTHORIZED
  );
  assert_eq!(
    app.get(&format!("{base}/checks"), &kim_key).await.status,
    StatusCode::UNAUTHORIZED
  );
  assert_eq!(
    app.get(&format!("{base}/checks"), &owners_key).await.status,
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
    members
      .body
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
    StatusCode::UNAUTHORIZED,
    "signed out"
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
  let token_id = tokens.body[0]["id"].as_str().unwrap().to_owned();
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
