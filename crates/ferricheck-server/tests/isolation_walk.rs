#![cfg(test)]

//! One organization's credentials against another organization's ids, on
//! every route the API documents. utoipa-axum documents a route as it
//! mounts it, so a new route is walked without anyone listing it here.

mod common;

use std::collections::BTreeMap;

use axum::http::{Method, StatusCode};
use common::TestApp;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// The path parameters, by the segment before them, whose resource the
/// walk makes in the other organization so a route given its id is asked
/// for the real thing.
const MADE: &[&str] = &[
  "checks",
  "incidents",
  "channels",
  "alert-routes",
  "environments",
  "variables",
  "maintenance",
  "escalation-policies",
  "api-keys",
  "status-pages",
  "tunnels",
  "locations",
  "runners",
  "jobs",
  "invitations",
  "browser-profiles",
  "roles",
  "audit-destinations",
  "slos",
  "change-events",
  "sources",
];

/// The rest, given an id no one has: a refusal there still shows the route
/// is behind the organization's gate, though not that it scopes the id.
/// A route whose parameter is in neither list fails the walk until it is
/// placed in one.
const UNMADE: &[&str] = &[
  "actions",
  "agent-runs",
  "agents",
  "announcements",
  "artifacts",
  "batches",
  "browser-files",
  "comparisons",
  "components",
  "deleted-projects",
  "deliveries",
  "domains",
  "entries",
  "ephemeral",
  "events",
  "follow-ups",
  "frames",
  "group-roles",
  "human",
  "images",
  "keys",
  "manifests",
  "members",
  "overrides",
  "reports",
  "results",
  "runs",
  "schedules",
  "scim-tokens",
  "secret-stores",
  "secrets",
  "sessions",
  "share-links",
  "slugs",
  "subscribers",
  "suite-listings",
  "suite-runs",
  "suites",
  "tests",
  "trust-policies",
  "units",
  "updates",
  "versions",
  "views",
  "visual",
];

struct Victim {
  slug: String,
  ids: BTreeMap<&'static str, String>,
}

async fn made(app: &TestApp, cookie: &str, path: &str, body: Value) -> String {
  let created = app.post(path, cookie, body).await;
  assert!(
    created.status.is_success(),
    "{path}: {} {}",
    created.status,
    created.body
  );
  ["id", "tunnel", "key", "invitation"]
    .iter()
    .find_map(|field| match &created.body[*field] {
      Value::String(id) => Some(id.clone()),
      Value::Object(inner) => inner.get("id").and_then(Value::as_str).map(str::to_owned),
      _ => None,
    })
    .unwrap_or_else(|| panic!("{path} answered no id: {}", created.body))
}

/// Lets `slug` have everything only the Enterprise plan carries.
async fn enterprise(app: &TestApp, slug: &str) {
  common::assign_plan_by_slug(&app.state.db, slug, "enterprise").await;
}

