//! Suites: one ferridriver project in one repository directory, named by
//! its source (`acme/web:e2e`), which the first run of that source in a
//! project creates. A suite holds its runs (see `runs`), its tests' history
//! and mutes (see `tests`), its default branch and who it tells when it
//! fails.

mod runs;
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::api::types::Page;
use crate::events::EventKind;
use axum::extract::State;
use chrono::{DateTime, Utc};
use ferricheck_core::ProjectRole;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

pub use runs::{HealHint, HealHintsResponse, SuiteCi, SuiteRun, SuiteRunSummary, SuiteRunTestsPage};
pub(crate) use runs::{labels_of, location_for};
pub(crate) use tests::chain_tests;
pub use tests::{SuiteAttempt, SuiteTest, TestTriage, TriageCategory, TriageSummary};

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::ProjectFacet;
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_suites))
    .routes(routes!(list_org_suites))
    .routes(routes!(get_suite, update_suite))
    .routes(routes!(suite_trends))
    .routes(routes!(suite_matrix))
    .merge(runs::router())
    .merge(tests::router())
}

/// What the suites and runs answer carries of the caller's rights there:
/// running, rerunning, cancelling and muting, and changing a suite's
/// settings.
const SUITE_ACTIONS: [ProjectAction; 2] = [ProjectAction::SuitesRun, ProjectAction::ProjectEdit];

pub(crate) fn can_in(access: &OrgAccess, project: Uuid) -> (Option<ProjectRole>, Vec<ProjectAction>) {
  let can = access
    .can_in(project)
    .into_iter()
    .filter(|action| SUITE_ACTIONS.contains(action))
    .collect();
  (access.role_in(project), can)
}

/// A suite's page in the web app.
pub(crate) fn suite_path(org: &str, project: &str, suite: Uuid) -> String {
  format!("/{org}/{project}/suites/{suite}")
}

/// A run's page in the web app, under its suite.
pub(crate) fn run_path(org: &str, project: &str, suite: Uuid, run: Uuid) -> String {
  format!("/{org}/{project}/suites/{suite}/runs/{run}")
}

/// A suite as a run names it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRef {
  pub id: Uuid,
  pub name: String,
  pub source: String,
}

/// A run as a suite's summary names it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunBrief {
  pub id: Uuid,
  /// As a run's `status`.
  pub status: String,
  /// Running with a test failed already.
  pub failing: bool,
  pub branch: Option<String>,
  pub commit: Option<String>,
  /// The commit's subject.
  pub message: Option<String>,
  pub created_at: DateTime<Utc>,
  pub finished_at: Option<DateTime<Utc>>,
}

/// A channel a suite tells.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteChannel {
  pub id: Uuid,
  pub name: String,
  pub kind: String,
}

