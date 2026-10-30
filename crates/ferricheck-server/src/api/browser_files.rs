//! Files a project's browser checks start from: a storage state, so a page
//! starts signed in, and HAR archives to answer requests from. Sealed like
//! secrets and write-only: the API shows what a file says about itself
//! (cookies, origins, hosts), never its content, which leaves the server
//! only inside the job of a check that names it.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::CheckConfig;
use ferricheck_core::browser::{BrowserFileKind, BrowserFileSummary, JobFile, valid_file_name};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

/// Room for the largest file, escaped into a JSON string.
const BODY_LIMIT: usize = 3 * BrowserFileKind::Har.max_bytes() / 2;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFile {
  pub id: Uuid,
  pub project_id: Uuid,
  pub kind: BrowserFileKind,
  /// What a check's `storageState` or `har.archive` names it by.
  pub name: String,
  /// Bytes.
  pub size: i32,
  pub summary: BrowserFileSummary,
  /// The checks that name it; it cannot be deleted while any does.
  pub used_by: Vec<FileUser>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileUser {
  pub id: Uuid,
  pub name: String,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  kind: String,
  name: String,
  size: i32,
  summary: serde_json::Value,
  used_by: serde_json::Value,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
}

impl TryFrom<Row> for BrowserFile {
  type Error = ApiError;

  fn try_from(row: Row) -> Result<Self, Self::Error> {
    Ok(Self {
      id: row.id,
      project_id: row.project_id,
      kind: row.kind.parse()?,
      name: row.name,
      size: row.size,
      summary: serde_json::from_value(row.summary).unwrap_or_default(),
      used_by: serde_json::from_value(row.used_by).unwrap_or_default(),
      created_at: row.created_at,
      updated_at: row.updated_at,
    })
  }
}

/// The JSON path a check names a file of `kind` at.
const fn reference_path(kind: BrowserFileKind) -> &'static str {
  match kind {
    BrowserFileKind::StorageState => "{context,storageState}",
    BrowserFileKind::Har => "{context,har,archive}",
  }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
  /// Only this project's files.
  pub project_id: Option<Uuid>,
}

