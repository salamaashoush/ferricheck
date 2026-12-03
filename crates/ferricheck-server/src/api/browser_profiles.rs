//! Browser profiles: a project's named sign-ins that persist from one
//! session to the next. A session opened on a profile starts from its
//! storage state (cookies and each origin's storage) and, unless opened
//! read-only, writes the state back when it ends, so an agent stays signed
//! in across runs. Sealed with the organization's data key; the API shows
//! what a profile holds (cookies, origins, hosts), never its content.
//!
//! One session at a time writes a profile: opening a second that would
//! write it while the first is open is refused (409), and a read-only
//! session may start from it meanwhile, writing nothing back. Whichever
//! session started last would otherwise overwrite what the other saved.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::browser::{BrowserFileKind, BrowserFileSummary, valid_file_name};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_profiles, create_profile))
    .routes(routes!(rename_profile, delete_profile))
    .routes(routes!(clear_profile))
    .routes(routes!(list_org_profiles))
}

/// The session writing a profile now.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileWriter {
  pub session_id: Uuid,
  pub session_name: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfile {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  /// What a session's `profile` names it by.
  pub name: String,
  /// Bytes of storage state it holds; 0 until a session first saves it.
  pub size: i32,
  /// What its storage state holds: cookies, origins and their hosts.
  pub summary: BrowserFileSummary,
  /// The open session that writes it back when it ends.
  pub in_use_by: Option<ProfileWriter>,
  /// The session that last started from it.
  pub last_session_id: Option<Uuid>,
  pub created_by: Option<String>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  /// When a session last wrote it back.
  pub saved_at: Option<DateTime<Utc>>,
  /// When a session last started from it.
  pub last_used_at: Option<DateTime<Utc>>,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  name: String,
  size: i32,
  summary: serde_json::Value,
  writer_id: Option<Uuid>,
  writer_name: Option<String>,
  last_session_id: Option<Uuid>,
  created_by: Option<String>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  saved_at: Option<DateTime<Utc>>,
  last_used_at: Option<DateTime<Utc>>,
}

impl From<Row> for BrowserProfile {
  fn from(row: Row) -> Self {
    Self {
      id: row.id,
      project_id: row.project_id,
      project_slug: row.project_slug,
      name: row.name,
      size: row.size,
      summary: serde_json::from_value(row.summary).unwrap_or_default(),
      in_use_by: row.writer_id.map(|session_id| ProfileWriter {
        session_id,
        session_name: row.writer_name,
      }),
      last_session_id: row.last_session_id,
      created_by: row.created_by,
      created_at: row.created_at,
      updated_at: row.updated_at,
      saved_at: row.saved_at,
      last_used_at: row.last_used_at,
    }
  }
}

/// The project's profiles, or one of them. A writer whose session ended is
/// no writer.
async fn rows(state: &AppState, project: Uuid, id: Option<Uuid>) -> ApiResult<Vec<BrowserProfile>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT f.id, f.project_id, p.slug AS project_slug, f.name, f.size, f.summary, s.id AS "writer_id?",
              s.name AS writer_name, f.last_session_id,
              (SELECT u.name FROM users u WHERE u.id = f.created_by) AS created_by,
              f.created_at, f.updated_at, f.saved_at, f.last_used_at
       FROM browser_profiles f JOIN projects p ON p.id = f.project_id
       LEFT JOIN browser_sessions s ON s.id = f.writer_session_id AND s.status IN ('queued', 'starting', 'active')
       WHERE f.project_id = $1 AND ($2::uuid IS NULL OR f.id = $2)
       ORDER BY f.name"#,
    project,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(BrowserProfile::from).collect())
}

async fn one(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserProfile> {
  rows(state, access.project_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("profile"))
}

/// List browser profiles.
///
/// The project's profiles, by name, with what each holds and the session
/// writing it now.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/browser-profiles", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<BrowserProfile>)))]
async fn list_profiles(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<BrowserProfile>>> {
  Ok(Json(Page::all(rows(&state, access.project_id, None).await?)))
}

/// List browser profiles across projects.
///
/// The profiles of every project the caller reaches, or of those `project`
/// names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/browser-profiles", tag = "sessions",
  params(("org" = String, Path), Cursor, ProjectFacet), responses((status = 200, body = Page<BrowserProfile>)))]