/// Globex, with one of each resource `MADE` names.
#[allow(clippy::too_many_lines, reason = "fixture builder covering every API resource kind")]
async fn victim(app: &TestApp) -> Victim {
  let (cookie, slug) = app.signup("salama+globex@example.com", "Globex").await;
  enterprise(app, &slug).await;
  let org = format!("/api/v1/orgs/{slug}");
  let project = format!("{org}/projects/web");
  let (location, _) = app.location(&cookie, &slug).await;
  let mut ids = BTreeMap::new();
  ids.insert("locations", location.clone());
  let runners = app.get(&format!("{org}/locations/{location}/runners"), &cookie).await;
  ids.insert("runners", runners.body["items"][0]["id"].as_str().unwrap().to_owned());
  let check = made(
    app,
    &cookie,
    &format!("{project}/checks"),
    json!({ "name": "Billing", "kind": "http", "intervalSeconds": 300, "enabled": false,
            "config": { "url": "https://example.com/health" }, "locations": [location] }),
  )
  .await;
  let ran = app
    .post(&format!("{project}/checks/{check}/run"), &cookie, json!({}))
    .await;
  ids.insert(
    "jobs",
    ran.body["jobs"][0]
      .as_str()
      .or(ran.body["jobId"].as_str())
      .unwrap_or_default()
      .to_owned(),
  );
  ids.insert("checks", check);
  let channel = made(
    app,
    &cookie,
    &format!("{org}/channels"),
    json!({ "name": "Hook", "config": { "kind": "webhook", "url": "https://example.com/hook" } }),
  )
  .await;
  let rest = [
    ("incidents", &project, json!({ "title": "Billing is down" })),
    ("alert-routes", &org, json!({ "channelId": channel })),
    (
      "escalation-policies",
      &org,
      json!({ "name": "On call", "steps": [{ "delayMinutes": 0, "targets": [{ "channel": channel }] }] }),
    ),
    ("environments", &project, json!({ "name": "staging" })),
    (
      "variables",
      &project,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "s3cr3t-value" }),
    ),
    (
      "maintenance",
      &project,
      json!({ "name": "Upgrade", "startsAt": "2030-01-01T00:00:00Z", "endsAt": "2030-01-01T01:00:00Z" }),
    ),
    ("api-keys", &org, json!({ "name": "ci", "role": "viewer" })),
    (
      "status-pages",
      &org,
      json!({ "title": "Globex Status", "published": false }),
    ),
    (
      "tunnels",
      &project,
      json!({ "name": "office", "allowlist": ["*.corp.example.com:443"] }),
    ),
    (
      "invitations",
      &org,
      json!({ "email": "dev@example.com", "role": "member" }),
    ),
    ("browser-profiles", &project, json!({ "name": "shop-admin" })),
    (
      "roles",
      &org,
      json!({ "name": "Responder", "base": "viewer", "projectActions": ["incidents.respond"] }),
    ),
    (
      "audit-destinations",
      &org,
      json!({ "name": "SIEM", "secret": "hec-token",
              "config": { "kind": "splunk", "url": "https://splunk.example.com:8088" } }),
    ),
    (
      "slos",
      &project,
      json!({ "name": "API Availability", "targetPct": 99.9 }),
    ),
    (
      "change-events",
      &project,
      json!({ "kind": "deploy", "title": "Release v1.0.0" }),
    ),
  ];
  for (kind, under, body) in rest {
    ids.insert(kind, made(app, &cookie, &format!("{under}/{kind}"), body).await);
  }
  ids.insert(
    "sources",
    made(
      app,
      &cookie,
      &format!("{project}/change-events/sources"),
      json!({ "name": "GitHub", "provider": "github" }),
    )
    .await,
  );
  ids.insert("channels", channel);
  Victim { slug, ids }
}

/// `path` with `org` and `project` for theirs, and every other parameter
/// filled from `ids` by the segment before it.
fn fill(path: &str, org: &str, ids: &BTreeMap<&'static str, String>, unknown: &mut Vec<String>) -> String {
  let parts: Vec<&str> = path.split('/').collect();
  let mut filled = Vec::with_capacity(parts.len());
  for (at, part) in parts.iter().enumerate() {
    let Some(name) = part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) else {
      filled.push((*part).to_owned());
      continue;
    };
    let before = parts[at - 1];
    filled.push(match name {
      "org" => org.to_owned(),
      "project" => "web".to_owned(),
      _ => {
        if let Some(id) = ids.get(before) {
          id.clone()
        } else {
          if !UNMADE.contains(&before) {
            unknown.push(format!("{path} ({before})"));
          }
          Uuid::now_v7().to_string()
        }
      },
    });
  }
  filled.join("/")
}