/// Who a suite tells when a run fails after not failing, or passes after
/// failing.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteNotify {
  pub channels: Vec<SuiteChannel>,
  /// Every branch, each against its own last verdict; otherwise the default
  /// branch only.
  pub every_branch: bool,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Suite {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub project_name: String,
  pub source: String,
  pub name: String,
  /// Where its health, flakiness and baselines are read; every branch
  /// until a run reports one or someone sets it.
  pub default_branch: Option<String>,
  /// The latest run's verdict on the default branch, or `none` before any.
  pub status: String,
  pub latest_run: Option<RunBrief>,
  /// The first failed run since the default branch last passed, while it
  /// is failing.
  pub failing_since: Option<RunBrief>,
  /// Over the last 30 days on the default branch: passed runs over passed
  /// and failed ones.
  pub pass_rate: Option<f64>,
  /// Runs on the default branch in the last 30 days.
  pub runs: i64,
  /// Tests that were flaky in a default-branch run in the last 30 days.
  pub flaky_tests: i64,
  /// Tests muted now.
  pub muted_tests: i64,
  /// The median default-branch run in the last 30 days, start to finish.
  pub median_ms: Option<i64>,
  /// Runs of any branch running now.
  pub running: i64,
  pub notify: SuiteNotify,
  pub created_at: DateTime<Utc>,
  pub last_run_at: Option<DateTime<Utc>>,
  pub role: Option<ProjectRole>,
  pub can: Vec<ProjectAction>,
  /// The suite's page in the web app.
  pub url: String,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteFilter {
  /// Part of the name or source.
  pub q: Option<String>,
  /// The default branch's latest verdict: `failed`, `passed`, `not_judged`,
  /// `cancelled`, `running` or `none`.
  pub status: Option<String>,
}

const NIL: Uuid = Uuid::nil();

/// A suite as [`suites`] reads it, with its latest runs and 30 days.
struct SuiteRow {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  project_name: String,
  source: String,
  name: String,
  default_branch: Option<String>,
  notify_every_branch: bool,
  created_at: DateTime<Utc>,
  last_run_at: Option<DateTime<Utc>>,
  latest_id: Option<Uuid>,
  latest_status: Option<String>,
  latest_branch: Option<String>,
  latest_commit: Option<String>,
  latest_message: Option<String>,
  latest_created_at: Option<DateTime<Utc>>,
  latest_finished_at: Option<DateTime<Utc>>,
  latest_failing: Option<bool>,
  since_id: Option<Uuid>,
  since_branch: Option<String>,
  since_commit: Option<String>,
  since_message: Option<String>,
  since_created_at: Option<DateTime<Utc>>,
  since_finished_at: Option<DateTime<Utc>>,
  runs: i64,
  passed: i64,
  failed: i64,
  median_ms: Option<i64>,
  running: i64,
  muted: i64,
  flaky: i64,
  channel_ids: Vec<Uuid>,
  channel_names: Vec<String>,
  channel_kinds: Vec<String>,
}

fn suite_of(state: &AppState, access: &OrgAccess, row: SuiteRow) -> Suite {
  let (role, can) = can_in(access, row.project_id);
  let latest = row
    .latest_id
    .zip(row.latest_created_at)
    .map(|(id, created_at)| RunBrief {
      id,
      status: row.latest_status.clone().unwrap_or_default(),
      failing: row.latest_failing.unwrap_or(false),
      branch: row.latest_branch,
      commit: row.latest_commit,
      message: row.latest_message,
      created_at,
      finished_at: row.latest_finished_at,
    });
  let since = row.since_id.zip(row.since_created_at).map(|(id, created_at)| RunBrief {
    id,
    status: "failed".to_owned(),
    failing: false,
    branch: row.since_branch,
    commit: row.since_commit,
    message: row.since_message,
    created_at,
    finished_at: row.since_finished_at,
  });
  let judged = row.passed + row.failed;
  let channels = row
    .channel_ids
    .into_iter()
    .zip(row.channel_names)
    .zip(row.channel_kinds)
    .map(|((id, name), kind)| SuiteChannel { id, name, kind })
    .collect();
  Suite {
    id: row.id,
    url: state.config.link(&suite_path(&access.slug, &row.project_slug, row.id)),
    project_id: row.project_id,
    project_slug: row.project_slug,
    project_name: row.project_name,
    source: row.source,
    name: row.name,
    default_branch: row.default_branch,
    status: latest
      .as_ref()
      .map_or_else(|| "none".to_owned(), |run| run.status.clone()),
    latest_run: latest,
    failing_since: since,
    pass_rate: (judged > 0).then(|| ratio(row.passed) / ratio(judged)),
    runs: row.runs,
    flaky_tests: row.flaky,
    muted_tests: row.muted,
    median_ms: row.median_ms,
    running: row.running,
    notify: SuiteNotify {
      channels,
      every_branch: row.notify_every_branch,
    },
    created_at: row.created_at,
    last_run_at: row.last_run_at,
    role,
    can,
  }
}

pub(crate) fn ratio(n: i64) -> f64 {
  f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Suites of the projects `within`, failing ones first; only `id` when
/// given.
async fn suites(
  state: &AppState,
  access: &OrgAccess,
  within: &Within,
  filter: &SuiteFilter,
  id: Option<Uuid>,
) -> ApiResult<Vec<Suite>> {
  let q = filter
    .q
    .as_deref()
    .map(str::trim)
    .filter(|q| !q.is_empty())
    .map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
  let rows = sqlx::query_as!(
    SuiteRow,
    r#"SELECT s.id, s.project_id, p.slug AS project_slug, p.name AS project_name, s.source, s.name,
              s.default_branch, s.notify_every_branch, s.created_at, s.last_run_at,
              latest.id AS "latest_id?", latest.status AS "latest_status?", latest.branch AS latest_branch,
              latest.commit_sha AS latest_commit, latest.message AS latest_message,
              latest.created_at AS "latest_created_at?", latest.finished_at AS latest_finished_at,
              latest.failing AS "latest_failing?",
              since.id AS "since_id?", since.branch AS since_branch, since.commit_sha AS since_commit,
              since.message AS since_message, since.created_at AS "since_created_at?",
              since.finished_at AS since_finished_at,
              month.runs AS "runs!", month.passed AS "passed!", month.failed AS "failed!",
              month.median_ms::bigint AS median_ms,
              (SELECT count(*) FROM suite_runs r WHERE r.suite_id = s.id AND r.status = 'running') AS "running!",
              (SELECT count(*) FROM test_mutes m JOIN tests t ON t.id = m.test_id
               WHERE t.project_id = s.project_id AND t.source = s.source AND m.until > now()) AS "muted!",
              (SELECT count(DISTINCT f.test_id) FROM (
                 SELECT tr.test_id FROM test_results tr JOIN suite_runs r ON r.id = tr.suite_run_id
                 WHERE r.suite_id = s.id AND (s.default_branch IS NULL OR r.branch = s.default_branch)
                   AND r.created_at > now() - interval '30 days'
                 GROUP BY tr.suite_run_id, tr.test_id
                 HAVING bool_or(tr.status IN ('failed', 'timed_out')) AND bool_or(tr.status = 'passed')) f
              ) AS "flaky!",
              coalesce((SELECT array_agg(c.id ORDER BY c.name) FROM suite_channels sc
                        JOIN alert_channels c ON c.id = sc.channel_id WHERE sc.suite_id = s.id), '{}') AS "channel_ids!",
              coalesce((SELECT array_agg(c.name ORDER BY c.name) FROM suite_channels sc
                        JOIN alert_channels c ON c.id = sc.channel_id WHERE sc.suite_id = s.id), '{}') AS "channel_names!",
              coalesce((SELECT array_agg(c.kind ORDER BY c.name) FROM suite_channels sc
                        JOIN alert_channels c ON c.id = sc.channel_id WHERE sc.suite_id = s.id), '{}') AS "channel_kinds!"
       FROM suites s JOIN projects p ON p.id = s.project_id
       LEFT JOIN LATERAL (
         SELECT r.id, r.status, r.branch, r.commit_sha, r.message, r.created_at, r.finished_at,
                r.status = 'running' AND EXISTS (
                  SELECT 1 FROM test_results t WHERE t.suite_run_id = r.id AND t.final
                    AND t.status IN ('failed', 'timed_out') AND t.test_id <> ALL(r.muted)) AS failing
         FROM suite_runs r WHERE r.suite_id = s.id AND (s.default_branch IS NULL OR r.branch = s.default_branch)
         ORDER BY r.id DESC LIMIT 1
       ) latest ON true
       LEFT JOIN LATERAL (
         SELECT r.id, r.branch, r.commit_sha, r.message, r.created_at, r.finished_at
         FROM suite_runs r
         WHERE latest.status = 'failed' AND r.suite_id = s.id AND r.status = 'failed'
           AND (s.default_branch IS NULL OR r.branch = s.default_branch)
           AND r.id > coalesce((SELECT o.id FROM suite_runs o
                                WHERE o.suite_id = s.id AND o.status = 'passed'
                                  AND (s.default_branch IS NULL OR o.branch = s.default_branch)
                                ORDER BY o.id DESC LIMIT 1), $6)
         ORDER BY r.id LIMIT 1
       ) since ON true
       CROSS JOIN LATERAL (
         SELECT count(*) AS runs, count(*) FILTER (WHERE r.status = 'passed') AS passed,
                count(*) FILTER (WHERE r.status = 'failed') AS failed,
                percentile_cont(0.5) WITHIN GROUP (
                  ORDER BY extract(epoch FROM r.finished_at - coalesce(r.started_at, r.created_at)) * 1000)
                  FILTER (WHERE r.finished_at IS NOT NULL AND r.status IN ('passed', 'failed')) AS median_ms
         FROM suite_runs r
         WHERE r.suite_id = s.id AND (s.default_branch IS NULL OR r.branch = s.default_branch)
           AND r.created_at > now() - interval '30 days'
       ) month
       WHERE ($1::uuid IS NULL OR p.org_id = $1) AND p.deleted_at IS NULL
         AND ($2::uuid[] IS NULL OR s.project_id = ANY($2)) AND ($3::uuid IS NULL OR s.id = $3)
         AND ($4::text IS NULL OR s.name ILIKE $4 OR s.source ILIKE $4)
         AND ($5::text IS NULL OR coalesce(latest.status, 'none') = $5)
       ORDER BY CASE coalesce(latest.status, 'none') WHEN 'failed' THEN 0 WHEN 'running' THEN 1 ELSE 2 END,
                lower(s.name), s.id"#,
    within.org(),
    within.projects(),
    id,
    q,
    filter.status.as_deref().filter(|status| !status.is_empty()),
    NIL,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(rows.into_iter().map(|row| suite_of(state, access, row)).collect())
}

/// List suites.
///
/// The project's suites, failing ones first, each with its health on its
/// default branch.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suites", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), SuiteFilter), responses((status = 200, body = Page<Suite>)))]
async fn list_suites(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(filter): Query<SuiteFilter>,
) -> ApiResult<Json<Page<Suite>>> {
  Ok(Json(Page::all(
    suites(&state, &access, &Within::project(&access), &filter, None).await?,
  )))
}

/// List suites across projects.
///
/// The suites of every project the caller reaches, or of those `project`
/// names, failing ones first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/suites", tag = "suites",
  params(("org" = String, Path), SuiteFilter, ProjectFacet), responses((status = 200, body = Page<Suite>)))]
async fn list_org_suites(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<SuiteFilter>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<Suite>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(Page::all(suites(&state, &access, &within, &filter, None).await?)))
}

