//! Files a project's browser checks start from: a storage state, so a page
//! starts signed in, and HAR archives to answer requests from. Sealed like
//! secrets and write-only: the API shows what a file says about itself
//! (cookies, origins, hosts), never its content, which leaves the server
//! only inside the job of a check that names it.

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::CheckConfig;
pub(crate) use ferricheck_core::browser::valid_file_name;
use ferricheck_core::browser::{BrowserFileKind, BrowserFileSummary, JobFile};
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
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

/// Room for the largest file, escaped into a JSON string.
const BODY_LIMIT: usize = 3 * BrowserFileKind::Har.max_bytes() / 2;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .routes(routes!(list_org))
    .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFile {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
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
  project_slug: String,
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
      project_slug: row.project_slug,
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

/// The project's files, or one of them, each with the checks naming it.
async fn rows(state: &AppState, project: Uuid, id: Option<Uuid>) -> ApiResult<Vec<BrowserFile>> {
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT f.id, f.project_id, p.slug AS project_slug, f.kind, f.name, f.size, f.summary, f.created_at,
              f.updated_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name) ORDER BY c.name)
                        FROM checks c
                        WHERE c.project_id = f.project_id AND c.kind = 'browser'
                          AND c.config #>> (CASE f.kind WHEN 'har' THEN '{context,har,archive}'
                                                        ELSE '{context,storageState}' END)::text[] = f.name),
                       '[]') AS "used_by!"
       FROM browser_files f JOIN projects p ON p.id = f.project_id
       WHERE f.project_id = $1 AND ($2::uuid IS NULL OR f.id = $2)
       ORDER BY f.kind, f.name"#,
    project,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  rows.into_iter().map(BrowserFile::try_from).collect()
}

/// List browser files.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/browser-files", tag = "browser-files",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<BrowserFile>)))]
async fn list(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<BrowserFile>>> {
  rows(&state, access.project_id, None)
    .await
    .map(|files| Json(Page::all(files)))
}

/// List browser files across projects.
///
/// The files of every project the caller reaches, or of those `project`
/// names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/browser-files", tag = "browser-files",
  params(("org" = String, Path), Cursor, ProjectFacet), responses((status = 200, body = Page<BrowserFile>)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<BrowserFile>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    r#"SELECT f.id, f.project_id, p.slug AS project_slug, f.kind, f.name, f.size, f.summary, f.created_at,
              f.updated_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name) ORDER BY c.name)
                        FROM checks c
                        WHERE c.project_id = f.project_id AND c.kind = 'browser'
                          AND c.config #>> (CASE f.kind WHEN 'har' THEN '{context,har,archive}'
                                                        ELSE '{context,storageState}' END)::text[] = f.name),
                       '[]') AS "used_by!"
       FROM browser_files f JOIN projects p ON p.id = f.project_id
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
  let files = rows
    .into_iter()
    .map(BrowserFile::try_from)
    .collect::<ApiResult<Vec<_>>>()?;
  Ok(Json(Page::from_overfetch(files, limit, |file| file.id)))
}

pub(crate) async fn one(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<BrowserFile> {
  rows(state, access.project_id, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("file"))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFileInput {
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

/// Upload a browser file.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/browser-files", tag = "browser-files",
  params(("org" = String, Path), ("project" = String, Path)), request_body = BrowserFileInput, responses((status = 201, body = BrowserFile)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<BrowserFileInput>,
) -> ApiResult<(StatusCode, Json<BrowserFile>)> {
  access.allow(ProjectAction::ValuesEdit)?;
  let name = input.name.trim().to_owned();
  if !valid_file_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name of letters, digits, -, _ and . such as signed-in",
    ));
  }
  let summary = summarize(input.kind, &input.content)?;
  let sealed = state
    .keys
    .seal(
      access.org_id,
      crate::crypto::Purpose::BrowserFile,
      input.content.as_bytes(),
    )
    .await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO browser_files (org_id, project_id, kind, name, ciphertext, size, summary, created_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
     RETURNING id",
    access.org_id,
    access.project_id,
    input.kind.as_str(),
    name,
    sealed,
    i32::try_from(input.content.len()).unwrap_or(i32::MAX),
    serde_json::to_value(&summary).map_err(anyhow::Error::from)?,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "browser_file.created",
    &name,
    json!({ "projectId": access.project_id, "kind": input.kind.as_str() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(one(&state, &access, id).await?)))
}

/// A storage state read out of a session's browser, to keep as one of its
/// project's files.
pub(crate) struct StorageState<'a> {
  pub org: Uuid,
  pub project: Uuid,
  pub name: &'a str,
  pub content: &'a serde_json::Value,
  /// Whoever asked for it.
  pub by: Option<Uuid>,
  /// Over the project's state of that name; otherwise a name taken is
  /// refused.
  pub replace: bool,
}

