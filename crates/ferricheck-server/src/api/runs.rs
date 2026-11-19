use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use ferricheck_core::compare::RunDiff;
use ferricheck_core::detail::{NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{Artifact, ArtifactKind, RunDetail};

use crate::access::ProjectAction;
use crate::ai::{Caller, Diagnosis, DiagnosisInput, Feature};
use crate::api::audit;
use crate::api::suites::{SuiteTest, chain_tests};
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org_runs))
    .routes(routes!(list_runs))
    .routes(routes!(check_runs))
    .routes(routes!(get_run))
    .routes(routes!(run_context))
    .routes(routes!(run_tests))
    .routes(routes!(run_traffic))
    .routes(routes!(network))
    .routes(routes!(artifact))
    .routes(routes!(artifact_entry))
    .routes(routes!(diagnose))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
  pub id: Uuid,
  pub check_id: Uuid,
  pub check_name: String,
  pub project_id: Uuid,
  pub project_slug: String,
  pub location_id: Option<Uuid>,
  pub trigger: String,
  pub status: String,
  pub attempt: i16,
  pub started_at: DateTime<Utc>,
  pub duration_ms: i32,
  pub error: Option<String>,
  /// On an `error` run: `platform` when ferricheck itself could not run the
  /// check (a runner lost, a job it could not prepare), which never counts
  /// against the check; `check` or absent when the definition is at fault.
  pub error_cause: Option<String>,
  pub in_maintenance: bool,
  /// Passed only on a retry after a failed attempt.
  pub flaky: bool,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RunFilter {
  /// `passed`, `degraded`, `failed`, `error`, or `failures` for the last two.
  pub status: Option<String>,
  pub location: Option<Uuid>,
  /// Only runs this runner ran.
  pub runner: Option<Uuid>,
  /// Only runs that passed on a retry after a failed attempt.
  pub flaky: Option<bool>,
}

fn statuses(filter: &RunFilter) -> Option<Vec<String>> {
  filter.status.as_deref().map(|status| match status {
    "failures" => vec!["failed".to_owned(), "error".to_owned()],
    other => vec![other.to_owned()],
  })
}

/// List runs.
///
/// The project's runs, newest first: every run for the detail term, and
/// before it each check's failures, flaky passes and the runs either side
/// of each change of status.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs", tag = "runs", params(("org" = String, Path), ("project" = String, Path), Cursor, RunFilter),
  responses((status = 200, body = Page<RunSummary>)))]
async fn list_runs(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<RunFilter>,
) -> ApiResult<Json<Page<RunSummary>>> {
  Ok(Json(runs(&state, &Within::project(&access), &cursor, &filter).await?))
}

/// List runs across projects.
///
/// The runs of every project the caller reaches, or of those `project`
/// names, newest first, as the project's list holds them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/runs", tag = "runs", params(("org" = String, Path), Cursor, RunFilter, ProjectFacet),
  responses((status = 200, body = Page<RunSummary>)))]
async fn list_org_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<RunFilter>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<RunSummary>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(runs(&state, &within, &cursor, &filter).await?))
}

async fn runs(state: &AppState, within: &Within, cursor: &Cursor, filter: &RunFilter) -> ApiResult<Page<RunSummary>> {
  let limit = cursor.limit();
  let wanted = statuses(filter);
  let rows = sqlx::query_as!(
    RunSummary,
    r#"SELECT r.id, r.check_id, c.name AS check_name, c.project_id, p.slug AS project_slug, r.location_id, r.trigger,
              r.status, r.attempt, r.started_at, r.duration_ms, r.error, r.error_cause, r.in_maintenance, r.flaky
       FROM runs r JOIN checks c ON c.id = r.check_id JOIN projects p ON p.id = c.project_id
       WHERE ($1::uuid IS NULL OR r.org_id = $1) AND p.deleted_at IS NULL
         AND ($7::uuid[] IS NULL OR c.project_id = ANY($7)) AND r.id < $2
         AND ($3::text[] IS NULL OR r.status = ANY($3))
         AND ($4::uuid IS NULL OR r.location_id = $4)
         AND ($6::bool IS NULL OR r.flaky = $6)
         AND ($8::uuid IS NULL OR r.runner_id = $8)
       ORDER BY r.id DESC LIMIT $5"#,
    within.org(),
    cursor.before(),
    wanted.as_deref(),
    filter.location,
    limit + 1,
    filter.flaky,
    within.projects(),
    filter.runner,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Page::from_overfetch(rows, limit, |row| row.id))
}

