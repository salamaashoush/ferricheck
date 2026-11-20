#![cfg(test)]
//! OAuth for the MCP endpoint: discovery, client registration, consent,
//! tokens, and every refusal around them, driven the way an MCP client and
//! a person in the browser would drive them. The last test runs rmcp's own
//! OAuth client against a live server through to a tool call.

mod common;

use std::net::SocketAddr;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{ORIGIN, TestApp};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const REDIRECT: &str = "http://127.0.0.1:7777/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const RESOURCE: &str = "http://localhost:3000/mcp";

fn challenge(verifier: &str) -> String {
  URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

struct Reply {
  status: StatusCode,
  headers: HeaderMap,
  body: Value,
}

impl Reply {
  fn location(&self) -> url::Url {
    let location = self
      .headers
      .get(header::LOCATION)
      .unwrap_or_else(|| panic!("no Location in a {} answer: {}", self.status, self.body));
    url::Url::parse(location.to_str().unwrap()).unwrap()
  }

  fn header(&self, name: header::HeaderName) -> String {
    self
      .headers
      .get(name)
      .map(|value| value.to_str().unwrap().to_owned())
      .unwrap_or_default()
  }
}

fn query(url: &url::Url, name: &str) -> Option<String> {
  url
    .query_pairs()
    .find(|(key, _)| key == name)
    .map(|(_, value)| value.into_owned())
}

async fn send(
  app: &TestApp,
  method: Method,
  uri: &str,
  headers: &[(&str, &str)],
  body: Option<(&str, String)>,
) -> Reply {
  let mut builder = Request::builder().method(method).uri(uri);
  for (name, value) in headers {
    builder = builder.header(*name, *value);
  }
  let request = match body {
    Some((kind, text)) => builder.header(header::CONTENT_TYPE, kind).body(Body::from(text)),
    None => builder.body(Body::empty()),
  }
  .unwrap();
  let response = app.router.clone().oneshot(request).await.unwrap();
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = response.into_body().collect().await.unwrap().to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  // A tool answer may come as a single server-sent event.
  let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
    text
      .lines()
      .filter_map(|line| line.strip_prefix("data:"))
      .find_map(|data| serde_json::from_str(data.trim()).ok())
      .unwrap_or(Value::Null)
  });
  Reply { status, headers, body }
}

async fn form(app: &TestApp, uri: &str, pairs: &[(&str, &str)]) -> Reply {
  let body = url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(pairs)
    .finish();
  send(
    app,
    Method::POST,
    uri,
    &[],
    Some(("application/x-www-form-urlencoded", body)),
  )
  .await
}

/// A public client registered the way MCP clients before Client ID
/// Metadata Documents do.
async fn register(app: &TestApp) -> String {
  let reply = send(
    app,
    Method::POST,
    "/api/v1/oauth/register",
    &[],
    Some((
      "application/json",
      json!({
        "client_name": "Test agent",
        "redirect_uris": [REDIRECT],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
      })
      .to_string(),
    )),
  )
  .await;
  assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
  assert!(reply.body.get("client_secret").is_none(), "{}", reply.body);
  reply.body["client_id"].as_str().unwrap().to_owned()
}

/// The authorization request a client sends the browser to, with
/// `changes` replacing (or, given `None`, removing) the usual parameters.
async fn authorize(app: &TestApp, client_id: &str, changes: &[(&str, Option<&str>)]) -> Reply {
  let code_challenge = challenge(VERIFIER);
  let mut params: Vec<(&str, String)> = vec![
    ("response_type", "code".to_owned()),
    ("client_id", client_id.to_owned()),
    ("redirect_uri", REDIRECT.to_owned()),
    ("code_challenge", code_challenge),
    ("code_challenge_method", "S256".to_owned()),
    ("state", "opaque-state".to_owned()),
    ("scope", "checks:read incidents:write".to_owned()),
    ("resource", RESOURCE.to_owned()),
  ];
  for (name, value) in changes {
    params.retain(|(key, _)| key != name);
    if let Some(value) = value {
      params.push((name, (*value).to_owned()));
    }
  }
  let query = url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(params)
    .finish();
  let reply = send(app, Method::GET, &format!("/api/v1/oauth/authorize?{query}"), &[], None).await;
  assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
  reply
}

/// The parked request the browser lands on the consent screen with.
async fn request_id(app: &TestApp, client_id: &str) -> String {
  let landing = authorize(app, client_id, &[]).await.location();
  assert_eq!(landing.path(), "/authorize", "{landing}");
  query(&landing, "request").unwrap_or_else(|| panic!("no request in {landing}"))
}

async fn approve(app: &TestApp, cookie: &str, request: &str, org: &str, scopes: &[&str]) -> Reply {
  send(
    app,
    Method::POST,
    &format!("/api/v1/oauth/requests/{request}/approve"),
    &[("cookie", cookie), ("origin", ORIGIN)],
    Some((
      "application/json",
      json!({ "orgs": [org], "scopes": scopes }).to_string(),
    )),
  )
  .await
}

/// A code for `client_id`, approved by the person behind `cookie`.
async fn code_for(app: &TestApp, cookie: &str, org: &str, client_id: &str, scopes: &[&str]) -> String {
  let request = request_id(app, client_id).await;
  let approved = approve(app, cookie, &request, org, scopes).await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  let back = url::Url::parse(approved.body["redirectTo"].as_str().unwrap()).unwrap();
  assert_eq!(query(&back, "state").as_deref(), Some("opaque-state"));
  assert_eq!(query(&back, "iss").as_deref(), Some(ORIGIN));
  query(&back, "code").unwrap()
}

async fn redeem(app: &TestApp, client_id: &str, code: &str, verifier: &str) -> Reply {
  form(
    app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", client_id),
      ("code", code),
      ("code_verifier", verifier),
      ("redirect_uri", REDIRECT),
      ("resource", RESOURCE),
    ],
  )
  .await
}

async fn refresh(app: &TestApp, client_id: &str, token: &str, scope: Option<&str>) -> Reply {
  let mut pairs = vec![
    ("grant_type", "refresh_token"),
    ("client_id", client_id),
    ("refresh_token", token),
    ("resource", RESOURCE),
  ];
  if let Some(scope) = scope {
    pairs.push(("scope", scope));
  }
  form(app, "/api/v1/oauth/token", &pairs).await
}

struct Connected {
  client_id: String,
  access: String,
  refresh: String,
}

/// The whole flow: registration, consent, code, tokens.
async fn connect(app: &TestApp, cookie: &str, org: &str, scopes: &[&str]) -> Connected {
  let client_id = register(app).await;
  let code = code_for(app, cookie, org, &client_id, scopes).await;
  let tokens = redeem(app, &client_id, &code, VERIFIER).await;
  assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
  assert_eq!(tokens.header(header::CACHE_CONTROL), "no-store");
  assert_eq!(tokens.body["token_type"], "Bearer");
  assert_eq!(tokens.body["expires_in"], 3600);
  Connected {
    client_id,
    access: tokens.body["access_token"].as_str().unwrap().to_owned(),
    refresh: tokens.body["refresh_token"].as_str().unwrap().to_owned(),
  }
}

async fn mcp(app: &TestApp, token: &str, message: Value) -> Reply {
  mcp_at(app, "/mcp", token, message).await
}

/// A message to the MCP endpoint at `path`: `/mcp`, or one narrowed below it.
async fn mcp_at(app: &TestApp, path: &str, token: &str, message: Value) -> Reply {
  let mut headers = vec![
    ("host", "ferricheck.example.com".to_owned()),
    ("authorization", format!("Bearer {token}")),
    ("accept", "application/json, text/event-stream".to_owned()),
  ];
  if message["method"] != "initialize" {
    headers.push(("mcp-protocol-version", "2025-06-18".to_owned()));
  }
  let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
  send(
    app,
    Method::POST,
    path,
    &headers,
    Some(("application/json", message.to_string())),
  )
  .await
}

async fn call_at(app: &TestApp, path: &str, token: &str, name: &str, arguments: Value) -> Reply {
  mcp_at(
    app,
    path,
    token,
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
  )
  .await
}

/// The tools the endpoint at `path` lists, by name.
async fn listed_at(app: &TestApp, path: &str, token: &str) -> Vec<Value> {
  let listed = mcp_at(
    app,
    path,
    token,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  listed.body["result"]["tools"].as_array().cloned().unwrap_or_default()
}

/// A tool's answer: its structured content, or its error text.
fn answered(reply: &Reply) -> (bool, Value) {
  let result = &reply.body["result"];
  let failed = result["isError"] == true;
  let content = if failed {
    Value::String(result["content"][0]["text"].as_str().unwrap_or_default().to_owned())
  } else {
    result["structuredContent"].clone()
  };
  (failed, content)
}

/// Approves `request` for these organizations.
async fn approve_in(app: &TestApp, cookie: &str, request: &str, orgs: &[&str], scopes: &[&str]) -> Reply {
  send(
    app,
    Method::POST,
    &format!("/api/v1/oauth/requests/{request}/approve"),
    &[("cookie", cookie), ("origin", ORIGIN)],
    Some((
      "application/json",
      json!({ "orgs": orgs, "scopes": scopes }).to_string(),
    )),
  )
  .await
}

/// Tokens for a client connected to `resource`, approved for `orgs`.
async fn connect_to(app: &TestApp, cookie: &str, resource: &str, orgs: &[&str], scopes: &[&str]) -> String {
  let client_id = register(app).await;
  let landing = authorize(app, &client_id, &[("resource", Some(resource))])
    .await
    .location();
  let request = query(&landing, "request").unwrap();
  let approved = approve_in(app, cookie, &request, orgs, scopes).await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  let back = url::Url::parse(approved.body["redirectTo"].as_str().unwrap()).unwrap();
  let code = query(&back, "code").unwrap();
  let tokens = form(
    app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
      ("code_verifier", VERIFIER),
      ("redirect_uri", REDIRECT),
      ("resource", resource),
    ],
  )
  .await;
  assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
  tokens.body["access_token"].as_str().unwrap().to_owned()
}