pub(crate) async fn load_suite(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Suite> {
  suites(
    state,
    access,
    &Within::project(access),
    &SuiteFilter::default(),
    Some(id),
  )
  .await?
  .pop()
  .ok_or(ApiError::NotFound("suite"))
}

/// Get a suite.
///
/// A suite with its health on its default branch and its settings.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Suite)))]
async fn get_suite(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Suite>> {
  Ok(Json(load_suite(&state, &access, path.2).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotifyInput {
  /// The organization's alert channels, by id.
  #[serde(default)]
  pub channel_ids: Vec<Uuid>,
  #[serde(default)]
  pub every_branch: bool,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteUpdate {
  pub name: Option<String>,
  /// The branch its health is read on; an empty string reads every branch.
  pub default_branch: Option<String>,
  pub notify: Option<NotifyInput>,
}

/// Update a suite.
///
/// Renames a suite, sets its default branch, or who it tells.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = SuiteUpdate,
  responses((status = 200, body = Suite)))]
async fn update_suite(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(update): Json<SuiteUpdate>,
) -> ApiResult<Json<Suite>> {
  let id = path.2;
  access.allow(ProjectAction::ProjectEdit)?;
  let name = match update.name.as_deref().map(str::trim) {
    Some("") => return Err(ApiError::invalid("name", "give the suite a name")),
    Some(name) if name.chars().count() > 100 => {
      return Err(ApiError::invalid("name", "use 100 characters at most"));
    },
    other => other.map(str::to_owned),
  };
  let default_branch = match update.default_branch.as_deref().map(str::trim) {
    Some(branch) if branch.chars().count() > 255 => {
      return Err(ApiError::invalid("defaultBranch", "use 255 characters at most"));
    },
    Some(branch) => Some(branch.to_owned()),
    None => None,
  };
  let mut tx = state.db.begin().await?;
  let found = sqlx::query_scalar!(
    "UPDATE suites SET name = coalesce($3, name),
                       default_branch = CASE WHEN $4::text IS NULL THEN default_branch ELSE nullif($4, '') END
     WHERE id = $1 AND project_id = $2 RETURNING id",
    id,
    access.project_id,
    name,
    default_branch,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if found.is_none() {
    return Err(ApiError::NotFound("suite"));
  }
  if let Some(notify) = &update.notify {
    let known = sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM alert_channels WHERE org_id = $1 AND id = ANY($2) AND deleted_at IS NULL"#,
      access.org_id,
      &notify.channel_ids,
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut wanted = notify.channel_ids.clone();
    wanted.sort_unstable();
    wanted.dedup();
    if usize::try_from(known).unwrap_or(0) != wanted.len() {
      return Err(ApiError::invalid("notify", "name the organization's alert channels"));
    }
    sqlx::query!("DELETE FROM suite_channels WHERE suite_id = $1", id)
      .execute(&mut *tx)
      .await?;
    sqlx::query!(
      "INSERT INTO suite_channels (suite_id, channel_id) SELECT $1, unnest($2::uuid[])",
      id,
      &wanted,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE suites SET notify_every_branch = $2 WHERE id = $1",
      id,
      notify.every_branch
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "suite.updated",
    id,
    json!({ "name": name, "defaultBranch": default_branch,
            "channels": update.notify.as_ref().map(|notify| notify.channel_ids.len()) }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load_suite(&state, &access, id).await?))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteTrendsQuery {
  /// How many days back, 1 to 90; 30 by default.
  pub days: Option<i64>,
  /// Only runs on this branch; every branch when omitted.
  pub branch: Option<String>,
}

/// Daily aggregated health and duration percentiles for a suite.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteTrendPoint {
  pub date: DateTime<Utc>,
  pub runs: i64,
  pub passed: i64,
  pub failed: i64,
  pub flaky_tests: i64,
  pub pass_rate: f64,
  pub p50_duration_ms: Option<i64>,
  pub p95_duration_ms: Option<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteTrends {
  pub items: Vec<SuiteTrendPoint>,
}

#[derive(sqlx::FromRow)]
struct TrendRow {
  day: DateTime<Utc>,
  runs: i64,
  passed: i64,
  failed: i64,
  flaky_tests: i64,
  p50_duration_ms: Option<i64>,
  p95_duration_ms: Option<i64>,
}

async fn ensure_suite(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<()> {
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM suites WHERE id = $1 AND project_id = $2)")
    .bind(id)
    .bind(access.project_id)
    .fetch_one(&state.db)
    .await?;
  if exists {
    Ok(())
  } else {
    Err(ApiError::NotFound("suite"))
  }
}

/// Get suite observability trends.
///
/// Daily pass rate, run counts, flaky test totals, and p50/p95 duration
/// over settled runs of a suite.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}/trends", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SuiteTrendsQuery),
  responses((status = 200, body = SuiteTrends)))]
async fn suite_trends(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SuiteTrendsQuery>,
) -> ApiResult<Json<SuiteTrends>> {
  let (_, _, id) = path;
  ensure_suite(&state, &access, id).await?;
  let days = i32::try_from(query.days.unwrap_or(30).clamp(1, 90)).unwrap_or(30);
  let branch = query
    .branch
    .as_deref()
    .map(str::trim)
    .filter(|branch| !branch.is_empty());
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let rows = sqlx::query_as::<_, TrendRow>(
    "SELECT date_trunc('day', coalesce(r.started_at, r.created_at), 'UTC') AS day,
            count(*) AS runs,
            count(*) FILTER (WHERE r.status = 'passed') AS passed,
            count(*) FILTER (WHERE r.status = 'failed') AS failed,
            coalesce(sum(r.flaky), 0)::bigint AS flaky_tests,
            (percentile_cont(0.5) WITHIN GROUP (
               ORDER BY extract(epoch FROM (r.finished_at - coalesce(r.started_at, r.created_at))) * 1000
            ) FILTER (WHERE r.finished_at IS NOT NULL))::bigint AS p50_duration_ms,
            (percentile_cont(0.95) WITHIN GROUP (
               ORDER BY extract(epoch FROM (r.finished_at - coalesce(r.started_at, r.created_at))) * 1000
            ) FILTER (WHERE r.finished_at IS NOT NULL))::bigint AS p95_duration_ms
     FROM suite_runs r
     WHERE r.suite_id = $1
       AND r.status IN ('passed', 'failed')
       AND coalesce(r.started_at, r.created_at) >= now() - make_interval(days => $2)
       AND ($3::text IS NULL OR r.branch = $3)
     GROUP BY 1
     ORDER BY 1 ASC",
  )
  .bind(id)
  .bind(days)
  .bind(branch)
  .fetch_all(&state.db)
  .await?;
  let items = rows
    .into_iter()
    .map(|row| {
      let judged = row.passed + row.failed;
      let pass_rate = if judged == 0 {
        0.0
      } else {
        ratio(row.passed) / ratio(judged)
      };
      SuiteTrendPoint {
        date: row.day,
        runs: row.runs,
        passed: row.passed,
        failed: row.failed,
        flaky_tests: row.flaky_tests,
        pass_rate,
        p50_duration_ms: row.p50_duration_ms,
        p95_duration_ms: row.p95_duration_ms,
      }
    })
    .collect();
  Ok(Json(SuiteTrends { items }))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteMatrixQuery {
  /// CI build id whose runs form the matrix.
  pub build_id: Option<String>,
  /// Commit SHA (exact or prefix) whose runs form the matrix.
  pub commit: Option<String>,
  /// Reference run whose build id or commit selects sibling runs in the suite.
  pub run_id: Option<Uuid>,
}

/// One sibling run participating in a cross-browser matrix.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatrixRun {
  pub id: Uuid,
  pub browser: String,
  pub status: String,
  pub passed: i64,
  pub failed: i64,
  pub flaky: i64,
  pub skipped: i64,
  pub duration_ms: Option<i64>,
  pub started_at: Option<DateTime<Utc>>,
}

/// One test's outcome in a single matrix column.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatrixCell {
  pub column: String,
  pub run_id: Uuid,
  pub test_id: Uuid,
  pub status: String,
  pub duration_ms: Option<i32>,
  pub flaky: bool,
}

/// One test across the matrix's browser/project columns.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatrixRow {
  pub file: String,
  pub title_path: Vec<String>,
  pub cells: Vec<MatrixCell>,
}

/// Cross-browser comparison of sibling runs in a suite.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteMatrix {
  pub runs: Vec<MatrixRun>,
  pub columns: Vec<String>,
  pub rows: Vec<MatrixRow>,
}

#[derive(sqlx::FromRow)]
struct MatrixSeedRow {
  id: Uuid,
  build_id: Option<String>,
  commit_sha: Option<String>,
}

#[derive(sqlx::FromRow)]
struct MatrixRunRow {
  id: Uuid,
  browser: String,
  status: String,
  passed: i64,
  failed: i64,
  flaky: i64,
  skipped: i64,
  duration_ms: Option<i64>,
  started_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct MatrixResultRow {
  suite_run_id: Uuid,
  test_id: Uuid,
  file: String,
  title_path: Vec<String>,
  config_project: String,
  failed_once: bool,
  latest_status: String,
  duration_ms: Option<i32>,
  settled: bool,
}

fn column_label(browser: &str, config_project: &str) -> String {
  let trimmed = config_project.trim();
  if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(browser) {
    browser.to_owned()
  } else {
    format!("{browser} · {trimmed}")
  }
}

fn build_matrix(runs: Vec<MatrixRun>, results: Vec<MatrixResultRow>) -> SuiteMatrix {
  let browser_by_run: HashMap<Uuid, &str> = runs.iter().map(|run| (run.id, run.browser.as_str())).collect();
  let mut columns: BTreeSet<String> = BTreeSet::new();
  let mut rows_map: BTreeMap<(String, Vec<String>), BTreeMap<String, MatrixCell>> = BTreeMap::new();
  let mut runs_with_results: BTreeSet<Uuid> = BTreeSet::new();

  for result in results {
    let Some(&browser) = browser_by_run.get(&result.suite_run_id) else {
      continue;
    };
    runs_with_results.insert(result.suite_run_id);
    let column = column_label(browser, &result.config_project);
    columns.insert(column.clone());
    let flaky = result.latest_status == "passed" && result.failed_once;
    let status = match result.latest_status.as_str() {
      "passed" if result.failed_once => "flaky",
      "passed" => "passed",
      "skipped" => "skipped",
      _ if result.settled => "failed",
      _ => "pending",
    };
    let entry = rows_map.entry((result.file, result.title_path)).or_default();
    // Runs are ordered newest first, so keep the newest cell per (row, column).
    entry.entry(column.clone()).or_insert(MatrixCell {
      column,
      run_id: result.suite_run_id,
      test_id: result.test_id,
      status: status.to_owned(),
      duration_ms: result.duration_ms,
      flaky,
    });
  }

  for run in &runs {
    if !runs_with_results.contains(&run.id) {
      columns.insert(run.browser.clone());
    }
  }

  let rows = rows_map
    .into_iter()
    .map(|((file, title_path), cells)| MatrixRow {
      file,
      title_path,
      cells: cells.into_values().collect(),
    })
    .collect();

  SuiteMatrix {
    runs,
    columns: columns.into_iter().collect(),
    rows,
  }
}

fn escape_like_prefix(text: &str) -> String {
  format!(
    "{}%",
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
  )
}

struct MatrixScope {
  build_id: Option<String>,
  commit_prefix: Option<String>,
  single_run: Option<Uuid>,
}

async fn resolve_matrix_scope(
  state: &AppState,
  project_id: Uuid,
  suite_id: Uuid,
  query: &SuiteMatrixQuery,
) -> ApiResult<Option<MatrixScope>> {
  let mut build_id = query
    .build_id
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned);
  let mut commit = query
    .commit
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned);
  let mut single_run: Option<Uuid> = None;

  if let Some(run_id) = query.run_id {
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    let seed = sqlx::query_as::<_, MatrixSeedRow>(
      "SELECT id, build_id, commit_sha FROM suite_runs WHERE id = $1 AND suite_id = $2 AND project_id = $3",
    )
    .bind(run_id)
    .bind(suite_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("suite run"))?;
    if build_id.is_none() && commit.is_none() {
      if seed.build_id.is_some() {
        build_id = seed.build_id;
      } else if seed.commit_sha.is_some() {
        commit = seed.commit_sha;
      } else {
        single_run = Some(seed.id);
      }
    }
  } else if build_id.is_none() && commit.is_none() {
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    let latest = sqlx::query_as::<_, MatrixSeedRow>(
      "SELECT id, build_id, commit_sha FROM suite_runs WHERE suite_id = $1 AND project_id = $2 ORDER BY id DESC LIMIT 1",
    )
    .bind(suite_id)
    .bind(project_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(latest) = latest else {
      return Ok(None);
    };
    if latest.build_id.is_some() {
      build_id = latest.build_id;
    } else if latest.commit_sha.is_some() {
      commit = latest.commit_sha;
    } else {
      single_run = Some(latest.id);
    }
  }

  Ok(Some(MatrixScope {
    build_id,
    commit_prefix: commit.as_deref().map(escape_like_prefix),
    single_run,
  }))
}

/// Get a suite's cross-browser matrix.
///
/// Compares test outcomes across sibling browser runs sharing a build,
/// commit, or reference run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}/matrix", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SuiteMatrixQuery),
  responses((status = 200, body = SuiteMatrix)))]
