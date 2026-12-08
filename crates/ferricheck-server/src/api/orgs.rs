use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::network::{Departure, Teller};
use crate::api::projects::ProjectGrant;
use crate::api::types::Page;
use crate::api::types::{non_empty, slugify};
use crate::auth::{Actor, Auth, Client, ClientIp, OrgAccess};
use crate::crypto::{hash_token, new_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::mail::Mail;
use crate::state::AppState;

/// Maximum Free-plan organizations one user may own when commercial plans are active.
pub const MAX_FREE_ORGS_PER_USER: i64 = 2;

/// Organization invitations allowed per organization per hour.
const INVITE_ORG_QUOTA: Quota = Quota {
  name: "org-invite",
  limit: 20,
  window: std::time::Duration::from_hours(1),
};

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_orgs, create))
    .routes(routes!(get_org, update_org, delete_org))
    .routes(routes!(list_members))
    .routes(routes!(update_member, remove_member))
    .routes(routes!(leave_org))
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

/// The web app's own top-level pages and the paths its server answers
/// itself. An organization lives at `/{slug}`, so one of these as a slug
/// would put its home under another page; `organizations_slug_reserved`
/// in the schema holds the same list, and a test reads the route tree and
/// the server's proxied paths so a new page cannot reopen the gap.
pub const RESERVED_ORG_SLUGS: &[&str] = &[
  "account",
  "api",
  "assets",
  "authorize",
  "device",
  "docs",
  "forgot-password",
  "install",
  "invite",
  "login",
  "mcp",
  "network-recovery",
  "onboarding",
  "orgs",
  "ping",
  "reset-password",
  "respond",
  "runner",
  "scim",
  "shared",
  "signup",
  "sockets",
  "status",
  "trace",
  "tunnel",
  "verify-email",
];

fn refuse_reserved(slug: &str) -> ApiResult<()> {
  if RESERVED_ORG_SLUGS.contains(&slug) {
    return Err(ApiError::invalid(
      "slug",
      format!("{slug} is a page of ferricheck and cannot name an organization"),
    ));
  }
  Ok(())
}

/// Creates an organization owned by `owner`, inside `tx`. It has no
/// project until its owner names the first one.
pub async fn create_org(
  tx: &mut Transaction<'_, Postgres>,
  owner: Uuid,
  name: &str,
  slug: Option<&str>,
) -> ApiResult<OrgSummary> {
  let name = non_empty("organization name", name, 80)?;
  let base = slug.map_or_else(|| slugify(&name), slugify);
  if base.len() < 3 {
    return Err(ApiError::invalid(
      if slug.is_some() { "slug" } else { "name" },
      "pick a slug of at least 3 letters or digits",
    ));
  }
  if slug.is_some() {
    refuse_reserved(&base)?;
  }
  // An explicit slug must be free; a derived one gets a suffix until it is.
  let mut candidate = base.clone();
  for attempt in 1..=20 {
    let taken = RESERVED_ORG_SLUGS.contains(&candidate.as_str())
      || sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM organizations WHERE slug = $1) AS "e!""#,
        candidate
      )
      .fetch_one(&mut **tx)
      .await?;
    if !taken {
      break;
    }
    if slug.is_some() {
      return Err(ApiError::conflict_on("slug", "that organization slug is taken"));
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
  Ok(OrgSummary {
    id,
    slug: candidate,
    name,
    plan: "free".to_owned(),
    role: Role::Owner.as_str().to_owned(),
  })
}

