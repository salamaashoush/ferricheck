//! Tunnels through the API: making and changing them, who may, what may
//! name them, the plan's cap on tunnels connected at once, and the agent's
//! connection: refused for a wrong token or name, told when its tunnel's
//! allowlist changes, dropped when its token is rotated. Jobs reaching
//! hosts through a tunnel, with a real runner and browser, are in `e2e.rs`.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::TestApp;
use ferricheck_core::tunnel::Opened;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio_util::sync::CancellationToken;

struct Org {
  cookie: String,
  slug: String,
  project: String,
}

async fn org(app: &TestApp, email: &str, name: &str) -> Org {
  let (cookie, slug) = app.signup(email, name).await;
  let project = app.project(&cookie, &slug).await;
  Org { cookie, slug, project }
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

async fn tunnel(app: &TestApp, org: &Org, name: &str, allowlist: Value) -> (String, String) {
  let created = app
    .post(
      &format!("/api/v1/orgs/{}/tunnels", org.slug),
      &org.cookie,
      json!({ "projectId": org.project, "name": name, "allowlist": allowlist }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["tunnel"]["id"].as_str().unwrap().to_owned(),
    created.body["token"].as_str().unwrap().to_owned(),
  )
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

fn agent_config(plane: SocketAddr, name: &str, token: &str) -> ferricheck_runner::tunnel::TunnelConfig {
  ferricheck_runner::tunnel::TunnelConfig {
    url: format!("http://{plane}").parse().unwrap(),
    token: token.to_owned(),
    name: name.to_owned(),
    connections: 1,
    allow: Vec::new(),
    ca_file: None,
  }
}

/// An agent connected and told its allowlist.
async fn agent(
  plane: SocketAddr,
  name: &str,
  token: &str,
  shutdown: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
  let mut agent = ferricheck_runner::tunnel::start(agent_config(plane, name, token), shutdown.clone())
    .await
    .unwrap();
  tokio::time::timeout(Duration::from_secs(20), agent.ready())
    .await
    .expect("the agent connected")
    .unwrap();
  tokio::spawn(agent.wait())
}

/// The status an agent's handshake gets, and the reason the body gives.
async fn handshake(plane: SocketAddr, name: &str, token: &str) -> (u16, String) {
  let request = reqwest::Client::builder()
    .http1_only()
    .build()
    .unwrap()
    .get(format!(
      "http://{plane}/tunnel/v1/socket?name={name}&agent={}&connection=0",
      uuid::Uuid::now_v7()
    ))
    .bearer_auth(token);
  match ferricheck_core::recording::websocket(request).await {
    Ok(_) => (101, String::new()),
    Err(error) => {
      let refused = error
        .downcast_ref::<ferricheck_core::recording::Refused>()
        .expect("a refusal");
      (refused.status, refused.body.clone())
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
  let tunnels = format!("/api/v1/orgs/{}/tunnels", acme.slug);
  let created = app
    .post(
      &tunnels,
      &acme.cookie,
      json!({ "projectId": acme.project, "name": "Office", "allowlist": ["LocalHost:3000", "10.1.2.3/8:443,80"] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert!(created.body["token"].as_str().unwrap().starts_with("fct_"));
  let id = created.body["tunnel"]["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["tunnel"]["name"], "office");
  assert_eq!(
    created.body["tunnel"]["allowlist"],
    json!(["localhost:3000", "10.0.0.0/8:80,443"]),
    "entries are kept in one form"
  );
  assert_eq!(created.body["tunnel"]["connected"], false);

  for (body, field) in [
    (json!({ "projectId": acme.project, "name": "has space" }), "name"),
    (
      json!({ "projectId": acme.project, "name": "lab", "allowlist": ["localhost"] }),
      "allowlist",
    ),
    (json!({ "projectId": acme.project, "name": "office" }), "name"),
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
      Some(json!({ "allowlist": ["*.corp.example.com:443"] })),
    )
    .await;
  assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
  assert_eq!(changed.body["allowlist"], json!(["*.corp.example.com:443"]));

  let rotated = app
    .post(&format!("{tunnels}/{id}/token"), &acme.cookie, json!({}))
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  assert_ne!(rotated.body["token"], created.body["token"]);

  let listed = app.get(&tunnels, &acme.cookie).await;
  assert_eq!(listed.body.as_array().unwrap().len(), 1);
  let streams = app.get(&format!("{tunnels}/{id}/streams"), &acme.cookie).await;
  assert_eq!(streams.status, StatusCode::OK);
  assert_eq!(streams.body, json!([]));

  let other = org(&app, "other@example.com", "Globex").await;
  let hidden = app
    .get(&format!("/api/v1/orgs/{}/tunnels/{id}", other.slug), &other.cookie)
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
    "tunnel.token_rotated",
    "tunnel.deleted",
  ] {
    assert!(
      actions.contains(&action.to_owned()),
      "{action} not audited: {actions:?}"
    );
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn keys_need_tunnels_write_and_runs_open_their_own(pool: PgPool) {
  let app = TestApp::new(pool);
  let acme = org(&app, "salama@example.com", "Acme").await;
  let tunnels = format!("/api/v1/orgs/{}/tunnels", acme.slug);
  let input = json!({ "projectId": acme.project, "name": "office", "allowlist": ["localhost:3000"] });

  let checks = key(&app, &acme, "checks", &["checks:write"]).await;
  let refused = app.post(&tunnels, &checks, input.clone()).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let listed = app.get(&tunnels, &checks).await;
  assert_eq!(listed.status, StatusCode::OK, "reading needs checks:read alone");

  let manager = key(&app, &acme, "tunnels", &["tunnels:write"]).await;
  let created = app.post(&tunnels, &manager, input).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let named = created.body["tunnel"]["id"].as_str().unwrap().to_owned();

  let ci = key(&app, &acme, "ci", &["suites:run"]).await;
  let opened = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &ci,
      json!({ "projectId": acme.project, "allowlist": ["localhost:3000"] }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  assert_eq!(opened.body["tunnel"]["ephemeral"], true);
  assert!(opened.body["tunnel"]["name"].as_str().unwrap().starts_with("run-"));
  let ephemeral = opened.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let empty = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &ci,
      json!({ "projectId": acme.project, "allowlist": [] }),
    )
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
  assert_eq!(listed.body.as_array().unwrap().len(), 1, "a closed tunnel is left out");
  let with_closed = app.get(&format!("{tunnels}?closed=true"), &acme.cookie).await;
  let closed = with_closed
    .body
    .as_array()
    .unwrap()
    .iter()
    .find(|tunnel| tunnel["id"] == ephemeral.as_str())
    .unwrap()
    .clone();
  assert!(closed["closedAt"].is_string(), "{closed}");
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
  let lab_project = other_project.body["id"].as_str().unwrap().to_owned();
  let elsewhere = app
    .post(
      &format!("/api/v1/orgs/{}/tunnels", acme.slug),
      &acme.cookie,
      json!({ "projectId": lab_project, "name": "lab", "allowlist": ["lab.example.com:443"] }),
    )
    .await;
  let elsewhere = elsewhere.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let ci = key(&app, &acme, "ci", &["suites:run"]).await;
  let ephemeral = app
    .post(
      &format!("/api/v1/orgs/{}/tunnels/ephemeral", acme.slug),
      &ci,
      json!({ "projectId": acme.project, "allowlist": ["localhost:3000"] }),
    )
    .await;
  let ephemeral = ephemeral.body["tunnel"]["id"].as_str().unwrap().to_owned();

  let checks = format!("/api/v1/orgs/{}/checks", acme.slug);
  let check = |kind: &str, config: Value, tunnel: &str| {
    json!({ "projectId": acme.project, "name": format!("{kind} check"), "kind": kind, "config": config,
            "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel })
  };
  let http = json!({ "url": "https://intranet.example.com/health" });
  for (body, why) in [
    (check("http", http.clone(), &elsewhere), "another project's tunnel"),
    (check("http", http.clone(), &ephemeral), "an ephemeral tunnel"),
    (
      check(
        "dns",
        json!({ "name": "intranet.example.com", "recordType": "A" }),
        &office,
      ),
      "a DNS check",
    ),
    (
      check("http", http.clone(), &uuid::Uuid::now_v7().to_string()),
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
  let created = app.post(&checks, &acme.cookie, check("http", http, &office)).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  assert_eq!(created.body["tunnelId"], office.as_str());
  let id = created.body["id"].as_str().unwrap().to_owned();

  let exported = app
    .post(
      &format!("/api/v1/orgs/{}/export", acme.slug),
      &acme.cookie,
      json!({ "project": "default" }),
    )
    .await;
  assert_eq!(exported.status, StatusCode::OK, "{}", exported.body);
  assert_eq!(exported.body["checks"][0]["tunnel"], "office", "a declaration names it");

  let tunnel_path = format!("/api/v1/orgs/{}/tunnels/{office}", acme.slug);
  let held = app
    .request(Method::DELETE, &tunnel_path, Some(&acme.cookie), None)
    .await;
  assert_eq!(held.status, StatusCode::CONFLICT, "{}", held.body);
  let in_use = app.get(&tunnel_path, &acme.cookie).await;
  assert_eq!(in_use.body["checks"], 1);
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

  let sessions = format!("/api/v1/orgs/{}/sessions", acme.slug);
  let refused = app
    .post(
      &sessions,
      &acme.cookie,
      json!({ "projectId": acme.project, "locationId": location, "kind": "cdp", "tunnelId": elsewhere }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
  assert_eq!(refused.body["error"]["field"], "tunnelId");
  let recording = app
    .post(
      &format!("/api/v1/orgs/{}/recordings", acme.slug),
      &acme.cookie,
      json!({ "projectId": acme.project, "locationId": location, "url": "https://intranet.example.com/",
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
    StatusCode::UNPROCESSABLE_ENTITY,
    "a test names its project with its tunnel"
  );

  let run = app
    .post(
      &format!("/api/v1/orgs/{}/suite-runs", acme.slug),
      &ci,
      json!({ "project": "default", "tunnel": "nowhere" }),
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
    let max = ferricheck_server::plans::limits("free").max_tunnels;
    let mut tokens = Vec::new();
    for n in 0..=max {
      let (_, token) = tunnel(&app, &acme, &format!("site-{n}"), json!(["localhost:3000"])).await;
      tokens.push(token);
    }
    let shutdown = CancellationToken::new();
    let mut agents = Vec::new();
    for (n, token) in tokens.iter().enumerate().take(usize::try_from(max).unwrap()) {
      let stop = CancellationToken::new();
      agents.push((agent(plane, &format!("site-{n}"), token, &stop).await, stop));
    }
    let last = usize::try_from(max).unwrap();
    let (status, reason) = handshake(plane, &format!("site-{last}"), &tokens[last]).await;
    assert_eq!(status, 429, "{reason}");
    assert!(reason.contains(&format!("at most {max} tunnels")), "{reason}");
    let ci = key(&app, &acme, "ci", &["suites:run"]).await;
    let refused = app
      .post(
        &format!("/api/v1/orgs/{}/tunnels/ephemeral", acme.slug),
        &ci,
        json!({ "projectId": acme.project, "allowlist": ["localhost:3000"] }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.body);

    let (first, stop) = agents.remove(0);
    stop.cancel();
    first.await.unwrap().unwrap();
    let freed = agent(plane, &format!("site-{last}"), &tokens[last], &shutdown).await;
    shutdown.cancel();
    freed.await.unwrap().unwrap();
    for (agent, stop) in agents {
      stop.cancel();
      agent.await.unwrap().unwrap();
    }
  })
  .await;
}

/// The agent's connection: a wrong name or token is refused, a change to
/// the allowlist reaches it at once and decides what it opens, and
/// rotating the token drops it for good.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_follow_their_tunnel(_: PgPoolOptions, connect: PgConnectOptions) {
  common::system(connect, |pool| async move {
    let app = TestApp::new(pool);
    ferricheck_server::engine::spawn_hub(&app.state);
    let plane = serve(&app).await;
    let acme = org(&app, "salama@example.com", "Acme").await;
    let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = open.local_addr().unwrap().port();
    let (id, token) = tunnel(&app, &acme, "office", json!(["127.0.0.1:1"])).await;
    let tunnel: uuid::Uuid = id.parse().unwrap();

    assert_eq!(handshake(plane, "office", "fct_wrong").await.0, 401);
    let (status, reason) = handshake(plane, "lab", &token).await;
    assert_eq!(status, 409);
    assert!(reason.contains("for the tunnel office, not lab"), "{reason}");

    let shutdown = CancellationToken::new();
    let running = agent(plane, "office", &token, &shutdown).await;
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
        &format!("/api/v1/orgs/{}/tunnels/{id}", acme.slug),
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

    let rotated = app
      .post(
        &format!("/api/v1/orgs/{}/tunnels/{id}/token", acme.slug),
        &acme.cookie,
        json!({}),
      )
      .await;
    assert_eq!(rotated.status, StatusCode::OK);
    let ended = tokio::time::timeout(Duration::from_secs(20), running)
      .await
      .expect("the agent was dropped")
      .unwrap();
    let error = ended.expect_err("an agent whose token was rotated stops");
    assert!(format!("{error:#}").contains("refused the tunnel"), "{error:#}");
    let fresh = rotated.body["token"].as_str().unwrap();
    assert_eq!(handshake(plane, "office", fresh).await.0, 101);
    shutdown.cancel();
    drop(open);
  })
  .await;
}
