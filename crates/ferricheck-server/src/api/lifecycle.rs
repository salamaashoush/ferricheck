//! A project's lifecycle: archiving it and bringing it back, deleting it and
//! restoring it within [`RESTORE_DAYS`], and the slugs it answers to.
//!
//! Archiving and deleting stop the same things: every enabled check is
//! paused and marked as paused with the project, so bringing it back
//! resumes exactly those; schedules and heartbeat deadlines go; queued and
//! running work is cancelled, suite runs and browser sessions with it; and
//! the project's tunnels drop their agents. An archived project keeps
//! every page, read only. A deleted one leaves every list and URL at once,
//! frees its slugs, and the maintenance loop purges it after
//! [`RESTORE_DAYS`] (`engine::maintenance::purge_deleted_projects`).

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::session::SessionEnd;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgExecutor, Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::checks::{FirstRun, Scheduled, hold_schedules, sync_schedules};
use crate::api::projects::{self, Project, project_slug};
use crate::api::types::Page;
use crate::api::{audit, sessions};
use crate::auth::{OrgAccess, ProjectAccess};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path};
use crate::state::AppState;

/// How long a deleted project can be restored before it is purged.
pub const RESTORE_DAYS: i64 = 30;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(archive))
    .routes(routes!(unarchive))
    .routes(routes!(impact))
    .routes(routes!(release_slug))
    .routes(routes!(list_deleted))
    .routes(routes!(restore))
}

/// Who holds a slug among the organization's live projects and aliases.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Holder {
  pub project: Uuid,
  /// A slug the project had before, not its own now.
  pub alias: bool,
}

impl Holder {
  /// Why `slug` cannot be taken, naming `free`, which can.
  pub(crate) fn taken(self, slug: &str, free: &str) -> String {
    if self.alias {
      format!("another project answered to {slug} before and keeps it until its admins release it; {free} is free")
    } else {
      format!("another project has the slug {slug}; {free} is free")
    }
  }
}

/// The live project that answers to `slug` in `org`, if any.
pub(crate) async fn holder<'e>(db: impl PgExecutor<'e>, org: Uuid, slug: &str) -> ApiResult<Option<Holder>> {
  Ok(
    sqlx::query!(
      r#"SELECT project_id, replaced_at IS NOT NULL AS "alias!" FROM project_slugs
         WHERE org_id = $1 AND slug = $2 AND freed_at IS NULL"#,
      org,
      slug,
    )
    .fetch_optional(db)
    .await?
    .map(|row| Holder {
      project: row.project_id,
      alias: row.alias,
    }),
  )
}

/// The first of `slug-2`, `slug-3` and so on that no live project of `org`
/// answers to.
pub(crate) async fn free_slug<'e>(db: impl PgExecutor<'e>, org: Uuid, slug: &str) -> ApiResult<String> {
  let taken: std::collections::BTreeSet<String> = sqlx::query_scalar!(
    "SELECT slug FROM project_slugs WHERE org_id = $1 AND freed_at IS NULL AND starts_with(slug, $2)",
    org,
    format!("{slug}-"),
  )
  .fetch_all(db)
  .await?
  .into_iter()
  .collect();
  let mut n = 2;
  while taken.contains(&format!("{slug}-{n}")) {
    n += 1;
  }
  Ok(format!("{slug}-{n}"))
}