/// List your organizations.
#[utoipa::path(get, path = "/api/v1/orgs", tag = "organizations", responses((status = 200, body = Page<OrgSummary>)))]
async fn list_orgs(State(state): State<AppState>, auth: Auth, ip: ClientIp) -> ApiResult<Json<Page<OrgSummary>>> {
  Ok(Json(Page::all(
    crate::api::auth::load_me(&state, auth.user()?, ip.0)
      .await?
      .organizations,
  )))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CreateOrg {
  pub name: String,
  pub slug: Option<String>,
  /// Its first project, made with it in one transaction, as onboarding
  /// does, so a refused project leaves no organization behind. A refusal
  /// names the field as `project.name` or `project.slug`.
  pub project: Option<FirstProject>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct FirstProject {
  pub name: String,
  pub slug: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedOrg {
  #[serde(flatten)]
  pub organization: OrgSummary,
  /// The first project's slug, when one was asked for.
  pub project: Option<String>,
}

/// Create an organization.
///
/// With `project`, its first project too, in the same transaction.
#[utoipa::path(post, path = "/api/v1/orgs", tag = "organizations", request_body = CreateOrg,
  responses((status = 201, body = CreatedOrg)))]
async fn create(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<CreateOrg>,
) -> ApiResult<(StatusCode, Json<CreatedOrg>)> {
  let user = auth.user()?;
  if body.name.trim().is_empty() {
    return Err(ApiError::invalid("name", "name the organization"));
  }
  if let Some(slug) = body.slug.as_deref() {
    let normalized = slugify(slug);
    if normalized.len() < 3 {
      return Err(ApiError::invalid("slug", "pick a slug of at least 3 letters or digits"));
    }
    refuse_reserved(&normalized)?;
  }
  let project = body
    .project
    .as_ref()
    .map(|project| {
      if project.name.trim().is_empty() {
        return Err(ApiError::invalid("project.name", "name the first project"));
      }
      let name = non_empty("name", &project.name, 80)?;
      let slug = crate::api::projects::project_slug(project.slug.as_deref(), &name).map_err(|e| e.within("project"))?;
      Ok((name, slug))
    })
    .transpose()?;
  let mut tx = state.db.begin().await?;
  if state.plans_active() {
    let verified = sqlx::query_scalar!(
      r#"SELECT email_verified_at IS NOT NULL AS "verified!" FROM users WHERE id = $1 FOR UPDATE"#,
      user
    )
    .fetch_one(&mut *tx)
    .await?;
    let owned = sqlx::query!(
      r#"SELECT count(*) AS "total!",
                count(*) FILTER (WHERE coalesce(b.plan, 'free') = 'free') AS "free!"
         FROM memberships m
         JOIN organizations o ON o.id = m.org_id
         LEFT JOIN organization_billing b ON b.org_id = o.id
         WHERE m.user_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL AND o.deletion_requested_at IS NULL"#,
      user
    )
    .fetch_one(&mut *tx)
    .await?;
    if state.email_enabled() && owned.total >= 1 && !verified {
      return Err(ApiError::Forbidden(
        "verify your email address before creating another organization",
      ));
    }
    if owned.free >= MAX_FREE_ORGS_PER_USER {
      return Err(ApiError::plan_limit(format!(
        "you can own at most {MAX_FREE_ORGS_PER_USER} Free-plan organizations; upgrade an existing organization first"
      )));
    }
  }
  let org = create_org(&mut tx, user, &body.name, body.slug.as_deref()).await?;
  let actor = crate::api::auth::person(user, "session", &client);
  audit::write(
    &mut *tx,
    audit::Scope::Org(org.id),
    actor,
    "organization.created",
    &org.slug,
    json!({ "name": org.name }),
  )
  .await?;
  let project = match project {
    Some((name, slug)) => {
      let new = crate::api::projects::NewProject {
        name: &name,
        slug: &slug,
        description: "",
        default_access: ferricheck_core::DefaultAccess::default(),
      };
      Some(
        crate::api::projects::create_in(&mut tx, org.id, actor, &new)
          .await?
          .slug()
          .to_owned(),
      )
    },
    None => None,
  };
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(CreatedOrg {
      organization: org,
      project,
    }),
  ))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  /// The caller's role here.
  pub role: Role,
  /// What the caller may do across the organization.
  pub can: Vec<OrgAction>,
  /// Members without a second factor are refused, except in sessions from
  /// the organization's own identity provider.
  pub require_mfa: bool,
  /// Members may create projects; admins always may.
  pub members_create_projects: bool,
  /// For an owner: the network allowlist is in force and no owner holds a
  /// recovery code, so one should take a code now.
  pub network_needs_recovery_code: bool,
  pub created_at: DateTime<Utc>,
}

/// Whether to show the caller that the allowlist has no code an owner holds.
async fn needs_code(state: &AppState, access: &OrgAccess) -> ApiResult<bool> {
  if access.role != Role::Owner {
    return Ok(false);
  }
  let mut conn = state.db.acquire().await?;
  Ok(crate::api::network::needs_recovery_code(&mut conn, access.org_id).await?)
}

