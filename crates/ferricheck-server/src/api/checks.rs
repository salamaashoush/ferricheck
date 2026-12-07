use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine;
use chrono::{DateTime, Utc};
use ferricheck_core::{CheckConfig, CheckKind, RunPolicy, Severity};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::check_edits::record_version;
use crate::api::locations::{refuse_paused, refuse_unusable};
use crate::api::types::{ProjectFacet, non_empty};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{publish, wake_location};
use crate::extract::{Json, Path, Query};
use crate::plans;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org))
    .routes(routes!(list, create))
    .routes(routes!(get_check, update, delete))
    .routes(routes!(run_now))
    .routes(routes!(mute))
    .routes(routes!(test_config))
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckState {
  pub location_id: Uuid,
  pub status: String,
  pub last_run_id: Uuid,
  pub last_run_at: DateTime<Utc>,
  pub last_duration_ms: i32,
}

/// One bar in a check's recent-runs strip.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecentRunSummary {
  pub id: Uuid,
  pub status: String,
  pub duration_ms: Option<i32>,
  pub started_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Check {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  /// The environment of the project it runs in, whose variables and
  /// secrets override the project's.
  pub environment_id: Option<Uuid>,
  /// The project's tunnel its connections leave through.
  pub tunnel_id: Option<Uuid>,
  pub name: String,
  #[serde(flatten)]
  pub config: CheckConfig,
  /// The check's own variable values, over every environment's, project's
  /// and organization's of the same name.
  pub variables: BTreeMap<String, String>,
  /// The names its definition reads: exactly what its runs are sent.
  pub reads: Vec<String>,
  pub enabled: bool,
  pub interval_seconds: i32,
  pub timeout_ms: i32,
  pub retries: i16,
  pub degraded_ms: Option<i32>,
  pub failure_threshold: i16,
  pub recovery_threshold: i16,
  #[serde(flatten)]
  pub policy: RunPolicy,
  /// The severity of the incidents this check opens.
  pub severity: Severity,
  pub tags: Vec<String>,
  /// Labels a runner must carry, every one of them, to run the check.
  pub runner_labels: Vec<String>,
  pub muted_until: Option<DateTime<Utc>>,
  /// Who muted the check, by name, while it is muted.
  pub muted_by: Option<String>,
  /// Why it was muted, as whoever muted it said.
  pub mute_reason: Option<String>,
  pub locations: Vec<Uuid>,
  /// Heartbeat checks: where the monitored job reports in.
  pub ping_url: Option<String>,
  /// Worst status across locations: `passing`, `degraded`, `failing`,
  /// `pending` (never ran) or `paused`.
  pub status: String,
  pub states: Vec<CheckState>,
  /// Up to the last 20 settled runs over the past 30 days, oldest first.
  #[serde(default)]
  pub recent_runs: Vec<RecentRunSummary>,
  pub open_incident: Option<Uuid>,
  pub uptime_24h: Option<f64>,
  /// Percent of the last 7 days' runs that passed only on a retry.
  pub flake_rate_7d: Option<f64>,
  pub version: i32,
  /// Set when `deploy` manages the check: the next deploy replaces edits
  /// made anywhere else.
  pub deploy_key: Option<String>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

/// A check's status across its locations (`check_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
  Passing,
  Degraded,
  Failing,
  Pending,
  Paused,
}

impl CheckStatus {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Passing => "passing",
      Self::Degraded => "degraded",
      Self::Failing => "failing",
      Self::Pending => "pending",
      Self::Paused => "paused",
    }
  }
}

/// The order of a list of checks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckSort {
  /// Worst first: failing, degraded, pending, passing, paused.
  #[default]
  Status,
  Name,
  /// The last day's uptime, lowest first; none counts as lowest.
  Uptime,
  /// The latest run at any location, oldest first; none counts as oldest.
  Last,
}

impl CheckSort {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Status => "status",
      Self::Name => "name",
      Self::Uptime => "uptime",
      Self::Last => "last",
    }
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct CheckFilter {
  pub environment: Option<Uuid>,
  /// Only these kinds; repeat it for more than one.
  #[serde(default)]
  pub kind: Vec<CheckKind>,
  pub status: Option<CheckStatus>,
  /// Only checks with any of these tags; repeat it for more than one.
  #[serde(default)]
  pub tag: Vec<String>,
  /// Matches the name or a tag, case-insensitively.
  pub q: Option<String>,
  /// The checks going through this tunnel.
  pub tunnel: Option<Uuid>,
  /// Only these checks, by id; repeat it for more than one.
  #[serde(default)]
  pub id: Vec<Uuid>,
  #[serde(default)]
  pub sort: CheckSort,
  /// Reverses `sort`. Checks it ranks alike stay in name order.
  #[serde(default)]
  pub desc: bool,
  /// The `nextCursor` the page before answered.
  pub cursor: Option<String>,
  /// At most this many, 50 unless given, 200 at most.
  pub limit: Option<u32>,
}

/// One page of a list of checks, with how many of them the scope holds
/// whatever the filters, for the filters' own counts.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckPage {
  pub items: Vec<Check>,
  /// Pass as `cursor` for the page after this one; none on the last.
  pub next_cursor: Option<String>,
  /// How many checks the filters keep, on every page.
  pub matched: i64,
  pub counts: CheckCounts,
}

/// The checks in scope by status, kind and tag, before any filter but the
/// project, environment and tunnel.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckCounts {
  pub all: i64,
  pub failing: i64,
  pub degraded: i64,
  pub pending: i64,
  pub passing: i64,
  pub paused: i64,
  pub kinds: BTreeMap<String, i64>,
  pub tags: BTreeMap<String, i64>,
}

/// Where a page ends in the list's order: the last check's sort key, the
/// tie-breaking name, and its id. Opaque to callers.
#[derive(Debug, Serialize, Deserialize)]
struct Position(f64, String, String, Uuid);

impl Position {
  fn encode(&self) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).unwrap_or_default())
  }

  fn decode(cursor: &str) -> ApiResult<Self> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
      .decode(cursor)
      .ok()
      .and_then(|bytes| serde_json::from_slice(&bytes).ok())
      .ok_or_else(|| ApiError::invalid("cursor", "not a cursor this list answered"))
  }
}

/// A page of the list: its size, and where it starts.
pub(crate) struct Paging {
  limit: i64,
  after: Option<Position>,
}

impl Paging {
  /// Given one row more than the page holds, drops it and says where the
  /// next page starts.
  fn cut(&self, rows: &mut Vec<CheckRow>) -> Option<String> {
    let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
    if rows.len() <= limit {
      return None;
    }
    rows.truncate(limit);
    rows
      .last()
      .map(|row| Position(row.sort_key, row.sort_name.clone(), row.name_key.clone(), row.id).encode())
  }

  fn of(filter: &CheckFilter) -> ApiResult<Self> {
    Ok(Self {
      limit: crate::api::types::Cursor {
        before: None,
        limit: filter.limit,
      }
      .limit(),
      after: filter.cursor.as_deref().map(Position::decode).transpose()?,
    })
  }
}

struct CheckRow {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  environment_id: Option<Uuid>,
  tunnel_id: Option<Uuid>,
  name: String,
  kind: String,
  config: serde_json::Value,
  variables: serde_json::Value,
  reads: Vec<String>,
  enabled: bool,
  interval_seconds: i32,
  timeout_ms: i32,
  retries: i16,
  degraded_ms: Option<i32>,
  failure_threshold: i16,
  recovery_threshold: i16,
  retry_delay_seconds: i32,
  retry_backoff: String,
  retry_elsewhere: bool,
  location_quorum: i16,
  run_strategy: String,
  severity: String,
  tags: Vec<String>,
  runner_labels: Vec<String>,
  muted_until: Option<DateTime<Utc>>,
  muted_by: Option<String>,
  mute_reason: Option<String>,
  ping_token: Option<String>,
  version: i32,
  key: Option<String>,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  locations: Vec<Uuid>,
  status: String,
  states: serde_json::Value,
  open_incident: Option<Uuid>,
  uptime_24h: Option<f64>,
  flake_rate_7d: Option<f64>,
  sort_key: f64,
  sort_name: String,
  name_key: String,
  matched: i64,
}

