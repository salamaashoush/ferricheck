#![cfg(test)]

//! Custom roles: what a holder may do is exactly what the role names, on
//! every surface a role is assigned, nobody hands out more than they hold,
//! a change applies to the next request on any replica, and a role in use
//! goes only with a replacement.

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use ferricheck_core::{ProjectRole, Role};
use ferricheck_server::access::{OrgAction, OrgActions, ProjectAction, ProjectActions};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

async fn enterprise(app: &TestApp, org: &str) {
  sqlx::query("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1")
    .bind(org)
    .execute(&app.state.db)
    .await
    .unwrap();
}

/// Someone with an organization of their own, added to `org` as a viewer.
async fn join(app: &TestApp, org: &str, email: &str) -> (String, Uuid) {
  let (cookie, _) = app.signup(email, &format!("{email} own")).await;
  let user: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO memberships (org_id, user_id, role) SELECT id, $2, 'viewer' FROM organizations WHERE slug = $1",
  )
  .bind(org)
  .bind(user)
  .execute(&app.state.db)
  .await
  .unwrap();
  (cookie, user)
}

async fn role(app: &TestApp, cookie: &str, org: &str, body: Value) -> String {
  let made = app.post(&format!("/api/v1/orgs/{org}/roles"), cookie, body).await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  made.body["id"].as_str().unwrap().to_owned()
}

async fn assign(app: &TestApp, cookie: &str, org: &str, user: Uuid, custom: &str) -> StatusCode {
  app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/members/{user}"),
      Some(cookie),
      Some(json!({ "customRoleId": custom })),
    )
    .await
    .status
}

fn names(value: &Value) -> Vec<String> {
  value
    .as_array()
    .unwrap()
    .iter()
    .map(|name| name.as_str().unwrap().to_owned())
    .collect()
}

