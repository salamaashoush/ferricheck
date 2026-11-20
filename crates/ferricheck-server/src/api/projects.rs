use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{DefaultAccess, ProjectRole, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{self, AccessSource, Held, OrgAction, ProjectAction, ProjectActions};
use crate::api::keys::{KeyCreated, NewKey};
use crate::api::lifecycle::DeletedProject;
use crate::api::types::Page;
use crate::api::types::{non_empty, required, slugify};
use crate::api::{audit, lifecycle};
use crate::auth::{OrgAccess, ProjectAccess};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::scopes::Scopes;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(resolve))
    .routes(routes!(list, create))
    .routes(routes!(get_project, update, delete))
    .routes(routes!(visit))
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
  pub description: String,
  pub default_access: DefaultAccess,
  /// The caller's role here.
  pub role: ProjectRole,
  /// What the caller may do here.
  pub can: Vec<ProjectAction>,
  pub status: ProjectStatus,
  pub counts: ProjectCounts,
  /// Its newest suite run, on any branch.
  pub last_suite_run: Option<ProjectSuiteRun>,
  /// When the caller last opened it, for a person who has.
  pub visited_at: Option<DateTime<Utc>>,
  /// Its page in the web app.
  pub url: String,
  /// Slugs it had before, newest first: links, deploy files and CI jobs
  /// naming one still reach it until an admin releases it.
  pub aliases: Vec<ProjectAlias>,
  /// Archived: its pages read only and nothing runs until it is brought back.
  pub archived_at: Option<DateTime<Utc>>,
  /// Who archived it, by name, while it is archived.
  pub archived_by: Option<String>,
  /// Who created it, when that person is still a user.
  pub created_by: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSuiteRun {
  pub id: Uuid,
  /// `running`, `passed`, `failed`, `not_judged` or `cancelled`.
  pub status: String,
  pub branch: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAlias {
  pub slug: String,
  /// When the project moved off it.
  pub since: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCounts {
  pub checks: i64,
  /// Enabled checks whose latest run passed at every location it ran
  /// from; one that has never run is not passing.
  pub passing_checks: i64,
  /// Enabled checks whose latest run failed somewhere.
  pub failing_checks: i64,
  /// Enabled checks degraded somewhere and failing nowhere.
  pub degraded_checks: i64,
  pub paused_checks: i64,
  pub open_incidents: i64,
  /// Suites (each a source) with a finished run on the project's default branch.
  pub suites: i64,
  /// Of those, the ones whose latest finished run there failed.
  pub failing_suites: i64,
  pub environments: i64,
  pub tunnels: i64,
}

/// What the project's checks and suites say, worst first: an enabled check
/// failing or a suite's latest run on the default branch failed; a check
/// degraded or an incident open; nothing to monitor yet; every check
/// paused; otherwise passing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
  Failing,
  Degraded,
  Empty,
  Paused,
  Passing,
}

impl ProjectCounts {
  #[must_use]
  pub const fn status(&self) -> ProjectStatus {
    if self.failing_checks > 0 || self.failing_suites > 0 {
      ProjectStatus::Failing
    } else if self.degraded_checks > 0 || self.open_incidents > 0 {
      ProjectStatus::Degraded
    } else if self.checks == 0 && self.suites == 0 {
      ProjectStatus::Empty
    } else if self.paused_checks == self.checks && self.suites == 0 {
      ProjectStatus::Paused
    } else {
      ProjectStatus::Passing
    }
  }
}

pub(crate) struct ProjectRow {
  id: Uuid,
  slug: String,
  name: String,
  description: String,
  default_access: String,
  alias_slugs: Vec<String>,
  alias_since: Vec<DateTime<Utc>>,
  archived_at: Option<DateTime<Utc>>,
  archived_by: Option<String>,
  created_by: Option<Uuid>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  visited_at: Option<DateTime<Utc>>,
  checks: i64,
  passing_checks: i64,
  failing_checks: i64,
  degraded_checks: i64,
  paused_checks: i64,
  open_incidents: i64,
  suites: i64,
  failing_suites: i64,
  environments: i64,
  tunnels: i64,
  suite_run_id: Option<Uuid>,
  suite_run_status: Option<String>,
  suite_run_branch: Option<String>,
  suite_run_at: Option<DateTime<Utc>>,
}

impl ProjectRow {
  pub(crate) fn slug(&self) -> &str {
    &self.slug
  }
}

impl ProjectRow {
  /// The project as a caller holding `role` sees it, with `can` the actions
  /// that role allows; an archived project's are narrowed to what stays open.
  pub(crate) fn view(
    self,
    state: &AppState,
    org: &str,
    role: ProjectRole,
    mut can: Vec<ProjectAction>,
  ) -> ApiResult<Project> {
    if self.archived_at.is_some() {
      can.retain(|action| action.while_archived());
    }
    let counts = ProjectCounts {
      checks: self.checks,
      passing_checks: self.passing_checks,
      failing_checks: self.failing_checks,
      degraded_checks: self.degraded_checks,
      paused_checks: self.paused_checks,
      open_incidents: self.open_incidents,
      suites: self.suites,
      failing_suites: self.failing_suites,
      environments: self.environments,
      tunnels: self.tunnels,
    };
    Ok(Project {
      url: state.config.link(&format!("/{org}/{}", self.slug)),
      id: self.id,
      slug: self.slug,
      name: self.name,
      description: self.description,
      default_access: self.default_access.parse()?,
      role,
      can,
      status: counts.status(),
      counts,
      last_suite_run: self.suite_run_id.zip(self.suite_run_status).zip(self.suite_run_at).map(
        |((id, status), created_at)| ProjectSuiteRun {
          id,
          status,
          branch: self.suite_run_branch,
          created_at,
        },
      ),
      visited_at: self.visited_at,
      aliases: self
        .alias_slugs
        .into_iter()
        .zip(self.alias_since)
        .map(|(slug, since)| ProjectAlias { slug, since })
        .collect(),
      archived_at: self.archived_at,
      archived_by: self.archived_by,
      created_by: self.created_by,
      created_at: self.created_at,
      updated_at: self.updated_at,
    })
  }
}

/// The organization's live projects in `reachable` (all of them for
/// `None`), or only the one `only` names, with what the caller `user` sees.
pub(crate) async fn rows(
  state: &AppState,
  org: Uuid,
  user: Option<Uuid>,
  reachable: Option<&[Uuid]>,
  only: Option<Uuid>,
) -> ApiResult<Vec<ProjectRow>> {
  Ok(
    sqlx::query_as!(
      ProjectRow,
      r#"SELECT p.id, p.slug, p.name, p.description, p.default_access, p.created_by, p.created_at, p.updated_at,
                coalesce(a.slugs, '{}') AS "alias_slugs!", coalesce(a.since, '{}') AS "alias_since!",
                p.archived_at, coalesce(au.name, ak.name) AS archived_by,
                v.visited_at AS "visited_at?",
                c.total AS "checks!", c.passing AS "passing_checks!", c.failing AS "failing_checks!",
                c.degraded AS "degraded_checks!",
                c.paused AS "paused_checks!",
                (SELECT count(*) FROM incidents i WHERE i.project_id = p.id AND i.status <> 'resolved')
                  AS "open_incidents!",
                s.total AS "suites!", s.failing AS "failing_suites!",
                (SELECT count(*) FROM environments e WHERE e.project_id = p.id) AS "environments!",
                (SELECT count(*) FROM tunnels t WHERE t.project_id = p.id) AS "tunnels!",
                lr.id AS "suite_run_id?", lr.status AS "suite_run_status?", lr.branch AS "suite_run_branch?",
                lr.created_at AS "suite_run_at?"
         FROM projects p
         LEFT JOIN project_visits v ON v.project_id = p.id AND v.user_id = $4
         LEFT JOIN users au ON au.id = p.archived_by_user
         LEFT JOIN api_keys ak ON ak.id = p.archived_by_key
         LEFT JOIN LATERAL (
           SELECT array_agg(s.slug ORDER BY s.replaced_at DESC) AS slugs,
                  array_agg(s.replaced_at ORDER BY s.replaced_at DESC) AS since
           FROM project_slugs s WHERE s.project_id = p.id AND s.replaced_at IS NOT NULL AND s.freed_at IS NULL
         ) a ON true
         CROSS JOIN LATERAL (
           SELECT count(*) AS total,
                  count(*) FILTER (WHERE enabled AND passing) AS passing,
                  count(*) FILTER (WHERE enabled AND failing) AS failing,
                  count(*) FILTER (WHERE enabled AND NOT failing AND degraded) AS degraded,
                  count(*) FILTER (WHERE NOT enabled) AS paused
           FROM (SELECT ch.enabled,
                        coalesce(bool_and(st.status = 'passed'), false) AS passing,
                        coalesce(bool_or(st.status IN ('failed', 'error')), false) AS failing,
                        coalesce(bool_or(st.status = 'degraded'), false) AS degraded
                 FROM checks ch LEFT JOIN check_state st ON st.check_id = ch.id
                 WHERE ch.project_id = p.id GROUP BY ch.id) per_check
         ) c
         CROSS JOIN LATERAL (
           SELECT count(*) AS total, count(*) FILTER (WHERE latest.status = 'failed') AS failing
           FROM (SELECT DISTINCT ON (r.suite_id) r.status FROM suite_runs r JOIN suites su ON su.id = r.suite_id
                 WHERE r.project_id = p.id AND r.branch = coalesce(su.default_branch, p.visual_branch)
                   AND r.status IN ('passed', 'failed')
                 ORDER BY r.suite_id, r.id DESC) latest
         ) s
         LEFT JOIN LATERAL (
           SELECT r.id, r.status, r.branch, r.created_at FROM suite_runs r WHERE r.project_id = p.id
           ORDER BY r.id DESC LIMIT 1
         ) lr ON true
         WHERE p.org_id = $1 AND p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR p.id = ANY($2))
           AND ($3::uuid IS NULL OR p.id = $3)
         ORDER BY p.name"#,
      org,
      reachable,
      only,
      user,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// One project as the caller sees it.
pub(crate) async fn load(state: &AppState, access: &ProjectAccess) -> ApiResult<Project> {
  rows(
    state,
    access.org_id,
    access.actor.user_id(),
    None,
    Some(access.project_id),
  )
  .await?
  .pop()
  .ok_or(ApiError::NotFound("project"))?
  .view(state, &access.slug, access.role, access.can())
}

/// List projects.
///
/// The projects the caller reaches, each with the caller's role and rights.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects", tag = "projects", params(crate::api::types::Cursor, ("org" = String, Path)),
  responses((status = 200, body = Page<Project>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<Project>>> {
  let projects = rows(&state, access.org_id, access.actor.user_id(), access.reachable(), None)
    .await?
    .into_iter()
    .filter_map(|row| {
      let role = access.role_in(row.id)?;
      let can = access.can_as(role);
      Some(row.view(&state, &access.slug, role, can))
    })
    .collect::<ApiResult<_>>()?;
  Ok(Json(Page::after(projects, &cursor, |item| item.id)))
}

/// Get a project.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path, description = "The project's slug or id")),
  responses((status = 200, body = Project)))]
async fn get_project(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Project>> {
  Ok(Json(load(&state, &access).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
  pub name: String,
  pub slug: Option<String>,
  #[serde(default)]
  pub description: String,
  /// What everyone in the organization gets here; members by default.
  #[serde(default)]
  pub default_access: DefaultAccess,
}

/// Create a project.
///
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
  let description = description(&body.description)?;
  let slug = project_slug(body.slug.as_deref(), &name)?;
  if let Some(holder) = lifecycle::holder(&state.db, access.org_id, &slug).await? {
    let free = lifecycle::free_slug(&state.db, access.org_id, &slug).await?;
    let field = if body.slug.is_some() { "slug" } else { "name" };
    return Err(ApiError::conflict_on(field, holder.taken(&slug, &free)));
  }
  let mut tx = state.db.begin().await?;
  let row = create_in(
    &mut tx,
    access.org_id,
    audit::Actor::from(&access),
    &NewProject {
      name: &name,
      slug: &slug,
      description: &description,
      default_access: body.default_access,
    },
  )
  .await?;
  tx.commit().await?;
  // Only a person's credential or an admin's can create one, and either is
  // its admin now; the reach this request resolved predates it.
  let role = ProjectRole::Admin;
  Ok((
    StatusCode::CREATED,
    Json(row.view(&state, &access.slug, role, access.can_as(role))?),
  ))
}

/// A project about to be made: its fields, checked by the caller.
pub(crate) struct NewProject<'a> {
  pub name: &'a str,
  pub slug: &'a str,
  pub description: &'a str,
  pub default_access: DefaultAccess,
}

/// Makes a project in `tx`: its row and slug, its creator its admin, the
/// audit entry and the event. The caller has checked the slug is free.
pub(crate) async fn create_in(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  actor: audit::Actor<'_>,
  project: &NewProject<'_>,
) -> ApiResult<ProjectRow> {
  let row = sqlx::query_as!(
    ProjectRow,
    r#"INSERT INTO projects (org_id, slug, name, description, default_access, created_by)
       VALUES ($1, $2, $3, $4, $5, $6)
       RETURNING id, slug, name, description, default_access, created_by, created_at, updated_at,
                 '{}'::text[] AS "alias_slugs!", '{}'::timestamptz[] AS "alias_since!",
                 NULL::timestamptz AS archived_at, NULL::text AS archived_by,
                 NULL::timestamptz AS "visited_at?", 0::bigint AS "checks!", 0::bigint AS "passing_checks!",
                 0::bigint AS "failing_checks!",
                 0::bigint AS "degraded_checks!", 0::bigint AS "paused_checks!", 0::bigint AS "open_incidents!",
                 0::bigint AS "suites!", 0::bigint AS "failing_suites!", 0::bigint AS "environments!",
                 0::bigint AS "tunnels!", NULL::uuid AS "suite_run_id?", NULL::text AS "suite_run_status?",
                 NULL::text AS "suite_run_branch?", NULL::timestamptz AS "suite_run_at?""#,
    org,
    project.slug,
    project.name,
    project.description,
    project.default_access.as_str(),
    actor.user,
  )
  .fetch_one(&mut **tx)
  .await?;
  lifecycle::claim_slug(tx, org, row.id, project.slug).await?;
  if let Some(user) = actor.user {
    grant(
      tx,
      org,
      Principal::User(user),
      ProjectGrant {
        project_id: row.id,
        role: ProjectRole::Admin,
        custom_role_id: None,
      },
    )
    .await?;
  }
  audit::write(
    &mut **tx,
    audit::Scope::Project { org, project: row.id },
    actor,
    "project.created",
    project.slug,
    json!({ "name": project.name, "projectId": row.id, "defaultAccess": project.default_access }),
  )
  .await?;
  publish(
    &mut **tx,
    org,
    Some(row.id),
    EventKind::ProjectUpdated,
    json!({ "change": "created" }),
  )
  .await?;
  Ok(row)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPatch {
  pub name: Option<String>,
  pub slug: Option<String>,
  pub description: Option<String>,
  pub default_access: Option<DefaultAccess>,
}

/// Update a project.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), request_body = ProjectPatch,
  responses((status = 200, body = Project)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(body): Json<ProjectPatch>,
) -> ApiResult<Json<Project>> {
  access.allow(ProjectAction::ProjectEdit)?;
  let id = access.project_id;
  let name = body
    .name
    .as_deref()
    .map(|name| non_empty("name", name, 80))
    .transpose()?;
  let slug = body
    .slug
    .as_deref()
    .map(|slug| project_slug(Some(slug), slug))
    .transpose()?;
  let description = body.description.as_deref().map(description).transpose()?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, slug, description, default_access FROM projects WHERE id = $1 FOR UPDATE",
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  if let Some(slug) = slug.as_deref().filter(|slug| *slug != before.slug) {
    if let Some(holder) = lifecycle::holder(&mut *tx, access.org_id, slug)
      .await?
      .filter(|holder| holder.project != id)
    {
      let free = lifecycle::free_slug(&mut *tx, access.org_id, slug).await?;
      return Err(ApiError::conflict_on("slug", holder.taken(slug, &free)));
    }
    lifecycle::claim_slug(&mut tx, access.org_id, id, slug).await?;
  }
  let after = sqlx::query!(
    "UPDATE projects SET name = coalesce($2, name), slug = coalesce($3, slug),
                         description = coalesce($4, description),
                         default_access = coalesce($5, default_access), updated_at = now()
     WHERE id = $1 RETURNING name, slug, description, default_access",
    id,
    name,
    slug,
    description,
    body.default_access.map(DefaultAccess::as_str),
  )
  .fetch_one(&mut *tx)
  .await?;
  let changes = audit::diff(
    &json!({ "name": before.name, "slug": before.slug, "description": before.description,
             "defaultAccess": before.default_access }),
    &json!({ "name": after.name, "slug": after.slug, "description": after.description,
             "defaultAccess": after.default_access }),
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
    Some(id),
    EventKind::ProjectUpdated,
    json!({ "change": "updated", "slug": after.slug }),
  )
  .await?;
  if before.default_access != after.default_access {
    publish(&mut *tx, access.org_id, Some(id), EventKind::AccessUpdated, json!({})).await?;
  }
  tx.commit().await?;
  Ok(Json(load(&state, &access).await?))
}

/// Delete a project.
///
/// Deletes the project, restorably for 30 days: it leaves every list and
/// URL now, nothing in it runs, and its slugs are free for others. The
/// maintenance loop purges it, stored artifacts included, after that.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = DeletedProject)))]
async fn delete(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<DeletedProject>> {
  Ok(Json(lifecycle::delete(&state, &access).await?))
}

/// The slug a project takes: `slug` as given, else made from `name`. The
/// organization's own pages share the URL segment slugs take, so their
/// names are refused, as is anything reading as an id.
pub(crate) fn project_slug(slug: Option<&str>, name: &str) -> ApiResult<String> {
  let made = slugify(slug.unwrap_or(name));
  let field = if slug.is_some() { "slug" } else { "name" };
  if made.is_empty() {
    return Err(ApiError::invalid(field, format!("the {field} needs a letter or digit")));
  }
  if RESERVED_SLUGS.contains(&made.as_str()) || made.parse::<Uuid>().is_ok() {
    return Err(ApiError::invalid(
      "slug",
      format!("{made} is a page of the organization and cannot name a project"),
    ));
  }
  Ok(made)
}

/// Record a project visit.
///
/// Records that the caller opened the project now, for the Recent list of
/// their project switcher. Only a person has one.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/visit", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 204)))]
async fn visit(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<StatusCode> {
  let user = access
    .actor
    .user_id()
    .ok_or(ApiError::Forbidden("only a person has recent projects"))?;
  sqlx::query!(
    "INSERT INTO project_visits (user_id, project_id) VALUES ($1, $2)
     ON CONFLICT (user_id, project_id) DO UPDATE SET visited_at = now()",
    user,
    access.project_id,
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The organization pages beside its projects, whose names slugs cannot
/// take; `projects_slug_reserved` in the schema holds the same list.
pub const RESERVED_SLUGS: &[&str] = &[
  "settings",
  "incidents",
  "reports",
  "status-pages",
  "maintenance",
  "projects",
  "new",
  "account",
  "admin",
  "go",
  "checks",
  "runs",
  "suites",
  "sessions",
  "drafts",
  "agent-runs",
  "tunnels",
  "locations",
  "alerts",
  "variables",
  "usage",
];

fn description(text: &str) -> ApiResult<String> {
  let text = text.trim();
  if text.chars().count() > 500 {
    return Err(ApiError::invalid("description", "at most 500 characters"));
  }
  Ok(text.to_owned())
}

/// The kinds of object [`resolve`] finds.
#[derive(Debug, Clone, Copy, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
  Check,
  Run,
  Incident,
  Suite,
  SuiteRun,
  Test,
  Session,
  Recording,
  AgentRun,
  Tunnel,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ResolveQuery {
  #[param(value_type = ObjectKind)]
  pub kind: ObjectKind,
  pub id: Uuid,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Resolved {
  pub project_id: Uuid,
  pub project_slug: String,
  /// The object's page below its project's, such as
  /// `suites/{suite}/runs/{run}`.
  pub path: String,
}

/// The project of a suite's run or test, or a browser check's test, and
/// its page under the suite or the check.
async fn nested(state: &AppState, kind: ObjectKind, id: Uuid, org: Uuid) -> ApiResult<Option<(Uuid, String)>> {
  if matches!(kind, ObjectKind::SuiteRun) {
    let run = sqlx::query!(
      "SELECT project_id, suite_id FROM suite_runs WHERE id = $1 AND org_id = $2",
      id,
      org
    )
    .fetch_optional(&state.db)
    .await?;
    return Ok(run.map(|run| (run.project_id, format!("suites/{}/runs/{id}", run.suite_id))));
  }
  let test = sqlx::query!(
    r#"SELECT t.project_id, t.check_id, s.id AS "suite_id?" FROM tests t
       LEFT JOIN suites s ON s.project_id = t.project_id AND s.source = t.source
       WHERE t.id = $1 AND t.org_id = $2"#,
    id,
    org
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(test.and_then(|test| match (test.check_id, test.suite_id) {
    (Some(check), _) => Some((test.project_id, format!("checks/{check}/tests/{id}"))),
    (None, Some(suite)) => Some((test.project_id, format!("suites/{suite}/tests/{id}"))),
    (None, None) => None,
  }))
}

/// Find an object's project.
///
/// The project an object of the organization is in now, for a link that
/// named another (sent before the object moved) or none. One in a project
/// the caller does not reach is not found.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/resolve", tag = "projects", params(("org" = String, Path), ResolveQuery),
  responses((status = 200, body = Resolved)))]
async fn resolve(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<ResolveQuery>,
) -> ApiResult<Json<Resolved>> {
  let org = access.org_id;
  let id = query.id;
  // A suite's run and test sit under the suite, a check's test under the
  // check; everything else under its section.
  let mut path = match query.kind {
    ObjectKind::Check => format!("checks/{id}"),
    ObjectKind::Run => format!("runs/{id}"),
    ObjectKind::Incident => format!("incidents/{id}"),
    ObjectKind::Suite => format!("suites/{id}"),
    ObjectKind::SuiteRun | ObjectKind::Test => String::new(),
    ObjectKind::Session | ObjectKind::Recording => format!("sessions/{id}"),
    ObjectKind::AgentRun => format!("agent-runs/{id}"),
    ObjectKind::Tunnel => format!("tunnels/{id}"),
  };
  let project = match query.kind {
    ObjectKind::Check => {
      sqlx::query_scalar!("SELECT project_id FROM checks WHERE id = $1 AND org_id = $2", id, org)
        .fetch_optional(&state.db)
        .await?
    },
    ObjectKind::Run => {
      sqlx::query_scalar!(
        "SELECT c.project_id FROM runs r JOIN checks c ON c.id = r.check_id WHERE r.id = $1 AND r.org_id = $2",
        id,
        org
      )
      .fetch_optional(&state.db)
      .await?
    },
    ObjectKind::Incident => {
      sqlx::query_scalar!(
        "SELECT project_id FROM incidents WHERE id = $1 AND org_id = $2",
        id,
        org
      )
      .fetch_optional(&state.db)
      .await?
    },
    ObjectKind::Suite => {
      sqlx::query_scalar!("SELECT project_id FROM suites WHERE id = $1 AND org_id = $2", id, org)
        .fetch_optional(&state.db)
        .await?
    },
    ObjectKind::SuiteRun | ObjectKind::Test => nested(&state, query.kind, id, org).await?.map(|(project, page)| {
      path = page;
      project
    }),
    ObjectKind::Session | ObjectKind::Recording => {
      sqlx::query_scalar!(
        "SELECT project_id FROM browser_sessions WHERE id = $1 AND org_id = $2 AND recorder = $3",
        id,
        org,
        matches!(query.kind, ObjectKind::Recording),
      )
      .fetch_optional(&state.db)
      .await?
    },
    ObjectKind::AgentRun => {
      sqlx::query_scalar!(
        "SELECT project_id FROM agent_runs WHERE id = $1 AND org_id = $2",
        id,
        org
      )
      .fetch_optional(&state.db)
      .await?
    },
    ObjectKind::Tunnel => {
      sqlx::query_scalar!("SELECT project_id FROM tunnels WHERE id = $1 AND org_id = $2", id, org)
        .fetch_optional(&state.db)
        .await?
    },
  };
  let project = project
    .filter(|project| access.role_in(*project).is_some())
    .ok_or(ApiError::NotFound("object"))?;
  let slug = sqlx::query_scalar!("SELECT slug FROM projects WHERE id = $1", project)
    .fetch_one(&state.db)
    .await?;
  Ok(Json(Resolved {
    project_id: project,
    project_slug: slug,
    path,
  }))
}

/// A role in one project: a built-in role, or one of the organization's
/// custom roles, which reaches the project as a viewer and adds its
/// project actions there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGrant {
  pub project_id: Uuid,
  /// `viewer` for a custom role.
  pub role: ProjectRole,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub custom_role_id: Option<Uuid>,
}

const fn viewer() -> ProjectRole {
  ProjectRole::Viewer
}

/// Who a membership is for.
#[derive(Debug, Clone, Copy)]
pub enum Principal<'a> {
  User(Uuid),
  /// An identity-provider group, as the provider names it.
  Group(&'a str),
  Key(Uuid),
}

/// Gives `principal` `grant`'s role in its project inside `tx`, replacing
/// what it held there; answers the membership's id.
pub(crate) async fn grant(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  principal: Principal<'_>,
  grant: ProjectGrant,
) -> ApiResult<Uuid> {
  let (project, role, custom) = (grant.project_id, grant.role.as_str(), grant.custom_role_id);
  let id = match principal {
    Principal::User(user) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, user_id, role, custom_role_id) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (project_id, user_id) DO UPDATE SET role = EXCLUDED.role, custom_role_id = EXCLUDED.custom_role_id
         RETURNING id",
        org,
        project,
        user,
        role,
        custom,
      )
      .fetch_one(&mut **tx)
      .await?
    },
    Principal::Group(name) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, group_name, role, custom_role_id) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (project_id, group_name) DO UPDATE SET role = EXCLUDED.role, custom_role_id = EXCLUDED.custom_role_id
         RETURNING id",
        org,
        project,
        name,
        role,
        custom,
      )
      .fetch_one(&mut **tx)
      .await?
    },
    Principal::Key(key) => {
      sqlx::query_scalar!(
        "INSERT INTO project_members (org_id, project_id, key_id, role, custom_role_id) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (project_id, key_id) DO UPDATE SET role = EXCLUDED.role, custom_role_id = EXCLUDED.custom_role_id
         RETURNING id",
        org,
        project,
        key,
        role,
        custom,
      )
      .fetch_one(&mut **tx)
      .await?
    },
  };
  Ok(id)
}

/// Memberships a request names, each project once and in the organization,
/// each role one the caller may give there: a custom role reads as a
/// viewer.
pub(crate) async fn valid_grants(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  grants: &[ProjectGrant],
) -> ApiResult<Vec<ProjectGrant>> {
  let ids: BTreeSet<Uuid> = grants.iter().map(|grant| grant.project_id).collect();
  if ids.len() != grants.len() {
    return Err(ApiError::invalid("projects", "name each project once"));
  }
  let ids: Vec<Uuid> = ids.into_iter().collect();
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM projects WHERE org_id = $1 AND id = ANY($2) AND deleted_at IS NULL"#,
    access.org_id,
    &ids
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != ids.len() {
    return Err(ApiError::invalid("projects", "unknown project"));
  }
  let mut valid = Vec::with_capacity(grants.len());
  for grant in grants {
    let (role, custom) =
      crate::api::roles::project_role(tx, access, grant.project_id, grant.role, grant.custom_role_id).await?;
    valid.push(ProjectGrant {
      project_id: grant.project_id,
      role,
      custom_role_id: custom.map(|custom| custom.id),
    });
  }
  Ok(valid)
}

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
  pub id: Uuid,
  pub role: ProjectRole,
  /// The custom role it gives, beside `role` (`viewer`).
  pub custom_role_id: Option<Uuid>,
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
pub struct ProjectMembers {
  pub project_id: Uuid,
  pub default_access: DefaultAccess,
  pub people: Vec<PersonAccess>,
  pub groups: Vec<GroupAccess>,
  pub keys: Vec<KeyAccess>,
  /// Groups with no membership here yet, as suggestions.
  pub known_groups: Vec<String>,
}

/// List a project's members.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/members", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = ProjectMembers)))]
async fn list_members(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<ProjectMembers>> {
  let id = access.project_id;
  let managing = access.allow(ProjectAction::AccessEdit).is_ok();
  let default: DefaultAccess = sqlx::query_scalar!("SELECT default_access FROM projects WHERE id = $1", id)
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
  Ok(Json(ProjectMembers {
    project_id: id,
    default_access: default,
    people,
    groups,
    keys,
    known_groups,
  }))
}

/// The people who reach `project` now, with their role there.
pub(crate) async fn people_reaching(state: &AppState, org: Uuid, project: Uuid) -> ApiResult<Vec<PersonAccess>> {
  let default: DefaultAccess = sqlx::query_scalar!("SELECT default_access FROM projects WHERE id = $1", project)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("project"))?
    .parse()?;
  let members = Members::of(state, project).await?;
  let groups_of = groups_holding(state, org, &members).await?;
  let mut people = people(state, org, default, &members, &groups_of, false).await?;
  people.retain(|person| person.role.is_some());
  Ok(people)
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
      "SELECT id, user_id, group_name, key_id, role, custom_role_id FROM project_members WHERE project_id = $1",
      project
    )
    .fetch_all(&state.db)
    .await?;
    let mut members = Self::default();
    for row in rows {
      let membership = Membership {
        id: row.id,
        role: row.role.parse()?,
        custom_role_id: row.custom_role_id,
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
        extra: ProjectActions::NONE,
      })
      .collect();
    for group in groups_of.get(&person.user_id).into_iter().flatten() {
      if let Some(membership) = members.groups.get(group) {
        held.push(Held {
          role: membership.role,
          group: Some(group.clone()),
          extra: ProjectActions::NONE,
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
     WHERE org_id = $1 AND revoked_at IS NULL AND oidc_claims IS NULL AND agent_run_id IS NULL
       AND (expires_at IS NULL OR expires_at > now())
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
        extra: ProjectActions::NONE,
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
  /// `viewer` for a custom role.
  #[serde(default = "viewer")]
  pub role: ProjectRole,
  /// One of the organization's custom roles, in place of `role`.
  pub custom_role_id: Option<Uuid>,
}

/// Set a project member's role.
///
/// Gives a person, group or key of the organization a role in the project,
/// replacing the one they held here. Inviting someone new to the
/// organization is its admins' work.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/members", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), request_body = MemberInput, responses((status = 204)))]
async fn put_member(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(body): Json<MemberInput>,
) -> ApiResult<StatusCode> {
  access.allow(ProjectAction::AccessEdit)?;
  let id = access.project_id;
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
  let (role, custom) = crate::api::roles::project_role(&mut tx, &access, id, body.role, body.custom_role_id).await?;
  // What it replaces must have been the caller's to give, or delegated
  // access could take a project admin down.
  if let Some((held, custom_role_id)) = held_in(&mut tx, id, principal).await? {
    crate::api::roles::may_replace_in(&mut tx, &access, id, held.parse()?, custom_role_id).await?;
  }
  let membership = grant(
    &mut tx,
    access.org_id,
    principal,
    ProjectGrant {
      project_id: id,
      role,
      custom_role_id: custom.map(|custom| custom.id),
    },
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "project.member_set",
    id,
    json!({ "membershipId": membership, "userId": body.user_id, "groupName": group, "keyId": body.key_id,
            "role": role, "customRoleId": body.custom_role_id }),
  )
  .await?;
  publish(&mut *tx, access.org_id, Some(id), EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// What `principal` holds in `project` now, locked: its role and custom
/// role.
async fn held_in(
  tx: &mut Transaction<'_, Postgres>,
  project: Uuid,
  principal: Principal<'_>,
) -> sqlx::Result<Option<(String, Option<Uuid>)>> {
  Ok(match principal {
    Principal::User(user) => sqlx::query!(
      "SELECT role, custom_role_id FROM project_members WHERE project_id = $1 AND user_id = $2 FOR UPDATE",
      project,
      user
    )
    .fetch_optional(&mut **tx)
    .await?
    .map(|row| (row.role, row.custom_role_id)),
    Principal::Group(name) => sqlx::query!(
      "SELECT role, custom_role_id FROM project_members WHERE project_id = $1 AND group_name = $2 FOR UPDATE",
      project,
      name
    )
    .fetch_optional(&mut **tx)
    .await?
    .map(|row| (row.role, row.custom_role_id)),
    Principal::Key(key) => sqlx::query!(
      "SELECT role, custom_role_id FROM project_members WHERE project_id = $1 AND key_id = $2 FOR UPDATE",
      project,
      key
    )
    .fetch_optional(&mut **tx)
    .await?
    .map(|row| (row.role, row.custom_role_id)),
  })
}

/// Remove a project member.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/members/{member}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path),
         ("member" = Uuid, Path, description = "The membership's id")),
  responses((status = 204)))]
async fn remove_member(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let member = path.2;
  access.allow(ProjectAction::AccessEdit)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  let held = sqlx::query!(
    "SELECT role, custom_role_id FROM project_members WHERE id = $1 AND project_id = $2 FOR UPDATE",
    member,
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("membership"))?;
  crate::api::roles::may_replace_in(&mut tx, &access, id, held.role.parse()?, held.custom_role_id).await?;
  let removed = sqlx::query!(
    "DELETE FROM project_members WHERE id = $1 AND project_id = $2
     RETURNING user_id, group_name, key_id, role, custom_role_id",
    member,
    id,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "project.member_removed",
    id,
    json!({ "membershipId": member, "userId": removed.user_id, "groupName": removed.group_name,
            "keyId": removed.key_id, "role": removed.role, "customRoleId": removed.custom_role_id }),
  )
  .await?;
  publish(&mut *tx, access.org_id, Some(id), EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKeyInput {
  pub name: String,
  /// The key's role in this project, the only one it reaches; `viewer` for
  /// a custom role.
  #[serde(default = "viewer")]
  pub role: ProjectRole,
  /// One of the organization's custom roles, in place of `role`.
  pub custom_role_id: Option<Uuid>,
  pub expires_at: Option<DateTime<Utc>>,
}

/// Create a project API key.
///
/// Makes an API key for this project alone: a guest of the organization
/// holding `role` here. Its token is shown once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/api-keys", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), request_body = ProjectKeyInput,
  responses((status = 201, body = KeyCreated)))]
async fn create_key(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(body): Json<ProjectKeyInput>,
) -> ApiResult<(StatusCode, Json<KeyCreated>)> {
  access.allow(ProjectAction::AccessEdit)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  let grants = valid_grants(
    &mut tx,
    &access,
    &[ProjectGrant {
      project_id: id,
      role: body.role,
      custom_role_id: body.custom_role_id,
    }],
  )
  .await?;
  let (key, token) = crate::api::keys::insert(
    &mut tx,
    &access,
    NewKey {
      name: &body.name,
      role: Role::Guest,
      custom: None,
      scopes: None,
      projects: &grants,
      expires_at: body.expires_at,
    },
  )
  .await?;
  for one in &grants {
    grant(&mut tx, access.org_id, Principal::Key(key), *one).await?;
  }
  publish(&mut *tx, access.org_id, Some(id), EventKind::AccessUpdated, json!({})).await?;
  tx.commit().await?;
  let key = crate::api::keys::load(&state.db, access.org_id, Some(key))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("API key"))?;
  Ok((StatusCode::CREATED, Json(KeyCreated { key, token })))
}