/// One query for everything a list or detail page shows: the check, its
/// locations, per-location state, open incident and last-day uptime. With
/// `paging`, one page of the filtered, sorted list and where the next
/// starts; without, every check the filter keeps.
///
/// Search, filters and the order are applied here, before the page is
/// cut, so a page holds what the whole list would show there. Each sort
/// keys on a number (none for `name`), then the name, so one keyset
/// condition pages them all.
async fn fetch(
  state: &AppState,
  within: &Within,
  id: Option<Uuid>,
  filter: &CheckFilter,
  paging: Option<&Paging>,
) -> ApiResult<(Vec<Check>, Option<String>, i64)> {
  let kinds: Vec<&str> = filter.kind.iter().map(|kind| kind.as_str()).collect();
  let after = paging.and_then(|paging| paging.after.as_ref());
  let limit = paging.map(|paging| paging.limit + 1);
  let rows = sqlx::query_as!(
    CheckRow,
    r#"WITH listed AS (
         SELECT c.*, p.slug AS project_slug, check_status(c.id, c.enabled) AS status,
                CASE WHEN h.runs > 0 THEN 100.0 * (h.runs - h.failures) / h.runs END::float8 AS uptime_24h,
                CASE WHEN w.runs > 0 THEN 100.0 * w.flaky / w.runs END::float8 AS flake_rate_7d,
                (SELECT max(s.last_run_at) FROM check_state s WHERE s.check_id = c.id) AS last_run_at
         FROM checks c
         JOIN projects p ON p.id = c.project_id
         LEFT JOIN LATERAL (
           SELECT sum(runs)::bigint AS runs, sum(failures)::bigint AS failures FROM check_stats_hourly
           WHERE check_id = c.id AND hour >= date_trunc('hour', now() - interval '24 hours')
         ) h ON true
         LEFT JOIN LATERAL (
           SELECT sum(runs)::bigint AS runs, sum(flaky)::bigint AS flaky FROM check_stats_hourly
           WHERE check_id = c.id AND hour >= date_trunc('hour', now() - interval '7 days')
         ) w ON true
         WHERE ($8::uuid IS NULL OR p.org_id = $8) AND p.deleted_at IS NULL
           AND ($1::uuid[] IS NULL OR c.project_id = ANY($1))
           AND ($2::uuid IS NULL OR c.id = $2)
           AND (cardinality($3::text[]) = 0 OR c.kind = ANY($3))
           AND (cardinality($4::text[]) = 0 OR c.tags && $4)
           AND ($5::text IS NULL OR c.name ILIKE '%' || $5 || '%'
                OR EXISTS (SELECT 1 FROM unnest(c.tags) t WHERE t ILIKE '%' || $5 || '%'))
           AND ($6::uuid IS NULL OR c.environment_id = $6)
           AND ($7::uuid IS NULL OR c.tunnel_id = $7)
           AND (cardinality($17::uuid[]) = 0 OR c.id = ANY($17))
       ),
       keyed AS (
         SELECT l.*,
                (CASE $10::text
                   WHEN 'status' THEN check_status_rank(l.status)
                   WHEN 'uptime' THEN coalesce(l.uptime_24h, -1)
                   WHEN 'last' THEN coalesce(extract(epoch FROM l.last_run_at), 0)
                   ELSE 0 END * CASE WHEN $11 THEN -1 ELSE 1 END)::float8 AS sort_key,
                CASE WHEN $10 = 'name' THEN lower(l.name) ELSE '' END AS sort_name,
                lower(l.name) AS name_key,
                count(*) OVER () AS matched
         FROM listed l
         WHERE $9::text IS NULL OR l.status = $9
       )
       SELECT k.id, k.project_id, k.project_slug, k.environment_id, k.tunnel_id, k.name, k.kind, k.config, k.variables, k.reads,
              k.enabled, k.interval_seconds, k.timeout_ms, k.retries,
              k.degraded_ms, k.failure_threshold, k.recovery_threshold, k.retry_delay_seconds, k.retry_backoff,
              k.retry_elsewhere, k.location_quorum, k.run_strategy, k.severity, k.tags, k.runner_labels, k.muted_until,
              CASE WHEN k.muted_until > now() THEN coalesce(mu.name, mk.name) END AS muted_by,
              CASE WHEN k.muted_until > now() THEN k.mute_reason END AS mute_reason, k.ping_token, k.version,
              k.key, k.created_at, k.updated_at,
              coalesce((SELECT array_agg(location_id ORDER BY location_id) FROM check_locations cl WHERE cl.check_id = k.id), '{}') AS "locations!",
              k.status AS "status!",
              coalesce((SELECT jsonb_agg(jsonb_build_object(
                  'locationId', s.location_id, 'status', s.status, 'lastRunId', s.last_run_id,
                  'lastRunAt', s.last_run_at, 'lastDurationMs', s.last_duration_ms))
                FROM check_state s WHERE s.check_id = k.id), '[]') AS "states!",
              (SELECT i.id FROM incidents i WHERE i.check_id = k.id AND i.status <> 'resolved') AS open_incident,
              k.uptime_24h, k.flake_rate_7d, k.sort_key AS "sort_key!", k.sort_name AS "sort_name!", k.name_key AS "name_key!", k.matched AS "matched!"
       FROM keyed k
       LEFT JOIN users mu ON mu.id = k.muted_by_user
       LEFT JOIN api_keys mk ON mk.id = k.muted_by_key
       WHERE $12::float8 IS NULL
          OR k.sort_key > $12
          OR (k.sort_key = $12 AND CASE WHEN $11 THEN k.sort_name < $13 ELSE k.sort_name > $13 END)
          OR (k.sort_key = $12 AND k.sort_name = $13 AND (k.name_key, k.id) > ($14, $15))
       ORDER BY k.sort_key, CASE WHEN $11 THEN k.sort_name END DESC, k.sort_name, k.name_key, k.id
       LIMIT $16"#,
    within.projects(),
    id,
    &kinds as &[&str],
    &filter.tag,
    filter.q,
    filter.environment,
    filter.tunnel,
    within.org(),
    filter.status.map(CheckStatus::as_str),
    filter.sort.as_str(),
    filter.desc,
    after.map(|at| at.0),
    after.map(|at| at.1.as_str()),
    after.map(|at| at.2.as_str()),
    after.map(|at| at.3),
    limit,
    &filter.id,
  )
  .fetch_all(&state.db)
  .await?;
  let mut rows = rows;
  let matched = rows.first().map_or(0, |row| row.matched);
  let next = paging.and_then(|paging| paging.cut(&mut rows));
  let checks = rows
    .into_iter()
    .map(|row| to_check(state, row))
    .collect::<ApiResult<_>>()?;
  Ok((checks, next, matched))
}

/// How many checks `within` holds by status, kind and tag, narrowed only by
/// the filter's environment and tunnel.
async fn count(state: &AppState, within: &Within, filter: &CheckFilter) -> ApiResult<CheckCounts> {
  let row = sqlx::query!(
    r#"WITH scoped AS (
         SELECT c.kind, c.tags, check_status(c.id, c.enabled) AS status
         FROM checks c JOIN projects p ON p.id = c.project_id
         WHERE ($1::uuid IS NULL OR p.org_id = $1) AND p.deleted_at IS NULL
           AND ($2::uuid[] IS NULL OR c.project_id = ANY($2))
           AND ($3::uuid IS NULL OR c.environment_id = $3)
           AND ($4::uuid IS NULL OR c.tunnel_id = $4)
       )
       SELECT count(*) AS "all!",
              count(*) FILTER (WHERE status = 'failing') AS "failing!",
              count(*) FILTER (WHERE status = 'degraded') AS "degraded!",
              count(*) FILTER (WHERE status = 'pending') AS "pending!",
              count(*) FILTER (WHERE status = 'passing') AS "passing!",
              count(*) FILTER (WHERE status = 'paused') AS "paused!",
              (SELECT coalesce(jsonb_object_agg(kind, n), '{}')
               FROM (SELECT kind, count(*) AS n FROM scoped GROUP BY kind) k) AS "kinds!",
              (SELECT coalesce(jsonb_object_agg(tag, n), '{}')
               FROM (SELECT tag, count(*) AS n FROM scoped, unnest(tags) AS tag GROUP BY tag) g) AS "tags!"
       FROM scoped"#,
    within.org(),
    within.projects(),
    filter.environment,
    filter.tunnel,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(CheckCounts {
    all: row.all,
    failing: row.failing,
    degraded: row.degraded,
    pending: row.pending,
    passing: row.passing,
    paused: row.paused,
    kinds: serde_json::from_value(row.kinds).map_err(anyhow::Error::from)?,
    tags: serde_json::from_value(row.tags).map_err(anyhow::Error::from)?,
  })
}

/// Every check `filter` keeps, in its order.
pub(crate) async fn fetch_all(state: &AppState, within: &Within, filter: &CheckFilter) -> ApiResult<Vec<Check>> {
  Ok(fetch(state, within, None, filter, None).await?.0)
}