async fn check(app: &TestApp, cookie: &str, org: &str) -> String {
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      cookie,
      json!({ "name": "Health", "kind": "heartbeat", "config": { "periodSeconds": 3600 }, "intervalSeconds": 300 }),
    )
    .await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  made.body["id"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_holder_may_take_exactly_the_actions_the_role_names(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let id = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Responder", "description": "Answers pages", "base": "viewer",
            "orgActions": ["audit.read", "status_reports.post"],
            "projectActions": ["checks.run", "incidents.respond"] }),
  )
  .await;
  let (holder, user) = join(&app, &org, "responder@example.com").await;
  assert_eq!(assign(&app, &owner, &org, user, &id).await, StatusCode::NO_CONTENT);

  // `can` comes from the checks every handler makes, so it lists exactly
  // what the holder is allowed and leaves out each action the role lacks.
  let granted_org = OrgActions::for_role(Role::Viewer, true)
    .union(OrgActions::of(&[OrgAction::AuditRead, OrgAction::StatusReportsPost]));
  let me = app.get(&format!("/api/v1/orgs/{org}"), &holder).await;
  assert_eq!(me.status, StatusCode::OK, "{}", me.body);
  assert_eq!(names(&me.body["can"]), granted_org.names());
  for action in OrgAction::ALL {
    assert_eq!(
      names(&me.body["can"]).contains(&action.as_str().to_owned()),
      granted_org.contains(*action),
      "{}",
      action.as_str()
    );
  }
  let granted_project = ProjectActions::for_role(ProjectRole::Viewer).union(ProjectActions::of(&[
    ProjectAction::ChecksRun,
    ProjectAction::IncidentsRespond,
  ]));
  let project = app.get(&format!("/api/v1/orgs/{org}/projects/web"), &holder).await;
  assert_eq!(names(&project.body["can"]), granted_project.names(), "{}", project.body);
  for action in ProjectAction::ALL {
    assert_eq!(
      names(&project.body["can"]).contains(&action.as_str().to_owned()),
      granted_project.contains(*action),
      "{}",
      action.as_str()
    );
  }

  // And the routes behind them agree.
  let health = check(&app, &owner, &org).await;
  let audit = app.get(&format!("/api/v1/orgs/{org}/audit"), &holder).await;
  assert_eq!(audit.status, StatusCode::OK, "{}", audit.body);
  let opened = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/incidents"),
      &holder,
      json!({ "title": "Checkout is slow" }),
    )
    .await;
  assert_eq!(opened.status, StatusCode::CREATED, "{}", opened.body);
  for (method, path, body) in [
    (
      Method::POST,
      "/projects/web/checks",
      json!({ "name": "Other", "kind": "heartbeat",
      "config": { "periodSeconds": 3600 }, "intervalSeconds": 300 }),
    ),
    (Method::DELETE, &*format!("/projects/web/checks/{health}"), json!({})),
    (Method::POST, "/api-keys", json!({ "name": "ci", "role": "viewer" })),
    (
      Method::POST,
      "/invitations",
      json!({ "email": "x@example.com", "role": "viewer" }),
    ),
    (Method::POST, "/roles", json!({ "name": "More", "base": "viewer" })),
    (Method::PATCH, "", json!({ "name": "Renamed" })),
    (
      Method::POST,
      "/projects/web/variables",
      json!({ "kind": "plain", "name": "A", "value": "b" }),
    ),
    (Method::PUT, "/network", json!({ "entries": [] })),
  ] {
    let answer = app
      .request(
        method.clone(),
        &format!("/api/v1/orgs/{org}{path}"),
        Some(&holder),
        Some(body),
      )
      .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {path}: {}", answer.body);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn nobody_hands_out_or_edits_a_role_beyond_their_own(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let manager = role(
    &app,
    &owner,
    &org,
    json!({ "name": "People manager", "base": "viewer", "orgActions": ["members.manage", "keys.manage"],
            "projectActions": ["checks.run", "access.edit"] }),
  )
  .await;
  let wider = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Editor", "base": "viewer", "projectActions": ["checks.edit"] }),
  )
  .await;
  let (holder, user) = join(&app, &org, "people@example.com").await;
  assert_eq!(assign(&app, &owner, &org, user, &manager).await, StatusCode::NO_CONTENT);
  let (_, other) = join(&app, &org, "dev@example.com").await;

  // A role they could hold is theirs to hand out; one beyond it is not.
  assert_eq!(
    assign(&app, &holder, &org, other, &manager).await,
    StatusCode::NO_CONTENT
  );
  assert_eq!(assign(&app, &holder, &org, other, &wider).await, StatusCode::FORBIDDEN);
  let promote = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/members/{other}"),
      Some(&holder),
      Some(json!({ "role": "admin" })),
    )
    .await;
  assert_eq!(promote.status, StatusCode::FORBIDDEN, "{}", promote.body);
  for body in [
    json!({ "email": "a@example.com", "role": "member" }),
    json!({ "email": "a@example.com", "customRoleId": wider }),
    json!({ "email": "a@example.com", "role": "viewer", "projects": [{ "projectId": app.project(&owner, &org).await,
             "role": "admin" }] }),
  ] {
    let invited = app
      .post(&format!("/api/v1/orgs/{org}/invitations"), &holder, body.clone())
      .await;
    assert_eq!(invited.status, StatusCode::FORBIDDEN, "{body}: {}", invited.body);
  }
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &holder,
      json!({ "email": "a@example.com", "customRoleId": manager }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  assert_eq!(invited.body["customRoleId"], manager.as_str());

  // Keys hold no more than their maker.
  for body in [
    json!({ "name": "wide", "customRoleId": wider }),
    json!({ "name": "member", "role": "member" }),
    json!({ "name": "scoped", "scopes": ["checks:write"] }),
  ] {
    let key = app
      .post(&format!("/api/v1/orgs/{org}/api-keys"), &holder, body.clone())
      .await;
    assert_eq!(key.status, StatusCode::FORBIDDEN, "{body}: {}", key.body);
  }
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &holder,
      json!({ "name": "runner", "customRoleId": manager }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);

  // In a project, access.edit hands out what the holder has there and no
  // more.
  for body in [
    json!({ "userId": other, "role": "admin" }),
    json!({ "userId": other, "customRoleId": wider }),
  ] {
    let set = app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{org}/projects/web/members"),
        Some(&holder),
        Some(body.clone()),
      )
      .await;
    assert_eq!(set.status, StatusCode::FORBIDDEN, "{body}: {}", set.body);
  }
  let set = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/projects/web/members"),
      Some(&holder),
      Some(json!({ "userId": other, "role": "viewer" })),
    )
    .await;
  assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.body);

  // Editing a role cannot raise its holders above the editor.
  let raise = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/roles/{manager}"),
      Some(&holder),
      Some(json!({ "orgActions": ["members.manage", "keys.manage", "billing.manage"] })),
    )
    .await;
  assert_eq!(raise.status, StatusCode::FORBIDDEN, "{}", raise.body);
  let narrow = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/roles/{manager}"),
      Some(&holder),
      Some(json!({ "projectActions": ["checks.run"] })),
    )
    .await;
  assert_eq!(narrow.status, StatusCode::OK, "{}", narrow.body);
  // Owning the organization stays with its owners.
  let owning = app
    .post(
      &format!("/api/v1/orgs/{org}/roles"),
      &owner,
      json!({ "name": "Co-owner", "base": "viewer", "orgActions": ["owners.manage"] }),
    )
    .await;
  assert_eq!(owning.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", owning.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn removing_an_action_applies_to_the_next_request_on_every_replica(pool: PgPool) {
  let one = TestApp::new(pool.clone());
  let two = TestApp::new(pool);
  let (owner, org) = one.signup("salama@example.com", "Acme").await;
  enterprise(&one, &org).await;
  let id = role(
    &one,
    &owner,
    &org,
    json!({ "name": "Runner", "base": "viewer", "projectActions": ["checks.run"] }),
  )
  .await;
  let (holder, user) = join(&one, &org, "ops@example.com").await;
  assert_eq!(assign(&one, &owner, &org, user, &id).await, StatusCode::NO_CONTENT);
  let health = check(&one, &owner, &org).await;
  let key = one
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "ci", "customRoleId": id }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let token = key.body["token"].as_str().unwrap().to_owned();
  let run = format!("/api/v1/orgs/{org}/projects/web/checks/{health}/run");
  for (app, credential) in [(&one, &holder), (&two, &token)] {
    let ran = app.post(&run, credential, json!({})).await;
    assert!(
      ran.status != StatusCode::FORBIDDEN && ran.status != StatusCode::NOT_FOUND,
      "{}",
      ran.body
    );
  }
  let edited = one
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/roles/{id}"),
      Some(&owner),
      Some(json!({ "projectActions": [] })),
    )
    .await;
  assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
  for (app, credential) in [(&two, &holder), (&two, &token), (&one, &holder)] {
    let ran = app.post(&run, credential, json!({})).await;
    assert_eq!(ran.status, StatusCode::FORBIDDEN, "{}", ran.body);
  }
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_role_in_use_goes_only_with_a_replacement(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let id = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Runner", "base": "guest", "projectActions": ["checks.run"] }),
  )
  .await;
  let next = role(&app, &owner, &org, json!({ "name": "Reader", "base": "viewer" })).await;
  let (_, user) = join(&app, &org, "ops@example.com").await;
  assert_eq!(assign(&app, &owner, &org, user, &id).await, StatusCode::NO_CONTENT);
  let project = app.project(&owner, &org).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "ci", "role": "guest", "projects": [{ "projectId": project, "role": "viewer", "customRoleId": id }] }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let group = app
    .post(
      &format!("/api/v1/orgs/{org}/group-roles"),
      &owner,
      json!({ "groupName": "oncall", "customRoleId": id }),
    )
    .await;
  assert_eq!(group.status, StatusCode::CREATED, "{}", group.body);
  let listed = app.get(&format!("/api/v1/orgs/{org}/roles/{id}"), &owner).await;
  assert_eq!(listed.body["holders"]["members"], 1, "{}", listed.body);
  assert_eq!(listed.body["holders"]["groups"], 1);
  assert_eq!(listed.body["holders"]["projectMembers"], 1);

  let path = format!("/api/v1/orgs/{org}/roles/{id}");
  let refused = app.request(Method::DELETE, &path, Some(&owner), None).await;
  assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
  let into_itself = app
    .request(Method::DELETE, &format!("{path}?replacement={id}"), Some(&owner), None)
    .await;
  assert_eq!(
    into_itself.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{}",
    into_itself.body
  );
  let deleted = app
    .request(
      Method::DELETE,
      &format!("{path}?replacement={next}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
  let moved = app.get(&format!("/api/v1/orgs/{org}/roles/{next}"), &owner).await;
  assert_eq!(moved.body["holders"]["members"], 1, "{}", moved.body);
  assert_eq!(moved.body["holders"]["groups"], 1);
  assert_eq!(moved.body["holders"]["projectMembers"], 1);
  let (role_now,): (String,) =
    sqlx::query_as("SELECT role FROM memberships WHERE user_id = $1 AND custom_role_id IS NOT NULL")
      .bind(user)
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(role_now, "viewer", "a holder reads as the new role's base");
  // An unused role goes at once.
  let unused = role(&app, &owner, &org, json!({ "name": "Spare", "base": "viewer" })).await;
  let gone = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/roles/{unused}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
  let audit = app
    .get(&format!("/api/v1/orgs/{org}/audit?action=role.*"), &owner)
    .await;
  let actions: Vec<&str> = audit.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|entry| entry["action"].as_str().unwrap())
    .collect();
  assert_eq!(
    actions,
    vec![
      "role.deleted",
      "role.created",
      "role.deleted",
      "role.created",
      "role.created"
    ]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn groups_and_invitations_carry_custom_roles(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let id = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Auditor", "base": "guest", "orgActions": ["audit.read"] }),
  )
  .await;
  // A group mapped to the role gives its actions to whoever the provider
  // last said is in it, on each request.
  let (member, user) = join(&app, &org, "ops@example.com").await;
  let audit = format!("/api/v1/orgs/{org}/audit");
  assert_eq!(app.get(&audit, &member).await.status, StatusCode::FORBIDDEN);
  let mapped = app
    .post(
      &format!("/api/v1/orgs/{org}/group-roles"),
      &owner,
      json!({ "groupName": "auditors", "customRoleId": id }),
    )
    .await;
  assert_eq!(mapped.status, StatusCode::CREATED, "{}", mapped.body);
  sqlx::query(
    "INSERT INTO sso_identities (org_id, subject, user_id, email, groups)
     SELECT id, 'ops', $2, 'ops@example.com', '{auditors}' FROM organizations WHERE slug = $1",
  )
  .bind(&org)
  .bind(user)
  .execute(&app.state.db)
  .await
  .unwrap();
  assert_eq!(app.get(&audit, &member).await.status, StatusCode::OK);

  // An invitation to the role makes a member holding it.
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "auditor@example.com", "customRoleId": id }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  assert_eq!(invited.body["role"], "guest");
  assert_eq!(invited.body["customRoleId"], id.as_str());
  sqlx::query("UPDATE invitations SET token_hash = $1 WHERE email = 'auditor@example.com'")
    .bind(ferricheck_server::crypto::hash_token("fci_auditor"))
    .execute(&app.state.db)
    .await
    .unwrap();
  let (auditor, _) = app.signup("auditor@example.com", "Elsewhere").await;
  let accepted = app
    .post(
      "/api/v1/invitations/accept",
      &auditor,
      json!({ "token": "fci_auditor" }),
    )
    .await;
  assert_eq!(accepted.status, StatusCode::OK, "{}", accepted.body);
  assert_eq!(app.get(&audit, &auditor).await.status, StatusCode::OK);
  let members = app.get(&format!("/api/v1/orgs/{org}/members"), &owner).await;
  let joined = members.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|member| member["email"] == "auditor@example.com")
    .unwrap();
  assert_eq!(joined["customRoleId"], id.as_str(), "{}", members.body);
  assert_eq!(joined["role"], "guest");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn custom_roles_come_with_the_enterprise_plan(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  let refused = app
    .post(
      &format!("/api/v1/orgs/{org}/roles"),
      &owner,
      json!({ "name": "Responder", "base": "viewer" }),
    )
    .await;
  assert_eq!(refused.status, StatusCode::PAYMENT_REQUIRED, "{}", refused.body);
  let catalogue = app.request(Method::GET, "/api/v1/public/plans", None, None).await;
  let enterprise = catalogue.body["plans"]
    .as_array()
    .unwrap()
    .iter()
    .find(|plan| plan["id"] == "enterprise")
    .unwrap();
  assert_eq!(enterprise["limits"]["maxCustomRoles"], 50, "{}", catalogue.body);
}

