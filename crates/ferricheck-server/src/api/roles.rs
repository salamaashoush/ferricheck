//! Custom roles: an organization's own sets of the built-in actions,
//! assignable wherever a built-in role is. A role reads as a viewer or a
//! guest (its base, which the assignment's `role` column holds) and may take
//! the actions it names; `access.rs` reads them on every request, so a change
//! applies to every holder at once. Nobody makes, changes or hands out a
//! role allowing what they could not do themselves, and a role in use is
//! deleted only by naming the role its holders move to.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{ProjectRole, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{self, CustomRole, OrgAction, OrgActions, ProjectAction, ProjectActions};
use crate::api::audit;
use crate::api::types::{Page, required};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_roles, create_role))
    .routes(routes!(get_role, update_role, delete_role))
}

/// How many principals hold a role, by where it is assigned.
#[derive(Debug, Clone, Copy, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Holders {
  pub members: i64,
  /// Identity-provider groups mapped to it.
  pub groups: i64,
  /// Invitations not yet accepted.
  pub invitations: i64,
  pub keys: i64,
  /// Memberships in single projects, of people, groups and keys.
  pub project_members: i64,
}

impl Holders {
  const fn total(self) -> i64 {
    self.members + self.groups + self.invitations + self.keys + self.project_members
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomRoleView {
  pub id: Uuid,
  pub name: String,
  pub description: String,
  /// What it reads as: `viewer` (every project open to the organization's
  /// members, and what belongs to the organization) or `guest` (only the
  /// projects it is given).
  pub base: Role,
  pub org_actions: Vec<OrgAction>,
  /// Taken in every project the holder reaches.
  pub project_actions: Vec<ProjectAction>,
  pub holders: Holders,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

async fn views(conn: &mut PgConnection, org: Uuid, only: Option<Uuid>) -> ApiResult<Vec<CustomRoleView>> {
  let rows = sqlx::query!(
    r#"SELECT r.id, r.name, r.description, r.base, r.org_actions, r.project_actions, r.created_at, r.updated_at,
              (SELECT count(*) FROM memberships m WHERE m.custom_role_id = r.id) AS "members!",
              (SELECT count(*) FROM group_roles g WHERE g.custom_role_id = r.id) AS "groups!",
              (SELECT count(*) FROM invitations i WHERE i.custom_role_id = r.id AND i.accepted_at IS NULL)
                + (SELECT count(*) FROM invitation_projects ip JOIN invitations i ON i.id = ip.invitation_id
                   WHERE ip.custom_role_id = r.id AND i.accepted_at IS NULL) AS "invitations!",
              (SELECT count(*) FROM api_keys k WHERE k.custom_role_id = r.id AND k.revoked_at IS NULL) AS "keys!",
              (SELECT count(*) FROM project_members pm WHERE pm.custom_role_id = r.id) AS "project_members!"
       FROM org_roles r WHERE r.org_id = $1 AND ($2::uuid IS NULL OR r.id = $2)
       ORDER BY lower(r.name)"#,
    org,
    only,
  )
  .fetch_all(&mut *conn)
  .await?;
  rows
    .into_iter()
    .map(|row| {
      Ok(CustomRoleView {
        id: row.id,
        name: row.name,
        description: row.description,
        base: row.base.parse()?,
        org_actions: OrgActions::parse(&row.org_actions).list(),
        project_actions: ProjectActions::parse(&row.project_actions).list(),
        holders: Holders {
          members: row.members,
          groups: row.groups,
          invitations: row.invitations,
          keys: row.keys,
          project_members: row.project_members,
        },
        created_at: row.created_at,
        updated_at: row.updated_at,
      })
    })
    .collect()
}

/// List custom roles.
///
/// The organization's own roles, with how many people, groups, invitations
/// and keys hold each. Everyone but a guest reads them, since members and
/// project access name them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/roles", tag = "organizations",
  params(("org" = String, Path)), responses((status = 200, body = Page<CustomRoleView>)))]
async fn list_roles(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<CustomRoleView>>> {
  if !access.org_wide() {
    return Err(ApiError::Forbidden("guests cannot read the organization's roles"));
  }
  let mut conn = state.db.acquire().await?;
  Ok(Json(Page::all(views(&mut conn, access.org_id, None).await?)))
}

/// Get a custom role.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/roles/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = CustomRoleView)))]
async fn get_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<CustomRoleView>> {
  if !access.org_wide() {
    return Err(ApiError::Forbidden("guests cannot read the organization's roles"));
  }
  let mut conn = state.db.acquire().await?;
  views(&mut conn, access.org_id, Some(path.1))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("role"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleInput {
  pub name: String,
  #[serde(default)]
  pub description: String,
  /// `viewer` or `guest`.
  pub base: Role,
  #[serde(default)]
  pub org_actions: Vec<OrgAction>,
  #[serde(default)]
  pub project_actions: Vec<ProjectAction>,
}

/// What a role allows, checked: a base a custom role may have, and no
/// action reserved to owners.
fn shape(base: Role, org: &[OrgAction], project: &[ProjectAction]) -> ApiResult<(OrgActions, ProjectActions)> {
  if !matches!(base, Role::Viewer | Role::Guest) {
    return Err(ApiError::invalid("base", "a custom role reads as a viewer or a guest"));
  }
  if let Some(action) = org.iter().find(|action| !action.customizable()) {
    return Err(ApiError::invalid(
      "orgActions",
      format!("{} stays with the built-in roles that hold it", action.as_str()),
    ));
  }
  Ok((OrgActions::of(org), ProjectActions::of(project)))
}

/// Refuses a role reading as more, or allowing more, than the caller
/// could hold themselves.
fn within_caller(access: &OrgAccess, base: Role, org: OrgActions, project: ProjectActions) -> ApiResult<()> {
  access.may_grant(
    base,
    Some(&CustomRole {
      id: Uuid::nil(),
      base,
      org,
      project,
    }),
  )
}

fn description(text: &str) -> ApiResult<String> {
  let text = text.trim();
  if text.chars().count() > 500 {
    return Err(ApiError::invalid("description", "500 characters at most"));
  }
  Ok(text.to_owned())
}

/// Create a custom role.
///
/// A role of the built-in actions, which may be assigned wherever a
/// built-in role is. It cannot allow anything its creator cannot do.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/roles", tag = "organizations",
  params(("org" = String, Path)), request_body = RoleInput, responses((status = 201, body = CustomRoleView)))]
async fn create_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RoleInput>,
) -> ApiResult<(StatusCode, Json<CustomRoleView>)> {
  access.require(OrgAction::MembersManage)?;
  let name = required("name", &input.name, 80)?;
  let description = description(&input.description)?;
  let (org, project) = shape(input.base, &input.org_actions, &input.project_actions)?;
  within_caller(&access, input.base, org, project)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let max = crate::api::data::effective(&mut *tx, access.org_id)
    .await?
    .max_custom_roles;
  let held = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM org_roles WHERE org_id = $1"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if held >= max {
    return Err(ApiError::PaymentRequired {
      code: "plan_limit",
      message: if max == 0 {
        "custom roles come with the Enterprise plan".to_owned()
      } else {
        format!("your plan allows {max} custom roles; delete one first")
      },
    });
  }
  let id = sqlx::query_scalar!(
    "INSERT INTO org_roles (org_id, name, description, base, org_actions, project_actions)
     VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    access.org_id,
    name,
    description,
    input.base.as_str(),
    &org.names(),
    &project.names(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "role.created",
    id,
    json!({ "name": name, "base": input.base, "orgActions": org.names(), "projectActions": project.names() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AccessUpdated,
    json!({ "roleId": id }),
  )
  .await?;
  let view = views(&mut tx, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("role"))?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(view)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RolePatch {
  pub name: Option<String>,
  pub description: Option<String>,
  pub base: Option<Role>,
  pub org_actions: Option<Vec<OrgAction>>,
  pub project_actions: Option<Vec<ProjectAction>>,
}

/// Update a custom role.
///
/// Every holder has the new actions from their next request, on every
/// replica. The role cannot be made to allow anything its editor cannot do.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/roles/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RolePatch,
  responses((status = 200, body = CustomRoleView)))]
async fn update_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(edit): Json<RolePatch>,
) -> ApiResult<Json<CustomRoleView>> {
  let id = path.1;
  access.require(OrgAction::MembersManage)?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, description, base, org_actions, project_actions FROM org_roles
     WHERE org_id = $1 AND id = $2 FOR NO KEY UPDATE",
    access.org_id,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("role"))?;
  // A role allowing more than the editor holds is not theirs to change,
  // even to narrow it.
  let held_base: Role = before.base.parse()?;
  within_caller(
    &access,
    held_base,
    OrgActions::parse(&before.org_actions),
    ProjectActions::parse(&before.project_actions),
  )?;
  let name = edit
    .name
    .as_deref()
    .map(|name| required("name", name, 80))
    .transpose()?
    .unwrap_or_else(|| before.name.clone());
  let text = edit
    .description
    .as_deref()
    .map(description)
    .transpose()?
    .unwrap_or_else(|| before.description.clone());
  let base: Role = edit.base.unwrap_or(held_base);
  let org_list = edit
    .org_actions
    .unwrap_or_else(|| OrgActions::parse(&before.org_actions).list());
  let project_list = edit
    .project_actions
    .unwrap_or_else(|| ProjectActions::parse(&before.project_actions).list());
  let (org, project) = shape(base, &org_list, &project_list)?;
  within_caller(&access, base, org, project)?;
  sqlx::query!(
    "UPDATE org_roles SET name = $3, description = $4, base = $5, org_actions = $6, project_actions = $7,
                          updated_at = now()
     WHERE org_id = $1 AND id = $2",
    access.org_id,
    id,
    name,
    text,
    base.as_str(),
    &org.names(),
    &project.names(),
  )
  .execute(&mut *tx)
  .await?;
  if base.as_str() != before.base {
    rebase(&mut tx, id, base).await?;
  }
  let changes = audit::diff(
    &json!({ "name": before.name, "description": before.description, "base": before.base,
             "orgActions": OrgActions::parse(&before.org_actions).names(),
             "projectActions": ProjectActions::parse(&before.project_actions).names() }),
    &json!({ "name": name, "description": text, "base": base, "orgActions": org.names(),
             "projectActions": project.names() }),
  );
  audit::record(
    &mut *tx,
    &access,
    "role.updated",
    id,
    json!({ "name": name, "changes": changes }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AccessUpdated,
    json!({ "roleId": id }),
  )
  .await?;
  let view = views(&mut tx, access.org_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("role"))?;
  tx.commit().await?;
  Ok(Json(view))
}

/// Keeps every organization-level assignment of `role` reading as its base.
async fn rebase(conn: &mut PgConnection, role: Uuid, base: Role) -> sqlx::Result<()> {
  let base = base.as_str();
  sqlx::query!("UPDATE memberships SET role = $2 WHERE custom_role_id = $1", role, base)
    .execute(&mut *conn)
    .await?;
  sqlx::query!("UPDATE group_roles SET role = $2 WHERE custom_role_id = $1", role, base)
    .execute(&mut *conn)
    .await?;
  sqlx::query!("UPDATE invitations SET role = $2 WHERE custom_role_id = $1", role, base)
    .execute(&mut *conn)
    .await?;
  sqlx::query!("UPDATE api_keys SET role = $2 WHERE custom_role_id = $1", role, base)
    .execute(&mut *conn)
    .await?;
  Ok(())
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteRole {
  /// Where the role's holders move: `admin`, `member` or `viewer`, or
  /// another custom role's id. Needed while anyone holds it.
  pub replacement: Option<String>,
}

/// Delete a custom role.
///
/// A role no one holds goes at once. One in use needs `replacement`: every
/// member, group, invitation, key and project membership holding it moves
/// to that role in the same change.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/roles/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path), DeleteRole),
  responses((status = 204), (status = 409, description = "The role is in use and no replacement was named")))]
