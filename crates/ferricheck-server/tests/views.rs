//! Saved views: a list's filters, sort and columns kept on the server
//! under a name, private or shared with the project, and the one a person's
//! list opens on.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;

/// A person who belongs to `org` with `role`, and their cookie.
async fn join(app: &TestApp, org: &str, email: &str, role: &str) -> String {
  let (cookie, _) = app.signup(email, &format!("{email} own")).await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, $3 FROM organizations o, users u WHERE o.slug = $1 AND u.email = $2",
  )
  .bind(org)
  .bind(email)
  .bind(role)
  .execute(&app.state.db)
  .await
  .unwrap();
  cookie
}

async fn listed(app: &TestApp, views: &str, cookie: &str) -> common::Response {
  app.get(&format!("{views}?list=checks&project=web"), cookie).await
}

fn names(listed: &Value) -> Vec<String> {
  listed["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|view| view["name"].as_str().unwrap().to_owned())
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn views_are_kept_private_or_shared_and_open_by_default(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let member = join(&app, &org, "salama+member@example.com", "member").await;
  let views = format!("/api/v1/orgs/{org}/views");
  let failing = json!({ "status": "failing", "kind": ["http"], "sort": "uptime", "desc": true, "cols": ["tags"] });

  let mine = app
    .post(
      &views,
      &owner,
      json!({ "list": "checks", "project": "web", "name": "Failing HTTP", "state": failing, "default": true }),
    )
    .await;
  assert_eq!(mine.status, StatusCode::CREATED, "{}", mine.body);
  assert_eq!(mine.body["isDefault"], true);
  assert_eq!(mine.body["state"], failing);
  assert_eq!(mine.body["project"], "web");
  let id = mine.body["id"].as_str().unwrap().to_owned();
  assert_eq!(names(&listed(&app, &views, &owner).await.body), ["Failing HTTP"]);
  assert_eq!(
    names(&listed(&app, &views, &member).await.body),
    Vec::<String>::new(),
    "a private view is its owner's"
  );

  let again = app
    .post(
      &views,
      &owner,
      json!({ "list": "checks", "project": "web", "name": "failing http", "state": {} }),
    )
    .await;
  assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
  assert_eq!(again.body["error"]["field"], "name");
  for (body, field) in [
    (
      json!({ "list": "checks", "name": "Everywhere", "shared": true, "state": {} }),
      "shared",
    ),
    (
      json!({ "list": "checks", "project": "web", "name": "", "state": {} }),
      "name",
    ),
    (
      json!({ "list": "checks", "project": "web", "name": "List", "state": [] }),
      "state",
    ),
  ] {
    let refused = app.post(&views, &owner, body.clone()).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{body}: {}",
      refused.body
    );
    assert_eq!(refused.body["error"]["field"], field);
  }

  let shared = app
    .request(
      Method::PATCH,
      &format!("{views}/{id}"),
      Some(&owner),
      Some(json!({ "shared": true })),
    )
    .await;
  assert_eq!(shared.status, StatusCode::OK, "{}", shared.body);
  let seen = listed(&app, &views, &member).await;
  assert_eq!(names(&seen.body), ["Failing HTTP"]);
  assert_eq!(seen.body["items"][0]["mine"], false);
  assert_eq!(seen.body["items"][0]["isDefault"], false, "another's default is theirs");
  assert_eq!(seen.body["items"][0]["can"], json!([]));
  let edit = app
    .request(
      Method::PATCH,
      &format!("{views}/{id}"),
      Some(&member),
      Some(json!({ "name": "Mine now" })),
    )
    .await;
  assert_eq!(edit.status, StatusCode::FORBIDDEN, "{}", edit.body);

  let adopted = app
    .request(Method::PUT, &format!("{views}/{id}/default"), Some(&member), None)
    .await;
  assert_eq!(adopted.status, StatusCode::OK, "{}", adopted.body);
  assert_eq!(listed(&app, &views, &member).await.body["items"][0]["isDefault"], true);
  // Unshared, it stops being anyone's but its owner's.
  app
    .request(
      Method::PATCH,
      &format!("{views}/{id}"),
      Some(&owner),
      Some(json!({ "shared": false })),
    )
    .await;
  assert_eq!(names(&listed(&app, &views, &member).await.body), Vec::<String>::new());
  assert_eq!(listed(&app, &views, &owner).await.body["items"][0]["isDefault"], true);
  let defaults: (i64,) = sqlx::query_as("SELECT count(*) FROM saved_view_defaults")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(defaults.0, 1);

  let cleared = app
    .request(Method::DELETE, &format!("{views}/{id}/default"), Some(&owner), None)
    .await;
  assert_eq!(cleared.status, StatusCode::NO_CONTENT);
  assert_eq!(listed(&app, &views, &owner).await.body["items"][0]["isDefault"], false);

  // An organization-level list keeps its own views.
  let across = app
    .post(
      &views,
      &owner,
      json!({ "list": "incidents", "name": "Critical", "state": { "severity": ["critical"] } }),
    )
    .await;
  assert_eq!(across.status, StatusCode::CREATED, "{}", across.body);
  assert!(across.body["project"].is_null());
  assert_eq!(
    names(&app.get(&format!("{views}?list=incidents"), &owner).await.body),
    ["Critical"]
  );
  let in_project = app.get(&format!("{views}?list=incidents&project=web"), &owner).await;
  assert_eq!(names(&in_project.body), Vec::<String>::new());

  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "ci", "role": "member" }),
    )
    .await;
  let token = key.body["token"].as_str().unwrap();
  assert_eq!(
    app.get(&format!("{views}?list=checks"), token).await.status,
    StatusCode::FORBIDDEN
  );

  let deleted = app
    .request(Method::DELETE, &format!("{views}/{id}"), Some(&owner), None)
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT);
  let audited: Vec<(String,)> = sqlx::query_as("SELECT action FROM audit_log WHERE action LIKE 'saved_view.%'")
    .fetch_all(&pool)
    .await
    .unwrap();
  let actions: Vec<&str> = audited.iter().map(|(action,)| action.as_str()).collect();
  for action in ["saved_view.created", "saved_view.updated", "saved_view.deleted"] {
    assert!(actions.contains(&action), "{actions:?}");
  }
}
