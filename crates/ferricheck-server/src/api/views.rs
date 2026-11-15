//! Saved views of the lists that filter: checks, runs, incidents, suite
//! runs and sessions. A view keeps the list's state as its page keeps it in
//! its address (filters, sort and columns) under a name, for its owner
//! alone or shared with the project it was saved in, and each person may
//! make one of a list's views the one it opens on. Views are a person's:
//! API keys have none.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::Page;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_views, create_view))
    .routes(routes!(update_view, delete_view))
    .routes(routes!(make_default, clear_default))
}

/// The most a view's state may hold, serialized.
const MAX_STATE: usize = 8 * 1024;
const MAX_NAME: usize = 80;

/// A list a view can be saved of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewList {
  Checks,
  Runs,
  Incidents,
  SuiteRuns,
  Sessions,
}

impl ViewList {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Checks => "checks",
      Self::Runs => "runs",
      Self::Incidents => "incidents",
      Self::SuiteRuns => "suite_runs",
      Self::Sessions => "sessions",
    }
  }
}

/// What the reader may do with a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewAction {
  /// Rename it, change what it holds, share it or stop sharing it.
  Edit,
  Delete,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SavedView {
  pub id: Uuid,
  pub list: ViewList,
  /// The project it was saved in; none for an organization-level list's.
  pub project: Option<String>,
  pub name: String,
  /// Everyone in the project sees it.
  pub shared: bool,
  pub owner: String,
  /// The reader saved it.
  pub mine: bool,
  /// The reader's list opens on it.
  pub is_default: bool,
  /// The list's state as its address holds it: filters, sort, columns.
  #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
  pub state: serde_json::Value,
  pub updated_at: DateTime<Utc>,
  pub can: Vec<ViewAction>,
}

struct Row {
  id: Uuid,
  list: String,
  project_id: Option<Uuid>,
  project: Option<String>,
  name: String,
  shared: bool,
  owner_id: Uuid,
  owner: String,
  is_default: bool,
  state: serde_json::Value,
  updated_at: DateTime<Utc>,
}

fn list_of(text: &str) -> ViewList {
  match text {
    "runs" => ViewList::Runs,
    "incidents" => ViewList::Incidents,
    "suite_runs" => ViewList::SuiteRuns,
    "sessions" => ViewList::Sessions,
    _ => ViewList::Checks,
  }
}

impl Row {
  fn into_view(self, access: &OrgAccess, me: Uuid) -> SavedView {
    let mine = self.owner_id == me;
    // A project admin tidies the views shared with the project.
    let admin = self
      .project_id
      .and_then(|project| access.role_in(project))
      .is_some_and(|role| role == ferricheck_core::ProjectRole::Admin);
    let can = if mine || (self.shared && admin) {
      vec![ViewAction::Edit, ViewAction::Delete]
    } else {
      Vec::new()
    };
    SavedView {
      id: self.id,
      list: list_of(&self.list),
      project: self.project,
      name: self.name,
      shared: self.shared,
      owner: self.owner,
      mine,
      is_default: self.is_default,
      state: self.state,
      updated_at: self.updated_at,
      can,
    }
  }
}

/// The person behind the credentials; a view is theirs.
fn person(access: &OrgAccess) -> ApiResult<Uuid> {
  access
    .actor
    .user_id()
    .ok_or(ApiError::Forbidden("saved views belong to a person, not an API key"))
}

/// The project a request names, once the caller is known to reach it.
async fn project_of(state: &AppState, access: &OrgAccess, named: Option<&str>) -> ApiResult<Option<Uuid>> {
  crate::auth::reached_project(state, access, named).await
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ViewQuery {
  pub list: ViewList,
  /// The project's slug or id; none for the organization-level list.
  pub project: Option<String>,
}

async fn rows(
  state: &AppState,
  access: &OrgAccess,
  me: Uuid,
  list: ViewList,
  project: Option<Uuid>,
  id: Option<Uuid>,
) -> ApiResult<Vec<SavedView>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT v.id, v.list, v.project_id, p.slug AS "project?", v.name, v.shared, v.owner_id,
              coalesce(u.name, u.email::text) AS "owner!",
              EXISTS (SELECT 1 FROM saved_view_defaults d WHERE d.view_id = v.id AND d.user_id = $3) AS "is_default!",
              v.state, v.updated_at
       FROM saved_views v JOIN users u ON u.id = v.owner_id LEFT JOIN projects p ON p.id = v.project_id
       WHERE v.org_id = $1 AND v.list = $2 AND v.scope = coalesce($4, '00000000-0000-0000-0000-000000000000'::uuid)
         AND (v.owner_id = $3 OR v.shared) AND ($5::uuid IS NULL OR v.id = $5)
       ORDER BY lower(v.name), v.id"#,
    access.org_id,
    list.as_str(),
    me,
    project,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(|row| row.into_view(access, me)).collect())
}

