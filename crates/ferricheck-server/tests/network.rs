#![cfg(test)]

//! The network allowlist: member access from outside it is refused and
//! audited within a budget, a list shutting out its saver needs
//! confirmation, and an owner's recovery code opens the list and nothing
//! else.

mod common;

use axum::http::{Method, StatusCode};
use common::{Response, TestApp};
use serde_json::{Value, json};
use sqlx::PgPool;

const INSIDE: &str = "203.0.113.5";
const OUTSIDE: &str = "198.51.100.7";

fn behind_proxy(pool: PgPool) -> TestApp {
  TestApp::with(pool, |config| config.trust_proxy = true)
}

async fn enterprise(app: &TestApp, org: &str) {
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(org)
    .execute(&app.state.db)
    .await
    .unwrap();
}

async fn from(app: &TestApp, method: Method, path: &str, auth: &str, address: &str, body: Option<Value>) -> Response {
  app
    .request_with(method, path, Some(auth), body, &[("x-forwarded-for", address)])
    .await
}

async fn refusals(app: &TestApp, org: &str) -> i64 {
  sqlx::query_scalar(
    "SELECT count(*) FROM audit_log a JOIN organizations o ON o.id = a.org_id
     WHERE o.slug = $1 AND a.action = 'network.refused'",
  )
  .bind(org)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

/// Saves `[203.0.113.0/24]` from inside it, answering the recovery code the
/// owner is given.
async fn restrict(app: &TestApp, owner: &str, org: &str) -> String {
  let saved = from(
    app,
    Method::PUT,
    &format!("/api/v1/orgs/{org}/network"),
    owner,
    INSIDE,
    Some(json!({ "entries": [{ "cidr": "203.0.113.0/24", "note": "Office" }, { "cidr": "2001:db8::/32" }] })),
  )
  .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(saved.body["youAreInside"], true);
  assert_eq!(saved.body["entries"][0]["cidr"], "203.0.113.0/24");
  saved.body["recoveryCode"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn member_access_from_outside_the_list_is_refused_and_audited(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let key = from(
    &app,
    Method::POST,
    &format!("/api/v1/orgs/{org}/api-keys"),
    &owner,
    INSIDE,
    Some(json!({ "name": "ci", "role": "viewer" })),
  )
  .await
  .body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let scim = from(
    &app,
    Method::POST,
    &format!("/api/v1/orgs/{org}/scim-tokens"),
    &owner,
    INSIDE,
    Some(json!({ "name": "Okta" })),
  )
  .await
  .body["secret"]
    .as_str()
    .unwrap()
    .to_owned();
  restrict(&app, &owner, &org).await;

  let checks = format!("/api/v1/orgs/{org}/projects/web/checks");
  for credential in [&owner, &key] {
    assert_eq!(
      from(&app, Method::GET, &checks, credential, INSIDE, None).await.status,
      StatusCode::OK
    );
    assert_eq!(
      from(&app, Method::GET, &checks, credential, "2001:db8:5::1", None)
        .await
        .status,
      StatusCode::OK
    );
    let refused = from(&app, Method::GET, &checks, credential, OUTSIDE, None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  }
  let users = app
    .request_with(
      Method::GET,
      "/scim/v2/Users",
      None,
      None,
      &[
        ("authorization", &format!("Bearer {scim}")),
        ("x-forwarded-for", OUTSIDE),
      ],
    )
    .await;
  assert_eq!(users.status, StatusCode::FORBIDDEN, "{}", users.body);
  let inside = app
    .request_with(
      Method::GET,
      "/scim/v2/Users",
      None,
      None,
      &[
        ("authorization", &format!("Bearer {scim}")),
        ("x-forwarded-for", INSIDE),
      ],
    )
    .await;
  assert_eq!(inside.status, StatusCode::OK, "{}", inside.body);

  // One entry for an address however often it knocks; a second address is
  // a second entry.
  assert_eq!(refusals(&app, &org).await, 1);
  for _ in 0..5 {
    from(&app, Method::GET, &checks, &owner, OUTSIDE, None).await;
  }
  assert_eq!(refusals(&app, &org).await, 1);
  from(&app, Method::GET, &checks, &owner, "198.51.100.8", None).await;
  assert_eq!(refusals(&app, &org).await, 2);
  let audit = from(
    &app,
    Method::GET,
    &format!("/api/v1/orgs/{org}/audit?action=network.refused"),
    &owner,
    INSIDE,
    None,
  )
  .await;
  assert_eq!(audit.body["items"][1]["target"], OUTSIDE, "{}", audit.body);

  // The address is the proxy's own entry, the right-most: one a client
  // wrote left of it counts for nothing.
  let spoofed = from(&app, Method::GET, &checks, &owner, "203.0.113.9, 198.51.100.7", None).await;
  assert_eq!(spoofed.status, StatusCode::FORBIDDEN, "{}", spoofed.body);

  // Not member access: a heartbeat's ping from anywhere.
  let heartbeat = from(
    &app,
    Method::POST,
    &checks,
    &owner,
    INSIDE,
    Some(
      json!({ "name": "Nightly", "kind": "heartbeat", "config": { "periodSeconds": 3600 },
                 "intervalSeconds": 300 }),
    ),
  )
  .await;
  assert_eq!(heartbeat.status, StatusCode::CREATED, "{}", heartbeat.body);
  let token = heartbeat.body["pingUrl"]
    .as_str()
    .unwrap()
    .rsplit('/')
    .next()
    .unwrap()
    .to_owned();
  let ping = app
    .request_with(
      Method::POST,
      &format!("/ping/{token}"),
      None,
      None,
      &[("x-forwarded-for", OUTSIDE)],
    )
    .await;
  assert!(ping.status.is_success(), "{}", ping.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn without_a_trusted_proxy_a_forwarded_address_is_never_read(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  // The request has no peer address here and the header is not trusted,
  // so the list cannot admit it and saving needs confirmation.
  let saved = from(
    &app,
    Method::PUT,
    &format!("/api/v1/orgs/{org}/network"),
    &owner,
    INSIDE,
    Some(json!({ "entries": [{ "cidr": "203.0.113.0/24" }] })),
  )
  .await;
  assert_eq!(saved.status, StatusCode::CONFLICT, "{}", saved.body);
  let confirmed = from(
    &app,
    Method::PUT,
    &format!("/api/v1/orgs/{org}/network"),
    &owner,
    INSIDE,
    Some(json!({ "entries": [{ "cidr": "203.0.113.0/24" }], "confirm": true })),
  )
  .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  let refused = from(&app, Method::GET, &format!("/api/v1/orgs/{org}"), &owner, INSIDE, None).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_list_shutting_out_its_saver_needs_confirmation(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let path = format!("/api/v1/orgs/{org}/network");
  let body = json!({ "entries": [{ "cidr": "203.0.113.0/24" }] });
  let on_free = from(&app, Method::PUT, &path, &owner, OUTSIDE, Some(body.clone())).await;
  assert_eq!(on_free.status, StatusCode::PAYMENT_REQUIRED, "{}", on_free.body);
  enterprise(&app, &org).await;
  for (entry, why) in [
    ("203.0.113.5/24", "bits set"),
    ("0.0.0.0/0", "admits everyone"),
    ("office", "not an IPv4"),
  ] {
    let refused = from(
      &app,
      Method::PUT,
      &path,
      &owner,
      OUTSIDE,
      Some(json!({ "entries": [{ "cidr": entry }] })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.body);
    assert!(refused.body.to_string().contains(why), "{entry}: {}", refused.body);
  }
  let unconfirmed = from(&app, Method::PUT, &path, &owner, OUTSIDE, Some(body.clone())).await;
  assert_eq!(unconfirmed.status, StatusCode::CONFLICT, "{}", unconfirmed.body);
  assert!(unconfirmed.body.to_string().contains(OUTSIDE), "{}", unconfirmed.body);
  assert_eq!(
    from(&app, Method::GET, &path, &owner, OUTSIDE, None).await.body["entries"],
    json!([])
  );
  let confirmed = from(
    &app,
    Method::PUT,
    &path,
    &owner,
    OUTSIDE,
    Some(json!({ "entries": [{ "cidr": "203.0.113.0/24" }], "confirm": true })),
  )
  .await;
  assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.body);
  assert_eq!(confirmed.body["youAreInside"], false);
  assert!(confirmed.body["recoveryCode"].is_string(), "{}", confirmed.body);
  assert_eq!(
    from(&app, Method::GET, &path, &owner, OUTSIDE, None).await.status,
    StatusCode::FORBIDDEN
  );
  let updated: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'network.updated'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(updated, 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_recovery_code_opens_the_list_and_nothing_else(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let (admin, _) = app.signup("admin@example.com", "Elsewhere").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'admin' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'admin@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let code = restrict(&app, &owner, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  let network = format!("{base}/network");
  let recover = format!("{base}/network/recover");

  // Only an owner's own session, with the code, from anywhere.
  let wrong = from(
    &app,
    Method::POST,
    &recover,
    &owner,
    OUTSIDE,
    Some(json!({ "code": "fcn_nope" })),
  )
  .await;
  assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
  let by_admin = from(
    &app,
    Method::POST,
    &recover,
    &admin,
    OUTSIDE,
    Some(json!({ "code": code })),
  )
  .await;
  assert_eq!(by_admin.status, StatusCode::FORBIDDEN, "{}", by_admin.body);
  let redeemed = from(
    &app,
    Method::POST,
    &recover,
    &owner,
    OUTSIDE,
    Some(json!({ "code": code })),
  )
  .await;
  assert_eq!(redeemed.status, StatusCode::CREATED, "{}", redeemed.body);
  let replacement = redeemed.body["recoveryCode"].as_str().unwrap().to_owned();
  assert_ne!(replacement, code, "the spent code is replaced at once");
  let again = from(
    &app,
    Method::POST,
    &recover,
    &owner,
    OUTSIDE,
    Some(json!({ "code": code })),
  )
  .await;
  assert_eq!(again.status, StatusCode::FORBIDDEN, "the code is spent: {}", again.body);
  let told: i64 = sqlx::query_scalar("SELECT count(*) FROM mail_outbox WHERE kind = 'security'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(told, 1, "every owner is told");

  // The pass opens the list, from outside, for that session alone...
  let read = from(&app, Method::GET, &network, &owner, OUTSIDE, None).await;
  assert_eq!(read.status, StatusCode::OK, "{}", read.body);
  assert_eq!(read.body["youAreInside"], false);
  // ...and nothing else of the organization.
  for (method, path) in [
    (Method::GET, base.clone()),
    (Method::GET, format!("{base}/projects/web/checks")),
    (Method::GET, format!("{base}/members")),
    (Method::GET, format!("{base}/audit")),
    (Method::GET, format!("{base}/events")),
    (Method::POST, format!("{base}/network/recovery-code")),
    (Method::POST, format!("{base}/api-keys")),
    (Method::PATCH, base.clone()),
  ] {
    let answer = from(
      &app,
      method.clone(),
      &path,
      &owner,
      OUTSIDE,
      Some(json!({ "name": "x" })),
    )
    .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {path}: {}", answer.body);
  }
  let other_session = app
    .request(
      Method::POST,
      "/api/v1/auth/login",
      None,
      Some(json!({ "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await
    .set_cookie
    .unwrap();
  assert_eq!(
    from(&app, Method::GET, &network, &other_session, OUTSIDE, None)
      .await
      .status,
    StatusCode::FORBIDDEN,
    "another session of the same owner holds no pass"
  );
  // The owner adds where they are, and is back in everywhere.
  let fixed = from(
    &app,
    Method::PUT,
    &network,
    &owner,
    OUTSIDE,
    Some(json!({ "entries": [{ "cidr": "203.0.113.0/24" }, { "cidr": "198.51.100.0/24", "note": "Home" }] })),
  )
  .await;
  assert_eq!(fixed.status, StatusCode::OK, "{}", fixed.body);
  assert_eq!(fixed.body["youAreInside"], true);
  assert_eq!(
    fixed.body["recoveryCode"],
    Value::Null,
    "the owner holds the replacement already: {}",
    fixed.body
  );
  assert_eq!(fixed.body["recoveryCodeIssued"], true);
  assert_eq!(
    from(
      &app,
      Method::GET,
      &format!("{base}/projects/web/checks"),
      &other_session,
      OUTSIDE,
      None
    )
    .await
    .status,
    StatusCode::OK
  );
  let actions: Vec<String> =
    sqlx::query_scalar("SELECT action FROM audit_log WHERE action LIKE 'network.recovery%' ORDER BY id")
      .fetch_all(&app.state.db)
      .await
      .unwrap();
  assert_eq!(
    actions,
    vec![
      "network.recovery_code_issued",
      "network.recovery_refused",
      "network.recovery_used",
      "network.recovery_code_issued",
      "network.recovery_refused",
    ]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn no_list_is_in_force_without_a_recovery_code_an_owner_holds(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let (admin, _) = app.signup("admin@example.com", "Elsewhere").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'admin' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'admin@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let key = from(
    &app,
    Method::POST,
    &format!("/api/v1/orgs/{org}/api-keys"),
    &owner,
    INSIDE,
    Some(json!({ "name": "terraform", "role": "admin" })),
  )
  .await
  .body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let path = format!("/api/v1/orgs/{org}/network");
  let list = json!({ "entries": [{ "cidr": "203.0.113.0/24" }] });

  // An admin, or an owner's key, cannot put the first list in force.
  for (who, caller) in [("admin", &admin), ("key", &key)] {
    let saved = from(&app, Method::PUT, &path, caller, INSIDE, Some(list.clone())).await;
    assert_eq!(saved.status, StatusCode::CONFLICT, "{who}: {}", saved.body);
    assert!(
      saved.body.to_string().contains("recovery code"),
      "{who}: {}",
      saved.body
    );
  }
  let shown = from(&app, Method::GET, &path, &owner, INSIDE, None).await;
  assert_eq!(shown.body["entries"], json!([]));
  assert_eq!(shown.body["recoveryCodeIssued"], false);
  // Emptying it needs none.
  let cleared = from(&app, Method::PUT, &path, &key, INSIDE, Some(json!({ "entries": [] }))).await;
  assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);

  // Once an owner holds one, they may.
  let issued = from(
    &app,
    Method::POST,
    &format!("{path}/recovery-code"),
    &owner,
    INSIDE,
    None,
  )
  .await;
  assert_eq!(issued.status, StatusCode::CREATED, "{}", issued.body);
  for caller in [&admin, &key] {
    let saved = from(&app, Method::PUT, &path, caller, INSIDE, Some(list.clone())).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.body["recoveryCode"], Value::Null);
  }

  // A code held by someone no longer an owner is no one's way back in.
  let (second, _) = app.signup("second@example.com", "Third").await;
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role)
     SELECT o.id, u.id, 'owner' FROM organizations o, users u WHERE o.slug = $1 AND u.email = 'second@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  sqlx::query(
    "UPDATE memberships m SET role = 'admin' FROM organizations o, users u
     WHERE o.id = m.org_id AND u.id = m.user_id AND o.slug = $1 AND u.email = 'salama@example.com'",
  )
  .bind(&org)
  .execute(&app.state.db)
  .await
  .unwrap();
  let shown = from(&app, Method::GET, &path, &second, INSIDE, None).await;
  assert_eq!(shown.body["recoveryCodeIssued"], false, "{}", shown.body);
  let saved = from(&app, Method::PUT, &path, &key, INSIDE, Some(list.clone())).await;
  assert_eq!(saved.status, StatusCode::CONFLICT, "{}", saved.body);
  // The owner saving it signed in is given one with it.
  let saved = from(&app, Method::PUT, &path, &second, INSIDE, Some(list)).await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert!(saved.body["recoveryCode"].is_string(), "{}", saved.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn from_outside_the_list_a_member_sees_the_name_and_nothing_else(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let me: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let base = format!("/api/v1/orgs/{org}");
  let starts = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
  let schedule = from(
    &app,
    Method::POST,
    &format!("{base}/schedules"),
    &owner,
    INSIDE,
    Some(
      json!({ "name": "Primary", "layers": [{ "name": "Week", "startsAt": starts, "shiftMinutes": 1440,
                                                   "members": [me] }] }),
    ),
  )
  .await;
  assert_eq!(schedule.status, StatusCode::CREATED, "{}", schedule.body);
  let page = from(
    &app,
    Method::POST,
    &format!("{base}/status-pages"),
    &owner,
    INSIDE,
    Some(json!({ "title": "Acme status" })),
  )
  .await;
  assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
  let preview = format!(
    "/api/v1/public/status/{}?preview=true",
    page.body["slug"].as_str().unwrap()
  );
  let key = from(
    &app,
    Method::POST,
    &format!("{base}/api-keys"),
    &owner,
    INSIDE,
    Some(json!({ "name": "ci", "role": "viewer" })),
  )
  .await
  .body["token"]
    .as_str()
    .unwrap()
    .to_owned();
  let (staff, _) = app.signup("staff@example.com", "Operator").await;
  app.make_staff(&staff).await;
  restrict(&app, &owner, &org).await;

  // Inside, everything as before.
  let inside = from(&app, Method::GET, "/api/v1/me", &owner, INSIDE, None).await;
  assert_eq!(inside.body["organizations"][0]["slug"], org.as_str(), "{}", inside.body);
  assert_eq!(inside.body["refusedOrganizations"], json!([]));
  let shifts = from(&app, Method::GET, "/api/v1/me/shifts", &owner, INSIDE, None).await;
  assert!(!shifts.body["items"].as_array().unwrap().is_empty(), "{}", shifts.body);
  assert_eq!(
    from(&app, Method::GET, &preview, &owner, INSIDE, None).await.status,
    StatusCode::OK
  );
  assert_eq!(
    from(&app, Method::GET, &base, &staff, INSIDE, None).await.status,
    StatusCode::OK
  );

  // Outside, the organization's name and that the list refuses them.
  let outside = from(&app, Method::GET, "/api/v1/me", &owner, OUTSIDE, None).await;
  assert_eq!(outside.body["organizations"], json!([]), "{}", outside.body);
  let name = inside.body["organizations"][0]["name"].clone();
  assert_eq!(
    outside.body["refusedOrganizations"],
    json!([{ "slug": org, "name": name }])
  );
  let listed = from(&app, Method::GET, "/api/v1/orgs", &owner, OUTSIDE, None).await;
  assert_eq!(listed.body["items"], json!([]), "{}", listed.body);
  let shifts = from(&app, Method::GET, "/api/v1/me/shifts", &owner, OUTSIDE, None).await;
  assert_eq!(shifts.body["items"], json!([]), "{}", shifts.body);
  let who = from(&app, Method::GET, "/api/v1/whoami", &key, OUTSIDE, None).await;
  let refused = &who.body["organizations"][0];
  assert_eq!(refused["slug"], org.as_str());
  assert_eq!(refused["role"], Value::Null, "{}", who.body);
  assert_eq!(refused["scopes"], json!([]));
  assert!(
    refused["refused"].as_str().unwrap().contains("allowed networks"),
    "{}",
    who.body
  );
  let previewed = from(&app, Method::GET, &preview, &owner, OUTSIDE, None).await;
  assert_eq!(previewed.status, StatusCode::FORBIDDEN, "{}", previewed.body);
  // Staff look in under the same list.
  let looked = from(&app, Method::GET, &base, &staff, OUTSIDE, None).await;
  assert_eq!(looked.status, StatusCode::FORBIDDEN, "{}", looked.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn refusals_past_the_budget_are_counted_and_written_once_an_hour(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  restrict(&app, &owner, &org).await;
  let base = format!("/api/v1/orgs/{org}");
  for at in 1..=35 {
    let address = format!("198.51.100.{at}");
    let refused = from(&app, Method::GET, &base, &owner, &address, None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
  }
  assert_eq!(refusals(&app, &org).await, 30, "the hour's budget");
  // Once the hour is over, the rest are one entry.
  sqlx::query("UPDATE network_refusals_suppressed SET hour = hour - interval '1 hour'")
    .execute(&app.state.db)
    .await
    .unwrap();
  ferricheck_server::network::summarize_suppressed(&app.state)
    .await
    .unwrap();
  let summary: Vec<Value> = sqlx::query_scalar(
    "SELECT a.data FROM audit_log a JOIN organizations o ON o.id = a.org_id
     WHERE o.slug = $1 AND a.action = 'network.refusals_suppressed'",
  )
  .bind(&org)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  assert_eq!(summary.len(), 1, "{summary:?}");
  assert_eq!(summary[0]["refusals"], 5);
  ferricheck_server::network::summarize_suppressed(&app.state)
    .await
    .unwrap();
  let again: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'network.refusals_suppressed'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  assert_eq!(again, 1, "written once");
}

async fn add_owner(app: &TestApp, org: &str, email: &str) -> (String, uuid::Uuid) {
  let (cookie, _) = app.signup(email, &format!("{email} own")).await;
  let user: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role) SELECT id, $2, 'owner' FROM organizations WHERE slug = $1",
  )
  .bind(org)
  .bind(user)
  .execute(&app.state.db)
  .await
  .unwrap();
  (cookie, user)
}

/// An organization whose list is in force with one recovery code, held by
/// `holder`; `other` is a second owner holding none.
struct Stranded {
  org: String,
  holder: String,
  holder_id: uuid::Uuid,
  other: String,
  other_email: String,
}

async fn stranded(app: &TestApp, n: u32) -> Stranded {
  let domain = format!("org{n}.example");
  let (holder, org) = app.signup(&format!("holder@{domain}"), &format!("Org {n}")).await;
  enterprise(app, &org).await;
  let holder_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
    .bind(format!("holder@{domain}"))
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let other_email = format!("other@{domain}");
  let (other, _) = add_owner(app, &org, &other_email).await;
  restrict(app, &holder, &org).await;
  sqlx::query(
    "INSERT INTO org_domains (org_id, domain, token, verified_at) SELECT id, $2, 't', now() FROM organizations WHERE slug = $1",
  )
  .bind(&org)
  .bind(&domain)
  .execute(&app.state.db)
  .await
  .unwrap();
  Stranded {
    org,
    holder,
    holder_id,
    other,
    other_email,
  }
}

async fn codes_in(app: &TestApp, org: &str) -> i64 {
  sqlx::query_scalar(
    "SELECT count(*) FROM network_recovery_codes c JOIN organizations o ON o.id = c.org_id WHERE o.slug = $1",
  )
  .bind(org)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_only_code_holder_cannot_give_up_ownership_themselves(pool: PgPool) {
  let app = behind_proxy(pool);
  let at = stranded(&app, 1).await;
  let base = format!("/api/v1/orgs/{}", at.org);
  for (method, path, body) in [
    (Method::POST, format!("{base}/leave"), None),
    (
      Method::PATCH,
      format!("{base}/members/{}", at.holder_id),
      Some(json!({ "role": "admin" })),
    ),
  ] {
    let refused = from(&app, method.clone(), &path, &at.holder, INSIDE, body).await;
    assert_eq!(
      refused.status,
      StatusCode::CONFLICT,
      "{method} {path}: {}",
      refused.body
    );
    assert!(refused.body.to_string().contains("recovery code"), "{}", refused.body);
  }
  assert_eq!(codes_in(&app, &at.org).await, 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn taking_away_the_only_code_holder_goes_through_and_tells_the_other_owners(pool: PgPool) {
  let app = behind_proxy(pool);
  for (n, path) in ["demote", "remove", "deactivate", "delete"].into_iter().enumerate() {
    let at = stranded(&app, u32::try_from(n).unwrap() + 10).await;
    let base = format!("/api/v1/orgs/{}", at.org);
    let shown = from(&app, Method::GET, &base, &at.other, INSIDE, None).await;
    assert_eq!(shown.body["networkNeedsRecoveryCode"], false, "{}", shown.body);
    let done = match path {
      "demote" => {
        from(
          &app,
          Method::PATCH,
          &format!("{base}/members/{}", at.holder_id),
          &at.other,
          INSIDE,
          Some(json!({ "role": "admin" })),
        )
        .await
      },
      "remove" => {
        from(
          &app,
          Method::DELETE,
          &format!("{base}/members/{}", at.holder_id),
          &at.other,
          INSIDE,
          None,
        )
        .await
      },
      scim => {
        let token = from(
          &app,
          Method::POST,
          &format!("{base}/scim-tokens"),
          &at.other,
          INSIDE,
          Some(json!({ "name": "Okta" })),
        )
        .await
        .body["secret"]
          .as_str()
          .unwrap()
          .to_owned();
        let bearer = format!("Bearer {token}");
        let (method, body) = if scim == "deactivate" {
          (
            Method::PATCH,
            Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                         "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
          )
        } else {
          (Method::DELETE, None)
        };
        app
          .request_with(
            method,
            &format!("/scim/v2/Users/{}", at.holder_id),
            None,
            body,
            &[("authorization", bearer.as_str()), ("x-forwarded-for", INSIDE)],
          )
          .await
      },
    };
    assert!(done.status.is_success(), "{path}: {} {}", done.status, done.body);
    assert_eq!(codes_in(&app, &at.org).await, 0, "{path}: the leaver's code is gone");
    let (audited, told): (i64, i64) = sqlx::query_as(
      "SELECT (SELECT count(*) FROM audit_log a JOIN organizations o ON o.id = a.org_id
               WHERE o.slug = $1 AND a.action = 'network.recovery_code_lost'),
              (SELECT count(*) FROM mail_outbox WHERE kind = 'security' AND recipient = $2)",
    )
    .bind(&at.org)
    .bind(&at.other_email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!((audited, told), (1, 1), "{path}: audited and the other owner told");
    let shown = from(&app, Method::GET, &base, &at.other, INSIDE, None).await;
    assert_eq!(shown.body["networkNeedsRecoveryCode"], true, "{path}: {}", shown.body);
    let network = from(&app, Method::GET, &format!("{base}/network"), &at.other, INSIDE, None).await;
    assert_eq!(network.body["recoveryCodeIssued"], false, "{}", network.body);

    if path == "demote" {
      // The notice stands until an owner takes a code.
      let taken = from(
        &app,
        Method::POST,
        &format!("{base}/network/recovery-code"),
        &at.other,
        INSIDE,
        None,
      )
      .await;
      assert_eq!(taken.status, StatusCode::CREATED, "{}", taken.body);
      let shown = from(&app, Method::GET, &base, &at.other, INSIDE, None).await;
      assert_eq!(shown.body["networkNeedsRecoveryCode"], false, "{}", shown.body);
    }
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_owner_redeems_only_their_own_recovery_code(pool: PgPool) {
  let app = behind_proxy(pool);
  let at = stranded(&app, 20).await;
  let base = format!("/api/v1/orgs/{}", at.org);
  // `stranded` saved the list as the holder; read the holder's code anew.
  let holders = from(
    &app,
    Method::POST,
    &format!("{base}/network/recovery-code"),
    &at.holder,
    INSIDE,
    None,
  )
  .await;
  let code = holders.body["code"].as_str().unwrap().to_owned();
  let others = from(
    &app,
    Method::POST,
    &format!("{base}/network/recovery-code"),
    &at.other,
    INSIDE,
    None,
  )
  .await;
  assert_eq!(others.status, StatusCode::CREATED, "{}", others.body);
  let recover = format!("{base}/network/recover");
  let refused = from(
    &app,
    Method::POST,
    &recover,
    &at.other,
    OUTSIDE,
    Some(json!({ "code": code })),
  )
  .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  assert_eq!(codes_in(&app, &at.org).await, 2, "another owner's code is not spent");
  let redeemed = from(
    &app,
    Method::POST,
    &recover,
    &at.holder,
    OUTSIDE,
    Some(json!({ "code": code })),
  )
  .await;
  assert_eq!(redeemed.status, StatusCode::CREATED, "{}", redeemed.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn two_owners_taking_each_other_s_ownership_at_once_leave_one(pool: PgPool) {
  let app = behind_proxy(pool);
  for n in 0..10_u32 {
    let (first, org) = app.signup(&format!("first{n}@example.com"), &format!("Race {n}")).await;
    let ids: Vec<uuid::Uuid> = {
      let (second, second_id) = add_owner(&app, &org, &format!("second{n}@example.com")).await;
      let first_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(format!("first{n}@example.com"))
        .fetch_one(&app.state.db)
        .await
        .unwrap();
      let base = format!("/api/v1/orgs/{org}");
      let demote = |by: String, whom: uuid::Uuid| {
        let (app, path) = (&app, format!("{base}/members/{whom}"));
        async move { from(app, Method::PATCH, &path, &by, INSIDE, Some(json!({ "role": "admin" }))).await }
      };
      let leave = |by: String| {
        let (app, path) = (&app, format!("{base}/leave"));
        async move { from(app, Method::POST, &path, &by, INSIDE, None).await }
      };
      // Even runs demote each other; odd runs one owner demotes the other
      // while leaving. Either way exactly one of the two goes through.
      let (a, b) = if n % 2 == 0 {
        tokio::join!(demote(first.clone(), second_id), demote(second.clone(), first_id))
      } else {
        tokio::join!(demote(first.clone(), second_id), leave(first.clone()))
      };
      assert!(
        a.status.is_success() != b.status.is_success(),
        "{} {}",
        a.status,
        b.status
      );
      vec![first_id, second_id]
    };
    let owners: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM memberships m JOIN organizations o ON o.id = m.org_id
       WHERE o.slug = $1 AND m.role = 'owner' AND m.user_id = ANY($2)",
    )
    .bind(&org)
    .bind(&ids)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(owners, 1, "run {n} left {owners} owners");
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_calendar_feed_carries_an_allowlisted_organization_only_if_made_inside_its_list(pool: PgPool) {
  let app = behind_proxy(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let me: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = 'salama@example.com'")
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  let starts = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
  let schedule = from(
    &app,
    Method::POST,
    &format!("/api/v1/orgs/{org}/schedules"),
    &owner,
    INSIDE,
    Some(
      json!({ "name": "Allowlisted rota", "layers": [{ "name": "Week", "startsAt": starts, "shiftMinutes": 1440,
                                                          "members": [me] }] }),
    ),
  )
  .await;
  assert_eq!(schedule.status, StatusCode::CREATED, "{}", schedule.body);
  restrict(&app, &owner, &org).await;
  let feed = |url: String| {
    let app = &app;
    async move {
      let path = url
        .split_once("/api/v1/")
        .map(|(_, rest)| format!("/api/v1/{rest}"))
        .unwrap();
      // Calendar servers read it from anywhere: its own address decides nothing.
      let (status, _, body) = app.raw(&path, "", None).await;
      assert_eq!(status, StatusCode::OK);
      String::from_utf8(body.to_vec()).unwrap()
    }
  };
  let minted = |address: &'static str| {
    let (app, owner) = (&app, owner.clone());
    async move {
      let made = from(app, Method::POST, "/api/v1/me/calendar-token", &owner, address, None).await;
      assert_eq!(made.status, StatusCode::OK, "{}", made.body);
      made.body["url"].as_str().unwrap().to_owned()
    }
  };
  let outside = feed(minted(OUTSIDE).await).await;
  assert!(
    !outside.contains("Allowlisted rota"),
    "a feed made outside the list carries its shifts"
  );
  let inside = feed(minted(INSIDE).await).await;
  assert!(inside.contains("Allowlisted rota"), "{inside}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_owner_leaving_while_being_taken_away_never_deadlocks(pool: PgPool) {
  let app = TestApp::with(pool, |config| {
    config.trust_proxy = true;
    config.auth_attempts = 1_000;
  });
  for n in 0..24_u32 {
    let at = stranded(&app, 100 + n).await;
    let (third, _) = add_owner(&app, &at.org, &format!("third@org{}.example", 100 + n)).await;
    let base = format!("/api/v1/orgs/{}", at.org);
    let scim = if n % 3 == 2 {
      let token = from(
        &app,
        Method::POST,
        &format!("{base}/scim-tokens"),
        &third,
        INSIDE,
        Some(json!({ "name": "Okta" })),
      )
      .await
      .body["secret"]
        .as_str()
        .unwrap()
        .to_owned();
      Some(format!("Bearer {token}"))
    } else {
      None
    };
    let taking = async {
      match n % 3 {
        0 => {
          from(
            &app,
            Method::DELETE,
            &format!("{base}/members/{}", at.holder_id),
            &at.other,
            INSIDE,
            None,
          )
          .await
        },
        1 => {
          from(
            &app,
            Method::PATCH,
            &format!("{base}/members/{}", at.holder_id),
            &at.other,
            INSIDE,
            Some(json!({ "role": "admin" })),
          )
          .await
        },
        _ => {
          app
            .request_with(
              Method::PATCH,
              &format!("/scim/v2/Users/{}", at.holder_id),
              None,
              Some(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                           "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
              &[("authorization", scim.as_deref().unwrap()), ("x-forwarded-for", INSIDE)],
            )
            .await
        },
      }
    };
    let leave = format!("{base}/leave");
    let leaving = from(&app, Method::POST, &leave, &at.holder, INSIDE, None);
    let (taken, left) = tokio::join!(taking, leaving);
    for (what, reply) in [("taking away", &taken), ("leaving", &left)] {
      assert!(
        !reply.status.is_server_error(),
        "round {n}, {what}: {} {}",
        reply.status,
        reply.body
      );
    }
  }
}
