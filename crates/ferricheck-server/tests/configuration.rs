//! Variables, environments and the secrets beside them: where a check
//! reads each name from, who may see and change them, and how deploys and
//! exports carry them.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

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

async fn created(app: &TestApp, path: &str, cookie: &str, body: Value) -> String {
  let response = app.post(path, cookie, body).await;
  assert_eq!(response.status, StatusCode::CREATED, "{path}: {}", response.body);
  response.body["id"].as_str().unwrap().to_owned()
}

/// The values each claimed job carries, by check id: name to (value, secret).
async fn claim(app: &TestApp, runner: &str) -> Vec<(Value, Vec<(String, String, bool)>)> {
  let claimed = app
    .post(
      "/runner/v1/claim",
      runner,
      json!({ "capacity": 20, "waitMs": 0, "version": "test" }),
    )
    .await;
  assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
  claimed.body["jobs"]
    .as_array()
    .unwrap()
    .iter()
    .map(|job| {
      let mut env: Vec<(String, String, bool)> = job["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|var| {
          (
            var["name"].as_str().unwrap().to_owned(),
            var["value"].as_str().unwrap().to_owned(),
            var["secret"].as_bool().unwrap(),
          )
        })
        .collect();
      env.sort();
      (job["task"]["checkId"].clone(), env)
    })
    .collect()
}