/// Get an organization.
#[utoipa::path(get, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Organization)))]
async fn get_org(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Organization>> {
  let row = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, coalesce(b.plan, 'free') AS "plan!",
              o.require_mfa, o.members_create_projects, o.created_at
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.id = $1"#,
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(Organization {
    id: row.id,
    slug: row.slug,
    name: row.name,
    plan: row.plan,
    role: access.role,
    can: access.can(),
    require_mfa: row.require_mfa,
    members_create_projects: row.members_create_projects,
    network_needs_recovery_code: needs_code(&state, &access).await?,
    created_at: row.created_at,
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOrg {
  pub name: Option<String>,
  pub slug: Option<String>,
  pub require_mfa: Option<bool>,
  pub members_create_projects: Option<bool>,
}

/// Update an organization.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  request_body = UpdateOrg, responses((status = 200, body = Organization)))]
async fn update_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<UpdateOrg>,
) -> ApiResult<Json<Organization>> {
  access.require(OrgAction::OrganizationEdit)?;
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
  if let Some(slug) = &slug {
    refuse_reserved(slug)?;
  }
  // Whoever turns the policy on must already meet it, or they lock
  // themselves out with it.
  if body.require_mfa == Some(true) && !access.actor.meets_mfa(access.org_id) {
    return Err(ApiError::Unprocessable(
      "turn on two-factor authentication for your own account and sign in with it first".to_owned(),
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
    r#"UPDATE organizations SET name = coalesce($2, name), slug = coalesce($3, slug), require_mfa = coalesce($4, require_mfa),
                              members_create_projects = coalesce($5, members_create_projects)
       WHERE id = $1
       RETURNING id, slug, name,
                 coalesce((SELECT b.plan FROM organization_billing b WHERE b.org_id = organizations.id), 'free') AS "plan!",
                 require_mfa, members_create_projects, created_at"#,
    access.org_id,
    name,
    slug,
    body.require_mfa,
    body.members_create_projects,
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
    json!({ "name": row.name, "changes": changes, "requireMfa": body.require_mfa,
            "membersCreateProjects": body.members_create_projects }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(Organization {
    id: row.id,
    slug: row.slug,
    name: row.name,
    plan: row.plan,
    role: access.role,
    can: access.can(),
    require_mfa: row.require_mfa,
    members_create_projects: row.members_create_projects,
    network_needs_recovery_code: needs_code(&state, &access).await?,
    created_at: row.created_at,
  }))
}

/// Delete an organization.
///
/// Deletes the organization and everything in it, artifacts included. It
/// disappears at once: members lose access, keys and runner tokens stop
/// working, nothing more runs, public status pages go dark and the slug is
/// free. The maintenance loop then removes its artifacts from storage and
/// its rows, once the audit stream has carried this request out (or after
/// an hour, if that stream is failing). A Stripe subscription is cancelled
/// at once: browser time up to the last full hour is reported first, and
/// Stripe draws up the final invoice.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}", tag = "organizations", params(("org" = String, Path)),
  responses((status = 202)))]
async fn delete_org(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  access.require(OrgAction::OrganizationDelete)?;
  let mut tx = state.db.begin().await?;
  crate::api::checks::hold_schedules(&mut tx, crate::api::checks::Scheduled::Organization(access.org_id)).await?;
  audit::record(
    &mut *tx,
    &access,
    "organization.deletion_requested",
    &access.slug,
    json!({}),
  )
  .await?;
  if let Some(subscription) = state.billing.end_subscription(&mut tx, access.org_id).await? {
    audit::record(
      &mut *tx,
      &access,
      "billing.cancellation_requested",
      &access.slug,
      json!({ "subscription": subscription, "reason": "organization deleted" }),
    )
    .await?;
  }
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
  let pages = sqlx::query_scalar!(
    "UPDATE status_pages SET published = false, custom_domain = NULL, domain_verified_at = NULL WHERE org_id = $1 RETURNING id",
    access.org_id
  )
  .fetch_all(&mut *tx)
  .await?;
  for page in pages {
    crate::api::status::changed(&mut tx, access.org_id, page).await?;
  }
  tx.commit().await?;
  Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Member {
  pub user_id: Uuid,
  pub name: String,
  pub email: String,
  /// A custom role's base for someone holding one.
  pub role: Role,
  /// The custom role they hold, if any.
  pub custom_role_id: Option<Uuid>,
  /// Their own memberships, in the projects the caller reaches.
  pub projects: Vec<ProjectGrant>,
  /// Deactivated by the identity provider: still listed, no access.
  pub suspended: bool,
  /// Has a second factor enrolled.
  pub mfa_enabled: bool,
  pub joined_at: DateTime<Utc>,
}

/// List members.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/members", tag = "organizations", params(crate::api::types::Cursor, ("org" = String, Path)),
  responses((status = 200, body = Page<Member>)))]
async fn list_members(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<Member>>> {
  let rows = sqlx::query!(
    r#"SELECT u.id AS user_id, u.name, u.email::text AS "email!", m.role, m.custom_role_id,
              m.suspended_at IS NOT NULL AS "suspended!",
              (u.totp_enabled_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys pk WHERE pk.user_id = u.id)) AS "mfa!",
              m.created_at AS joined_at,
              coalesce((SELECT array_agg(pm.project_id ORDER BY pm.project_id) FROM project_members pm
                        WHERE pm.org_id = m.org_id AND pm.user_id = m.user_id
                          AND ($2::uuid[] IS NULL OR pm.project_id = ANY($2))), '{}') AS "project_ids!",
              coalesce((SELECT array_agg(pm.role ORDER BY pm.project_id) FROM project_members pm
                        WHERE pm.org_id = m.org_id AND pm.user_id = m.user_id
                          AND ($2::uuid[] IS NULL OR pm.project_id = ANY($2))), '{}') AS "project_roles!",
              coalesce((SELECT array_agg(coalesce(pm.custom_role_id, '00000000-0000-0000-0000-000000000000'::uuid)
                                         ORDER BY pm.project_id) FROM project_members pm
                        WHERE pm.org_id = m.org_id AND pm.user_id = m.user_id
                          AND ($2::uuid[] IS NULL OR pm.project_id = ANY($2))), '{}') AS "project_custom_roles!"
       FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 ORDER BY m.created_at"#,
    access.org_id,
    access.reachable(),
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
        role: row.role.parse()?,
        custom_role_id: row.custom_role_id,
        projects: grants_of(&row.project_ids, &row.project_roles, &row.project_custom_roles)?,
        suspended: row.suspended,
        mfa_enabled: row.mfa,
        joined_at: row.joined_at,
      })
    })
    .collect::<ApiResult<_>>()?;
  Ok(Json(Page::after(members, &cursor, |item| item.user_id)))
}