async fn suite_matrix(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SuiteMatrixQuery>,
) -> ApiResult<Json<SuiteMatrix>> {
  let (_, _, id) = path;
  ensure_suite(&state, &access, id).await?;
  let Some(scope) = resolve_matrix_scope(&state, access.project_id, id, &query).await? else {
    return Ok(Json(SuiteMatrix {
      runs: Vec::new(),
      columns: Vec::new(),
      rows: Vec::new(),
    }));
  };

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let run_rows = sqlx::query_as::<_, MatrixRunRow>(
    "SELECT r.id,
            r.browser,
            r.status,
            r.passed::bigint AS passed,
            r.failed::bigint AS failed,
            r.flaky::bigint AS flaky,
            r.skipped::bigint AS skipped,
            CASE WHEN r.finished_at IS NOT NULL
                 THEN (extract(epoch FROM (r.finished_at - coalesce(r.started_at, r.created_at))) * 1000)::bigint
            END AS duration_ms,
            r.started_at
     FROM suite_runs r
     WHERE r.suite_id = $1
       AND r.project_id = $2
       AND ($3::text IS NULL OR r.build_id = $3)
       AND ($4::text IS NULL OR r.commit_sha LIKE $4)
       AND ($5::uuid IS NULL OR r.id = $5)
     ORDER BY r.browser ASC, r.id DESC
     LIMIT 50",
  )
  .bind(id)
  .bind(access.project_id)
  .bind(scope.build_id.as_deref())
  .bind(scope.commit_prefix.as_deref())
  .bind(scope.single_run)
  .fetch_all(&state.db)
  .await?;

  if run_rows.is_empty() {
    return Ok(Json(SuiteMatrix {
      runs: Vec::new(),
      columns: Vec::new(),
      rows: Vec::new(),
    }));
  }

  let run_ids: Vec<Uuid> = run_rows.iter().map(|row| row.id).collect();
  let runs: Vec<MatrixRun> = run_rows
    .into_iter()
    .map(|row| MatrixRun {
      id: row.id,
      browser: row.browser,
      status: row.status,
      passed: row.passed,
      failed: row.failed,
      flaky: row.flaky,
      skipped: row.skipped,
      duration_ms: row.duration_ms,
      started_at: row.started_at,
    })
    .collect();

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let result_rows = sqlx::query_as::<_, MatrixResultRow>(
    "SELECT tr.suite_run_id,
            tr.test_id,
            t.file,
            t.title_path,
            t.config_project,
            bool_or(tr.status IN ('failed', 'timed_out')) AS failed_once,
            (array_agg(tr.status ORDER BY tr.delivery DESC, tr.attempt DESC, tr.seq DESC))[1] AS latest_status,
            (array_agg(tr.duration_ms ORDER BY tr.delivery DESC, tr.attempt DESC, tr.seq DESC))[1] AS duration_ms,
            bool_or(tr.final) AS settled
     FROM test_results tr
     JOIN tests t ON t.id = tr.test_id
     WHERE tr.suite_run_id = ANY($1)
     GROUP BY tr.suite_run_id, tr.test_id, t.file, t.title_path, t.config_project
     ORDER BY t.file, t.title_path, tr.suite_run_id DESC",
  )
  .bind(&run_ids)
  .fetch_all(&state.db)
  .await?;

  Ok(Json(build_matrix(runs, result_rows)))
}