fn values(pairs: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
  let mut values: Vec<_> = pairs
    .iter()
    .map(|(name, value, secret)| ((*name).to_owned(), (*value).to_owned(), *secret))
    .collect();
  values.sort();
  values
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_read_each_name_from_the_most_specific_scope(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let staging = created(
    &app,
    &format!("{base}/environments"),
    &cookie,
    json!({ "projectId": project, "name": "Staging" }),
  )
  .await;
  let environments = app.get(&format!("{base}/environments"), &cookie).await;
  assert_eq!(environments.body[0]["name"], "staging", "names are lowercase");

  for body in [
    json!({ "name": "BASE_URL", "value": "https://org.example.com" }),
    json!({ "name": "TEAM", "value": "web" }),
    json!({ "name": "BASE_URL", "value": "https://project.example.com", "projectId": project }),
    json!({ "name": "BASE_URL", "value": "https://staging.example.com", "environmentId": staging }),
  ] {
    created(&app, &format!("{base}/variables"), &cookie, body).await;
  }
  for body in [
    json!({ "name": "API_TOKEN", "value": "org-token-value" }),
    json!({ "name": "API_TOKEN", "value": "staging-token-value", "environmentId": staging }),
  ] {
    created(&app, &format!("{base}/secrets"), &cookie, body).await;
  }

  let check = |name: &str, environment: Option<&str>, variables: Value| {
    json!({ "projectId": project, "environmentId": environment, "name": name, "kind": "http",
            "intervalSeconds": 300, "locations": [location], "variables": variables,
            "config": { "url": "{{BASE_URL}}/health?team={{TEAM}}",
                        "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }] } })
  };
  let checks = format!("{base}/checks");
  let plain = created(&app, &checks, &cookie, check("Plain", None, json!({}))).await;
  let in_staging = created(&app, &checks, &cookie, check("Staging", Some(&staging), json!({}))).await;
  let own = created(
    &app,
    &checks,
    &cookie,
    check("Own", Some(&staging), json!({ "BASE_URL": "https://own.example.com" })),
  )
  .await;
  let read = app.get(&format!("{checks}/{own}"), &cookie).await;
  assert_eq!(read.body["environmentId"], json!(staging));
  assert_eq!(read.body["variables"], json!({ "BASE_URL": "https://own.example.com" }));

  for id in [&plain, &in_staging, &own] {
    let run = app
      .request(Method::POST, &format!("{checks}/{id}/run"), Some(&cookie), None)
      .await;
    assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  }
  let jobs = claim(&app, &runner).await;
  let env = |id: &str| {
    jobs
      .iter()
      .find(|(check, _)| check == id)
      .map(|(_, env)| env.clone())
      .unwrap()
  };
  assert_eq!(
    env(&plain),
    values(&[
      ("API_TOKEN", "org-token-value", true),
      ("BASE_URL", "https://project.example.com", false),
      ("TEAM", "web", false),
    ])
  );
  assert_eq!(
    env(&in_staging),
    values(&[
      ("API_TOKEN", "staging-token-value", true),
      ("BASE_URL", "https://staging.example.com", false),
      ("TEAM", "web", false),
    ])
  );
  assert_eq!(
    env(&own),
    values(&[
      ("API_TOKEN", "staging-token-value", true),
      ("BASE_URL", "https://own.example.com", false),
      ("TEAM", "web", false),
    ])
  );

  // A test runs as the environment's checks would, with its own variables
  // in clear and its own values as secrets, over everything else.
  let trial = app
    .post(
      &format!("{checks}/test"),
      &cookie,
      json!({ "kind": "http", "locationId": location, "projectId": project, "environmentId": staging,
              "variables": { "TEAM": "checkout" }, "env": [{ "name": "API_TOKEN", "value": "ci-token-value" }],
              "config": { "url": "{{BASE_URL}}/health?team={{TEAM}}",
                          "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }] } }),
    )
    .await;
  assert_eq!(trial.status, StatusCode::ACCEPTED, "{}", trial.body);
  let jobs = claim(&app, &runner).await;
  assert_eq!(
    jobs[0].1,
    values(&[
      ("API_TOKEN", "ci-token-value", true),
      ("BASE_URL", "https://staging.example.com", false),
      ("TEAM", "checkout", false),
    ])
  );
  let other = app
    .post(
      &format!("/api/v1/orgs/{org}/projects"),
      &cookie,
      json!({ "name": "Other" }),
    )
    .await;
  let orphan = app
    .post(
      &format!("{checks}/test"),
      &cookie,
      json!({ "kind": "http", "locationId": location, "projectId": other.body["id"], "environmentId": staging,
              "config": { "url": "https://example.com" } }),
    )
    .await;
  assert_eq!(orphan.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", orphan.body);
  assert_eq!(orphan.body["error"]["field"], "environmentId");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_name_is_a_secret_or_a_variable_at_each_scope(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  created(
    &app,
    &format!("{base}/secrets"),
    &cookie,
    json!({ "name": "TOKEN", "value": "s3cr3t-value" }),
  )
  .await;
  let clash = app
    .post(
      &format!("{base}/variables"),
      &cookie,
      json!({ "name": "TOKEN", "value": "plain" }),
    )
    .await;
  assert_eq!(clash.status, StatusCode::CONFLICT, "{}", clash.body);
  assert!(
    clash.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("already a secret")
  );

  // At another scope the same name may be either.
  let variable = created(
    &app,
    &format!("{base}/variables"),
    &cookie,
    json!({ "name": "TOKEN", "value": "plain", "projectId": project }),
  )
  .await;
  let clash = app
    .post(
      &format!("{base}/secrets"),
      &cookie,
      json!({ "name": "TOKEN", "value": "x", "projectId": project }),
    )
    .await;
  assert_eq!(clash.status, StatusCode::CONFLICT, "{}", clash.body);
  let twice = app
    .post(
      &format!("{base}/variables"),
      &cookie,
      json!({ "name": "TOKEN", "value": "again", "projectId": project }),
    )
    .await;
  assert_eq!(twice.status, StatusCode::CONFLICT, "{}", twice.body);

  let lowercase = app
    .post(
      &format!("{base}/variables"),
      &cookie,
      json!({ "name": "base_url", "value": "x" }),
    )
    .await;
  assert_eq!(lowercase.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(lowercase.body["error"]["field"], "name");

  // Variables read back in clear; secrets never do.
  let listed = app.get(&format!("{base}/variables"), &cookie).await;
  assert_eq!(listed.body[0]["value"], "plain");
  let secrets = app.get(&format!("{base}/secrets"), &cookie).await;
  assert!(secrets.body[0].get("value").is_none());
  assert!(!secrets.body.to_string().contains("s3cr3t-value"));

  let path = format!("{base}/variables/{variable}");
  let changed = app
    .request(Method::PUT, &path, Some(&cookie), Some(json!({ "value": "changed" })))
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["value"], "changed");
  let removed = app.request(Method::DELETE, &path, Some(&cookie), None).await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT);

  let audit: Vec<(String, Value)> = sqlx::query_as(
    "SELECT action, data FROM audit_log WHERE action LIKE 'variable.%' OR action LIKE 'secret.%' ORDER BY id",
  )
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  let actions: Vec<&str> = audit.iter().map(|(action, _)| action.as_str()).collect();
  assert_eq!(
    actions,
    [
      "secret.created",
      "variable.created",
      "variable.updated",
      "variable.deleted"
    ]
  );
  assert_eq!(
    audit[2].1["changes"],
    json!({ "value": { "before": "plain", "after": "changed" } }),
    "{:?}",
    audit[2].1
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn unknown_names_and_secret_pages_are_field_errors(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let checks = format!("{base}/checks");
  let staging = created(
    &app,
    &format!("{base}/environments"),
    &cookie,
    json!({ "projectId": project, "name": "staging" }),
  )
  .await;
  created(
    &app,
    &format!("{base}/variables"),
    &cookie,
    json!({ "name": "BASE_URL", "value": "https://staging.example.com", "environmentId": staging }),
  )
  .await;
  created(
    &app,
    &format!("{base}/secrets"),
    &cookie,
    json!({ "name": "API_TOKEN", "value": "s3cr3t-value" }),
  )
  .await;
  let post = |body: Value| app.post(&checks, &cookie, body);
  let check = |kind: &str, config: Value, environment: Option<&str>| {
    json!({ "projectId": project, "environmentId": environment, "name": "Check", "kind": kind,
            "intervalSeconds": 600, "locations": [location], "config": config })
  };

  let missing = post(check(
    "http",
    json!({ "url": "{{BASE_URL}}/{{MISSING}}" }),
    Some(&staging),
  ))
  .await;
  assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(missing.body["error"]["field"], "config.url");
  let message = missing.body["error"]["message"].as_str().unwrap();
  assert!(
    message.contains("`MISSING`") && !message.contains("BASE_URL"),
    "{message}"
  );

  // BASE_URL lives in staging alone.
  let script = json!({ "script": "test('home', async ({ page }) => { await page.goto(process.env.BASE_URL); });" });
  let outside = post(check("browser", script.clone(), None)).await;
  assert_eq!(outside.body["error"]["field"], "config.script", "{}", outside.body);
  let inside = post(check("browser", script, Some(&staging))).await;
  assert_eq!(inside.status, StatusCode::CREATED, "{}", inside.body);

  let mut own = check("http", json!({ "url": "{{HOST}}/health" }), None);
  own["variables"] = json!({ "HOST": "https://example.com" });
  assert_eq!(post(own.clone()).await.status, StatusCode::CREATED);
  own["variables"] = json!({ "host": "https://example.com" });
  let bad = post(own).await;
  assert_eq!(bad.body["error"]["field"], "variables", "{}", bad.body);

  // A page load's trace keeps its URL, so its page takes variables only.
  let page = post(check("performance", json!({ "url": "{{BASE_URL}}/" }), Some(&staging))).await;
  assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
  let secret_page = post(check(
    "performance",
    json!({ "url": "https://example.com/?t={{API_TOKEN}}" }),
    None,
  ))
  .await;
  assert_eq!(secret_page.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(secret_page.body["error"]["field"], "config.url");
  assert!(
    secret_page.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("cannot use secrets")
  );
  // An accessibility check's trace keeps its URL the same way.
  let audit = post(check(
    "accessibility",
    json!({ "url": "{{BASE_URL}}/" }),
    Some(&staging),
  ))
  .await;
  assert_eq!(audit.status, StatusCode::CREATED, "{}", audit.body);
  let secret_audit = post(check(
    "accessibility",
    json!({ "url": "https://example.com/?t={{API_TOKEN}}" }),
    None,
  ))
  .await;
  assert_eq!(
    secret_audit.body["error"]["field"], "config.url",
    "{}",
    secret_audit.body
  );
  let tested_page = app
    .post(
      &format!("{checks}/test"),
      &cookie,
      json!({ "kind": "performance", "locationId": location, "projectId": project,
              "env": [{ "name": "BASE_URL", "value": "https://example.com" }],
              "config": { "url": "{{BASE_URL}}/" } }),
    )
    .await;
  assert_eq!(tested_page.body["error"]["field"], "config.url", "{}", tested_page.body);

  let other = app
    .post(&format!("{base}/projects"), &cookie, json!({ "name": "Other" }))
    .await
    .body["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let mut elsewhere = check("http", json!({ "url": "https://example.com" }), Some(&staging));
  elsewhere["projectId"] = json!(other);
  let elsewhere = post(elsewhere).await;
  assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(elsewhere.body["error"]["field"], "environmentId");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn environments_in_use_are_kept_and_moves_leave_them_behind(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, _) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let staging = created(
    &app,
    &format!("{base}/environments"),
    &cookie,
    json!({ "projectId": project, "name": "staging" }),
  )
  .await;
  let duplicate = app
    .post(
      &format!("{base}/environments"),
      &cookie,
      json!({ "projectId": project, "name": "staging" }),
    )
    .await;
  assert_eq!(duplicate.status, StatusCode::CONFLICT);
  created(
    &app,
    &format!("{base}/variables"),
    &cookie,
    json!({ "name": "BASE_URL", "value": "https://staging.example.com", "environmentId": staging }),
  )
  .await;
  let check = created(
    &app,
    &format!("{base}/checks"),
    &cookie,
    json!({ "projectId": project, "environmentId": staging, "name": "Home", "kind": "http",
            "intervalSeconds": 300, "locations": [location], "config": { "url": "{{BASE_URL}}/" } }),
  )
  .await;
  let environment = format!("{base}/environments/{staging}");
  let refused = app.request(Method::DELETE, &environment, Some(&cookie), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("1 check runs in staging")
  );
  let listed = app.get(&format!("{base}/environments"), &cookie).await;
  assert_eq!(listed.body[0]["checks"], 1);

  let renamed = app
    .request(
      Method::PATCH,
      &environment,
      Some(&cookie),
      Some(json!({ "name": "preview" })),
    )
    .await;
  assert_eq!(renamed.body["name"], "preview", "{}", renamed.body);

  // Moving the check to another project leaves the environment behind; its
  // variable then no longer resolves, so the move is refused.
  let other = app
    .post(&format!("{base}/projects"), &cookie, json!({ "name": "Other" }))
    .await
    .body["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let path = format!("{base}/checks/{check}");
  let moved = app
    .request(Method::PATCH, &path, Some(&cookie), Some(json!({ "projectId": other })))
    .await;
  assert_eq!(moved.body["error"]["field"], "config.url", "{}", moved.body);
  let moved = app
    .request(
      Method::PATCH,
      &path,
      Some(&cookie),
      Some(json!({ "projectId": other, "variables": { "BASE_URL": "https://example.com" } })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert!(moved.body["environmentId"].is_null());

  let deleted = app.request(Method::DELETE, &environment, Some(&cookie), None).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let left: i64 = sqlx::query_scalar("SELECT count(*) FROM variables WHERE environment_id IS NOT NULL")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(left, 0, "an environment's values go with it");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn guests_reach_only_their_projects_values(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let alpha = app.project(&owner, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let beta = created(&app, &format!("{base}/projects"), &owner, json!({ "name": "Beta" })).await;
  let mut environments = Vec::new();
  for project in [&alpha, &beta] {
    let environment = created(
      &app,
      &format!("{base}/environments"),
      &owner,
      json!({ "projectId": project, "name": "staging" }),
    )
    .await;
    created(
      &app,
      &format!("{base}/variables"),
      &owner,
      json!({ "name": "BASE_URL", "value": format!("https://{project}.example.com"), "environmentId": environment }),
    )
    .await;
    environments.push(environment);
  }
  created(
    &app,
    &format!("{base}/variables"),
    &owner,
    json!({ "name": "SHARED", "value": "everyone" }),
  )
  .await;

  let (pat, pat_id) = join(&app, &org, "pat@example.com", "guest").await;
  let membership = format!("{base}/projects/{alpha}/members");
  let restrict = |role: &str| {
    app.request(
      Method::PUT,
      &membership,
      Some(&owner),
      Some(json!({ "userId": pat_id, "role": role })),
    )
  };
  assert_eq!(restrict("member").await.status, StatusCode::NO_CONTENT);

  let variables = app.get(&format!("{base}/variables"), &pat).await;
  let projects: Vec<&Value> = variables
    .body
    .as_array()
    .unwrap()
    .iter()
    .map(|v| &v["projectId"])
    .collect();
  assert_eq!(projects, [&json!(alpha), &Value::Null], "{}", variables.body);
  let listed = app.get(&format!("{base}/environments"), &pat).await;
  assert_eq!(listed.body.as_array().unwrap().len(), 1);
  assert_eq!(listed.body[0]["projectId"], json!(alpha));

  // A member of the project reads its values but changes none; another
  // project is unknown; the organization's are for its admins.
  let variables_path = format!("{base}/variables");
  let write = |body: Value| app.post(&variables_path, &pat, body);
  let refused = write(json!({ "name": "X", "value": "1", "projectId": alpha })).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert_eq!(restrict("admin").await.status, StatusCode::NO_CONTENT);
  let mine = write(json!({ "name": "X", "value": "1", "projectId": alpha })).await;
  assert_eq!(mine.status, StatusCode::CREATED, "{}", mine.body);
  let theirs = write(json!({ "name": "X", "value": "1", "projectId": beta })).await;
  assert_eq!(theirs.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", theirs.body);
  let their_environment = write(json!({ "name": "X", "value": "1", "environmentId": environments[1] })).await;
  assert_eq!(their_environment.status, StatusCode::UNPROCESSABLE_ENTITY);
  let shared = write(json!({ "name": "X", "value": "1" })).await;
  assert_eq!(shared.status, StatusCode::FORBIDDEN, "{}", shared.body);
  let gone = app
    .request(
      Method::DELETE,
      &format!("{base}/environments/{}", environments[1]),
      Some(&pat),
      None,
    )
    .await;
  assert_eq!(gone.status, StatusCode::NOT_FOUND);
  let theirs = variables_of(&app, environments[1].as_str()).await;
  let removed = app
    .request(Method::DELETE, &format!("{base}/variables/{theirs}"), Some(&pat), None)
    .await;
  assert_eq!(removed.status, StatusCode::NOT_FOUND);
  let created_env = app
    .post(
      &format!("{base}/environments"),
      &pat,
      json!({ "projectId": alpha, "name": "preview" }),
    )
    .await;
  assert_eq!(created_env.status, StatusCode::CREATED, "{}", created_env.body);
}

async fn variables_of(app: &TestApp, environment: &str) -> String {
  sqlx::query_scalar::<_, Uuid>("SELECT id FROM variables WHERE environment_id = $1::uuid")
    .bind(environment)
    .fetch_one(&app.state.db)
    .await
    .unwrap()
    .to_string()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn one_declaration_deploys_to_each_environment_and_exports_back(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let slug: String = sqlx::query_scalar("SELECT slug FROM projects WHERE id = $1::uuid")
    .bind(&project)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let location: String = sqlx::query_scalar("SELECT slug FROM locations WHERE org_id IS NOT NULL")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let declaration = |environment: &str| {
    json!({
      "project": slug,
      "environment": environment,
      "variables": { "BASE_URL": "https://example.com" },
      "environments": {
        "staging": { "variables": { "BASE_URL": "https://staging.example.com" } },
        "production": {},
      },
      "checks": [{ "key": "home", "name": "Home", "kind": "http", "intervalSeconds": 300, "locations": [location],
                   "variables": { "HEALTH_PATH": "/health" },
                   "config": { "url": "{{BASE_URL}}{{HEALTH_PATH}}" } }],
    })
  };
  let deploy_path = format!("{base}/deploy");
  let deploy = |body: Value| app.post(&deploy_path, &cookie, body);

  let staging = deploy(declaration("staging")).await;
  assert_eq!(staging.status, StatusCode::OK, "{}", staging.body);
  assert_eq!(staging.body["created"], json!(["home"]));
  assert_eq!(staging.body["environments"], json!(["production", "staging"]));
  assert_eq!(staging.body["variables"], json!(["BASE_URL", "staging/BASE_URL"]));
  let production = deploy(declaration("production")).await;
  assert_eq!(production.body["created"], json!(["home"]), "{}", production.body);
  assert_eq!(
    production.body["deleted"],
    json!([]),
    "the staging check is another scope's"
  );
  assert_eq!(production.body["variables"], json!([]));
  let again = deploy(declaration("staging")).await;
  assert_eq!(again.body["unchanged"], json!(["home"]), "{}", again.body);

  let homes: Vec<(String, Option<String>)> = sqlx::query_as(
    "SELECT c.key, e.name FROM checks c LEFT JOIN environments e ON e.id = c.environment_id ORDER BY e.name",
  )
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    homes,
    [
      ("home".to_owned(), Some("production".to_owned())),
      ("home".to_owned(), Some("staging".to_owned()))
    ]
  );

  let exported = app
    .post(
      &format!("{base}/export"),
      &cookie,
      json!({ "project": slug, "environment": "staging" }),
    )
    .await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  assert_eq!(exported.body["environment"], "staging");
  assert_eq!(exported.body["variables"], json!({ "BASE_URL": "https://example.com" }));
  assert_eq!(
    exported.body["environments"],
    json!({ "production": {}, "staging": { "variables": { "BASE_URL": "https://staging.example.com" } } })
  );
  assert_eq!(exported.body["checks"].as_array().unwrap().len(), 1);
  assert_eq!(
    exported.body["checks"][0]["variables"],
    json!({ "HEALTH_PATH": "/health" })
  );
  let round = deploy(exported.body.clone()).await;
  assert_eq!(round.status, StatusCode::OK, "{}", round.body);
  assert_eq!(round.body["unchanged"], json!(["home"]));
  assert_eq!(
    (
      &round.body["created"],
      &round.body["variables"],
      &round.body["environments"]
    ),
    (&json!([]), &json!([]), &json!([])),
    "an export deploys back as it was"
  );
  let none = app
    .post(&format!("{base}/export"), &cookie, json!({ "project": slug }))
    .await;
  assert_eq!(none.body["checks"], json!([]), "no check runs outside an environment");

  let mut undeclared = declaration("qa");
  undeclared["environments"] = json!({});
  let undeclared = deploy(undeclared).await;
  assert_eq!(undeclared.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(undeclared.body["error"]["field"], "environment");

  created(
    &app,
    &format!("{base}/secrets"),
    &cookie,
    json!({ "name": "HEALTH_TOKEN", "value": "s3cr3t-value", "projectId": project }),
  )
  .await;
  let mut clash = declaration("staging");
  clash["variables"]["HEALTH_TOKEN"] = json!("plain");
  assert_eq!(deploy(clash).await.status, StatusCode::CONFLICT);

  // Changing values takes what changing them in the app takes; an
  // unchanged declaration does not.
  let (member, _) = join(&app, &org, "pat@example.com", "member").await;
  let as_member = |body: Value| app.post(&deploy_path, &member, body);
  assert_eq!(as_member(declaration("staging")).await.status, StatusCode::OK);
  let mut changed = declaration("staging");
  changed["variables"]["BASE_URL"] = json!("https://www.example.com");
  let refused = as_member(changed).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let value: String =
    sqlx::query_scalar("SELECT value FROM variables WHERE name = 'BASE_URL' AND environment_id IS NULL")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(value, "https://example.com", "a refused deploy changes nothing");

  let audit: Vec<(String,)> = sqlx::query_as(
    "SELECT action FROM audit_log WHERE data->>'deploy' = 'true' AND action NOT LIKE 'check.%' ORDER BY id",
  )
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  let actions: Vec<&str> = audit.iter().map(|(action,)| action.as_str()).collect();
  assert_eq!(
    actions,
    [
      "environment.created",
      "environment.created",
      "variable.created",
      "variable.created"
    ]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn names_the_runner_reads_are_refused(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  for (path, name) in [
    ("secrets", "LD_PRELOAD"),
    ("variables", "PATH"),
    ("variables", "NODE_OPTIONS"),
  ] {
    let refused = app
      .post(
        &format!("{base}/{path}"),
        &cookie,
        json!({ "name": name, "value": "/tmp/x" }),
      )
      .await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{path} {name}: {}",
      refused.body
    );
    assert!(
      refused.body["error"]["message"].as_str().unwrap().contains("reserved"),
      "{}",
      refused.body
    );
  }
}
