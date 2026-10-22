use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{non_empty, slugify};
use crate::auth::{Actor, Auth, Client, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::mail::Mail;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_orgs, create))
    .routes(routes!(get_org, update_org, delete_org))
    .routes(routes!(list_members))
    .routes(routes!(update_member, remove_member))
    .routes(routes!(set_member_projects))
    .routes(routes!(list_invitations, invite))
    .routes(routes!(revoke_invitation))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgSummary {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  pub role: String,
}

/// Creates an organization owned by `owner` with one project, inside `tx`.
pub async fn create_org(
  tx: &mut Transaction<'_, Postgres>,
  owner: Uuid,
  name: &str,
  slug: Option<&str>,
) -> ApiResult<OrgSummary> {
  let name = non_empty("organization name", name, 80)?;
  let base = slug.map_or_else(|| slugify(&name), slugify);
  if base.len() < 3 {
    return Err(ApiError::Unprocessable(
      "pick a slug of at least 3 letters or digits".to_owned(),
    ));
  }
  // An explicit slug must be free; a derived one gets a suffix until it is.
  let mut candidate = base.clone();
  for attempt in 1..=20 {
    let taken = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM organizations WHERE slug = $1) AS "e!""#,
      candidate
    )
    .fetch_one(&mut **tx)
    .await?;
    if !taken {
      break;
    }
    if slug.is_some() {
      return Err(ApiError::Conflict("that organization slug is taken".to_owned()));
    }
    candidate = format!("{base}-{}", attempt + 1);
  }
  let id = sqlx::query_scalar!(
    "INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id",
    candidate,
    name
  )
  .fetch_one(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, 'owner')",
    id,
    owner
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO projects (org_id, slug, name) VALUES ($1, 'default', 'Default')",
    id
  )
  .execute(&mut **tx)
  .await?;
  Ok(OrgSummary {
    id,
    slug: candidate,
    name,
    plan: "free".to_owned(),
    role: Role::Owner.as_str().to_owned(),
  })
}

#[utoipa::path(get, path = "/api/v1/orgs", tag = "organizations", responses((status = 200, body = Vec<OrgSummary>)))]
async fn list_orgs(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<OrgSummary>>> {
  Ok(Json(
    crate::api::auth::load_me(&state, auth.user()?).await?.organizations,
  ))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CreateOrg {
  pub name: String,
  pub slug: Option<String>,
}

#[utoipa::path(post, path = "/api/v1/orgs", tag = "organizations", request_body = CreateOrg,
  responses((status = 201, body = OrgSummary)))]