/// Makes `slug` the project's own, keeping the one it had as an alias. The
/// caller has checked that no other project holds it; one that took it in
/// the meantime fails on `project_slugs_held`.
pub(crate) async fn claim_slug(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  project: Uuid,
  slug: &str,
) -> ApiResult<()> {
  sqlx::query!(
    "UPDATE project_slugs SET replaced_at = now()
     WHERE project_id = $1 AND slug <> $2 AND replaced_at IS NULL AND freed_at IS NULL",
    project,
    slug,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO project_slugs (org_id, project_id, slug) VALUES ($1, $2, $3)
     ON CONFLICT (project_id, slug) DO UPDATE SET replaced_at = NULL, freed_at = NULL",
    org,
    project,
    slug,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Stops everything the project runs, inside `tx`; answers how many checks
/// it paused.
async fn stop(tx: &mut Transaction<'_, Postgres>, org: Uuid, project: Uuid, reason: &str) -> ApiResult<usize> {
  let paused = sqlx::query_scalar!(
    "UPDATE checks SET enabled = false, paused_with_project = true, updated_at = now()
     WHERE project_id = $1 AND enabled RETURNING id",
    project
  )
  .fetch_all(&mut **tx)
  .await?;
  sqlx::query!(
    "DELETE FROM schedules WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1)",
    project
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "DELETE FROM heartbeat_deadlines WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1)",
    project
  )
  .execute(&mut **tx)
  .await?;
  let runs = sqlx::query_scalar!(
    "SELECT id FROM suite_runs WHERE project_id = $1 AND status = 'running' FOR UPDATE",
    project
  )
  .fetch_all(&mut **tx)
  .await?;
  for run in runs {
    crate::engine::suites::stop(tx, run, Some("cancelled"), reason, None).await?;
    publish(
      &mut **tx,
      org,
      Some(project),
      EventKind::SuiteUpdated,
      json!({ "suiteRunId": run, "status": "cancelled" }),
    )
    .await?;
  }
  let open = sqlx::query_scalar!(
    "SELECT id FROM browser_sessions WHERE project_id = $1 AND status = ANY($2) FOR UPDATE",
    project,
    &sessions::OPEN.map(str::to_owned),
  )
  .fetch_all(&mut **tx)
  .await?;
  for session in open {
    if sessions::finish_row(tx, session, SessionEnd::Cancelled, Some(reason)).await? {
      publish(
        &mut **tx,
        org,
        Some(project),
        EventKind::SessionUpdated,
        json!({ "sessionId": session, "status": "cancelled" }),
      )
      .await?;
    }
  }
  crate::agent::stop_project(tx, org, project, reason).await?;
  // Checks' runs and tests: whatever is waiting or running.
  sqlx::query!(
    "UPDATE jobs j SET status = 'cancelled', lease_until = NULL
     WHERE j.org_id = $1 AND j.status IN ('queued', 'offered', 'leased') AND j.project_id = $2",
    org,
    project,
  )
  .execute(&mut **tx)
  .await?;
  let tunnels = sqlx::query_scalar!(
    "SELECT id FROM tunnels WHERE project_id = $1 AND closed_at IS NULL",
    project
  )
  .fetch_all(&mut **tx)
  .await?;
  for tunnel in tunnels {
    publish(
      &mut **tx,
      org,
      Some(project),
      EventKind::TunnelUpdated,
      json!({ "tunnelId": tunnel, "change": "stopped" }),
    )
    .await?;
  }
  Ok(paused.len())
}

/// Resumes the checks [`stop`] paused, inside `tx`; answers how many.
async fn resume(tx: &mut Transaction<'_, Postgres>, project: Uuid) -> ApiResult<usize> {
  let resumed = sqlx::query_scalar!(
    "UPDATE checks SET enabled = true, paused_with_project = false, updated_at = now()
     WHERE project_id = $1 AND paused_with_project RETURNING id",
    project
  )
  .fetch_all(&mut **tx)
  .await?;
  // Whatever an edit racing the archive scheduled was moved on unrun; each
  // check starts afresh, within seconds, as one just turned on does.
  sqlx::query!("DELETE FROM schedules WHERE check_id = ANY($1)", &resumed)
    .execute(&mut **tx)
    .await?;
  for check in &resumed {
    sync_schedules(tx, *check, FirstRun::Spread).await?;
  }
  Ok(resumed.len())
}

/// Archive a project.
///
/// Archives the project: every enabled check pauses until it is brought
/// back, nothing more runs, its tunnels and CI trust policies are refused,
/// and every page reads only. Its data and retention are unchanged.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/archive", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Project)))]
async fn archive(State(state): State<AppState>, mut access: ProjectAccess) -> ApiResult<Json<Project>> {
  access.allow(ProjectAction::ProjectArchive)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Project(id)).await?;
  let archived = sqlx::query_scalar!(
    "UPDATE projects SET archived_at = now(), archived_by_user = $2, archived_by_key = $3, updated_at = now()
     WHERE id = $1 AND archived_at IS NULL AND deleted_at IS NULL RETURNING id",
    id,
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if archived.is_some() {
    let paused = stop(&mut tx, access.org_id, id, "The project was archived.").await?;
    audit::record(
      &mut *tx,
      &access,
      "project.archived",
      id,
      json!({ "slug": access.project_slug, "pausedChecks": paused }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(id),
      EventKind::ProjectUpdated,
      json!({ "change": "archived" }),
    )
    .await?;
  }
  tx.commit().await?;
  access.archived = true;
  Ok(Json(projects::load(&state, &access).await?))
}

/// Unarchive a project.
///
/// Brings an archived project back, resuming the checks archiving paused.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/unarchive", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Project)))]
async fn unarchive(State(state): State<AppState>, mut access: ProjectAccess) -> ApiResult<Json<Project>> {
  access.allow(ProjectAction::ProjectArchive)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Project(id)).await?;
  let unarchived = sqlx::query_scalar!(
    "UPDATE projects SET archived_at = NULL, archived_by_user = NULL, archived_by_key = NULL, updated_at = now()
     WHERE id = $1 AND archived_at IS NOT NULL RETURNING id",
    id,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if unarchived.is_some() {
    let resumed = resume(&mut tx, id).await?;
    audit::record(
      &mut *tx,
      &access,
      "project.unarchived",
      id,
      json!({ "slug": access.project_slug, "resumedChecks": resumed }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(id),
      EventKind::ProjectUpdated,
      json!({ "change": "unarchived" }),
    )
    .await?;
  }
  tx.commit().await?;
  access.archived = false;
  Ok(Json(projects::load(&state, &access).await?))
}

/// A project waiting to be purged.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeletedProject {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub deleted_at: DateTime<Utc>,
  /// Who deleted it, by name.
  pub deleted_by: Option<String>,
  /// When it is purged, if not restored before.
  pub purge_at: DateTime<Utc>,
  /// It was archived when deleted, and comes back archived.
  pub archived: bool,
  /// Another project took its slug since: restoring it needs another.
  pub slug_taken: bool,
}

struct DeletedRow {
  id: Uuid,
  slug: String,
  name: String,
  deleted_at: Option<DateTime<Utc>>,
  deleted_by: Option<String>,
  archived: bool,
  slug_taken: bool,
}

impl DeletedRow {
  fn view(self) -> DeletedProject {
    let deleted_at = self.deleted_at.unwrap_or_else(Utc::now);
    DeletedProject {
      id: self.id,
      slug: self.slug,
      name: self.name,
      purge_at: deleted_at + chrono::Duration::days(RESTORE_DAYS),
      deleted_at,
      deleted_by: self.deleted_by,
      archived: self.archived,
      slug_taken: self.slug_taken,
    }
  }
}

async fn deleted_rows(state: &AppState, org: Uuid, only: Option<Uuid>) -> ApiResult<Vec<DeletedRow>> {
  Ok(
    sqlx::query_as!(
      DeletedRow,
      r#"SELECT p.id, p.slug, p.name, p.deleted_at, coalesce(u.name, k.name) AS deleted_by,
                p.archived_at IS NOT NULL AS "archived!",
                EXISTS (SELECT 1 FROM project_slugs s WHERE s.org_id = p.org_id AND s.slug = p.slug
                        AND s.freed_at IS NULL) AS "slug_taken!"
         FROM projects p
         LEFT JOIN users u ON u.id = p.deleted_by_user
         LEFT JOIN api_keys k ON k.id = p.deleted_by_key
         WHERE p.org_id = $1 AND p.deleted_at IS NOT NULL AND ($2::uuid IS NULL OR p.id = $2)
         ORDER BY p.deleted_at DESC"#,
      org,
      only,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// Deletes the project, restorably for [`RESTORE_DAYS`]: it leaves every
/// list and URL now, stops as archiving stops it, and frees its slug and
/// the ones it had before. The last project can go too.
pub(crate) async fn delete(state: &AppState, access: &ProjectAccess) -> ApiResult<DeletedProject> {
  access.allow(ProjectAction::ProjectDelete)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Project(id)).await?;
  let archived = sqlx::query_scalar!(
    r#"SELECT archived_at IS NOT NULL AS "archived!" FROM projects WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"#,
    id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  if !archived {
    stop(&mut tx, access.org_id, id, "The project was deleted.").await?;
  }
  sqlx::query!(
    "UPDATE projects SET deleted_at = now(), deleted_by_user = $2, deleted_by_key = $3, updated_at = now()
     WHERE id = $1",
    id,
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE project_slugs SET freed_at = now() WHERE project_id = $1 AND freed_at IS NULL",
    id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    "project.deleted",
    id,
    json!({ "slug": access.project_slug }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(id),
    EventKind::ProjectUpdated,
    json!({ "change": "deleted" }),
  )
  .await?;
  tx.commit().await?;
  deleted_rows(state, access.org_id, Some(id))
    .await?
    .pop()
    .map(DeletedRow::view)
    .ok_or(ApiError::NotFound("project"))
}

/// List deleted projects.
///
/// The deleted projects the caller may restore: those it was an admin of.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/deleted-projects", tag = "projects", params(("org" = String, Path)),
  responses((status = 200, body = Page<DeletedProject>)))]
async fn list_deleted(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<DeletedProject>>> {
  let reach = access.deleted_reach(&state).await?;
  let restorable = deleted_rows(&state, access.org_id, None)
    .await?
    .into_iter()
    .filter(|row| {
      reach
        .role_in(row.id)
        .is_some_and(|role| access.can_as(role).contains(&ProjectAction::ProjectDelete))
    })
    .map(DeletedRow::view)
    .collect();
  Ok(Json(Page::all(restorable)))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestoreInput {
  /// A slug to come back under, for a project whose own was taken while it
  /// was deleted.
  pub slug: Option<String>,
}

/// Restore a deleted project.
///
/// Restores a deleted project as it was, archived or not, with its checks
/// resumed. The slugs it had come back where no project took them since;
/// its own slug taken, it needs another.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/deleted-projects/{id}/restore", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RestoreInput,
  responses((status = 200, body = Project)))]
async fn restore(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<RestoreInput>,
) -> ApiResult<Json<Project>> {
  let (_, id) = path;
  let reach = access.deleted_reach(&state).await?;
  let role = reach.role_in(id).ok_or(ApiError::NotFound("project"))?;
  if !access.can_as(role).contains(&ProjectAction::ProjectDelete) {
    return Err(ApiError::Forbidden(ProjectAction::ProjectDelete.denial()));
  }
  let wanted = body
    .slug
    .as_deref()
    .map(|slug| project_slug(Some(slug), slug))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Project(id)).await?;
  let project = sqlx::query!(
    r#"SELECT slug, archived_at IS NOT NULL AS "archived!" FROM projects
       WHERE id = $1 AND org_id = $2 AND deleted_at IS NOT NULL FOR UPDATE"#,
    id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  sqlx::query!(
    "UPDATE project_slugs s SET freed_at = NULL
     WHERE s.project_id = $1 AND s.freed_at IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM project_slugs o WHERE o.org_id = s.org_id AND o.slug = s.slug
                       AND o.freed_at IS NULL)",
    id,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "DELETE FROM project_slugs WHERE project_id = $1 AND freed_at IS NOT NULL",
    id
  )
  .execute(&mut *tx)
  .await?;
  let slug = restored_slug(&mut tx, access.org_id, id, wanted, project.slug).await?;
  sqlx::query!(
    "UPDATE projects SET deleted_at = NULL, deleted_by_user = NULL, deleted_by_key = NULL, slug = $2,
                         updated_at = now()
     WHERE id = $1",
    id,
    slug,
  )
  .execute(&mut *tx)
  .await?;
  if !project.archived {
    resume(&mut tx, id).await?;
  }
  audit::write(
    &mut *tx,
    audit::Scope::Project {
      org: access.org_id,
      project: id,
    },
    audit::Actor::from(&access),
    "project.restored",
    id,
    json!({ "slug": slug }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(id),
    EventKind::ProjectUpdated,
    json!({ "change": "restored", "slug": slug }),
  )
  .await?;
  tx.commit().await?;
  let row = projects::rows(&state, access.org_id, access.actor.user_id(), None, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("project"))?;
  Ok(Json(row.view(&state, &access.slug, role, access.can_as(role))?))
}

/// The slug a project being restored comes back under, made its own:
/// `wanted`, or the one it had, `own`, when no project took it since.
async fn restored_slug(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  id: Uuid,
  wanted: Option<String>,
  own: String,
) -> ApiResult<String> {
  let slug = wanted.unwrap_or(own.clone());
  if let Some(holder) = holder(&mut **tx, org, &slug)
    .await?
    .filter(|holder| holder.project != id)
  {
    let free = free_slug(&mut **tx, org, &slug).await?;
    return Err(ApiError::conflict_on(
      "slug",
      if slug == own {
        format!("another project took {slug} while this one was deleted; restore it under another slug, such as {free}")
      } else {
        holder.taken(&slug, &free)
      },
    ));
  }
  claim_slug(tx, org, id, &slug).await?;
  Ok(slug)
}

/// Release a project's previous slug.
///
/// Releases a slug the project had before, for another project to take.
/// Links, deploy files and CI jobs naming it stop reaching the project.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/slugs/{slug}", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path), ("slug" = String, Path)), responses((status = 204)))]
async fn release_slug(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, String)>,
) -> ApiResult<StatusCode> {
  let (_, _, slug) = path;
  access.allow(ProjectAction::ProjectEdit)?;
  let id = access.project_id;
  let mut tx = state.db.begin().await?;
  sqlx::query_scalar!(
    "DELETE FROM project_slugs WHERE project_id = $1 AND slug = $2 AND replaced_at IS NOT NULL AND freed_at IS NULL
     RETURNING slug",
    id,
    slug,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("previous slug"))?;
  audit::record(&mut *tx, &access, "project.slug_released", id, json!({ "slug": slug })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(id),
    EventKind::ProjectUpdated,
    json!({ "change": "updated" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// What deleting the project takes with it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectImpact {
  pub checks: i64,
  /// The checks' runs still kept.
  pub runs: i64,
  pub incidents: i64,
  /// Suites, each a source with runs here.
  pub suites: i64,
  pub suite_runs: i64,
  /// Browser sessions, recordings among them.
  pub sessions: i64,
  /// Runs of the built-in agent.
  pub agent_runs: i64,
  pub environments: i64,
  /// Variables and secrets of the project and its environments.
  pub values: i64,
  pub tunnels: i64,
  pub browser_files: i64,
  pub baselines: i64,
  /// Status page components that stop following the project's checks.
  pub status_page_components: Vec<ImpactComponent>,
  /// People whose only project it is: they reach nothing in the
  /// organization after it goes.
  pub people: Vec<ImpactPerson>,
  /// API keys whose only project it is.
  pub keys: Vec<ImpactKey>,
  /// How long it can be restored.
  pub restore_days: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImpactComponent {
  pub status_page_id: Uuid,
  pub status_page: String,
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImpactPerson {
  pub user_id: Uuid,
  pub name: String,
  pub email: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImpactKey {
  pub key_id: Uuid,
  pub name: String,
  pub prefix: String,
}

/// Every run in the project's history. The rollups count those whose rows
/// are gone, once the runs from before them are counted there too.
async fn runs_in_history(state: &AppState, project: Uuid) -> ApiResult<i64> {
  Ok(
    sqlx::query_scalar!(
      r#"SELECT CASE WHEN (SELECT completed_at IS NOT NULL FROM run_history)
           THEN (SELECT coalesce(sum(runs), 0) FROM check_stats_hourly
                 WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1))
                + (SELECT coalesce(sum(runs), 0) FROM check_unjudged_hourly
                   WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1))
           ELSE (SELECT count(*) FROM runs WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1))
         END::bigint AS "runs!""#,
      project
    )
    .fetch_one(&state.db)
    .await?,
  )
}

/// Get what deleting a project takes.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/impact", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = ProjectImpact)))]
async fn impact(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<ProjectImpact>> {
  access.allow(ProjectAction::ProjectDelete)?;
  let id = access.project_id;
  let counts = sqlx::query!(
    r#"SELECT
         (SELECT count(*) FROM checks WHERE project_id = $1) AS "checks!",
         (SELECT count(*) FROM incidents WHERE project_id = $1) AS "incidents!",
         (SELECT count(*) FROM suites WHERE project_id = $1) AS "suites!",
         (SELECT count(*) FROM suite_runs WHERE project_id = $1) AS "suite_runs!",
         (SELECT count(*) FROM browser_sessions WHERE project_id = $1) AS "sessions!",
         (SELECT count(*) FROM agent_runs WHERE project_id = $1) AS "agent_runs!",
         (SELECT count(*) FROM environments WHERE project_id = $1) AS "environments!",
         (SELECT count(*) FROM variables WHERE project_id = $1) AS "values!",
         (SELECT count(*) FROM tunnels WHERE project_id = $1 AND closed_at IS NULL) AS "tunnels!",
         (SELECT count(*) FROM browser_files WHERE project_id = $1) AS "browser_files!",
         (SELECT count(*) FROM visual_baselines WHERE project_id = $1) AS "baselines!""#,
    id
  )
  .fetch_one(&state.db)
  .await?;
  let components = sqlx::query_as!(
    ImpactComponent,
    r#"SELECT sp.id AS status_page_id, sp.title AS status_page, pc.name
       FROM status_component_checks cc JOIN status_components pc ON pc.id = cc.component_id
       JOIN status_pages sp ON sp.id = pc.page_id JOIN checks c ON c.id = cc.check_id
       WHERE c.project_id = $1 GROUP BY sp.id, sp.title, pc.id, pc.name, pc.position ORDER BY sp.title, pc.position"#,
    id
  )
  .fetch_all(&state.db)
  .await?;
  let people = sqlx::query_as!(
    ImpactPerson,
    r#"WITH person AS (
         SELECT m.user_id, m.role FROM memberships m
         WHERE m.org_id = $1 AND m.suspended_at IS NULL AND m.role NOT IN ('owner', 'admin')
       ),
       grouped AS (
         SELECT i.user_id, g AS name FROM sso_identities i, unnest(i.groups) g WHERE i.org_id = $1
         UNION
         SELECT gm.user_id, sg.display_name FROM scim_groups sg JOIN scim_group_members gm ON gm.group_id = sg.id
         WHERE sg.org_id = $1
       ),
       reached AS (
         SELECT pe.user_id, p.id AS project_id FROM person pe
         JOIN projects p ON p.org_id = $1 AND p.deleted_at IS NULL
         WHERE (pe.role IN ('member', 'viewer') AND p.default_access <> 'none')
            OR EXISTS (SELECT 1 FROM project_members pm WHERE pm.project_id = p.id
                       AND (pm.user_id = pe.user_id
                            OR pm.group_name IN (SELECT g.name FROM grouped g WHERE g.user_id = pe.user_id)))
       )
       SELECT u.id AS user_id, u.name, u.email::text AS "email!" FROM users u
       WHERE u.id IN (SELECT user_id FROM reached GROUP BY user_id HAVING bool_and(project_id = $2))
       ORDER BY u.name, u.email"#,
    access.org_id,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  let keys = sqlx::query_as!(
    ImpactKey,
    r#"WITH reached AS (
         SELECT k.id AS key_id, p.id AS project_id FROM api_keys k
         JOIN projects p ON p.org_id = k.org_id AND p.deleted_at IS NULL
         WHERE k.org_id = $1 AND k.revoked_at IS NULL AND k.oidc_claims IS NULL AND k.agent_run_id IS NULL
           AND (k.expires_at IS NULL OR k.expires_at > now()) AND k.role NOT IN ('owner', 'admin')
           AND ((k.role IN ('member', 'viewer') AND p.default_access <> 'none')
                OR EXISTS (SELECT 1 FROM project_members pm WHERE pm.project_id = p.id AND pm.key_id = k.id))
       )
       SELECT k.id AS key_id, k.name, k.prefix FROM api_keys k
       WHERE k.id IN (SELECT key_id FROM reached GROUP BY key_id HAVING bool_and(project_id = $2))
       ORDER BY k.name"#,
    access.org_id,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(ProjectImpact {
    checks: counts.checks,
    runs: runs_in_history(&state, id).await?,
    incidents: counts.incidents,
    suites: counts.suites,
    suite_runs: counts.suite_runs,
    sessions: counts.sessions,
    agent_runs: counts.agent_runs,
    environments: counts.environments,
    values: counts.values,
    tunnels: counts.tunnels,
    browser_files: counts.browser_files,
    baselines: counts.baselines,
    status_page_components: components,
    people,
    keys,
    restore_days: RESTORE_DAYS,
  }))
}
