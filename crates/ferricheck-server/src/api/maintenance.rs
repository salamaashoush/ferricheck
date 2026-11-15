use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::checks::normalize_tags;
use crate::api::owner::Owner;
use crate::api::types::Page;
use crate::api::types::{ProjectFacet, required};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_window, update, delete))
    .routes(routes!(list_project, create_project))
    .routes(routes!(get_project_window, update_project, delete_project))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Recurrence {
  /// Once, from `startsAt` to `endsAt`.
  #[default]
  None,
  /// Every day at the first occurrence's time of day in the window's time zone.
  Daily,
  /// Every week on the first occurrence's weekday and time.
  Weekly,
}

impl Recurrence {
  pub(crate) const fn as_str(self) -> &'static str {
    match self {
      Self::None => "none",
      Self::Daily => "daily",
      Self::Weekly => "weekly",
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceWindow {
  pub id: Uuid,
  /// The project whose checks it covers; `null` for the organization's,
  /// which cover every project's.
  pub project_id: Option<Uuid>,
  pub project_slug: Option<String>,
  pub name: String,
  /// The first occurrence.
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  /// Covers every check it reaches, ignoring `checkIds` and `tags`.
  pub every_check: bool,
  pub check_ids: Vec<Uuid>,
  /// Covers every check carrying any of these.
  pub tags: Vec<String>,
  #[schema(value_type = Recurrence)]
  pub recurrence: String,
  /// IANA name; recurring windows repeat at the same local time in it.
  pub timezone: String,
  pub active: bool,
  /// The key of a window a deploy file declares: the next deploy replaces
  /// it, or removes it once the file no longer does.
  pub key: Option<String>,
}

/// The windows of the organization, or of a project with the
/// organization's after them, which cover it too.
pub(crate) async fn windows(
  state: &AppState,
  org: Uuid,
  project: Option<Uuid>,
  id: Option<Uuid>,
) -> ApiResult<Vec<MaintenanceWindow>> {
  Ok(
    sqlx::query_as!(
      MaintenanceWindow,
      r#"SELECT w.id, w.project_id, p.slug AS "project_slug?", w.name, w.starts_at, w.ends_at, w.every_check,
                maintenance_check_ids(w) AS "check_ids!", w.tags, w.recurrence, w.timezone,
                maintenance_active(w, now()) AS "active!", w.key
         FROM maintenance_windows w LEFT JOIN projects p ON p.id = w.project_id
         WHERE w.org_id = $1 AND (w.project_id IS NULL OR w.project_id = $2)
           AND ($3::uuid IS NULL OR w.id = $3)
           AND ($3::uuid IS NOT NULL OR w.recurrence <> 'none' OR w.ends_at > now() - interval '30 days')
         ORDER BY w.project_id IS NULL, w.starts_at DESC"#,
      org,
      project,
      id,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// List maintenance windows.
///
/// The organization's own windows, covering every project, then the
/// windows of every project the caller reaches, or of those `project`
/// names.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(crate::api::types::Cursor, ("org" = String, Path), ProjectFacet),
  responses((status = 200, body = Page<MaintenanceWindow>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<MaintenanceWindow>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(Page::after(
    sqlx::query_as!(
      MaintenanceWindow,
      r#"SELECT w.id, w.project_id, p.slug AS "project_slug?", w.name, w.starts_at, w.ends_at, w.every_check,
                maintenance_check_ids(w) AS "check_ids!", w.tags, w.recurrence, w.timezone,
                maintenance_active(w, now()) AS "active!", w.key
         FROM maintenance_windows w LEFT JOIN projects p ON p.id = w.project_id
         WHERE w.org_id = $1
           AND (w.project_id IS NULL
                OR (p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR w.project_id = ANY($2))))
           AND (w.recurrence <> 'none' OR w.ends_at > now() - interval '30 days')
         ORDER BY w.project_id IS NOT NULL, w.starts_at DESC"#,
      access.org_id,
      within.projects(),
    )
    .fetch_all(&state.db)
    .await?,
    &cursor,
    |item| item.id,
  )))
}

/// List a project's maintenance windows.
///
/// The project's windows, then the organization's, which cover it too.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/maintenance", tag = "maintenance",
  params(crate::api::types::Cursor, ("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<MaintenanceWindow>)))]
async fn list_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<MaintenanceWindow>>> {
  Ok(Json(Page::after(
    windows(&state, access.org_id, Some(access.project_id), None).await?,
    &cursor,
    |item| item.id,
  )))
}

/// One of the owner's own windows.
async fn own(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<MaintenanceWindow> {
  windows(state, owner.org().org_id, owner.project(), Some(id))
    .await?
    .pop()
    .filter(|window| window.project_id == owner.project())
    .ok_or(ApiError::NotFound("maintenance window"))
}

/// Get a maintenance window.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = MaintenanceWindow)))]
async fn get_window(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<MaintenanceWindow>> {
  let id = path.1;
  Ok(Json(own(&state, Owner::Org(&access), id).await?))
}

/// Get a project's maintenance window.
///
/// One of the project's windows.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = MaintenanceWindow)))]
async fn get_project_window(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<MaintenanceWindow>> {
  let id = path.2;
  Ok(Json(own(&state, Owner::Project(&access), id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WindowInput {
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  /// The project's checks it covers; only a project's window names any.
  /// With `tags` empty too, the window covers every check it reaches: the
  /// project's, or for the organization's every project's.
  #[serde(default)]
  pub check_ids: Vec<Uuid>,
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub recurrence: Recurrence,
  /// Defaults to UTC.
  pub timezone: Option<String>,
}

pub(crate) struct Valid {
  pub name: String,
  pub tags: Vec<String>,
  pub timezone: String,
  pub checks: Vec<Uuid>,
}

pub(crate) async fn check_window(state: &AppState, owner: Owner<'_>, input: &WindowInput) -> ApiResult<Valid> {
  let name = required("name", &input.name, 120)?;
  if input.ends_at <= input.starts_at {
    return Err(ApiError::invalid("endsAt", "a window ends after it starts"));
  }
  let length = input.ends_at - input.starts_at;
  if length > chrono::Duration::days(31) {
    return Err(ApiError::invalid("endsAt", "a window lasts at most 31 days"));
  }
  match input.recurrence {
    Recurrence::Daily if length >= chrono::Duration::days(1) => {
      return Err(ApiError::invalid("endsAt", "a daily window lasts less than a day"));
    },
    Recurrence::Weekly if length >= chrono::Duration::days(7) => {
      return Err(ApiError::invalid("endsAt", "a weekly window lasts less than a week"));
    },
    _ => {},
  }
  let tags = normalize_tags(&input.tags)?;
  let timezone = input.timezone.as_deref().map_or("UTC", str::trim).to_owned();
  if !crate::api::types::known_time_zone(&state.db, &timezone).await? {
    return Err(ApiError::invalid("timezone", format!("unknown time zone {timezone}")));
  }
  let mut checks = input.check_ids.clone();
  checks.sort_unstable();
  checks.dedup();
  if !checks.is_empty() && owner.project().is_none() {
    return Err(ApiError::invalid(
      "checkIds",
      "an organization-wide window covers every project's checks, or those with its tags; schedule one for \
       some checks in their project",
    ));
  }
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM checks WHERE id = ANY($1) AND project_id = $2"#,
    &checks,
    owner.project(),
  )
  .fetch_one(&state.db)
  .await?;
  if usize::try_from(found).unwrap_or(0) != checks.len() {
    return Err(ApiError::invalid("checkIds", "unknown check"));
  }
  Ok(Valid {
    name,
    tags,
    timezone,
    checks,
  })
}

async fn set_checks(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  window: Uuid,
  project: Option<Uuid>,
  checks: &[Uuid],
) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM maintenance_window_checks WHERE window_id = $1", window)
    .execute(&mut **tx)
    .await?;
  if let Some(project) = project {
    sqlx::query!(
      "INSERT INTO maintenance_window_checks (window_id, project_id, check_id) SELECT $1, $2, unnest($3::uuid[])",
      window,
      project,
      checks
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// Schedule a maintenance window.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(("org" = String, Path)),
  request_body = WindowInput, responses((status = 201, body = MaintenanceWindow)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<WindowInput>,
) -> ApiResult<(StatusCode, Json<MaintenanceWindow>)> {
  create_at(&state, Owner::Org(&access), input).await
}

/// Schedule a project's maintenance window.
///
/// A window of the project, covering the project's checks it names.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/maintenance", tag = "maintenance",
  params(("org" = String, Path), ("project" = String, Path)), request_body = WindowInput,
  responses((status = 201, body = MaintenanceWindow)))]
async fn create_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<WindowInput>,
) -> ApiResult<(StatusCode, Json<MaintenanceWindow>)> {
  create_at(&state, Owner::Project(&access), input).await
}

async fn create_at(
  state: &AppState,
  owner: Owner<'_>,
  input: WindowInput,
) -> ApiResult<(StatusCode, Json<MaintenanceWindow>)> {
  owner.manage()?;
  let valid = check_window(state, owner, &input).await?;
  let mut tx = state.db.begin().await?;
  let id = insert(&mut tx, owner, &input, &valid, None).await?;
  owner
    .record(&mut *tx, "maintenance.created", id, json!({ "name": valid.name }))
    .await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(own(state, owner, id).await?)))
}

pub(crate) async fn insert(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  input: &WindowInput,
  valid: &Valid,
  key: Option<&str>,
) -> sqlx::Result<Uuid> {
  let id = sqlx::query_scalar!(
    r#"INSERT INTO maintenance_windows (org_id, project_id, name, starts_at, ends_at, every_check, tags, recurrence,
                                        timezone, key)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
       RETURNING id"#,
    owner.org().org_id,
    owner.project(),
    valid.name,
    input.starts_at,
    input.ends_at,
    valid.checks.is_empty() && valid.tags.is_empty(),
    &valid.tags,
    input.recurrence.as_str(),
    valid.timezone,
    key,
  )
  .fetch_one(&mut **tx)
  .await?;
  set_checks(tx, id, owner.project(), &valid.checks).await?;
  Ok(id)
}

/// Replaces one of the owner's windows, keeping its key. Answers whether
/// there was one.
pub(crate) async fn replace(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  id: Uuid,
  input: &WindowInput,
  valid: &Valid,
) -> sqlx::Result<bool> {
  let found = sqlx::query_scalar!(
    "UPDATE maintenance_windows w SET name = $4, starts_at = $5, ends_at = $6, every_check = $7, tags = $8,
            recurrence = $9, timezone = $10
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3
     RETURNING id",
    id,
    owner.org().org_id,
    owner.project(),
    valid.name,
    input.starts_at,
    input.ends_at,
    valid.checks.is_empty() && valid.tags.is_empty(),
    &valid.tags,
    input.recurrence.as_str(),
    valid.timezone,
  )
  .fetch_optional(&mut **tx)
  .await?;
  if found.is_some() {
    set_checks(tx, id, owner.project(), &valid.checks).await?;
  }
  Ok(found.is_some())
}

/// Replace a maintenance window.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = WindowInput, responses((status = 200, body = MaintenanceWindow)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<WindowInput>,
) -> ApiResult<Json<MaintenanceWindow>> {
  let id = path.1;
  update_at(&state, Owner::Org(&access), id, input).await
}

/// Replace a project's maintenance window.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = WindowInput,
  responses((status = 200, body = MaintenanceWindow)))]
async fn update_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<WindowInput>,
) -> ApiResult<Json<MaintenanceWindow>> {
  let id = path.2;
  update_at(&state, Owner::Project(&access), id, input).await
}

async fn update_at(
  state: &AppState,
  owner: Owner<'_>,
  id: Uuid,
  input: WindowInput,
) -> ApiResult<Json<MaintenanceWindow>> {
  owner.manage()?;
  let valid = check_window(state, owner, &input).await?;
  let mut tx = state.db.begin().await?;
  if !replace(&mut tx, owner, id, &input, &valid).await? {
    return Err(ApiError::NotFound("maintenance window"));
  }
  owner
    .record(&mut *tx, "maintenance.updated", id, json!({ "name": valid.name }))
    .await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok(Json(own(state, owner, id).await?))
}

/// Delete a maintenance window.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.1;
  delete_at(&state, Owner::Org(&access), id).await
}

/// Delete a project's maintenance window.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_project(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let id = path.2;
  delete_at(&state, Owner::Project(&access), id).await
}

async fn delete_at(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<StatusCode> {
  owner.manage()?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM maintenance_windows WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3",
    id,
    owner.org().org_id,
    owner.project(),
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("maintenance window"));
  }
  owner.record(&mut *tx, "maintenance.deleted", id, json!({})).await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