/// Keeps a session's storage state as a browser file, sealed like any
/// other, in the caller's transaction, and answers its id. The caller
/// audits it.
pub(crate) async fn save_storage_state(
  state: &AppState,
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  file: StorageState<'_>,
) -> ApiResult<Uuid> {
  let content = serde_json::to_string(file.content).map_err(anyhow::Error::from)?;
  let summary = summarize(BrowserFileKind::StorageState, &content)?;
  let sealed = state
    .keys
    .seal(file.org, crate::crypto::Purpose::BrowserFile, content.as_bytes())
    .await?;
  let id = if file.replace {
    sqlx::query_scalar!(
      "INSERT INTO browser_files (org_id, project_id, kind, name, ciphertext, size, summary, created_by)
       VALUES ($1, $2, 'storage_state', $3, $4, $5, $6, $7)
       ON CONFLICT (project_id, kind, name) DO UPDATE
         SET ciphertext = EXCLUDED.ciphertext, size = EXCLUDED.size, summary = EXCLUDED.summary, updated_at = now()
       RETURNING id",
      file.org,
      file.project,
      file.name,
      sealed,
      i32::try_from(content.len()).unwrap_or(i32::MAX),
      serde_json::to_value(&summary).map_err(anyhow::Error::from)?,
      file.by,
    )
    .fetch_one(&mut **tx)
    .await?
  } else {
    sqlx::query_scalar!(
      "INSERT INTO browser_files (org_id, project_id, kind, name, ciphertext, size, summary, created_by)
       VALUES ($1, $2, 'storage_state', $3, $4, $5, $6, $7)
       RETURNING id",
      file.org,
      file.project,
      file.name,
      sealed,
      i32::try_from(content.len()).unwrap_or(i32::MAX),
      serde_json::to_value(&summary).map_err(anyhow::Error::from)?,
      file.by,
    )
    .fetch_one(&mut **tx)
    .await?
  };
  publish(
    &mut **tx,
    file.org,
    Some(file.project),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  Ok(id)
}

/// The project, kind and name of one of the project's files, once the
/// caller may manage it.
async fn owned(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<(Uuid, BrowserFileKind, String)> {
  access.allow(ProjectAction::ValuesEdit)?;
  let row = sqlx::query!(
    "SELECT kind, name FROM browser_files WHERE id = $1 AND project_id = $2",
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("file"))?;
  Ok((access.project_id, row.kind.parse()?, row.name))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BrowserFileContent {
  pub content: String,
}

/// Replace a browser file.
///
/// Replaces a file's content: a storage state signed in again, an archive
/// recorded afresh. Checks naming it read the new one from their next run.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", tag = "browser-files",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = BrowserFileContent,
  responses((status = 200, body = BrowserFile)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<BrowserFileContent>,
) -> ApiResult<Json<BrowserFile>> {
  let (_, _, id) = path;
  let (project, kind, name) = owned(&state, &access, id).await?;
  let summary = summarize(kind, &input.content)?;
  let sealed = state
    .keys
    .seal(
      access.org_id,
      crate::crypto::Purpose::BrowserFile,
      input.content.as_bytes(),
    )
    .await?;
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
    Some(project),
    EventKind::ConfigUpdated,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(one(&state, &access, id).await?))
}

/// Delete a browser file.
///
/// Refused while a check names the file, as an environment a check targets
/// is: the check's next run would otherwise start without it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", tag = "browser-files",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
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
    Some(project),
    EventKind::ConfigUpdated,
    json!({}),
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
        format!("the project has no {what} named {name}; add it under Variables, Files"),
      ));
    }
  }
  Ok(())
}

/// The files a job's check names, opened for it.
pub(crate) async fn for_job(
  state: &AppState,
  org: Uuid,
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
    .ok_or_else(|| anyhow::anyhow!("the {} {name} it names was deleted", kind.as_str()))?;
    files.push(JobFile {
      kind,
      name,
      content: String::from_utf8(
        state
          .keys
          .open(org, crate::crypto::Purpose::BrowserFile, &sealed)
          .await?,
      )?,
    });
  }
  Ok(files)
}