fn to_check(state: &AppState, row: CheckRow) -> ApiResult<Check> {
  let kind: CheckKind = row.kind.parse()?;
  let per_location: Vec<CheckState> = serde_json::from_value(row.states).map_err(anyhow::Error::from)?;
  Ok(Check {
    id: row.id,
    project_id: row.project_id,
    project_slug: row.project_slug,
    environment_id: row.environment_id,
    tunnel_id: row.tunnel_id,
    name: row.name,
    config: CheckConfig::from_parts(kind, row.config)?,
    variables: serde_json::from_value(row.variables).map_err(anyhow::Error::from)?,
    reads: row.reads,
    enabled: row.enabled,
    interval_seconds: row.interval_seconds,
    timeout_ms: row.timeout_ms,
    retries: row.retries,
    degraded_ms: row.degraded_ms,
    failure_threshold: row.failure_threshold,
    recovery_threshold: row.recovery_threshold,
    policy: RunPolicy {
      retry_delay_seconds: u32::try_from(row.retry_delay_seconds).unwrap_or(0),
      retry_backoff: row.retry_backoff.parse()?,
      retry_elsewhere: row.retry_elsewhere,
      location_quorum: u8::try_from(row.location_quorum).unwrap_or(1),
      run_strategy: row.run_strategy.parse()?,
    },
    severity: row.severity.parse()?,
    tags: row.tags,
    runner_labels: row.runner_labels,
    muted_until: row.muted_until,
    muted_by: row.muted_by,
    mute_reason: row.mute_reason,
    locations: row
      .locations
      .into_iter()
      .filter(|l| *l != CONTROL_PLANE_LOCATION)
      .collect(),
    ping_url: row.ping_token.map(|token| state.config.link(&format!("/ping/{token}"))),
    status: row.status,
    states: per_location,
    recent_runs: Vec::new(),
    open_incident: row.open_incident,
    uptime_24h: row.uptime_24h,
    flake_rate_7d: row.flake_rate_7d,
    version: row.version,
    deploy_key: row.key,
    created_at: row.created_at,
    updated_at: row.updated_at,
  })
}

#[derive(sqlx::FromRow)]
struct RecentRunRow {
  check_id: Uuid,
  id: Uuid,
  status: String,
  duration_ms: Option<i32>,
  started_at: DateTime<Utc>,
}

/// Populates up to the last 20 settled runs (over the past 30 days, oldest first)
/// for each check in one batched query.
async fn populate_recent_runs(db: &sqlx::PgPool, checks: &mut [Check]) -> ApiResult<()> {
  if checks.is_empty() {
    return Ok(());
  }
  let ids: Vec<Uuid> = checks.iter().map(|check| check.id).collect();
  let floor = crate::engine::history::uuid_floor(Utc::now() - chrono::Duration::days(30));
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let rows = sqlx::query_as::<_, RecentRunRow>(
    "SELECT check_id, id, status, duration_ms, started_at
     FROM (
       SELECT check_id, id, status, duration_ms, started_at,
              ROW_NUMBER() OVER (PARTITION BY check_id ORDER BY id DESC) AS rn
       FROM runs
       WHERE check_id = ANY($1) AND id >= $2
     ) t
     WHERE rn <= 20
     ORDER BY check_id, id ASC",
  )
  .bind(&ids)
  .bind(floor)
  .fetch_all(db)
  .await?;
  let mut by_check: rustc_hash::FxHashMap<Uuid, Vec<RecentRunSummary>> = rustc_hash::FxHashMap::default();
  for row in rows {
    by_check.entry(row.check_id).or_default().push(RecentRunSummary {
      id: row.id,
      status: row.status,
      duration_ms: row.duration_ms,
      started_at: row.started_at,
    });
  }
  for check in checks {
    if let Some(runs) = by_check.remove(&check.id) {
      check.recent_runs = runs;
    }
  }
  Ok(())
}

/// A check of `project`.
pub async fn load(state: &AppState, project: Uuid, id: Uuid) -> ApiResult<Check> {
  let mut check = fetch(state, &Within::one(project), Some(id), &CheckFilter::default(), None)
    .await?
    .0
    .into_iter()
    .next()
    .ok_or(ApiError::NotFound("check"))?;
  populate_recent_runs(&state.db, std::slice::from_mut(&mut check)).await?;
  Ok(check)
}

async fn page(state: &AppState, within: &Within, filter: &CheckFilter) -> ApiResult<CheckPage> {
  let paging = Paging::of(filter)?;
  let (mut items, next_cursor, matched) = fetch(state, within, None, filter, Some(&paging)).await?;
  populate_recent_runs(&state.db, &mut items).await?;
  Ok(CheckPage {
    items,
    next_cursor,
    matched,
    counts: count(state, within, filter).await?,
  })
}

/// List checks.
///
/// A project's checks, worst first unless `sort` says otherwise, a page at
/// a time, with how many the project holds by status, kind and tag.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks", tag = "checks", params(("org" = String, Path), ("project" = String, Path), CheckFilter),
  responses((status = 200, body = CheckPage)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(filter): Query<CheckFilter>,
) -> ApiResult<Json<CheckPage>> {
  Ok(Json(page(&state, &Within::project(&access), &filter).await?))
}

/// List checks across projects.
///
/// The checks of every project the caller reaches, or of those `project`
/// names, worst first unless `sort` says otherwise, a page at a time.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/checks", tag = "checks", params(("org" = String, Path), CheckFilter, ProjectFacet),
  responses((status = 200, body = CheckPage)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<CheckFilter>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<CheckPage>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(page(&state, &within, &filter).await?))
}