/// Memberships as queries aggregate them: parallel arrays of projects,
/// roles and custom roles (the nil id for none).
fn grants_of(projects: &[Uuid], roles: &[String], custom: &[Uuid]) -> ApiResult<Vec<ProjectGrant>> {
  projects
    .iter()
    .zip(roles)
    .zip(custom)
    .map(|((project_id, role), custom)| {
      Ok(ProjectGrant {
        project_id: *project_id,
        role: role.parse()?,
        custom_role_id: (!custom.is_nil()).then_some(*custom),
      })
    })
    .collect()
}

/// A built-in role, or one of the organization's custom roles.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMember {
  pub role: Option<Role>,
  pub custom_role_id: Option<Uuid>,
}

/// Change a member's role.
///
/// Owners manage owners; admins manage everyone else. An organization
/// always keeps at least one owner. A member's project memberships stay
/// whatever their role becomes.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/members/{user}", tag = "organizations",
  params(("org" = String, Path), ("user" = Uuid, Path)), request_body = UpdateMember, responses((status = 204)))]
async fn update_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<UpdateMember>,
) -> ApiResult<StatusCode> {
  let (_, user) = path;
  access.require(OrgAction::MembersManage)?;
  let mut tx = state.db.begin().await?;
  lock_org(&mut tx, access.org_id).await?;
  let held = sqlx::query!(
    "SELECT role, custom_role_id FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("member"))?;
  let current: Role = held.role.parse()?;
  let (role, custom) = crate::api::roles::org_role(&mut tx, &access, body.role, body.custom_role_id).await?;
  // Someone holding more than the caller could give is not theirs to change.
  crate::api::roles::may_replace(&mut tx, &access, current, held.custom_role_id).await?;
  if current == Role::Owner && role != Role::Owner {
    let departure = if access.actor.user_id() == Some(user) {
      Departure::Own
    } else {
      Departure::ByOther
    };
    ensure_another_owner(&mut tx, Teller::of(&state), access.org_id, user, departure).await?;
  }
  let custom_id = custom.map(|custom| custom.id);
  sqlx::query!(
    "UPDATE memberships SET role = $3, custom_role_id = $4 WHERE org_id = $1 AND user_id = $2",
    access.org_id,
    user,
    role.as_str(),
    custom_id,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "member.role_changed",
    user,
    json!({ "from": current, "fromCustomRoleId": held.custom_role_id, "to": role, "toCustomRoleId": custom_id }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AccessUpdated,
    json!({ "userId": user }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Requires that the acting user (or an active owner of the organization when
/// acting via an API key) has verified their email address, whenever commercial
/// plans and outbound email are both active.
pub(crate) async fn require_verified_email(state: &AppState, access: &OrgAccess) -> ApiResult<()> {
  if !state.plans_active() || !state.email_enabled() {
    return Ok(());
  }
  let verified = match access.actor.user_id() {
    Some(user_id) => {
      sqlx::query_scalar!(
        r#"SELECT email_verified_at IS NOT NULL AS "verified!" FROM users WHERE id = $1"#,
        user_id
      )
      .fetch_one(&state.db)
      .await?
    },
    None => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM memberships m JOIN users u ON u.id = m.user_id
             WHERE m.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL AND u.email_verified_at IS NOT NULL
           ) AS "verified!""#,
        access.org_id
      )
      .fetch_one(&state.db)
      .await?
    },
  };
  if !verified {
    return Err(ApiError::Forbidden("verify your email address first"));
  }
  Ok(())
}

/// Locks the organization row inside `tx` and refuses adding or inviting a
/// member when the organization has reached its plan's `max_members` quota.
pub(crate) async fn ensure_member_capacity(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  include_pending_invitations: bool,
) -> ApiResult<()> {
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", org)
    .fetch_one(&mut **tx)
    .await?;
  let max = crate::api::data::effective_for(state, &mut **tx, org)
    .await?
    .max_members;
  let active = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM memberships WHERE org_id = $1 AND suspended_at IS NULL"#,
    org
  )
  .fetch_one(&mut **tx)
  .await?;
  let pending = if include_pending_invitations {
    sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM invitations
         WHERE org_id = $1 AND accepted_at IS NULL AND expires_at > now()"#,
      org
    )
    .fetch_one(&mut **tx)
    .await?
  } else {
    0
  };
  if active + pending >= max {
    return Err(ApiError::plan_limit(format!(
      "your plan allows at most {max} members; upgrade your plan or remove a member first"
    )));
  }
  Ok(())
}

/// Makes `user` a member of `org` in `role` inside `tx`, with the project
/// memberships `invitation` carries. A person already a member keeps the
/// role and memberships they have.
pub(crate) async fn join(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  user: Uuid,
  role: &str,
  invitation: Option<Uuid>,
) -> ApiResult<()> {
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", org)
    .fetch_one(&mut **tx)
    .await?;
  let already_member = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM memberships WHERE org_id = $1 AND user_id = $2) AS "e!""#,
    org,
    user
  )
  .fetch_one(&mut **tx)
  .await?;
  if !already_member {
    ensure_member_capacity(state, tx, org, false).await?;
  }
  sqlx::query!(
    "INSERT INTO memberships (org_id, user_id, role, custom_role_id)
     VALUES ($1, $2, $3, (SELECT custom_role_id FROM invitations WHERE id = $4 AND role = $3))
     ON CONFLICT DO NOTHING",
    org,
    user,
    role,
    invitation,
  )
  .execute(&mut **tx)
  .await?;
  if let Some(invitation) = invitation {
    sqlx::query!(
      "INSERT INTO project_members (org_id, project_id, user_id, role, custom_role_id)
       SELECT org_id, project_id, $2, role, custom_role_id FROM invitation_projects WHERE invitation_id = $1
       ON CONFLICT (project_id, user_id) DO NOTHING",
      invitation,
      user,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// Ends a membership, with the person's place in the organization's
/// provisioned groups and what they left behind there ([`cut_off`]).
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
  cut_off(tx, org, user).await
}

/// What a person's access to an organization ends with, whether they left,
/// were removed or were suspended: the API keys they made there are
/// revoked and the agents they connected leave it (an agent left in no
/// organization is revoked by the table's trigger), so bringing them back
/// restores neither. Their sessions stay, since a session is not of one
/// organization; every route and the event stream refuse it here at once
/// because the membership is gone or suspended.
pub(crate) async fn cut_off(tx: &mut Transaction<'_, Postgres>, org: Uuid, user: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE api_keys SET revoked_at = now() WHERE org_id = $1 AND created_by = $2 AND revoked_at IS NULL",
    org,
    user
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "DELETE FROM oauth_grant_orgs WHERE org_id = $1 AND user_id = $2",
    org,
    user
  )
  .execute(&mut **tx)
  .await?;
  crate::events::publish(
    &mut **tx,
    org,
    None,
    EventKind::AccessUpdated,
    json!({ "userId": user }),
  )
  .await
}

