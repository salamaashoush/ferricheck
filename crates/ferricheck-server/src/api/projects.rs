use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{DefaultAccess, ProjectRole, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{self, AccessSource, Held, OrgAction, ProjectAction};
use crate::api::audit;
use crate::api::keys::{KeyCreated, NewKey};
use crate::api::types::{non_empty, required, slugify};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::scopes::Scopes;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_project, update, delete))
    .routes(routes!(list_members, put_member))
    .routes(routes!(remove_member))
    .routes(routes!(create_key))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub default_access: DefaultAccess,
  /// The caller's role here.
  pub role: ProjectRole,
  /// What the caller may do here.
  pub can: Vec<ProjectAction>,
  pub checks: i64,
  /// Open incidents on the project's checks.
  pub failing: i64,
  pub created_at: DateTime<Utc>,
}

struct ProjectRow {
  id: Uuid,
  slug: String,
  name: String,
  default_access: String,
  checks: i64,
  failing: i64,
  created_at: DateTime<Utc>,
}

impl ProjectRow {
  fn view(self, role: ProjectRole, can: Vec<ProjectAction>) -> ApiResult<Project> {
    Ok(Project {
      id: self.id,
      slug: self.slug,
      name: self.name,
      default_access: self.default_access.parse()?,
      role,
      can,
      checks: self.checks,
      failing: self.failing,
      created_at: self.created_at,
    })
  }
}

async fn rows(state: &AppState, access: &OrgAccess, only: Option<Uuid>) -> ApiResult<Vec<ProjectRow>> {
  Ok(
    sqlx::query_as!(
      ProjectRow,
      r#"SELECT p.id, p.slug, p.name, p.default_access, p.created_at,
                (SELECT count(*) FROM checks c WHERE c.project_id = p.id) AS "checks!",
                (SELECT count(*) FROM incidents i JOIN checks c ON c.id = i.check_id
                 WHERE c.project_id = p.id AND i.status <> 'resolved') AS "failing!"
         FROM projects p
         WHERE p.org_id = $1 AND ($2::uuid[] IS NULL OR p.id = ANY($2)) AND ($3::uuid IS NULL OR p.id = $3)
         ORDER BY p.name"#,
      access.org_id,
      access.visible(),
      only,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

async fn fetch(state: &AppState, access: &OrgAccess, only: Option<Uuid>) -> ApiResult<Vec<Project>> {
  rows(state, access, only)
    .await?
    .into_iter()
    .map(|row| {
      let (role, can) = (access.read_in(row.id, "project")?, access.can_in(row.id));
      row.view(role, can)
    })
    .collect()
}

/// The projects the caller reaches, each with the caller's role and rights.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects", tag = "projects", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Project>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Project>>> {
  Ok(Json(fetch(&state, &access, None).await?))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{id}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Project)))]