async fn list_org_profiles(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<BrowserProfile>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT f.id, f.project_id, p.slug AS project_slug, f.name, f.size, f.summary, s.id AS "writer_id?",
              s.name AS writer_name, f.last_session_id,
              (SELECT u.name FROM users u WHERE u.id = f.created_by) AS created_by,
              f.created_at, f.updated_at, f.saved_at, f.last_used_at
       FROM browser_profiles f JOIN projects p ON p.id = f.project_id
       LEFT JOIN browser_sessions s ON s.id = f.writer_session_id AND s.status IN ('queued', 'starting', 'active')
       WHERE ($4::uuid IS NULL OR p.org_id = $4) AND p.deleted_at IS NULL
         AND ($1::uuid[] IS NULL OR f.project_id = ANY($1)) AND f.id < $2
       ORDER BY f.id DESC LIMIT $3"#,
    within.projects(),
    cursor.before(),
    limit + 1,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  let profiles = rows.into_iter().map(BrowserProfile::from).collect();
  Ok(Json(Page::from_overfetch(profiles, limit, |profile| profile.id)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ProfileInput {
  /// Letters, digits, `-`, `_` and `.`.
  pub name: String,
}

fn checked_name(name: &str) -> ApiResult<String> {
  let name = name.trim();
  if valid_file_name(name) {
    Ok(name.to_owned())
  } else {
    Err(ApiError::invalid(
      "name",
      "a name of letters, digits, -, _ and . such as shop-admin",
    ))
  }
}

/// Refuses another profile once the organization holds as many as its
/// plan allows. Read under the organization's row lock.
async fn room_for_one(tx: &mut sqlx::PgConnection, state: &AppState, org: Uuid) -> ApiResult<()> {
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", org)
    .fetch_one(&mut *tx)
    .await?;
  let max = crate::api::data::effective_for(state, &state.db, org)
    .await?
    .max_browser_profiles;
  let held = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM browser_profiles WHERE org_id = $1"#,
    org
  )
  .fetch_one(&mut *tx)
  .await?;
  if held >= max {
    return Err(ApiError::conflict_on(
      "name",
      format!("your plan keeps at most {max} browser profiles; delete one first"),
    ));
  }
  Ok(())
}

async fn insert(tx: &mut sqlx::PgConnection, access: &ProjectAccess, name: &str) -> ApiResult<Uuid> {
  let id = sqlx::query_scalar!(
    "INSERT INTO browser_profiles (org_id, project_id, name, created_by) VALUES ($1, $2, $3, $4) RETURNING id",
    access.org_id,
    access.project_id,
    name,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    "browser_profile.created",
    name,
    json!({ "projectId": access.project_id, "profileId": id }),
  )
  .await?;
  changed(tx, access, id).await?;
  Ok(id)
}

async fn changed(tx: &mut sqlx::PgConnection, access: &ProjectAccess, id: Uuid) -> sqlx::Result<()> {
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SessionUpdated,
    json!({ "profileId": id }),
  )
  .await
}

/// Create a browser profile.
///
/// An empty profile; the first session opened on it signs in and writes
/// it back. A session naming a profile the project lacks creates it too.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/browser-profiles", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path)), request_body = ProfileInput,
  responses((status = 201, body = BrowserProfile), (status = 409)))]
async fn create_profile(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<ProfileInput>,
) -> ApiResult<(StatusCode, Json<BrowserProfile>)> {
  access.allow(ProjectAction::SessionsRun)?;
  let name = checked_name(&input.name)?;
  let mut tx = state.db.begin().await?;
  room_for_one(&mut tx, &state, access.org_id).await?;
  let id = insert(&mut tx, &access, &name).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

/// The profile's name, once the caller may change it, locked.
async fn owned(tx: &mut sqlx::PgConnection, access: &ProjectAccess, id: Uuid) -> ApiResult<(String, Option<Uuid>)> {
  access.allow(ProjectAction::SessionsRun)?;
  let row = sqlx::query!(
    r#"SELECT f.name, s.id AS "writer?"
       FROM browser_profiles f
       LEFT JOIN browser_sessions s ON s.id = f.writer_session_id AND s.status IN ('queued', 'starting', 'active')
       WHERE f.id = $1 AND f.project_id = $2 FOR UPDATE OF f"#,
    id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("profile"))?;
  Ok((row.name, row.writer))
}

fn in_use(name: &str, session: Uuid) -> ApiError {
  ApiError::Conflict(format!(
    "session {session} is using the profile {name} and writes it back when it ends; end that session first"
  ))
}

/// Rename a browser profile.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = ProfileInput,
  responses((status = 200, body = BrowserProfile), (status = 409)))]
