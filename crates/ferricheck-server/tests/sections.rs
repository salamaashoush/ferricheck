#![cfg(test)]
//! The organization's own page of each project section: checks, runs,
//! suite runs, sessions, agent runs, tunnels, maintenance, alert routes,
//! environments and browser files across every project the caller reaches,
//! narrowed by `?project=`, never showing another organization's objects or
//! a project the caller does not reach.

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
  route: String,
  environment: String,
  file: String,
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
  // A run, with the hourly rollup recording writes beside it.
  let run: Uuid = sqlx::query_scalar(
    "WITH r AS (
       INSERT INTO runs (org_id, check_id, location_id, trigger, status, started_at, duration_ms)
       SELECT p.org_id, $1, $2, 'schedule', 'failed', now(), 10 FROM checks c JOIN projects p ON p.id = c.project_id
       WHERE c.id = $1 RETURNING id, started_at
     ),
     rolled AS (
       INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram)
       SELECT $1, $2, date_trunc('hour', started_at), 1, 1, 0, 10, array_fill(0, ARRAY[2]) || 1 || array_fill(0, ARRAY[22])
       FROM r
     )
     SELECT id FROM r",
  )
  .bind(check)
  .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let suite_run: Uuid = sqlx::query_scalar(
    "WITH p AS (SELECT p.org_id, p.id FROM projects p
                 WHERE p.org_id = (SELECT id FROM organizations WHERE slug = $3) AND p.slug = $1),
          s AS (INSERT INTO suites (org_id, project_id, source, name) SELECT org_id, id, 'e2e', 'e2e' FROM p
                RETURNING id)
     INSERT INTO suite_runs (org_id, project_id, location_id, mode, manifest, listing, suite_id, branch, status, total)
     SELECT p.org_id, p.id, $2, 'test', 'm', 'l', s.id, 'main', 'passed', 1 FROM p, s RETURNING id",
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
    "INSERT INTO agent_runs (org_id, project_id, kind, goal, url, model, max_turns, max_seconds, max_micros)
     SELECT p.org_id, p.id, 'author', 'log in', 'https://example.com', 'test', 1, 60, 10000 FROM projects p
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
  let (route, environment, file) = configure(app, cookie, org, &base, name).await;
  Made {
    check: check.to_string(),
    run: run.to_string(),
    suite_run: suite_run.to_string(),
    session: session.to_string(),
    draft: draft.to_string(),
    tunnel: tunnel.body["tunnel"]["id"].as_str().unwrap().to_owned(),
    window: window.body["id"].as_str().unwrap().to_owned(),
    route,
    environment,
    file,
  }
}