/// List saved views.
///
/// A list's views the caller sees: their own and those shared with the
/// project, by name, each saying whether it is the caller's default.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/views", tag = "organizations",
  params(("org" = String, Path), ViewQuery), responses((status = 200, body = Page<SavedView>)))]
async fn list_views(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<ViewQuery>,
) -> ApiResult<Json<Page<SavedView>>> {
  let me = person(&access)?;
  let project = project_of(&state, &access, query.project.as_deref()).await?;
  Ok(Json(Page::all(
    rows(&state, &access, me, query.list, project, None).await?,
  )))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ViewInput {
  pub list: ViewList,
  /// The project's slug or id; none for an organization-level list.
  #[serde(default)]
  pub project: Option<String>,
  pub name: String,
  /// Share it with everyone in the project.
  #[serde(default)]
  pub shared: bool,
  /// The list's state as its address holds it.
  #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
  pub state: serde_json::Value,
  /// Make it the list the caller opens on.
  #[serde(default)]
  pub default: bool,
}

fn checked_name(name: &str) -> ApiResult<String> {
  let name = name.trim();
  if name.is_empty() || name.chars().count() > MAX_NAME {
    return Err(ApiError::invalid(
      "name",
      format!("a view's name is 1 to {MAX_NAME} characters"),
    ));
  }
  Ok(name.to_owned())
}

fn checked_state(state: &serde_json::Value) -> ApiResult<()> {
  if !state.is_object() {
    return Err(ApiError::invalid(
      "state",
      "a view's state is an object of the list's filters",
    ));
  }
  if state.to_string().len() > MAX_STATE {
    return Err(ApiError::invalid("state", "a view's state is at most 8 KiB"));
  }
  Ok(())
}

/// Sharing needs a project to share with.
fn may_share(project: Option<Uuid>, shared: bool) -> ApiResult<()> {
  if shared && project.is_none() {
    return Err(ApiError::invalid(
      "shared",
      "a view is shared with a project; save it in one",
    ));
  }
  Ok(())
}

async fn set_default(
  tx: &mut sqlx::PgConnection,
  org: Uuid,
  me: Uuid,
  (list, project): (ViewList, Option<Uuid>),
  view: Uuid,
) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO saved_view_defaults (user_id, org_id, scope, list, view_id)
     VALUES ($1, $2, coalesce($3, '00000000-0000-0000-0000-000000000000'::uuid), $4, $5)
     ON CONFLICT (user_id, org_id, scope, list) DO UPDATE SET view_id = EXCLUDED.view_id",
    me,
    org,
    project,
    list.as_str(),
    view,
  )
  .execute(&mut *tx)
  .await?;
  Ok(())
}

async fn changed(tx: &mut sqlx::PgConnection, org: Uuid, project: Option<Uuid>, id: Uuid) -> sqlx::Result<()> {
  publish(
    &mut *tx,
    org,
    project,
    EventKind::ConfigUpdated,
    json!({ "viewId": id }),
  )
  .await
}

/// Save a view.
///
/// Saves a list's filters, sort and columns under a name, the caller's
/// alone or shared with the project.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/views", tag = "organizations",
  params(("org" = String, Path)), request_body = ViewInput, responses((status = 201, body = SavedView)))]
async fn create_view(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ViewInput>,
) -> ApiResult<(StatusCode, Json<SavedView>)> {
  let me = person(&access)?;
  let project = project_of(&state, &access, input.project.as_deref()).await?;
  let name = checked_name(&input.name)?;
  checked_state(&input.state)?;
  may_share(project, input.shared)?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO saved_views (org_id, project_id, list, name, owner_id, shared, state)
     VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    access.org_id,
    project,
    input.list.as_str(),
    name,
    me,
    input.shared,
    input.state,
  )
  .fetch_one(&mut *tx)
  .await?;
  if input.default {
    set_default(&mut tx, access.org_id, me, (input.list, project), id).await?;
  }
  record(&mut tx, &access, project, "saved_view.created", id, &name, input.shared).await?;
  changed(&mut tx, access.org_id, project, id).await?;
  tx.commit().await?;
  let view = rows(&state, &access, me, input.list, project, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("view"))?;
  Ok((StatusCode::CREATED, Json(view)))
}

async fn record(
  tx: &mut sqlx::PgConnection,
  access: &OrgAccess,
  project: Option<Uuid>,
  action: &str,
  id: Uuid,
  name: &str,
  shared: bool,
) -> sqlx::Result<()> {
  let scope = match project {
    Some(project) => audit::Scope::Project {
      org: access.org_id,
      project,
    },
    None => audit::Scope::Org(access.org_id),
  };
  audit::write(
    &mut *tx,
    scope,
    audit::Actor::from(access),
    action,
    id,
    json!({ "name": name, "shared": shared }),
  )
  .await
}