/// List a check's runs.
///
/// Newest first: every run for the detail term, and before it the check's
/// failures, flaky passes and the runs either side of each change of
/// status. Its history continues hour by hour at `.../history`.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/runs", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Cursor, RunFilter), responses((status = 200, body = Page<RunSummary>)))]
async fn check_runs(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<RunFilter>,
) -> ApiResult<Json<Page<RunSummary>>> {
  let (_, _, check) = path;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    check,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  let limit = cursor.limit();
  let wanted = statuses(&filter);
  let rows = sqlx::query_as!(
    RunSummary,
    r#"SELECT r.id, r.check_id, c.name AS check_name, c.project_id, p.slug AS project_slug, r.location_id, r.trigger,
              r.status, r.attempt, r.started_at, r.duration_ms, r.error, r.error_cause, r.in_maintenance, r.flaky
       FROM runs r JOIN checks c ON c.id = r.check_id JOIN projects p ON p.id = c.project_id
       WHERE r.check_id = $1 AND c.project_id = $2 AND r.id < $3
         AND ($4::text[] IS NULL OR r.status = ANY($4))
         AND ($5::uuid IS NULL OR r.location_id = $5)
         AND ($7::bool IS NULL OR r.flaky = $7)
         AND ($8::uuid IS NULL OR r.runner_id = $8)
       ORDER BY r.id DESC LIMIT $6"#,
    check,
    access.project_id,
    cursor.before(),
    wanted.as_deref(),
    filter.location,
    limit + 1,
    filter.flaky,
    filter.runner,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Run {
  #[serde(flatten)]
  pub summary: RunSummary,
  pub check_kind: String,
  /// The check's version when this run happened; absent on older runs.
  pub check_version: Option<i32>,
  pub retry_of: Option<Uuid>,
  pub detail: RunDetail,
  pub artifacts: Vec<Artifact>,
  pub diagnosis: Option<Diagnosis>,
  /// What ran it. Absent parts were not known: runs from before this was
  /// recorded, and runs no runner took part in.
  pub provenance: RunProvenance,
  /// The trace the run's requests carried.
  pub trace: Option<RunTrace>,
  /// The tunnel its connections went through, by the name it had then.
  pub tunnel: Option<RunTunnel>,
  /// The environment and the values it read, each with where it came from
  /// and which version; never a secret's value. Absent on runs from before
  /// this was recorded.
  pub values: Option<crate::api::variables::RunValues>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunTunnel {
  /// Absent once the tunnel was deleted.
  pub id: Option<Uuid>,
  pub name: String,
  pub ephemeral: bool,
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunProvenance {
  pub runner_id: Option<Uuid>,
  pub runner_name: Option<String>,
  pub runner_version: Option<String>,
  pub ferridriver_version: Option<String>,
  pub browser_name: Option<String>,
  pub browser_version: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunTrace {
  pub trace_id: String,
  pub span_id: String,
  /// The organization's tracing backend, when it set a link template.
  pub url: Option<String>,
}

/// Get a run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Run)))]
async fn get_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Run>> {
  let (_, _, id) = path;
  Ok(Json(load_run(&state, &access, id).await?))
}

async fn load_run(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Run> {
  fetch_run(state, access.org_id, Some(access.project_id), id).await
}

/// A run in `org`, in `project` when given.
async fn fetch_run(state: &AppState, org: Uuid, project: Option<Uuid>, id: Uuid) -> ApiResult<Run> {
  let row = sqlx::query!(
    r#"SELECT r.id, r.check_id, c.name AS check_name, c.project_id, p.slug AS project_slug, c.kind AS check_kind,
              r.location_id, r.trigger, r.status,
              r.attempt, r.started_at, r.duration_ms, r.error, r.error_cause, r.in_maintenance, r.detail, r.artifacts, r.diagnosis,
              r.check_version, r.retry_of, r.flaky, r.runner_id, r.runner_name, r.runner_version,
              r.ferridriver_version, r.browser_name, r.browser_version, r.trace_id, r.span_id,
              (SELECT trace_url_template FROM org_observability WHERE org_id = r.org_id) AS trace_url_template,
              r.tunnel_name, t.id AS "tunnel_id?", coalesce(t.ephemeral, false) AS "tunnel_ephemeral!", r.readings
       FROM runs r JOIN checks c ON c.id = r.check_id JOIN projects p ON p.id = c.project_id
       LEFT JOIN tunnels t ON t.id = r.tunnel_id
       WHERE r.id = $1 AND r.org_id = $2 AND ($3::uuid IS NULL OR c.project_id = $3)"#,
    id,
    org,
    project,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("run"))?;
  Ok(Run {
    summary: RunSummary {
      id: row.id,
      check_id: row.check_id,
      check_name: row.check_name,
      project_id: row.project_id,
      project_slug: row.project_slug,
      location_id: row.location_id,
      trigger: row.trigger,
      status: row.status,
      attempt: row.attempt,
      started_at: row.started_at,
      duration_ms: row.duration_ms,
      error: row.error,
      error_cause: row.error_cause,
      in_maintenance: row.in_maintenance,
      flaky: row.flaky,
    },
    check_kind: row.check_kind,
    check_version: row.check_version,
    retry_of: row.retry_of,
    detail: serde_json::from_value(row.detail).map_err(anyhow::Error::from)?,
    artifacts: serde_json::from_value(row.artifacts).map_err(anyhow::Error::from)?,
    // A diagnosis written by an older shape is dropped rather than failing the run.
    diagnosis: row.diagnosis.and_then(|value| serde_json::from_value(value).ok()),
    provenance: RunProvenance {
      runner_id: row.runner_id,
      runner_name: row.runner_name,
      runner_version: row.runner_version,
      ferridriver_version: row.ferridriver_version,
      browser_name: row.browser_name,
      browser_version: row.browser_version,
    },
    tunnel: row.tunnel_name.map(|name| RunTunnel {
      id: row.tunnel_id,
      name,
      ephemeral: row.tunnel_ephemeral,
    }),
    values: row.readings.and_then(|readings| serde_json::from_value(readings).ok()),
    trace: row.trace_id.zip(row.span_id).map(|(trace_id, span_id)| RunTrace {
      url: row
        .trace_url_template
        .as_deref()
        .map(|template| ferricheck_core::trace::trace_url(template, &trace_id)),
      trace_id,
      span_id,
    }),
  })
}

/// Get a run's tunnel traffic.
///
/// What the run sent through its tunnel, per target and outcome.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/traffic", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = crate::api::tunnels::TunnelTraffic)))]
async fn run_traffic(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<crate::api::tunnels::TunnelTraffic>> {
  let (_, _, id) = path;
  let job = sqlx::query_scalar!(
    "SELECT r.job_id FROM runs r JOIN checks c ON c.id = r.check_id
     WHERE r.id = $1 AND r.org_id = $2 AND c.project_id = $3",
    id,
    access.org_id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("run"))?;
  let Some(job) = job else {
    return Ok(Json(crate::api::tunnels::TunnelTraffic::default()));
  };
  let query = crate::api::tunnels::TrafficQuery {
    job: Some(job),
    limit: Some(crate::api::types::MAX_LIMIT),
    ..crate::api::tunnels::TrafficQuery::default()
  };
  Ok(Json(crate::api::tunnels::traffic(&state, None, &query).await?))
}

/// List a run's tests.
///
/// A browser check run's tests, each with its attempts across the run's
/// retry chain and the files kept for each. Empty for other kinds and for
/// runs recorded before tests were.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/tests", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<SuiteTest>)))]
async fn run_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Page<SuiteTest>>> {
  let (_, _, id) = path;
  let visible = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM runs r JOIN checks c ON c.id = r.check_id
                      WHERE r.id = $1 AND r.org_id = $2 AND c.project_id = $3) AS "e!""#,
    id,
    access.org_id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !visible {
    return Err(ApiError::NotFound("run"));
  }
  Ok(Json(Page::all(chain_tests(&state, id).await?)))
}

async fn artifact_row(state: &AppState, access: &ProjectAccess, run: Uuid, name: &str) -> ApiResult<Artifact> {
  let value = sqlx::query_scalar!(
    r#"SELECT a AS "a!" FROM runs r JOIN checks c ON c.id = r.check_id, jsonb_array_elements(r.artifacts) AS a
       WHERE r.id = $1 AND r.org_id = $2 AND a->>'name' = $3 AND c.project_id = $4"#,
    run,
    access.org_id,
    name,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("artifact"))?;
  live(serde_json::from_value(value).map_err(anyhow::Error::from)?)
}

pub(crate) fn live(artifact: Artifact) -> ApiResult<Artifact> {
  if artifact.expires_at.is_some_and(|at| at <= chrono::Utc::now()) {
    return Err(ApiError::Gone("this artifact has expired".to_owned()));
  }
  Ok(artifact)
}

/// `bytes=start-end` or `bytes=start-` against an object of `size` bytes.
fn byte_range(headers: &HeaderMap, size: u64) -> Option<std::ops::Range<u64>> {
  let spec = headers.get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?;
  if spec.contains(',') {
    return None;
  }
  let (start, end) = spec.split_once('-')?;
  let range = match (start.trim(), end.trim()) {
    ("", suffix) => size.saturating_sub(suffix.parse().ok()?)..size,
    (start, "") => start.parse().ok()?..size,
    (start, end) => start.parse().ok()?..end.parse::<u64>().ok()?.saturating_add(1).min(size),
  };
  (range.start < range.end).then_some(range)
}

/// Get a run's artifact.
///
/// Streams an artifact (trace, video, screenshot, network log) recorded with
/// a run. Answers byte ranges, so a video seeks.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/artifacts/{name}", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream"), (status = 206, content_type = "application/octet-stream")))]
async fn artifact(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, _, id, name) = path;
  let artifact = artifact_row(&state, &access, id, &name).await?;
  serve_artifact(&state, artifact, &headers).await
}

/// The artifact's bytes, or the byte range the request asks for.
pub(crate) async fn serve_artifact(state: &AppState, artifact: Artifact, headers: &HeaderMap) -> ApiResult<Response> {
  let name = artifact.name.clone();
  let size = state
    .storage
    .size(&artifact.key)
    .await
    .map_err(|_| ApiError::NotFound("artifact"))?;
  let range = byte_range(headers, size);
  let object = state
    .storage
    .get_opts(&artifact.key, range.clone())
    .await
    .map_err(|_| ApiError::NotFound("artifact"))?;
  let served = object.range.clone();
  let mut response = Response::builder()
    .header(header::CONTENT_TYPE, artifact.content_type)
    .header(header::CONTENT_LENGTH, served.end - served.start)
    .header(header::ACCEPT_RANGES, "bytes")
    .header(header::CACHE_CONTROL, "private, max-age=86400, immutable")
    .header(header::CONTENT_DISPOSITION, format!("inline; filename=\"{name}\""))
    .header("x-content-type-options", "nosniff")
    .header(header::CONTENT_SECURITY_POLICY, crate::api::UNTRUSTED_CONTENT);
  response = if range.is_some() {
    response.status(StatusCode::PARTIAL_CONTENT).header(
      header::CONTENT_RANGE,
      format!("bytes {}-{}/{size}", served.start, served.end.saturating_sub(1)),
    )
  } else {
    response.status(StatusCode::OK)
  };
  response
    .body(Body::from_stream(object.into_stream()))
    .map_err(|e| ApiError::Internal(e.into()))
}

/// Get a file in a run's trace.
///
/// One file inside a run's trace: a film-strip frame or a response body.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/artifacts/{name}/entries/{entry}", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("name" = String, Path), ("entry" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream")))]
async fn artifact_entry(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String, String)>,
) -> ApiResult<Response> {
  let (_, _, id, name, entry) = path;
  let artifact = artifact_row(&state, &access, id, &name).await?;
  serve_entry(&state, &artifact, &entry).await
}

/// One file inside a trace artifact.
pub(crate) async fn serve_entry(state: &AppState, artifact: &Artifact, entry: &str) -> ApiResult<Response> {
  if artifact.kind() != ArtifactKind::Trace {
    return Err(ApiError::NotFound("entry"));
  }
  let bytes = state
    .storage
    .zip_entry(&artifact.key, entry)
    .await?
    .ok_or(ApiError::NotFound("entry"))?;
  let content_type = match std::path::Path::new(entry).extension().and_then(|e| e.to_str()) {
    Some("jpeg" | "jpg") => "image/jpeg",
    Some("png") => "image/png",
    _ => "application/octet-stream",
  };
  Response::builder()
    .status(StatusCode::OK)
    .header(header::CONTENT_TYPE, content_type)
    .header(header::CACHE_CONTROL, "private, max-age=86400, immutable")
    .header("x-content-type-options", "nosniff")
    .header(header::CONTENT_SECURITY_POLICY, crate::api::UNTRUSTED_CONTENT)
    .body(Body::from(bytes))
    .map_err(|e| ApiError::Internal(e.into()))
}

/// Get a run's network log.
///
/// The run's requests, console and film strip, kept beside the run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/network", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = NetworkLog)))]
async fn network(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<NetworkLog>> {
  let (_, _, id) = path;
  Ok(Json(read_network(&state, &access, id).await?))
}

async fn read_network(state: &AppState, access: &ProjectAccess, run: Uuid) -> ApiResult<NetworkLog> {
  read_network_log(state, &artifact_row(state, access, run, NETWORK_LOG).await?).await
}

/// A gzipped network log artifact, parsed.
pub(crate) async fn read_network_log(state: &AppState, artifact: &Artifact) -> ApiResult<NetworkLog> {
  let bytes = state
    .storage
    .get(&artifact.key)
    .await
    .map_err(|_| ApiError::NotFound("network log"))?
    .bytes()
    .await
    .map_err(anyhow::Error::from)?;
  let log = tokio::task::spawn_blocking(move || -> anyhow::Result<NetworkLog> {
    Ok(serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[..]))?)
  })
  .await
  .map_err(anyhow::Error::from)??;
  Ok(log)
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunRef {
  pub id: Uuid,
  pub location_id: Option<Uuid>,
  pub status: String,
  pub attempt: i16,
  pub started_at: DateTime<Utc>,
  pub duration_ms: i32,
  pub error: Option<String>,
  /// As on a run: `platform` for an error ferricheck itself caused.
  pub error_cause: Option<String>,
}

/// Where this run sits: what came before it at its location, what else ran
/// at the same time, and what changed since the last pass.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunContext {
  /// Failures in a row at this location, ending with this run.
  pub consecutive_failures: u32,
  /// When the current run of failures began.
  pub failing_since: Option<DateTime<Utc>>,
  pub incident_id: Option<Uuid>,
  pub last_pass: Option<RunRef>,
  pub last_pass_version: Option<i32>,
  /// The check's version now, to say whether it was edited since.
  pub check_version: i32,
  pub diff: Option<RunDiff>,
  /// The names whose value this run read differently from the last pass.
  pub value_changes: Vec<ValueChange>,
  /// The same check at other locations around the same time.
  pub siblings: Vec<RunRef>,
  /// The retry chain this run belongs to, first attempt first.
  pub attempts: Vec<RunRef>,
  pub previous: Option<Uuid>,
  pub next: Option<Uuid>,
  /// The last runs at this location, oldest first, ending with this one.
  pub recent: Vec<RunRef>,
}

/// A name a run read differently from the last pass: a rotated secret, a
/// value an environment now overrides, one that went missing.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValueChange {
  pub name: String,
  /// What the last pass read; absent when it did not read the name.
  pub before: Option<crate::api::variables::RunValue>,
  /// What this run read; absent when it no longer reads the name.
  pub after: Option<crate::api::variables::RunValue>,
}

fn value_changes(
  now: Option<&crate::api::variables::RunValues>,
  then: Option<&crate::api::variables::RunValues>,
) -> Vec<ValueChange> {
  let (Some(now), Some(then)) = (now, then) else {
    return Vec::new();
  };
  let names: std::collections::BTreeSet<&str> = now
    .values
    .iter()
    .chain(&then.values)
    .map(|value| value.name.as_str())
    .collect();
  names
    .into_iter()
    .filter_map(|name| {
      let (after, before) = (now.get(name), then.get(name));
      let same = match (after, before) {
        (Some(after), Some(before)) => after.same_as(before),
        (None, None) => true,
        _ => false,
      };
      (!same).then(|| ValueChange {
        name: name.to_owned(),
        before: before.cloned(),
        after: after.cloned(),
      })
    })
    .collect()
}

/// Get a run's context.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/context", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = RunContext)))]
async fn run_context(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<RunContext>> {
  let (_, _, id) = path;
  let run = load_run(&state, &access, id).await?;
  let check = sqlx::query!(
    "SELECT version, interval_seconds FROM checks WHERE id = $1",
    run.summary.check_id
  )
  .fetch_one(&state.db)
  .await?;
  let place = Place {
    check: run.summary.check_id,
    location: run.summary.location_id,
    run: id,
  };
  let history = history(&state, place).await?;
  let (last_pass_version, diff, value_changes) = match &history.last_pass {
    Some(pass) => {
      let before = load_run(&state, &access, pass.id).await?;
      let value_changes = value_changes(run.values.as_ref(), before.values.as_ref());
      let network_now = read_network(&state, &access, id).await.ok();
      let network_before = read_network(&state, &access, pass.id).await.ok();
      let network = network_now
        .as_ref()
        .zip(network_before.as_ref())
        .map(|(now, before)| (now.entries.as_slice(), before.entries.as_slice()));
      (
        before.check_version,
        Some(ferricheck_core::compare::diff(&run.detail, &before.detail, network)),
        value_changes,
      )
    },
    None => (None, None, Vec::new()),
  };
  let half = f64::from(check.interval_seconds.max(60)) / 2.0;
  let siblings = sqlx::query_as!(
    RunRef,
    r#"SELECT DISTINCT ON (location_id) id, location_id, status, attempt, started_at, duration_ms, error, error_cause FROM runs
       WHERE check_id = $1 AND location_id IS DISTINCT FROM $2
         AND id >= uuid_floor($3::timestamptz - make_interval(secs => $4))
         AND id < uuid_floor($3::timestamptz + make_interval(secs => $4))
       ORDER BY location_id, abs(extract(epoch FROM started_at - $3::timestamptz))"#,
    place.check,
    place.location,
    run.summary.started_at,
    half,
  )
  .fetch_all(&state.db)
  .await?;
  let incident_id = sqlx::query_scalar!(
    r#"SELECT id FROM incidents WHERE check_id = $1 AND first_run_id <= $2
         AND (status <> 'resolved' OR last_run_id >= $2)
       ORDER BY id DESC LIMIT 1"#,
    place.check,
    id,
  )
  .fetch_optional(&state.db)
  .await?;

  Ok(Json(RunContext {
    consecutive_failures: history.consecutive_failures,
    failing_since: history.failing_since,
    incident_id,
    last_pass: history.last_pass,
    last_pass_version,
    check_version: check.version,
    diff,
    value_changes,
    siblings,
    attempts: attempts(&state, place, run.retry_of).await?,
    previous: history.recent.iter().rev().nth(1).map(|r| r.id),
    next: history.next,
    recent: history.recent,
  }))
}

/// A run's check and location: the line of runs it belongs to.
#[derive(Clone, Copy)]
struct Place {
  check: Uuid,
  location: Option<Uuid>,
  run: Uuid,
}

struct History {
  consecutive_failures: u32,
  failing_since: Option<DateTime<Utc>>,
  last_pass: Option<RunRef>,
  recent: Vec<RunRef>,
  next: Option<Uuid>,
}

/// The runs before this one at its location: the failures in a row that end
/// with it, the last pass, the last 30, and the run after it.
async fn history(state: &AppState, place: Place) -> ApiResult<History> {
  let earlier = sqlx::query_as!(
    RunRef,
    r#"SELECT id, location_id, status, attempt, started_at, duration_ms, error, error_cause FROM runs
       WHERE check_id = $1 AND location_id IS NOT DISTINCT FROM $2 AND id <= $3
       ORDER BY id DESC LIMIT 60"#,
    place.check,
    place.location,
    place.run,
  )
  .fetch_all(&state.db)
  .await?;
  let failed = |status: &str| status == "failed" || status == "error";
  // A platform error is neither a pass nor a failure, so it neither ends a
  // streak nor adds to one.
  let streak: Vec<&RunRef> = earlier
    .iter()
    .filter(|r| {
      !matches!(
        r.error_cause.as_deref(),
        Some("platform" | "tunnel_offline" | "configuration")
      )
    })
    .take_while(|r| failed(&r.status))
    .collect();
  let consecutive_failures = u32::try_from(streak.len()).unwrap_or(u32::MAX);
  let failing_since = streak.last().map(|r| r.started_at);
  let last_pass = match earlier.iter().position(|r| r.status == "passed" && r.id != place.run) {
    Some(at) => Some(earlier[at].clone()),
    None => {
      sqlx::query_as!(
        RunRef,
        r#"SELECT id, location_id, status, attempt, started_at, duration_ms, error, error_cause FROM runs
           WHERE check_id = $1 AND location_id IS NOT DISTINCT FROM $2 AND id < $3 AND status = 'passed'
           ORDER BY id DESC LIMIT 1"#,
        place.check,
        place.location,
        place.run,
      )
      .fetch_optional(&state.db)
      .await?
    },
  };
  let mut recent: Vec<RunRef> = earlier.into_iter().take(30).collect();
  recent.reverse();
  let next = sqlx::query_scalar!(
    r#"SELECT id FROM runs WHERE check_id = $1 AND location_id IS NOT DISTINCT FROM $2 AND id > $3
       ORDER BY id LIMIT 1"#,
    place.check,
    place.location,
    place.run,
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(History {
    consecutive_failures,
    failing_since,
    last_pass,
    recent,
    next,
  })
}

/// The retry chain a run belongs to, first attempt first; empty for a run
/// that was never retried.
async fn attempts(state: &AppState, place: Place, retry_of: Option<Uuid>) -> ApiResult<Vec<RunRef>> {
  // Up the chain to the first attempt; a check retries at most three times.
  let mut root = place.run;
  let mut parent = retry_of;
  for _ in 0..8 {
    let Some(up) = parent else { break };
    root = up;
    parent = sqlx::query_scalar!("SELECT retry_of FROM runs WHERE id = $1", up)
      .fetch_optional(&state.db)
      .await?
      .flatten();
  }
  let mut chain = Vec::new();
  let mut cursor = Some(root);
  while let Some(at) = cursor.filter(|_| chain.len() < 8) {
    let Some(row) = sqlx::query_as!(
      RunRef,
      "SELECT id, location_id, status, attempt, started_at, duration_ms, error, error_cause FROM runs WHERE id = $1",
      at
    )
    .fetch_optional(&state.db)
    .await?
    else {
      break;
    };
    chain.push(row);
    cursor = sqlx::query_scalar!(
      "SELECT id FROM runs WHERE check_id = $1 AND retry_of = $2 AND id > $2 ORDER BY id LIMIT 1",
      place.check,
      at
    )
    .fetch_optional(&state.db)
    .await?;
  }
  if chain.len() < 2 {
    chain.clear();
  }
  Ok(chain)
}

/// Diagnose a failed run.
///
/// Asks the model what went wrong with a failed run. Cached on the run.
/// Counts against the organization's monthly AI allowance.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/runs/{id}/diagnose", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Diagnosis),
    (status = 429, description = "`ai_allowance_spent`: the month's AI allowance is spent; `ai_rate_limited`: the hour's model calls are made"),
    (status = 422, description = "The model declined, or its answer was cut short or not a diagnosis"),
    (status = 503, description = "The model could not be reached or refused this server's key")))]
async fn diagnose(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Diagnosis>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::IncidentsRespond)?;
  let run = load_run(&state, &access, id).await?;
  if let Some(diagnosis) = run.diagnosis {
    return Ok(Json(diagnosis));
  }
  let diagnosis = diagnose_run(&state, access.org_id, id, Some(&access)).await?;
  Ok(Json(diagnosis))
}