/// The organization's files the caller sees, of one project or one file
/// when asked, each with the checks naming it.
async fn rows(
  state: &AppState,
  access: &OrgAccess,
  project: Option<Uuid>,
  id: Option<Uuid>,
) -> ApiResult<Vec<BrowserFile>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT f.id, f.project_id, f.kind, f.name, f.size, f.summary, f.created_at, f.updated_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name) ORDER BY c.name)
                        FROM checks c
                        WHERE c.project_id = f.project_id AND c.kind = 'browser'
                          AND c.config #>> (CASE f.kind WHEN 'har' THEN '{context,har,archive}'
                                                        ELSE '{context,storageState}' END)::text[] = f.name),
                       '[]') AS "used_by!"
       FROM browser_files f
       WHERE f.org_id = $1 AND ($2::uuid[] IS NULL OR f.project_id = ANY($2))
         AND ($3::uuid IS NULL OR f.project_id = $3) AND ($4::uuid IS NULL OR f.id = $4)
       ORDER BY f.kind, f.name"#,
    access.org_id,
    access.visible(),
    project,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  rows.into_iter().map(BrowserFile::try_from).collect()
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/browser-files", tag = "browser-files",
  params(("org" = String, Path), ListQuery), responses((status = 200, body = Vec<BrowserFile>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<BrowserFile>>> {
  rows(&state, &access, query.project_id, None).await.map(Json)
}

async fn one(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<BrowserFile> {
  rows(state, access, None, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("file"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFileInput {
  pub project_id: Uuid,
  pub kind: BrowserFileKind,
  /// Letters, digits, `-`, `_` and `.`.
  pub name: String,
  /// The file itself: a storage state as `context.storageState()` writes
  /// it, or a HAR 1.2 archive.
  pub content: String,
}

/// The content's summary, or a field error saying why it is not a file of
/// `kind`.
fn summarize(kind: BrowserFileKind, content: &str) -> ApiResult<BrowserFileSummary> {
  kind
    .summarize(content)
    .map_err(|message| ApiError::invalid("content", message))
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/browser-files", tag = "browser-files",
  params(("org" = String, Path)), request_body = BrowserFileInput, responses((status = 201, body = BrowserFile)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<BrowserFileInput>,
) -> ApiResult<(StatusCode, Json<BrowserFile>)> {
  access.allow(input.project_id, ProjectAction::ValuesEdit, "project")?;
  let name = input.name.trim().to_owned();
  if !valid_file_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name of letters, digits, -, _ and . such as signed-in",
    ));
  }
  let summary = summarize(input.kind, &input.content)?;
  let sealed = state.crypto.seal(input.content.as_bytes())?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO browser_files (org_id, project_id, kind, name, ciphertext, size, summary, created_by)
     SELECT $1, p.id, $3, $4, $5, $6, $7, $8 FROM projects p WHERE p.id = $2 AND p.org_id = $1
     RETURNING id",
    access.org_id,
    input.project_id,
    input.kind.as_str(),
    name,
    sealed,
    i32::try_from(input.content.len()).unwrap_or(i32::MAX),
    serde_json::to_value(&summary).map_err(anyhow::Error::from)?,
    access.actor.user_id(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  audit::record(
    &mut *tx,
    &access,
    "browser_file.created",
    &name,
    json!({ "projectId": input.project_id, "kind": input.kind.as_str() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "config.updated",
    json!({ "projectId": input.project_id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

/// The project and kind of one of the organization's files, once the
/// caller may manage it.
async fn owned(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<(Uuid, BrowserFileKind, String)> {
  let row = sqlx::query!(
    "SELECT project_id, kind, name FROM browser_files WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("file"))?;
  access.allow(row.project_id, ProjectAction::ValuesEdit, "file")?;
  Ok((row.project_id, row.kind.parse()?, row.name))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BrowserFileContent {
  pub content: String,
}

/// Replaces a file's content: a storage state signed in again, an archive
/// recorded afresh. Checks naming it read the new one from their next run.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/browser-files/{id}", tag = "browser-files",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = BrowserFileContent,
  responses((status = 200, body = BrowserFile)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<BrowserFileContent>,
) -> ApiResult<Json<BrowserFile>> {
  let (_, id) = path;
  let (project, kind, name) = owned(&state, &access, id).await?;
  let summary = summarize(kind, &input.content)?;
  let sealed = state.crypto.seal(input.content.as_bytes())?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE browser_files SET ciphertext = $3, size = $4, summary = $5, updated_at = now()
     WHERE id = $1 AND org_id = $2",
    id,
    access.org_id,
    sealed,
    i32::try_from(input.content.len()).unwrap_or(i32::MAX),
    serde_json::to_value(&summary).map_err(anyhow::Error::from)?,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "browser_file.updated",
    &name,
    json!({ "projectId": project, "kind": kind.as_str() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "config.updated",
    json!({ "projectId": project }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// Refused while a check names the file, as an environment a check targets
/// is: the check's next run would otherwise start without it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/browser-files/{id}", tag = "browser-files",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let (project, kind, name) = owned(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  // The project's row lock orders this against a check saved naming it.
  sqlx::query!("SELECT id FROM projects WHERE id = $1 FOR UPDATE", project)
    .fetch_one(&mut *tx)
    .await?;
  let users: Vec<String> = sqlx::query_scalar!(
    "SELECT name FROM checks WHERE project_id = $1 AND kind = 'browser' AND config #>> $2::text[] = $3 ORDER BY name",
    project,
    reference_path(kind) as &str,
    name,
  )
  .fetch_all(&mut *tx)
  .await?;
  if !users.is_empty() {
    return Err(ApiError::Conflict(format!(
      "{} still {} it; point {} elsewhere first",
      users.join(", "),
      if users.len() == 1 { "uses" } else { "use" },
      if users.len() == 1 { "it" } else { "them" },
    )));
  }
  sqlx::query!(
    "DELETE FROM browser_files WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "browser_file.deleted",
    &name,
    json!({ "projectId": project, "kind": kind.as_str() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "config.updated",
    json!({ "projectId": project }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The files a browser check names, each `(kind, name)`.
#[must_use]
pub fn named(config: &CheckConfig) -> Vec<(BrowserFileKind, String)> {
  let CheckConfig::Browser(browser) = config else {
    return Vec::new();
  };
  let mut named = Vec::new();
  if let Some(state) = &browser.context.storage_state {
    named.push((BrowserFileKind::StorageState, state.clone()));
  }
  if let Some(har) = &browser.context.har {
    named.push((BrowserFileKind::Har, har.archive.clone()));
  }
  named
}

/// Refuses a definition naming a file its project does not hold, with a
/// field error on the reference.
pub(crate) async fn check_named(state: &AppState, project: Option<Uuid>, config: &CheckConfig) -> ApiResult<()> {
  for (kind, name) in named(config) {
    let field = match kind {
      BrowserFileKind::StorageState => "config.context.storageState",
      BrowserFileKind::Har => "config.context.har.archive",
    };
    let Some(project) = project else {
      return Err(ApiError::invalid(field, "a project's files need the project; pick one"));
    };
    let found = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM browser_files WHERE project_id = $1 AND kind = $2 AND name = $3) AS "e!""#,
      project,
      kind.as_str(),
      name,
    )
    .fetch_one(&state.db)
    .await?;
    if !found {
      let what = match kind {
        BrowserFileKind::StorageState => "storage state",
        BrowserFileKind::Har => "HAR archive",
      };
      return Err(ApiError::invalid(
        field,
        format!("the project has no {what} named `{name}`; add it under Settings, Browser files"),
      ));
    }
  }
  Ok(())
}

/// The files a job's check names, opened for it.
pub(crate) async fn for_job(
  state: &AppState,
  project: Option<Uuid>,
  config: &CheckConfig,
) -> anyhow::Result<Vec<JobFile>> {
  let named = named(config);
  if named.is_empty() {
    return Ok(Vec::new());
  }
  let project = project.ok_or_else(|| anyhow::anyhow!("it names project files but no project"))?;
  let mut files = Vec::with_capacity(named.len());
  for (kind, name) in named {
    let sealed = sqlx::query_scalar!(
      "SELECT ciphertext FROM browser_files WHERE project_id = $1 AND kind = $2 AND name = $3",
      project,
      kind.as_str(),
      name,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| anyhow::anyhow!("the {} `{name}` it names was deleted", kind.as_str()))?;
    files.push(JobFile {
      kind,
      name,
      content: String::from_utf8(state.crypto.open(&sealed)?)?,
    });
  }
  Ok(files)
}