async fn get_project(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Project>> {
  let (_, id) = path;
  access.read_in(id, "project")?;
  fetch(&state, &access, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("project"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
  pub name: String,
  pub slug: Option<String>,
  /// What everyone in the organization gets here; members by default.
  #[serde(default)]
  pub default_access: DefaultAccess,
}

/// Creates a project. A person who creates one becomes its admin.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects", tag = "projects", params(("org" = String, Path)),
  request_body = ProjectInput, responses((status = 201, body = Project)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<ProjectInput>,
) -> ApiResult<(StatusCode, Json<Project>)> {
  access.require(OrgAction::ProjectsCreate)?;
  let name = non_empty("name", &body.name, 80)?;
  let slug = slugify(body.slug.as_deref().unwrap_or(&name));
  if slug.is_empty() {
    return Err(match body.slug {
      Some(_) => ApiError::invalid("slug", "the slug needs a letter or digit"),
      None => ApiError::invalid("name", "the name needs a letter or digit"),
    });
  }
  let mut tx = state.db.begin().await?;
  let row = sqlx::query_as!(
    ProjectRow,
    r#"INSERT INTO projects (org_id, slug, name, default_access) VALUES ($1, $2, $3, $4)
       RETURNING id, slug, name, default_access, created_at, 0::bigint AS "checks!", 0::bigint AS "failing!""#,
    access.org_id,
    slug,
    name,
    body.default_access.as_str(),
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match body.slug {
    Some(_) => ApiError::from(error),
    None => ApiError::from(error).derived("slug", "name", || {
      format!("another project's name already makes the slug \"{slug}\"; choose another name")
    }),
  })?;
  if let Some(user) = access.actor.user_id() {
    grant(
      &mut tx,
      access.org_id,
      row.id,
      Principal::User(user),
      ProjectRole::Admin,
    )
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "project.created",
    &slug,
    json!({ "name": name, "projectId": row.id, "defaultAccess": body.default_access }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "project.updated",
    json!({ "projectId": row.id, "change": "created" }),
  )
  .await?;
  tx.commit().await?;
  // Only a person's credential or an admin's can create one, and either is
  // its admin now; the reach this request resolved predates it.
  let role = ProjectRole::Admin;
  Ok((StatusCode::CREATED, Json(row.view(role, access.can_as(role))?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPatch {
  pub name: Option<String>,
  pub slug: Option<String>,
  pub default_access: Option<DefaultAccess>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{id}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ProjectPatch, responses((status = 200, body = Project)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<ProjectPatch>,
) -> ApiResult<Json<Project>> {
  let (_, id) = path;
  access.allow(id, ProjectAction::ProjectEdit, "project")?;
  let name = body
    .name
    .as_deref()
    .map(|name| non_empty("name", name, 80))
    .transpose()?;
  let slug = body.slug.as_deref().map(slugify);
  if slug.as_ref().is_some_and(String::is_empty) {
    return Err(ApiError::invalid("slug", "the slug needs a letter or digit"));
  }
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, slug, default_access FROM projects WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  let after = sqlx::query!(
    "UPDATE projects SET name = coalesce($3, name), slug = coalesce($4, slug),
                         default_access = coalesce($5, default_access)
     WHERE id = $1 AND org_id = $2 RETURNING name, slug, default_access",
    id,
    access.org_id,
    name,
    slug,
    body.default_access.map(DefaultAccess::as_str),
  )
  .fetch_one(&mut *tx)
  .await?;
  let changes = audit::diff(
    &json!({ "name": before.name, "slug": before.slug, "defaultAccess": before.default_access }),
    &json!({ "name": after.name, "slug": after.slug, "defaultAccess": after.default_access }),
  );
  audit::record(
    &mut *tx,
    &access,
    "project.updated",
    id,
    json!({ "name": after.name, "changes": changes }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "project.updated",
    json!({ "projectId": id, "change": "updated" }),
  )
  .await?;
  if before.default_access != after.default_access {
    publish(&mut *tx, access.org_id, "access.updated", json!({ "projectId": id })).await?;
  }
  tx.commit().await?;
  fetch(&state, &access, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("project"))
}

/// Deletes the project's checks with it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{id}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.allow(id, ProjectAction::ProjectDelete, "project")?;
  let mut tx = state.db.begin().await?;
  let remaining = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM projects WHERE org_id = $1"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if remaining <= 1 {
    return Err(ApiError::Conflict(
      "an organization keeps at least one project".to_owned(),
    ));
  }
  sqlx::query!(
    "DELETE FROM runs WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1 AND org_id = $2)",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  let deleted = sqlx::query!("DELETE FROM projects WHERE id = $1 AND org_id = $2", id, access.org_id)
    .execute(&mut *tx)
    .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("project"));
  }
  audit::record(&mut *tx, &access, "project.deleted", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    "project.updated",
    json!({ "projectId": id, "change": "deleted" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// A role in one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGrant {
  pub project_id: Uuid,
  pub role: ProjectRole,
}

/// Who a membership is for.
#[derive(Debug, Clone, Copy)]
pub enum Principal<'a> {
  User(Uuid),
  /// An identity-provider group, as the provider names it.
  Group(&'a str),
  Key(Uuid),
}

/// Gives `principal` `role` in `project` inside `tx`, replacing what it held
/// there; answers the membership's id.
pub(crate) async fn grant(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  project: Uuid,
  principal: Principal<'_>,
  role: ProjectRole,
) -> ApiResult<Uuid> {
  let id = match principal {
    Principal::User(user) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, user_id, role) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, user_id) DO UPDATE SET role = EXCLUDED.role RETURNING id",
        org,
        project,
        user,
        role.as_str(),
      )
      .fetch_one(&mut **tx)
      .await?
    },
    Principal::Group(name) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, group_name, role) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, group_name) DO UPDATE SET role = EXCLUDED.role RETURNING id",
        org,
        project,
        name,
        role.as_str(),
      )
      .fetch_one(&mut **tx)
      .await?
    },
    Principal::Key(key) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, key_id, role) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, key_id) DO UPDATE SET role = EXCLUDED.role RETURNING id",
        org,
        project,
        key,
        role.as_str(),
      )
      .fetch_one(&mut **tx)
      .await?
    },
  };
  Ok(id)
}

