//! One model for plain and secret variables: what reads each, what deleting
//! one would change, its versions, who reads the organization's, and that a
//! job gets exactly the names its definition reads.
#![cfg(test)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;

async fn created(app: &TestApp, path: &str, cookie: &str, body: Value) -> String {
  let response = app.post(path, cookie, body).await;
  assert_eq!(response.status, StatusCode::CREATED, "{path}: {}", response.body);
  response.body["id"].as_str().unwrap().to_owned()
}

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

/// The env each job claimed now carries, by check id: (name, value, secret).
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

struct Place {
  app: TestApp,
  cookie: String,
  org: String,
  base: String,
  here: String,
  location: String,
  runner: String,
  production: String,
}

/// Acme with project Web and its production environment; the organization
/// shares `API_TOKEN`, Web has `BASE_URL` and `SIGNING_KEY`, production its own
/// `BASE_URL`.
async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let project = app.project(&cookie, &org).await;
  let (location, runner) = app.location(&cookie, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let here = format!("{base}/projects/{project}");
  let production = created(
    &app,
    &format!("{here}/environments"),
    &cookie,
    json!({ "name": "production" }),
  )
  .await;
  for (at, body) in [
    (
      &base,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "org-token-value" }),
    ),
    (
      &here,
      json!({ "kind": "plain", "name": "BASE_URL", "value": "https://web.example.com" }),
    ),
    (
      &here,
      json!({ "kind": "secret", "name": "SIGNING_KEY", "value": "signing-key-value" }),
    ),
    (
      &here,
      json!({ "kind": "plain", "name": "BASE_URL", "value": "https://www.example.com", "environmentId": production }),
    ),
  ] {
    created(&app, &format!("{at}/variables"), &cookie, body).await;
  }
  Place {
    app,
    cookie,
    org,
    base,
    here,
    location,
    runner,
    production,
  }
}

impl Place {
  async fn check(&self, name: &str, environment: Option<&str>, config: Value) -> String {
    created(
      &self.app,
      &format!("{}/checks", self.here),
      &self.cookie,
      json!({ "name": name, "kind": "http", "environmentId": environment, "intervalSeconds": 300,
              "locations": [self.location], "config": config }),
    )
    .await
  }

  /// The project's rows, optionally as checks in `environment` read them.
  async fn rows(&self, environment: Option<&str>) -> Vec<Value> {
    let path = match environment {
      Some(environment) => format!("{}/variables?environment={environment}", self.here),
      None => format!("{}/variables", self.here),
    };
    let listed = self.app.get(&path, &self.cookie).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    listed.body.as_array().unwrap().clone()
  }

  async fn row(&self, name: &str, level: &str) -> Value {
    self
      .rows(None)
      .await
      .into_iter()
      .find(|row| row["name"] == name && row["level"] == level)
      .unwrap_or_else(|| panic!("no {level} {name}"))
  }

  /// The path of a row, under its owner.
  fn path(&self, row: &Value) -> String {
    let at = if row["level"] == "organization" {
      &self.base
    } else {
      &self.here
    };
    format!("{at}/variables/{}", row["id"].as_str().unwrap())
  }