/// Someone in `own` holding a custom role with every action a custom role
/// may hold.
async fn custom_holder(app: &TestApp, owner: &str, own: &str) -> String {
  enterprise(app, own).await;
  let every_org: Vec<&str> = ferricheck_server::access::OrgAction::ALL
    .iter()
    .filter(|action| action.customizable())
    .map(|action| action.as_str())
    .collect();
  let every_project: Vec<&str> = ferricheck_server::access::ProjectAction::ALL
    .iter()
    .map(|action| action.as_str())
    .collect();
  let role = made(
    app,
    owner,
    &format!("/api/v1/orgs/{own}/roles"),
    json!({ "name": "Everything", "base": "viewer", "orgActions": every_org, "projectActions": every_project }),
  )
  .await;
  let (cookie, _) = app.signup("holder@example.com", "Holder's own").await;
  let user: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'holder@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role, custom_role_id)
     SELECT id, $2, 'viewer', $3::uuid FROM organizations WHERE slug = $1",
  )
  .bind(own)
  .bind(user)
  .bind(&role)
  .execute(&app.state.db)
  .await
  .unwrap();
  cookie
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn no_route_answers_one_organization_about_another(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, own) = app.signup("salama@example.com", "Acme").await;
  let holder = custom_holder(&app, &owner, &own).await;
  let them = victim(&app).await;
  for kind in MADE {
    assert!(
      them.ids.get(kind).is_some_and(|id| !id.is_empty()),
      "no {kind} was made"
    );
  }

  let doc = serde_json::to_value(ferricheck_server::api::openapi()).unwrap();
  let mut unknown = Vec::new();
  let mut leaks = Vec::new();
  let mut walked = 0;
  for (path, item) in doc["paths"].as_object().unwrap() {
    // Signing in through an organization's SSO starts before anyone is
    // anybody's member.
    if !path.contains("{org}") || path.starts_with("/api/v1/auth/") {
      continue;
    }
    for (method, _) in item.as_object().unwrap() {
      let method: Method = match method.as_str() {
        "get" => Method::GET,
        "post" => Method::POST,
        "put" => Method::PUT,
        "patch" => Method::PATCH,
        "delete" => Method::DELETE,
        _ => continue,
      };
      let body = (method != Method::GET && method != Method::DELETE).then(|| json!({}));
      let names_ids = path
        .split('/')
        .any(|part| part.starts_with('{') && part != "{org}" && part != "{project}");
      // Their organization by its slug, and their ids under our own, as
      // our owner and as someone holding a custom role with every action.
      for (org, cookie) in [
        (them.slug.as_str(), &owner),
        (own.as_str(), &owner),
        (them.slug.as_str(), &holder),
        (own.as_str(), &holder),
      ] {
        if org == own && !names_ids {
          continue;
        }
        let url = fill(path, org, &them.ids, &mut unknown);
        let answer = app.request(method.clone(), &url, Some(cookie), body.clone()).await;
        walked += 1;
        if matches!(answer.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
          continue;
        }
        // A request whose body or query is refused before anything is read
        // says nothing about their resource, as long as the same request
        // for an id no one has is refused alike.
        let refused_input = matches!(
          answer.status,
          StatusCode::BAD_REQUEST | StatusCode::UNSUPPORTED_MEDIA_TYPE | StatusCode::UNPROCESSABLE_ENTITY
        );
        if refused_input {
          let nobody = fill(path, org, &BTreeMap::new(), &mut Vec::new());
          let alike = app.request(method.clone(), &nobody, Some(cookie), body.clone()).await;
          if alike.status == answer.status && alike.body == answer.body {
            continue;
          }
        }
        leaks.push(format!("{method} {path} as {org}: {} {}", answer.status, answer.body));
      }
    }
  }
  unknown.sort();
  unknown.dedup();
  assert!(
    unknown.is_empty(),
    "place each in MADE or UNMADE:\n{}",
    unknown.join("\n")
  );
  assert!(walked > 800, "walked only {walked} requests");
  assert!(
    leaks.is_empty(),
    "{} answers other than 403 or 404:\n{}",
    leaks.len(),
    leaks.join("\n")
  );
}