/// Memberships a request names, each project once and in the organization.
pub(crate) async fn valid_grants(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  grants: &[ProjectGrant],
) -> ApiResult<Vec<ProjectGrant>> {
  let ids: BTreeSet<Uuid> = grants.iter().map(|grant| grant.project_id).collect();
  if ids.len() != grants.len() {
    return Err(ApiError::invalid("projects", "name each project once"));
  }
  let ids: Vec<Uuid> = ids.into_iter().collect();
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
  Ok(grants.to_vec())
}

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
  pub id: Uuid,
  pub role: ProjectRole,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonAccess {
  pub user_id: Uuid,
  pub name: String,
  pub email: String,
  pub org_role: Role,
  /// Their role here; `null` when they do not reach the project.
  pub role: Option<ProjectRole>,
  /// Why they hold it.
  pub source: Option<AccessSource>,
  /// Their own membership here, which the project's admins change.
  pub membership: Option<Membership>,
  /// Deactivated by the identity provider: no access anywhere.
  pub suspended: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupAccess {
  /// As the identity provider names it.
  pub name: String,
  pub membership: Membership,
  /// How many people in the organization are in the group now.
  pub people: usize,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeyAccess {
  pub key_id: Uuid,
  pub name: String,
  pub prefix: String,
  pub org_role: Role,
  pub role: Option<ProjectRole>,
  pub source: Option<AccessSource>,
  pub membership: Option<Membership>,
  pub last_used_at: Option<DateTime<Utc>>,
}

/// Who reaches a project, in what role, and why. Its admins also see the
/// people of the organization it does not reach, to add them, every API
/// key, and group names the identity provider has reported.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAccess {
  pub project_id: Uuid,
  pub default_access: DefaultAccess,
  pub people: Vec<PersonAccess>,
  pub groups: Vec<GroupAccess>,
  pub keys: Vec<KeyAccess>,
  /// Groups with no membership here yet, as suggestions.
  pub known_groups: Vec<String>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{id}/members", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = ProjectAccess)))]
async fn list_members(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<ProjectAccess>> {
  let (_, id) = path;
  access.read_in(id, "project")?;
  let managing = access.may(id, ProjectAction::AccessEdit);
  let default: DefaultAccess = sqlx::query_scalar!(
    "SELECT default_access FROM projects WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("project"))?
  .parse()?;
  let members = Members::of(&state, id).await?;
  let groups_of = groups_holding(&state, access.org_id, &members).await?;
  let people = people(&state, access.org_id, default, &members, &groups_of, managing).await?;
  let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
  for name in groups_of.values().flatten() {
    *counts.entry(name.as_str()).or_default() += 1;
  }
  let groups = members
    .groups
    .iter()
    .map(|(name, membership)| GroupAccess {
      name: name.clone(),
      membership: *membership,
      people: counts.get(name.as_str()).copied().unwrap_or(0),
    })
    .collect();
  let (keys, known_groups) = if managing {
    (
      keys_reaching(&state, access.org_id, default, &members.keys).await?,
      known_groups(&state, access.org_id, &members.groups).await?,
    )
  } else {
    (Vec::new(), Vec::new())
  };
  Ok(Json(ProjectAccess {
    project_id: id,
    default_access: default,
    people,
    groups,
    keys,
    known_groups,
  }))
}

/// A project's memberships, by principal.
#[derive(Default)]
struct Members {
  users: BTreeMap<Uuid, Membership>,
  groups: BTreeMap<String, Membership>,
  keys: BTreeMap<Uuid, Membership>,
}

impl Members {
  async fn of(state: &AppState, project: Uuid) -> ApiResult<Self> {
    let rows = sqlx::query!(
      "SELECT id, user_id, group_name, key_id, role FROM project_members WHERE project_id = $1",
      project
    )
    .fetch_all(&state.db)
    .await?;
    let mut members = Self::default();
    for row in rows {
      let membership = Membership {
        id: row.id,
        role: row.role.parse()?,
      };
      match (row.user_id, row.group_name, row.key_id) {
        (Some(user), _, _) => {
          members.users.insert(user, membership);
        },
        (_, Some(group), _) => {
          members.groups.insert(group, membership);
        },
        (_, _, Some(key)) => {
          members.keys.insert(key, membership);
        },
        _ => {},
      }
    }
    Ok(members)
  }
}

/// The groups holding a membership here that each person is in.
async fn groups_holding(state: &AppState, org: Uuid, members: &Members) -> ApiResult<BTreeMap<Uuid, Vec<String>>> {
  let names: Vec<String> = members.groups.keys().cloned().collect();
  let rows = sqlx::query!(
    r#"SELECT i.user_id AS "user_id!", g AS "name!" FROM sso_identities i, unnest(i.groups) g
       WHERE i.org_id = $1 AND g = ANY($2)
       UNION
       SELECT gm.user_id, sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
       WHERE sg.org_id = $1 AND sg.display_name = ANY($2)"#,
    org,
    &names,
  )
  .fetch_all(&state.db)
  .await?;
  let mut groups_of: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
  for row in rows {
    groups_of.entry(row.user_id).or_default().push(row.name);
  }
  Ok(groups_of)
}

/// The people of the organization with their standing here: those who
/// reach the project or hold a membership in it, and for its admins
/// everyone else too.
async fn people(
  state: &AppState,
  org: Uuid,
  default: DefaultAccess,
  members: &Members,
  groups_of: &BTreeMap<Uuid, Vec<String>>,
  managing: bool,
) -> ApiResult<Vec<PersonAccess>> {
  let rows = sqlx::query!(
    r#"SELECT m.user_id, u.name, u.email::text AS "email!", m.role, m.suspended_at IS NOT NULL AS "suspended!"
       FROM memberships m JOIN users u ON u.id = m.user_id WHERE m.org_id = $1 ORDER BY u.name, u.email"#,
    org
  )
  .fetch_all(&state.db)
  .await?;
  let mut people = Vec::with_capacity(rows.len());
  for person in rows {
    let org_role: Role = person.role.parse()?;
    let membership = members.users.get(&person.user_id).copied();
    let mut held: Vec<Held> = membership
      .iter()
      .map(|membership| Held {
        role: membership.role,
        group: None,
      })
      .collect();
    for group in groups_of.get(&person.user_id).into_iter().flatten() {
      if let Some(membership) = members.groups.get(group) {
        held.push(Held {
          role: membership.role,
          group: Some(group.clone()),
        });
      }
    }
    let standing = if person.suspended {
      None
    } else {
      access::standing(org_role, default, &held)
    };
    if standing.is_none() && membership.is_none() && !managing {
      continue;
    }
    people.push(PersonAccess {
      user_id: person.user_id,
      name: person.name,
      email: person.email,
      org_role,
      role: standing.as_ref().map(|standing| standing.role),
      source: standing.map(|standing| standing.source),
      membership,
      suspended: person.suspended,
    });
  }
  Ok(people)
}

/// Every live API key of the organization with its standing in the
/// project, a scoped key's capped at what its scopes allow.
async fn keys_reaching(
  state: &AppState,
  org: Uuid,
  default: DefaultAccess,
  members: &BTreeMap<Uuid, Membership>,
) -> ApiResult<Vec<KeyAccess>> {
  let rows = sqlx::query!(
    "SELECT id, name, prefix, role, scopes, last_used_at FROM api_keys
     WHERE org_id = $1 AND revoked_at IS NULL AND oidc_claims IS NULL AND (expires_at IS NULL OR expires_at > now())
     ORDER BY name, id",
    org
  )
  .fetch_all(&state.db)
  .await?;
  let mut keys = Vec::with_capacity(rows.len());
  for row in rows {
    let org_role: Role = row.role.parse()?;
    let membership = members.get(&row.id).copied();
    let held: Vec<Held> = membership
      .iter()
      .map(|membership| Held {
        role: membership.role,
        group: None,
      })
      .collect();
    let mut standing = access::standing(org_role, default, &held);
    if let (Some(standing), Some(names)) = (standing.as_mut(), &row.scopes) {
      let scopes = names.iter().map(|name| name.parse()).collect::<Result<Vec<_>, _>>()?;
      standing.role = standing.role.min(access::scope_cap(Scopes::of(&scopes)));
    }
    keys.push(KeyAccess {
      key_id: row.id,
      name: row.name,
      prefix: row.prefix,
      org_role,
      role: standing.as_ref().map(|standing| standing.role),
      source: standing.map(|standing| standing.source),
      membership,
      last_used_at: row.last_used_at,
    });
  }
  Ok(keys)
}

/// Group names the identity provider has reported or SCIM provisioned, and
/// those the organization maps to roles, that hold no membership here.
async fn known_groups(state: &AppState, org: Uuid, members: &BTreeMap<String, Membership>) -> ApiResult<Vec<String>> {
  let names = sqlx::query_scalar!(
    r#"SELECT DISTINCT name AS "name!" FROM (
         SELECT unnest(groups) AS name FROM sso_identities WHERE org_id = $1
         UNION SELECT display_name FROM scim_groups WHERE org_id = $1
         UNION SELECT group_name FROM group_roles WHERE org_id = $1
       ) known ORDER BY 1"#,
    org
  )
  .fetch_all(&state.db)
  .await?;
  Ok(names.into_iter().filter(|name| !members.contains_key(name)).collect())
}

/// Exactly one of `userId`, `groupName` and `keyId`.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberInput {
  /// A member of the organization.
  pub user_id: Option<Uuid>,
  /// An identity-provider group, as the provider names it.
  pub group_name: Option<String>,
  /// One of the organization's API keys.
  pub key_id: Option<Uuid>,
  pub role: ProjectRole,
}

/// Gives a person, group or key of the organization a role in the project,
/// replacing the one they held here. Inviting someone new to the
/// organization is its admins' work.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{id}/members", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = MemberInput, responses((status = 204)))]
async fn put_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<MemberInput>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.allow(id, ProjectAction::AccessEdit, "project")?;
  let group = body
    .group_name
    .as_deref()
    .map(|name| required("groupName", name, 256))
    .transpose()?;
  let principal = match (body.user_id, group.as_deref(), body.key_id) {
    (Some(user), None, None) => Principal::User(user),
    (None, Some(group), None) => Principal::Group(group),
    (None, None, Some(key)) => Principal::Key(key),
    _ => {
      return Err(ApiError::Unprocessable(
        "name exactly one of userId, groupName and keyId".to_owned(),
      ));
    },
  };
  let mut tx = state.db.begin().await?;
  match principal {
    Principal::User(user) => {
      let member = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM memberships WHERE org_id = $1 AND user_id = $2) AS "e!""#,
        access.org_id,
        user
      )
      .fetch_one(&mut *tx)
      .await?;
      if !member {
        return Err(ApiError::invalid("userId", "not a member of the organization"));
      }
    },
    Principal::Key(key) => {
      let live = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM api_keys WHERE org_id = $1 AND id = $2 AND revoked_at IS NULL
                          AND oidc_claims IS NULL) AS "e!""#,
        access.org_id,
        key
      )
      .fetch_one(&mut *tx)
      .await?;
      if !live {
        return Err(ApiError::invalid("keyId", "unknown API key"));
      }
    },
    Principal::Group(_) => {},
  }
  let membership = grant(&mut tx, access.org_id, id, principal, body.role).await?;
  audit::record(
    &mut *tx,
    &access,
    "project.member_set",
    id,
    json!({ "membershipId": membership, "userId": body.user_id, "groupName": group, "keyId": body.key_id,
            "role": body.role }),
  )
  .await?;
  publish(&mut *tx, access.org_id, "access.updated", json!({ "projectId": id })).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{id}/members/{member}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path), ("member" = Uuid, Path, description = "The membership's id")),
  responses((status = 204)))]