/// Takes the organization's row lock, which every change to who owns it,
/// or to the network allowlist and its recovery codes, takes first, before
/// any membership's: two changes at once cannot each count on the other's
/// owner, and none waits on a membership another holds while holding this.
/// `NO KEY UPDATE`, so rows naming the organization are still inserted.
pub(crate) async fn lock_org(tx: &mut sqlx::PgConnection, org: Uuid) -> ApiResult<()> {
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR NO KEY UPDATE", org)
    .fetch_one(&mut *tx)
    .await?;
  Ok(())
}

/// Refuses `leaving` ceasing to be an owner when they are the only one, and
/// lets their recovery code go ([`crate::api::network::release_owner`]).
pub(crate) async fn ensure_another_owner(
  tx: &mut Transaction<'_, Postgres>,
  teller: Teller<'_>,
  org: Uuid,
  leaving: Uuid,
  departure: Departure,
) -> ApiResult<()> {
  lock_org(tx, org).await?;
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
  // The owner leaving may hold the only recovery code an owner has.
  crate::api::network::release_owner(tx, teller, org, leaving, departure).await
}

/// Remove a member.
///
/// Removing someone else needs admin; leaving is [`leave_org`].
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/members/{user}", tag = "organizations",
  params(("org" = String, Path), ("user" = Uuid, Path)), responses((status = 204)))]
async fn remove_member(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, user) = path;
  access.require(OrgAction::MembersManage)?;
  if access.actor.user_id() == Some(user) {
    return Err(ApiError::Conflict(
      "you cannot remove yourself; another admin can".to_owned(),
    ));
  }
  let mut tx = state.db.begin().await?;
  lock_org(&mut tx, access.org_id).await?;
  let held = sqlx::query!(
    "SELECT role, custom_role_id FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("member"))?;
  let role: Role = held.role.parse()?;
  crate::api::roles::may_replace(&mut tx, &access, role, held.custom_role_id).await?;
  if role == Role::Owner {
    ensure_another_owner(&mut tx, Teller::of(&state), access.org_id, user, Departure::ByOther).await?;
  }
  leave(&mut tx, access.org_id, user).await?;
  audit::record(&mut *tx, &access, "member.removed", user, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Leave an organization.
///
/// The caller leaves the organization, losing every project in it. Its
/// last owner cannot until someone else is made owner.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/leave", tag = "organizations", params(("org" = String, Path)),
  responses((status = 204), (status = 409, description = "The caller is the organization's last owner")))]