#[cfg(test)]
mod unit_tests {
  use super::*;

  #[test]
  fn column_label_combines_distinct_browser_and_project() {
    assert_eq!(column_label("chromium", ""), "chromium");
    assert_eq!(column_label("chromium", "Chromium"), "chromium");
    assert_eq!(column_label("chromium", "mobile"), "chromium · mobile");
    assert_eq!(column_label("firefox", "desktop"), "firefox · desktop");
  }

  #[test]
  fn build_matrix_aligns_tests_across_browsers_and_marks_flaky() {
    let run_chrome = Uuid::from_u128(1);
    let run_firefox = Uuid::from_u128(2);
    let test_a = Uuid::from_u128(10);
    let test_b = Uuid::from_u128(11);
    let runs = vec![
      MatrixRun {
        id: run_chrome,
        browser: "chromium".to_owned(),
        status: "passed".to_owned(),
        passed: 1,
        failed: 0,
        flaky: 0,
        skipped: 0,
        duration_ms: Some(1200),
        started_at: None,
      },
      MatrixRun {
        id: run_firefox,
        browser: "firefox".to_owned(),
        status: "failed".to_owned(),
        passed: 0,
        failed: 1,
        flaky: 0,
        skipped: 0,
        duration_ms: Some(1800),
        started_at: None,
      },
    ];
    let results = vec![
      MatrixResultRow {
        suite_run_id: run_chrome,
        test_id: test_a,
        file: "login.spec.ts".to_owned(),
        title_path: vec!["auth".to_owned(), "logs in".to_owned()],
        config_project: String::new(),
        failed_once: true,
        latest_status: "passed".to_owned(),
        duration_ms: Some(600),
        settled: true,
      },
      MatrixResultRow {
        suite_run_id: run_firefox,
        test_id: test_b,
        file: "login.spec.ts".to_owned(),
        title_path: vec!["auth".to_owned(), "logs in".to_owned()],
        config_project: "mobile".to_owned(),
        failed_once: true,
        latest_status: "failed".to_owned(),
        duration_ms: Some(900),
        settled: true,
      },
    ];

    let matrix = build_matrix(runs, results);
    assert_eq!(matrix.columns, vec!["chromium", "firefox · mobile"]);
    assert_eq!(matrix.rows.len(), 1);
    assert_eq!(matrix.rows[0].file, "login.spec.ts");
    assert_eq!(matrix.rows[0].cells.len(), 2);
    assert_eq!(matrix.rows[0].cells[0].column, "chromium");
    assert_eq!(matrix.rows[0].cells[0].status, "flaky");
    assert!(matrix.rows[0].cells[0].flaky);
    assert_eq!(matrix.rows[0].cells[1].column, "firefox · mobile");
    assert_eq!(matrix.rows[0].cells[1].status, "failed");
    assert!(!matrix.rows[0].cells[1].flaky);
  }
}