async fn delete_role(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(query): Query<DeleteRole>,
) -> ApiResult<StatusCode> {
  let id = path.1;
  access.require(OrgAction::MembersManage)?;
  let mut tx = state.db.begin().await?;
  let doomed = sqlx::query!(
    "SELECT name, base, org_actions, project_actions FROM org_roles WHERE org_id = $1 AND id = $2 FOR UPDATE",
    access.org_id,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("role"))?;
  // Its holders move to the replacement: one allowing more than the caller
  // holds is not theirs to take away.
  within_caller(
    &access,
    doomed.base.parse()?,
    OrgActions::parse(&doomed.org_actions),
    ProjectActions::parse(&doomed.project_actions),
  )?;
  let name = doomed.name;
  let holders = views(&mut tx, access.org_id, Some(id))
    .await?
    .pop()
    .map(|view| view.holders)
    .unwrap_or_default();
  let replacement = match query.replacement.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
    None if holders.total() > 0 => {
      return Err(ApiError::Conflict(format!(
        "{name} is held by {} members, {} groups, {} invitations, {} keys and {} project memberships; name the role they move to",
        holders.members, holders.groups, holders.invitations, holders.keys, holders.project_members
      )));
    },
    None => None,
    Some(named) => Some(replacement(&mut tx, &access, id, named).await?),
  };
  if let Some(replacement) = &replacement {
    move_holders(&mut tx, id, replacement).await?;
  }
  forget_past_holders(&mut tx, id).await?;
  sqlx::query!("DELETE FROM org_roles WHERE org_id = $1 AND id = $2", access.org_id, id)
    .execute(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "role.deleted",
    id,
    json!({ "name": name, "replacement": query.replacement, "moved": holders }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AccessUpdated,
    json!({ "roleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Revoked keys and accepted invitations still name the role and hold
/// nothing by it; they let go of it so it can be deleted.
async fn forget_past_holders(conn: &mut PgConnection, role: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE api_keys SET custom_role_id = NULL WHERE custom_role_id = $1 AND revoked_at IS NOT NULL",
    role
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE invitation_projects ip SET custom_role_id = NULL FROM invitations i
     WHERE i.id = ip.invitation_id AND ip.custom_role_id = $1 AND i.accepted_at IS NOT NULL",
    role
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE invitations SET custom_role_id = NULL WHERE custom_role_id = $1 AND accepted_at IS NOT NULL",
    role
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// What a deleted role's holders move to.
enum Replacement {
  BuiltIn(ProjectRole),
  Custom(CustomRole),
}

async fn replacement(
  conn: &mut PgConnection,
  access: &OrgAccess,
  deleted: Uuid,
  named: &str,
) -> ApiResult<Replacement> {
  if let Ok(id) = named.parse::<Uuid>() {
    if id == deleted {
      return Err(ApiError::invalid("replacement", "name another role"));
    }
    let custom = access::custom_role(&mut *conn, access.org_id, id)
      .await?
      .ok_or_else(|| ApiError::invalid("replacement", "no such role"))?;
    access.may_grant(custom.base, Some(&custom))?;
    return Ok(Replacement::Custom(custom));
  }
  let role = match named {
    "admin" => ProjectRole::Admin,
    "member" => ProjectRole::Member,
    "viewer" => ProjectRole::Viewer,
    _ => {
      return Err(ApiError::invalid(
        "replacement",
        "admin, member, viewer or a custom role's id",
      ));
    },
  };
  access.may_grant(Role::from(role), None)?;
  Ok(Replacement::BuiltIn(role))
}

async fn move_holders(conn: &mut PgConnection, from: Uuid, to: &Replacement) -> sqlx::Result<()> {
  let (org_role, project_role, custom) = match to {
    Replacement::BuiltIn(role) => (Role::from(*role).as_str(), role.as_str(), None),
    Replacement::Custom(custom) => (custom.base.as_str(), ProjectRole::Viewer.as_str(), Some(custom.id)),
  };
  sqlx::query!(
    "UPDATE memberships SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    org_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE group_roles SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    org_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE invitations SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    org_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE api_keys SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    org_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE project_members SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    project_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE invitation_projects SET role = $2, custom_role_id = $3 WHERE custom_role_id = $1",
    from,
    project_role,
    custom
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// An organization role as a request names it, checked: a built-in role or
/// one of the organization's custom roles, which the caller may hand out.
pub(crate) async fn org_role(
  conn: &mut PgConnection,
  access: &OrgAccess,
  role: Option<Role>,
  custom_role_id: Option<Uuid>,
) -> ApiResult<(Role, Option<CustomRole>)> {
  match (role, custom_role_id) {
    (_, Some(id)) => {
      let custom = access::custom_role(&mut *conn, access.org_id, id)
        .await?
        .ok_or_else(|| ApiError::invalid("customRoleId", "no such role"))?;
      access.may_grant(custom.base, Some(&custom))?;
      Ok((custom.base, Some(custom)))
    },
    (Some(role), None) => {
      access.may_grant(role, None)?;
      Ok((role, None))
    },
    (None, None) => Err(ApiError::invalid("role", "name a role or a custom role")),
  }
}

/// Refuses changing or ending what someone holds in the organization when
/// the caller could not have given it: a role above their own, or a custom
/// role allowing more than they can do.
pub(crate) async fn may_replace(
  conn: &mut PgConnection,
  access: &OrgAccess,
  role: Role,
  custom_role_id: Option<Uuid>,
) -> ApiResult<()> {
  match custom_role_id {
    Some(id) => match access::custom_role(&mut *conn, access.org_id, id).await? {
      Some(custom) => access.may_grant(custom.base, Some(&custom)),
      None => access.may_grant(role, None),
    },
    None if role == Role::Owner => access.require(OrgAction::OwnersManage),
    None => access.may_grant(role, None),
  }
}

/// Refuses ending what `role` and `custom_role_id` give across the
/// organization, together with the project memberships `memberships` names
/// (as `(project, role, custom role)`), when the caller could not have given
/// all of it: revoking a key, an invitation or an agent's access.
pub(crate) async fn may_replace_all(
  conn: &mut PgConnection,
  access: &OrgAccess,
  role: Role,
  custom_role_id: Option<Uuid>,
  memberships: &[(Uuid, String, Option<Uuid>)],
) -> ApiResult<()> {
  may_replace(&mut *conn, access, role, custom_role_id).await?;
  for (project, held, custom) in memberships {
    // The caller named the key or invitation, not the project, so a project
    // they cannot see is a refusal here rather than a missing route.
    match may_replace_in(&mut *conn, access, *project, held.parse()?, *custom).await {
      Err(ApiError::NotFound("project")) => {
        return Err(ApiError::Forbidden("it holds access in a project beyond yours"));
      },
      other => other?,
    }
  }
  Ok(())
}

/// Refuses changing or ending a membership of `project` the caller could
/// not have given there.
pub(crate) async fn may_replace_in(
  conn: &mut PgConnection,
  access: &OrgAccess,
  project: Uuid,
  role: ProjectRole,
  custom_role_id: Option<Uuid>,
) -> ApiResult<()> {
  let custom = match custom_role_id {
    Some(id) => access::custom_role(&mut *conn, access.org_id, id).await?,
    None => None,
  };
  access.may_grant_in(project, role, custom.as_ref())
}

/// A role in `project` as a request names it, checked as [`org_role`] is,
/// against what the caller holds in that project.
pub(crate) async fn project_role(
  conn: &mut PgConnection,
  access: &OrgAccess,
  project: Uuid,
  role: ProjectRole,
  custom_role_id: Option<Uuid>,
) -> ApiResult<(ProjectRole, Option<CustomRole>)> {
  let Some(id) = custom_role_id else {
    access.may_grant_in(project, role, None)?;
    return Ok((role, None));
  };
  let custom = access::custom_role(&mut *conn, access.org_id, id)
    .await?
    .ok_or_else(|| ApiError::invalid("customRoleId", "no such role"))?;
  access.may_grant_in(project, ProjectRole::Viewer, Some(&custom))?;
  Ok((ProjectRole::Viewer, Some(custom)))
}
