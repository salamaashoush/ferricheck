//! Audit, webhooks, incident integrations, rate limits and data controls,
//! against a real database and stand-in receivers on real sockets.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::TestApp;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

/// One request a stand-in received.
#[derive(Debug, Clone)]
struct Received {
  path: String,
  headers: HeaderMap,
  body: Bytes,
}

impl Received {
  fn json(&self) -> Value {
    serde_json::from_slice(&self.body).unwrap_or(Value::Null)
  }

  fn header(&self, name: &str) -> &str {
    self.headers.get(name).map_or("", |v| v.to_str().unwrap())
  }
}

type Log = Arc<Mutex<Vec<Received>>>;

/// A server that records every request and answers what `answer` says for
/// its path.
async fn stand_in(answer: fn(&str) -> (StatusCode, String)) -> (SocketAddr, Log) {
  let log: Log = Arc::default();
  let recorded = log.clone();
  let router = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
    let recorded = recorded.clone();
    async move {
      let path = uri
        .path_and_query()
        .map_or_else(|| uri.path().to_owned(), ToString::to_string);
      let (status, reply) = answer(&path);
      recorded.lock().unwrap().push(Received { path, headers, body });
      (status, [("content-type", "application/json")], reply)
    }
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, log)
}

/// Delivers until the outbox has nothing due, as the notifier would over
/// several ticks.
async fn drain(app: &TestApp) {
  for _ in 0..20 {
    if ferricheck_server::notify::deliver_due(&app.state).await.unwrap() == 0 {
      return;
    }
  }
  panic!("the outbox never emptied");
}

fn hmac(key: &[u8], message: &[u8]) -> Vec<u8> {
  let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
  mac.update(message);
  mac.finalize().into_bytes().to_vec()
}

/// What a Standard Webhooks receiver does with the `whsec_` secret.
fn verifies(secret: &str, request: &Received) -> bool {
  let key = STANDARD.decode(secret.trim_start_matches("whsec_")).unwrap();
  let signed = format!(
    "{}.{}.{}",
    request.header("webhook-id"),
    request.header("webhook-timestamp"),
    String::from_utf8_lossy(&request.body)
  );
  let expected = format!("v1,{}", STANDARD.encode(hmac(&key, signed.as_bytes())));
  request
    .header("webhook-signature")
    .split(' ')
    .any(|sig| sig == expected)
}