async fn create(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<CreateOrg>,
) -> ApiResult<(StatusCode, Json<OrgSummary>)> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  let org = create_org(&mut tx, user, &body.name, body.slug.as_deref()).await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(org.id),
    crate::api::auth::person(user, "session", &client),
    "organization.created",
    &org.slug,
    json!({ "name": org.name }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(org)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  pub role: String,
  /// The caller reaches only some projects.
  pub restricted: bool,
  /// Members without a second factor are refused, except in sessions from
  /// the organization's own identity provider.
  pub require_mfa: bool,
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Organization)))]
async fn get_org(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Organization>> {
  let row = sqlx::query!(
    "SELECT id, slug, name, plan, require_mfa, created_at FROM organizations WHERE id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(Organization {
    id: row.id,
    slug: row.slug,
    name: row.name,
    plan: row.plan,
    role: access.role.as_str().to_owned(),
    restricted: access.restricted(),
    require_mfa: row.require_mfa,
    created_at: row.created_at,
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOrg {
  pub name: Option<String>,
  pub slug: Option<String>,
  pub require_mfa: Option<bool>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  request_body = UpdateOrg, responses((status = 200, body = Organization)))]
async fn update_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<UpdateOrg>,
) -> ApiResult<Json<Organization>> {
  access.require(Role::Admin)?;
  let name = body
    .name
    .as_deref()
    .map(|name| non_empty("organization name", name, 80))
    .transpose()?;
  let slug = body.slug.as_deref().map(slugify);
  if slug.as_ref().is_some_and(|slug| slug.len() < 3) {
    return Err(ApiError::Unprocessable(
      "pick a slug of at least 3 letters or digits".to_owned(),
    ));
  }
  // Whoever turns the policy on must already meet it, or they lock
  // themselves out with it.
  if body.require_mfa == Some(true) && matches!(access.actor, Actor::User { mfa: false, .. }) {
    return Err(ApiError::Unprocessable(
      "turn on two-factor authentication for your own account first".to_owned(),
    ));
  }
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, slug FROM organizations WHERE id = $1 FOR UPDATE",
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  let row = sqlx::query!(
    "UPDATE organizations SET name = coalesce($2, name), slug = coalesce($3, slug), require_mfa = coalesce($4, require_mfa)
     WHERE id = $1
     RETURNING id, slug, name, plan, require_mfa, created_at",
    access.org_id,
    name,
    slug,
    body.require_mfa,
  )
  .fetch_one(&mut *tx)
  .await?;
  let changes = audit::diff(
    &json!({ "name": before.name, "slug": before.slug }),
    &json!({ "name": row.name, "slug": row.slug }),
  );
  audit::record(
    &mut *tx,
    &access,
    "organization.updated",
    &row.slug,
    json!({ "name": row.name, "changes": changes, "requireMfa": body.require_mfa }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(Organization {
    id: row.id,
    slug: row.slug,
    name: row.name,
    plan: row.plan,
    role: access.role.as_str().to_owned(),
    restricted: access.restricted(),
    require_mfa: row.require_mfa,
    created_at: row.created_at,
  }))
}

/// Deletes the organization and everything in it, artifacts included. It
/// disappears at once: members lose access, keys and runner tokens stop
/// working, nothing more runs, public status pages go dark and the slug is
/// free. The maintenance loop then removes its artifacts from storage and
/// its rows, once the audit stream has carried this request out (or after
/// an hour, if that stream is failing).
#[utoipa::path(delete, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  responses((status = 202)))]
async fn delete_org(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(Role::Owner)?;
  let mut tx = state.db.begin().await?;
  audit::record(
    &mut *tx,
    &access,
    "organization.deletion_requested",
    &access.slug,
    json!({}),
  )
  .await?;
  sqlx::query!(
    "UPDATE organizations SET deletion_requested_at = now(), slug = 'deleted-' || replace(id::text, '-', '')
     WHERE id = $1",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE api_keys SET revoked_at = now() WHERE org_id = $1 AND revoked_at IS NULL",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE runners SET revoked_at = now()
     WHERE revoked_at IS NULL AND location_id IN (SELECT id FROM locations WHERE org_id = $1)",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "DELETE FROM schedules WHERE check_id IN (SELECT id FROM checks WHERE org_id = $1)",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "DELETE FROM heartbeat_deadlines WHERE check_id IN (SELECT id FROM checks WHERE org_id = $1)",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE jobs SET status = 'cancelled' WHERE org_id = $1 AND status = 'queued'",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE status_pages SET published = false, custom_domain = NULL WHERE org_id = $1",
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Member {
  pub user_id: Uuid,
  pub name: String,
  pub email: String,
  pub role: String,
  /// Reaches only the projects listed in `projects`.
  pub restricted: bool,
  pub projects: Vec<ProjectRole>,
  /// Deactivated by the identity provider: still listed, no access.
  pub suspended: bool,
  /// Has a second factor enrolled.
  pub mfa_enabled: bool,
  pub joined_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRole {
  pub project_id: Uuid,
  pub role: Role,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/members", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Member>)))]
async fn list_members(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Member>>> {
  let rows = sqlx::query!(
    r#"SELECT u.id AS user_id, u.name, u.email::text AS "email!", m.role, m.restricted, m.suspended_at IS NOT NULL AS "suspended!",
              u.totp_enabled_at IS NOT NULL AS "mfa!", m.created_at AS joined_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('projectId', mp.project_id, 'role', mp.role) ORDER BY mp.project_id)
                        FROM member_projects mp WHERE mp.org_id = m.org_id AND mp.user_id = m.user_id), '[]') AS "projects!"
       FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 ORDER BY m.created_at"#,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  let members = rows
    .into_iter()
    .map(|row| {
      Ok(Member {
        user_id: row.user_id,
        name: row.name,
        email: row.email,
        role: row.role,
        restricted: row.restricted,
        projects: serde_json::from_value(row.projects).map_err(anyhow::Error::from)?,
        suspended: row.suspended,
        mfa_enabled: row.mfa,
        joined_at: row.joined_at,
      })
    })
    .collect::<ApiResult<_>>()?;
  Ok(Json(members))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct MemberProjects {
  /// The projects the member reaches and their role in each; `null` lifts
  /// the restriction, so the member reaches every project with their
  /// organization role.
  pub projects: Option<Vec<ProjectRole>>,
}

/// Limits a member or viewer to some projects, or lifts the limit. Admins
/// and owners always reach every project.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/members/{user}/projects", tag = "organizations",
  params(("org" = String, Path), ("user" = Uuid, Path)), request_body = MemberProjects, responses((status = 204)))]
async fn set_member_projects(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<MemberProjects>,
) -> ApiResult<StatusCode> {
  let (_, user) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let role: Role = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("member"))?
  .parse()?;
  set_projects(&mut tx, access.org_id, user, role, body.projects.as_deref()).await?;
  audit::record(
    &mut *tx,
    &access,
    "member.projects_changed",
    user,
    json!({ "projects": body.projects }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Replaces a membership's project restriction inside `tx`; `None` lifts it.
pub(crate) async fn set_projects(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  user: Uuid,
  role: Role,
  projects: Option<&[ProjectRole]>,
) -> ApiResult<()> {
  if let Some(projects) = projects {
    if role.at_least(Role::Admin) {
      return Err(ApiError::Unprocessable(
        "admins and owners reach every project; make them a member first".to_owned(),
      ));
    }
    if projects.iter().any(|p| p.role == Role::Owner) {
      return Err(ApiError::invalid("projects", "a project role is admin at most"));
    }
    let ids: Vec<Uuid> = projects.iter().map(|p| p.project_id).collect();
    let unique: std::collections::BTreeSet<Uuid> = ids.iter().copied().collect();
    if unique.len() != ids.len() {
      return Err(ApiError::invalid("projects", "each project once"));
    }
    let found = sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM projects WHERE org_id = $1 AND id = ANY($2)"#,
      org,
      &ids
    )
    .fetch_one(&mut **tx)
    .await?;
    if usize::try_from(found).unwrap_or(0) != ids.len() {
      return Err(ApiError::invalid("projects", "unknown project"));
    }
  }
  sqlx::query!(
    "DELETE FROM member_projects WHERE org_id = $1 AND user_id = $2",
    org,
    user
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE memberships SET restricted = $3 WHERE org_id = $1 AND user_id = $2",
    org,
    user,
    projects.is_some()
  )
  .execute(&mut **tx)
  .await?;
  for project in projects.unwrap_or_default() {
    sqlx::query!(
      "INSERT INTO member_projects (org_id, user_id, project_id, role) VALUES ($1, $2, $3, $4)",
      org,
      user,
      project.project_id,
      project.role.as_str()
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct UpdateMember {
  pub role: Role,
}

/// Owners manage owners; admins manage everyone else. An organization
/// always keeps at least one owner.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/members/{user}", tag = "organizations",
  params(("org" = String, Path), ("user" = Uuid, Path)), request_body = UpdateMember, responses((status = 204)))]
async fn update_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<UpdateMember>,
) -> ApiResult<StatusCode> {
  let (_, user) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let current: Role = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("member"))?
  .parse()?;
  if (current == Role::Owner || body.role == Role::Owner) && access.role != Role::Owner {
    return Err(ApiError::Forbidden("only an owner can do this"));
  }
  if current == Role::Owner && body.role != Role::Owner {
    ensure_another_owner(&mut tx, access.org_id, user).await?;
  }
  if body.role.at_least(Role::Admin) {
    set_projects(&mut tx, access.org_id, user, body.role, None).await?;
  }
  sqlx::query!(
    "UPDATE memberships SET role = $3 WHERE org_id = $1 AND user_id = $2",
    access.org_id,
    user,
    body.role.as_str()
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "member.role_changed",
    user,
    json!({ "from": current, "to": body.role }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Ends a membership, with the person's place in the organization's
/// provisioned groups.
pub(crate) async fn leave(tx: &mut Transaction<'_, Postgres>, org: Uuid, user: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "DELETE FROM scim_group_members gm USING scim_groups g WHERE g.id = gm.group_id AND g.org_id = $1 AND gm.user_id = $2",
    org,
    user
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!("DELETE FROM memberships WHERE org_id = $1 AND user_id = $2", org, user)
    .execute(&mut **tx)
    .await?;
  Ok(())
}

pub(crate) async fn ensure_another_owner(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  leaving: Uuid,
) -> ApiResult<()> {
  let others = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM memberships WHERE org_id = $1 AND role = 'owner' AND user_id <> $2 AND suspended_at IS NULL"#,
    org,
    leaving
  )
  .fetch_one(&mut **tx)
  .await?;
  if others == 0 {
    return Err(ApiError::Conflict(
      "an organization needs at least one owner".to_owned(),
    ));
  }
  Ok(())
}

/// Anyone may leave; removing someone else needs admin.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/members/{user}", tag = "organizations",
  params(("org" = String, Path), ("user" = Uuid, Path)), responses((status = 204)))]
async fn remove_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, user) = path;
  if access.actor.user_id() != Some(user) {
    access.require(Role::Admin)?;
  }
  let mut tx = state.db.begin().await?;
  let role: Role = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("member"))?
  .parse()?;
  if role == Role::Owner {
    if access.role != Role::Owner {
      return Err(ApiError::Forbidden("only an owner can do this"));
    }
    ensure_another_owner(&mut tx, access.org_id, user).await?;
  }
  leave(&mut tx, access.org_id, user).await?;
  audit::record(&mut *tx, &access, "member.removed", user, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
  pub id: Uuid,
  pub email: String,
  pub role: String,
  pub expires_at: DateTime<Utc>,
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/invitations", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Invitation>)))]
async fn list_invitations(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Invitation>>> {
  access.require(Role::Admin)?;
  let rows = sqlx::query_as!(
    Invitation,
    r#"SELECT id, email::text AS "email!", role, expires_at, created_at FROM invitations
       WHERE org_id = $1 AND accepted_at IS NULL AND expires_at > now() ORDER BY id DESC"#,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct Invite {
  pub email: String,
  pub role: Role,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/invitations", tag = "organizations", params(("org" = String, Path)),
  request_body = Invite, responses((status = 201, body = Invitation)))]
async fn invite(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<Invite>,
) -> ApiResult<(StatusCode, Json<Invitation>)> {
  access.require(Role::Admin)?;
  if body.role == Role::Owner {
    return Err(ApiError::Unprocessable(
      "invite as admin, then promote to owner".to_owned(),
    ));
  }
  let email = body.email.trim().to_lowercase();
  email
    .parse::<lettre::Address>()
    .map_err(|_| ApiError::Unprocessable("that is not an email address".to_owned()))?;
  let token = new_token("fci");
  let mut tx = state.db.begin().await?;
  let invitation = sqlx::query_as!(
    Invitation,
    r#"INSERT INTO invitations (org_id, email, role, token_hash, invited_by, expires_at)
       VALUES ($1, $2, $3, $4, $5, now() + interval '7 days')
       RETURNING id, email::text AS "email!", role, expires_at, created_at"#,
    access.org_id,
    email,
    body.role.as_str(),
    hash_token(&token),
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "member.invited",
    &email,
    json!({ "role": body.role }),
  )
  .await?;
  let org_name = sqlx::query_scalar!("SELECT name FROM organizations WHERE id = $1", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  tx.commit().await?;
  let link = state.config.link(&format!("/invite?token={token}"));
  state
    .mailer
    .send(Mail {
      to: email,
      subject: format!("You are invited to {org_name} on ferricheck"),
      text: format!(
        "You have been invited to join {org_name} as {}.\n\nAccept: {link}\n\nThe invitation expires in 7 days.",
        body.role
      ),
      html: None,
    })
    .await
    .map_err(ApiError::Internal)?;
  Ok((StatusCode::CREATED, Json(invitation)))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/invitations/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_invitation(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let revoked = sqlx::query_scalar!(
    r#"DELETE FROM invitations WHERE id = $1 AND org_id = $2 RETURNING email::text AS "email!""#,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(email) = revoked {
    audit::record(
      &mut *tx,
      &access,
      "member.invitation_revoked",
      &email,
      json!({ "invitationId": id }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
