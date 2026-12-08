#![cfg(test)]
//! A project's setup guide: each step done because the thing exists,
//! whoever made it, and only the steps the caller may act on.

mod common;

use axum::http::{Method, StatusCode};
use common::{PROJECT, TestApp};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// The control plane's own location, which every database has.
const PUBLIC_LOCATION: &str = "00000000-0000-0000-0000-000000000001";

async fn steps(app: &TestApp, auth: &str, org: &str) -> Value {
  let setup = app
    .get(&format!("/api/v1/orgs/{org}/projects/{PROJECT}/setup"), auth)
    .await;
  assert_eq!(setup.status, StatusCode::OK, "{}", setup.body);
  setup.body
}

fn done(setup: &Value) -> Vec<(String, bool)> {
  setup["steps"]
    .as_array()
    .unwrap()
    .iter()
    .map(|item| {
      (
        item["step"].as_str().unwrap().to_owned(),
        item["done"].as_bool().unwrap(),
      )
    })
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn every_step_is_done_by_what_exists(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let base = format!("/api/v1/orgs/{org}");
  let fresh = steps(&app, &cookie, &org).await;
  assert_eq!(
    done(&fresh),
    [
      ("monitor".to_owned(), false),
      ("watchItRun".to_owned(), false),
      ("hearWhenItFails".to_owned(), false),
      ("inviteYourTeam".to_owned(), false),
      ("connectCiOrAnAgent".to_owned(), false),
      ("giveAnAgentABrowser".to_owned(), false),
    ]
  );
  assert_eq!(fresh["dismissedAt"], Value::Null);

  // A check made with an API key, not the web app, completes the first step
  // and, being an API key's, the last.
  let key = app
    .post(
      &format!("{base}/api-keys"),
      &cookie,
      json!({ "name": "ci", "role": "member" }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let token = key.body["token"].as_str().unwrap().to_owned();
  let check = app
    .request(
      Method::POST,
      &format!("{base}/projects/{PROJECT}/checks"),
      Some(&token),
      Some(json!({ "name": "Ping", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 60 })),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let check_id: Uuid = check.body["id"].as_str().unwrap().parse().unwrap();
  let after = done(&steps(&app, &cookie, &org).await);
  assert!(after.contains(&("monitor".to_owned(), true)), "{after:?}");
  assert!(after.contains(&("connectCiOrAnAgent".to_owned(), true)), "{after:?}");
  assert!(after.contains(&("watchItRun".to_owned(), false)), "{after:?}");

  let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = $1")
    .bind(&org)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  // A heartbeat's run, at the control plane, with the hourly rollup
  // recording writes beside it.
  let run = |status: &'static str| {
    sqlx::query(
      "WITH r AS (
         INSERT INTO runs (org_id, check_id, location_id, trigger, status, started_at, duration_ms)
         VALUES ($1, $2, '00000000-0000-0000-0000-000000000001', 'schedule', $3, now(), 1)
         RETURNING check_id, location_id, started_at, status
       )
       INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram)
       SELECT check_id, location_id, date_trunc('hour', started_at), 1, (status = 'failed')::int, 0, 1,
              ARRAY[1] || array_fill(0, ARRAY[24])
       FROM r
       ON CONFLICT (check_id, hour, location_id) DO UPDATE SET runs = check_stats_hourly.runs + 1,
         failures = check_stats_hourly.failures + EXCLUDED.failures, duration_sum = check_stats_hourly.duration_sum + 1,
         histogram = int_array_add(check_stats_hourly.histogram, EXCLUDED.histogram)",
    )
    .bind(org_id)
    .bind(check_id)
    .bind(status)
    .execute(&app.state.db)
  };
  run("failed").await.unwrap();
  assert!(
    done(&steps(&app, &cookie, &org).await).contains(&("watchItRun".to_owned(), false)),
    "a failed run is not it"
  );
  run("passed").await.unwrap();

  let channel = app
    .post(
      &format!("{base}/channels"),
      &cookie,
      json!({ "name": "Deploy hook", "config": { "kind": "webhook", "url": "https://example.com/hook" } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let invited = app
    .post(
      &format!("{base}/invitations"),
      &cookie,
      json!({ "email": "ana@example.com", "role": "member" }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  let left: Vec<_> = done(&steps(&app, &cookie, &org).await)
    .into_iter()
    .filter(|(_, done)| !done)
    .collect();
  assert_eq!(left, [("giveAnAgentABrowser".to_owned(), false)]);

  // A session someone watches is not an agent's, and an agent's that never
  // got a browser was not opened.
  let session = |kind: &'static str, started: bool| {
    let pool = app.state.db.clone();
    let org = org.clone();
    async move {
      sqlx::query(
        "INSERT INTO browser_sessions (org_id, project_id, location_id, kind, max_seconds, idle_seconds, started_at)
         SELECT p.org_id, p.id, $3, $4, 600, 300, CASE WHEN $5 THEN now() END FROM projects p
         WHERE p.org_id = (SELECT id FROM organizations WHERE slug = $1) AND p.slug = $2",
      )
      .bind(&org)
      .bind(PROJECT)
      .bind(PUBLIC_LOCATION.parse::<Uuid>().unwrap())
      .bind(kind)
      .bind(started)
      .execute(&pool)
      .await
      .unwrap();
    }
  };
  session("ferridriver", true).await;
  session("cdp", false).await;
  assert!(
    done(&steps(&app, &cookie, &org).await).contains(&("giveAnAgentABrowser".to_owned(), false)),
    "neither is an agent's browser"
  );
  session("mcp", true).await;
  assert!(done(&steps(&app, &cookie, &org).await).iter().all(|(_, done)| *done));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_guide_offers_only_what_the_caller_may_do_and_hides_for_them_alone(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let (viewer, _) = app.signup("vera@example.com", "Vera's own").await;
  let (member, _) = app.signup("mia@example.com", "Mia's own").await;
  for (email, role) in [("vera@example.com", "viewer"), ("mia@example.com", "member")] {
    sqlx::query(
      "INSERT INTO memberships (org_id, user_id, role)
       SELECT o.id, u.id, $3 FROM organizations o, users u WHERE o.slug = $1 AND u.email = $2",
    )
    .bind(&org)
    .bind(email)
    .bind(role)
    .execute(&app.state.db)
    .await
    .unwrap();
  }
  let names = |setup: &Value| -> Vec<String> { done(setup).into_iter().map(|(step, _)| step).collect() };
  assert!(
    names(&steps(&app, &viewer, &org).await).is_empty(),
    "a viewer gets no guide"
  );
  assert_eq!(
    names(&steps(&app, &member, &org).await),
    ["monitor", "watchItRun", "connectCiOrAnAgent", "giveAnAgentABrowser"],
    "a member manages no members or channels"
  );

  let path = format!("/api/v1/orgs/{org}/projects/{PROJECT}/setup/dismissal");
  let dismissed = app.request(Method::PUT, &path, Some(&owner), None).await;
  assert_eq!(dismissed.status, StatusCode::NO_CONTENT, "{}", dismissed.body);
  assert!(steps(&app, &owner, &org).await["dismissedAt"].is_string());
  assert_eq!(
    steps(&app, &member, &org).await["dismissedAt"],
    Value::Null,
    "another person still sees it"
  );
  let reopened = app.request(Method::DELETE, &path, Some(&owner), None).await;
  assert_eq!(reopened.status, StatusCode::NO_CONTENT);
  assert_eq!(steps(&app, &owner, &org).await["dismissedAt"], Value::Null);
}

/// An agent asked to set a project up reads what is left through MCP.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn an_agent_reads_what_is_left_to_set_up(pool: PgPool) {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &cookie,
      json!({ "name": "agent", "role": "admin" }),
    )
    .await;
  let key = key.body["token"].as_str().unwrap().to_owned();
  let request = http::Request::builder()
    .method("POST")
    .uri("/mcp")
    .header("host", "ferricheck.example.com")
    .header("authorization", format!("Bearer {key}"))
    .header("content-type", "application/json")
    .header("accept", "application/json, text/event-stream")
    .header("mcp-protocol-version", "2025-06-18")
    .body(axum::body::Body::from(
      json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
              "params": { "name": "get_project_setup", "arguments": { "project": PROJECT } } })
      .to_string(),
    ))
    .unwrap();
  let response = tower::ServiceExt::oneshot(app.router.clone(), request).await.unwrap();
  let bytes = http_body_util::BodyExt::collect(response.into_body())
    .await
    .unwrap()
    .to_bytes();
  let text = String::from_utf8_lossy(&bytes);
  let message: Value = text
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .find(|message| message.get("result").is_some())
    .unwrap_or_else(|| serde_json::from_str(&text).unwrap());
  let setup = &message["result"]["structuredContent"];
  assert_eq!(setup["steps"][0]["step"], "monitor", "{text}");
  assert_eq!(setup["steps"][0]["done"], false, "{text}");
  assert_eq!(
    setup["steps"].as_array().unwrap().len(),
    6,
    "an admin key may act on every step: {text}"
  );
}

/// The operator's organization, made when the control plane starts: once
/// whatever the number of replicas or restarts, on Enterprise with its
/// platform project and no member. Signing up, the first account included,
/// gives neither staff nor a place in it; only a grant on the host does,
/// to a verified address, audited and revocable. The declared operator key
/// reaches it, and no other organization may claim that key.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_operators_organization_is_made_at_start_and_granted_only_explicitly(pool: PgPool) {
  use ferricheck_core::Role;
  use ferricheck_server::engine::operator::{Change, Mailer, bootstrap, grant, revoke};
  let key = ferricheck_server::crypto::new_token("fck");
  let app = TestApp::with(pool.clone(), |config| {
    config.operator_org = Some("ops".to_owned());
    config.operator_api_key = Some(key.clone());
  });
  let config = app.state.config.clone();
  let (first, second) = tokio::join!(bootstrap(&pool, &config), bootstrap(&pool, &config));
  first.unwrap();
  second.unwrap();
  bootstrap(&pool, &config).await.unwrap();
  let org = sqlx::query!(
    r#"SELECT coalesce(b.plan, 'free') AS "plan!",
              (SELECT count(*) FROM projects p WHERE p.org_id = o.id AND p.slug = 'platform') AS "platform!",
              (SELECT count(*) FROM api_keys k WHERE k.org_id = o.id) AS "keys!",
              (SELECT count(*) FROM memberships m WHERE m.org_id = o.id) AS "members!"
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.slug = 'ops'"#
  )
  .fetch_all(&pool)
  .await
  .unwrap();
  assert_eq!(org.len(), 1, "one organization, however many starts");
  assert_eq!(
    (org[0].plan.as_str(), org[0].platform, org[0].keys, org[0].members),
    ("enterprise", 1, 1, 0)
  );

  let (cookie, _) = app.signup("salama@example.com", "Acme").await;
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["user"]["isStaff"], false, "{}", me.body);
  let slugs: Vec<&str> = me.body["organizations"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(|org| org["slug"].as_str())
    .collect();
  assert_eq!(slugs, ["acme"], "signing up gives no place in ops");

  let owner = Change {
    staff: true,
    role: Some(Role::Owner),
  };
  let mailer = Mailer {
    crypto: &app.state.crypto,
    public_url: &app.state.config.public_url,
  };
  let unverified = grant(&pool, mailer, "ops", "salama@example.com", owner)
    .await
    .unwrap_err();
  assert!(unverified.to_string().contains("has not verified"), "{unverified}");
  sqlx::query!("UPDATE users SET email_verified_at = now() WHERE email = 'salama@example.com'")
    .execute(&pool)
    .await
    .unwrap();
  let granted = grant(&pool, mailer, "ops", "salama@example.com", owner).await.unwrap();
  assert!(granted.staff);
  assert_eq!(granted.role.as_deref(), Some("owner"));
  // Granting another role goes through the owner checks every demotion does.
  let admin = Change {
    staff: false,
    role: Some(Role::Admin),
  };
  let demoted = grant(&pool, mailer, "ops", "salama@example.com", admin)
    .await
    .unwrap_err();
  assert!(demoted.to_string().contains("at least one owner"), "{demoted}");
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["user"]["isStaff"], true, "{}", me.body);
  let audited: Vec<(String, String)> = sqlx::query!(
    r#"SELECT action, data->>'by' AS "by!" FROM audit_log a JOIN organizations o ON o.id = a.org_id
       WHERE o.slug = 'ops' AND action IN ('staff.granted', 'member.joined', 'staff.revoked', 'member.removed')
       ORDER BY a.id"#
  )
  .fetch_all(&pool)
  .await
  .unwrap()
  .into_iter()
  .map(|row| (row.action, row.by))
  .collect();
  assert_eq!(
    audited,
    [
      ("staff.granted".to_owned(), "ferricheck-server operator".to_owned()),
      ("member.joined".to_owned(), "ferricheck-server operator".to_owned())
    ]
  );

  let revoked = revoke(&pool, mailer, "ops", "salama@example.com", owner).await.unwrap();
  assert!(!revoked.staff);
  assert_eq!(revoked.role, None);
  let me = app.get("/api/v1/me", &cookie).await;
  assert_eq!(me.body["user"]["isStaff"], false, "staff ends at the next request");

  let platform = app.get("/api/v1/orgs/ops/projects/platform/checks", &key).await;
  assert_eq!(platform.status, StatusCode::OK, "{}", platform.body);

  let mut elsewhere = config.clone();
  elsewhere.operator_org = Some("acme".to_owned());
  let refused = bootstrap(&pool, &elsewhere).await.unwrap_err();
  assert!(refused.to_string().contains("another organization"), "{refused}");
}