/// A view the caller may change: their own, or one shared with a project
/// they administer. Another's private view is not found.
async fn editable(
  tx: &mut sqlx::PgConnection,
  access: &OrgAccess,
  me: Uuid,
  id: Uuid,
) -> ApiResult<(ViewList, Option<Uuid>, String, bool)> {
  let row = sqlx::query!(
    "SELECT list, project_id, name, shared, owner_id FROM saved_views WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("view"))?;
  let reached = row.project_id.is_none_or(|project| access.role_in(project).is_some());
  if !reached || (row.owner_id != me && !row.shared) {
    return Err(ApiError::NotFound("view"));
  }
  let admin = row
    .project_id
    .and_then(|project| access.role_in(project))
    .is_some_and(|role| role == ferricheck_core::ProjectRole::Admin);
  if row.owner_id != me && !admin {
    return Err(ApiError::Forbidden(
      "only whoever saved a view, or an admin of its project, can change it",
    ));
  }
  Ok((list_of(&row.list), row.project_id, row.name, row.shared))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ViewPatch {
  #[serde(default)]
  pub name: Option<String>,
  #[serde(default)]
  pub shared: Option<bool>,
  #[serde(default)]
  #[schema(value_type = Option<std::collections::HashMap<String, serde_json::Value>>)]
  pub state: Option<serde_json::Value>,
}

/// Change a saved view.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/views/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ViewPatch,
  responses((status = 200, body = SavedView)))]
async fn update_view(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<ViewPatch>,
) -> ApiResult<Json<SavedView>> {
  let (_, id) = path;
  let me = person(&access)?;
  let mut tx = state.db.begin().await?;
  let (list, project, was, shared) = editable(&mut tx, &access, me, id).await?;
  let name = match &input.name {
    Some(name) => checked_name(name)?,
    None => was,
  };
  if let Some(next) = &input.state {
    checked_state(next)?;
  }
  let shared = input.shared.unwrap_or(shared);
  may_share(project, shared)?;
  sqlx::query!(
    "UPDATE saved_views SET name = $2, shared = $3, state = coalesce($4, state), updated_at = now() WHERE id = $1",
    id,
    name,
    shared,
    input.state,
  )
  .execute(&mut *tx)
  .await?;
  // A view no longer shared is no default of anyone but its owner's.
  if !shared {
    sqlx::query!(
      "DELETE FROM saved_view_defaults d USING saved_views v
       WHERE d.view_id = v.id AND v.id = $1 AND d.user_id <> v.owner_id",
      id
    )
    .execute(&mut *tx)
    .await?;
  }
  record(&mut tx, &access, project, "saved_view.updated", id, &name, shared).await?;
  changed(&mut tx, access.org_id, project, id).await?;
  tx.commit().await?;
  rows(&state, &access, me, list, project, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("view"))
}

/// Delete a saved view.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/views/{id}", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_view(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let me = person(&access)?;
  let mut tx = state.db.begin().await?;
  let (_, project, name, shared) = editable(&mut tx, &access, me, id).await?;
  sqlx::query!("DELETE FROM saved_views WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  record(&mut tx, &access, project, "saved_view.deleted", id, &name, shared).await?;
  changed(&mut tx, access.org_id, project, id).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// A view the caller sees: their own, or one shared with a project they
/// reach; its list and project.
async fn visible(state: &AppState, access: &OrgAccess, me: Uuid, id: Uuid) -> ApiResult<(ViewList, Option<Uuid>)> {
  let view = sqlx::query!(
    "SELECT list, project_id FROM saved_views WHERE id = $1 AND org_id = $2 AND (owner_id = $3 OR shared)",
    id,
    access.org_id,
    me,
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|view| view.project_id.is_none_or(|project| access.role_in(project).is_some()))
  .ok_or(ApiError::NotFound("view"))?;
  Ok((list_of(&view.list), view.project_id))
}

/// Open a list on a view.
///
/// Makes a view the one the caller's list opens on when its address names
/// none: one of their own, or one shared with the project.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/views/{id}/default", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = SavedView)))]
async fn make_default(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<SavedView>> {
  let (_, id) = path;
  let me = person(&access)?;
  let (list, project) = visible(&state, &access, me, id).await?;
  let mut tx = state.db.begin().await?;
  set_default(&mut tx, access.org_id, me, (list, project), id).await?;
  tx.commit().await?;
  rows(&state, &access, me, list, project, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("view"))
}

/// Stop opening a list on a view.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/views/{id}/default", tag = "organizations",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn clear_default(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let me = person(&access)?;
  visible(&state, &access, me, id).await?;
  sqlx::query!(
    "DELETE FROM saved_view_defaults WHERE user_id = $1 AND org_id = $2 AND view_id = $3",
    me,
    access.org_id,
    id
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}
