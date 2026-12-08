//! Tunnels through the API: making and changing them, who may, what may
//! name them, the plan's cap on tunnels connected at once, keys, agents and
//! status, and the agent's connection: refused for a wrong or revoked key
//! or an agent too old, told when its tunnel's allowlist changes, kept
//! across a rename, and stopped when an admin drops it. The offline alert
//! is here too. Jobs reaching hosts through a tunnel, with a real runner
//! and browser, are in `e2e.rs`.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::TestApp;
use ferricheck_core::tunnel::Opened;
use ferricheck_server::engine::tunnels::check_tunnels;
use ferricheck_server::events::EventKind;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Org {
  cookie: String,
  slug: String,
}

async fn org(app: &TestApp, email: &str, name: &str) -> Org {
  let (cookie, slug) = app.signup(email, name).await;
  Org { cookie, slug }
}

async fn key(app: &TestApp, org: &Org, name: &str, scopes: &[&str]) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{}/api-keys", org.slug),
      &org.cookie,
      json!({ "name": name, "scopes": scopes }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["token"].as_str().unwrap().to_owned()
}

fn tunnels_path(org: &Org) -> String {
  format!("/api/v1/orgs/{}/projects/web/tunnels", org.slug)
}

/// A tunnel and its first key's token.
async fn tunnel(app: &TestApp, org: &Org, name: &str, allowlist: Value) -> (String, String) {
  let created = app
    .post(
      &tunnels_path(org),
      &org.cookie,
      json!({ "name": name, "allowlist": allowlist }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["tunnel"]["id"].as_str().unwrap().to_owned(),
    created.body["key"]["token"].as_str().unwrap().to_owned(),
  )
}

async fn get_tunnel(app: &TestApp, org: &Org, id: &str) -> Value {
  let got = app.get(&format!("{}/{id}", tunnels_path(org)), &org.cookie).await;
  assert_eq!(got.status, StatusCode::OK, "{}", got.body);
  got.body
}

async fn agents_of(app: &TestApp, org: &Org, id: &str, removed: bool) -> Vec<Value> {
  app
    .get(
      &format!("{}/{id}/agents?removed={removed}", tunnels_path(org)),
      &org.cookie,
    )
    .await
    .body["items"]
    .as_array()
    .cloned()
    .unwrap_or_default()
}

/// The tunnel, once `ready` holds for it.
async fn tunnel_until(app: &TestApp, org: &Org, id: &str, ready: impl Fn(&Value) -> bool) -> Value {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
  loop {
    let tunnel = get_tunnel(app, org, id).await;
    if ready(&tunnel) {
      return tunnel;
    }
    assert!(tokio::time::Instant::now() < deadline, "never got there: {tunnel}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// The app on a real socket, as an agent reaches it.
async fn serve(app: &TestApp) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let router = app.router.clone();
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  address
}

fn agent_config(plane: SocketAddr, name: &str, key: &str) -> ferricheck_runner::tunnel::TunnelConfig {
  ferricheck_runner::tunnel::TunnelConfig {
    url: format!("http://{plane}").parse().unwrap(),
    key: key.to_owned(),
    name: Some(name.to_owned()),
    connections: 1,
    allow: Vec::new(),
    ca_file: None,
    health_addr: None,
  }
}

/// An agent connected and told its allowlist.
async fn agent(
  plane: SocketAddr,
  name: &str,
  key: &str,
  shutdown: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  let mut agent = ferricheck_runner::tunnel::start(agent_config(plane, name, key), shutdown.clone())
    .await
    .unwrap();
  tokio::time::timeout(Duration::from_secs(20), agent.ready())
    .await
    .expect("the agent connected")
    .unwrap();
  tokio::spawn(agent.wait())
}

/// An agent's socket opened by hand, as an agent of `protocol` would, with
/// the status its handshake got and the reason the body gives.
async fn handshake(
  plane: SocketAddr,
  key: &str,
  protocol: Option<u32>,
  sockets: u8,
) -> (
  u16,
  String,
  Option<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>>,
) {
  let mut url: url::Url = format!("http://{plane}/tunnel/v1/socket").parse().unwrap();
  url
    .query_pairs_mut()
    .append_pair("agent", &Uuid::now_v7().to_string())
    .append_pair("connection", "0")
    .append_pair("sockets", &sockets.to_string())
    .append_pair("version", env!("CARGO_PKG_VERSION"))
    .append_pair("hostname", "gw-1.example.com");
  if let Some(protocol) = protocol {
    url.query_pairs_mut().append_pair("protocol", &protocol.to_string());
  }
  let request = reqwest::Client::builder()
    .http1_only()
    .build()
    .unwrap()
    .get(url)
    .bearer_auth(key);
  match ferricheck_core::recording::websocket(request).await {
    Ok(socket) => (101, String::new(), Some(socket)),
    Err(error) => {
      let refused = error
        .downcast_ref::<ferricheck_core::recording::Refused>()
        .expect("a refusal");
      (refused.status, refused.body.clone(), None)
    },
  }
}

async fn audit_actions(app: &TestApp, org: &Org) -> Vec<String> {
  app
    .get(&format!("/api/v1/orgs/{}/audit", org.slug), &org.cookie)
    .await
    .body["items"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|entry| entry["action"].as_str().map(str::to_owned))
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tunnels_are_made_changed_rotated_and_deleted(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let tunnels = tunnels_path(&acme);
  let created = app
    .post(
      &tunnels,
      &acme.cookie,
      json!({ "name": "Office", "allowlist": ["LocalHost:3000", "10.1.2.3/8:443,80"],
              "description": "The office network" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let first = created.body["key"]["token"].as_str().unwrap().to_owned();
  assert!(first.starts_with("fct_"));
  assert!(
    created.body.get("token").is_none(),
    "the key is the only credential: {}",
    created.body
  );
  assert_eq!(created.body["key"]["key"]["name"], "default");
  assert_eq!(
    created.body["key"]["key"]["lastFour"],
    first[first.len() - 4..],
    "the key is told apart by its last four"
  );
  let id = created.body["tunnel"]["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["tunnel"]["name"], "office");
  assert_eq!(created.body["tunnel"]["description"], "The office network");
  assert_eq!(
    created.body["tunnel"]["allowlist"],
    json!(["localhost:3000", "10.0.0.0/8:80,443"]),
    "entries are kept in one form"
  );
  assert_eq!(created.body["tunnel"]["status"], "never_connected");
  assert_eq!(created.body["tunnel"]["attention"], false, "no check uses it");
  assert_eq!(
    created.body["tunnel"]["offlineAlertMinutes"], 5,
    "the alert is on by default"
  );
  assert_eq!(created.body["tunnel"]["keys"], 1);

  for (body, field) in [
    (json!({ "name": "has space" }), "name"),
    (json!({ "name": "lab", "allowlist": ["localhost"] }), "allowlist"),
    (json!({ "name": "office" }), "name"),
    (
      json!({ "name": "lab", "offlineAlertMinutes": 0 }),
      "offlineAlertMinutes",
    ),
  ] {
    let refused = app.post(&tunnels, &acme.cookie, body).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    assert_eq!(refused.body["error"]["field"], field, "{}", refused.body);
  }

  let changed = app
    .request(
      Method::PATCH,
      &format!("{tunnels}/{id}"),
      Some(&acme.cookie),
      Some(json!({ "allowlist": ["*.corp.example.com:443"], "offlineAlertMinutes": null })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["allowlist"], json!(["*.corp.example.com:443"]));
  assert!(changed.body["offlineAlertMinutes"].is_null(), "the alert turned off");

  let old_route = app
    .post(&format!("{tunnels}/{id}/token"), &acme.cookie, json!({}))
    .await;
  assert_eq!(
    old_route.status,
    StatusCode::NOT_FOUND,
    "tokens are gone; keys rotate: {}",
    old_route.body
  );
  let second = app
    .post(
      &format!("{tunnels}/{id}/keys"),
      &acme.cookie,
      json!({ "name": "2026-q4" }),
    )
    .await;
  assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
  assert_ne!(second.body["token"], first.as_str());
  let keys = app.get(&format!("{tunnels}/{id}/keys"), &acme.cookie).await;
  let names: Vec<&str> = keys.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|key| key["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["default", "2026-q4"], "oldest first");
  let default = keys.body["items"][0]["id"].as_str().unwrap().to_owned();
  let revoked = app
    .request(
      Method::DELETE,
      &format!("{tunnels}/{id}/keys/{default}"),
      Some(&acme.cookie),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  assert_eq!(get_tunnel(&app, &acme, &id).await["keys"], 1);

  let listed = app.get(&tunnels, &acme.cookie).await;
  assert_eq!(listed.body["items"].as_array().unwrap().len(), 1);
  let streams = app.get(&format!("{tunnels}/{id}/streams"), &acme.cookie).await;
  assert_eq!(streams.status, StatusCode::OK);
  assert_eq!(streams.body["items"], json!([]));
  assert_eq!(streams.body["totals"]["connections"], 0);

  let other = org(&app, "other@example.com", "Globex").await;
  let hidden = app
    .get(
      &format!("/api/v1/orgs/{}/projects/web/tunnels/{id}", other.slug),
      &other.cookie,
    )
    .await;
  assert_eq!(
    hidden.status,
    StatusCode::NOT_FOUND,
    "another organization sees nothing"
  );

  let deleted = app
    .request(Method::DELETE, &format!("{tunnels}/{id}"), Some(&acme.cookie), None)
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let actions = audit_actions(&app, &acme).await;
  for action in [
    "tunnel.created",
    "tunnel.updated",
    "tunnel_key.created",
    "tunnel_key.revoked",
    "tunnel.deleted",
  ] {
    assert!(
      actions.contains(&action.to_owned()),
      "{action} not audited: {actions:?}"
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_longest_allowlist_is_saved(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let (id, _) = tunnel(&app, &acme, "office", json!(["localhost:3000"])).await;
  // Every entry a 253 character name, as many as a list holds.
  let longest: Vec<String> = (0..ferricheck_core::tunnel::MAX_ENTRIES)
    .map(|n| {
      format!(
        "h{n:02}{}.{}.{}.{}:443",
        "a".repeat(60),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
      )
    })
    .collect();
  let changed = app
    .request(
      Method::PATCH,
      &format!("{}/{id}", tunnels_path(&acme)),
      Some(&acme.cookie),
      Some(json!({ "allowlist": longest })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["allowlist"], json!(longest));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keys_need_tunnels_write_and_runs_open_their_own(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let tunnels = tunnels_path(&acme);
  let input = json!({ "name": "office", "allowlist": ["localhost:3000"] });

  let checks = key(&app, &acme, "checks", &["checks:write"]).await;
  let refused = app.post(&tunnels, &checks, input.clone()).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let listed = app.get(&tunnels, &checks).await;
  assert_eq!(listed.status, StatusCode::OK, "reading needs checks:read alone");

  let manager = key(&app, &acme, "tunnels", &["tunnels:write"]).await;
  let created = app.post(&tunnels, &manager, input).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let named = created.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let read_keys = app.get(&format!("{tunnels}/{named}/keys"), &checks).await;
  assert_eq!(read_keys.status, StatusCode::OK, "{}", read_keys.body);
  let made = app
    .post(&format!("{tunnels}/{named}/keys"), &checks, json!({ "name": "mine" }))
    .await;
  assert_eq!(made.status, StatusCode::FORBIDDEN, "making a key is tunnels:write");

  let ci = key(&app, &acme, "ci", &["suites:run"]).await;
  let opened = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &ci,
      json!({ "allowlist": ["localhost:3000"] }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  assert_eq!(opened.body["tunnel"]["ephemeral"], true);
  assert!(
    opened.body["tunnel"]["offlineAlertMinutes"].is_null(),
    "a run's tunnel never alerts"
  );
  assert!(opened.body["key"]["token"].as_str().unwrap().starts_with("fct_"));
  assert!(opened.body["tunnel"]["name"].as_str().unwrap().starts_with("run-"));
  let ephemeral = opened.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let empty = app
    .post(&format!("{tunnels}/ephemeral"), &ci, json!({ "allowlist": [] }))
    .await;
  assert_eq!(
    empty.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "an ephemeral tunnel reaches something"
  );

  let not_theirs = app
    .request(Method::DELETE, &format!("{tunnels}/{named}"), Some(&ci), None)
    .await;
  assert_eq!(not_theirs.status, StatusCode::FORBIDDEN, "{}", not_theirs.body);
  let closed = app
    .request(
      Method::DELETE,
      &format!("{tunnels}/ephemeral/{ephemeral}"),
      Some(&ci),
      None,
    )
    .await;
  assert_eq!(closed.status, StatusCode::NO_CONTENT, "{}", closed.body);
  let listed = app.get(&tunnels, &acme.cookie).await;
  assert_eq!(
    listed.body["items"].as_array().unwrap().len(),
    1,
    "a closed tunnel is left out"
  );
  let with_closed = app.get(&format!("{tunnels}?closed=true"), &acme.cookie).await;
  let closed = with_closed.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|tunnel| tunnel["id"] == ephemeral.as_str())
    .unwrap()
    .clone();
  assert!(closed["closedAt"].is_string(), "{closed}");
  assert_eq!(closed["status"], "closed");
  assert_eq!(closed["keys"], 0, "closing revoked its key");
  let changed = app
    .request(
      Method::PATCH,
      &format!("{tunnels}/{ephemeral}"),
      Some(&acme.cookie),
      Some(json!({ "allowlist": ["localhost:4000"] })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::CONFLICT, "a closed tunnel is not changed");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn checks_sessions_and_runs_name_only_their_project_s_tunnels(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let (location, _) = app.location(&acme.cookie, &acme.slug).await;
  let (office, _) = tunnel(&app, &acme, "office", json!(["intranet.example.com:443"])).await;
  let other_project = app
    .post(
      &format!("/api/v1/orgs/{}/projects", acme.slug),
      &acme.cookie,
      json!({ "name": "Lab" }),
    )
    .await;
  assert_eq!(other_project.status, StatusCode::CREATED, "{}", other_project.body);
  let lab_project = other_project.body["slug"].as_str().unwrap().to_owned();
  let elsewhere = app
    .post(
      &format!("/api/v1/orgs/{}/projects/{lab_project}/tunnels", acme.slug),
      &acme.cookie,
      json!({ "name": "lab", "allowlist": ["lab.example.com:443"] }),
    )
    .await;
  let elsewhere = elsewhere.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let ci = key(&app, &acme, "ci", &["suites:run"]).await;
  let ephemeral = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/tunnels/ephemeral", acme.slug),
      &ci,
      json!({ "allowlist": ["localhost:3000"] }),
    )
    .await;
  let ephemeral = ephemeral.body["tunnel"]["id"].as_str().unwrap().to_owned();

  let checks = format!("/api/v1/orgs/{}/projects/web/checks", acme.slug);
  let check = |kind: &str, name: &str, config: Value, tunnel: &str| {
    json!({ "name": name, "kind": kind, "config": config,
            "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel })
  };
  let http = json!({ "url": "https://intranet.example.com/health" });
  for (body, why) in [
    (
      check("http", "http check", http.clone(), &elsewhere),
      "another project's tunnel",
    ),
    (
      check("http", "http check", http.clone(), &ephemeral),
      "an ephemeral tunnel",
    ),
    (
      check(
        "dns",
        "dns check",
        json!({ "name": "intranet.example.com", "recordType": "A" }),
        &office,
      ),
      "a DNS check",
    ),
    (
      check("http", "http check", http.clone(), &Uuid::now_v7().to_string()),
      "an unknown tunnel",
    ),
  ] {
    let refused = app.post(&checks, &acme.cookie, body).await;
    assert_eq!(
      refused.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{why}: {}",
      refused.body
    );
    assert_eq!(refused.body["error"]["field"], "tunnelId", "{why}: {}", refused.body);
  }
  let created = app
    .post(&checks, &acme.cookie, check("http", "Intranet", http.clone(), &office))
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["tunnelId"], office.as_str());
  let id = created.body["id"].as_str().unwrap().to_owned();
  let elsewhere_check = app
    .post(
      &checks,
      &acme.cookie,
      json!({ "name": "Public", "kind": "http", "config": { "url": "https://example.com/" },
              "intervalSeconds": 3600, "locations": [location] }),
    )
    .await;
  assert_eq!(elsewhere_check.status, StatusCode::CREATED, "{}", elsewhere_check.body);
  let through = app.get(&format!("{checks}?tunnel={office}"), &acme.cookie).await;
  let names: Vec<&str> = through.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|check| check["name"].as_str().unwrap())
    .collect();
  assert_eq!(names, ["Intranet"], "the checks list filters by tunnel");

  let exported = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/export", acme.slug),
      &acme.cookie,
      json!({}),
    )
    .await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  let declared = exported.body["checks"]
    .as_array()
    .unwrap()
    .iter()
    .find(|check| check["name"] == "Intranet")
    .unwrap();
  assert_eq!(declared["tunnel"], "office", "a declaration names it");

  let tunnel_path = format!("/api/v1/orgs/{}/projects/web/tunnels/{office}", acme.slug);
  let in_use = app.get(&tunnel_path, &acme.cookie).await;
  assert_eq!(in_use.body["checks"], 1);
  assert_eq!(in_use.body["attention"], true, "a check depends on it");
  let held = app
    .request(Method::DELETE, &tunnel_path, Some(&acme.cookie), None)
    .await;
  assert_eq!(held.status, StatusCode::CONFLICT, "{}", held.body);
  assert!(
    held.body["error"]["message"].as_str().unwrap().contains("(Intranet)"),
    "the refusal names the check: {}",
    held.body
  );
  let moved = app
    .request(
      Method::PATCH,
      &format!("{checks}/{id}"),
      Some(&acme.cookie),
      Some(json!({ "tunnelId": null })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  assert!(moved.body["tunnelId"].is_null());

  let sessions = format!("/api/v1/orgs/{}/projects/web/sessions", acme.slug);
  let refused = app
    .post(
      &sessions,
      &acme.cookie,
      json!({ "locationId": location, "kind": "cdp", "tunnelId": elsewhere }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "tunnelId");
  let recording = app
    .post(
      &sessions,
      &acme.cookie,
      json!({ "locationId": location, "url": "https://intranet.example.com/", "recorder": true,
              "tunnelId": elsewhere }),
    )
    .await;
  assert_eq!(recording.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", recording.body);
  assert_eq!(recording.body["error"]["field"], "tunnelId");

  let trial = app
    .post(
      &format!("{checks}/test"),
      &acme.cookie,
      json!({ "kind": "http", "config": { "url": "https://intranet.example.com/" }, "locationId": location,
              "tunnelId": office }),
    )
    .await;
  assert_eq!(
    trial.status,
    StatusCode::ACCEPTED,
    "the path names the test's project, whose tunnel carries it: {}",
    trial.body
  );

  let run = app
    .post(
      &format!("/api/v1/orgs/{}/projects/web/suite-runs", acme.slug),
      &ci,
      json!({ "tunnel": "nowhere" }),
    )
    .await;
  assert_eq!(run.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", run.body);
  assert_eq!(run.body["error"]["field"], "tunnel");

  let deleted = app
    .request(Method::DELETE, &tunnel_path, Some(&acme.cookie), None)
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
}

/// The plan caps how many tunnels have an agent connected at once,
/// ephemeral ones counted, so an agent past it and a run opening its own
/// are both refused until one leaves.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_plan_caps_tunnels_connected_at_once(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let max = ferricheck_server::cloud::QuotaPolicy::cloud(90)
      .limits("free")
      .max_tunnels;
    let mut keys = Vec::new();
    for n in 0..=max {
      let (_, key) = tunnel(&app, &acme, &format!("site-{n}"), json!(["localhost:3000"])).await;
      keys.push(key);
    }
    let shutdown = CancellationToken::new();
    let mut agents = Vec::new();
    for (n, key) in keys.iter().enumerate().take(usize::try_from(max).unwrap()) {
      let stop = CancellationToken::new();
      agents.push((agent(plane, &format!("site-{n}"), key, &stop).await, stop));
    }
    let last = usize::try_from(max).unwrap();
    let (status, reason, _) = handshake(plane, &keys[last], Some(2), 1).await;
    assert_eq!(status, 429, "{reason}");
    assert!(reason.contains(&format!("at most {max} tunnels")), "{reason}");
    let ci = key(&app, &acme, "ci", &["suites:run"]).await;
    let refused = app
      .post(
        &format!("/api/v1/orgs/{}/projects/web/tunnels/ephemeral", acme.slug),
        &ci,
        json!({ "allowlist": ["localhost:3000"] }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);

    let (first, stop) = agents.remove(0);
    stop.cancel();
    first.await.unwrap().unwrap();
    let freed = agent(plane, &format!("site-{last}"), &keys[last], &shutdown).await;
    shutdown.cancel();
    freed.await.unwrap().unwrap();
    for (agent, stop) in agents {
      stop.cancel();
      agent.await.unwrap().unwrap();
    }
  })
  .await;
}

/// The agent's connection: a wrong key and an agent from before the
/// protocol are refused, a change to the allowlist reaches it at once and
/// decides what it opens, and a rename keeps it: its key pins the tunnel,
/// and the name it was started with shows beside it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_follow_their_tunnel_and_survive_a_rename(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = open.local_addr().unwrap().port();
    let (id, key) = tunnel(&app, &acme, "office", json!(["127.0.0.1:1"])).await;
    let tunnel: Uuid = id.parse().unwrap();

    assert_eq!(handshake(plane, "fct_wrong", Some(2), 1).await.0, 401);
    let (status, reason, _) = handshake(plane, &key, None, 1).await;
    assert_eq!(status, 426, "an agent from before keys is refused: {reason}");
    assert!(reason.contains("tunnel agent protocol 2"), "{reason}");
    assert!(
      reason.contains("FERRICHECK_TUNNEL_KEY"),
      "it says how to upgrade: {reason}"
    );

    let shutdown = CancellationToken::new();
    let running = agent(plane, "office", &key, &shutdown).await;
    let refused = app
      .state
      .tunnels
      .open(&app.state, tunnel, "127.0.0.1", port, None)
      .await
      .err()
      .expect("the agent refuses a port its list lacks");
    assert_eq!(refused.opened, Opened::Refused, "{}", refused.reason);

    let changed = app
      .request(
        Method::PATCH,
        &format!("{}/{id}", tunnels_path(&acme)),
        Some(&acme.cookie),
        Some(json!({ "allowlist": [format!("127.0.0.1:{port}")] })),
      )
      .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
      match app
        .state
        .tunnels
        .open(&app.state, tunnel, "127.0.0.1", port, None)
        .await
      {
        Ok(_) => break,
        Err(refusal) => {
          assert!(
            tokio::time::Instant::now() < deadline,
            "the agent never heard of the change: {}",
            refusal.reason
          );
          tokio::time::sleep(Duration::from_millis(100)).await;
        },
      }
    }

    let renamed = app
      .request(
        Method::PATCH,
        &format!("{}/{id}", tunnels_path(&acme)),
        Some(&acme.cookie),
        Some(json!({ "name": "office-hq" })),
      )
      .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    // Its socket drops, as after a network blip, and it dials again with
    // the name it was started with. The old socket closes asynchronously,
    // so being back means a connection newer than the one dropped.
    let before = get_tunnel(&app, &acme, &id).await["lastConnectedAt"].clone();
    app
      .state
      .tunnels
      .disconnect(tunnel, ferricheck_server::tunnel::Only::All, None);
    let back = tunnel_until(&app, &acme, &id, |tunnel| {
      tunnel["status"] == "online" && tunnel["lastConnectedAt"] != before
    })
    .await;
    assert_eq!(back["name"], "office-hq");
    let agents = agents_of(&app, &acme, &id, false).await;
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(agents[0]["status"], "online");
    assert_eq!(agents[0]["nameGiven"], "office", "the name it was started with");
    assert!(!running.is_finished(), "the agent kept going");
    shutdown.cancel();
    running.await.unwrap().unwrap();
    drop(open);
  })
  .await;
}

/// Status, computed on the server from real agents: never connected until
/// one does, online while it holds its sockets, degraded while an agent
/// holds fewer than it asked for, and offline once it leaves. Saying
/// goodbye leaves it disconnected rather than lost.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn status_follows_the_agents(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let (id, key) = tunnel(&app, &acme, "office", json!(["localhost:3000"])).await;
    let fresh = get_tunnel(&app, &acme, &id).await;
    assert_eq!(fresh["status"], "never_connected");
    assert!(fresh["lastConnectedAt"].is_null());

    let shutdown = CancellationToken::new();
    let running = agent(plane, "office", &key, &shutdown).await;
    let online = get_tunnel(&app, &acme, &id).await;
    assert_eq!(online["status"], "online", "{online}");
    assert_eq!(online["agentsOnline"], 1);
    assert_eq!(online["sockets"], 1);
    assert_eq!(online["socketsWanted"], 1);
    assert!(online["lastConnectedAt"].is_string());
    let keys = app
      .get(&format!("{}/{id}/keys", tunnels_path(&acme)), &acme.cookie)
      .await;
    assert_eq!(keys.body["items"][0]["agents"], 1, "the key counts its agent");
    assert!(keys.body["items"][0]["lastUsedAt"].is_string());

    let (status, _, short) = handshake(plane, &key, Some(2), 3).await;
    assert_eq!(status, 101);
    tunnel_until(&app, &acme, &id, |tunnel| tunnel["agentsOnline"] == 2).await;
    assert_eq!(
      get_tunnel(&app, &acme, &id).await["status"],
      "online",
      "an agent opening its sockets is not short of them yet"
    );
    sqlx::query("UPDATE tunnel_agent_sessions SET connected_at = now() - interval '1 minute'")
      .execute(&app.state.db)
      .await
      .unwrap();
    let degraded = get_tunnel(&app, &acme, &id).await;
    assert_eq!(
      degraded["status"], "degraded",
      "an agent holds 1 of the 3 sockets it asked for"
    );
    assert_eq!(degraded["shortAgents"], 1);
    assert_eq!(degraded["socketsWanted"], 4);
    drop(short);
    let lost = tunnel_until(&app, &acme, &id, |tunnel| tunnel["agentsOnline"] == 1).await;
    assert_eq!(lost["status"], "online");
    let agents = agents_of(&app, &acme, &id, false).await;
    assert_eq!(agents.len(), 2, "{agents:?}");
    let by_hand = agents
      .iter()
      .find(|agent| agent["hostname"] == "gw-1.example.com")
      .unwrap();
    assert_eq!(by_hand["status"], "lost", "it left without a goodbye: {by_hand}");
    assert_eq!(by_hand["reason"], "lost");

    shutdown.cancel();
    running.await.unwrap().unwrap();
    let offline = tunnel_until(&app, &acme, &id, |tunnel| tunnel["agentsOnline"] == 0).await;
    assert_eq!(offline["status"], "offline", "{offline}");
    assert!(offline["offlineSince"].is_string());
    let agents = agents_of(&app, &acme, &id, false).await;
    let stopped = agents
      .iter()
      .find(|agent| agent["hostname"] != "gw-1.example.com")
      .unwrap();
    assert_eq!(stopped["status"], "disconnected", "it said goodbye: {stopped}");
    assert_eq!(stopped["reason"], "goodbye");
  })
  .await;
}

/// Two keys work at once, so agents roll from one to the other. Revoking a
/// key without disconnecting keeps its agents and refuses a new socket with
/// it; with disconnecting, its agents are told to stop and stay out.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keys_overlap_and_revoke_with_or_without_their_agents(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let tunnels = tunnels_path(&acme);
    let (id, first) = tunnel(&app, &acme, "office", json!(["localhost:3000"])).await;
    let made = app
      .post(
        &format!("{tunnels}/{id}/keys"),
        &acme.cookie,
        json!({ "name": "second" }),
      )
      .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let second = made.body["token"].as_str().unwrap().to_owned();
    let second_id = made.body["key"]["id"].as_str().unwrap().to_owned();
    let keys = app.get(&format!("{tunnels}/{id}/keys"), &acme.cookie).await;
    let first_id = keys.body["items"][0]["id"].as_str().unwrap().to_owned();

    let one = CancellationToken::new();
    let on_first = agent(plane, "office", &first, &one).await;
    let two = CancellationToken::new();
    let on_second = agent(plane, "office", &second, &two).await;
    let both = get_tunnel(&app, &acme, &id).await;
    assert_eq!(both["agentsOnline"], 2, "both keys connect: {both}");
    let agents = agents_of(&app, &acme, &id, false).await;
    let mut key_names: Vec<&str> = agents.iter().map(|agent| agent["keyName"].as_str().unwrap()).collect();
    key_names.sort_unstable();
    assert_eq!(key_names, ["default", "second"]);

    let kept = app
      .request(
        Method::DELETE,
        &format!("{tunnels}/{id}/keys/{first_id}?disconnect=false"),
        Some(&acme.cookie),
        None,
      )
      .await;
    assert_eq!(kept.status, StatusCode::NO_CONTENT, "{}", kept.body);
    assert_eq!(
      handshake(plane, &first, Some(2), 1).await.0,
      401,
      "a revoked key opens no new socket"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!on_first.is_finished(), "its agent keeps the socket it has");
    assert_eq!(get_tunnel(&app, &acme, &id).await["agentsOnline"], 2);

    let dropped = app
      .request(
        Method::DELETE,
        &format!("{tunnels}/{id}/keys/{second_id}?disconnect=true"),
        Some(&acme.cookie),
        None,
      )
      .await;
    assert_eq!(dropped.status, StatusCode::NO_CONTENT, "{}", dropped.body);
    let ended = tokio::time::timeout(Duration::from_secs(20), on_second)
      .await
      .expect("the agent was told to stop")
      .unwrap();
    let error = ended.expect_err("an agent whose key was revoked with it stops");
    assert!(format!("{error:#}").contains("was revoked"), "{error:#}");
    let removed = agents_of(&app, &acme, &id, true).await;
    let gone = removed.iter().find(|agent| agent["keyName"] == "second").unwrap();
    assert_eq!(gone["status"], "removed", "{gone}");
    assert_eq!(gone["reason"], "key_revoked");
    assert_eq!(
      agents_of(&app, &acme, &id, false).await.len(),
      1,
      "removed agents are listed only when asked for"
    );
    one.cancel();
    on_first.await.unwrap().unwrap();
  })
  .await;
}

/// Disconnecting one agent drops it alone, tells it to stop, keeps it out,
/// and tells the web app through `tunnel.updated`.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn disconnecting_an_agent_drops_it_alone(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let tunnels = tunnels_path(&acme);
    let (id, key) = tunnel(&app, &acme, "office", json!(["localhost:3000"])).await;
    let shutdown = CancellationToken::new();
    let first = agent(plane, "office", &key, &shutdown).await;
    let second = agent(plane, "office", &key, &shutdown).await;
    assert_eq!(get_tunnel(&app, &acme, &id).await["agentsOnline"], 2);
    let agents = agents_of(&app, &acme, &id, false).await;
    let target = agents[0]["agentId"].as_str().unwrap().to_owned();

    let mut events = app.state.hub.subscribe();
    let dropped = app
      .post(
        &format!("{tunnels}/{id}/agents/{target}/disconnect"),
        &acme.cookie,
        json!({}),
      )
      .await;
    assert_eq!(dropped.status, StatusCode::NO_CONTENT, "{}", dropped.body);
    let event = tokio::time::timeout(Duration::from_secs(5), async {
      loop {
        let event = events.recv().await.unwrap();
        if event.kind == EventKind::TunnelUpdated && event.data["change"] == "agent_disconnected" {
          return event;
        }
      }
    })
    .await
    .expect("the change was published");
    assert_eq!(event.data["agentId"], target.as_str());
    assert_eq!(event.data["tunnelId"], id.as_str());

    let after = tunnel_until(&app, &acme, &id, |tunnel| tunnel["agentsOnline"] == 1).await;
    assert_eq!(after["status"], "online", "the other agent carries on");
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
      tokio::select! {
        ended = first => ended,
        ended = second => ended,
      }
    })
    .await
    .expect("the dropped agent stopped")
    .unwrap();
    let error = ended.expect_err("a dropped agent stops for good");
    assert!(format!("{error:#}").contains("disconnected this agent"), "{error:#}");
    let removed = agents_of(&app, &acme, &id, true).await;
    let kicked = removed
      .iter()
      .find(|agent| agent["agentId"] == target.as_str())
      .unwrap();
    assert_eq!(kicked["status"], "removed");
    assert_eq!(kicked["reason"], "kicked");
    let again = app
      .post(
        &format!("{tunnels}/{id}/agents/{target}/disconnect"),
        &acme.cookie,
        json!({}),
      )
      .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "it is gone already");
    shutdown.cancel();
  })
  .await;
}

/// A minimum agent version refuses older agents with `426`, saying how to
/// upgrade, and the agent stops rather than retrying.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_older_than_the_minimum_are_refused(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::with(pool, |config| config.min_tunnel_version = Some("99.0.0".to_owned()));
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let (id, key) = tunnel(&app, &acme, "office", json!(["localhost:3000"])).await;
    let (status, reason, _) = handshake(plane, &key, Some(2), 1).await;
    assert_eq!(status, 426, "{reason}");
    assert!(reason.contains("from ferricheck 99.0.0"), "{reason}");
    let mut refused = ferricheck_runner::tunnel::start(agent_config(plane, "office", &key), CancellationToken::new())
      .await
      .unwrap();
    let error = tokio::time::timeout(Duration::from_secs(10), refused.ready())
      .await
      .expect("the agent gave up")
      .expect_err("it never connected");
    assert!(format!("{error:#}").contains("needs a newer agent"), "{error:#}");
    assert_eq!(get_tunnel(&app, &acme, &id).await["minAgentVersion"], "99.0.0");
  })
  .await;
}