/// Gathers the evidence for a run, asks the model, and stores the answer on
/// the run (and on its incident, as the likely cause).
/// The page as the failing step left it: that step's last film-strip frame,
/// or the screenshot a run keeps when its trace was not kept.
async fn failure_frame(state: &AppState, run: &Run) -> Option<Vec<u8>> {
  fn failed(steps: &[ferricheck_core::detail::Step]) -> Option<&ferricheck_core::detail::Frame> {
    steps
      .iter()
      .filter(|step| step.status != ferricheck_core::detail::StepStatus::Passed)
      .find_map(|step| failed(&step.children).or(step.frame_after.as_ref()))
  }
  if let Some(frame) = failed(&run.detail.steps)
    && let Some(trace) = run.artifacts.iter().find(|a| a.name == frame.trace)
  {
    return state
      .storage
      .zip_entry(&trace.key, &frame.entry)
      .await
      .ok()
      .flatten()
      .map(|b| b.to_vec());
  }
  let shot = run
    .artifacts
    .iter()
    .find(|a| a.kind() == ArtifactKind::Screenshot && a.content_type == "image/jpeg")?;
  state
    .storage
    .get(&shot.key)
    .await
    .ok()?
    .bytes()
    .await
    .ok()
    .map(|b| b.to_vec())
}