/// Makes `user` a guest of `org` holding custom role `role`.
async fn hold_as_guest(app: &TestApp, org: &str, user: Uuid, role: &str) {
  sqlx::query(
    "UPDATE memberships m SET role = 'guest', custom_role_id = $3::uuid
     FROM organizations o WHERE o.id = m.org_id AND o.slug = $1 AND m.user_id = $2",
  )
  .bind(org)
  .bind(user)
  .bind(role)
  .execute(&app.state.db)
  .await
  .unwrap();
}

async fn held(app: &TestApp, org: &str, user: Uuid) -> (String, Option<Uuid>) {
  sqlx::query_as(
    "SELECT m.role, m.custom_role_id FROM memberships m JOIN organizations o ON o.id = m.org_id
     WHERE o.slug = $1 AND m.user_id = $2",
  )
  .bind(org)
  .bind(user)
  .fetch_one(&app.state.db)
  .await
  .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_guest_based_holder_lifts_nobody_to_a_viewer(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let delegate = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Delegate", "base": "guest", "orgActions": ["members.manage", "keys.manage"] }),
  )
  .await;
  let reader = role(&app, &owner, &org, json!({ "name": "Reader", "base": "viewer" })).await;
  let spare = role(&app, &owner, &org, json!({ "name": "Spare", "base": "guest" })).await;
  let (holder, me) = join(&app, &org, "delegate@example.com").await;
  hold_as_guest(&app, &org, me, &delegate).await;
  let (_, other) = join(&app, &org, "other@example.com").await;
  hold_as_guest(&app, &org, other, &spare).await;

  // Rebasing the role they hold, or making a viewer's.
  let rebased = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/roles/{delegate}"),
      Some(&holder),
      Some(json!({ "base": "viewer" })),
    )
    .await;
  assert_eq!(rebased.status, StatusCode::FORBIDDEN, "{}", rebased.body);
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/roles"),
      &holder,
      json!({ "name": "Lift", "base": "viewer" }),
    )
    .await;
  assert_eq!(made.status, StatusCode::FORBIDDEN, "{}", made.body);

  // Handing a viewer-based role to themselves, another member, an
  // invitation, a key or a group.
  for user in [me, other] {
    assert_eq!(assign(&app, &holder, &org, user, &reader).await, StatusCode::FORBIDDEN);
  }
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &holder,
      json!({ "email": "new@example.com", "customRoleId": reader }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::FORBIDDEN, "{}", invited.body);
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &holder,
      json!({ "name": "lift", "customRoleId": reader }),
    )
    .await;
  assert_eq!(key.status, StatusCode::FORBIDDEN, "{}", key.body);
  // Group mappings take sso.manage, which no custom role holds.
  let group = app
    .post(
      &format!("/api/v1/orgs/{org}/group-roles"),
      &holder,
      json!({ "groupName": "everyone", "customRoleId": reader }),
    )
    .await;
  assert_eq!(group.status, StatusCode::FORBIDDEN, "{}", group.body);

  // Or moving a deleted role's holders onto one.
  let deleted = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/roles/{spare}?replacement={reader}"),
      Some(&holder),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::FORBIDDEN, "{}", deleted.body);

  assert_eq!(
    held(&app, &org, me).await,
    ("guest".to_owned(), Some(delegate.parse().unwrap()))
  );
  assert_eq!(
    held(&app, &org, other).await,
    ("guest".to_owned(), Some(spare.parse().unwrap()))
  );
  let lifted: i64 = sqlx::query_scalar(
    "SELECT (SELECT count(*) FROM invitations WHERE custom_role_id = $1::uuid)
          + (SELECT count(*) FROM api_keys WHERE custom_role_id = $1::uuid)
          + (SELECT count(*) FROM group_roles WHERE custom_role_id = $1::uuid)",
  )
  .bind(&reader)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  assert_eq!(lifted, 0);

  // What a guest could hold is still theirs to hand out.
  assert_eq!(
    assign(&app, &holder, &org, other, &delegate).await,
    StatusCode::NO_CONTENT
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn delegated_access_edits_leave_alone_what_the_editor_could_not_give(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let editor_role = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Access editor", "base": "viewer", "projectActions": ["access.edit"] }),
  )
  .await;
  let (editor, editor_id) = join(&app, &org, "editor@example.com").await;
  assert_eq!(
    assign(&app, &owner, &org, editor_id, &editor_role).await,
    StatusCode::NO_CONTENT
  );
  let (_, admin) = join(&app, &org, "admin@example.com").await;
  let (_, reader) = join(&app, &org, "reader@example.com").await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "deploy", "role": "guest", "projects": [{ "projectId": app.project(&owner, &org).await, "role": "admin" }] }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let key_id = key.body["key"]["id"].as_str().unwrap().to_owned();
  let members = format!("/api/v1/orgs/{org}/projects/web/members");
  for body in [
    json!({ "userId": admin, "role": "admin" }),
    json!({ "groupName": "sre", "role": "admin" }),
    json!({ "userId": reader, "role": "viewer" }),
  ] {
    let set = app
      .request(Method::PUT, &members, Some(&owner), Some(body.clone()))
      .await;
    assert_eq!(set.status, StatusCode::NO_CONTENT, "{body}: {}", set.body);
  }

  // Each admin membership, a person's, a group's and a key's, stays as it
  // is: the editor could not have given it.
  for body in [
    json!({ "userId": admin, "role": "viewer" }),
    json!({ "groupName": "sre", "role": "viewer" }),
    json!({ "keyId": key_id, "role": "viewer" }),
  ] {
    let set = app
      .request(Method::PUT, &members, Some(&editor), Some(body.clone()))
      .await;
    assert_eq!(set.status, StatusCode::FORBIDDEN, "{body}: {}", set.body);
  }
  let listed: Vec<(Uuid, String)> = sqlx::query_as(
    "SELECT pm.id, pm.role FROM project_members pm JOIN projects p ON p.id = pm.project_id
     JOIN organizations o ON o.id = p.org_id WHERE o.slug = $1 AND p.slug = 'web' AND pm.role = 'admin'",
  )
  .bind(&org)
  .fetch_all(&app.state.db)
  .await
  .unwrap();
  // The owner's own, the person's, the group's and the key's.
  assert_eq!(listed.len(), 4);
  for (membership, _) in &listed {
    let removed = app
      .request(Method::DELETE, &format!("{members}/{membership}"), Some(&editor), None)
      .await;
    assert_eq!(removed.status, StatusCode::FORBIDDEN, "{}", removed.body);
  }
  // A viewer's membership is within what they give.
  let set = app
    .request(
      Method::PUT,
      &members,
      Some(&editor),
      Some(json!({ "userId": reader, "role": "viewer" })),
    )
    .await;
  assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.body);

  // In the organization, a member holding a role wider than the remover's
  // is not theirs to remove.
  let wide = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Wide", "base": "viewer", "orgActions": ["members.manage", "billing.manage"] }),
  )
  .await;
  let narrow = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Narrow", "base": "viewer", "orgActions": ["members.manage"] }),
  )
  .await;
  let (_, strong) = join(&app, &org, "strong@example.com").await;
  assert_eq!(assign(&app, &owner, &org, strong, &wide).await, StatusCode::NO_CONTENT);
  let (remover, remover_id) = join(&app, &org, "remover@example.com").await;
  assert_eq!(
    assign(&app, &owner, &org, remover_id, &narrow).await,
    StatusCode::NO_CONTENT
  );
  let removed = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/members/{strong}"),
      Some(&remover),
      None,
    )
    .await;
  assert_eq!(removed.status, StatusCode::FORBIDDEN, "{}", removed.body);
  assert_eq!(held(&app, &org, strong).await.1, Some(wide.parse().unwrap()));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_role_only_revoked_keys_and_accepted_invitations_name_is_deleted_at_once(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let id = role(&app, &owner, &org, json!({ "name": "Former", "base": "viewer" })).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "old", "customRoleId": id }),
    )
    .await;
  assert_eq!(key.status, StatusCode::CREATED, "{}", key.body);
  let revoked = app
    .request(
      Method::DELETE,
      &format!(
        "/api/v1/orgs/{org}/api-keys/{}",
        key.body["key"]["id"].as_str().unwrap()
      ),
      Some(&owner),
      None,
    )
    .await;
  assert!(revoked.status.is_success(), "{}", revoked.body);
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "joined@example.com", "customRoleId": id,
              "projects": [{ "projectId": app.project(&owner, &org).await, "role": "viewer", "customRoleId": id }] }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  sqlx::query("UPDATE invitations SET accepted_at = now() WHERE custom_role_id = $1::uuid")
    .bind(&id)
    .execute(&app.state.db)
    .await
    .unwrap();
  let shown = app.get(&format!("/api/v1/orgs/{org}/roles/{id}"), &owner).await;
  assert_eq!(shown.body["holders"]["keys"], 0, "{}", shown.body);
  assert_eq!(shown.body["holders"]["invitations"], 0, "{}", shown.body);
  let deleted = app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{org}/roles/{id}"),
      Some(&owner),
      None,
    )
    .await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn making_a_role_tells_every_replica(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
  listener
    .listen(ferricheck_server::events::EVENTS_CHANNEL)
    .await
    .unwrap();
  let id = role(&app, &owner, &org, json!({ "name": "Announced", "base": "viewer" })).await;
  let heard = tokio::time::timeout(std::time::Duration::from_secs(5), async {
    loop {
      let note = listener.recv().await.unwrap();
      if note.payload().contains(&id) {
        return note.payload().to_owned();
      }
    }
  })
  .await
  .expect("an event names the new role");
  assert!(heard.contains("access.updated"), "{heard}");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn revoking_a_key_or_an_invitation_takes_what_the_caller_could_give(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let delegate = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Delegate", "base": "guest", "orgActions": ["members.manage", "keys.manage"] }),
  )
  .await;
  let (holder, me) = join(&app, &org, "delegate@example.com").await;
  hold_as_guest(&app, &org, me, &delegate).await;
  let key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "deploy", "role": "admin" }),
    )
    .await;
  let key = key.body["key"]["id"].as_str().unwrap().to_owned();
  let project_key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &owner,
      json!({ "name": "web admin", "role": "guest", "projects": [{ "projectId": app.project(&owner, &org).await, "role": "admin" }] }),
    )
    .await;
  let project_key = project_key.body["key"]["id"].as_str().unwrap().to_owned();
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &owner,
      json!({ "email": "boss@example.com", "role": "admin" }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);
  let invitation = invited.body["id"].as_str().unwrap().to_owned();
  let guest_key = app
    .post(
      &format!("/api/v1/orgs/{org}/api-keys"),
      &holder,
      json!({ "name": "mine", "role": "guest" }),
    )
    .await;
  assert_eq!(guest_key.status, StatusCode::CREATED, "{}", guest_key.body);

  for path in [
    format!("/api/v1/orgs/{org}/api-keys/{key}"),
    format!("/api/v1/orgs/{org}/api-keys/{project_key}"),
    format!("/api/v1/orgs/{org}/invitations/{invitation}"),
  ] {
    let refused = app.request(Method::DELETE, &path, Some(&holder), None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{path}: {}", refused.body);
  }
  let live: i64 =
    sqlx::query_scalar("SELECT count(*) FROM api_keys WHERE revoked_at IS NULL AND name IN ('deploy', 'web admin')")
      .fetch_one(&app.state.db)
      .await
      .unwrap();
  assert_eq!(live, 2);
  // What they could give is theirs to take back.
  let revoked = app
    .request(
      Method::DELETE,
      &format!(
        "/api/v1/orgs/{org}/api-keys/{}",
        guest_key.body["key"]["id"].as_str().unwrap()
      ),
      Some(&holder),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn single_sign_on_stays_with_the_built_in_roles(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let made = app
    .post(
      &format!("/api/v1/orgs/{org}/roles"),
      &owner,
      json!({ "name": "Identity", "base": "viewer", "orgActions": ["sso.manage"] }),
    )
    .await;
  assert_eq!(made.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", made.body);
  // An owner's SCIM token can change owners; only an owner revokes it.
  let token = app
    .post(
      &format!("/api/v1/orgs/{org}/scim-tokens"),
      &owner,
      json!({ "name": "idp" }),
    )
    .await;
  assert_eq!(token.status, StatusCode::CREATED, "{}", token.body);
  let (admin, admin_id) = join(&app, &org, "admin@example.com").await;
  sqlx::query("UPDATE memberships SET role = 'admin' WHERE user_id = $1")
    .bind(admin_id)
    .execute(&app.state.db)
    .await
    .unwrap();
  let path = format!(
    "/api/v1/orgs/{org}/scim-tokens/{}",
    token.body["token"]["id"].as_str().unwrap()
  );
  let refused = app.request(Method::DELETE, &path, Some(&admin), None).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let revoked = app.request(Method::DELETE, &path, Some(&owner), None).await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_role_stored_with_single_sign_on_grants_none_of_it(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let id: Uuid = sqlx::query_scalar(
    "INSERT INTO org_roles (org_id, name, base, org_actions, project_actions)
     SELECT id, 'Identity', 'viewer', '{sso.manage,audit.read}', '{}' FROM organizations WHERE slug = $1 RETURNING id",
  )
  .bind(&org)
  .fetch_one(&app.state.db)
  .await
  .unwrap();
  let (holder, me) = join(&app, &org, "identity@example.com").await;
  sqlx::query("UPDATE memberships SET custom_role_id = $2 WHERE user_id = $1 AND org_id = (SELECT org_id FROM org_roles WHERE id = $2)")
    .bind(me)
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();
  let shown = app.get(&format!("/api/v1/orgs/{org}"), &holder).await;
  let can: Vec<&str> = shown.body["can"]
    .as_array()
    .unwrap()
    .iter()
    .filter_map(Value::as_str)
    .collect();
  assert!(can.contains(&"audit.read"), "{can:?}");
  assert!(!can.contains(&"sso.manage"), "{can:?}");
  assert_eq!(
    app.get(&format!("/api/v1/orgs/{org}/sso"), &holder).await.status,
    StatusCode::FORBIDDEN
  );
  let role = app.get(&format!("/api/v1/orgs/{org}/roles/{id}"), &owner).await;
  assert_eq!(role.body["orgActions"], json!(["audit.read"]), "{}", role.body);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn managing_locations_or_tunnels_by_custom_role_mints_no_keys(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let keeper = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Keeper", "base": "viewer", "orgActions": ["locations.manage"], "projectActions": ["tunnels.edit"] }),
  )
  .await;
  let (holder, me) = join(&app, &org, "keeper@example.com").await;
  assert_eq!(assign(&app, &owner, &org, me, &keeper).await, StatusCode::NO_CONTENT);

  // A location's runners are handed every secret of the checks run there.
  let location = app.new_location(&owner, &org).await;
  let keys = format!("/api/v1/orgs/{org}/locations/{location}/keys");
  let made = app.post(&keys, &owner, json!({ "name": "runners" })).await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
  let owners_key = made.body["key"]["id"].as_str().unwrap().to_owned();
  let renamed = app
    .request(
      Method::PATCH,
      &format!("/api/v1/orgs/{org}/locations/{location}"),
      Some(&holder),
      Some(json!({ "name": "Lab" })),
    )
    .await;
  assert!(
    renamed.status.is_success(),
    "managing the location is theirs: {}",
    renamed.body
  );
  let refused = app.post(&keys, &holder, json!({ "name": "mine" })).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let refused = app
    .request(Method::DELETE, &format!("{keys}/{owners_key}"), Some(&holder), None)
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);

  // A tunnel's agents see every request the project's checks send through it.
  let tunnels = format!("/api/v1/orgs/{org}/projects/web/tunnels");
  let tunnel = app
    .post(
      &tunnels,
      &owner,
      json!({ "name": "lab", "allowlist": ["localhost:3000"] }),
    )
    .await;
  assert_eq!(tunnel.status, StatusCode::CREATED, "{}", tunnel.body);
  let tunnel_keys = format!("{tunnels}/{}/keys", tunnel.body["tunnel"]["id"].as_str().unwrap());
  let first = tunnel.body["key"]["key"]["id"].as_str().unwrap().to_owned();
  let refused = app.post(&tunnel_keys, &holder, json!({ "name": "mine" })).await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let refused = app
    .request(Method::DELETE, &format!("{tunnel_keys}/{first}"), Some(&holder), None)
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let made = app.post(&tunnel_keys, &owner, json!({ "name": "second" })).await;
  assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);

  // Making a tunnel answers its first key: deleting "lab" and making it
  // again would hand them the traffic of everything naming it.
  let deleted = app
    .request(
      Method::DELETE,
      &format!("{tunnels}/{}", tunnel.body["tunnel"]["id"].as_str().unwrap()),
      Some(&holder),
      None,
    )
    .await;
  assert!(deleted.status.is_success(), "deleting is theirs: {}", deleted.body);
  let remade = app
    .post(
      &tunnels,
      &holder,
      json!({ "name": "lab", "allowlist": ["localhost:3000"] }),
    )
    .await;
  assert_eq!(remade.status, StatusCode::FORBIDDEN, "{}", remade.body);
  assert!(remade.body["key"].is_null(), "{}", remade.body);
}

/// Whether `answer` refused the tunnel it was given, by `field`.
fn refused_tunnel(answer: &common::Response, field: &str) -> bool {
  answer.status == StatusCode::UNPROCESSABLE_ENTITY && answer.body["error"]["field"] == field
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_run_s_tunnel_never_stands_in_for_a_name_others_trust(pool: PgPool) {
  let app = TestApp::new(pool);
  let (owner, org) = app.signup("salama@example.com", "Acme").await;
  enterprise(&app, &org).await;
  let tunnels = format!("/api/v1/orgs/{org}/projects/web/tunnels");
  let office = app
    .post(
      &tunnels,
      &owner,
      json!({ "name": "office", "allowlist": ["intranet.example.com:443"] }),
    )
    .await;
  assert_eq!(office.status, StatusCode::CREATED, "{}", office.body);
  let office = office.body["tunnel"]["id"].as_str().unwrap().to_owned();
  let runner = role(
    &app,
    &owner,
    &org,
    json!({ "name": "Runner", "base": "viewer", "projectActions": ["tunnels.edit", "suites.run", "sessions.run"] }),
  )
  .await;
  let (holder, me) = join(&app, &org, "runner@example.com").await;
  assert_eq!(assign(&app, &owner, &org, me, &runner).await, StatusCode::NO_CONTENT);

  // 1. A run's tunnel, its key answered: theirs to open.
  let run = app
    .post(
      &format!("{tunnels}/ephemeral"),
      &holder,
      json!({ "allowlist": ["intranet.example.com:443"] }),
    )
    .await;
  assert_eq!(run.status, StatusCode::CREATED, "{}", run.body);
  assert!(run.body["key"]["token"].is_string());
  let run = run.body["tunnel"]["id"].as_str().unwrap().to_owned();

  // 2. Naming a tunnel is what keying it takes: an admin's.
  let renamed = app
    .request(
      Method::PATCH,
      &format!("{tunnels}/{office}"),
      Some(&holder),
      Some(json!({ "name": "office-old" })),
    )
    .await;
  assert_eq!(renamed.status, StatusCode::FORBIDDEN, "{}", renamed.body);
  let described = app
    .request(
      Method::PATCH,
      &format!("{tunnels}/{office}"),
      Some(&holder),
      Some(json!({ "description": "The office network" })),
    )
    .await;
  assert_eq!(
    described.status,
    StatusCode::OK,
    "the rest of it stays theirs: {}",
    described.body
  );

  // 3. A run's tunnel keeps the name it was opened with, whoever asks.
  for by in [&holder, &owner] {
    let renamed = app
      .request(
        Method::PATCH,
        &format!("{tunnels}/{run}"),
        Some(by),
        Some(json!({ "name": "office" })),
      )
      .await;
    assert!(refused_tunnel(&renamed, "name"), "{} {}", renamed.status, renamed.body);
  }

  // 4. Even named "office", a run's tunnel is not what "office" means, and
  // only the run that opened it reaches it by its id.
  sqlx::query("UPDATE tunnels SET name = CASE WHEN id = $1::uuid THEN 'office-old' ELSE 'office' END WHERE id IN ($1::uuid, $2::uuid)")
    .bind(&office)
    .bind(&run)
    .execute(&app.state.db)
    .await
    .unwrap();
  let suite_runs = format!("/api/v1/orgs/{org}/projects/web/suite-runs");
  let by_name = app.post(&suite_runs, &owner, json!({ "tunnel": "office" })).await;
  assert!(
    refused_tunnel(&by_name, "tunnel"),
    "{} {}",
    by_name.status,
    by_name.body
  );
  let by_id = app.post(&suite_runs, &owner, json!({ "tunnel": run })).await;
  assert!(refused_tunnel(&by_id, "tunnel"), "{} {}", by_id.status, by_id.body);
  let own = app.post(&suite_runs, &holder, json!({ "tunnel": run })).await;
  assert!(!refused_tunnel(&own, "tunnel"), "its opener reaches it: {}", own.body);
  let (location, _) = app.location(&owner, &org).await;
  let sessions = format!("/api/v1/orgs/{org}/projects/web/sessions");
  let session = app
    .post(
      &sessions,
      &owner,
      json!({ "locationId": location, "kind": "cdp", "tunnelId": run }),
    )
    .await;
  assert!(
    refused_tunnel(&session, "tunnelId"),
    "{} {}",
    session.status,
    session.body
  );
}