async fn tools(app: &TestApp, token: &str) -> Vec<String> {
  let listed = mcp(app, token, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
  let mut names: Vec<String> = listed.body["result"]["tools"]
    .as_array()
    .cloned()
    .unwrap_or_default()
    .iter()
    .map(|tool| tool["name"].as_str().unwrap().to_owned())
    .collect();
  names.sort();
  names
}

async fn call(app: &TestApp, token: &str, name: &str, arguments: Value) -> Reply {
  mcp(
    app,
    token,
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": name, "arguments": arguments,
                        "_meta": { "io.modelcontextprotocol/clientInfo": { "name": "self-reported", "version": "1" } } } }),
  )
  .await
}

/// Signs someone up with their own organization, then adds them to `org`
/// in `role`.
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

async fn audit_actions(app: &TestApp, cookie: &str, org: &str) -> Vec<Value> {
  let entries = app.get(&format!("/api/v1/orgs/{org}/audit"), cookie).await;
  assert_eq!(entries.status, StatusCode::OK, "{}", entries.body);
  entries.body["items"].as_array().cloned().unwrap_or_default()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mcp_points_clients_at_its_authorization_server(pool: PgPool) {
  let app = TestApp::new(pool);
  let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
    "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } });
  let anonymous = send(
    &app,
    Method::POST,
    "/mcp",
    &[("accept", "application/json, text/event-stream")],
    Some(("application/json", initialize.to_string())),
  )
  .await;
  assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
  let challenge = anonymous.header(header::WWW_AUTHENTICATE);
  assert!(
    challenge
      .starts_with(r#"Bearer resource_metadata="http://localhost:3000/.well-known/oauth-protected-resource/mcp""#),
    "{challenge}"
  );
  assert!(challenge.contains(r#"scope="checks:read"#), "{challenge}");
  let stale = mcp(&app, "fcoa_not-a-token", initialize.clone()).await;
  assert_eq!(stale.status, StatusCode::UNAUTHORIZED);
  assert!(
    stale
      .header(header::WWW_AUTHENTICATE)
      .contains(r#"error="invalid_token""#)
  );

  for path in [
    "/.well-known/oauth-protected-resource/mcp",
    "/.well-known/oauth-protected-resource",
  ] {
    let resource = send(&app, Method::GET, path, &[], None).await;
    assert_eq!(resource.status, StatusCode::OK);
    assert_eq!(resource.body["resource"], RESOURCE);
    assert_eq!(resource.body["authorization_servers"], json!([ORIGIN]));
    // Every scope a tool needs, so a client asking for these reaches them all.
    for scope in [
      "suites:run",
      "sessions:run",
      "alerting:write",
      "secrets:write",
      "visual:approve",
    ] {
      assert!(
        resource.body["scopes_supported"]
          .as_array()
          .unwrap()
          .contains(&json!(scope)),
        "{scope}: {}",
        resource.body
      );
    }
  }
  assert!(challenge.contains("suites:run"), "{challenge}");
  let api = send(
    &app,
    Method::GET,
    "/.well-known/oauth-protected-resource/api",
    &[],
    None,
  )
  .await;
  assert_eq!(api.body["resource"], "http://localhost:3000/api");
  let unknown = send(
    &app,
    Method::GET,
    "/.well-known/oauth-protected-resource/other",
    &[],
    None,
  )
  .await;
  assert_eq!(unknown.status, StatusCode::NOT_FOUND);
  let server = send(&app, Method::GET, "/.well-known/oauth-authorization-server", &[], None).await;
  assert_eq!(server.body["issuer"], ORIGIN);
  assert_eq!(server.body["code_challenge_methods_supported"], json!(["S256"]));
  assert_eq!(server.body["client_id_metadata_document_supported"], true);
  assert_eq!(server.body["authorization_response_iss_parameter_supported"], true);
  assert_eq!(
    server.body["registration_endpoint"],
    "http://localhost:3000/api/v1/oauth/register"
  );
  assert_eq!(
    server.body["device_authorization_endpoint"],
    "http://localhost:3000/api/v1/oauth/device"
  );
  // Browser-based clients read these from another origin.
  let preflight = send(
    &app,
    Method::OPTIONS,
    "/api/v1/oauth/token",
    &[
      ("origin", "https://inspector.example.com"),
      ("access-control-request-method", "POST"),
    ],
    None,
  )
  .await;
  assert_eq!(preflight.header(header::ACCESS_CONTROL_ALLOW_ORIGIN), "*");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_authorized_agent_calls_tools_as_its_person(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let agent = connect(&app, &owner, &org, &["checks:read", "incidents:write"]).await;
  assert!(agent.access.starts_with("fcoa_"));

  let names = tools(&app, &agent.access).await;
  for expected in ["list_projects", "list_checks", "acknowledge_incident", "list_incidents"] {
    assert!(names.contains(&expected.to_owned()), "{names:?}");
  }
  for hidden in ["create_check", "deploy", "run_check", "trigger_checks"] {
    assert!(!names.contains(&hidden.to_owned()), "{names:?}");
  }
  let projects = call(&app, &agent.access, "list_projects", json!({})).await;
  assert_eq!(projects.body["result"]["isError"], false, "{}", projects.body);
  assert_eq!(
    projects.body["result"]["structuredContent"]["items"]
      .as_array()
      .unwrap()
      .len(),
    1
  );

  // A write through the agent is the person's, by way of the client.
  let incident = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &owner,
      json!({ "title": "Checkout is slow" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  let id = incident.body["id"].as_str().unwrap();
  let acknowledged = call(
    &app,
    &agent.access,
    "acknowledge_incident",
    json!({ "project": "web", "id": id }),
  )
  .await;
  assert_eq!(acknowledged.body["result"]["isError"], false, "{}", acknowledged.body);
  let entries = audit_actions(&app, &owner, &org).await;
  let ack = entries
    .iter()
    .find(|entry| entry["action"] == "incident.acknowledged")
    .unwrap();
  assert_eq!(ack["actorKind"], "user", "{ack}");
  assert_eq!(ack["actorEmail"], "salama@example.com");
  assert_eq!(ack["authMethod"], "mcp");
  assert_eq!(
    ack["mcpClient"], "Test agent",
    "the registered name, not the self-reported one"
  );
  let granted = entries
    .iter()
    .find(|entry| entry["action"] == "agent.authorized")
    .unwrap();
  assert_eq!(granted["authMethod"], "session");
  assert_eq!(granted["data"]["clientName"], "Test agent");
  assert_eq!(granted["data"]["scopes"], json!(["checks:read", "incidents:write"]));
  assert_eq!(granted["data"]["redirectHost"], "127.0.0.1");

  // The token is for the MCP endpoint, not the API behind it.
  let direct = send(
    &app,
    Method::GET,
    &format!("/api/v1/orgs/{org}/projects"),
    &[("authorization", &format!("Bearer {}", agent.access))],
    None,
  )
  .await;
  assert_eq!(direct.status, StatusCode::UNAUTHORIZED);

  let listed = app.get(&format!("/api/v1/orgs/{org}/agents"), &owner).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(listed.body["items"][0]["clientName"], "Test agent");
  assert_eq!(listed.body["items"][0]["clientId"], agent.client_id);
  assert_eq!(listed.body["items"][0]["mine"], true);
  assert!(listed.body["items"][0]["lastUsedAt"].is_string(), "{}", listed.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn pkce_is_required_and_checked(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let client_id = register(&app).await;

  let missing = authorize(&app, &client_id, &[("code_challenge", None)])
    .await
    .location();
  assert_eq!(missing.as_str().split('?').next(), Some(REDIRECT));
  assert_eq!(query(&missing, "error").as_deref(), Some("invalid_request"));
  assert_eq!(query(&missing, "state").as_deref(), Some("opaque-state"));
  assert_eq!(query(&missing, "iss").as_deref(), Some(ORIGIN));
  let plain = authorize(&app, &client_id, &[("code_challenge_method", Some("plain"))])
    .await
    .location();
  assert_eq!(query(&plain, "error").as_deref(), Some("invalid_request"));
  let unnamed = authorize(&app, &client_id, &[("code_challenge_method", None)])
    .await
    .location();
  assert_eq!(query(&unnamed, "error").as_deref(), Some("invalid_request"));

  let code = code_for(&app, &owner, &org, &client_id, &["checks:read"]).await;
  let no_verifier = form(
    &app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
    ],
  )
  .await;
  assert_eq!(no_verifier.status, StatusCode::BAD_REQUEST);
  assert_eq!(no_verifier.body["error"], "invalid_request");
  let wrong = redeem(&app, &client_id, &code, &"x".repeat(43)).await;
  assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
  assert_eq!(wrong.body["error"], "invalid_grant");
  // A wrong verifier does not spend the code for its rightful holder.
  let right = redeem(&app, &client_id, &code, VERIFIER).await;
  assert_eq!(right.status, StatusCode::OK, "{}", right.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn redirects_go_only_where_the_client_registered(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let client_id = register(&app).await;

  // Never back to an unregistered address, not even with an error.
  for elsewhere in ["https://evil.example.com/callback", "http://127.0.0.1:7777/other"] {
    let refused = authorize(&app, &client_id, &[("redirect_uri", Some(elsewhere))])
      .await
      .location();
    assert_eq!(refused.path(), "/authorize", "{refused}");
    assert_eq!(refused.host_str(), Some("localhost"));
    assert!(
      query(&refused, "error")
        .unwrap()
        .contains("not one this application registered")
    );
  }
  let unknown = authorize(&app, "fcoc_nobody", &[]).await.location();
  assert_eq!(unknown.path(), "/authorize");
  assert!(query(&unknown, "error").unwrap().contains("not registered"));
  // A loopback redirect may name another port.
  let other_port = authorize(
    &app,
    &client_id,
    &[("redirect_uri", Some("http://127.0.0.1:50123/callback"))],
  )
  .await
  .location();
  assert!(query(&other_port, "request").is_some(), "{other_port}");

  let code = code_for(&app, &owner, &org, &client_id, &["checks:read"]).await;
  let switched = form(
    &app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
      ("code_verifier", VERIFIER),
      ("redirect_uri", "http://127.0.0.1:7777/other"),
    ],
  )
  .await;
  assert_eq!(switched.body["error"], "invalid_grant", "{}", switched.body);

  let bad_registration = send(
    &app,
    Method::POST,
    "/api/v1/oauth/register",
    &[],
    Some((
      "application/json",
      json!({ "client_name": "x", "redirect_uris": ["http://evil.example.com/cb"] }).to_string(),
    )),
  )
  .await;
  assert_eq!(bad_registration.status, StatusCode::BAD_REQUEST);
  assert_eq!(bad_registration.body["error"], "invalid_redirect_uri");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn tokens_are_bound_to_the_mcp_endpoint(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let client_id = register(&app).await;

  let elsewhere = authorize(&app, &client_id, &[("resource", Some("https://api.example.com/mcp"))])
    .await
    .location();
  assert_eq!(query(&elsewhere, "error").as_deref(), Some("invalid_target"));
  // RFC 3986 lets the case of the scheme and host and a trailing slash differ.
  let spelled = authorize(&app, &client_id, &[("resource", Some("HTTP://LOCALHOST:3000/mcp/"))])
    .await
    .location();
  assert!(query(&spelled, "request").is_some(), "{spelled}");

  let code = code_for(&app, &owner, &org, &client_id, &["checks:read"]).await;
  let wrong_target = form(
    &app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
      ("code_verifier", VERIFIER),
      ("resource", "https://api.example.com/mcp"),
    ],
  )
  .await;
  assert_eq!(wrong_target.body["error"], "invalid_target");

  // A server answering at another address is another audience.
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  let moved = TestApp::with(pool, |config| {
    config.public_url = "https://ferricheck.example.com".parse().unwrap();
  });
  assert_ne!(tools(&app, &agent.access).await, Vec::<String>::new());
  let refused = mcp(
    &moved,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
}

/// A grant is for one resource (RFC 8707): an API token works on the API
/// and is refused at `/mcp`, an MCP token the reverse, and neither can be
/// renewed for the other.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn api_and_mcp_tokens_are_each_refused_by_the_other(pool: PgPool) {
  const API: &str = "http://localhost:3000/api";
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let client_id = register(&app).await;
  let landing = authorize(&app, &client_id, &[("resource", Some(API))]).await.location();
  let request = query(&landing, "request").unwrap();
  let consent = send(
    &app,
    Method::GET,
    &format!("/api/v1/oauth/requests/{request}"),
    &[("cookie", &owner)],
    None,
  )
  .await;
  assert_eq!(consent.body["resource"], "api", "{}", consent.body);
  let approved = approve(&app, &owner, &request, &org, &["checks:read"]).await;
  let back = url::Url::parse(approved.body["redirectTo"].as_str().unwrap()).unwrap();
  let code = query(&back, "code").unwrap();
  let mismatched = form(
    &app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
      ("code_verifier", VERIFIER),
      ("redirect_uri", REDIRECT),
      ("resource", RESOURCE),
    ],
  )
  .await;
  assert_eq!(mismatched.body["error"], "invalid_target", "{}", mismatched.body);
  let tokens = form(
    &app,
    "/api/v1/oauth/token",
    &[
      ("grant_type", "authorization_code"),
      ("client_id", &client_id),
      ("code", &code),
      ("code_verifier", VERIFIER),
      ("redirect_uri", REDIRECT),
      ("resource", API),
    ],
  )
  .await;
  assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
  let access = tokens.body["access_token"].as_str().unwrap();
  let direct = send(
    &app,
    Method::GET,
    &format!("/api/v1/orgs/{org}/projects"),
    &[("authorization", &format!("Bearer {access}"))],
    None,
  )
  .await;
  assert_eq!(direct.status, StatusCode::OK, "{}", direct.body);
  let through_mcp = mcp(
    &app,
    access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(through_mcp.status, StatusCode::UNAUTHORIZED);
  let renamed = refresh(&app, &client_id, tokens.body["refresh_token"].as_str().unwrap(), None).await;
  assert_eq!(
    renamed.body["error"], "invalid_target",
    "a refresh naming the MCP endpoint for an API grant: {}",
    renamed.body
  );

  // And an MCP token, the other way.
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  let at_api = send(
    &app,
    Method::GET,
    &format!("/api/v1/orgs/{org}/projects"),
    &[("authorization", &format!("Bearer {}", agent.access))],
    None,
  )
  .await;
  assert_eq!(at_api.status, StatusCode::UNAUTHORIZED);
  assert!(tools(&app, &agent.access).await.contains(&"list_projects".to_owned()));
  let elsewhere = authorize(&app, &client_id, &[("resource", Some("http://localhost:3000/admin"))])
    .await
    .location();
  assert_eq!(query(&elsewhere, "error").as_deref(), Some("invalid_target"));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_replayed_code_revokes_what_it_granted(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let client_id = register(&app).await;
  let code = code_for(&app, &owner, &org, &client_id, &["checks:read"]).await;
  let first = redeem(&app, &client_id, &code, VERIFIER).await;
  assert_eq!(first.status, StatusCode::OK);
  let access = first.body["access_token"].as_str().unwrap();
  assert_ne!(tools(&app, access).await, Vec::<String>::new());

  let replay = redeem(&app, &client_id, &code, VERIFIER).await;
  assert_eq!(replay.status, StatusCode::BAD_REQUEST);
  assert_eq!(replay.body["error"], "invalid_grant");
  let after = mcp(
    &app,
    access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(after.status, StatusCode::UNAUTHORIZED);
  let refreshed = refresh(&app, &client_id, first.body["refresh_token"].as_str().unwrap(), None).await;
  assert_eq!(refreshed.body["error"], "invalid_grant");
  let entries = audit_actions(&app, &owner, &org).await;
  let revoked = entries.iter().find(|entry| entry["action"] == "agent.revoked").unwrap();
  assert_eq!(revoked["data"]["reason"], "code_replayed");
  assert_eq!(revoked["actorKind"], "system");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn refresh_tokens_rotate_and_a_reused_one_revokes_the_family(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let agent = connect(&app, &owner, &org, &["checks:read", "incidents:write"]).await;

  let rotated = refresh(&app, &agent.client_id, &agent.refresh, None).await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  let access = rotated.body["access_token"].as_str().unwrap().to_owned();
  let next = rotated.body["refresh_token"].as_str().unwrap().to_owned();
  assert_ne!(next, agent.refresh);
  assert_ne!(tools(&app, &access).await, Vec::<String>::new());
  // A refresh may narrow what the new access token holds.
  let narrowed = refresh(&app, &agent.client_id, &next, Some("checks:read")).await;
  assert_eq!(narrowed.status, StatusCode::OK, "{}", narrowed.body);
  assert_eq!(narrowed.body["scope"], "checks:read");
  let narrow_access = narrowed.body["access_token"].as_str().unwrap().to_owned();
  assert!(
    !tools(&app, &narrow_access)
      .await
      .contains(&"acknowledge_incident".to_owned())
  );
  let latest = narrowed.body["refresh_token"].as_str().unwrap().to_owned();

  // Someone holds the first refresh token after it was exchanged.
  let stolen = refresh(&app, &agent.client_id, &agent.refresh, None).await;
  assert_eq!(stolen.status, StatusCode::BAD_REQUEST);
  assert_eq!(stolen.body["error"], "invalid_grant");
  let family = refresh(&app, &agent.client_id, &latest, None).await;
  assert_eq!(family.body["error"], "invalid_grant", "every token of the grant goes");
  for token in [&agent.access, &access, &narrow_access] {
    let refused = mcp(
      &app,
      token,
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
  }
  let entries = audit_actions(&app, &owner, &org).await;
  assert!(
    entries
      .iter()
      .any(|entry| entry["action"] == "agent.revoked" && entry["data"]["reason"] == "refresh_token_reused"),
    "{entries:?}"
  );
  let listed = app.get(&format!("/api/v1/orgs/{org}/agents"), &owner).await;
  assert_eq!(listed.body["items"], json!([]));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn revoked_and_expired_tokens_are_refused(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;

  // Expired.
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  sqlx::query("UPDATE oauth_tokens SET expires_at = now() - interval '1 second' WHERE kind = 'access'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let expired = mcp(
    &app,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
  assert!(expired.header(header::WWW_AUTHENTICATE).contains("invalid_token"));
  // The refresh token gets a new one, until it expires too.
  let renewed = refresh(&app, &agent.client_id, &agent.refresh, None).await;
  assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
  sqlx::query("UPDATE oauth_tokens SET expires_at = now() - interval '1 second' WHERE kind = 'refresh'")
    .execute(&app.state.db)
    .await
    .unwrap();
  let stale = refresh(
    &app,
    &agent.client_id,
    renewed.body["refresh_token"].as_str().unwrap(),
    None,
  )
  .await;
  assert_eq!(stale.body["error"], "invalid_grant");

  // Revoked by the person in Settings.
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  let grant = app.get(&format!("/api/v1/orgs/{org}/agents"), &owner).await.body["items"][0]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let revoked = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/agents/{grant}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  let refused = mcp(
    &app,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
  assert_eq!(
    refresh(&app, &agent.client_id, &agent.refresh, None).await.body["error"],
    "invalid_grant"
  );

  // Revoked by the client (RFC 7009): an access token alone, then the
  // refresh token with its grant. Unknown tokens answer the same.
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  let gone = form(
    &app,
    "/api/v1/oauth/revoke",
    &[("client_id", &agent.client_id), ("token", &agent.access)],
  )
  .await;
  assert_eq!(gone.status, StatusCode::OK);
  let refused = mcp(
    &app,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
  let renewed = refresh(&app, &agent.client_id, &agent.refresh, None).await;
  assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
  let next = renewed.body["refresh_token"].as_str().unwrap();
  let gone = form(
    &app,
    "/api/v1/oauth/revoke",
    &[
      ("client_id", &agent.client_id),
      ("token", next),
      ("token_type_hint", "refresh_token"),
    ],
  )
  .await;
  assert_eq!(gone.status, StatusCode::OK);
  let refused = mcp(
    &app,
    renewed.body["access_token"].as_str().unwrap(),
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
  let unknown = form(
    &app,
    "/api/v1/oauth/revoke",
    &[("client_id", &agent.client_id), ("token", "fcoa_unknown")],
  )
  .await;
  assert_eq!(unknown.status, StatusCode::OK);
  let entries = audit_actions(&app, &owner, &org).await;
  let by_client = entries
    .iter()
    .find(|entry| entry["action"] == "agent.revoked" && entry["data"]["reason"] == "revoked_by_client")
    .unwrap();
  assert_eq!(by_client["mcpClient"], "Test agent");
  assert!(
    entries
      .iter()
      .any(|entry| entry["action"] == "agent.revoked" && entry["data"]["reason"] == "revoked")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_never_holds_more_than_its_person(pool: PgPool) {
  let app = TestApp::new(pool);
  let (_, org) = app.signup("salama@example.com", "Acme").await;
  let (viewer, viewer_id) = join(&app, &org, "viewer@example.com", "viewer").await;
  let client_id = register(&app).await;

  let request = request_id(&app, &client_id).await;
  let consent = send(
    &app,
    Method::GET,
    &format!("/api/v1/oauth/requests/{request}"),
    &[("cookie", &viewer)],
    None,
  )
  .await;
  assert_eq!(consent.status, StatusCode::OK, "{}", consent.body);
  assert_eq!(consent.body["client"]["name"], "Test agent");
  assert!(
    consent.body["client"]["host"].is_null(),
    "a registration vouches for nothing"
  );
  assert_eq!(consent.body["redirectHost"], "127.0.0.1");
  assert_eq!(consent.body["local"], true);
  let acme = consent.body["organizations"]
    .as_array()
    .unwrap()
    .iter()
    .find(|o| o["slug"] == org.as_str())
    .unwrap()
    .clone();
  assert_eq!(acme["role"], "viewer");
  assert!(!acme["allowed"].as_array().unwrap().contains(&json!("checks:write")));

  let escalated = approve(&app, &viewer, &request, &org, &["checks:write"]).await;
  assert_eq!(escalated.status, StatusCode::FORBIDDEN, "{}", escalated.body);
  let unknown = authorize(&app, &client_id, &[("scope", Some("checks:read checks:delete"))])
    .await
    .location();
  assert_eq!(query(&unknown, "error").as_deref(), Some("invalid_scope"));

  let agent = connect(&app, &viewer, &org, &["checks:read"]).await;
  let widened = refresh(&app, &agent.client_id, &agent.refresh, Some("checks:read admin")).await;
  assert_eq!(widened.body["error"], "invalid_scope", "{}", widened.body);

  // A grant follows the person's role down: promoted, granted writes,
  // then demoted, the agent can only read.
  sqlx::query("UPDATE memberships SET role = 'member' WHERE user_id = $1")
    .bind(viewer_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  let writer = connect(&app, &viewer, &org, &["checks:read", "incidents:write"]).await;
  assert!(
    tools(&app, &writer.access)
      .await
      .contains(&"acknowledge_incident".to_owned())
  );
  sqlx::query("UPDATE memberships SET role = 'viewer' WHERE user_id = $1")
    .bind(viewer_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  let names = tools(&app, &writer.access).await;
  assert!(names.contains(&"list_incidents".to_owned()), "{names:?}");
  assert!(!names.contains(&"acknowledge_incident".to_owned()), "{names:?}");
  // Leaving the organization takes the grant with the membership.
  sqlx::query("DELETE FROM memberships WHERE user_id = $1 AND org_id = (SELECT id FROM organizations WHERE slug = $2)")
    .bind(viewer_id)
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let gone = mcp(
    &app,
    &writer.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_stays_in_the_organization_it_was_granted(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (other_owner, other) = app.signup("someone@example.com", "Globex").await;
  let incident = app
    .post(
      &format!("/api/v1/orgs/{other}/projects/web/incidents"),
      &other_owner,
      json!({ "title": "Globex is down" }),
    )
    .await;
  let foreign = incident.body["id"].as_str().unwrap();

  // Not a member there: no grant for it.
  let client_id = register(&app).await;
  let request = request_id(&app, &client_id).await;
  let refused = approve(&app, &owner, &request, &other, &["incidents:read"]).await;
  assert_eq!(refused.status, StatusCode::NOT_FOUND);

  let agent = connect(&app, &owner, &org, &["incidents:write"]).await;
  let reached = call(
    &app,
    &agent.access,
    "get_incident",
    json!({ "project": "web", "id": foreign }),
  )
  .await;
  assert_eq!(reached.body["result"]["isError"], true, "{}", reached.body);
  assert_eq!(
    reached.body["result"]["structuredContent"]["error"]["code"],
    "not_found"
  );
  let acknowledged = call(
    &app,
    &agent.access,
    "acknowledge_incident",
    json!({ "project": "web", "id": foreign }),
  )
  .await;
  assert_eq!(acknowledged.body["result"]["isError"], true);
  let state: String = sqlx::query_scalar("SELECT status FROM incidents WHERE id = $1::uuid")
    .bind(foreign)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(state, "open");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn client_metadata_documents_at_private_addresses_are_refused(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.allow_private_egress = false);
  for client_id in [
    "https://127.0.0.1/client.json",
    "https://169.254.169.254/latest/meta-data",
    "https://localhost/client.json",
  ] {
    let refused = authorize(&app, client_id, &[]).await.location();
    assert_eq!(refused.path(), "/authorize", "{client_id}: {refused}");
    let message = query(&refused, "error").unwrap();
    assert!(
      message.contains("private address") || message.contains("could not be fetched"),
      "{client_id}: {message}"
    );
  }
  let insecure = authorize(&app, "http://app.example.com/client.json", &[])
    .await
    .location();
  assert!(query(&insecure, "error").unwrap().contains("https"));
  // The CLI is the one client the migrations seed; none of these may join it.
  let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM oauth_clients WHERE kind <> 'first_party'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(stored, 0);
  let parked: i64 = sqlx::query_scalar("SELECT count(*) FROM oauth_requests")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(parked, 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn consent_meets_the_organization_policies(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  sqlx::query("UPDATE organizations SET require_mfa = true WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let client_id = register(&app).await;
  let request = request_id(&app, &client_id).await;
  let refused = approve(&app, &owner, &request, &org, &["checks:read"]).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN);
  assert_eq!(refused.body["error"]["code"], "mfa_required");
  // An agent granted before the policy meets it too: it sees nothing.
  assert_eq!(tools(&app, &agent.access).await, Vec::<String>::new());
  // Having TOTP on is not presenting it: consent needs a session in which a
  // code was given, and the grant keeps that for its tokens.
  let set = |sql: &'static str| {
    let app = &app;
    async move {
      sqlx::query(sql).execute(&app.state.db).await.unwrap();
    }
  };
  set("UPDATE users SET totp_enabled_at = now() WHERE email = 'salama@example.com'").await;
  let enrolled = approve(&app, &owner, &request, &org, &["checks:read"]).await;
  assert_eq!(enrolled.body["error"]["code"], "mfa_required", "{}", enrolled.body);
  set("UPDATE sessions SET second_factor = true").await;
  let presented = connect(&app, &owner, &org, &["checks:read"]).await;
  assert!(
    !tools(&app, &presented.access).await.is_empty(),
    "a grant consented with a factor meets the policy"
  );
  assert_eq!(tools(&app, &agent.access).await, Vec::<String>::new());
  set("UPDATE users SET totp_enabled_at = NULL WHERE email = 'salama@example.com'").await;

  // Denied: back to the client with access_denied, and the request is spent.
  sqlx::query("UPDATE organizations SET require_mfa = false WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let denied = send(
    &app,
    Method::POST,
    &format!("/api/v1/oauth/requests/{request}/deny"),
    &[("cookie", &owner), ("origin", ORIGIN)],
    None,
  )
  .await;
  assert_eq!(denied.status, StatusCode::OK, "{}", denied.body);
  let back = url::Url::parse(denied.body["redirectTo"].as_str().unwrap()).unwrap();
  assert_eq!(query(&back, "error").as_deref(), Some("access_denied"));
  assert_eq!(query(&back, "state").as_deref(), Some("opaque-state"));
  let spent = approve(&app, &owner, &request, &org, &["checks:read"]).await;
  assert_eq!(spent.status, StatusCode::GONE);
  // A cross-site page cannot approve with the person's cookie.
  let request = request_id(&app, &client_id).await;
  let forged = send(
    &app,
    Method::POST,
    &format!("/api/v1/oauth/requests/{request}/approve"),
    &[("cookie", &owner), ("origin", "https://evil.example.com")],
    Some((
      "application/json",
      json!({ "orgs": [org], "scopes": ["checks:read"] }).to_string(),
    )),
  )
  .await;
  assert_eq!(forged.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn members_manage_their_own_agents_and_admins_everyone(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (member, _) = join(&app, &org, "member@example.com", "member").await;
  connect(&app, &owner, &org, &["checks:read"]).await;
  connect(&app, &member, &org, &["checks:read"]).await;

  // A member's own agents are on their account; the organization's list
  // of everyone's is the admins'.
  let mine = app.get("/api/v1/me/agents", &member).await;
  assert_eq!(mine.body["items"].as_array().unwrap().len(), 1, "{}", mine.body);
  assert_eq!(mine.body["items"][0]["user"]["email"], "member@example.com");
  let listed = app.get(&format!("/api/v1/orgs/{org}/agents"), &member).await;
  assert_eq!(listed.status, StatusCode::FORBIDDEN, "{}", listed.body);
  let everyone = app.get(&format!("/api/v1/orgs/{org}/agents"), &owner).await;
  assert_eq!(everyone.body["items"].as_array().unwrap().len(), 2);
  let owners = everyone.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|agent| agent["user"]["email"] == "salama@example.com")
    .unwrap()["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let members = mine.body["items"][0]["id"].as_str().unwrap().to_owned();
  let refused = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/agents/{owners}"),
      Some(&member),
      None,
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN);
  let revoked = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/agents/{members}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  let entries = audit_actions(&app, &owner, &org).await;
  let entry = entries.iter().find(|entry| entry["action"] == "agent.revoked").unwrap();
  assert_eq!(entry["actorEmail"], "salama@example.com");
  assert_eq!(entry["target"], members);
  let left = app.get("/api/v1/me/agents", &member).await;
  assert_eq!(
    left.body["items"],
    json!([]),
    "the admin's disconnect is the member's too"
  );
}

async fn set_policy(app: &TestApp, cookie: &str, org: &str, policy: Value) -> Reply {
  send(
    app,
    Method::PUT,
    &format!("/api/v1/orgs/{org}/agent-policy"),
    &[("cookie", cookie), ("origin", ORIGIN)],
    Some(("application/json", policy.to_string())),
  )
  .await
}

async fn consent_for(app: &TestApp, cookie: &str, request: &str, org: &str) -> Value {
  let consent = send(
    app,
    Method::GET,
    &format!("/api/v1/oauth/requests/{request}"),
    &[("cookie", cookie)],
    None,
  )
  .await;
  assert_eq!(consent.status, StatusCode::OK, "{}", consent.body);
  consent.body["organizations"]
    .as_array()
    .unwrap()
    .iter()
    .find(|o| o["slug"] == org)
    .unwrap()
    .clone()
}

/// An admin's agent policy holds at consent and at every use of a token,
/// the way the person's role does, and turning it back reopens the grants.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_agent_policy_holds_at_consent_and_at_every_use(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (member, _) = join(&app, &org, "member@example.com", "member").await;
  let agent = connect(&app, &owner, &org, &["checks:read", "incidents:write"]).await;
  assert!(
    tools(&app, &agent.access)
      .await
      .contains(&"acknowledge_incident".to_owned())
  );

  let refused = set_policy(
    &app,
    &member,
    &org,
    json!({ "allowed": false, "scopes": null, "clients": null }),
  )
  .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let read = app.get(&format!("/api/v1/orgs/{org}/agent-policy"), &member).await;
  assert_eq!(read.status, StatusCode::FORBIDDEN);

  // A cap narrows the grant at once, and consent offers no more than it.
  let capped = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": true, "scopes": ["checks:read", "incidents:read"], "clients": null }),
  )
  .await;
  assert_eq!(capped.status, StatusCode::OK, "{}", capped.body);
  assert_eq!(
    capped.body["policy"]["scopes"],
    json!(["checks:read", "incidents:read"])
  );
  let names = tools(&app, &agent.access).await;
  assert!(names.contains(&"list_incidents".to_owned()), "{names:?}");
  assert!(!names.contains(&"acknowledge_incident".to_owned()), "{names:?}");
  let client_id = register(&app).await;
  let request = request_id(&app, &client_id).await;
  let offered = consent_for(&app, &owner, &request, &org).await;
  assert_eq!(offered["allowed"], json!(["checks:read", "incidents:read"]));
  assert!(offered["blocked"].is_null());
  let beyond = approve(&app, &owner, &request, &org, &["incidents:write"]).await;
  assert_eq!(beyond.status, StatusCode::FORBIDDEN, "{}", beyond.body);
  assert!(
    beyond.body["error"]["message"].as_str().unwrap().contains("at most"),
    "{}",
    beyond.body
  );

  // Off: every grant stops, consent says why, and refreshing is refused.
  let off = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": false, "scopes": null, "clients": null }),
  )
  .await;
  assert_eq!(off.status, StatusCode::OK, "{}", off.body);
  let stopped = mcp(
    &app,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(stopped.status, StatusCode::FORBIDDEN);
  assert_eq!(stopped.body["error"]["message"], "Acme has turned off connected agents");
  let blocked = consent_for(&app, &owner, &request, &org).await;
  assert_eq!(blocked["blocked"], "Acme has turned off connected agents");
  let denied = approve(&app, &owner, &request, &org, &["checks:read"]).await;
  assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
  let refreshed = refresh(&app, &agent.client_id, &agent.refresh, None).await;
  assert_eq!(refreshed.body["error"], "invalid_grant", "{}", refreshed.body);
  let mine = app.get("/api/v1/me/agents", &owner).await;
  assert_eq!(
    mine.body["items"][0]["organizations"][0]["blocked"],
    "Acme has turned off connected agents"
  );

  // A list of clients: one off it stops, one on it works.
  let listed = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": true, "scopes": null, "clients": { "hosts": ["Claude.AI"], "ids": ["fcoc_someone"] } }),
  )
  .await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(listed.body["policy"]["clients"]["hosts"], json!(["claude.ai"]));
  assert!(
    listed.body["clients"]
      .as_array()
      .unwrap()
      .iter()
      .any(|known| known["kind"] == "client"
        && known["value"] == agent.client_id.as_str()
        && known["name"] == "Test agent"),
    "a client that connected is offered: {}",
    listed.body
  );
  let outside = mcp(
    &app,
    &agent.access,
    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
  )
  .await;
  assert_eq!(outside.status, StatusCode::FORBIDDEN);
  assert_eq!(
    outside.body["error"]["message"],
    "Acme does not allow Test agent to connect"
  );
  let allowed = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": true, "scopes": null, "clients": { "hosts": [], "ids": [agent.client_id] } }),
  )
  .await;
  assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
  assert!(
    tools(&app, &agent.access)
      .await
      .contains(&"acknowledge_incident".to_owned())
  );
  let empty = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": true, "scopes": [], "clients": null }),
  )
  .await;
  assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(empty.body["error"]["field"], "scopes");
  let nobody = set_policy(
    &app,
    &owner,
    &org,
    json!({ "allowed": true, "scopes": null, "clients": { "hosts": [], "ids": [] } }),
  )
  .await;
  assert_eq!(nobody.body["error"]["field"], "clients", "{}", nobody.body);

  let entries = audit_actions(&app, &owner, &org).await;
  let changes = entries
    .iter()
    .filter(|entry| entry["action"] == "agent.policy_updated")
    .count();
  assert_eq!(changes, 4, "each change is audited once");
}

/// A person's agents, in every organization they belong to, from their
/// account; they disconnect their own and nobody else's there.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn people_see_their_own_agents_in_every_organization(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (member, _) = join(&app, &org, "member@example.com", "member").await;
  let member_org: String = sqlx::query_scalar(
    "SELECT o.slug FROM organizations o JOIN memberships m ON m.org_id = o.id JOIN users u ON u.id = m.user_id
     WHERE u.email = 'member@example.com' AND o.slug <> $1",
  )
  .bind(&org)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  connect(&app, &member, &org, &["checks:read"]).await;
  connect(&app, &member, &member_org, &["incidents:read"]).await;
  connect(&app, &owner, &org, &["checks:read"]).await;

  let mine = app.get("/api/v1/me/agents", &member).await;
  assert_eq!(mine.status, StatusCode::OK, "{}", mine.body);
  let mine = mine.body["items"].as_array().unwrap().clone();
  assert_eq!(mine.len(), 2, "{mine:?}");
  let mut orgs: Vec<&str> = mine
    .iter()
    .map(|a| a["organizations"][0]["slug"].as_str().unwrap())
    .collect();
  orgs.sort_unstable();
  let mut expected = vec![org.as_str(), member_org.as_str()];
  expected.sort_unstable();
  assert_eq!(orgs, expected);
  assert!(
    mine
      .iter()
      .all(|agent| agent["mine"] == true && agent["organizations"][0]["blocked"].is_null())
  );
  assert!(mine.iter().any(|agent| agent["organizations"][0]["name"] == "Acme"));

  let owners = app.get("/api/v1/me/agents", &owner).await.body["items"][0]["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let theirs = app
    .request(
      Method::DELETE,
      &format!("/api/v1/me/agents/{owners}"),
      Some(&member),
      None,
    )
    .await;
  assert_eq!(theirs.status, StatusCode::NOT_FOUND);
  let one = mine[0]["id"].as_str().unwrap();
  let gone = app
    .request(Method::DELETE, &format!("/api/v1/me/agents/{one}"), Some(&member), None)
    .await;
  assert_eq!(gone.status, StatusCode::NO_CONTENT);
  assert_eq!(
    app.get("/api/v1/me/agents", &member).await.body["items"]
      .as_array()
      .unwrap()
      .len(),
    1
  );
  let again = app
    .request(Method::DELETE, &format!("/api/v1/me/agents/{one}"), Some(&member), None)
    .await;
  assert_eq!(again.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn confidential_clients_prove_themselves(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let registered = send(
    &app,
    Method::POST,
    "/api/v1/oauth/register",
    &[],
    Some((
      "application/json",
      json!({ "client_name": "Hosted agent", "redirect_uris": [REDIRECT] }).to_string(),
    )),
  )
  .await;
  assert_eq!(registered.status, StatusCode::CREATED);
  assert_eq!(registered.body["token_endpoint_auth_method"], "client_secret_basic");
  let client_id = registered.body["client_id"].as_str().unwrap().to_owned();
  let secret = registered.body["client_secret"].as_str().unwrap().to_owned();
  let code = code_for(&app, &owner, &org, &client_id, &["checks:read"]).await;
  let anonymous = redeem(&app, &client_id, &code, VERIFIER).await;
  assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
  assert_eq!(anonymous.body["error"], "invalid_client");
  let basic = base64::engine::general_purpose::STANDARD.encode(format!("{client_id}:{secret}"));
  let body = url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs([
      ("grant_type", "authorization_code"),
      ("code", code.as_str()),
      ("code_verifier", VERIFIER),
    ])
    .finish();
  let proven = send(
    &app,
    Method::POST,
    "/api/v1/oauth/token",
    &[("authorization", &format!("Basic {basic}"))],
    Some(("application/x-www-form-urlencoded", body)),
  )
  .await;
  assert_eq!(proven.status, StatusCode::OK, "{}", proven.body);
  // It asked for no refresh_token grant, so it gets none.
  assert!(proven.body.get("refresh_token").is_none(), "{}", proven.body);
}

/// rmcp's OAuth client discovers the server from `/mcp`'s challenge,
/// registers, sends the person to consent, redeems the code with PKCE and
/// the resource, and then calls a tool with the token.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn rmcp_client_connects_through_oauth(pool: PgPool) {
  use rmcp::ServiceExt as _;
  use rmcp::model::CallToolRequestParams;
  use rmcp::transport::StreamableHttpClientTransport;
  use rmcp::transport::auth::{
    AuthClient, AuthorizationManager, AuthorizationMetadataSource, AuthorizationRequest, AuthorizationSession,
  };
  use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  let app = TestApp::with(pool, |config| config.public_url = base.parse().unwrap());
  let router = app.router.clone();
  tokio::spawn(async move {
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
      .await
      .unwrap();
  });
  let (owner, org) = app.signup("salama@example.com", "Acme").await;

  let mut manager = AuthorizationManager::new(format!("{base}/mcp").as_str()).await.unwrap();
  let resolution = manager.resolve_metadata().await.unwrap();
  assert_eq!(
    resolution.source,
    AuthorizationMetadataSource::ProtectedResourceMetadata
  );
  manager.set_metadata(resolution.metadata);
  let session = AuthorizationSession::new(
    manager,
    AuthorizationRequest::new(REDIRECT)
      .with_client_name("rmcp agent")
      .with_scopes(["checks:read", "incidents:read"]),
  )
  .await
  .map_err(|(_, error)| error)
  .unwrap();

  // The person's browser: the authorization URL, the consent screen's
  // approval, and the redirect back carrying the code.
  let browser = reqwest::Client::builder()
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .unwrap();
  let parked = browser.get(session.get_authorization_url()).send().await.unwrap();
  assert_eq!(parked.status(), reqwest::StatusCode::SEE_OTHER);
  let landing = url::Url::parse(parked.headers()["location"].to_str().unwrap()).unwrap();
  let request = query(&landing, "request").unwrap();
  let approved = send(
    &app,
    Method::POST,
    &format!("/api/v1/oauth/requests/{request}/approve"),
    &[("cookie", &owner), ("origin", &base)],
    Some((
      "application/json",
      json!({ "orgs": [org], "scopes": ["checks:read", "incidents:read"] }).to_string(),
    )),
  )
  .await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  session
    .handle_callback_url(approved.body["redirectTo"].as_str().unwrap())
    .await
    .unwrap();

  let transport = StreamableHttpClientTransport::with_client(
    AuthClient::new(reqwest::Client::new(), session.auth_manager),
    StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp")),
  );
  let client = ().serve(transport).await.unwrap();
  let tools: Vec<String> = client
    .list_all_tools()
    .await
    .unwrap()
    .into_iter()
    .map(|tool| tool.name.into_owned())
    .collect();
  assert!(tools.contains(&"list_projects".to_owned()), "{tools:?}");
  assert!(!tools.contains(&"create_check".to_owned()), "{tools:?}");
  let projects = client
    .call_tool(CallToolRequestParams::new("list_projects"))
    .await
    .unwrap();
  assert_ne!(projects.is_error, Some(true), "{projects:?}");
  let items = &projects.structured_content.unwrap()["items"];
  assert_eq!(items.as_array().unwrap().len(), 1);
  client.cancel().await.unwrap();
}

/// One grant acts in every organization its person picked, each holding no
/// more than the person's role there allows. A tool names the organization
/// when there is more than one, and an admin taking the agent off their
/// organization leaves the others.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_acts_in_each_organization_its_person_picked(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, acme) = app.signup("salama@example.com", "Acme").await;
  let (viewer, _) = join(&app, &acme, "viewer@example.com", "viewer").await;
  let own: String = sqlx::query_scalar(
    "SELECT o.slug FROM organizations o JOIN memberships m ON m.org_id = o.id JOIN users u ON u.id = m.user_id
     WHERE u.email = 'viewer@example.com' AND o.slug <> $1",
  )
  .bind(&acme)
  .fetch_one(&app.state.db)
  .await
  .unwrap();

  let client_id = register(&app).await;
  let request = request_id(&app, &client_id).await;
  let consent = app.get(&format!("/api/v1/oauth/requests/{request}"), &viewer).await;
  let offered: Vec<&str> = consent.body["organizations"]
    .as_array()
    .unwrap()
    .iter()
    .map(|org| org["slug"].as_str().unwrap())
    .collect();
  assert_eq!(offered.len(), 2, "{}", consent.body);
  assert!(consent.body["endpoint"].is_null());
  let none = approve_in(&app, &viewer, &request, &[], &["checks:read"]).await;
  assert_eq!(none.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", none.body);
  let approved = approve_in(
    &app,
    &viewer,
    &request,
    &[&acme, &own],
    &["checks:read", "checks:write"],
  )
  .await;
  assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
  let back = url::Url::parse(approved.body["redirectTo"].as_str().unwrap()).unwrap();
  let tokens = redeem(&app, &client_id, &query(&back, "code").unwrap(), VERIFIER).await;
  let token = tokens.body["access_token"].as_str().unwrap().to_owned();

  let (failed, orgs) = answered(&call(&app, &token, "list_organizations", json!({})).await);
  assert!(!failed, "{orgs}");
  let held = |slug: &str| {
    orgs["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|org| org["slug"] == slug)
      .unwrap_or_else(|| panic!("{slug} missing from {orgs}"))["scopes"]
      .clone()
  };
  assert_eq!(
    held(&acme),
    json!(["checks:read"]),
    "a viewer's agent holds a viewer's scopes"
  );
  assert!(held(&own).as_array().unwrap().contains(&json!("checks:write")));

  let tools = listed_at(&app, "/mcp", &token).await;
  let list_checks = tools.iter().find(|tool| tool["name"] == "list_checks").unwrap();
  assert!(
    list_checks["inputSchema"]["properties"]["org"].is_object(),
    "{list_checks}"
  );

  let (failed, text) = answered(&call(&app, &token, "list_checks", json!({ "project": common::PROJECT })).await);
  assert!(
    failed && text.as_str().unwrap().contains("several organizations"),
    "{text}"
  );
  for org in [&acme, &own] {
    let (failed, listed) = answered(
      &call(
        &app,
        &token,
        "list_checks",
        json!({ "org": org, "project": common::PROJECT }),
      )
      .await,
    );
    assert!(!failed, "{org}: {listed}");
  }
  let (failed, text) = answered(
    &call(
      &app,
      &token,
      "list_checks",
      json!({ "org": "initech", "project": "web" }),
    )
    .await,
  );
  assert!(
    failed && text.as_str().unwrap().contains("do not reach initech"),
    "{text}"
  );
  let (_, projects) = answered(&call(&app, &token, "list_projects", json!({})).await);
  let mut in_orgs: Vec<&str> = projects["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["org"].as_str().unwrap())
    .collect();
  in_orgs.sort_unstable();
  let mut expected = vec![acme.as_str(), own.as_str()];
  expected.sort_unstable();
  assert_eq!(in_orgs, expected, "{projects}");

  // Acme's admin sees the agent in Acme alone, and takes it off Acme.
  let listed = app.get(&format!("/api/v1/orgs/{acme}/agents"), &owner).await;
  let agent = listed.body["items"].as_array().unwrap()[0].clone();
  assert_eq!(agent["organizations"].as_array().unwrap().len(), 1, "{agent}");
  assert_eq!(
    agent["scopes"],
    json!(["checks:read"]),
    "an admin sees what it holds here, not what was granted elsewhere"
  );
  let grant = agent["id"].as_str().unwrap();
  let removed = send(
    &app,
    Method::DELETE,
    &format!("/api/v1/orgs/{acme}/agents/{grant}"),
    &[("cookie", &owner), ("origin", ORIGIN)],
    None,
  )
  .await;
  assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
  let (failed, text) = answered(&call(&app, &token, "list_checks", json!({ "org": acme, "project": "web" })).await);
  assert!(failed, "{text}");
  let (failed, listed) = answered(&call(&app, &token, "list_checks", json!({ "project": common::PROJECT })).await);
  assert!(!failed, "the one organization left needs no naming: {listed}");
  let mine = app.get("/api/v1/me/agents", &viewer).await;
  assert_eq!(
    mine.body["items"][0]["organizations"].as_array().unwrap().len(),
    1,
    "{}",
    mine.body
  );
}

/// `/mcp/{org}` and `/mcp/{org}/{project}` are resources of their own:
/// consent picks that organization alone, their tokens work there alone,
/// and their tools leave out the arguments they fix.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_endpoint_narrows_to_one_organization_or_project(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, acme) = app.signup("salama@example.com", "Acme").await;
  let other = app
    .post(
      &format!("/api/v1/orgs/{acme}/projects"),
      &owner,
      json!({ "name": "Api", "defaultAccess": "member" }),
    )
    .await;
  assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
  let (_, globex) = app.signup("other@example.com", "Globex").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'member' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'salama@example.com'",
  )
  .bind(&globex)
  .execute(&app.state.db)
  .await
  .unwrap();

  let at_org = format!("/mcp/{acme}");
  let challenged = send(
    &app,
    Method::POST,
    &at_org,
    &[],
    Some(("application/json", "{}".to_owned())),
  )
  .await;
  assert_eq!(challenged.status, StatusCode::UNAUTHORIZED);
  let metadata = format!("/.well-known/oauth-protected-resource/mcp/{acme}");
  assert!(
    challenged.header(header::WWW_AUTHENTICATE).contains(&metadata),
    "{}",
    challenged.header(header::WWW_AUTHENTICATE)
  );
  let described = send(&app, Method::GET, &metadata, &[], None).await;
  assert_eq!(described.body["resource"], format!("http://localhost:3000/mcp/{acme}"));
  let shapeless = send(&app, Method::POST, "/mcp/Acme/x/y", &[], None).await;
  assert_eq!(shapeless.status, StatusCode::NOT_FOUND);

  let resource = format!("http://localhost:3000/mcp/{acme}");
  let client_id = register(&app).await;
  let landing = authorize(&app, &client_id, &[("resource", Some(&resource))])
    .await
    .location();
  let request = query(&landing, "request").unwrap();
  let consent = app.get(&format!("/api/v1/oauth/requests/{request}"), &owner).await;
  assert_eq!(consent.body["endpoint"]["org"], acme.as_str(), "{}", consent.body);
  assert_eq!(
    consent.body["organizations"].as_array().unwrap().len(),
    1,
    "{}",
    consent.body
  );
  let both = approve_in(&app, &owner, &request, &[&acme, &globex], &["checks:read"]).await;
  assert_eq!(both.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", both.body);

  let token = connect_to(&app, &owner, &resource, &[&acme], &["checks:read"]).await;
  assert_eq!(
    mcp(
      &app,
      &token,
      json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })
    )
    .await
    .status,
    StatusCode::UNAUTHORIZED,
    "a token for one organization's endpoint is refused at /mcp"
  );
  let tools = listed_at(&app, &at_org, &token).await;
  let list_checks = tools.iter().find(|tool| tool["name"] == "list_checks").unwrap();
  assert!(
    list_checks["inputSchema"]["properties"].get("org").is_none(),
    "{list_checks}"
  );
  let (failed, listed) = answered(&call_at(&app, &at_org, &token, "list_checks", json!({ "project": "web" })).await);
  assert!(!failed, "{listed}");
  let (failed, text) = answered(
    &call_at(
      &app,
      &at_org,
      &token,
      "list_checks",
      json!({ "org": globex, "project": "web" }),
    )
    .await,
  );
  assert!(failed && text.as_str().unwrap().contains("alone"), "{text}");

  let at_project = format!("/mcp/{acme}/{}", common::PROJECT);
  let token = connect_to(
    &app,
    &owner,
    &format!("http://localhost:3000{at_project}"),
    &[&acme],
    &["checks:read"],
  )
  .await;
  let tools = listed_at(&app, &at_project, &token).await;
  let list_checks = tools.iter().find(|tool| tool["name"] == "list_checks").unwrap();
  assert!(
    list_checks["inputSchema"]["properties"].get("project").is_none(),
    "{list_checks}"
  );
  assert!(
    !list_checks["inputSchema"]["required"]
      .as_array()
      .is_some_and(|required| required.contains(&json!("project"))),
    "{list_checks}"
  );
  let (failed, listed) = answered(&call_at(&app, &at_project, &token, "list_checks", json!({})).await);
  assert!(!failed, "{listed}");
  let (_, projects) = answered(&call_at(&app, &at_project, &token, "list_projects", json!({})).await);
  let slugs: Vec<&str> = projects["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, vec![common::PROJECT], "the grant reaches its project alone");
  let (failed, text) = answered(&call_at(&app, &at_project, &token, "get_project", json!({ "project": "api" })).await);
  assert!(failed && text.as_str().unwrap().contains("alone"), "{text}");

  // A key reaching every project is held to the path's project there too,
  // and to its organization.
  let key = app
    .post(
      &format!("/api/v1/orgs/{acme}/api-keys"),
      &owner,
      json!({ "name": "everything", "role": "admin" }),
    )
    .await;
  let key = key.body["token"].as_str().unwrap().to_owned();
  let (_, projects) = answered(&call_at(&app, &at_project, &key, "list_projects", json!({})).await);
  let slugs: Vec<&str> = projects["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|project| project["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, vec![common::PROJECT], "{projects}");
  let (failed, _) = answered(&call_at(&app, &at_org, &key, "list_checks", json!({ "project": "api" })).await);
  assert!(!failed, "the organization's endpoint reaches its other projects");
  let at_globex = format!("/mcp/{globex}");
  let (failed, text) = answered(&call_at(&app, &at_globex, &key, "list_projects", json!({})).await);
  assert!(failed || text["items"].as_array().is_some_and(Vec::is_empty), "{text}");
}

/// While a rolling deploy runs the release before beside this one, each
/// reads the grants the other writes, and a grant left in no organization,
/// however it lost the last, is revoked with its tokens.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn grants_outlive_a_rolling_deploy_and_die_with_their_last_organization(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, acme) = app.signup("salama@example.com", "Acme").await;

  let written = connect(&app, &owner, &acme, &["checks:read"]).await;
  let column: Option<String> = sqlx::query_scalar(
    "SELECT o.slug FROM oauth_grants g JOIN oauth_tokens t ON t.grant_id = g.id
     LEFT JOIN organizations o ON o.id = g.org_id WHERE t.kind = 'refresh' AND t.token_hash = $1",
  )
  .bind(ferricheck_server::crypto::hash_token(&written.refresh))
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(
    column.as_deref(),
    Some(acme.as_str()),
    "the release before reads org_id"
  );

  let (member, _) = join(&app, &acme, "member@example.com", "member").await;
  let before: Uuid = sqlx::query_scalar(
    "INSERT INTO oauth_grants (org_id, user_id, client_id, client_name, redirect_uri, scopes, resource)
     SELECT o.id, u.id, 'ferricheck-cli', 'ferricheck', 'http://127.0.0.1/callback', '{checks:read}',
            'http://localhost:3000/api'
     FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'member@example.com' RETURNING id",
  )
  .bind(&acme)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let mine = app.get("/api/v1/me/agents", &member).await;
  let listed = mine.body["items"].as_array().unwrap();
  assert_eq!(listed.len(), 1, "{}", mine.body);
  assert_eq!(listed[0]["id"], before.to_string());
  assert_eq!(listed[0]["organizations"][0]["slug"], acme.as_str(), "{}", mine.body);

  sqlx::query(
    "DELETE FROM memberships m USING users u WHERE m.user_id = u.id AND u.email = 'member@example.com'
       AND m.org_id = (SELECT id FROM organizations WHERE slug = $1)",
  )
  .bind(&acme)
  .execute(&app.state.db)
  .await
  .unwrap();
  let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM oauth_grants WHERE id = $1")
    .bind(before)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert!(
    revoked,
    "a grant whose last organization went with a membership is revoked"
  );
}

/// Leaving one organization takes it off the person's agents and leaves
/// the rest of what they granted.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn leaving_an_organization_takes_it_off_the_grant(pool: PgPool) {
  let app = TestApp::new(pool);
  let (_, acme) = app.signup("salama@example.com", "Acme").await;
  let (member, _) = join(&app, &acme, "member@example.com", "member").await;
  let own: String = sqlx::query_scalar(
    "SELECT o.slug FROM organizations o JOIN memberships m ON m.org_id = o.id JOIN users u ON u.id = m.user_id
     WHERE u.email = 'member@example.com' AND o.slug <> $1",
  )
  .bind(&acme)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let token = connect_to(&app, &member, RESOURCE, &[&acme, &own], &["checks:read"]).await;
  let left = send(
    &app,
    Method::POST,
    &format!("/api/v1/orgs/{acme}/leave"),
    &[("cookie", &member), ("origin", ORIGIN)],
    None,
  )
  .await;
  assert!(left.status.is_success(), "{}", left.body);
  let (failed, orgs) = answered(&call(&app, &token, "list_organizations", json!({})).await);
  assert!(!failed, "{orgs}");
  let slugs: Vec<&str> = orgs["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|org| org["slug"].as_str().unwrap())
    .collect();
  assert_eq!(slugs, vec![own.as_str()]);
}

/// An agent sets up a project end to end: the project, an environment and
/// the secret its checks read, the secret's value never in an answer. A
/// viewer's agent may not create a project at all.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_creates_a_project_its_environments_and_secrets(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, acme) = app.signup("salama@example.com", "Acme").await;
  let token = connect_to(
    &app,
    &owner,
    RESOURCE,
    &[&acme],
    &["projects:write", "checks:write", "secrets:write"],
  )
  .await;
  assert!(tools(&app, &token).await.contains(&"create_project".to_owned()));

  let (failed, project) = answered(
    &call(
      &app,
      &token,
      "create_project",
      json!({ "name": "Storefront", "slug": "storefront", "description": "the shop" }),
    )
    .await,
  );
  assert!(!failed, "{project}");
  assert_eq!(project["slug"], "storefront");
  assert_eq!(project["role"], "admin", "its person administers it");

  let (failed, environment) = answered(
    &call(
      &app,
      &token,
      "create_environment",
      json!({ "project": "storefront", "name": "production" }),
    )
    .await,
  );
  assert!(!failed, "{environment}");
  let environment_id = environment["id"].as_str().unwrap().to_owned();
  let (failed, renamed) = answered(
    &call(
      &app,
      &token,
      "rename_environment",
      json!({ "project": "storefront", "id": environment_id, "name": "prod" }),
    )
    .await,
  );
  assert!(!failed && renamed["name"] == "prod", "{renamed}");

  let value = "correct-horse-battery-staple-9";
  let reply = call(
    &app,
    &token,
    "set_variable",
    json!({ "project": "storefront", "name": "SHOP_TOKEN", "value": value, "secret": true }),
  )
  .await;
  let (failed, secret) = answered(&reply);
  assert!(!failed, "{secret}");
  assert_eq!(secret["kind"], "secret");
  assert!(!reply.body.to_string().contains(value), "the answer holds the secret");
  let listed = call(&app, &token, "list_variables", json!({ "project": "storefront" })).await;
  assert!(!listed.body.to_string().contains(value), "the list holds the secret");
  let (failed, rotated) = answered(
    &call(
      &app,
      &token,
      "set_variable",
      json!({ "project": "storefront", "name": "SHOP_TOKEN", "value": "another-value-entirely", "secret": true }),
    )
    .await,
  );
  assert!(!failed && rotated["version"] == 2, "{rotated}");
  let (failed, text) = answered(
    &call(
      &app,
      &token,
      "set_variable",
      json!({ "project": "storefront", "name": "NOTHING" }),
    )
    .await,
  );
  assert!(failed && text.as_str().unwrap().contains("give a value"), "{text}");

  let (failed, runs) = answered(
    &call(
      &app,
      &token,
      "list_runs",
      json!({ "project": "storefront", "status": "failures", "limit": 10 }),
    )
    .await,
  );
  assert!(
    !failed && runs["items"] == json!([]) && runs["nextCursor"].is_null(),
    "{runs}"
  );
  let (failed, text) = answered(
    &call(
      &app,
      &token,
      "list_runs",
      json!({ "project": "storefront", "check_id": Uuid::now_v7().to_string() }),
    )
    .await,
  );
  assert!(failed && text.as_str().unwrap().contains("not found"), "{text}");

  let (failed, deleted) = answered(
    &call(
      &app,
      &token,
      "delete_environment",
      json!({ "project": "storefront", "id": environment_id }),
    )
    .await,
  );
  assert!(!failed, "{deleted}");

  let (viewer, _) = join(&app, &acme, "viewer@example.com", "viewer").await;
  let token = connect_to(&app, &viewer, RESOURCE, &[&acme], &["checks:read"]).await;
  assert!(!tools(&app, &token).await.contains(&"create_project".to_owned()));
  let (failed, _) = answered(&call(&app, &token, "create_project", json!({ "org": acme, "name": "Nope" })).await);
  assert!(failed, "a viewer's agent creates no project");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_outside_the_organization_s_allowlist_is_refused(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.trust_proxy = true);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  sqlx::query("INSERT INTO org_networks (org_id, cidr) SELECT id, '203.0.113.0/24' FROM organizations WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  let call_from = |address: &'static str| {
    let app = &app;
    let token = agent.access.clone();
    let org = org.clone();
    async move {
      let headers = [
        ("host", "ferricheck.example.com".to_owned()),
        ("authorization", format!("Bearer {token}")),
        ("accept", "application/json, text/event-stream".to_owned()),
        ("mcp-protocol-version", "2025-06-18".to_owned()),
        ("x-forwarded-for", address.to_owned()),
      ];
      let headers: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
      let message = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                            "params": { "name": "list_projects", "arguments": { "org": org } } });
      let reply = send(
        app,
        Method::POST,
        "/mcp",
        &headers,
        Some(("application/json", message.to_string())),
      )
      .await;
      answered(&reply)
    }
  };
  let (failed, content) = call_from("203.0.113.9").await;
  assert!(!failed, "{content}");
  let (failed, content) = call_from("198.51.100.7").await;
  assert!(failed, "{content}");
  assert!(
    content.as_str().unwrap_or_default().contains("allowed networks"),
    "{content}"
  );
  let refused: i64 =
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'network.refused' AND auth_method = 'mcp'")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(refused, 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mcp_judges_a_call_by_the_address_the_proxy_appended(pool: PgPool) {
  let app = TestApp::with(pool, |config| config.trust_proxy = true);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let agent = connect(&app, &owner, &org, &["checks:read"]).await;
  sqlx::query("INSERT INTO org_networks (org_id, cidr) SELECT id, '203.0.113.0/24' FROM organizations WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  // The client names an address inside the list on a line of its own; the
  // proxy appends the address it saw on another.
  let token = format!("Bearer {}", agent.access);
  let headers = [
    ("host", "ferricheck.example.com"),
    ("authorization", token.as_str()),
    ("accept", "application/json, text/event-stream"),
    ("mcp-protocol-version", "2025-06-18"),
    ("x-forwarded-for", "203.0.113.9"),
    ("x-forwarded-for", "198.51.100.7"),
  ];
  let message = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": { "name": "list_projects", "arguments": { "org": org } } });
  let reply = send(
    &app,
    Method::POST,
    "/mcp",
    &headers,
    Some(("application/json", message.to_string())),
  )
  .await;
  let (failed, content) = answered(&reply);
  assert!(failed, "{content}");
  assert!(
    content.as_str().unwrap_or_default().contains("allowed networks"),
    "{content}"
  );
  let refused: Vec<String> =
    sqlx::query_scalar("SELECT host(ip) FROM audit_log WHERE action = 'network.refused' AND auth_method = 'mcp'")
      .fetch_all(&app.state.db)
      .await
      .unwrap();
  assert_eq!(refused, vec!["198.51.100.7".to_owned()]);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_owner_s_agent_is_disconnected_only_by_someone_who_could_give_their_role(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(&org)
    .execute(&app.state.db)
    .await
    .unwrap();
  connect(&app, &owner, &org, &["checks:read"]).await;
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/roles"),
      &owner,
      json!({ "name": "Agent keeper", "base": "viewer", "orgActions": ["agents.manage"] }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let (keeper, _) = app.signup("keeper@example.com", "Keeper own").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role, custom_role_id)
     SELECT o.id, u.id, 'viewer', $2::uuid FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'keeper@example.com'",
  )
  .bind(&org)
  .bind(made.body["id"].as_str().unwrap())
  .execute(&app.state.db)
  .await
  .unwrap();
  let agents = app.get(&format!("/api/v1/orgs/{org}/agents"), &owner).await;
  let id = agents.body["items"][0]["id"].as_str().unwrap().to_owned();
  let refused = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/agents/{id}"),
      Some(&keeper),
      None,
    )
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let own = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/agents/{id}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(own.status, StatusCode::NO_CONTENT, "{}", own.body);
}