/// `by` is who asked; `None` when ferricheck diagnosed a failure on its own.
pub async fn diagnose_run(
  state: &AppState,
  org: Uuid,
  run_id: Uuid,
  by: Option<&ProjectAccess>,
) -> ApiResult<Diagnosis> {
  let ai = &state.ai;
  let run = fetch_run(state, org, None, run_id).await?;
  let check = sqlx::query!(
    "SELECT name, kind, config FROM checks WHERE id = $1",
    run.summary.check_id
  )
  .fetch_one(&state.db)
  .await?;
  let last_pass = sqlx::query_scalar!(
    "SELECT detail FROM runs WHERE check_id = $1 AND status = 'passed' AND id < $2 ORDER BY id DESC LIMIT 1",
    run.summary.check_id,
    run_id,
  )
  .fetch_optional(&state.db)
  .await?;
  let recent: Vec<String> = sqlx::query_scalar!(
    "SELECT status FROM runs WHERE check_id = $1 AND id <= $2 ORDER BY id DESC LIMIT 20",
    run.summary.check_id,
    run_id,
  )
  .fetch_all(&state.db)
  .await?;
  let screenshot = failure_frame(state, &run).await;
  let caller = Caller {
    org,
    project: run.summary.project_id,
    feature: Feature::Diagnosis,
    subject: run_id,
  };
  let diagnosis = ai
    .diagnose(
      &caller,
      &DiagnosisInput {
        check_name: &check.name,
        kind: &check.kind,
        config: &check.config,
        error: run.summary.error.as_deref(),
        detail: &run.detail,
        last_pass: last_pass.as_ref(),
        recent_statuses: &recent,
      },
      screenshot.as_deref(),
    )
    .await?;
  let value = serde_json::to_value(&diagnosis).map_err(anyhow::Error::from)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE runs SET diagnosis = $3 WHERE id = $1 AND org_id = $2",
    run_id,
    org,
    value
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE incidents SET cause = $2 WHERE last_run_id = $1 OR first_run_id = $1",
    run_id,
    diagnosis.summary
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    org,
    Some(run.summary.project_id),
    EventKind::RunDiagnosed,
    json!({ "runId": run_id, "checkId": run.summary.check_id }),
  )
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Project {
      org,
      project: run.summary.project_id,
    },
    by.map_or(audit::Actor::SYSTEM, |access| audit::Actor::from(&access.org)),
    "run.diagnosed",
    run_id,
    json!({ "checkId": run.summary.check_id, "category": diagnosis.category }),
  )
  .await?;
  tx.commit().await?;
  Ok(diagnosis)
}