async fn leave_org(State(state): State<AppState>, access: OrgAccess) -> ApiResult<StatusCode> {
  let Actor::User { user_id: user, .. } = &access.actor else {
    return Err(ApiError::Forbidden("only a person leaves an organization"));
  };
  let user = *user;
  let mut tx = state.db.begin().await?;
  lock_org(&mut tx, access.org_id).await?;
  let role: Role = sqlx::query_scalar!(
    "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2 FOR UPDATE",
    access.org_id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("membership"))?
  .parse()?;
  if role == Role::Owner {
    let others = sqlx::query_scalar!(
      "SELECT user_id FROM memberships WHERE org_id = $1 AND role = 'owner' AND user_id <> $2 AND suspended_at IS NULL",
      access.org_id,
      user
    )
    .fetch_all(&mut *tx)
    .await?;
    if others.is_empty() {
      return Err(ApiError::Conflict(
        "you are the organization's only owner; make someone else an owner before you leave".to_owned(),
      ));
    }
    crate::api::network::release_owner(&mut tx, Teller::of(&state), access.org_id, user, Departure::Own).await?;
  }
  leave(&mut tx, access.org_id, user).await?;
  audit::record(&mut *tx, &access, "member.left", user, json!({ "role": role })).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
  pub id: Uuid,
  pub email: String,
  /// A custom role's base for an invitation to one.
  pub role: Role,
  pub custom_role_id: Option<Uuid>,
  /// The memberships the invitee holds once they accept.
  pub projects: Vec<ProjectGrant>,
  pub expires_at: DateTime<Utc>,
  pub created_at: DateTime<Utc>,
}

/// List invitations.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/invitations", tag = "organizations", params(crate::api::types::Cursor, ("org" = String, Path)),
  responses((status = 200, body = Page<Invitation>)))]
async fn list_invitations(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<Invitation>>> {
  access.require(OrgAction::MembersManage)?;
  let rows = sqlx::query!(
    r#"SELECT i.id, i.email::text AS "email!", i.role, i.custom_role_id, i.expires_at, i.created_at,
              coalesce(array_agg(ip.project_id ORDER BY ip.project_id) FILTER (WHERE ip.project_id IS NOT NULL), '{}')
                AS "project_ids!",
              coalesce(array_agg(ip.role ORDER BY ip.project_id) FILTER (WHERE ip.project_id IS NOT NULL), '{}')
                AS "project_roles!",
              coalesce(array_agg(coalesce(ip.custom_role_id, '00000000-0000-0000-0000-000000000000'::uuid)
                                 ORDER BY ip.project_id) FILTER (WHERE ip.project_id IS NOT NULL), '{}')
                AS "project_custom_roles!"
       FROM invitations i
       LEFT JOIN invitation_projects ip ON ip.invitation_id = i.id
         AND EXISTS (SELECT 1 FROM projects p WHERE p.id = ip.project_id AND p.deleted_at IS NULL)
       WHERE i.org_id = $1 AND i.accepted_at IS NULL AND i.expires_at > now()
       GROUP BY i.id ORDER BY i.id DESC"#,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  let invitations = rows
    .into_iter()
    .map(|row| {
      Ok(Invitation {
        id: row.id,
        email: row.email,
        role: row.role.parse()?,
        custom_role_id: row.custom_role_id,
        projects: grants_of(&row.project_ids, &row.project_roles, &row.project_custom_roles)?,
        expires_at: row.expires_at,
        created_at: row.created_at,
      })
    })
    .collect::<ApiResult<_>>()?;
  Ok(Json(Page::after(invitations, &cursor, |item| item.id)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
  pub email: String,
  pub role: Option<Role>,
  /// One of the organization's custom roles, in place of `role`.
  pub custom_role_id: Option<Uuid>,
  /// Memberships the invitee holds once they accept; a guest reaches
  /// nothing else.
  #[serde(default)]
  pub projects: Vec<ProjectGrant>,
}

/// Invite a member.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/invitations", tag = "organizations", params(("org" = String, Path)),
  request_body = Invite, responses((status = 201, body = Invitation)))]
async fn invite(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<Invite>,
) -> ApiResult<(StatusCode, Json<Invitation>)> {
  access.require(OrgAction::MembersManage)?;
  require_verified_email(&state, &access).await?;
  let decision = limiter::take(
    &state.db,
    &[(format!("org-invite:{}", access.org_id), INVITE_ORG_QUOTA)],
  )
  .await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  if body.role == Some(Role::Owner) && body.custom_role_id.is_none() {
    return Err(ApiError::Unprocessable(
      "invite as admin, then promote to owner".to_owned(),
    ));
  }
  let email = body.email.trim().to_lowercase();
  email
    .parse::<lettre::Address>()
    .map_err(|_| ApiError::invalid("email", "that is not an email address"))?;
  let token = new_token("fci");
  let mut tx = state.db.begin().await?;
  ensure_member_capacity(&state, &mut tx, access.org_id, true).await?;
  let (role, custom) = crate::api::roles::org_role(&mut tx, &access, body.role, body.custom_role_id).await?;
  let custom_id = custom.map(|custom| custom.id);
  let projects = crate::api::projects::valid_grants(&mut tx, &access, &body.projects).await?;
  let row = sqlx::query!(
    r#"INSERT INTO invitations (org_id, email, role, custom_role_id, token_hash, invited_by, expires_at)
       VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
       RETURNING id, email::text AS "email!", expires_at, created_at"#,
    access.org_id,
    email,
    role.as_str(),
    custom_id,
    hash_token(&token),
    access.actor.user_id(),
    f64::from(state.config.invitation_seconds),
  )
  .fetch_one(&mut *tx)
  .await?;
  let ids: Vec<Uuid> = projects.iter().map(|grant| grant.project_id).collect();
  let roles: Vec<&str> = projects.iter().map(|grant| grant.role.as_str()).collect();
  let customs: Vec<Option<Uuid>> = projects.iter().map(|grant| grant.custom_role_id).collect();
  sqlx::query!(
    "INSERT INTO invitation_projects (invitation_id, org_id, project_id, role, custom_role_id)
     SELECT $1, $2, p, r, c FROM unnest($3::uuid[], $4::text[], $5::uuid[]) AS g(p, r, c)",
    row.id,
    access.org_id,
    &ids,
    roles.as_slice() as _,
    customs.as_slice() as _,
  )
  .execute(&mut *tx)
  .await?;
  let invitation = Invitation {
    id: row.id,
    email: row.email,
    role,
    custom_role_id: custom_id,
    projects,
    expires_at: row.expires_at,
    created_at: row.created_at,
  };
  audit::record(
    &mut *tx,
    &access,
    "member.invited",
    &email,
    json!({ "role": role, "customRoleId": custom_id, "projects": invitation.projects }),
  )
  .await?;
  send_invitation(&mut tx, &state, &access, &invitation, &token).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(invitation)))
}