async fn key(app: &TestApp, cookie: &str, org: &str, role: &str) -> (String, String) {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      cookie,
      json!({ "name": format!("{role} key"), "role": role }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  (
    created.body["token"].as_str().unwrap().to_owned(),
    created.body["key"]["id"].as_str().unwrap().to_owned(),
  )
}

async fn http_check(app: &TestApp, auth: &str, org: &str, name: &str) -> String {
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      auth,
      json!({ "name": name, "kind": "heartbeat", "config": { "periodSeconds": 3600 },
              "intervalSeconds": 60 }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  created.body["id"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_audit_log_keeps_who_did_what_and_filters_and_exports(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let audit = |query: &str| format!("/api/v1/orgs/{org}/audit{query}");

  // Signing in, and failing to, lands in the person's organizations.
  let wrong = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "not the password" })),
    )
    .await;
  assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
  let signed_in = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(signed_in.status, StatusCode::OK);

  // A check edited through the API carries what changed.
  let check = http_check(&app, &cookie, &org, "Backups").await;
  let patched = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/projects/web/checks/{check}"),
      Some(&cookie),
      Some(json!({ "name": "Nightly backups", "tags": ["db"] })),
    )
    .await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);

  // A key acts, then is deleted outright: its entries still name it.
  let (token, key_id) = key(&app, &cookie, &org, "member").await;
  let paused = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks/{check}/mute"),
      &token,
      json!({ "until": "2099-01-01T00:00:00Z" }),
    )
    .await;
  assert_eq!(paused.status, StatusCode::NO_CONTENT, "{}", paused.body);
  sqlx::query("DELETE FROM api_keys WHERE id = $1::uuid")
    .bind(&key_id)
    .execute(&pool)
    .await
    .unwrap();

  let page = app.get(&audit(""), &cookie).await;
  assert_eq!(page.status, StatusCode::OK, "{}", page.body);
  let items = page.body["items"].as_array().unwrap();
  let entry = |action: &str| {
    items
      .iter()
      .find(|e| e["action"] == action)
      .unwrap_or_else(|| panic!("no {action} in {items:#?}"))
      .clone()
  };
  let failed = entry("auth.login_failed");
  assert_eq!(failed["authMethod"], "password");
  assert_eq!(failed["actorName"], "Salama");
  assert_eq!(entry("auth.login")["actorEmail"], "salama@example.com");
  let updated = entry("check.updated");
  assert_eq!(updated["authMethod"], "session");
  assert_eq!(
    updated["data"]["changes"]["name"],
    json!({ "before": "Backups", "after": "Nightly backups" })
  );
  assert_eq!(
    updated["data"]["changes"]["tags"],
    json!({ "before": [], "after": ["db"] })
  );
  let muted = entry("check.muted");
  assert_eq!(muted["authMethod"], "api_key");
  assert_eq!(muted["actorKey"], "member key");
  assert_eq!(muted["actorId"], key_id.as_str(), "the key's id outlives the key");
  assert_eq!(muted["actorKind"], "api_key");

  // Filters combine; a prefix takes every action under it.
  let by_key = app.get(&audit(&format!("?actor={key_id}")), &cookie).await;
  assert!(
    by_key.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .all(|e| e["actorId"] == key_id.as_str()),
    "{}",
    by_key.body
  );
  let checks = app
    .get(&audit(&format!("?action=check.*&target={check}")), &cookie)
    .await;
  let actions: Vec<&str> = checks.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|e| e["action"].as_str().unwrap())
    .collect();
  assert_eq!(actions, ["check.muted", "check.updated", "check.created"]);
  let future = app.get(&audit("?from=2099-01-01T00:00:00Z"), &cookie).await;
  assert_eq!(future.body["items"], json!([]));
  let backwards = app
    .get(&audit("?from=2026-02-01T00:00:00Z&to=2026-01-01T00:00:00Z"), &cookie)
    .await;
  assert_eq!(backwards.body["error"]["field"], "from");

  // Pages chain through nextCursor without repeating an entry.
  let first = app.get(&audit("?limit=2"), &cookie).await;
  let cursor = first.body["nextCursor"].as_str().unwrap();
  let second = app.get(&audit(&format!("?limit=2&before={cursor}")), &cookie).await;
  assert_ne!(first.body["items"][0]["id"], second.body["items"][0]["id"]);

  // The export is JSON Lines, oldest first, and is itself audited.
  let (status, headers, body) = app
    .send_raw(Method::GET, &audit("/export?action=check.*"), &cookie, None)
    .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers["content-type"], "application/x-ndjson");
  let lines: Vec<Value> = String::from_utf8(body.to_vec())
    .unwrap()
    .lines()
    .map(|line| serde_json::from_str(line).unwrap())
    .collect();
  let exported: Vec<&str> = lines.iter().map(|l| l["action"].as_str().unwrap()).collect();
  assert_eq!(exported, ["check.created", "check.updated", "check.muted"]);
  assert_eq!(lines[2]["actor"]["keyName"], "member key");
  let after = app.get(&audit("?action=audit.exported"), &cookie).await;
  assert_eq!(after.body["items"].as_array().unwrap().len(), 1);

  // Members cannot read it.
  let (viewer, _) = key(&app, &cookie, &org, "viewer").await;
  assert_eq!(app.get(&audit(""), &viewer).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn agents_are_audited_with_their_mcp_client(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let check = http_check(&app, &cookie, &org, "Backups").await;
  let (token, _) = key(&app, &cookie, &org, "member").await;
  let call = |message: Value| {
    let request = axum::http::Request::builder()
      .method(Method::POST)
      .uri("/mcp")
      .header("host", "ferricheck.example.com")
      .header("authorization", format!("Bearer {token}"))
      .header("content-type", "application/json")
      .header("accept", "application/json, text/event-stream")
      .header("mcp-protocol-version", "2025-06-18");
    tower::ServiceExt::oneshot(
      app.router.clone(),
      request.body(axum::body::Body::from(message.to_string())).unwrap(),
    )
  };
  // Stateless: with no session to remember the handshake, a client names
  // itself in each request's metadata.
  call(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
    "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "claude-code", "version": "2.1" } } }))
  .await
  .unwrap();
  let answer = call(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
    "params": { "name": "pause_check", "arguments": { "project": "web", "id": check },
                "_meta": { "io.modelcontextprotocol/clientInfo": { "name": "claude-code", "version": "2.1" } } } }))
  .await
  .unwrap();
  let text = http_body_util::BodyExt::collect(answer.into_body())
    .await
    .unwrap()
    .to_bytes();
  assert!(
    !String::from_utf8_lossy(&text).contains("\"error\""),
    "{}",
    String::from_utf8_lossy(&text)
  );

  let entries = app
    .get(
      &format!("/api/v1/orgs/{org}/audit?target={check}&action=check.updated"),
      &cookie,
    )
    .await;
  let entry = &entries.body["items"][0];
  assert_eq!(entry["authMethod"], "mcp", "{}", entries.body);
  assert_eq!(entry["mcpClient"], "claude-code");
  assert_eq!(entry["actorKey"], "member key");

  // A client that does not say who it is is recorded as unknown, never as
  // the server library's own name.
  let answer = call(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
    "params": { "name": "resume_check", "arguments": { "project": "web", "id": check } } }))
  .await
  .unwrap();
  let text = http_body_util::BodyExt::collect(answer.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&text);
  assert!(
    !text.contains("\"error\"") && !text.contains("\"isError\":true"),
    "{text}"
  );
  let entries = app
    .get(
      &format!("/api/v1/orgs/{org}/audit?target={check}&action=check.updated"),
      &cookie,
    )
    .await;
  let entry = entries.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|entry| entry["data"]["changes"]["enabled"]["after"] == true)
    .unwrap_or_else(|| panic!("no audit entry for the resume: {}", entries.body));
  assert_eq!(entry["authMethod"], "mcp");
  assert!(entry["mcpClient"].is_null(), "{entry}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn webhooks_are_standard_webhooks_with_rotation_events_and_a_delivery_log(pool: PgPool) {
  fn answer(path: &str) -> (StatusCode, String) {
    if path.starts_with("/gone") {
      (StatusCode::GONE, String::new())
    } else {
      (StatusCode::OK, r#"{"ok":true}"#.to_owned())
    }
  }
  let app = TestApp::new(pool);
  let (receiver, log) = stand_in(answer).await;
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Automation", "routeAll": false,
              "events": ["audit.recorded", "check.created", "check.updated", "check.deleted", "incident.opened"],
              "config": { "kind": "webhook", "url": format!("http://{receiver}/hook"), "secret": secret } }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let channel = created.body["id"].as_str().unwrap().to_owned();
  assert_eq!(created.body["events"].as_array().unwrap().len(), 5);
  let refused = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Ops", "events": ["check.created"], "config": { "kind": "email", "to": ["salama@example.com"] } }),
    )
    .await;
  assert_eq!(refused.body["error"]["field"], "events", "only webhooks subscribe");

  let check = http_check(&app, &cookie, &org, "Backups").await;
  let opened = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Payments are slow" }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  drain(&app).await;

  let received = log.lock().unwrap().clone();
  let of = |kind: &str| -> Vec<Received> { received.iter().filter(|r| r.json()["type"] == kind).cloned().collect() };
  let check_created = &of("check.created")[0];
  assert_eq!(check_created.json()["data"]["checkId"], check.as_str());
  assert_eq!(check_created.json()["data"]["actor"]["name"], "Salama");
  assert!(verifies(secret, check_created), "{:?}", check_created.headers);
  let timestamp: i64 = check_created.header("webhook-timestamp").parse().unwrap();
  assert_eq!(
    check_created.header("x-ferricheck-signature"),
    ferricheck_server::notify::deliver::sign(secret, timestamp, &check_created.body),
    "receivers of the original header keep working"
  );
  assert!(Uuid::parse_str(check_created.header("webhook-id")).is_ok());
  let stream = of("audit.recorded");
  assert!(
    stream.iter().any(|r| r.json()["data"]["action"] == "check.created"),
    "the audit stream carries each entry"
  );
  let incident = &of("incident.opened")[0];
  assert_eq!(incident.json()["title"], "Payments are slow");
  assert_eq!(incident.json()["event"], "opened", "the incident body keeps its shape");

  // The delivery log records what the receiver answered.
  let deliveries = app
    .get(
      &format!("/api/v1/orgs/{org}/deliveries?channel={channel}&status=delivered&kind=event&kind=incident"),
      &cookie,
    )
    .await;
  let first = &deliveries.body["items"][0];
  assert_eq!(first["responseStatus"], 200, "{}", deliveries.body);
  assert!(first["latencyMs"].is_number());
  assert_eq!(first["responseExcerpt"], r#"{"ok":true}"#);

  // A replay is a new entry under the same webhook-id.
  let original = deliveries.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|d| d["event"] == "check.created")
    .unwrap()
    .clone();
  let replayed = app
    .post(
      &format!(
        "/api/v1/orgs/{org}/deliveries/{}/replay",
        original["id"].as_str().unwrap()
      ),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(replayed.status, StatusCode::CREATED, "{}", replayed.body);
  assert_eq!(replayed.body["replayOf"], original["id"]);
  log.lock().unwrap().clear();
  drain(&app).await;
  let again = log.lock().unwrap().clone();
  let replay = again.iter().find(|r| r.json()["type"] == "check.created").unwrap();
  assert_eq!(replay.header("webhook-id"), check_created.header("webhook-id"));

  // Rotating signs with both secrets until the overlap ends.
  let rotated = app
    .post(
      &format!("/api/v1/orgs/{org}/channels/{channel}/rotate-secret"),
      &cookie,
      json!({ "overlapMinutes": 60 }),
    )
    .await;
  assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
  let fresh = rotated.body["secret"].as_str().unwrap().to_owned();
  assert!(fresh.starts_with("whsec_"));
  let detail = app
    .get(&format!("/api/v1/orgs/{org}/channels/{channel}"), &cookie)
    .await;
  assert!(detail.body["settings"]["rotatingUntil"].is_string(), "{}", detail.body);
  assert!(!detail.body.to_string().contains(&fresh));
  log.lock().unwrap().clear();
  app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/projects/web/checks/{check}"),
      Some(&cookie),
      None,
    )
    .await;
  drain(&app).await;
  let after = log.lock().unwrap().clone();
  let deleted = after.iter().find(|r| r.json()["type"] == "check.deleted").unwrap();
  assert_eq!(deleted.header("webhook-signature").split(' ').count(), 2);
  assert!(verifies(&fresh, deleted) && verifies(secret, deleted));

  // 410 Gone switches the channel off and says why.
  let gone = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Retired", "events": ["check.created"],
              "config": { "kind": "webhook", "url": format!("http://{receiver}/gone") } }),
    )
    .await;
  let gone_id = gone.body["id"].as_str().unwrap().to_owned();
  http_check(&app, &cookie, &org, "Another").await;
  drain(&app).await;
  let channels = app.get(&format!("/api/v1/orgs/{org}/channels"), &cookie).await;
  let retired = channels.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|c| c["id"] == gone_id.as_str())
    .unwrap();
  assert_eq!(retired["enabled"], false);
  assert_eq!(retired["disabledReason"], "the endpoint answered 410 Gone");
  let disabled = app
    .get(&format!("/api/v1/orgs/{org}/audit?action=channel.disabled"), &cookie)
    .await;
  assert_eq!(disabled.body["items"][0]["actorKind"], "system");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn incident_integrations_send_each_vendors_payload_under_one_key(pool: PgPool) {
  fn answer(path: &str) -> (StatusCode, String) {
    if path == "/jira/rest/api/3/issue" {
      (
        StatusCode::CREATED,
        r#"{"id":"10000","key":"OPS-24","self":"https://acme.atlassian.net/rest/api/3/issue/10000"}"#.to_owned(),
      )
    } else if path.ends_with("/transitions") {
      (StatusCode::NO_CONTENT, String::new())
    } else if path.starts_with("/jsm/") {
      (
        StatusCode::ACCEPTED,
        r#"{"result":"Request will be processed","requestId":"d383c6e9","took":0.1}"#.to_owned(),
      )
    } else if path.starts_with("/incident_io/") {
      (StatusCode::ACCEPTED, r#"{"status":"success"}"#.to_owned())
    } else {
      (StatusCode::OK, r#"{"result":{}}"#.to_owned())
    }
  }
  let (vendor, log) = stand_in(answer).await;
  let app = TestApp::with(pool, |config| {
    config.vendor_test_base = Some(format!("http://{vendor}").parse().unwrap());
  });
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let channels = [
    json!({ "kind": "jsm", "apiKey": "jsm-integration-key" }),
    json!({ "kind": "incident_io", "alertSourceConfigId": "01HABCDEF", "token": "iio-secret" }),
    json!({ "kind": "servicenow", "instanceUrl": format!("http://{vendor}/servicenow"),
            "username": "ferricheck", "password": "hunter2" }),
    json!({ "kind": "jira", "siteUrl": format!("http://{vendor}/jira"), "email": "salama@example.com",
            "apiToken": "jira-token", "projectKey": "OPS", "issueType": "Bug", "resolveTransitionId": "31" }),
  ];
  for config in channels {
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/channels"),
        &cookie,
        json!({ "name": config["kind"], "routeAll": true, "config": config }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let routes = app.get(&format!("/api/v1/orgs/{org}/alert-routes"), &cookie).await;
    let route = routes.body["items"]
      .as_array()
      .unwrap()
      .iter()
      .find(|route| route["channelId"] == created.body["id"])
      .unwrap()["id"]
      .as_str()
      .unwrap()
      .to_owned();
    app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{org}/alert-routes/{route}"),
        Some(&cookie),
        Some(json!({ "channelId": created.body["id"], "events": ["opened", "acknowledged", "resolved"] })),
      )
      .await;
  }
  let opened = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Checkout is down", "severity": "critical" }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  let incident = opened.body["id"].as_str().unwrap().to_owned();
  for action in ["acknowledge", "resolve"] {
    let changed = app
      .post(
        &format!("/api/v1/orgs/{org}/projects/web/incidents/{incident}/{action}"),
        &cookie,
        json!({}),
      )
      .await;
    assert!(changed.status.is_success(), "{action}: {}", changed.body);
  }
  drain(&app).await;
  let received = log.lock().unwrap().clone();
  let to = |prefix: &str| -> Vec<Received> {
    received
      .iter()
      .filter(|r| r.path.starts_with(prefix))
      .cloned()
      .collect()
  };

  // Jira Service Management: create by alias, then acknowledge and close it.
  let jsm = to("/jsm/");
  let paths: Vec<&str> = jsm.iter().map(|r| r.path.as_str()).collect();
  assert_eq!(
    paths,
    [
      "/jsm/jsm/ops/integration/v2/alerts".to_owned(),
      format!("/jsm/jsm/ops/integration/v2/alerts/{incident}/acknowledge?identifierType=alias"),
      format!("/jsm/jsm/ops/integration/v2/alerts/{incident}/close?identifierType=alias"),
    ]
  );
  assert!(
    jsm
      .iter()
      .all(|r| r.header("authorization") == "GenieKey jsm-integration-key")
  );
  let alert = jsm[0].json();
  assert_eq!(alert["alias"], incident.as_str());
  assert_eq!(alert["priority"], "P1");
  assert_eq!(alert["source"], "ferricheck");
  assert_eq!(alert["message"], "Incident: Checkout is down");
  assert!(alert["details"]["url"].as_str().unwrap().ends_with(&incident));
  assert!(
    alert["details"].as_object().unwrap().values().all(Value::is_string),
    "details are strings"
  );
  assert_eq!(jsm[2].json()["source"], "ferricheck");

  // incident.io: firing, then resolved, under the same key; no ack state.
  let iio = to("/incident_io/");
  assert_eq!(iio.len(), 2, "{iio:#?}");
  assert!(
    iio
      .iter()
      .all(|r| r.path == "/incident_io/v2/alert_events/http/01HABCDEF")
  );
  assert!(iio.iter().all(|r| r.header("authorization") == "Bearer iio-secret"));
  assert_eq!(
    iio
      .iter()
      .map(|r| r.json()["status"].as_str().unwrap().to_owned())
      .collect::<Vec<_>>(),
    ["firing", "resolved"]
  );
  assert!(iio.iter().all(|r| r.json()["deduplication_key"] == incident.as_str()));
  assert!(iio[0].json()["source_url"].as_str().unwrap().ends_with(&incident));

  // ServiceNow: one event per change under message_key; severity 0 clears.
  let snow = to("/servicenow/");
  assert_eq!(snow.len(), 2, "{snow:#?}");
  assert!(snow.iter().all(|r| r.path == "/servicenow/api/global/em/jsonv2"));
  let basic = format!("Basic {}", STANDARD.encode("ferricheck:hunter2"));
  assert!(snow.iter().all(|r| r.header("authorization") == basic));
  let first = &snow[0].json()["records"][0];
  assert_eq!(first["message_key"], incident.as_str());
  assert_eq!(first["severity"], "1");
  assert_eq!(first["source"], "ferricheck");
  assert!(
    first["additional_info"]
      .as_object()
      .unwrap()
      .values()
      .all(Value::is_string)
  );
  let cleared = &snow[1].json()["records"][0];
  assert_eq!(cleared["severity"], "0");
  assert_eq!(cleared["resolution_state"], "Closing");
  assert_eq!(cleared["message_key"], incident.as_str());

  // Jira: one issue, commented on, then moved through the transition.
  let jira = to("/jira/");
  let paths: Vec<&str> = jira.iter().map(|r| r.path.as_str()).collect();
  assert_eq!(
    paths,
    [
      "/jira/rest/api/3/issue",
      "/jira/rest/api/3/issue/OPS-24/comment",
      "/jira/rest/api/3/issue/OPS-24/comment",
      "/jira/rest/api/3/issue/OPS-24/transitions",
    ]
  );
  let issue = jira[0].json();
  assert_eq!(issue["fields"]["project"]["key"], "OPS");
  assert_eq!(issue["fields"]["issuetype"]["name"], "Bug");
  assert_eq!(issue["fields"]["description"]["type"], "doc");
  assert_eq!(issue["fields"]["description"]["version"], 1);
  assert_eq!(jira[3].json(), json!({ "transition": { "id": "31" } }));
  let basic = format!("Basic {}", STANDARD.encode("salama@example.com:jira-token"));
  assert!(jira.iter().all(|r| r.header("authorization") == basic));

  // Acknowledgements a target has no use for are logged as not sent.
  let log = app.get(&format!("/api/v1/orgs/{org}/deliveries"), &cookie).await;
  let skipped = log.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|d| d["destination"] == "incident_io" && d["event"] == "acknowledged")
    .unwrap()
    .clone();
  assert_eq!(skipped["status"], "not_sent");
  assert!(skipped["responseStatus"].is_null());
  assert!(
    skipped["responseExcerpt"]
      .as_str()
      .unwrap()
      .contains("no acknowledged state")
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn rate_limits_are_shared_and_say_so_in_headers(pool: PgPool) {
  let one = TestApp::new(pool.clone());
  let two = TestApp::new(pool);
  let (cookie, org) = one.signup("salama@example.com", "Acme").await;
  let (token, _) = key(&one, &cookie, &org, "viewer").await;
  let path = format!("/api/v1/orgs/{org}/projects/web/checks");

  let (status, headers, _) = one.send_raw(Method::GET, &path, &token, None).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(headers["ratelimit-policy"], r#""key";q=300;w=60, "org";q=600;w=60"#);
  assert_eq!(
    headers["ratelimit"]
      .to_str()
      .unwrap()
      .split(", ")
      .next()
      .unwrap()
      .split(';')
      .nth(1)
      .unwrap(),
    "r=299"
  );

  // Two replicas draw on one budget: 300 requests a minute for the key, a
  // fifth of a second's worth coming back each fifth of a second.
  let started = std::time::Instant::now();
  let mut allowed = 1_u128;
  let refused = loop {
    let app = if allowed.is_multiple_of(2) { &one } else { &two };
    let (status, headers, body) = app.send_raw(Method::GET, &path, &token, None).await;
    if status == StatusCode::TOO_MANY_REQUESTS {
      break (headers, body);
    }
    assert_eq!(status, StatusCode::OK);
    allowed += 1;
    assert!(allowed < 1000, "never refused");
  };
  let returned = started.elapsed().as_millis() / 200 + 1;
  assert!(
    (300..=300 + returned).contains(&allowed),
    "{allowed} allowed, {returned} returned"
  );
  let (headers, body) = refused;
  let retry: u64 = headers["retry-after"].to_str().unwrap().parse().unwrap();
  assert!((1..=60).contains(&retry), "{retry}");
  assert!(
    headers["ratelimit"].to_str().unwrap().starts_with(r#""key";r=0;"#),
    "{:?}",
    headers["ratelimit"]
  );
  assert_eq!(
    serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
    "rate_limited"
  );

  // Another key has its own budget, and shares the organization's, which
  // the first key spent from.
  let (other, _) = key(&one, &cookie, &org, "viewer").await;
  let (status, headers, _) = one.send_raw(Method::GET, &path, &other, None).await;
  assert_eq!(status, StatusCode::OK);
  let org_left: u32 = headers["ratelimit"]
    .to_str()
    .unwrap()
    .split(", ")
    .find_map(|item| item.strip_prefix(r#""org";r="#))
    .and_then(|rest| rest.split(';').next())
    .unwrap()
    .parse()
    .unwrap();
  assert!(org_left < 400, "{org_left}");

  // People in the browser have a budget of their own.
  let (_, headers, _) = one.send_raw(Method::GET, &path, &cookie, None).await;
  assert_eq!(headers["ratelimit-policy"], r#""user";q=1200;w=60"#);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn sign_in_attempts_are_capped_across_replicas(pool: PgPool) {
  use ferricheck_server::limiter::{Quota, forget, take};
  let quota = Quota::per_minute("test", 2);
  let a = || vec![("a".to_owned(), quota)];
  assert!(take(&pool, &a()).await.unwrap().allowed);
  assert!(take(&pool, &a()).await.unwrap().allowed);
  let refused = take(&pool, &a()).await.unwrap();
  assert!(!refused.allowed);
  assert!(refused.retry_after >= 1);
  assert!(
    take(&pool, &[("b".to_owned(), quota)]).await.unwrap().allowed,
    "each key has its own"
  );
  forget(&pool, "a").await.unwrap();
  assert!(take(&pool, &a()).await.unwrap().allowed);

  let one = TestApp::with(pool.clone(), |config| config.auth_attempts = 3);
  let two = TestApp::with(pool, |config| config.auth_attempts = 3);
  one.signup("salama@example.com", "Acme").await;
  let wrong = json!({ "email": "salama@example.com", "password": "wrong password" });
  for (app, expected) in [
    (&one, StatusCode::UNAUTHORIZED),
    (&two, StatusCode::UNAUTHORIZED),
    (&one, StatusCode::UNAUTHORIZED),
    (&two, StatusCode::TOO_MANY_REQUESTS),
  ] {
    let answer = app
      .request(Method::POST, "/api/v1/auth/login", None, Some(wrong.clone()))
      .await;
    assert_eq!(answer.status, expected, "{}", answer.body);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn data_controls_bound_retention_and_capture_by_the_plan(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let controls = format!("/api/v1/orgs/{org}/data-controls");
  let current = app.get(&controls, &cookie).await;
  assert_eq!(current.body["plan"]["retentionDays"], 30);
  assert_eq!(current.body["effective"]["auditDays"], 30);
  assert_eq!(current.body["controls"]["runRetentionDays"], Value::Null);

  let too_long = app
    .request(
      Method::PUT,
      &controls,
      Some(&cookie),
      Some(json!({ "auditRetentionDays": 400 })),
    )
    .await;
  assert_eq!(too_long.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(too_long.body["error"]["field"], "auditRetentionDays");
  let more_video = app
    .request(
      Method::PUT,
      &controls,
      Some(&cookie),
      Some(json!({ "videoCapture": "always" })),
    )
    .await;
  assert_eq!(more_video.body["error"]["field"], "videoCapture");

  // An artifact already kept expires by the shorter retention, counted from
  // the job that made it.
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&pool)
    .await
    .unwrap();
  let made = chrono::Utc::now() - chrono::Duration::days(3);
  let job = Uuid::new_v7(uuid::Timestamp::from_unix(
    uuid::NoContext,
    u64::try_from(made.timestamp()).unwrap(),
    0,
  ));
  let artifact = format!("orgs/{org_id}/checks/{}/{job}/trace.zip", Uuid::now_v7());
  sqlx::query("INSERT INTO artifact_expiry (key, expires_at) VALUES ($1, now() + interval '30 days')")
    .bind(&artifact)
    .execute(&pool)
    .await
    .unwrap();

  let set = app
    .request(
      Method::PUT,
      &controls,
      Some(&cookie),
      Some(
        json!({ "runRetentionDays": 7, "artifactRetentionDays": 5, "auditRetentionDays": 10,
                   "traceCapture": "never" }),
      ),
    )
    .await;
  assert_eq!(set.status, StatusCode::OK, "{}", set.body);
  assert_eq!(set.body["effective"]["retentionDays"], 7);
  assert_eq!(set.body["effective"]["trace"], "never");
  let expires: chrono::DateTime<chrono::Utc> =
    sqlx::query_scalar("SELECT expires_at FROM artifact_expiry WHERE key = $1")
      .bind(&artifact)
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(
    (expires - (made + chrono::Duration::days(5))).num_seconds().abs() < 5,
    "{expires}"
  );
  let audited = app
    .get(
      &format!("/api/v1/orgs/{org}/audit?action=organization.data_controls_updated"),
      &cookie,
    )
    .await;
  assert_eq!(
    audited.body["items"][0]["data"]["changes"]["runRetentionDays"],
    json!({ "before": null, "after": 7 })
  );

  // Capture the organization turned off is refused for every check.
  let (location, _) = app.location(&cookie, &org).await;
  let browser = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Checkout", "kind": "browser", "intervalSeconds": 900,
              "locations": [location],
              "config": { "script": "test('x', async () => {})", "capture": { "trace": "on_failure", "video": "never" } } }),
    )
    .await;
  assert_eq!(browser.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", browser.body);
  assert_eq!(
    browser.body["error"]["message"],
    "this organization does not keep traces"
  );

  // Maintenance enforces run and audit retention per organization.
  let check = http_check(&app, &cookie, &org, "Backups").await;
  for days in [20, 1] {
    sqlx::query(
      "INSERT INTO runs (id, org_id, check_id, trigger, status, started_at, duration_ms)
       VALUES (uuid_floor(now() - make_interval(days => $3)), $1, $2::uuid, 'schedule', 'passed', now(), 1)",
    )
    .bind(org_id)
    .bind(&check)
    .bind(days)
    .execute(&pool)
    .await
    .unwrap();
  }
  sqlx::query(
    "INSERT INTO audit_log (id, org_id, action, created_at) VALUES (uuid_floor(now() - interval '20 days'), $1, 'old', now())",
  )
  .bind(org_id)
  .execute(&pool)
  .await
  .unwrap();
  ferricheck_server::engine::maintenance::apply_org_retention(&app.state)
    .await
    .unwrap();
  let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE org_id = $1")
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(runs, 1, "only the run inside seven days is kept");
  let old: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE org_id = $1 AND action = 'old'")
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(old, 0);
}

/// Videos are kept no longer than the organization's video retention:
/// shortening it brings forward the expiry of videos already kept, counted
/// from the job that made them, and maintenance deletes them while the
/// same run's trace stays.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn videos_are_kept_for_their_own_retention_then_deleted(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE organizations SET assigned_plan = 'team' WHERE slug = $1")
    .bind(&org)
    .execute(&pool)
    .await
    .unwrap();
  let controls = format!("/api/v1/orgs/{org}/data-controls");
  let current = app.get(&controls, &cookie).await;
  assert_eq!(current.body["plan"]["videoDays"], 14);
  assert_eq!(current.body["plan"]["maxVideoMb"], 200);
  let too_long = app
    .request(
      Method::PUT,
      &controls,
      Some(&cookie),
      Some(json!({ "videoRetentionDays": 15 })),
    )
    .await;
  assert_eq!(too_long.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", too_long.body);
  assert_eq!(too_long.body["error"]["field"], "videoRetentionDays");

  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&pool)
    .await
    .unwrap();
  let made = chrono::Utc::now() - chrono::Duration::days(3);
  let job = Uuid::new_v7(uuid::Timestamp::from_unix(
    uuid::NoContext,
    u64::try_from(made.timestamp()).unwrap(),
    0,
  ));
  let run = format!("orgs/{org_id}/checks/{}/{job}", Uuid::now_v7());
  let (video, trace) = (format!("{run}/video.webm"), format!("{run}/trace.zip"));
  for key in [&video, &trace] {
    app.state.storage.put(key, b"kept".to_vec().into()).await.unwrap();
    sqlx::query("INSERT INTO artifact_expiry (key, expires_at) VALUES ($1, now() + interval '11 days')")
      .bind(key)
      .execute(&pool)
      .await
      .unwrap();
  }

  let set = app
    .request(
      Method::PUT,
      &controls,
      Some(&cookie),
      Some(json!({ "videoRetentionDays": 2 })),
    )
    .await;
  assert_eq!(set.status, StatusCode::OK, "{}", set.body);
  assert_eq!(set.body["effective"]["videoDays"], 2);
  assert_eq!(
    set.body["effective"]["artifactDays"], 30,
    "the trace keeps the artifacts' retention"
  );
  let expiry = |key: String| {
    let pool = pool.clone();
    async move {
      sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>("SELECT expires_at FROM artifact_expiry WHERE key = $1")
        .bind(key)
        .fetch_optional(&pool)
        .await
        .unwrap()
    }
  };
  let video_expires = expiry(video.clone()).await.unwrap();
  assert!(
    (video_expires - (made + chrono::Duration::days(2))).num_seconds().abs() < 5,
    "{video_expires}"
  );
  assert!(expiry(trace.clone()).await.unwrap() > chrono::Utc::now() + chrono::Duration::days(10));

  let deleted = ferricheck_server::engine::maintenance::delete_expired_artifacts(&app.state)
    .await
    .unwrap();
  assert_eq!(deleted, 1);
  assert!(app.state.storage.size(&video).await.is_err(), "the video is gone");
  assert_eq!(app.state.storage.size(&trace).await.unwrap(), 4, "the trace stays");
  assert!(expiry(video).await.is_none());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_organization_exports_everything_and_deletes_with_its_artifacts(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let check = http_check(&app, &cookie, &org, "Backups").await;
  app
    .post(
      &format!("/api/v1/orgs/{org}/variables"),
      &cookie,
      json!({ "kind": "secret", "name": "API_TOKEN", "value": "sup3r-s3cret" }),
    )
    .await;
  app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Hook", "routeAll": false,
              "config": { "kind": "webhook", "url": "https://example.com/hook?token=t0k3n", "secret": "hook-secret" } }),
    )
    .await;
  let (token, _) = key(&app, &cookie, &org, "admin").await;

  let (status, headers, body) = app
    .send_raw(Method::GET, &format!("/api/v1/orgs/{org}/data-export"), &cookie, None)
    .await;
  assert_eq!(status, StatusCode::OK);
  assert!(
    headers["content-disposition"]
      .to_str()
      .unwrap()
      .starts_with("attachment")
  );
  let text = String::from_utf8(body.to_vec()).unwrap();
  let records: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
  let kinds: std::collections::BTreeSet<&str> = records.iter().map(|r| r["type"].as_str().unwrap()).collect();
  for kind in [
    "organization",
    "member",
    "project",
    "check",
    "check_version",
    "variable",
    "channel",
    "api_key",
    "audit",
  ] {
    assert!(kinds.contains(kind), "no {kind} in {kinds:?}");
  }
  assert!(
    records
      .iter()
      .any(|r| r["type"] == "check" && r["id"] == check.as_str())
  );
  for secret in [
    "sup3r-s3cret",
    "t0k3n",
    "hook-secret",
    "token_hash",
    "ping_token",
    "ciphertext",
    &token,
  ] {
    assert!(!text.contains(secret), "{secret} leaked into the export");
  }

  // Deleting hides the organization at once and frees its slug.
  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&pool)
    .await
    .unwrap();
  let artifact = format!("orgs/{org_id}/checks/{check}/{}/trace.zip", Uuid::now_v7());
  app
    .state
    .storage
    .put(&artifact, Bytes::from_static(b"zip"))
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO runs (org_id, check_id, trigger, status, started_at, duration_ms)
     VALUES ($1, $2::uuid, 'schedule', 'passed', now(), 1)",
  )
  .bind(org_id)
  .bind(&check)
  .execute(&pool)
  .await
  .unwrap();
  let deleted = app
    .request(Method::DELETE, &format!("/api/v1/orgs/{org}"), Some(&cookie), None)
    .await;
  assert_eq!(deleted.status, StatusCode::ACCEPTED, "{}", deleted.body);
  assert_eq!(
    app.get(&format!("/api/v1/orgs/{org}"), &cookie).await.status,
    StatusCode::NOT_FOUND
  );
  assert_eq!(app.get("/api/v1/whoami", &token).await.status, StatusCode::UNAUTHORIZED);
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["organizations"], json!([]));
  let again = app
    .post("/api/v1/orgs", &cookie, json!({ "name": "Acme", "slug": org }))
    .await;
  assert_eq!(again.status, StatusCode::CREATED, "the slug is free: {}", again.body);

  // The purge waits for the audit stream, then removes artifacts and rows.
  sqlx::query(
    "INSERT INTO notifications (org_id, channel_id, event, payload)
     SELECT org_id, id, 'audit.recorded', '{}' FROM alert_channels WHERE org_id = $1",
  )
  .bind(org_id)
  .execute(&pool)
  .await
  .unwrap();
  assert_eq!(
    ferricheck_server::engine::maintenance::purge_deleted_orgs(&app.state)
      .await
      .unwrap(),
    0,
    "a delivery is still pending"
  );
  sqlx::query("UPDATE notifications SET status = 'sent' WHERE org_id = $1")
    .bind(org_id)
    .execute(&pool)
    .await
    .unwrap();
  assert_eq!(
    ferricheck_server::engine::maintenance::purge_deleted_orgs(&app.state)
      .await
      .unwrap(),
    1
  );
  assert!(app.state.storage.get(&artifact).await.is_err(), "the artifact is gone");
  let left: i64 = sqlx::query_scalar(
    "SELECT (SELECT count(*) FROM organizations WHERE id = $1) + (SELECT count(*) FROM runs WHERE org_id = $1)",
  )
  .bind(org_id)
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(left, 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failing_channel_says_so_on_its_page_the_incident_and_to_admins(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (address, _) = stand_in(|path| {
    if path == "/down" {
      (StatusCode::INTERNAL_SERVER_ERROR, r#"{"ok":false}"#.to_owned())
    } else {
      (StatusCode::OK, r#"{"ok":true}"#.to_owned())
    }
  })
  .await;
  let channel = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Ops hook", "routeAll": true,
              "config": { "kind": "webhook", "url": format!("http://{address}/down") } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  assert_eq!(channel.body["health"]["status"], "untested");
  let channel = channel.body["id"].as_str().unwrap().to_owned();
  let incident = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &cookie,
      json!({ "title": "Checkout is down" }),
    )
    .await;
  assert_eq!(incident.status, StatusCode::CREATED, "{}", incident.body);
  let incident = incident.body["id"].as_str().unwrap().to_owned();

  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  let retrying = app
    .get(&format!("/api/v1/orgs/{org}/deliveries?incident={incident}"), &cookie)
    .await;
  assert_eq!(retrying.body["items"][0]["status"], "retrying", "{}", retrying.body);
  assert_eq!(retrying.body["items"][0]["destination"], "Ops hook");

  // The last of its retries.
  sqlx::query("UPDATE notifications SET attempts = 7, next_attempt_at = now() WHERE incident_id = $1")
    .bind(incident.parse::<Uuid>().unwrap())
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::notify::deliver_due(&app.state).await.unwrap();
  let channels = app.get(&format!("/api/v1/orgs/{org}/channels"), &cookie).await;
  assert_eq!(
    channels.body["items"][0]["health"]["status"], "failing",
    "{}",
    channels.body
  );
  assert_eq!(channels.body["items"][0]["lastDelivery"]["status"], "failed");
  assert_eq!(channels.body["items"][0]["usedBy"]["routes"], 1);
  assert_eq!(channels.body["items"][0]["usedBy"]["openIncidents"], 1);
  let told: i64 =
    sqlx::query_scalar("SELECT count(*) FROM notifications WHERE event = 'channel.failing' AND channel_id IS NULL")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(
    told, 1,
    "the admins hear once, by email, never through the failing channel"
  );

  let paging = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/incidents/{incident}/paging"),
      &cookie,
    )
    .await;
  assert_eq!(paging.status, StatusCode::OK, "{}", paging.body);
  assert_eq!(paging.body["runs"].as_array().unwrap().len(), 1);
  assert_eq!(paging.body["deliveries"][0]["status"], "failed");
  let detail = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/incidents/{incident}"),
      &cookie,
    )
    .await;
  let kinds: Vec<&str> = detail.body["events"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|event| event["kind"].as_str())
    .collect();
  assert!(kinds.contains(&"paged"), "{kinds:?}");
  assert!(kinds.contains(&"page_failed"), "{kinds:?}");

  let failed = paging.body["deliveries"][0]["id"].as_str().unwrap().to_owned();
  let one = app
    .get(&format!("/api/v1/orgs/{org}/deliveries/{failed}"), &cookie)
    .await;
  assert_eq!(one.body["attemptsMade"].as_array().unwrap().len(), 2, "{}", one.body);
  assert_eq!(one.body["attemptsMade"][1]["responseStatus"], 500);
  assert_eq!(
    one.body["request"]["title"], "Checkout is down",
    "the log keeps what was sent"
  );

  let moved = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/channels/{channel}"),
      Some(&cookie),
      Some(json!({ "config": { "kind": "webhook", "url": format!("http://{address}/up") } })),
    )
    .await;
  assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
  let replayed = app
    .post(
      &format!("/api/v1/orgs/{org}/deliveries/{failed}/replay"),
      &cookie,
      json!({}),
    )
    .await;
  assert_eq!(replayed.status, StatusCode::CREATED, "{}", replayed.body);
  drain(&app).await;
  let channels = app.get(&format!("/api/v1/orgs/{org}/channels"), &cookie).await;
  assert_eq!(
    channels.body["items"][0]["health"]["status"], "healthy",
    "a delivery that arrives ends the streak"
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn one_replica_runs_each_hour_s_maintenance(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let claim = || ferricheck_server::engine::maintenance::claim_maintenance(&app.state);
  assert!(claim().await.unwrap(), "the first to look runs it");
  assert!(!claim().await.unwrap(), "the others leave it");
  sqlx::query("UPDATE periodic_work SET due_at = now() WHERE name = 'maintenance'")
    .execute(&pool)
    .await
    .unwrap();
  assert!(claim().await.unwrap(), "due again an hour on");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_failing_maintenance_step_holds_up_none_after_it(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 minute'")
    .execute(&pool)
    .await
    .unwrap();
  for statement in [
    "INSERT INTO artifact_expiry (key, expires_at) VALUES ('orgs/x/gone.zip', now() - interval '1 minute')",
    "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
    "CREATE TRIGGER refuse BEFORE DELETE ON artifact_expiry FOR EACH ROW EXECUTE FUNCTION refuse()",
  ] {
    sqlx::query(statement).execute(&pool).await.unwrap();
  }

  let failed = ferricheck_server::engine::maintenance::maintain(&app.state)
    .await
    .unwrap_err()
    .to_string();
  assert!(failed.contains("expired artifacts"), "{failed}");
  let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert_eq!(sessions, 0, "the steps after the failure still ran");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_artifact_the_store_would_not_delete_comes_round_again(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  // A key the store holds a directory under cannot be deleted as an object.
  app
    .state
    .storage
    .put("orgs/x/stuck/inside.zip", b"kept".to_vec().into())
    .await
    .unwrap();
  sqlx::query("INSERT INTO artifact_expiry (key, expires_at) VALUES ('orgs/x/stuck', now() - interval '1 minute')")
    .execute(&pool)
    .await
    .unwrap();
  let deleted = ferricheck_server::engine::maintenance::delete_expired_artifacts(&app.state)
    .await
    .unwrap();
  assert_eq!(deleted, 0);
  let later: bool = sqlx::query_scalar("SELECT expires_at > now() FROM artifact_expiry WHERE key = 'orgs/x/stuck'")
    .fetch_one(&pool)
    .await
    .expect("still queued");
  assert!(later, "tried again later, not at once");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_expired_partition_in_use_is_dropped_next_time(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  sqlx::query("SELECT ensure_runs_partition('2020-01-01')")
    .execute(&pool)
    .await
    .unwrap();
  let exists = || async {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass('runs_2020_01') IS NOT NULL")
      .fetch_one(&pool)
      .await
      .unwrap()
  };
  let mut reading = pool.begin().await.unwrap();
  sqlx::query("LOCK TABLE runs_2020_01 IN ACCESS SHARE MODE")
    .execute(&mut *reading)
    .await
    .unwrap();
  let maintained = tokio::time::timeout(
    std::time::Duration::from_secs(30),
    ferricheck_server::engine::maintenance::maintain(&app.state),
  )
  .await
  .expect("maintenance waited on the query reading the month");
  maintained.unwrap();
  assert!(exists().await, "left for next time");

  reading.commit().await.unwrap();
  ferricheck_server::engine::maintenance::maintain(&app.state)
    .await
    .unwrap();
  assert!(!exists().await);
}