/// What the project's checks read and where its incidents go: a route to a
/// new channel, an environment and a browser file. Returns their ids.
async fn configure(app: &TestApp, cookie: &str, org: &str, base: &str, name: &str) -> (String, String, String) {
  let channel = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      cookie,
      json!({ "name": format!("{name} on-call"), "config": { "kind": "email", "to": ["oncall@example.com"] } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let route = app
    .post(
      &format!("{base}/alert-routes"),
      cookie,
      json!({ "channelId": channel.body["id"] }),
    )
    .await;
  assert_eq!(route.status, StatusCode::CREATED, "{}", route.body);
  let environment = app
    .post(&format!("{base}/environments"), cookie, json!({ "name": "staging" }))
    .await;
  assert_eq!(environment.status, StatusCode::CREATED, "{}", environment.body);
  let file = app
    .post(
      &format!("{base}/browser-files"),
      cookie,
      json!({ "kind": "storage_state", "name": "signed-in", "content": "{\"cookies\": [], \"origins\": []}" }),
    )
    .await;
  assert_eq!(file.status, StatusCode::CREATED, "{}", file.body);
  let id = |made: &common::Response| made.body["id"].as_str().unwrap().to_owned();
  (id(&route), id(&environment), id(&file))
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
  ("agent-runs", |m| &m.draft),
  ("tunnels", |m| &m.tunnel),
  ("maintenance", |m| &m.window),
  ("alert-routes", |m| &m.route),
  ("environments", |m| &m.environment),
  ("browser-files", |m| &m.file),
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
    // Someone outside an organization, not staff, is refused its page.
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
  for (section, of) in SECTIONS
    .iter()
    .filter(|(section, _)| !matches!(*section, "maintenance" | "alert-routes"))
  {
    let listed = app.get(&format!("{base}/{section}"), &reader).await;
    assert_eq!(listed.status, StatusCode::OK, "{section}: {}", listed.body);
    assert!(
      ids(&listed.body).contains(&of(&mine).to_owned()),
      "{section}: {}",
      listed.body
    );
  }
}

/// Alert routes are alerting: a key reads them with `alerting:read`, and
/// one holding only `checks:read` is refused them.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_key_reads_alert_routes_with_alerting_read(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let mine = fill(&app, &owner, &org, &alpha, "Alpha").await;
  let base = format!("/api/v1/orgs/{org}");
  let key = |scopes: Value| {
    let (app, owner, base) = (&app, &owner, &base);
    async move {
      let made = app
        .post(
          &format!("{base}/api-keys"),
          owner,
          json!({ "name": "reader", "scopes": scopes }),
        )
        .await;
      assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
      made.body["token"].as_str().unwrap().to_owned()
    }
  };
  let alerting = key(json!(["alerting:read"])).await;
  let listed = app.get(&format!("{base}/alert-routes"), &alerting).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert!(ids(&listed.body).contains(&mine.route), "{}", listed.body);
  let checks = key(json!(["checks:read"])).await;
  assert_eq!(
    app.get(&format!("{base}/alert-routes"), &checks).await.status,
    StatusCode::FORBIDDEN
  );
}

/// The organization's usage by project holds the projects the caller
/// reaches, narrowed by `?project=`; inside a project its share comes with
/// the organization's whole.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn usage_splits_by_project(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (_, alpha) = new_project(&app, &owner, &org, "Alpha").await;
  let (_, beta) = new_project(&app, &owner, &org, "Beta").await;
  fill(&app, &owner, &org, &alpha, "Alpha").await;
  fill(&app, &owner, &org, &beta, "Beta").await;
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
  let slugs = |body: &Value| {
    let mut slugs: Vec<String> = body["items"]
      .as_array()
      .unwrap()
      .iter()
      .map(|row| row["projectSlug"].as_str().unwrap().to_owned())
      .collect();
    slugs.sort();
    slugs
  };

  let all = app.get(&format!("{base}/usage/projects"), &owner).await;
  assert_eq!(all.status, StatusCode::OK, "{}", all.body);
  assert!(
    slugs(&all.body).contains(&alpha) && slugs(&all.body).contains(&beta),
    "{}",
    all.body
  );
  let row = all.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|row| row["projectSlug"] == alpha)
    .unwrap();
  assert_eq!(row["checks"], 1, "{row}");
  assert_eq!(row["runs"], 1, "the run fill made today: {row}");
  assert_eq!(row["sessions"], 1, "{row}");
  assert_eq!(row["suiteRuns"], 1, "{row}");

  let narrowed = app.get(&format!("{base}/usage/projects?project={beta}"), &owner).await;
  assert_eq!(slugs(&narrowed.body), vec![beta.clone()]);
  let guest = app.get(&format!("{base}/usage/projects"), &pat).await;
  assert_eq!(guest.status, StatusCode::OK, "{}", guest.body);
  assert_eq!(
    slugs(&guest.body),
    vec![alpha.clone()],
    "a guest sees only what they reach"
  );
  assert_eq!(
    app
      .get(&format!("{base}/usage/projects?project={beta}"), &pat)
      .await
      .status,
    StatusCode::NOT_FOUND
  );

  let share = app.get(&format!("{base}/projects/{alpha}/usage"), &pat).await;
  assert_eq!(share.status, StatusCode::OK, "{}", share.body);
  assert_eq!(share.body["project"]["projectSlug"], alpha.as_str());
  assert_eq!(share.body["project"]["runs"], 1);
  assert!(
    share.body["organization"]["runs"].as_i64().unwrap() >= 2,
    "the organization's whole counts every project: {}",
    share.body
  );
  let today: i64 = share.body["days"]
    .as_array()
    .unwrap()
    .iter()
    .map(|day| day["apiRuns"].as_i64().unwrap() + day["browserRuns"].as_i64().unwrap())
    .sum();
  assert_eq!(today, 1, "its runs by day add up to its runs");
  assert_eq!(
    app.get(&format!("{base}/projects/{beta}/usage"), &pat).await.status,
    StatusCode::NOT_FOUND,
    "nor another project's share"
  );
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
  let sections: [(&str, Of); 6] = [
    ("runs", |m| &m.run),
    ("suite-runs", |m| &m.suite_run),
    ("sessions", |m| &m.session),
    ("agent-runs", |m| &m.draft),
    ("environments", |m| &m.environment),
    ("browser-files", |m| &m.file),
  ];
  for (section, of) in sections {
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
    .post(
      &format!("{base}/status-pages/{page_id}/components"),
      &owner,
      json!({ "name": "Backups", "checkIds": [mine.check] }),
    )
    .await;
  assert_eq!(set.status, StatusCode::CREATED, "{}", set.body);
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
  for name in [
    "checks",
    "runs",
    "suites",
    "sessions",
    "drafts",
    "agent-runs",
    "tunnels",
    "locations",
    "alerts",
    "variables",
    "usage",
  ] {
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

/// A project named after a section moves aside when the section arrives:
/// 0046 for the project sections, 0047 for alerts, variables and usage. It
/// takes the name with "-project" after it, or the next free number when
/// another project or alias holds that, and an alias naming a section is
/// dropped, since its links now open the organization's page.
#[sqlx::test(migrations = false)]
async fn projects_named_after_sections_move_aside(pool: PgPool) {
  ferricheck_server::MIGRATOR.run_to(45, &pool).await.unwrap();
  let org: Uuid = sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ('acme', 'Acme') RETURNING id")
    .fetch_one(&pool)
    .await
    .unwrap();
  let project = |slug: &'static str| {
    let pool = &pool;
    async move {
      let id: Uuid = sqlx::query_scalar("INSERT INTO projects (org_id, slug, name) VALUES ($1, $2, $2) RETURNING id")
        .bind(org)
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap();
      sqlx::query("INSERT INTO project_slugs (org_id, project_id, slug) VALUES ($1, $2, $3)")
        .bind(org)
        .bind(id)
        .bind(slug)
        .execute(pool)
        .await
        .unwrap();
      id
    }
  };
  let alias = |project: Uuid, slug: &'static str| {
    let pool = &pool;
    async move {
      sqlx::query("INSERT INTO project_slugs (org_id, project_id, slug, replaced_at) VALUES ($1, $2, $3, now())")
        .bind(org)
        .bind(project)
        .bind(slug)
        .execute(pool)
        .await
        .unwrap();
    }
  };
  let slug_of = |id: Uuid| {
    let pool = &pool;
    async move {
      sqlx::query_scalar::<_, String>("SELECT slug FROM projects WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    }
  };
  let slugs_of = |id: Uuid| {
    let pool = &pool;
    async move {
      sqlx::query_scalar::<_, String>("SELECT slug FROM project_slugs WHERE project_id = $1 ORDER BY slug")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
    }
  };

  let checks = project("checks").await;
  let runs = project("runs").await;
  project("runs-project").await;
  let web = project("web").await;
  alias(web, "tunnels").await;
  alias(web, "old-web").await;
  // Free until 0047 reserves them.
  let alerts = project("alerts").await;
  let usage = project("usage").await;
  let held = project("archive").await;
  alias(held, "usage-project").await;
  let variables = project("variables").await;
  alias(web, "variables-old").await;

  ferricheck_server::MIGRATOR.run_to(46, &pool).await.unwrap();
  assert_eq!(slug_of(checks).await, "checks-project");
  assert_eq!(
    slugs_of(checks).await,
    vec!["checks-project"],
    "its own slug moves with it"
  );
  assert_eq!(
    slug_of(runs).await,
    "runs-project-2",
    "a name another project holds is skipped"
  );
  assert_eq!(slug_of(web).await, "web", "a project with a free name keeps it");
  assert_eq!(
    slugs_of(web).await,
    vec!["old-web", "variables-old", "web"],
    "an alias naming a section is dropped, the others stay"
  );
  assert_eq!(slug_of(alerts).await, "alerts", "0046 leaves the later sections alone");

  ferricheck_server::MIGRATOR.run_to(47, &pool).await.unwrap();
  assert_eq!(slug_of(alerts).await, "alerts-project");
  assert_eq!(
    slug_of(usage).await,
    "usage-project-2",
    "a name another project holds as an alias is skipped"
  );
  assert_eq!(slugs_of(usage).await, vec!["usage-project-2"]);
  assert_eq!(slug_of(variables).await, "variables-project");
  assert_eq!(slugs_of(held).await, vec!["archive", "usage-project"]);
  assert_eq!(slug_of(web).await, "web");

  let refused = sqlx::query("INSERT INTO projects (org_id, slug, name) VALUES ($1, 'usage', 'Usage')")
    .bind(org)
    .execute(&pool)
    .await;
  assert!(refused.is_err(), "usage is reserved from now on");
  let refused = sqlx::query("INSERT INTO project_slugs (org_id, project_id, slug) VALUES ($1, $2, 'alerts')")
    .bind(org)
    .bind(web)
    .execute(&pool)
    .await;
  assert!(refused.is_err(), "and so is an alias naming a section");
}
