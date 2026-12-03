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
    .routes(routes!(accessibility_trends))
    .routes(routes!(check_timings))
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

const fn default_week() -> StatsWindow {
  StatsWindow::Week
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct StatsQuery {
  /// `24h`, `7d`, `30d` or `90d`.
  #[serde(default)]
  #[param(value_type = Option<String>)]
  pub window: StatsWindow,
  /// Only this location's runs.
  pub location: Option<Uuid>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AccessibilityTrendsQuery {
  /// `24h`, `7d` or `30d` (`7d` when omitted).
  #[serde(default = "default_week")]
  #[param(value_type = Option<String>)]
  pub window: StatsWindow,
  /// Only this location's runs.
  pub location: Option<Uuid>,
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

struct StatsHourRow {
  location_id: Uuid,
  hour: DateTime<Utc>,
  hour_row: HourRow,
}

fn aggregate_check_stats(rows: Vec<StatsHourRow>, window: StatsWindow, location: Option<Uuid>) -> CheckStats {
  let mut total = Accumulator::default();
  let mut locations: FxHashMap<Uuid, Accumulator> = FxHashMap::default();
  let mut series: Vec<(DateTime<Utc>, Accumulator)> = Vec::new();
  for row in rows {
    locations.entry(row.location_id).or_default().add(&row.hour_row);
    if location.is_none_or(|only| row.location_id == only) {
      total.add(&row.hour_row);
      let at = row.hour.duration_trunc(window.step()).unwrap_or(row.hour);
      if series.last().is_none_or(|(last, _)| *last != at) {
        series.push((at, Accumulator::default()));
      }
      if let Some((_, point)) = series.last_mut() {
        point.add(&row.hour_row);
      }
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
  CheckStats {
    total: total.finish(),
    locations,
    series: series
      .into_iter()
      .map(|(at, acc)| Point {
        at,
        stats: acc.finish(),
      })
      .collect(),
  }
}

/// Get a check's statistics.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/stats", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), StatsQuery), responses((status = 200, body = CheckStats)))]
async fn check_stats(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<StatsQuery>,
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

  let stats_rows = rows
    .into_iter()
    .map(|row| StatsHourRow {
      location_id: row.location_id,
      hour: row.hour,
      hour_row: HourRow {
        runs: row.runs,
        failures: row.failures,
        degraded: row.degraded,
        flaky: row.flaky,
        duration_sum: row.duration_sum,
        histogram: row.histogram,
      },
    })
    .collect();
  Ok(Json(aggregate_check_stats(stats_rows, window, query.location)))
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

async fn ensure_check_owned(db: &sqlx::PgPool, check_id: Uuid, project_id: Uuid) -> ApiResult<()> {
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let owned: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2)")
    .bind(check_id)
    .bind(project_id)
    .fetch_one(db)
    .await?;
  if !owned {
    return Err(ApiError::NotFound("check"));
  }
  Ok(())
}

/// One settled run's accessibility, SEO, best-practices and security scores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityTrendPoint {
  pub started_at: DateTime<Utc>,
  pub location_id: Option<Uuid>,
  pub status: String,
  pub lighthouse_score: Option<u8>,
  pub seo: Option<u8>,
  pub best_practices: Option<u8>,
  pub security: Option<u8>,
  pub critical: u32,
  pub serious: u32,
  pub moderate: u32,
  pub minor: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessibilityTrendAudit {
  #[serde(default)]
  lighthouse_score: Option<u8>,
  #[serde(default)]
  counts: ferricheck_core::accessibility::ImpactCounts,
  #[serde(default)]
  page_quality: Option<AccessibilityTrendQuality>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessibilityTrendQuality {
  #[serde(default)]
  seo: Option<u8>,
  #[serde(default)]
  best_practices: Option<u8>,
  #[serde(default)]
  security: Option<u8>,
}

#[derive(sqlx::FromRow)]
struct AccessibilityRunRow {
  started_at: DateTime<Utc>,
  location_id: Option<Uuid>,
  status: String,
  audit: serde_json::Value,
}

fn parse_accessibility_point(
  started_at: DateTime<Utc>,
  location_id: Option<Uuid>,
  status: String,
  audit: serde_json::Value,
) -> Option<AccessibilityTrendPoint> {
  let parsed: AccessibilityTrendAudit = serde_json::from_value(audit).ok()?;
  let quality = parsed.page_quality.unwrap_or_default();
  Some(AccessibilityTrendPoint {
    started_at,
    location_id,
    status,
    lighthouse_score: parsed.lighthouse_score,
    seo: quality.seo,
    best_practices: quality.best_practices,
    security: quality.security,
    critical: parsed.counts.critical,
    serious: parsed.counts.serious,
    moderate: parsed.counts.moderate,
    minor: parsed.counts.minor,
  })
}

/// Get a check's accessibility trends.
///
/// Lighthouse accessibility, SEO, best-practices and security scores plus
/// violation counts by impact from each accessibility run in the window,
/// oldest first (up to 2,000 runs).
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/accessibility-trends", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), AccessibilityTrendsQuery),
  responses((status = 200, body = Page<AccessibilityTrendPoint>)))]
async fn accessibility_trends(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<AccessibilityTrendsQuery>,
) -> ApiResult<Json<Page<AccessibilityTrendPoint>>> {
  let (_, _, id) = path;
  ensure_check_owned(&state.db, id, access.project_id).await?;
  let since = Utc::now() - query.window.span();
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let rows = sqlx::query_as::<_, AccessibilityRunRow>(
    "SELECT r.started_at, r.location_id, r.status, r.detail->'accessibility' AS audit
     FROM runs r
     JOIN checks c ON c.id = r.check_id
     WHERE r.check_id = $1
       AND c.project_id = $2
       AND r.id >= uuid_floor($3::timestamptz - interval '1 day')
       AND r.started_at >= $3
       AND ($4::uuid IS NULL OR r.location_id = $4)
       AND r.detail ? 'accessibility'
     ORDER BY r.id
     LIMIT 2000",
  )
  .bind(id)
  .bind(access.project_id)
  .bind(since)
  .bind(query.location)
  .fetch_all(&state.db)
  .await?;
  let points = rows
    .into_iter()
    .filter_map(|row| parse_accessibility_point(row.started_at, row.location_id, row.status, row.audit))
    .collect();
  Ok(Json(Page::all(points)))
}

/// Mean HTTP request phase timings over one time bucket.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimingPoint {
  pub at: DateTime<Utc>,
  pub samples: i64,
  pub dns_ms: Option<f64>,
  pub connect_ms: Option<f64>,
  pub tls_ms: Option<f64>,
  pub first_byte_ms: Option<f64>,
  pub download_ms: Option<f64>,
  pub total_ms: Option<f64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct TimingHourRow {
  bucket: DateTime<Utc>,
  samples: i64,
  dns_samples: i64,
  dns_sum: f64,
  connect_samples: i64,
  connect_sum: f64,
  tls_samples: i64,
  tls_sum: f64,
  first_byte_samples: i64,
  first_byte_sum: f64,
  download_samples: i64,
  download_sum: f64,
  total_samples: i64,
  total_sum: f64,
}

#[derive(Debug, Default)]
struct TimingAccumulator {
  samples: i64,
  dns_samples: i64,
  dns_sum: f64,
  connect_samples: i64,
  connect_sum: f64,
  tls_samples: i64,
  tls_sum: f64,
  first_byte_samples: i64,
  first_byte_sum: f64,
  download_samples: i64,
  download_sum: f64,
  total_samples: i64,
  total_sum: f64,
}

impl TimingAccumulator {
  fn add(&mut self, row: &TimingHourRow) {
    self.samples = self.samples.saturating_add(row.samples);
    self.dns_samples = self.dns_samples.saturating_add(row.dns_samples);
    self.dns_sum += row.dns_sum;
    self.connect_samples = self.connect_samples.saturating_add(row.connect_samples);
    self.connect_sum += row.connect_sum;
    self.tls_samples = self.tls_samples.saturating_add(row.tls_samples);
    self.tls_sum += row.tls_sum;
    self.first_byte_samples = self.first_byte_samples.saturating_add(row.first_byte_samples);
    self.first_byte_sum += row.first_byte_sum;
    self.download_samples = self.download_samples.saturating_add(row.download_samples);
    self.download_sum += row.download_sum;
    self.total_samples = self.total_samples.saturating_add(row.total_samples);
    self.total_sum += row.total_sum;
  }

  fn mean(samples: i64, sum: f64) -> Option<f64> {
    let count = u32::try_from(samples).unwrap_or(u32::MAX);
    (count > 0).then(|| sum / f64::from(count))
  }

  fn finish(&self, at: DateTime<Utc>) -> TimingPoint {
    TimingPoint {
      at,
      samples: self.samples,
      dns_ms: Self::mean(self.dns_samples, self.dns_sum),
      connect_ms: Self::mean(self.connect_samples, self.connect_sum),
      tls_ms: Self::mean(self.tls_samples, self.tls_sum),
      first_byte_ms: Self::mean(self.first_byte_samples, self.first_byte_sum),
      download_ms: Self::mean(self.download_samples, self.download_sum),
      total_ms: Self::mean(self.total_samples, self.total_sum),
    }
  }
}

fn aggregate_timings(rows: &[TimingHourRow], step: Duration) -> Vec<TimingPoint> {
  let mut series: Vec<(DateTime<Utc>, TimingAccumulator)> = Vec::new();
  for row in rows {
    let at = row.bucket.duration_trunc(step).unwrap_or(row.bucket);
    if series.last().is_none_or(|(last, _)| *last != at) {
      series.push((at, TimingAccumulator::default()));
    }
    if let Some((_, acc)) = series.last_mut() {
      acc.add(row);
    }
  }
  series.into_iter().map(|(at, acc)| acc.finish(at)).collect()
}

/// Get a check's HTTP phase timings.
///
/// Mean DNS, connect, TLS, time-to-first-byte, download and total timings
/// from settled runs in the window, bucketed hourly up to 7 days and daily
/// beyond, oldest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/timings", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), StatsQuery),
  responses((status = 200, body = Page<TimingPoint>)))]
async fn check_timings(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<StatsQuery>,
) -> ApiResult<Json<Page<TimingPoint>>> {
  let (_, _, id) = path;
  ensure_check_owned(&state.db, id, access.project_id).await?;
  let since = Utc::now() - query.window.span();
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let rows = sqlx::query_as::<_, TimingHourRow>(
    "SELECT date_trunc('hour', r.started_at) AS bucket,
            count(*)::bigint AS samples,
            count((r.detail->'timings'->>'dnsMs')::float8)::bigint AS dns_samples,
            coalesce(sum((r.detail->'timings'->>'dnsMs')::float8), 0)::float8 AS dns_sum,
            count((r.detail->'timings'->>'connectMs')::float8)::bigint AS connect_samples,
            coalesce(sum((r.detail->'timings'->>'connectMs')::float8), 0)::float8 AS connect_sum,
            count((r.detail->'timings'->>'tlsMs')::float8)::bigint AS tls_samples,
            coalesce(sum((r.detail->'timings'->>'tlsMs')::float8), 0)::float8 AS tls_sum,
            count((r.detail->'timings'->>'firstByteMs')::float8)::bigint AS first_byte_samples,
            coalesce(sum((r.detail->'timings'->>'firstByteMs')::float8), 0)::float8 AS first_byte_sum,
            count((r.detail->'timings'->>'downloadMs')::float8)::bigint AS download_samples,
            coalesce(sum((r.detail->'timings'->>'downloadMs')::float8), 0)::float8 AS download_sum,
            count((r.detail->'timings'->>'totalMs')::float8)::bigint AS total_samples,
            coalesce(sum((r.detail->'timings'->>'totalMs')::float8), 0)::float8 AS total_sum
     FROM runs r
     JOIN checks c ON c.id = r.check_id
     WHERE r.check_id = $1
       AND c.project_id = $2
       AND r.id >= uuid_floor($3::timestamptz - interval '1 day')
       AND r.started_at >= $3
       AND ($4::uuid IS NULL OR r.location_id = $4)
       AND r.detail ? 'timings'
     GROUP BY 1
     ORDER BY 1",
  )
  .bind(id)
  .bind(access.project_id)
  .bind(since)
  .bind(query.location)
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(aggregate_timings(&rows, query.window.step()))))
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

#[cfg(test)]
mod tests {
  use chrono::{Duration, TimeZone, Utc};
  use ferricheck_core::stats;
  use serde_json::json;
  use uuid::Uuid;

  use super::{
    HourRow, StatsHourRow, StatsWindow, TimingHourRow, aggregate_check_stats, aggregate_timings,
    parse_accessibility_point,
  };

  #[test]
  fn location_filter_narrows_total_and_series_while_keeping_all_locations() {
    let loc_a = Uuid::from_u128(10);
    let loc_b = Uuid::from_u128(20);
    let h1 = Utc.with_ymd_and_hms(2026, 10, 1, 10, 0, 0).unwrap();
    let h2 = Utc.with_ymd_and_hms(2026, 10, 1, 11, 0, 0).unwrap();

    let rows = vec![
      StatsHourRow {
        location_id: loc_a,
        hour: h1,
        hour_row: HourRow {
          runs: 10,
          failures: 1,
          degraded: 0,
          flaky: 0,
          duration_sum: 1_000,
          histogram: stats::single(100).to_vec(),
        },
      },
      StatsHourRow {
        location_id: loc_b,
        hour: h1,
        hour_row: HourRow {
          runs: 20,
          failures: 0,
          degraded: 2,
          flaky: 1,
          duration_sum: 4_000,
          histogram: stats::single(200).to_vec(),
        },
      },
      StatsHourRow {
        location_id: loc_b,
        hour: h2,
        hour_row: HourRow {
          runs: 5,
          failures: 0,
          degraded: 0,
          flaky: 0,
          duration_sum: 1_000,
          histogram: stats::single(200).to_vec(),
        },
      },
    ];

    let filtered = aggregate_check_stats(rows, StatsWindow::Day, Some(loc_a));
    assert_eq!(filtered.total.runs, 10);
    assert_eq!(filtered.total.failures, 1);
    assert_eq!(filtered.series.len(), 1);
    assert_eq!(filtered.series[0].at, h1);
    assert_eq!(filtered.series[0].stats.runs, 10);
    assert_eq!(filtered.locations.len(), 2, "all locations remain listed");
    assert_eq!(filtered.locations[0].location_id, loc_a);
    assert_eq!(filtered.locations[0].stats.runs, 10);
    assert_eq!(filtered.locations[1].location_id, loc_b);
    assert_eq!(filtered.locations[1].stats.runs, 25);
  }

  #[test]
  fn accessibility_point_extracts_scores_and_counts() {
    let at = Utc.with_ymd_and_hms(2026, 10, 2, 12, 0, 0).unwrap();
    let loc = Some(Uuid::from_u128(42));
    let audit = json!({
      "engine": "axe-core/4.12.1",
      "url": "https://example.com/",
      "lighthouseScore": 94,
      "counts": { "critical": 1, "serious": 2, "moderate": 3, "minor": 4 },
      "pageQuality": { "seo": 88, "bestPractices": 96, "security": 80, "audits": [] }
    });
    let point = parse_accessibility_point(at, loc, "failed".to_owned(), audit).unwrap();
    assert_eq!(point.started_at, at);
    assert_eq!(point.location_id, loc);
    assert_eq!(point.status, "failed");
    assert_eq!(point.lighthouse_score, Some(94));
    assert_eq!(point.seo, Some(88));
    assert_eq!(point.best_practices, Some(96));
    assert_eq!(point.security, Some(80));
    assert_eq!(
      (point.critical, point.serious, point.moderate, point.minor),
      (1, 2, 3, 4)
    );

    let legacy = parse_accessibility_point(at, None, "passed".to_owned(), json!({})).unwrap();
    assert_eq!(legacy.lighthouse_score, None);
    assert_eq!((legacy.seo, legacy.best_practices, legacy.security), (None, None, None));
    assert_eq!(
      (legacy.critical, legacy.serious, legacy.moderate, legacy.minor),
      (0, 0, 0, 0)
    );
  }

  #[test]
  fn timing_aggregation_buckets_hourly_and_weighted_daily() {
    let d1_h1 = Utc.with_ymd_and_hms(2026, 10, 1, 1, 0, 0).unwrap();
    let d1_h2 = Utc.with_ymd_and_hms(2026, 10, 1, 14, 0, 0).unwrap();
    let d2_h1 = Utc.with_ymd_and_hms(2026, 10, 2, 3, 0, 0).unwrap();
    let rows = vec![
      TimingHourRow {
        bucket: d1_h1,
        samples: 2,
        dns_samples: 2,
        dns_sum: 20.0,
        connect_samples: 2,
        connect_sum: 40.0,
        tls_samples: 0,
        tls_sum: 0.0,
        first_byte_samples: 2,
        first_byte_sum: 200.0,
        download_samples: 2,
        download_sum: 10.0,
        total_samples: 2,
        total_sum: 270.0,
      },
      TimingHourRow {
        bucket: d1_h2,
        samples: 8,
        dns_samples: 8,
        dns_sum: 160.0,
        connect_samples: 8,
        connect_sum: 240.0,
        tls_samples: 4,
        tls_sum: 120.0,
        first_byte_samples: 8,
        first_byte_sum: 1_200.0,
        download_samples: 8,
        download_sum: 80.0,
        total_samples: 8,
        total_sum: 1_800.0,
      },
      TimingHourRow {
        bucket: d2_h1,
        samples: 5,
        dns_samples: 5,
        dns_sum: 50.0,
        connect_samples: 5,
        connect_sum: 100.0,
        tls_samples: 5,
        tls_sum: 150.0,
        first_byte_samples: 5,
        first_byte_sum: 500.0,
        download_samples: 0,
        download_sum: 0.0,
        total_samples: 5,
        total_sum: 800.0,
      },
    ];

    let hourly = aggregate_timings(&rows, Duration::hours(1));
    assert_eq!(hourly.len(), 3);
    assert_eq!(hourly[0].at, d1_h1);
    assert_eq!(hourly[0].samples, 2);
    assert_eq!(hourly[0].dns_ms, Some(10.0));
    assert_eq!(hourly[0].tls_ms, None);

    let daily = aggregate_timings(&rows, Duration::days(1));
    assert_eq!(daily.len(), 2);
    assert_eq!(daily[0].at, Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap());
    assert_eq!(daily[0].samples, 10);
    assert!((daily[0].dns_ms.unwrap() - 18.0).abs() < 1e-9);
    assert!((daily[0].connect_ms.unwrap() - 28.0).abs() < 1e-9);
    assert!((daily[0].tls_ms.unwrap() - 30.0).abs() < 1e-9);
    assert!((daily[0].first_byte_ms.unwrap() - 140.0).abs() < 1e-9);
    assert!((daily[0].download_ms.unwrap() - 9.0).abs() < 1e-9);
    assert!((daily[0].total_ms.unwrap() - 207.0).abs() < 1e-9);
    assert_eq!(daily[1].samples, 5);
    assert_eq!(daily[1].download_ms, None);
  }
}
