//! Dashboards read the hourly rollup and the current state, never raw runs.

use axum::extract::State;
use chrono::{DateTime, Duration, DurationRound, Utc};
use ferricheck_core::stats::{BUCKETS, quantile};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::types::{Cursor, Page};
use crate::auth::{OrgAccess, ProjectAccess, reached_project};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::plans::Limits;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(check_stats))
    .routes(routes!(check_metrics))
    .routes(routes!(vitals))
    .routes(routes!(check_history))
    .routes(routes!(overview))
    .routes(routes!(usage))
}

#[derive(Debug, Clone, Copy, Default, Deserialize, utoipa::ToSchema)]
pub enum StatsWindow {
  #[serde(rename = "24h")]
  #[default]
  Day,
  #[serde(rename = "7d")]
  Week,
  #[serde(rename = "30d")]
  Month,
  #[serde(rename = "90d")]
  Quarter,
}

impl StatsWindow {
  const fn span(self) -> Duration {
    match self {
      Self::Day => Duration::hours(24),
      Self::Week => Duration::days(7),
      Self::Month => Duration::days(30),
      Self::Quarter => Duration::days(90),
    }
  }

  /// Hourly points up to a week, daily beyond.
  const fn step(self) -> Duration {
    match self {
      Self::Day | Self::Week => Duration::hours(1),
      Self::Month | Self::Quarter => Duration::days(1),
    }
  }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WindowQuery {
  /// `24h`, `7d`, `30d` or `90d`.
  #[serde(default)]
  #[param(value_type = Option<String>)]
  pub window: StatsWindow,
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Aggregate {
  pub runs: i64,
  pub failures: i64,
  pub degraded: i64,
  /// Runs that passed only on a retry after a failed attempt.
  pub flaky: i64,
  /// Percent of runs that did not fail; `null` with no runs.
  pub uptime: Option<f64>,
  /// Percent of runs that were flaky; `null` with no runs.
  pub flake_rate: Option<f64>,
  pub avg_ms: Option<f64>,
  pub p50_ms: Option<f64>,
  pub p95_ms: Option<f64>,
  pub p99_ms: Option<f64>,
}

/// One hour of one location's rollup.
struct HourRow {
  runs: i32,
  failures: i32,
  degraded: i32,
  flaky: i32,
  duration_sum: i64,
  histogram: Vec<i32>,
}

#[derive(Default)]
struct Accumulator {
  runs: i64,
  failures: i64,
  degraded: i64,
  flaky: i64,
  duration_sum: i64,
  histogram: [u32; BUCKETS],
}

impl Accumulator {
  fn add(&mut self, row: &HourRow) {
    let HourRow {
      runs,
      failures,
      degraded,
      flaky,
      duration_sum,
      ref histogram,
    } = *row;
    self.runs += i64::from(runs);
    self.failures += i64::from(failures);
    self.degraded += i64::from(degraded);
    self.flaky += i64::from(flaky);
    self.duration_sum += duration_sum;
    for (slot, &count) in self.histogram.iter_mut().zip(histogram) {
      *slot = slot.saturating_add(u32::try_from(count).unwrap_or(0));
    }
  }

  fn finish(&self) -> Aggregate {
    let runs = u32::try_from(self.runs).unwrap_or(u32::MAX);
    let failures = u32::try_from(self.failures).unwrap_or(u32::MAX);
    let sum = u32::try_from(self.duration_sum / self.runs.max(1)).unwrap_or(u32::MAX);
    let flaky = u32::try_from(self.flaky).unwrap_or(u32::MAX);
    Aggregate {
      runs: self.runs,
      failures: self.failures,
      degraded: self.degraded,
      flaky: self.flaky,
      uptime: (runs > 0).then(|| 100.0 * f64::from(runs - failures.min(runs)) / f64::from(runs)),
      flake_rate: (runs > 0).then(|| 100.0 * f64::from(flaky.min(runs)) / f64::from(runs)),
      avg_ms: (runs > 0).then(|| f64::from(sum)),
      p50_ms: quantile(&self.histogram, 0.5),
      p95_ms: quantile(&self.histogram, 0.95),
      p99_ms: quantile(&self.histogram, 0.99),
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationStats {
  pub location_id: Uuid,
  #[serde(flatten)]
  pub stats: Aggregate,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Point {
  pub at: DateTime<Utc>,
  #[serde(flatten)]
  pub stats: Aggregate,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckStats {
  pub total: Aggregate,
  pub locations: Vec<LocationStats>,
  pub series: Vec<Point>,
}

/// One name a check's script records with `check.metric`, over a window.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetricHistory {
  pub name: String,
  /// The unit last recorded with the name.
  pub unit: Option<String>,
  pub samples: u32,
  pub mean: f64,
  pub min: f64,
  pub max: f64,
  /// Hourly up to a week, daily beyond, oldest first.
  pub series: Vec<MetricPoint>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetricPoint {
  pub at: DateTime<Utc>,
  pub samples: u32,
  pub mean: f64,
  pub min: f64,
  pub max: f64,
}

#[derive(Debug, Default)]
struct MetricAccumulator {
  samples: u32,
  total: f64,
  min: f64,
  max: f64,
}

impl MetricAccumulator {
  fn add(&mut self, samples: i32, total: f64, min: f64, max: f64) {
    if self.samples == 0 {
      self.min = min;
      self.max = max;
    } else {
      self.min = self.min.min(min);
      self.max = self.max.max(max);
    }
    self.samples = self.samples.saturating_add(u32::try_from(samples).unwrap_or(0));
    self.total += total;
  }

  fn mean(&self) -> f64 {
    if self.samples == 0 {
      0.0
    } else {
      self.total / f64::from(self.samples)
    }
  }
}

/// Get a check's script metrics.
///
/// What a browser check's script recorded with `check.metric`, every
/// location together, from the hourly rollup.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/metrics", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), WindowQuery), responses((status = 200, body = Page<MetricHistory>)))]
async fn check_metrics(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<WindowQuery>,
) -> ApiResult<Json<Page<MetricHistory>>> {
  let (_, _, id) = path;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  let window = query.window;
  let since = (Utc::now() - window.span())
    .duration_trunc(Duration::hours(1))
    .unwrap_or_else(|_| Utc::now() - window.span());
  let rows = sqlx::query!(
    "SELECT name, unit, hour, samples, total, minimum, maximum
     FROM check_metrics_hourly WHERE check_id = $1 AND hour >= $2 ORDER BY name, hour",
    id,
    since,
  )
  .fetch_all(&state.db)
  .await?;
  let mut gathered: Vec<Gathered> = Vec::new();
  for row in rows {
    if gathered.last().is_none_or(|metric| metric.name != row.name) {
      gathered.push(Gathered {
        name: row.name.clone(),
        unit: None,
        total: MetricAccumulator::default(),
        points: Vec::new(),
      });
    }
    let Some(metric) = gathered.last_mut() else {
      continue;
    };
    if row.unit.is_some() {
      metric.unit = row.unit;
    }
    metric.total.add(row.samples, row.total, row.minimum, row.maximum);
    let at = row.hour.duration_trunc(window.step()).unwrap_or(row.hour);
    if metric.points.last().is_none_or(|(last, _)| *last != at) {
      metric.points.push((at, MetricAccumulator::default()));
    }
    if let Some((_, point)) = metric.points.last_mut() {
      point.add(row.samples, row.total, row.minimum, row.maximum);
    }
  }
  Ok(Json(Page::all(
    gathered
      .into_iter()
      .map(|metric| MetricHistory {
        name: metric.name,
        unit: metric.unit,
        samples: metric.total.samples,
        mean: metric.total.mean(),
        min: metric.total.min,
        max: metric.total.max,
        series: metric
          .points
          .into_iter()
          .map(|(at, point)| MetricPoint {
            at,
            samples: point.samples,
            mean: point.mean(),
            min: point.min,
            max: point.max,
          })
          .collect(),
      })
      .collect(),
  )))
}

/// One name's rows, as they are read.
struct Gathered {
  name: String,
  unit: Option<String>,
  total: MetricAccumulator,
  points: Vec<(DateTime<Utc>, MetricAccumulator)>,
}

/// Get a check's statistics.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/stats", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), WindowQuery), responses((status = 200, body = CheckStats)))]
async fn check_stats(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<WindowQuery>,
) -> ApiResult<Json<CheckStats>> {
  let (_, _, id) = path;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  let window = query.window;
  let since = (Utc::now() - window.span())
    .duration_trunc(Duration::hours(1))
    .unwrap_or_else(|_| Utc::now() - window.span());
  let rows = sqlx::query!(
    "SELECT location_id, hour, runs, failures, degraded, flaky, duration_sum, histogram
     FROM check_stats_hourly WHERE check_id = $1 AND hour >= $2 ORDER BY hour",
    id,
    since,
  )
  .fetch_all(&state.db)
  .await?;

  let mut total = Accumulator::default();
  let mut locations: FxHashMap<Uuid, Accumulator> = FxHashMap::default();
  let mut series: Vec<(DateTime<Utc>, Accumulator)> = Vec::new();
  for row in rows {
    let hour = HourRow {
      runs: row.runs,
      failures: row.failures,
      degraded: row.degraded,
      flaky: row.flaky,
      duration_sum: row.duration_sum,
      histogram: row.histogram,
    };
    total.add(&hour);
    locations.entry(row.location_id).or_default().add(&hour);
    let at = row.hour.duration_trunc(window.step()).unwrap_or(row.hour);
    if series.last().is_none_or(|(last, _)| *last != at) {
      series.push((at, Accumulator::default()));
    }
    if let Some((_, point)) = series.last_mut() {
      point.add(&hour);
    }
  }
  let mut locations: Vec<LocationStats> = locations
    .into_iter()
    .map(|(location_id, acc)| LocationStats {
      location_id,
      stats: acc.finish(),
    })
    .collect();
  locations.sort_by_key(|l| l.location_id);
  Ok(Json(CheckStats {
    total: total.finish(),
    locations,
    series: series
      .into_iter()
      .map(|(at, acc)| Point {
        at,
        stats: acc.finish(),
      })
      .collect(),
  }))
}

/// One hour of a check's history.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryHour {
  /// The hour's start.
  pub hour: DateTime<Utc>,
  /// Its judged runs, failures, uptime and latency, every location
  /// together or the one asked for.
  #[serde(flatten)]
  pub stats: Aggregate,
  /// Runs not judged: attempts a retry judged, and runs ferricheck could
  /// not run.
  pub not_judged: i64,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct HistoryFilter {
  /// Only this location's runs.
  pub location: Option<Uuid>,
}

/// Get a check's hourly history.
///
/// The check's runs hour by hour, newest first, from its hourly rollups,
/// which are kept for the organization's run retention. Without `before`
/// it starts where every run's full row is no longer kept, so it carries on
/// from the check's runs; page back with `before` set to the `nextCursor`
/// answered.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/history", tag = "runs",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Cursor, HistoryFilter),
  responses((status = 200, body = Page<HistoryHour>)))]
async fn check_history(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<HistoryFilter>,
) -> ApiResult<Json<Page<HistoryHour>>> {
  let (_, _, id) = path;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  let detailed = Utc::now() - Duration::days(i64::from(state.config.detail_days()));
  let before = cursor
    .before
    .map_or(detailed, crate::engine::history::uuid_time)
    .duration_trunc(Duration::hours(1))
    .unwrap_or(detailed);
  let limit = cursor.limit();
  let rows = sqlx::query!(
    r#"WITH judged AS (
         SELECT hour, sum(runs)::int AS runs, sum(failures)::int AS failures, sum(degraded)::int AS degraded,
                sum(flaky)::int AS flaky, sum(duration_sum)::bigint AS duration_sum, histogram_sum(histogram) AS histogram
         FROM check_stats_hourly WHERE check_id = $1 AND hour < $2 AND ($3::uuid IS NULL OR location_id = $3)
         GROUP BY hour ORDER BY hour DESC LIMIT $4
       ),
       unjudged AS (
         SELECT hour, sum(runs)::bigint AS runs FROM check_unjudged_hourly
         WHERE check_id = $1 AND hour < $2 AND ($3::uuid IS NULL OR location_id = $3)
         GROUP BY hour ORDER BY hour DESC LIMIT $4
       )
       SELECT coalesce(j.hour, u.hour) AS "hour!", coalesce(j.runs, 0) AS "runs!",
              coalesce(j.failures, 0) AS "failures!", coalesce(j.degraded, 0) AS "degraded!",
              coalesce(j.flaky, 0) AS "flaky!", coalesce(j.duration_sum, 0) AS "duration_sum!",
              coalesce(j.histogram, '{}') AS "histogram!", coalesce(u.runs, 0) AS "not_judged!"
       FROM judged j FULL JOIN unjudged u ON u.hour = j.hour
       ORDER BY 1 DESC LIMIT $4"#,
    id,
    before,
    filter.location,
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  let hours = rows
    .into_iter()
    .map(|row| {
      let mut hour = Accumulator::default();
      hour.add(&HourRow {
        runs: row.runs,
        failures: row.failures,
        degraded: row.degraded,
        flaky: row.flaky,
        duration_sum: row.duration_sum,
        histogram: row.histogram,
      });
      HistoryHour {
        hour: row.hour,
        stats: hour.finish(),
        not_judged: row.not_judged,
      }
    })
    .collect();
  Ok(Json(Page::from_overfetch(hours, limit, |hour| {
    crate::engine::history::uuid_floor(hour.hour)
  })))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VitalsPoint {
  /// The run, for a point that is one; absent for an hour past the detail
  /// term, whose values are the means of its runs.
  pub run_id: Option<Uuid>,
  pub at: DateTime<Utc>,
  pub location_id: Option<Uuid>,
  /// The run's status; absent for an hour.
  pub status: Option<String>,
  /// The runs the point stands for: one, or an hour's.
  pub runs: i32,
  pub vitals: ferricheck_core::protocol::WebVitals,
}

/// Get a check's Web Vitals.
///
/// Web Vitals from each performance run in the window, oldest first: one
/// point a run while every run is kept, one point an hour and location
/// before that, with the means of its runs.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/vitals", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), WindowQuery), responses((status = 200, body = Page<VitalsPoint>)))]
async fn vitals(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<WindowQuery>,
) -> ApiResult<Json<Page<VitalsPoint>>> {
  let (_, _, id) = path;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  let now = Utc::now();
  let since = now - query.window.span();
  // Past the detail term only kept runs remain, so hours come from the
  // rollup; once the rollup holds the runs from before it.
  let detailed = (now - Duration::days(i64::from(state.config.detail_days())))
    .duration_trunc(Duration::hours(1))
    .unwrap_or(since);
  let hourly = since < detailed && crate::engine::history::backfilled(&state.db).await?;
  let mut points = Vec::new();
  if hourly {
    let hours = sqlx::query!(
      r#"SELECT hour, location_id, samples, lcp_samples, lcp_sum, fcp_samples, fcp_sum, cls_samples, cls_sum,
                ttfb_samples, ttfb_sum, load_samples, load_sum, requests_sum, transfer_sum
         FROM check_vitals_hourly WHERE check_id = $1 AND hour >= $2 AND hour < $3 ORDER BY hour, location_id"#,
      id,
      since.duration_trunc(Duration::hours(1)).unwrap_or(since),
      detailed,
    )
    .fetch_all(&state.db)
    .await?;
    let mean = |samples: i32, sum: f64| (samples > 0).then(|| sum / f64::from(samples));
    let per_run = |sum: i64, samples: i32| u32::try_from(sum / i64::from(samples.max(1))).unwrap_or(u32::MAX);
    points.extend(hours.into_iter().map(|hour| VitalsPoint {
      run_id: None,
      at: hour.hour,
      location_id: Some(hour.location_id),
      status: None,
      runs: hour.samples,
      vitals: ferricheck_core::protocol::WebVitals {
        lcp_ms: mean(hour.lcp_samples, hour.lcp_sum),
        fcp_ms: mean(hour.fcp_samples, hour.fcp_sum),
        cls: mean(hour.cls_samples, hour.cls_sum),
        ttfb_ms: mean(hour.ttfb_samples, hour.ttfb_sum),
        load_ms: mean(hour.load_samples, hour.load_sum),
        requests: per_run(hour.requests_sum, hour.samples),
        transfer_bytes: per_run(hour.transfer_sum, hour.samples),
        ..Default::default()
      },
    }));
  }
  let rows = sqlx::query!(
    r#"SELECT r.id, r.started_at, r.location_id, r.status, r.detail->'webVitals' AS "vitals!"
       FROM runs r JOIN checks c ON c.id = r.check_id
       WHERE r.check_id = $1 AND c.project_id = $2 AND r.id >= uuid_floor($3::timestamptz - interval '1 day')
         AND r.started_at >= $3 AND r.detail ? 'webVitals'
       ORDER BY r.id LIMIT 2000"#,
    id,
    access.project_id,
    if hourly { detailed } else { since },
  )
  .fetch_all(&state.db)
  .await?;
  points.extend(rows.into_iter().filter_map(|row| {
    Some(VitalsPoint {
      run_id: Some(row.id),
      at: row.started_at,
      location_id: row.location_id,
      status: Some(row.status),
      runs: 1,
      vitals: serde_json::from_value(row.vitals).ok()?,
    })
  }));
  Ok(Json(Page::all(points)))
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusCounts {
  pub total: i64,
  pub passing: i64,
  pub degraded: i64,
  pub failing: i64,
  pub paused: i64,
  pub pending: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentBrief {
  pub id: Uuid,
  pub check_id: Option<Uuid>,
  /// The check's name, while the check exists.
  pub check_name: Option<String>,
  pub project_slug: String,
  pub title: String,
  pub status: String,
  pub opened_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
  pub checks: StatusCounts,
  pub open_incidents: i64,
  pub last_24h: Aggregate,
  pub last_7d: Aggregate,
  pub recent_incidents: Vec<IncidentBrief>,
  /// Runs per hour over the last day.
  pub series: Vec<Point>,
  /// Suite runs on each project's default branch over the last 30 days.
  pub suite_runs: SuiteRunCounts,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunCounts {
  /// Runs that reached a verdict, passed or failed.
  pub finished: i64,
  pub passed: i64,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct OverviewQuery {
  /// One project's, by slug or id; without it, every project the caller
  /// reaches.
  pub project: Option<String>,
}

/// Get the overview.
///
/// Checks, runs and incidents across the projects the caller reaches, or
/// in one of them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/overview", tag = "checks", params(("org" = String, Path), OverviewQuery),
  responses((status = 200, body = Overview)))]
async fn overview(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(query): Query<OverviewQuery>,
) -> ApiResult<Json<Overview>> {
  let only = reached_project(&state, &access, query.project.as_deref())
    .await?
    .map(|project| vec![project]);
  let projects = only.as_deref().or(access.reachable());
  let counts = sqlx::query!(
    r#"WITH per_check AS (
         SELECT c.enabled,
                bool_or(s.status IN ('failed', 'error')) AS failing,
                bool_or(s.status = 'degraded') AS degraded,
                count(s.check_id) AS states
         FROM checks c LEFT JOIN check_state s ON s.check_id = c.id
         WHERE c.org_id = $1 AND ($2::uuid[] IS NULL OR c.project_id = ANY($2)) GROUP BY c.id
       )
       SELECT count(*) AS "total!",
              count(*) FILTER (WHERE NOT enabled) AS "paused!",
              count(*) FILTER (WHERE enabled AND failing) AS "failing!",
              count(*) FILTER (WHERE enabled AND NOT coalesce(failing, false) AND degraded) AS "degraded!",
              count(*) FILTER (WHERE enabled AND states = 0) AS "pending!"
       FROM per_check"#,
    access.org_id,
    projects,
  )
  .fetch_one(&state.db)
  .await?;
  let checks = StatusCounts {
    total: counts.total,
    passing: counts.total - counts.paused - counts.failing - counts.degraded - counts.pending,
    degraded: counts.degraded,
    failing: counts.failing,
    paused: counts.paused,
    pending: counts.pending,
  };
  let rows = sqlx::query!(
    r#"SELECT h.hour, sum(h.runs)::int AS "runs!", sum(h.failures)::int AS "failures!", sum(h.degraded)::int AS "degraded!",
              sum(h.flaky)::int AS "flaky!", sum(h.duration_sum)::bigint AS "duration_sum!",
              histogram_sum(h.histogram) AS "histogram!"
       FROM check_stats_hourly h JOIN checks c ON c.id = h.check_id
       WHERE c.org_id = $1 AND h.hour >= date_trunc('hour', now() - interval '7 days')
         AND ($2::uuid[] IS NULL OR c.project_id = ANY($2))
       GROUP BY h.hour ORDER BY h.hour"#,
    access.org_id,
    projects,
  )
  .fetch_all(&state.db)
  .await?;
  let day_start = Utc::now() - Duration::hours(24);
  let (mut week, mut day) = (Accumulator::default(), Accumulator::default());
  let mut series: Vec<(DateTime<Utc>, Accumulator)> = Vec::new();
  for row in rows {
    let hour = HourRow {
      runs: row.runs,
      failures: row.failures,
      degraded: row.degraded,
      flaky: row.flaky,
      duration_sum: row.duration_sum,
      histogram: row.histogram,
    };
    week.add(&hour);
    if row.hour >= day_start.duration_trunc(Duration::hours(1)).unwrap_or(day_start) {
      day.add(&hour);
      if series.last().is_none_or(|(last, _)| *last != row.hour) {
        series.push((row.hour, Accumulator::default()));
      }
      if let Some((_, point)) = series.last_mut() {
        point.add(&hour);
      }
    }
  }
  let (open_incidents, recent_incidents) = incidents_of(&state, access.org_id, projects).await?;
  let suite_runs = sqlx::query_as!(
    SuiteRunCounts,
    r#"SELECT count(*) AS "finished!", count(*) FILTER (WHERE r.status = 'passed') AS "passed!"
       FROM suite_runs r JOIN projects p ON p.id = r.project_id
       WHERE r.org_id = $1 AND ($2::uuid[] IS NULL OR r.project_id = ANY($2))
         AND r.branch = p.visual_branch AND r.status IN ('passed', 'failed')
         AND r.created_at >= now() - interval '30 days'"#,
    access.org_id,
    projects,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(Overview {
    checks,
    open_incidents,
    last_24h: day.finish(),
    last_7d: week.finish(),
    recent_incidents,
    suite_runs,
    series: series
      .into_iter()
      .map(|(at, acc)| Point {
        at,
        stats: acc.finish(),
      })
      .collect(),
  }))
}

/// Open incidents in `projects` (all when `None`), and the latest eight of
/// any status.
async fn incidents_of(state: &AppState, org: Uuid, projects: Option<&[Uuid]>) -> ApiResult<(i64, Vec<IncidentBrief>)> {
  let open_incidents = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM incidents i WHERE i.org_id = $1 AND i.status <> 'resolved'
         AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))"#,
    org,
    projects,
  )
  .fetch_one(&state.db)
  .await?;
  let recent_incidents = sqlx::query_as!(
    IncidentBrief,
    r#"SELECT i.id, i.check_id, c.name AS "check_name?", p.slug AS project_slug, i.title, i.status, i.opened_at,
              i.resolved_at
     FROM incidents i JOIN projects p ON p.id = i.project_id LEFT JOIN checks c ON c.id = i.check_id
     WHERE i.org_id = $1 AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
     ORDER BY i.id DESC LIMIT 8"#,
    org,
    projects,
  )
  .fetch_all(&state.db)
  .await?;
  Ok((open_incidents, recent_incidents))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageDay {
  pub day: chrono::NaiveDate,
  pub api_runs: i32,
  pub browser_runs: i32,
  pub browser_seconds: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
  pub plan: String,
  pub limits: Limits,
  pub checks: i64,
  pub browser_checks: i64,
  pub members: i64,
  /// Runs a day over the last 30, as the meter counted their jobs.
  pub days: Vec<UsageDay>,
}

/// Get the organization's usage.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/usage", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Usage)))]
async fn usage(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Usage>> {
  let row = sqlx::query!(
    r#"SELECT o.plan,
              (SELECT count(*) FROM checks WHERE org_id = o.id) AS "checks!",
              (SELECT count(*) FROM checks WHERE org_id = o.id AND kind IN ('browser', 'performance')) AS "browser!",
              (SELECT count(*) FROM memberships WHERE org_id = o.id) AS "members!"
       FROM organizations o WHERE o.id = $1"#,
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  let days = sqlx::query_as!(
    UsageDay,
    r#"SELECT (hour AT TIME ZONE 'utc')::date AS "day!",
              coalesce(sum(jobs) FILTER (WHERE browser = ''), 0)::int AS "api_runs!",
              coalesce(sum(jobs) FILTER (WHERE browser <> ''), 0)::int AS "browser_runs!",
              (coalesce(sum(worker_ms) FILTER (WHERE browser <> ''), 0) / 1000)::bigint AS "browser_seconds!"
       FROM usage_hourly
       WHERE org_id = $1 AND kind = 'run' AND hour >= (now() AT TIME ZONE 'utc')::date - 30
       GROUP BY 1 ORDER BY 1"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Usage {
    limits: state.effective_limits(&row.plan).detail_on(state.config.detail_days()),
    plan: row.plan,
    checks: row.checks,
    browser_checks: row.browser,
    members: row.members,
    days,
  }))
}