async fn rename_profile(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<ProfileInput>,
) -> ApiResult<Json<BrowserProfile>> {
  let (_, _, id) = path;
  let name = checked_name(&input.name)?;
  let mut tx = state.db.begin().await?;
  let (was, _) = owned(&mut tx, &access, id).await?;
  if was != name {
    sqlx::query!(
      "UPDATE browser_profiles SET name = $2, updated_at = now() WHERE id = $1",
      id,
      name
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
      &mut *tx,
      &access,
      "browser_profile.renamed",
      &name,
      json!({ "projectId": access.project_id, "profileId": id, "from": was }),
    )
    .await?;
    changed(&mut tx, &access, id).await?;
  }
  tx.commit().await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// Clear a browser profile.
///
/// Forgets every cookie and origin it holds, so the next session starts
/// signed out. Refused while a session writes it.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}/clear", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = BrowserProfile), (status = 409)))]
async fn clear_profile(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<BrowserProfile>> {
  let (_, _, id) = path;
  let mut tx = state.db.begin().await?;
  let (name, writer) = owned(&mut tx, &access, id).await?;
  if let Some(session) = writer {
    return Err(in_use(&name, session));
  }
  sqlx::query!(
    "UPDATE browser_profiles SET ciphertext = NULL, size = 0, summary = '{}', updated_at = now() WHERE id = $1",
    id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "browser_profile.cleared",
    &name,
    json!({ "projectId": access.project_id, "profileId": id }),
  )
  .await?;
  changed(&mut tx, &access, id).await?;
  tx.commit().await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// Delete a browser profile.
///
/// Refused while a session writes it. Sessions that started from it keep
/// its name.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 204), (status = 409)))]
async fn delete_profile(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  let mut tx = state.db.begin().await?;
  let (name, writer) = owned(&mut tx, &access, id).await?;
  if let Some(session) = writer {
    return Err(in_use(&name, session));
  }
  sqlx::query!("DELETE FROM browser_profiles WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "browser_profile.deleted",
    &name,
    json!({ "projectId": access.project_id, "profileId": id }),
  )
  .await?;
  changed(&mut tx, &access, id).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The profile a session opens on, taken for it inside the session's
/// transaction: created when the project has none of that name, and when
/// `write`, held as the session's to write back, refused while another
/// open session holds it.
pub(crate) async fn take(
  tx: &mut sqlx::PgConnection,
  state: &AppState,
  access: &ProjectAccess,
  name: &str,
  session: Uuid,
  write: bool,
) -> ApiResult<Uuid> {
  let found = sqlx::query_scalar!(
    "SELECT id FROM browser_profiles WHERE project_id = $1 AND name = $2 FOR UPDATE",
    access.project_id,
    name,
  )
  .fetch_optional(&mut *tx)
  .await?;
  let id = if let Some(id) = found {
    id
  } else {
    room_for_one(tx, state, access.org_id).await?;
    insert(tx, access, name).await?
  };
  if write {
    let writer = sqlx::query_scalar!(
      r#"SELECT s.id FROM browser_profiles f JOIN browser_sessions s ON s.id = f.writer_session_id
         WHERE f.id = $1 AND s.status IN ('queued', 'starting', 'active')"#,
      id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(writer) = writer {
      return Err(ApiError::conflict_on(
        "profile",
        format!(
          "session {writer} is writing the profile {name}; open this one with profileReadOnly, or end that one first"
        ),
      ));
    }
  }
  sqlx::query!(
    "UPDATE browser_profiles SET writer_session_id = CASE WHEN $3 THEN $2 ELSE writer_session_id END,
            last_session_id = $2, last_used_at = now()
     WHERE id = $1",
    id,
    session,
    write,
  )
  .execute(&mut *tx)
  .await?;
  changed(tx, access, id).await?;
  Ok(id)
}

/// The profile's storage state for a session starting from it, opened;
/// none while it is empty.
pub(crate) async fn starting_state(
  state: &AppState,
  org: Uuid,
  profile: Uuid,
) -> anyhow::Result<Option<serde_json::Value>> {
  let sealed = sqlx::query_scalar!("SELECT ciphertext FROM browser_profiles WHERE id = $1", profile)
    .fetch_optional(&state.db)
    .await?
    .flatten();
  match sealed {
    Some(sealed) => Ok(Some(serde_json::from_slice(
      &state
        .keys
        .open(org, crate::crypto::Purpose::BrowserProfile, &sealed)
        .await?,
    )?)),
    None => Ok(None),
  }
}

/// Writes the state a session ended with back to the profile it holds, in
/// the transaction that ends it. Answers why it was not written, when it
/// was not: the session no longer held it, or the state was not one.
pub(crate) async fn save(
  tx: &mut sqlx::PgConnection,
  state: &AppState,
  (org, session): (Uuid, Uuid),
  storage: &serde_json::Value,
) -> anyhow::Result<Option<String>> {
  let Some(profile) = sqlx::query!(
    "SELECT id, project_id FROM browser_profiles WHERE writer_session_id = $1 FOR UPDATE",
    session
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(Some("the session no longer held its profile".to_owned()));
  };
  let content = storage.to_string();
  let summary = match BrowserFileKind::StorageState.summarize(&content) {
    Ok(summary) => summary,
    Err(why) => return Ok(Some(why)),
  };
  let sealed = state
    .keys
    .seal(org, crate::crypto::Purpose::BrowserProfile, content.as_bytes())
    .await?;
  sqlx::query!(
    "UPDATE browser_profiles SET ciphertext = $2, size = $3, summary = $4, saved_at = now(), updated_at = now()
     WHERE id = $1",
    profile.id,
    sealed,
    i32::try_from(content.len()).unwrap_or(i32::MAX),
    serde_json::to_value(&summary)?,
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    org,
    Some(profile.project_id),
    EventKind::SessionUpdated,
    json!({ "profileId": profile.id }),
  )
  .await?;
  Ok(None)
}