/// Get a check.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Check)))]
async fn get_check(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Check>> {
  let (_, _, id) = path;
  Ok(Json(load(&state, access.project_id, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckInput {
  /// An environment of the project to run in; `null` runs with the
  /// project's values alone.
  #[serde(default)]
  pub environment_id: Option<Uuid>,
  /// One of the project's tunnels for the check's connections to leave
  /// through, to reach hosts only the tunnel's network can; `null` goes
  /// straight from the location. DNS checks cannot use one.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  pub name: String,
  #[serde(flatten)]
  pub config: CheckConfig,
  /// Variable values for this check alone, over every scope's. Names are
  /// `UPPER_SNAKE_CASE`.
  #[serde(default)]
  pub variables: BTreeMap<String, String>,
  #[serde(default = "yes")]
  pub enabled: bool,
  pub interval_seconds: u32,
  pub timeout_ms: Option<u32>,
  #[serde(default)]
  pub retries: u8,
  pub degraded_ms: Option<u32>,
  pub failure_threshold: Option<u8>,
  pub recovery_threshold: Option<u8>,
  #[serde(flatten)]
  pub policy: RunPolicy,
  #[serde(default)]
  pub severity: Severity,
  #[serde(default)]
  pub tags: Vec<String>,
  /// Labels a runner must carry, every one of them, to run the check, as
  /// it advertises them (`--labels`, or its location key's). Runners at a
  /// location without them never take its runs.
  #[serde(default)]
  pub runner_labels: Vec<String>,
  /// Where it runs; ignored for heartbeats.
  #[serde(default)]
  pub locations: Vec<Uuid>,
  /// Updates: the version the edit started from. When the check has moved
  /// on since, the update fails with 409 rather than overwriting the newer
  /// edit.
  #[serde(default)]
  pub version: Option<i32>,
}

const fn yes() -> bool {
  true
}

/// A check input that passed validation, in the shape the database stores.
pub(crate) struct Validated {
  project: Uuid,
  environment: Option<Uuid>,
  tunnel: Option<Uuid>,
  pub(crate) name: String,
  config: CheckConfig,
  variables: BTreeMap<String, String>,
  enabled: bool,
  interval: i32,
  timeout: i32,
  retries: i16,
  degraded: Option<i32>,
  failure_threshold: i16,
  recovery_threshold: i16,
  policy: RunPolicy,
  severity: Severity,
  tags: Vec<String>,
  runner_labels: Vec<String>,
  locations: Vec<Uuid>,
  version: Option<i32>,
}

impl Validated {
  pub(crate) const fn kind(&self) -> CheckKind {
    self.config.kind()
  }

  /// The names its definition reads, as stored on the check.
  fn reads(&self) -> Vec<String> {
    self.config.references().into_iter().collect()
  }
}

pub(crate) async fn validate(
  state: &AppState,
  access: &ProjectAccess,
  input: CheckInput,
  existing: Option<Uuid>,
) -> ApiResult<Validated> {
  validate_with(
    state,
    access.org_id,
    access.project_id,
    input,
    existing,
    &Declared::default(),
  )
  .await
}

/// What a deploy is about to create in the same transaction as the checks,
/// so the checks it validates first may already name them.
#[derive(Debug, Default)]
pub(crate) struct Declared {
  /// Variables it sets.
  pub variables: std::collections::BTreeSet<String>,
  /// An environment it creates.
  pub environment: Option<Uuid>,
}

pub(crate) async fn validate_with(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  input: CheckInput,
  existing: Option<Uuid>,
  declared: &Declared,
) -> ApiResult<Validated> {
  let name = non_empty("name", &input.name, 120).map_err(|error| ApiError::invalid("name", error.to_string()))?;
  let mut config = input.config;
  config.validate()?;
  crate::api::variables::validate_values("variables", &input.variables)?;
  if let Some(environment) = input.environment_id
    && declared.environment != Some(environment)
  {
    environment_in(state, project, environment).await?;
  }
  let scope = References {
    project: Some(project),
    environment: input.environment_id,
    variables: &input.variables,
    supplied: &[],
    declared: &declared.variables,
  };
  check_references(state, org, &config, &scope).await?;
  let kind = config.kind();
  if let Some(tunnel) = input.tunnel_id {
    tunnel_for_config(state, project, tunnel, &config).await?;
  }
  let (plan, controls) = crate::api::data::load(&state.db, org).await?;
  let limits = state.effective_limits(&plan);

  if kind == CheckKind::Heartbeat {
    // A heartbeat's schedule is its period; the interval only bounds the sweep.
  } else if input.interval_seconds < limits.min_interval(kind) {
    return Err(ApiError::invalid(
      "intervalSeconds",
      format!(
        "your plan runs {kind} checks at most every {} seconds",
        limits.min_interval(kind)
      ),
    ));
  }
  if input.interval_seconds > 24 * 3600 {
    return Err(ApiError::invalid("intervalSeconds", "the interval is at most a day"));
  }
  let default_timeout = if kind.uses_browser() { 60_000 } else { 10_000 };
  let timeout = input.timeout_ms.unwrap_or(default_timeout);
  if !(1_000..=300_000).contains(&timeout) {
    return Err(ApiError::invalid(
      "timeoutMs",
      "the timeout is between 1 and 300 seconds",
    ));
  }
  if input.retries > 3 {
    return Err(ApiError::invalid("retries", "at most 3 retries"));
  }
  if let Some(refusal) = config.capture().and_then(|policy| {
    limits
      .capture_refusal(policy)
      .or_else(|| controls.capture_refusal(policy))
  }) {
    return Err(ApiError::invalid("config.capture", refusal));
  }

  within_plan(state, org, existing, kind, &limits).await?;

  let locations = valid_locations(state, project, kind, input.locations, &limits).await?;
  validate_policy(input.policy, kind, locations.len())?;
  let tags = normalize_tags(&input.tags)?;
  let runner_labels = crate::api::suites::labels_of("runnerLabels", input.runner_labels)?;
  if kind == CheckKind::Heartbeat && !runner_labels.is_empty() {
    return Err(ApiError::invalid("runnerLabels", "a heartbeat runs on no runner"));
  }
  Ok(Validated {
    project,
    environment: input.environment_id,
    tunnel: input.tunnel_id,
    variables: input.variables,
    enabled: input.enabled,
    retries: i16::from(input.retries),
    failure_threshold: i16::from(input.failure_threshold.unwrap_or(1).clamp(1, 10)),
    recovery_threshold: i16::from(input.recovery_threshold.unwrap_or(1).clamp(1, 10)),
    name,
    config,
    interval: i32::try_from(input.interval_seconds.max(10)).unwrap_or(i32::MAX),
    timeout: i32::try_from(timeout).unwrap_or(i32::MAX),
    degraded: input.degraded_ms.map(|ms| i32::try_from(ms).unwrap_or(i32::MAX)),
    policy: input.policy,
    severity: input.severity,
    tags,
    runner_labels,
    locations,
    version: input.version,
  })
}

/// Refuses a check past the plan's count of checks, or of browser checks.
async fn within_plan(
  state: &AppState,
  org: Uuid,
  existing: Option<Uuid>,
  kind: CheckKind,
  limits: &plans::Limits,
) -> ApiResult<()> {
  let counts = sqlx::query!(
    r#"SELECT count(*) AS "all!",
              count(*) FILTER (
                WHERE kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
              ) AS "browser!"
       FROM checks WHERE org_id = $1 AND ($2::uuid IS NULL OR id <> $2)"#,
    org,
    existing,
  )
  .fetch_one(&state.db)
  .await?;
  if counts.all >= limits.max_checks {
    return Err(ApiError::Unprocessable(format!(
      "your plan allows {} checks",
      limits.max_checks
    )));
  }
  if kind.uses_browser() && counts.browser >= limits.max_browser_checks {
    return Err(ApiError::Unprocessable(format!(
      "your plan allows {} browser checks",
      limits.max_browser_checks
    )));
  }
  Ok(())
}

fn validate_policy(policy: RunPolicy, kind: CheckKind, locations: usize) -> ApiResult<()> {
  if policy.retry_delay_seconds > ferricheck_core::policy::MAX_RETRY_DELAY_SECONDS {
    return Err(ApiError::invalid(
      "retryDelaySeconds",
      "a retry waits at most 10 minutes",
    ));
  }
  if policy.location_quorum == 0 || (kind != CheckKind::Heartbeat && usize::from(policy.location_quorum) > locations) {
    return Err(ApiError::invalid(
      "locationQuorum",
      format!("between 1 and the number of locations ({locations})"),
    ));
  }
  Ok(())
}

/// Lowercase, trimmed, sorted and unique.
pub(crate) fn normalize_tags(tags: &[String]) -> ApiResult<Vec<String>> {
  let mut tags: Vec<String> = tags
    .iter()
    .map(|t| t.trim().to_lowercase())
    .filter(|t| !t.is_empty())
    .collect();
  tags.sort_unstable();
  tags.dedup();
  if tags.len() > 20 || tags.iter().any(|t| t.len() > 40) {
    return Err(ApiError::invalid("tags", "at most 20 tags of 40 characters"));
  }
  Ok(tags)
}

/// Deduplicated locations the project may use; heartbeats get the control
/// plane's own.
async fn valid_locations(
  state: &AppState,
  project: Uuid,
  kind: CheckKind,
  mut locations: Vec<Uuid>,
  limits: &plans::Limits,
) -> ApiResult<Vec<Uuid>> {
  locations.sort_unstable();
  locations.dedup();
  if kind == CheckKind::Heartbeat {
    locations = vec![CONTROL_PLANE_LOCATION];
  } else {
    if locations.is_empty() {
      return Err(ApiError::invalid("locations", "pick at least one location"));
    }
    if locations.len() > limits.max_locations_per_check {
      return Err(ApiError::invalid(
        "locations",
        format!(
          "your plan runs a check from at most {} locations",
          limits.max_locations_per_check
        ),
      ));
    }
    refuse_unusable(&state.db, project, &locations, "locations", false).await?;
  }

  Ok(locations)
}

/// A tunnel of `project` a check of `kind` can go through, or a field
/// error naming why not.
pub(crate) async fn tunnel_in(state: &AppState, project: Uuid, tunnel: Uuid, kind: CheckKind) -> ApiResult<()> {
  if matches!(kind, CheckKind::Dns | CheckKind::Heartbeat) {
    return Err(ApiError::invalid(
      "tunnelId",
      format!("a {kind} check makes no connection a tunnel could carry"),
    ));
  }
  let found = sqlx::query!(
    "SELECT ephemeral FROM tunnels WHERE id = $1 AND project_id = $2 AND closed_at IS NULL",
    tunnel,
    project
  )
  .fetch_optional(&state.db)
  .await?;
  match found {
    Some(found) if found.ephemeral => Err(ApiError::invalid(
      "tunnelId",
      "an ephemeral tunnel lasts one run; pick a tunnel of the project",
    )),
    Some(_) => Ok(()),
    None => Err(ApiError::invalid("tunnelId", "unknown tunnel")),
  }
}

/// A tunnel the definition can go through: one of its project's that its
/// kind can use, and none for a browser that names a proxy of its own,
/// since a browser has one proxy and the tunnel's is it.
async fn tunnel_for_config(state: &AppState, project: Uuid, tunnel: Uuid, config: &CheckConfig) -> ApiResult<()> {
  tunnel_in(state, project, tunnel, config.kind()).await?;
  if matches!(config, CheckConfig::Browser(browser) if browser.context.proxy.is_some()) {
    return Err(ApiError::invalid(
      "config.context.proxy",
      "a check going through a tunnel sends its traffic there, not through a proxy of its own",
    ));
  }
  Ok(())
}

/// An environment of `project`, or a field error naming why not.
pub(crate) async fn environment_in(state: &AppState, project: Uuid, environment: Uuid) -> ApiResult<()> {
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM environments WHERE id = $1 AND project_id = $2) AS "e!""#,
    environment,
    project
  )
  .fetch_one(&state.db)
  .await?;
  if found {
    Ok(())
  } else {
    Err(ApiError::invalid("environmentId", "unknown environment"))
  }
}

/// Where a definition's names are looked up, and the values it brings.
pub(crate) struct References<'a> {
  pub project: Option<Uuid>,
  pub environment: Option<Uuid>,
  /// The check's own variables.
  pub variables: &'a BTreeMap<String, String>,
  /// A test's own values, which stand in for secrets.
  pub supplied: &'a [EnvOverride],
  /// Variables a deploy sets in the same transaction.
  pub declared: &'a std::collections::BTreeSet<String>,
}

/// Refuses secrets and variables the definition names but cannot read, a
/// secret in a performance check's page, and devices ferridriver does not
/// know: each would otherwise reach the run as a literal `{{NAME}}`, an
/// undefined variable, an unredacted trace or a failed launch.
pub(crate) async fn check_references(
  state: &AppState,
  org: Uuid,
  config: &CheckConfig,
  scope: &References<'_>,
) -> ApiResult<()> {
  if let CheckConfig::Browser(browser) = config
    && let Some(device) = &browser.context.device
    && !crate::api::editor::is_device(device)
  {
    return Err(ApiError::invalid(
      "config.context.device",
      format!("{device} is not a device ferridriver can emulate"),
    ));
  }
  let device = match config {
    CheckConfig::Accessibility(a11y) => a11y.device.as_deref(),
    CheckConfig::Audit(audit) => audit.device.as_deref(),
    CheckConfig::Heap(heap) => heap.device.as_deref(),
    _ => None,
  };
  if let Some(device) = device
    && !crate::api::editor::is_device(device)
  {
    return Err(ApiError::invalid(
      "config.device",
      format!("{device} is not a device ferridriver can emulate"),
    ));
  }
  crate::api::browser_files::check_named(state, scope.project, config).await?;
  let mut wanted = config.references();
  // A page load's trace keeps every URL as Chromium loaded it, where no
  // redaction reaches, so its page URL may use variables only.
  let page_url = match config {
    CheckConfig::Performance(perf) => Some(perf.url.as_str()),
    CheckConfig::Accessibility(a11y) => Some(a11y.url.as_str()),
    CheckConfig::Audit(audit) => Some(audit.url.as_str()),
    CheckConfig::Heap(heap) => Some(heap.url.as_str()),
    CheckConfig::Webmcp(webmcp) => Some(webmcp.url.as_str()),
    _ => None,
  };
  let in_page_url = |name: &str| page_url.is_some_and(|url| has_placeholder(url, name));
  let no_secret = |name: &str| {
    ApiError::invalid(
      "config.url",
      format!(
        "a page audit's URL cannot use secrets or test values, which its trace would show; make {name} a variable"
      ),
    )
  };
  if let Some(name) = wanted
    .iter()
    .find(|name| in_page_url(name) && scope.supplied.iter().any(|var| var.name == **name))
  {
    return Err(no_secret(name));
  }
  wanted.retain(|name| {
    !scope.supplied.iter().any(|var| var.name == *name)
      && !scope.variables.contains_key(name)
      && !scope.declared.contains(name)
  });
  if wanted.is_empty() {
    return Ok(());
  }
  let known = crate::api::variables::resolve(&state.db, org, scope.project, scope.environment).await?;
  if let Some(secret) = known
    .iter()
    .find(|value| value.secret && wanted.contains(&value.name) && in_page_url(&value.name))
  {
    return Err(no_secret(&secret.name));
  }
  let unknown: Vec<&String> = wanted
    .iter()
    .filter(|name| !known.iter().any(|value| value.name == **name))
    .collect();
  let Some(first) = unknown.first() else {
    return Ok(());
  };
  let list = unknown.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
  let message = if unknown.len() == 1 {
    format!("there is no variable named {list}; add it under Variables")
  } else {
    format!("there are no variables named {list}; add them under Variables")
  };
  Err(ApiError::invalid(secret_field(config, first), message))
}

/// Whether `text` contains a `{{name}}` placeholder (matching trimmed inner identifier).
fn has_placeholder(mut rest: &str, name: &str) -> bool {
  while let Some(start) = rest.find("{{") {
    let after = &rest[start + 2..];
    let Some(end) = after.find("}}") else { break };
    if after[..end].trim() == name {
      return true;
    }
    rest = &after[end + 2..];
  }
  false
}

/// The input field a secret reference was found in.
fn secret_field(config: &CheckConfig, name: &str) -> String {
  let placeholder = |text: &str| has_placeholder(text, name);
  let field = match config {
    CheckConfig::Multistep(multistep) => {
      let step = multistep
        .steps
        .iter()
        .position(|step| serde_json::to_string(&step.request).is_ok_and(|text| placeholder(&text)))
        .unwrap_or(0);
      return format!("config.steps.{step}");
    },
    CheckConfig::Http(http) if placeholder(&http.url) => "config.url",
    CheckConfig::Http(http)
      if http
        .headers
        .iter()
        .any(|h| placeholder(&h.value) || placeholder(&h.name)) =>
    {
      "config.headers"
    },
    CheckConfig::Http(_) => "config.body",
    CheckConfig::Browser(browser) if browser.script.contains(name) => "config.script",
    CheckConfig::Browser(_) => "config.context",
    CheckConfig::Performance(_) | CheckConfig::Accessibility(_) => "config.url",
    CheckConfig::Audit(audit) if placeholder(&audit.url) => "config.url",
    CheckConfig::Audit(_) => "config.extraHeaders",
    CheckConfig::Heap(heap) if placeholder(&heap.url) => "config.url",
    CheckConfig::Heap(heap) if heap.setup_script.as_deref().is_some_and(|s| s.contains(name)) => "config.setupScript",
    CheckConfig::Heap(_) => "config.actionScript",
    CheckConfig::Mcp(mcp) if placeholder(&mcp.url) => "config.url",
    CheckConfig::Mcp(mcp)
      if mcp
        .headers
        .iter()
        .any(|h| placeholder(&h.value) || placeholder(&h.name)) =>
    {
      "config.headers"
    },
    CheckConfig::Llm(llm) if placeholder(&llm.url) => "config.url",
    CheckConfig::Llm(llm)
      if llm
        .headers
        .iter()
        .any(|h| placeholder(&h.value) || placeholder(&h.name)) =>
    {
      "config.headers"
    },
    CheckConfig::Llm(_) => "config.prompt",
    CheckConfig::Webmcp(webmcp) if placeholder(&webmcp.url) => "config.url",
    CheckConfig::Webmcp(webmcp) if webmcp.setup_script.as_deref().is_some_and(|s| s.contains(name)) => {
      "config.setupScript"
    },
    CheckConfig::Mcp(_) | CheckConfig::Webmcp(_) => "config.toolCalls",
    CheckConfig::Tcp(tcp) if tcp.send.as_deref().is_some_and(placeholder) => "config.send",
    CheckConfig::Tcp(_) | CheckConfig::Ssl(_) => "config.host",
    CheckConfig::Dns(_) => "config.name",
    CheckConfig::Heartbeat(_) => "config",
  };
  field.to_owned()
}

/// When a newly scheduled location first runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstRun {
  /// At once: someone just saved this check and is watching for its result.
  Now,
  /// Within the next few seconds, so a deploy of many checks does not land
  /// on one tick.
  Spread,
}

/// Whose schedules [`hold_schedules`] locks.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Scheduled<'a> {
  Checks(&'a [Uuid]),
  Project(Uuid),
  Organization(Uuid),
  /// Every schedule of the checks that run at the location.
  Location(Uuid),
}

/// Locks the schedules a write may change, before anything else it locks.
/// The scheduler holds the schedules it claims while it inserts their
/// jobs, and each job's foreign keys read its check, project, organization
/// and location. A write holding one of those rows more strongly than a
/// key share (a check edited or deleted, a project deleted, an organization
/// renamed) that then waited on a claimed schedule would be waited on in
/// turn: Postgres breaks that cycle by failing one of them. Taken first,
/// the schedules give every such write the scheduler's own order, and the
/// scheduler, which skips locked schedules, never waits on one.
pub(crate) async fn hold_schedules(tx: &mut Transaction<'_, Postgres>, scope: Scheduled<'_>) -> sqlx::Result<()> {
  match scope {
    Scheduled::Checks(checks) => {
      sqlx::query!(
        "SELECT FROM schedules WHERE check_id = ANY($1) ORDER BY check_id, location_id FOR UPDATE",
        checks
      )
      .execute(&mut **tx)
      .await?
    },
    Scheduled::Project(project) => {
      sqlx::query!(
        "SELECT FROM schedules WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1)
         ORDER BY check_id, location_id FOR UPDATE",
        project
      )
      .execute(&mut **tx)
      .await?
    },
    Scheduled::Organization(org) => {
      sqlx::query!(
        "SELECT FROM schedules WHERE check_id IN (SELECT id FROM checks WHERE org_id = $1)
         ORDER BY check_id, location_id FOR UPDATE",
        org
      )
      .execute(&mut **tx)
      .await?
    },
    Scheduled::Location(location) => {
      sqlx::query!(
        "SELECT FROM schedules WHERE check_id IN (SELECT check_id FROM check_locations WHERE location_id = $1)
         ORDER BY check_id, location_id FOR UPDATE",
        location
      )
      .execute(&mut **tx)
      .await?
    },
  };
  Ok(())
}

/// Brings `schedules` and `heartbeat_deadlines` in line with the check: a
/// row per enabled location, removed when disabled or the location dropped.
pub(crate) async fn sync_schedules(
  tx: &mut Transaction<'_, Postgres>,
  check: Uuid,
  first_run: FirstRun,
) -> sqlx::Result<()> {
  let removed = sqlx::query!(
    r#"DELETE FROM schedules s USING checks c
       WHERE s.check_id = $1 AND c.id = s.check_id
         AND (NOT c.enabled OR c.kind = 'heartbeat'
              OR NOT EXISTS (SELECT 1 FROM check_locations cl WHERE cl.check_id = s.check_id AND cl.location_id = s.location_id))"#,
    check
  )
  .execute(&mut **tx)
  .await?
  .rows_affected();
  let jitter_ms = match first_run {
    FirstRun::Now => 0.0,
    FirstRun::Spread => f64::from(rand::rng().random_range(0..5_000_u32)),
  };
  let added = sqlx::query_scalar!(
    r#"INSERT INTO schedules (check_id, location_id, next_run_at)
       SELECT c.id, cl.location_id, now() + make_interval(secs => $2::float8 / 1000)
       FROM checks c JOIN check_locations cl ON cl.check_id = c.id
       WHERE c.id = $1 AND c.enabled AND c.kind <> 'heartbeat'
       ON CONFLICT DO NOTHING
       RETURNING location_id"#,
    check,
    jitter_ms,
  )
  .fetch_all(&mut **tx)
  .await?;
  if removed > 0 || !added.is_empty() {
    stagger(tx, check).await?;
  }
  for location in added {
    wake_location(&mut **tx, location).await?;
  }
  sqlx::query!(
    r#"INSERT INTO heartbeat_deadlines (check_id, deadline_at)
       SELECT id, now() + make_interval(secs => (config->>'periodSeconds')::int + coalesce((config->>'graceSeconds')::int, 0))
       FROM checks WHERE id = $1 AND kind = 'heartbeat' AND enabled
       ON CONFLICT (check_id) DO NOTHING"#,
    check
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "DELETE FROM heartbeat_deadlines d USING checks c WHERE d.check_id = $1 AND c.id = d.check_id AND NOT c.enabled",
    check
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Spaces a round-robin check's locations one interval apart, so each tick
/// runs one of them; the scheduler then moves each on by interval times the
/// location count. Parallel checks are left as they are.
async fn stagger(tx: &mut Transaction<'_, Postgres>, check: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    r#"UPDATE schedules s SET next_run_at = now() + make_interval(secs => (c.interval_seconds * (r.n - 1))::float8)
       FROM (SELECT location_id, row_number() OVER (ORDER BY location_id) AS n FROM schedules WHERE check_id = $1) r,
            checks c
       WHERE s.check_id = $1 AND s.location_id = r.location_id AND c.id = $1 AND c.run_strategy = 'round_robin'"#,
    check,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Refuses locations a check in `project` may not run at, holding them
/// until the transaction ends, so a grant narrowed at the same moment
/// either waits for this write or is seen by it.
pub(crate) async fn hold_usable(
  tx: &mut Transaction<'_, Postgres>,
  project: Uuid,
  locations: &[Uuid],
  field: &str,
) -> ApiResult<()> {
  let runners: Vec<Uuid> = locations
    .iter()
    .copied()
    .filter(|location| *location != CONTROL_PLANE_LOCATION)
    .collect();
  if runners.is_empty() {
    return Ok(());
  }
  sqlx::query!("SELECT id FROM locations WHERE id = ANY($1) FOR SHARE", &runners)
    .fetch_all(&mut **tx)
    .await?;
  refuse_unusable(&mut **tx, project, &runners, field, false).await
}

pub(crate) async fn set_locations(
  tx: &mut Transaction<'_, Postgres>,
  project: Uuid,
  check: Uuid,
  locations: &[Uuid],
) -> ApiResult<()> {
  hold_usable(tx, project, locations, "locations").await?;
  sqlx::query!(
    "DELETE FROM check_locations WHERE check_id = $1 AND NOT (location_id = ANY($2))",
    check,
    locations
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "INSERT INTO check_locations (check_id, location_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
    check,
    locations
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

async fn insert(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  key: Option<&str>,
  valid: &Validated,
  first_run: FirstRun,
) -> ApiResult<Uuid> {
  let kind = valid.config.kind();
  let ping_token = (kind == CheckKind::Heartbeat).then(|| crate::crypto::new_token("hb"));
  let id = sqlx::query_scalar!(
    r#"INSERT INTO checks (org_id, project_id, name, kind, config, enabled, interval_seconds, timeout_ms, retries,
                           degraded_ms, failure_threshold, recovery_threshold, tags, ping_token, key,
                           retry_delay_seconds, retry_backoff, location_quorum, run_strategy, severity, retry_elsewhere,
                           environment_id, variables, tunnel_id, runner_labels, reads)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23,
               $24, $25, $26)
       RETURNING id"#,
    org,
    valid.project,
    valid.name,
    kind.as_str(),
    valid.config.body(),
    valid.enabled,
    valid.interval,
    valid.timeout,
    valid.retries,
    valid.degraded,
    valid.failure_threshold,
    valid.recovery_threshold,
    &valid.tags,
    ping_token,
    key,
    i32::try_from(valid.policy.retry_delay_seconds).unwrap_or(0),
    valid.policy.retry_backoff.as_str(),
    i16::from(valid.policy.location_quorum),
    valid.policy.run_strategy.as_str(),
    valid.severity.as_str(),
    valid.policy.retry_elsewhere,
    valid.environment,
    json!(valid.variables),
    valid.tunnel,
    &valid.runner_labels,
    &valid.reads(),
  )
  .fetch_one(&mut **tx)
  .await?;
  set_locations(tx, valid.project, id, &valid.locations).await?;
  sync_schedules(tx, id, first_run).await?;
  Ok(id)
}

/// Writes the validated fields over the check's row; false when nothing differs.
async fn update_fields(
  tx: &mut Transaction<'_, Postgres>,
  id: Uuid,
  key: Option<&str>,
  valid: &Validated,
) -> sqlx::Result<bool> {
  Ok(
    sqlx::query_scalar!(
      r#"UPDATE checks SET name = $3, config = $4, enabled = $5, interval_seconds = $6, timeout_ms = $7,
         retries = $8, degraded_ms = $9, failure_threshold = $10, recovery_threshold = $11, tags = $12,
         key = coalesce($13, key), retry_delay_seconds = $14, retry_backoff = $15, location_quorum = $16,
         run_strategy = $17, severity = $18, retry_elsewhere = $19, environment_id = $20, variables = $21,
         tunnel_id = $22, runner_labels = $23, reads = $24, version = version + 1, updated_at = now()
       WHERE id = $1 AND project_id = $2
         AND (name, config, enabled, interval_seconds, timeout_ms, retries, degraded_ms,
              failure_threshold, recovery_threshold, tags, retry_delay_seconds, retry_backoff, location_quorum,
              run_strategy, severity, retry_elsewhere, environment_id, variables, tunnel_id, runner_labels)
             IS DISTINCT FROM ($3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $14, $15, $16, $17, $18, $19, $20, $21,
                               $22, $23)
       RETURNING id"#,
      id,
      valid.project,
      valid.name,
      valid.config.body(),
      valid.enabled,
      valid.interval,
      valid.timeout,
      valid.retries,
      valid.degraded,
      valid.failure_threshold,
      valid.recovery_threshold,
      &valid.tags,
      key,
      i32::try_from(valid.policy.retry_delay_seconds).unwrap_or(0),
      valid.policy.retry_backoff.as_str(),
      i16::from(valid.policy.location_quorum),
      valid.policy.run_strategy.as_str(),
      valid.severity.as_str(),
      valid.policy.retry_elsewhere,
      valid.environment,
      json!(valid.variables),
      valid.tunnel,
      &valid.runner_labels,
      &valid.reads(),
    )
    .fetch_optional(&mut **tx)
    .await?
    .is_some(),
  )
}

/// Inserts a check, or updates one of the caller's project in place.
/// Returns its id and whether anything changed, so a deploy of an
/// unchanged definition is a no-op that neither bumps the version nor
/// reschedules.
pub(crate) async fn store(
  tx: &mut Transaction<'_, Postgres>,
  access: &ProjectAccess,
  existing: Option<Uuid>,
  key: Option<&str>,
  valid: &Validated,
  first_run: FirstRun,
) -> ApiResult<(Uuid, bool)> {
  let org = access.org_id;
  access.allow(ProjectAction::ChecksEdit)?;
  if let Some(id) = existing {
    hold_schedules(tx, Scheduled::Checks(&[id])).await?;
  }
  let kind = valid.config.kind();
  // Checked again under the hold a variable's deletion waits on, so a check
  // never ends up reading a name deleted while it was being saved.
  crate::api::variables::hold(tx, org, false).await?;
  let mut reads = valid.config.references();
  reads.retain(|name| !valid.variables.contains_key(name));
  let missing = crate::api::variables::unresolved(tx, org, valid.project, valid.environment, &reads).await?;
  if let Some(first) = missing.first() {
    return Err(ApiError::invalid(
      secret_field(&valid.config, first),
      if missing.len() == 1 {
        format!("there is no variable named {first}; add it under Variables")
      } else {
        format!(
          "there are no variables named {}; add them under Variables",
          missing.join(", ")
        )
      },
    ));
  }
  let Some(id) = existing else {
    return Ok((insert(tx, org, key, valid, first_run).await?, true));
  };

  let previous = sqlx::query!(
    r#"SELECT kind, enabled, version, run_strategy,
              coalesce((SELECT array_agg(location_id ORDER BY location_id) FROM check_locations WHERE check_id = $1), '{}') AS "locations!"
       FROM checks WHERE id = $1 AND project_id = $2 FOR UPDATE"#,
    id,
    access.project_id
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  if let Some(expected) = valid.version
    && expected != previous.version
  {
    return Err(ApiError::Conflict(format!(
      "this check changed since you opened it (version {expected}, now {}); reload it to see the newer edit",
      previous.version
    )));
  }
  if previous.kind != kind.as_str() {
    return Err(ApiError::Unprocessable(
      "a check cannot change kind; create a new one".to_owned(),
    ));
  }
  let fields_changed = update_fields(tx, id, key, valid).await?;
  let locations_changed = previous.locations != valid.locations;
  if !fields_changed && !locations_changed {
    return Ok((id, false));
  }
  if locations_changed && !fields_changed {
    sqlx::query!(
      "UPDATE checks SET version = version + 1, updated_at = now() WHERE id = $1",
      id
    )
    .execute(&mut **tx)
    .await?;
  }
  set_locations(tx, valid.project, id, &valid.locations).await?;
  // Work already waiting needs what the check now asks for, so a label
  // dropped because no runner carried it lets that work run.
  let retargeted = sqlx::query_scalar!(
    "UPDATE jobs SET labels = $2 WHERE check_id = $1 AND status = 'queued' AND labels IS DISTINCT FROM $2
     RETURNING location_id",
    id,
    &valid.runner_labels,
  )
  .fetch_all(&mut **tx)
  .await?;
  for location in retargeted.into_iter().collect::<std::collections::BTreeSet<_>>() {
    wake_location(&mut **tx, location).await?;
  }
  if previous.run_strategy != valid.policy.run_strategy.as_str() {
    stagger(tx, id).await?;
  }
  // A shorter interval takes effect now rather than after the old one.
  sqlx::query!(
    "UPDATE schedules SET next_run_at = least(next_run_at, now() + make_interval(secs => $2)) WHERE check_id = $1",
    id,
    f64::from(valid.interval),
  )
  .execute(&mut **tx)
  .await?;
  sync_schedules(tx, id, first_run).await?;
  if valid.enabled && !previous.enabled && kind == CheckKind::Heartbeat {
    sqlx::query!(
      r#"UPDATE heartbeat_deadlines SET deadline_at = now() + make_interval(secs => (c.config->>'periodSeconds')::int)
         FROM checks c WHERE c.id = heartbeat_deadlines.check_id AND c.id = $1"#,
      id
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok((id, true))
}

/// Create a check.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks", tag = "checks", params(("org" = String, Path), ("project" = String, Path)),
  request_body = CheckInput, responses((status = 201, body = Check)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<CheckInput>,
) -> ApiResult<(StatusCode, Json<Check>)> {
  access.allow(ProjectAction::ChecksEdit)?;
  access.release_environment(input.environment_id)?;
  let valid = validate(&state, &access, input, None).await?;
  let mut tx = state.db.begin().await?;
  let (id, _) = store(&mut tx, &access, None, None, &valid, FirstRun::Now).await?;
  record_version(&mut tx, id, &access).await?;
  audit::record(
    &mut *tx,
    &access,
    "check.created",
    id,
    json!({ "name": valid.name, "kind": valid.kind() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::CheckUpdated,
    json!({ "checkId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(load(&state, access.project_id, id).await?)))
}

/// Replace a check.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = CheckInput, responses((status = 200, body = Check)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<CheckInput>,
) -> ApiResult<Json<Check>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  access.release_environment(input.environment_id)?;
  let valid = validate(&state, &access, input, Some(id)).await?;
  let mut tx = state.db.begin().await?;
  let (_, changed) = store(&mut tx, &access, Some(id), None, &valid, FirstRun::Now).await?;
  if changed {
    let delta = record_version(&mut tx, id, &access).await?;
    audit::record(
      &mut *tx,
      &access,
      "check.updated",
      id,
      json!({ "name": valid.name, "changes": delta }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(access.project_id),
      EventKind::CheckUpdated,
      json!({ "checkId": id }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(load(&state, access.project_id, id).await?))
}

/// Delete a check.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 204), (status = 409, description = "A status page component shows it")))]
async fn delete(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  let mut tx = state.db.begin().await?;
  hold_schedules(&mut tx, Scheduled::Checks(&[id])).await?;
  crate::api::status::components::refuse_shown(&mut tx, access.project_id, &[id]).await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM checks WHERE id = $1 AND project_id = $2 RETURNING name",
    id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  sqlx::query!("DELETE FROM runs WHERE check_id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "check.deleted", id, json!({ "name": name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::CheckUpdated,
    json!({ "checkId": id, "deleted": true }),
  )
  .await?;
  tx.commit().await?;
  let storage = state.storage.clone();
  let prefix = format!("orgs/{}/checks/{id}", access.org_id);
  tokio::spawn(async move {
    if let Err(error) = storage.delete_prefix(&prefix).await {
      tracing::warn!(%error, prefix, "deleting a check's artifacts failed");
    }
  });
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct RunNow {
  /// Defaults to every location of the check.
  pub locations: Option<Vec<Uuid>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Queued {
  pub jobs: Vec<Uuid>,
}

/// Run a check now.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/run", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = RunNow, responses((status = 202, body = Queued)))]
async fn run_now(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  body: Option<Json<RunNow>>,
) -> ApiResult<(StatusCode, Json<Queued>)> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksRun)?;
  let wanted = body.and_then(|Json(body)| body.locations);
  let mut tx = state.db.begin().await?;
  let kind = sqlx::query_scalar!(
    "SELECT kind FROM checks WHERE id = $1 AND project_id = $2",
    id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  if kind == CheckKind::Heartbeat.as_str() {
    return Err(ApiError::Unprocessable(
      "heartbeat checks run when their job pings them".to_owned(),
    ));
  }
  let at: Vec<Uuid> = sqlx::query_scalar!("SELECT location_id FROM check_locations WHERE check_id = $1", id)
    .fetch_all(&mut *tx)
    .await?;
  refuse_unusable(&mut *tx, access.project_id, &at, "locations", false).await?;
  if let Some(wanted) = &wanted {
    refuse_unusable(&mut *tx, access.project_id, wanted, "locations", true).await?;
  }
  // Run from all its locations, a check skips the paused ones; it is
  // refused only when every one of them is paused.
  let jobs = sqlx::query!(
    r#"INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, created_by)
       SELECT $1, $5, $2, cl.location_id, 'run', 'manual', $4
       FROM check_locations cl JOIN locations l ON l.id = cl.location_id
       WHERE cl.check_id = $2 AND ($3::uuid[] IS NULL OR cl.location_id = ANY($3)) AND l.paused_at IS NULL
       RETURNING id, location_id, browser IS NOT NULL AS "browser!""#,
    access.org_id,
    id,
    wanted.as_deref(),
    access.actor.user_id(),
    access.project_id,
  )
  .fetch_all(&mut *tx)
  .await?;
  crate::billing::meter::admit_queued(
    &state,
    access.org_id,
    jobs.iter().map(|job| (job.location_id, job.browser)),
  )
  .await?;
  if jobs.is_empty() {
    refuse_paused(&mut *tx, &at).await?;
  }
  for job in &jobs {
    wake_location(&mut *tx, job.location_id).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "check.run",
    id,
    json!({ "locations": jobs.iter().map(|job| job.location_id).collect::<Vec<_>>() }),
  )
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::ACCEPTED,
    Json(Queued {
      jobs: jobs.into_iter().map(|job| job.id).collect(),
    }),
  ))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct Mute {
  /// `null` unmutes.
  pub until: Option<DateTime<Utc>>,
  /// Why, shown on the check while it is muted: a known flaky dependency,
  /// a migration, who is fixing it.
  #[serde(default)]
  pub reason: Option<String>,
}

/// Mute a check.
///
/// Silences notifications; the check keeps running and recording.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/mute", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = Mute, responses((status = 204)))]
async fn mute(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(body): Json<Mute>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  let mut tx = state.db.begin().await?;
  let reason = mute_reason(body.reason.as_deref())?;
  let muted = body.until.is_some();
  let updated = sqlx::query!(
    "UPDATE checks SET muted_until = $3, mute_reason = $4, muted_by_user = $5, muted_by_key = $6
     WHERE id = $1 AND project_id = $2",
    id,
    access.project_id,
    body.until,
    reason.filter(|_| muted),
    access.actor.user_id().filter(|_| muted),
    access.actor.key_id().filter(|_| muted),
  )
  .execute(&mut *tx)
  .await?;
  if updated.rows_affected() == 0 {
    return Err(ApiError::NotFound("check"));
  }
  audit::record(
    &mut *tx,
    &access,
    "check.muted",
    id,
    json!({ "until": body.until, "reason": reason }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::CheckUpdated,
    json!({ "checkId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// A mute's reason, trimmed; blank is none.
pub(crate) fn mute_reason(reason: Option<&str>) -> ApiResult<Option<&str>> {
  let reason = reason.map(str::trim).filter(|r| !r.is_empty());
  if reason.is_some_and(|r| r.chars().count() > 280) {
    return Err(ApiError::invalid("reason", "keep the reason under 280 characters"));
  }
  Ok(reason)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestRequest {
  #[serde(flatten)]
  pub config: CheckConfig,
  pub location_id: Uuid,
  pub timeout_ms: Option<u32>,
  /// Resolves secrets and variables as those of the project's checks
  /// running in this environment would.
  #[serde(default)]
  pub environment_id: Option<Uuid>,
  /// Variable values as a saved check's own, over every scope's. Shown in
  /// the result as they are.
  #[serde(default)]
  pub variables: BTreeMap<String, String>,
  /// Values for `{{NAME}}` and `process.env.NAME` in this test only, over
  /// any secret of the same name. They are kept encrypted on the job until
  /// it ends and redacted from its report like secrets.
  #[serde(default)]
  pub env: Vec<EnvOverride>,
  /// One of the project's tunnels for the test's connections to leave
  /// through, as a saved check's would.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
  /// Labels a runner must carry to run the test, as a saved check's.
  #[serde(default)]
  pub runner_labels: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize, utoipa::ToSchema)]
pub struct EnvOverride {
  pub name: String,
  pub value: String,
}

impl std::fmt::Debug for EnvOverride {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EnvOverride")
      .field("name", &self.name)
      .field("value", &"<redacted>")
      .finish()
  }
}

const MAX_ENV_OVERRIDES: usize = 50;
const MAX_ENV_VALUE_BYTES: usize = 16 * 1024;

fn validate_env(env: &[EnvOverride]) -> ApiResult<()> {
  if env.len() > MAX_ENV_OVERRIDES {
    return Err(ApiError::invalid("env", format!("at most {MAX_ENV_OVERRIDES} values")));
  }
  for (index, var) in env.iter().enumerate() {
    let mut chars = var.name.chars();
    let identifier = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
      && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !identifier || env[..index].iter().any(|other| other.name == var.name) {
      return Err(ApiError::invalid(
        "env",
        format!("{} must be a name like API_TOKEN, given once", var.name),
      ));
    }
    if ferricheck_core::protocol::reserved_env_name(&var.name) {
      return Err(crate::api::variables::reserved("env", &var.name));
    }
    if var.value.len() > MAX_ENV_VALUE_BYTES {
      return Err(ApiError::invalid(
        "env",
        format!("the value of {} is larger than {MAX_ENV_VALUE_BYTES} bytes", var.name),
      ));
    }
  }
  Ok(())
}

/// Test a check without saving it.
///
/// Runs a definition once without saving it; poll the job for its result.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/test", tag = "checks", params(("org" = String, Path), ("project" = String, Path)),
  request_body = TestRequest, responses((status = 202, body = crate::api::types::Created)))]
async fn test_config(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(mut body): Json<TestRequest>,
) -> ApiResult<(StatusCode, Json<crate::api::types::Created>)> {
  access.allow(ProjectAction::ChecksEdit)?;
  body.config.validate()?;
  validate_env(&body.env)?;
  crate::api::variables::validate_values("variables", &body.variables)?;
  if let Some(environment) = body.environment_id {
    environment_in(&state, access.project_id, environment).await?;
  }
  access.release_environment(body.environment_id)?;
  if let Some(tunnel) = body.tunnel_id {
    tunnel_in(&state, access.project_id, tunnel, body.config.kind()).await?;
  }
  let scope = References {
    project: Some(access.project_id),
    environment: body.environment_id,
    variables: &body.variables,
    supplied: &body.env,
    declared: &std::collections::BTreeSet::new(),
  };
  check_references(&state, access.org_id, &body.config, &scope).await?;
  let labels = crate::api::suites::labels_of("runnerLabels", std::mem::take(&mut body.runner_labels))?;
  if body.config.kind() == CheckKind::Heartbeat {
    return Err(ApiError::Unprocessable(
      "heartbeat checks cannot be tested this way; ping their URL".to_owned(),
    ));
  }
  let id = enqueue_trial(
    &state,
    access.org_id,
    Trial {
      location: body.location_id,
      config: &body.config,
      timeout_ms: body.timeout_ms,
      project: access.project_id,
      environment: body.environment_id,
      variables: body.variables,
      user: access.actor.user_id(),
      env: body.env,
      audit: Some(&access),
      tunnel: body.tunnel_id,
      labels,
    },
  )
  .await?;
  Ok((StatusCode::ACCEPTED, Json(crate::api::types::Created { id })))
}

pub struct Trial<'a> {
  pub location: Uuid,
  pub config: &'a CheckConfig,
  pub timeout_ms: Option<u32>,
  pub project: Uuid,
  pub environment: Option<Uuid>,
  pub variables: BTreeMap<String, String>,
  pub user: Option<Uuid>,
  pub env: Vec<EnvOverride>,
  /// Records the test in the audit log as this caller's.
  pub audit: Option<&'a ProjectAccess>,
  /// The tunnel its connections leave through, checked by the caller.
  pub tunnel: Option<Uuid>,
  /// Labels the runner that takes it must carry, checked by the caller.
  pub labels: Vec<String>,
}

/// The key of a trial job's payload holding its sealed `env` overrides,
/// removed once the job ends.
pub const TRIAL_ENV: &str = "env";

/// The overrides a trial job's payload carries, opened.
pub async fn trial_env(state: &AppState, org: Uuid, payload: &Value) -> anyhow::Result<Vec<EnvOverride>> {
  let Some(sealed) = payload[TRIAL_ENV].as_str() else {
    return Ok(Vec::new());
  };
  let sealed = base64::engine::general_purpose::STANDARD.decode(sealed)?;
  state
    .keys
    .open_json(org, crate::crypto::Purpose::TrialEnv, &sealed)
    .await
}

/// Queues a one-off job carrying its own definition (`kind = trial`).
pub async fn enqueue_trial(state: &AppState, org: Uuid, trial: Trial<'_>) -> ApiResult<Uuid> {
  let Trial {
    location,
    config,
    timeout_ms,
    project,
    environment,
    variables,
    user,
    env,
    audit,
    tunnel,
    labels,
  } = trial;
  refuse_unusable(&state.db, project, &[location], "locationId", true).await?;
  if config.kind().uses_browser() {
    crate::billing::meter::admit_browser(state, org, location).await?;
  }
  let default_timeout = if config.kind().uses_browser() { 60_000 } else { 10_000 };
  let mut payload = json!({
    "config": config,
    "timeoutMs": timeout_ms.unwrap_or(default_timeout).clamp(1_000, 300_000),
    "environmentId": environment,
    "variables": variables,
    "tunnelId": tunnel,
  });
  if !env.is_empty() {
    let sealed = state
      .keys
      .seal_json(org, crate::crypto::Purpose::TrialEnv, &env)
      .await?;
    payload[TRIAL_ENV] = Value::String(base64::engine::general_purpose::STANDARD.encode(sealed));
  }
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    r#"INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, created_by, labels)
       VALUES ($1, $6, $2, 'trial', 'manual', $3, $4, $5) RETURNING id"#,
    org,
    location,
    payload,
    user,
    &labels,
    project,
  )
  .fetch_one(&mut *tx)
  .await?;
  wake_location(&mut *tx, location).await?;
  if let Some(access) = audit {
    let names: Vec<&str> = env.iter().map(|var| var.name.as_str()).collect();
    audit::record(
      &mut *tx,
      access,
      "check.tested",
      id,
      json!({ "kind": config.kind(), "locationId": location, "environmentId": environment, "env": names }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(id)
}
