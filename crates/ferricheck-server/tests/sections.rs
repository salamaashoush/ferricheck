#![cfg(test)]
//! The organization's own page of each project section: checks, runs,
//! suite runs, sessions, AI drafts, tunnels and maintenance across every
//! project the caller reaches, narrowed by `?project=`, never showing
//! another organization's objects or a project the caller does not reach.

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const PUBLIC_LOCATION: &str = "00000000-0000-0000-0000-000000000001";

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

async fn new_project(app: &TestApp, cookie: &str, org: &str, name: &str) -> (Uuid, String) {
  let created = app
    .post(&format!("/api/v1/orgs/{org}/projects"), cookie, json!({ "name": name }))
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["id"].as_str().unwrap().parse().unwrap(),
    created.body["slug"].as_str().unwrap().to_owned(),
  )
}

/// Everything a section lists, one of each in `project`, by kind.
struct Made {
  check: String,
  run: String,
  suite_run: String,
  session: String,
  draft: String,
  tunnel: String,
  window: String,
}

async fn fill(app: &TestApp, cookie: &str, org: &str, project: &str, name: &str) -> Made {
  let base = format!("/api/v1/orgs/{org}/projects/{project}");
  let check = app
    .post(
      &format!("{base}/checks"),
      cookie,
      json!({ "name": format!("{name} backups"), "kind": "heartbeat", "config": { "periodSeconds": 3600 },
              "intervalSeconds": 3600 }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let check: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  let run: Uuid = sqlx::query_scalar(
    "INSERT INTO runs (org_id, check_id, location_id, trigger, status, started_at, duration_ms)
     SELECT p.org_id, $1, $2, 'schedule', 'failed', now(), 10 FROM checks c JOIN projects p ON p.id = c.project_id
     WHERE c.id = $1 RETURNING id",
  )
  .bind(check)
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let suite_run: Uuid = sqlx::query_scalar(
    "INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, source, branch, status, total)
     SELECT p.org_id, p.id, $2, 'test', 'm', 'l', 'e2e', 'main', 'passed', 1 FROM projects p
     WHERE p.org_id = (SELECT id FROM organizations WHERE slug = $3) AND p.slug = $1 RETURNING id",
  )
  .bind(project)
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .bind(org)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let session: Uuid = sqlx::query_scalar(
    "INSERT INTO browser_sessions (org_id, project_id, location_id, kind, name, max_seconds, idle_seconds)
     SELECT p.org_id, p.id, $2, 'ferridriver', $4, 600, 300 FROM projects p
     WHERE p.org_id = (SELECT id FROM organizations WHERE slug = $3) AND p.slug = $1 RETURNING id",
  )
  .bind(project)
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .bind(org)
  .bind(format!("{name} session"))
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let draft: Uuid = sqlx::query_scalar(
    "INSERT INTO check_drafts (org_id, project_id, goal, url, status)
     SELECT p.org_id, p.id, 'log in', 'https://example.com', 'ready' FROM projects p
     WHERE p.org_id = (SELECT id FROM organizations WHERE slug = $2) AND p.slug = $1 RETURNING id",
  )
  .bind(project)
  .bind(org)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let tunnel = app
    .post(
      &format!("{base}/tunnels"),
      cookie,
      json!({ "name": format!("{}-office", name.to_lowercase()) }),
    )
    .await;
  assert_eq!(tunnel.status, StatusCode::CREATED, "{}", tunnel.body);
  let window = app
    .post(
      &format!("{base}/maintenance"),
      cookie,
      json!({ "name": format!("{name} deploy"), "startsAt": "2030-01-01T00:00:00Z",
              "endsAt": "2030-01-01T01:00:00Z", "everyCheck": true }),
    )
    .await;
  assert_eq!(window.status, StatusCode::CREATED, "{}", window.body);
  Made {
    check: check.to_string(),
    run: run.to_string(),
    suite_run: suite_run.to_string(),
    session: session.to_string(),
    draft: draft.to_string(),
    tunnel: tunnel.body["tunnel"]["id"].as_str().unwrap().to_owned(),
    window: window.body["id"].as_str().unwrap().to_owned(),
  }
}

fn items(value: &Value) -> Vec<Value> {
  value["items"]
    .as_array()
    .or_else(|| value.as_array())
    .cloned()
    .unwrap_or_default()
}

fn ids(value: &Value) -> Vec<String> {
  let mut ids: Vec<String> = items(value)
    .iter()
    .filter_map(|item| item["id"].as_str().map(str::to_owned))
    .collect();
  ids.sort();
  ids
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
  ids.sort();
  ids
}

/// What a section holds of a project's.
type Of = fn(&Made) -> &str;

/// Each section's organization route and what it holds of a project's.
const SECTIONS: &[(&str, Of)] = &[
  ("checks", |m| &m.check),
  ("runs", |m| &m.run),
  ("suite-runs", |m| &m.suite_run),
  ("sessions", |m| &m.session),
  ("drafts", |m| &m.draft),
  ("tunnels", |m| &m.tunnel),
  ("maintenance", |m| &m.window),
];

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sections_list_the_projects_the_caller_reaches(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let (_, beta) = new_project(&app, &owner, &org, "Beta").await;
  let mine = fill(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = fill(&app, &owner, &org, &beta, "Beta").await;
  let (other, elsewhere) = app.signup("other@example.com", "Elsewhere").await;
  let (_, gamma) = new_project(&app, &other, &elsewhere, "Gamma").await;
  let foreign = fill(&app, &other, &elsewhere, &gamma, "Gamma").await;

  let (pat, pat_id) = join(&app, &org, "pat@example.com", "guest").await;
  let granted = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/projects/{alpha}/members"),
      Some(&owner),
      Some(json!({ "userId": pat_id, "role": "member" })),
    )
    .await;
  assert_eq!(granted.status, StatusCode::NO_CONTENT, "{}", granted.body);

  let base = format!("/api/v1/orgs/{org}");
  for (section, of) in SECTIONS {
    let all = app.get(&format!("{base}/{section}"), &owner).await;
    assert_eq!(all.status, StatusCode::OK, "{section}: {}", all.body);
    let listed = ids(&all.body);
    assert!(
      listed.contains(&of(&mine).to_owned()) && listed.contains(&of(&theirs).to_owned()),
      "{section} lists every project's to the owner: {listed:?}"
    );
    assert!(
      !listed.contains(&of(&foreign).to_owned()),
      "{section} never lists another organization's"
    );
    for item in items(&all.body) {
      let slug = item["projectSlug"].as_str();
      assert!(
        slug.is_none_or(|slug| slug == alpha || slug == beta),
        "{section} names each object's project: {item}"
      );
    }

    let narrowed = app.get(&format!("{base}/{section}?project={beta}"), &owner).await;
    assert_eq!(narrowed.status, StatusCode::OK, "{section}: {}", narrowed.body);
    let listed = ids(&narrowed.body);
    assert!(
      listed.contains(&of(&theirs).to_owned()) && !listed.contains(&of(&mine).to_owned()),
      "{section}?project={beta} holds only Beta's: {listed:?}"
    );
    let both = app
      .get(&format!("{base}/{section}?project={alpha}&project={beta}"), &owner)
      .await;
    let listed = ids(&both.body);
    assert!(
      listed.contains(&of(&theirs).to_owned()) && listed.contains(&of(&mine).to_owned()),
      "the facet repeats: {listed:?}"
    );

    let guest = app.get(&format!("{base}/{section}"), &pat).await;
    assert_eq!(guest.status, StatusCode::OK, "{section}: {}", guest.body);
    let listed = ids(&guest.body);
    assert!(
      listed.contains(&of(&mine).to_owned()) && !listed.contains(&of(&theirs).to_owned()),
      "a guest's {section} holds only the project they reach: {listed:?}"
    );
    assert_eq!(
      app.get(&format!("{base}/{section}?project={beta}"), &pat).await.status,
      StatusCode::NOT_FOUND,
      "{section}: a project the guest does not reach is not found"
    );
    // The first account is staff, who may look into any organization;
    // anyone else is refused one they do not belong to.
    assert_eq!(
      app.get(&format!("{base}/{section}"), &other).await.status,
      StatusCode::NOT_FOUND,
      "{section}: another organization's page is not found"
    );
    let theirs_only = ids(
      &app
        .get(&format!("/api/v1/orgs/{elsewhere}/{section}"), &other)
        .await
        .body,
    );
    assert!(
      theirs_only.contains(&of(&foreign).to_owned())
        && !theirs_only.contains(&of(&mine).to_owned())
        && !theirs_only.contains(&of(&theirs).to_owned()),
      "{section}: each organization lists its own"
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_key_reads_sections_with_checks_read_alone(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let mine = fill(&app, &owner, &org, &alpha, "Alpha").await;
  let base = format!("/api/v1/orgs/{org}");
  let made = app
    .post(
      &format!("{base}/api-keys"),
      &owner,
      json!({ "name": "reader", "scopes": ["checks:read"] }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let reader = made.body["token"].as_str().unwrap().to_owned();
  for (section, of) in SECTIONS.iter().filter(|(section, _)| *section != "maintenance") {
    let listed = app.get(&format!("{base}/{section}"), &reader).await;
    assert_eq!(listed.status, StatusCode::OK, "{section}: {}", listed.body);
    assert!(
      ids(&listed.body).contains(&of(&mine).to_owned()),
      "{section}: {}",
      listed.body
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sections_page_across_projects(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let (_, beta) = new_project(&app, &owner, &org, "Beta").await;
  let mine = fill(&app, &owner, &org, &alpha, "Alpha").await;
  let theirs = fill(&app, &owner, &org, &beta, "Beta").await;
  let base = format!("/api/v1/orgs/{org}");
  for (section, of) in [
    ("runs", (|m| &m.run) as Of),
    ("suite-runs", |m| &m.suite_run),
    ("sessions", |m| &m.session),
    ("drafts", |m| &m.draft),
  ] {
    let first = app.get(&format!("{base}/{section}?limit=1"), &owner).await;
    assert_eq!(first.status, StatusCode::OK, "{section}: {}", first.body);
    assert_eq!(items(&first.body).len(), 1, "{section}: {}", first.body);
    let cursor = first.body["nextCursor"]
      .as_str()
      .unwrap_or_else(|| panic!("{section} pages: {}", first.body))
      .to_owned();
    let second = app
      .get(&format!("{base}/{section}?limit=1&before={cursor}"), &owner)
      .await;
    assert_eq!(items(&second.body).len(), 1, "{section}: {}", second.body);
    assert_eq!(
      sorted(vec![ids(&first.body).remove(0), ids(&second.body).remove(0)]),
      sorted(vec![of(&mine).to_owned(), of(&theirs).to_owned()]),
      "{section}: newest first, one page each"
    );
    assert!(second.body["nextCursor"].is_null(), "{section}: nothing after the last");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn status_pages_narrow_to_a_projects_checks(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let (_, beta) = new_project(&app, &owner, &org, "Beta").await;
  let mine = fill(&app, &owner, &org, &alpha, "Alpha").await;
  let base = format!("/api/v1/orgs/{org}");
  let page = app
    .post(
      &format!("{base}/status-pages"),
      &owner,
      json!({ "title": "Alpha status", "slug": "alpha-status" }),
    )
    .await;
  assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
  let page_id = page.body["page"]["id"]
    .as_str()
    .or_else(|| page.body["id"].as_str())
    .unwrap()
    .to_owned();
  let set = app
    .request(
      Method::PUT,
      &format!("{base}/status-pages/{page_id}/components"),
      Some(&owner),
      Some(json!([{ "checkId": mine.check, "name": "Backups" }])),
    )
    .await;
  assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.body);
  let empty = app
    .post(
      &format!("{base}/status-pages"),
      &owner,
      json!({ "title": "Empty", "slug": "empty-status" }),
    )
    .await;
  assert_eq!(empty.status, StatusCode::CREATED, "{}", empty.body);

  assert_eq!(
    ids(&app.get(&format!("{base}/status-pages"), &owner).await.body).len(),
    2
  );
  assert_eq!(
    ids(
      &app
        .get(&format!("{base}/status-pages?project={alpha}"), &owner)
        .await
        .body
    ),
    vec![page_id],
    "Alpha's status pages are the ones showing its checks"
  );
  assert!(
    ids(
      &app
        .get(&format!("{base}/status-pages?project={beta}"), &owner)
        .await
        .body
    )
    .is_empty(),
    "no page shows Beta's checks"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn section_names_cannot_be_slugs(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  for name in ["checks", "runs", "suites", "sessions", "drafts", "tunnels", "locations"] {
    let refused = app
      .post(&format!("/api/v1/orgs/{org}/projects"), &owner, json!({ "name": name }))
      .await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{name} names an organization page: {}",
      refused.body
    );
  }
}