async fn remove_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id, member) = path;
  access.allow(id, ProjectAction::AccessEdit, "project")?;
  let mut tx = state.db.begin().await?;
  let removed = sqlx::query!(
    "DELETE FROM project_members WHERE id = $1 AND project_id = $2 AND org_id = $3
     RETURNING user_id, group_name, key_id, role",
    member,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("membership"))?;
  audit::record(
    &mut *tx,
    &access,
    "project.member_removed",
    id,
    json!({ "membershipId": member, "userId": removed.user_id, "groupName": removed.group_name,
            "keyId": removed.key_id, "role": removed.role }),
  )
  .await?;
  publish(&mut *tx, access.org_id, "access.updated", json!({ "projectId": id })).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKeyInput {
  pub name: String,
  /// The key's role in this project, the only one it reaches.
  pub role: ProjectRole,
  pub expires_at: Option<DateTime<Utc>>,
}

/// Makes an API key for this project alone: a guest of the organization
/// holding `role` here. Its token is shown once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{id}/api-keys", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ProjectKeyInput,
  responses((status = 201, body = KeyCreated)))]
async fn create_key(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<ProjectKeyInput>,
) -> ApiResult<(StatusCode, Json<KeyCreated>)> {
  let (_, id) = path;
  access.allow(id, ProjectAction::AccessEdit, "project")?;
  let grants = [ProjectGrant {
    project_id: id,
    role: body.role,
  }];
  let mut tx = state.db.begin().await?;
  valid_grants(&mut tx, access.org_id, &grants).await?;
  let (key, token) = crate::api::keys::insert(
    &mut tx,
    &access,
    NewKey {
      name: &body.name,
      role: Role::Guest,
      scopes: None,
      projects: &grants,
      expires_at: body.expires_at,
    },
  )
  .await?;
  grant(&mut tx, access.org_id, id, Principal::Key(key), body.role).await?;
  publish(&mut *tx, access.org_id, "access.updated", json!({ "projectId": id })).await?;
  tx.commit().await?;
  let key = crate::api::keys::load(&state.db, access.org_id, Some(key))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("API key"))?;
  Ok((StatusCode::CREATED, Json(KeyCreated { key, token })))
}