/// The offline alert: a tunnel whose checks have had no agent for its delay
/// is reported once, and its recovery when an agent returns; a tunnel no
/// check uses is never reported; one with checks that never connected is
/// reported once the delay has passed since it was made.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_offline_alert_fires_once_with_checks_and_recovers(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let (location, _) = app.location(&acme.cookie, &acme.slug).await;
    let (used, used_key) = tunnel(&app, &acme, "office", json!(["intranet.example.com:443"])).await;
    let (unused, unused_key) = tunnel(&app, &acme, "lab", json!(["lab.example.com:443"])).await;
    let (never, _) = tunnel(&app, &acme, "branch", json!(["branch.example.com:443"])).await;
    for (name, tunnel) in [("Intranet", &used), ("Branch", &never)] {
      let created = app
        .post(
          &format!("/api/v1/orgs/{}/projects/web/checks", acme.slug),
          &acme.cookie,
          json!({ "name": name, "kind": "http", "config": { "url": "https://intranet.example.com/" },
                  "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel }),
        )
        .await;
      assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    }
    for key in [&used_key, &unused_key] {
      let stop = CancellationToken::new();
      let running = agent(plane, "office", key, &stop).await;
      stop.cancel();
      running.await.unwrap().unwrap();
    }
    let alerts = || async {
      sqlx::query_as::<_, (String, String)>(
        "SELECT event, payload->>'title' FROM notifications WHERE event LIKE 'tunnel.%' ORDER BY id",
      )
      .fetch_all(&app.state.db)
      .await
      .unwrap()
    };
    assert_eq!(
      check_tunnels(&app.state).await.unwrap(),
      0,
      "not yet: the delay has not passed"
    );

    sqlx::query(
      "UPDATE tunnel_agent_sessions SET disconnected_at = now() - interval '6 minutes',
                                        last_seen_at = now() - interval '6 minutes'",
    )
    .execute(&app.state.db)
    .await
    .unwrap();
    sqlx::query(
      "UPDATE tunnels SET created_at = now() - interval '6 minutes', last_connected_at = NULL WHERE id = $1::uuid",
    )
    .bind(&never)
    .execute(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
      check_tunnels(&app.state).await.unwrap(),
      2,
      "the used and the never connected"
    );
    assert!(alerts().await.iter().all(|(event, _)| event == "tunnel.offline"));
    let titles: Vec<String> = alerts().await.into_iter().map(|(_, title)| title).collect();
    assert!(
      titles.contains(
        &"The tunnel office has had no agent for 5 minutes, so the check through it is not judged.".to_owned()
      ),
      "{titles:?}"
    );
    assert!(
      titles.contains(
        &"No agent has ever connected to the tunnel branch, so the check through it is not judged.".to_owned()
      ),
      "{titles:?}"
    );
    assert!(
      !titles.iter().any(|title| title.contains("lab")),
      "a tunnel no check uses alerts nobody: {titles:?}"
    );
    let reported = get_tunnel(&app, &acme, &used).await;
    assert_eq!(reported["status"], "offline");
    assert!(reported["offlineAlertedAt"].is_string());
    assert_eq!(get_tunnel(&app, &acme, &unused).await["attention"], false);
    assert_eq!(check_tunnels(&app.state).await.unwrap(), 0, "reported once");

    let shutdown = CancellationToken::new();
    let back = agent(plane, "office", &used_key, &shutdown).await;
    assert_eq!(check_tunnels(&app.state).await.unwrap(), 1, "the recovery");
    let recovered = alerts().await;
    let (event, title) = recovered.last().unwrap();
    assert_eq!(event, "tunnel.recovered");
    assert!(title.starts_with("An agent is back on the tunnel office"), "{title}");
    assert!(get_tunnel(&app, &acme, &used).await["offlineAlertedAt"].is_null());
    shutdown.cancel();
    back.await.unwrap().unwrap();
  })
  .await;
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn traffic_lists_and_totals_one_snapshot(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let (id, _) = tunnel(&app, &acme, "office", json!(["*.corp.example.com:443"])).await;
  let tunnel: Uuid = id.parse().unwrap();
  let db = app.state.db.clone();
  let writer = tokio::spawn(async move {
    for n in 0..1500 {
      sqlx::query(
        "INSERT INTO tunnel_streams (tunnel_id, job_id, job_kind, host, port, outcome, streams, bytes_up, bytes_down,
                                     duration_ms, max_duration_ms, first_at, last_at)
         VALUES ($1, $2, 'trial', 'api.internal', $3, 'ok', 1, 10, 10, 1, 1, now(), now())",
      )
      .bind(tunnel)
      .bind(Uuid::now_v7())
      .bind(n)
      .execute(&db)
      .await
      .unwrap();
    }
  });
  let query = ferricheck_server::api::tunnels::TrafficQuery {
    limit: Some(200),
    ..Default::default()
  };
  let mut compared = 0;
  while !writer.is_finished() {
    let read = ferricheck_server::api::tunnels::traffic(&app.state, Some(tunnel), &query)
      .await
      .unwrap();
    if read.next_cursor.is_none() {
      let listed: i64 = read.items.iter().map(|item| i64::from(item.streams)).sum();
      assert_eq!(listed, read.totals.connections, "the page and its totals disagree");
      compared += 1;
    }
  }
  writer.await.unwrap();
  assert!(compared > 10, "only {compared} reads while the writer ran");
}