/// Queues the invitation's email inside `tx`: who invited them, to what,
/// as what, and the link carrying `token`.
async fn send_invitation(
  tx: &mut sqlx::PgConnection,
  state: &AppState,
  access: &OrgAccess,
  invitation: &Invitation,
  token: &str,
) -> ApiResult<()> {
  let names = sqlx::query!(
    r#"SELECT o.name AS organization, (SELECT name FROM users WHERE id = $2) AS inviter,
              (SELECT name FROM org_roles WHERE id = $4) AS custom_role,
              coalesce((SELECT array_agg(p.name ORDER BY p.name) FROM projects p
                        WHERE p.id = ANY($3) AND p.deleted_at IS NULL), '{}') AS "projects!"
       FROM organizations o WHERE o.id = $1"#,
    access.org_id,
    access.actor.user_id(),
    &invitation
      .projects
      .iter()
      .map(|grant| grant.project_id)
      .collect::<Vec<_>>(),
    invitation.custom_role_id,
  )
  .fetch_one(&mut *tx)
  .await?;
  let link = state.config.link(&format!("/invite?token={token}"));
  if !state.mailer.configured() {
    tracing::info!(
      to = %invitation.email,
      org = %names.organization,
      url = %link,
      "SMTP disabled; invitation link logged"
    );
  }
  crate::mail::queue(
    &mut *tx,
    &state.crypto,
    crate::mail::Kind::Invitation(std::time::Duration::from_secs(u64::from(
      state.config.invitation_seconds,
    ))),
    &Mail {
      to: invitation.email.clone(),
      subject: format!("You are invited to {} on ferricheck", names.organization),
      text: invitation_text(
        names.inviter.as_deref(),
        &names.organization,
        names.custom_role.as_deref().unwrap_or(invitation.role.as_str()),
        &names.projects,
        &link,
        state.config.invitation_seconds,
      ),
      html: None,
    },
  )
  .await
  .map_err(ApiError::Internal)?;
  Ok(())
}

/// The invitation email: who invited whom to what, with which role and
/// projects, and the link.
fn invitation_text(
  inviter: Option<&str>,
  organization: &str,
  role: &str,
  projects: &[String],
  link: &str,
  lifetime_seconds: u32,
) -> String {
  let who = inviter.unwrap_or("Someone");
  let article = if role.to_lowercase().starts_with(['a', 'e', 'i', 'o', 'u']) {
    "an"
  } else {
    "a"
  };
  let reach = match projects {
    [] => String::new(),
    [one] => format!(", with access to the {one} project"),
    [rest @ .., last] => format!(", with access to the {} and {last} projects", rest.join(", ")),
  };
  let lifetime = lifetime_words(lifetime_seconds);
  format!(
    "{who} invited you to join {organization} on ferricheck as {article} {role}{reach}.\n\nAccept: {link}\n\nThe invitation expires in {lifetime}."
  )
}