  async fn delete(&self, row: &Value, fallback: bool) -> common::Response {
    let path = format!("{}?fallback={fallback}", self.path(row));
    self.app.request(Method::DELETE, &path, Some(&self.cookie), None).await
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn deleting_a_variable_checks_read_is_refused_unless_they_fall_back_by_consent(pool: PgPool) {
  let p = place(pool).await;
  let signed = p
    .check(
      "Signed webhook",
      Some(&p.production),
      json!({ "url": "{{BASE_URL}}/hook", "headers": [{ "name": "X-Signature", "value": "{{SIGNING_KEY}}" }] }),
    )
    .await;
  p.check(
    "Homepage",
    None,
    json!({ "url": "https://example.com", "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }] }),
  )
  .await;

  // Nothing else defines SIGNING_KEY: refused, naming the check.
  let key = p.row("SIGNING_KEY", "project").await;
  assert_eq!(key["usedBy"], 1);
  let impact = p.app.get(&format!("{}/impact", p.path(&key)), &p.cookie).await;
  assert_eq!(impact.body["checks"][0]["name"], "Signed webhook", "{}", impact.body);
  assert!(impact.body["fallback"].is_null());
  assert!(
    impact.body["refused"]
      .as_str()
      .unwrap()
      .contains("nothing else defines it")
  );
  for fallback in [false, true] {
    let refused = p.delete(&key, fallback).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(
      refused.body["error"]["message"],
      "Signed webhook reads SIGNING_KEY, and nothing else defines it; point them elsewhere or delete them first"
    );
  }

  // Production's BASE_URL has the project's under it: only with consent.
  let production = p.row("BASE_URL", "environment").await;
  let impact = p.app.get(&format!("{}/impact", p.path(&production)), &p.cookie).await;
  assert!(impact.body["refused"].is_null(), "{}", impact.body);
  assert_eq!(impact.body["fallback"]["level"], "project");
  assert_eq!(impact.body["fallback"]["value"], "https://web.example.com");
  let refused = p.delete(&production, false).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("would read the project's value instead"),
    "{}",
    refused.body
  );
  assert_eq!(p.delete(&production, true).await.status, StatusCode::NO_CONTENT);
  let run = p
    .app
    .request(
      Method::POST,
      &format!("{}/checks/{signed}/run", p.here),
      Some(&p.cookie),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  let jobs = claim(&p.app, &p.runner).await;
  let env = &jobs.iter().find(|(check, _)| check == signed.as_str()).unwrap().1;
  assert!(
    env.contains(&("BASE_URL".to_owned(), "https://web.example.com".to_owned(), false)),
    "{env:?}"
  );

  // The organization's API_TOKEN has nothing broader; once the project sets
  // its own, the organization's is read by nothing and goes.
  let shared = p.row("API_TOKEN", "organization").await;
  assert_eq!(p.delete(&shared, true).await.status, StatusCode::CONFLICT);
  created(
    &p.app,
    &format!("{}/variables", p.here),
    &p.cookie,
    json!({ "kind": "secret", "name": "API_TOKEN", "value": "web-token-value" }),
  )
  .await;
  let shared = p.row("API_TOKEN", "organization").await;
  assert_eq!(shared["usedBy"], 0);
  assert_eq!(shared["hiddenBy"]["level"], "project");
  assert_eq!(p.delete(&shared, false).await.status, StatusCode::NO_CONTENT);

  // A check cannot be saved reading a name nothing defines.
  let unknown = p
    .app
    .post(
      &format!("{}/checks", p.here),
      &p.cookie,
      json!({ "name": "Nope", "kind": "http", "intervalSeconds": 300, "locations": [p.location],
              "config": { "url": "https://example.com/{{GONE}}" } }),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(unknown.body["error"]["field"], "config.url");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_variable_says_what_reads_it_what_hides_it_and_each_version(pool: PgPool) {
  let p = place(pool).await;
  p.check(
    "Home in production",
    Some(&p.production),
    json!({ "url": "{{BASE_URL}}/" }),
  )
  .await;
  p.check("Home", None, json!({ "url": "{{BASE_URL}}/" })).await;

  // Every row the project's checks read, the hidden ones marked.
  let everything = p.rows(None).await;
  let names: Vec<(&str, &str)> = everything
    .iter()
    .map(|row| (row["name"].as_str().unwrap(), row["level"].as_str().unwrap()))
    .collect();
  assert_eq!(
    names,
    [
      ("API_TOKEN", "organization"),
      ("BASE_URL", "environment"),
      ("BASE_URL", "project"),
      ("SIGNING_KEY", "project")
    ]
  );
  let in_production = p.rows(Some("production")).await;
  let project_url = in_production
    .iter()
    .find(|row| row["name"] == "BASE_URL" && row["level"] == "project")
    .unwrap();
  assert_eq!(
    project_url["hiddenBy"],
    json!({ "level": "environment", "environment": "production" })
  );
  assert_eq!(project_url["usedBy"], 1, "only Home reads the project's");
  let missing = p
    .app
    .get(&format!("{}/variables?environment=nowhere", p.here), &p.cookie)
    .await;
  assert_eq!(missing.status, StatusCode::NOT_FOUND);

  let url = p.row("BASE_URL", "environment").await;
  let detail = p.app.get(&p.path(&url), &p.cookie).await;
  assert_eq!(
    detail.body["checks"][0]["name"], "Home in production",
    "{}",
    detail.body
  );
  assert_eq!(detail.body["checks"][0]["environment"], "production");
  assert_eq!(detail.body["can"], json!(["edit"]));

  // A new value is a new version; a secret's is never sent back.
  let key = p.row("SIGNING_KEY", "project").await;
  let replaced = p
    .app
    .request(
      Method::PATCH,
      &p.path(&key),
      Some(&p.cookie),
      Some(json!({ "value": "rotated-signing-key" })),
    )
    .await;
  assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
  assert_eq!(replaced.body["version"], 2);
  assert!(replaced.body["value"].is_null());
  let detail = p.app.get(&p.path(&key), &p.cookie).await;
  let versions = detail.body["versions"].as_array().unwrap();
  assert_eq!(versions.len(), 2);
  assert_eq!(versions[0]["version"], 2);
  assert_eq!(versions[0]["setBy"], "Salama");
  assert!(versions[1]["supersededAt"].is_string());
  assert!(!detail.body.to_string().contains("signing-key-value"));
  assert!(!detail.body.to_string().contains("rotated-signing-key"));

  // A plain value made secret is a version too, and stops being shown.
  let made_secret = p
    .app
    .request(
      Method::PATCH,
      &p.path(&url),
      Some(&p.cookie),
      Some(json!({ "value": "https://www.example.com", "kind": "secret" })),
    )
    .await;
  assert_eq!(made_secret.status, StatusCode::OK, "{}", made_secret.body);
  assert_eq!(made_secret.body["kind"], "secret");
  assert_eq!(made_secret.body["version"], 2);
  assert!(made_secret.body["value"].is_null());
  let unchanged = p
    .app
    .request(
      Method::PATCH,
      &p.path(&url),
      Some(&p.cookie),
      Some(json!({ "value": "" })),
    )
    .await;
  assert_eq!(unchanged.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(unchanged.body["error"]["field"], "value");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_job_gets_exactly_the_names_its_definition_reads(pool: PgPool) {
  let p = place(pool).await;
  let browser = created(
    &p.app,
    &format!("{}/checks", p.here),
    &p.cookie,
    json!({ "name": "Sign in", "kind": "browser", "intervalSeconds": 600, "locations": [p.location],
            "config": { "script": "// API_TOKEN and SIGNING_KEY are not read here\nconst { BASE_URL } = process.env;\ntest('home', async ({ page }) => { await page.goto(BASE_URL); });" } }),
  )
  .await;
  let run = p
    .app
    .request(
      Method::POST,
      &format!("{}/checks/{browser}/run", p.here),
      Some(&p.cookie),
      None,
    )
    .await;
  assert_eq!(run.status, StatusCode::ACCEPTED, "{}", run.body);
  let jobs = claim(&p.app, &p.runner).await;
  assert_eq!(
    jobs[0].1,
    [("BASE_URL".to_owned(), "https://web.example.com".to_owned(), false)]
  );
  let check = p.app.get(&format!("{}/checks/{browser}", p.here), &p.cookie).await;
  assert_eq!(check.status, StatusCode::OK);
  let url = p.row("BASE_URL", "project").await;
  assert!(url["lastUsedAt"].is_string(), "{url}");
  assert!(p.row("SIGNING_KEY", "project").await["lastUsedAt"].is_null());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn viewers_read_values_and_change_none(pool: PgPool) {
  let p = place(pool).await;
  let viewer = join(&p.app, &p.org, "viewer@example.com", "viewer").await;
  let across = p.app.get(&format!("{}/variables", p.base), &viewer).await;
  assert_eq!(across.status, StatusCode::OK, "{}", across.body);
  let items = across.body["items"].as_array().unwrap();
  assert_eq!(items.len(), 4, "{}", across.body);
  assert!(items.iter().all(|row| row["can"] == json!([])), "{}", across.body);
  assert!(!across.body.to_string().contains("org-token-value"));
  let secrets = p
    .app
    .get(&format!("{}/variables?kind=secret&q=token", p.base), &viewer)
    .await;
  let names: Vec<&str> = secrets.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|row| row["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["API_TOKEN"]);
  let refused = p
    .app
    .post(
      &format!("{}/variables", p.here),
      &viewer,
      json!({ "kind": "plain", "name": "X", "value": "1" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let shared = p.row("API_TOKEN", "organization").await;
  let removed = p
    .app
    .request(Method::DELETE, &p.path(&shared), Some(&viewer), None)
    .await;
  assert_eq!(removed.status, StatusCode::FORBIDDEN, "{}", removed.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn what_a_location_or_trust_policy_names_is_kept(pool: PgPool) {
  let p = place(pool).await;
  let ca = created(
    &p.app,
    &format!("{}/variables", p.base),
    &p.cookie,
    json!({ "kind": "secret", "name": "CORP_CA", "value": "-----BEGIN CERTIFICATE-----\nca\n-----END CERTIFICATE-----" }),
  )
  .await;
  let location = p
    .app
    .request(
      Method::PATCH,
      &format!("{}/locations/{}", p.base, p.location),
      Some(&p.cookie),
      Some(json!({ "tls": { "caBundle": "{{CORP_CA}}" } })),
    )
    .await;
  assert_eq!(location.status, StatusCode::OK, "{}", location.body);
  let path = format!("{}/variables/{ca}", p.base);
  let detail = p.app.get(&path, &p.cookie).await;
  assert_eq!(detail.body["locations"][0]["id"], json!(p.location), "{}", detail.body);
  let refused = p.app.request(Method::DELETE, &path, Some(&p.cookie), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert!(
    refused.body["error"]["message"]
      .as_str()
      .unwrap()
      .contains("reads CORP_CA")
  );

  let policy = p
    .app
    .post(
      &format!("{}/trust-policies", p.here),
      &p.cookie,
      json!({ "name": "deploys", "provider": "github", "audience": "https://ferricheck.example.com",
              "scopes": ["checks:read"], "conditions": [{ "claim": "repository_owner", "value": "acme" }],
              "environmentIds": [p.production] }),
    )
    .await;
  assert_eq!(policy.status, StatusCode::CREATED, "{}", policy.body);
  assert_eq!(policy.body["environmentIds"], json!([p.production]));
  let environment = format!("{}/environments/{}", p.here, p.production);
  let refused = p.app.request(Method::DELETE, &environment, Some(&p.cookie), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  assert_eq!(
    refused.body["error"]["message"],
    "the CI trust policy deploys releases production's values; take it out of it first"
  );
  let narrowed = p
    .app
    .request(
      Method::PUT,
      &format!("{}/trust-policies/{}", p.here, policy.body["id"].as_str().unwrap()),
      Some(&p.cookie),
      Some(
        json!({ "name": "deploys", "provider": "github", "audience": "https://ferricheck.example.com",
                   "scopes": ["checks:read"], "conditions": [{ "claim": "repository_owner", "value": "acme" }],
                   "environmentIds": [] }),
      ),
    )
    .await;
  assert_eq!(narrowed.status, StatusCode::OK, "{}", narrowed.body);
  let gone = p.app.request(Method::DELETE, &environment, Some(&p.cookie), None).await;
  assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
}