/// A lifetime in the largest unit that holds it whole: "7 days", "1 hour",
/// "90 seconds".
fn lifetime_words(seconds: u32) -> String {
  let (count, unit) = [(86_400, "day"), (3_600, "hour"), (60, "minute")]
    .into_iter()
    .find(|(size, _)| seconds.is_multiple_of(*size))
    .map_or((seconds, "second"), |(size, unit)| (seconds / size, unit));
  format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// Revoke an invitation.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/invitations/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_invitation(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::MembersManage)?;
  let mut tx = state.db.begin().await?;
  let invitation = sqlx::query!(
    "SELECT role, custom_role_id FROM invitations WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("invitation"))?;
  // An invitation for more than the caller could give is not theirs to
  // take back.
  let projects: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query!(
    "SELECT project_id, role, custom_role_id FROM invitation_projects WHERE invitation_id = $1",
    id
  )
  .fetch_all(&mut *tx)
  .await?
  .into_iter()
  .map(|row| (row.project_id, row.role, row.custom_role_id))
  .collect();
  crate::api::roles::may_replace_all(
    &mut tx,
    &access,
    invitation.role.parse()?,
    invitation.custom_role_id,
    &projects,
  )
  .await?;
  let email = sqlx::query_scalar!(
    r#"DELETE FROM invitations WHERE id = $1 RETURNING email::text AS "email!""#,
    id
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "member.invitation_revoked",
    &email,
    json!({ "invitationId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use std::path::Path;

  use super::RESERVED_ORG_SLUGS;

  fn web(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web").join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
  }

  /// A segment an organization slug could be: three or more of the
  /// characters `slugify` keeps.
  fn could_be_slug(segment: &str) -> bool {
    segment.len() >= 3
      && segment
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
  }

  /// Every top-level page of the web app, every path its server proxies to
  /// the control plane, every file it serves at the root and every path
  /// the site tells crawlers about is reserved, so adding one without
  /// reserving it fails here.
  #[test]
  fn every_top_level_path_of_the_web_app_is_reserved() {
    let routes = web("src/routeTree.gen.ts");
    let pages = routes
      .split("fullPath: '/")
      .skip(1)
      .filter_map(|rest| rest.split(['\'', '/']).next());
    let robots = web("src/routes/robots[.]txt.ts");
    let crawled = robots
      .split("Allow: /")
      .skip(1)
      .filter_map(|rest| rest.split(['"', '/', '$']).next());
    let config = web("vite.config.ts");
    let proxied = config
      .split('"')
      .filter_map(|part| part.strip_prefix('/'))
      .filter_map(|path| path.split('/').next());
    let public = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/public"))
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .collect::<Vec<_>>();
    let mut checked = 0;
    for segment in pages
      .chain(crawled)
      .chain(proxied)
      .chain(public.iter().map(String::as_str))
      .chain(["assets"])
    {
      if could_be_slug(segment) {
        checked += 1;
        assert!(
          RESERVED_ORG_SLUGS.contains(&segment),
          "/{segment} is not a reserved organization slug"
        );
      }
    }
    assert!(
      checked >= 15,
      "the route tree and config were read ({checked} segments)"
    );
  }

  #[test]
  fn an_invitation_says_who_invited_whom_to_what() {
    let text = super::invitation_text(
      Some("Salama Ashoush"),
      "Acme",
      "admin",
      &["Payments".to_owned(), "Storefront".to_owned()],
      "https://example.com/invite?token=t",
      604_800,
    );
    assert!(
      text.starts_with(
        "Salama Ashoush invited you to join Acme on ferricheck as an admin, with access to the Payments and \
         Storefront projects.\n"
      ),
      "{text}"
    );
    let plain = super::invitation_text(None, "Acme", "member", &[], "l", 3_600);
    assert!(
      plain.starts_with("Someone invited you to join Acme on ferricheck as a member.\n"),
      "{plain}"
    );
    let one = super::invitation_text(None, "Acme", "guest", &["Web".to_owned()], "l", 45);
    assert!(one.contains("as a guest, with access to the Web project."), "{one}");
    assert!(text.ends_with("The invitation expires in 7 days."), "{text}");
    assert!(plain.ends_with("The invitation expires in 1 hour."), "{plain}");
    assert!(one.ends_with("The invitation expires in 45 seconds."), "{one}");
  }

  #[test]
  fn the_schema_holds_the_same_list() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files = std::fs::read_dir(&dir)
      .unwrap()
      .map(|entry| entry.unwrap().path())
      .collect::<Vec<_>>();
    files.sort();
    let migration = files
      .iter()
      .map(|path| std::fs::read_to_string(path).unwrap())
      .rfind(|sql| sql.contains("CONSTRAINT organizations_slug_reserved"))
      .expect("a migration adds organizations_slug_reserved");
    for slug in RESERVED_ORG_SLUGS {
      assert!(
        migration.contains(&format!("'{slug}'")),
        "{slug} is missing from the constraint"
      );
    }
  }
}
