use std::collections::BTreeMap;
use std::fmt::Write as _;

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use chrono::{DateTime, Duration, Utc};
use ferricheck_core::stats::{BUCKETS, quantile};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::{OrgAccess, reached_project};
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::state::AppState;

const DEFAULT_TARGET: f64 = 99.9;
/// Rollups are kept this long, so a longer range would read as missing data.
const MAX_RANGE_DAYS: i64 = 400;
const DEFAULT_RELIABILITY_DAYS: i64 = 30;
const MIN_RELIABILITY_DAYS: i64 = 1;
const MAX_RELIABILITY_DAYS: i64 = 90;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(sla))
    .routes(routes!(sla_csv))
    .routes(routes!(reliability))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SlaQuery {
  /// A calendar month, `2026-10`, from midnight on the first in `timezone`.
  /// Without it or a range, the current month.
  pub month: Option<String>,
  /// A custom range instead of a month; both ends are needed.
  pub from: Option<DateTime<Utc>>,
  pub to: Option<DateTime<Utc>>,
  /// The IANA time zone months start in; UTC when omitted.
  pub timezone: Option<String>,
  /// The availability target in percent; 99.9 when omitted.
  pub target: Option<f64>,
  /// Only these projects' checks, each by slug or id; repeat it for more
  /// than one.
  #[serde(default)]
  pub project: Vec<String>,
  /// Only checks carrying this tag.
  pub tag: Option<String>,
}

/// Availability over a range, from the runs outside maintenance windows.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Figures {
  /// Runs counted: every judged run except those in maintenance.
  pub runs: i64,
  pub failures: i64,
  /// Runs left out because a maintenance window covered them.
  pub maintenance_runs: i64,
  /// Percent of counted runs that passed or were degraded; absent without
  /// runs. For a tag, the mean over its checks with runs.
  pub availability: Option<f64>,
  /// The failed share of the time elapsed in the range, in minutes.
  pub downtime_minutes: Option<f64>,
  /// The share of the error budget left: 1 untouched, 0 spent, negative
  /// when overspent.
  pub budget_remaining: Option<f64>,
  /// Whether availability is at or above the target.
  pub met: Option<bool>,
  #[serde(default)]
  pub p50_ms: Option<f64>,
  #[serde(default)]
  pub p95_ms: Option<f64>,
  #[serde(default)]
  pub p99_ms: Option<f64>,
  /// Apdex score `(passed_fast + 0.5 * degraded) / runs`, rounded to 3 decimals.
  #[serde(default)]
  pub apdex: Option<f64>,
}

/// One day on the SLA error-budget burn-down curve.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BurnDownPoint {
  pub date: String,
  pub downtime_minutes: f64,
  pub budget_remaining_pct: f64,
}

/// Availability and latency grouped by location.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocationSlaRow {
  pub location_id: Uuid,
  pub location_name: String,
  pub runs: i64,
  pub failures: i64,
  pub uptime: f64,
  pub p95_ms: Option<f64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckSla {
  pub check_id: Uuid,
  pub name: String,
  pub kind: String,
  pub project_id: Uuid,
  pub project: String,
  pub project_slug: String,
  pub tags: Vec<String>,
  #[serde(flatten)]
  pub figures: Figures,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagSla {
  pub tag: String,
  /// Checks carrying the tag, with runs in the range or not.
  pub checks: usize,
  #[serde(flatten)]
  pub figures: Figures,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlaReport {
  pub from: DateTime<Utc>,
  pub to: DateTime<Utc>,
  pub timezone: String,
  pub target: f64,
  /// Minutes of failure the target allows over the whole range.
  pub budget_minutes: f64,
  /// The mean over every check with runs.
  pub overall: Figures,
  pub checks: Vec<CheckSla>,
  pub tags: Vec<TagSla>,
  /// Daily error-budget burn-down over the range.
  #[serde(default)]
  pub burn_down: Vec<BurnDownPoint>,
  /// Uptime and p95 latency per location over the range.
  #[serde(default)]
  pub by_location: Vec<LocationSlaRow>,
}

struct Range {
  from: DateTime<Utc>,
  to: DateTime<Utc>,
  timezone: String,
  /// `2026-10`, or `2026-10-01_2026-10-15` for a custom range: names the export.
  label: String,
}

fn parse_month(text: &str) -> Option<(i32, i32)> {
  let (year, month) = text.split_once('-')?;
  let year: i32 = year.parse().ok()?;
  let month: i32 = month.parse().ok()?;
  ((1970..=9999).contains(&year) && (1..=12).contains(&month) && text.len() == 7).then_some((year, month))
}

async fn range(state: &AppState, query: &SlaQuery) -> ApiResult<Range> {
  let timezone = query.timezone.as_deref().map_or("UTC", str::trim).to_owned();
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1) AS "known!""#,
    timezone
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
    return Err(ApiError::invalid("timezone", format!("unknown time zone {timezone}")));
  }
  match (query.from, query.to) {
    (Some(from), Some(to)) => {
      if to <= from {
        return Err(ApiError::invalid("to", "the range ends after it starts"));
      }
      if to - from > Duration::days(MAX_RANGE_DAYS) {
        return Err(ApiError::invalid(
          "to",
          format!("a report covers at most {MAX_RANGE_DAYS} days"),
        ));
      }
      let label = format!("{}_{}", from.format("%Y-%m-%d"), to.format("%Y-%m-%d"));
      return Ok(Range {
        from,
        to,
        timezone,
        label,
      });
    },
    (None, None) => {},
    _ => return Err(ApiError::invalid("from", "a range needs both from and to")),
  }
  let month = match query.month.as_deref() {
    Some(text) => Some(parse_month(text).ok_or_else(|| ApiError::invalid("month", "a month is written 2026-10"))?),
    None => None,
  };
  let bounds = sqlx::query!(
    r#"WITH start AS (
         SELECT coalesce(make_date($1, $2, 1)::timestamp, date_trunc('month', now() AT TIME ZONE $3)) AS local
       )
       SELECT (local AT TIME ZONE $3) AS "from!", ((local + interval '1 month') AT TIME ZONE $3) AS "to!",
              to_char(local, 'YYYY-MM') AS "label!"
       FROM start"#,
    month.map(|(year, _)| year),
    month.map(|(_, month)| month),
    timezone,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Range {
    from: bounds.from,
    to: bounds.to,
    timezone,
    label: bounds.label,
  })
}

struct Totals {
  check_id: Uuid,
  name: String,
  kind: String,
  project_id: Uuid,
  project: String,
  project_slug: String,
  tags: Vec<String>,
  runs: i64,
  failures: i64,
  maintenance_runs: i64,
  maintenance_failures: i64,
}

impl Totals {
  /// Runs and failures with those in maintenance taken out.
  fn counted(&self) -> (i64, i64) {
    (
      self.runs - self.maintenance_runs,
      self.failures - self.maintenance_failures,
    )
  }
}

/// Counts and seconds in a report stay far below `i32::MAX`: 400 days of
/// ten-second runs from 20 locations is 69 million.
fn float(n: i64) -> f64 {
  f64::from(i32::try_from(n).unwrap_or(i32::MAX))
}

#[derive(Debug, Default)]
struct CheckLatency {
  degraded: i64,
  histogram: [u32; BUCKETS],
}

#[derive(sqlx::FromRow)]
struct CheckLatencyRow {
  check_id: Uuid,
  degraded: i64,
  histogram: Vec<i32>,
}

#[derive(sqlx::FromRow)]
struct LocationSlaDbRow {
  location_id: Uuid,
  location_name: String,
  runs: i64,
  failures: i64,
  histogram: Vec<i32>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct DailyTotals {
  day: String,
  runs: i64,
  failures: i64,
}

fn histogram_add(acc: &mut [u32; BUCKETS], raw: &[i32]) {
  for (slot, &count) in acc.iter_mut().zip(raw) {
    *slot = slot.saturating_add(u32::try_from(count).unwrap_or(0));
  }
}

fn histogram_merge(acc: &mut [u32; BUCKETS], other: &[u32; BUCKETS]) {
  for (slot, &count) in acc.iter_mut().zip(other) {
    *slot = slot.saturating_add(count);
  }
}

/// Apdex score `(passed_fast + 0.5 * degraded) / runs`, rounded to 3 decimals.
fn apdex_of(runs: i64, failures: i64, degraded: i64) -> Option<f64> {
  if runs <= 0 {
    return None;
  }
  let passed_total = runs.saturating_sub(failures.max(0)).max(0);
  let degraded_clamped = degraded.clamp(0, passed_total);
  let passed_fast = passed_total - degraded_clamped;
  let raw = (float(passed_fast) + 0.5 * float(degraded_clamped)) / float(runs);
  Some(((raw * 1000.0).round() / 1000.0).clamp(0.0, 1.0))
}

fn compute_burn_down(days: &[DailyTotals], budget_minutes: f64, total_range_minutes: f64) -> Vec<BurnDownPoint> {
  let day_span = total_range_minutes.clamp(0.0, 1440.0);
  let mut cumulative_downtime = 0.0_f64;
  days
    .iter()
    .map(|day| {
      let runs = day.runs.max(0);
      let failures = day.failures.clamp(0, runs);
      let downtime_minutes = if runs > 0 {
        day_span * float(failures) / float(runs)
      } else {
        0.0
      };
      cumulative_downtime += downtime_minutes;
      let budget_remaining_pct = if budget_minutes > 0.0 {
        100.0 * (1.0 - cumulative_downtime / budget_minutes)
      } else if cumulative_downtime <= 0.0 {
        100.0
      } else {
        0.0
      };
      BurnDownPoint {
        date: day.day.clone(),
        downtime_minutes,
        budget_remaining_pct,
      }
    })
    .collect()
}

struct FiguresInput<'a> {
  runs: i64,
  failures: i64,
  degraded: i64,
  maintenance_runs: i64,
  availability: Option<f64>,
  histogram: &'a [u32; BUCKETS],
}

/// Turns counts into figures against the target, over `elapsed` minutes.
fn figures(input: &FiguresInput<'_>, target: f64, elapsed: f64) -> Figures {
  let budget = 100.0 - target;
  Figures {
    runs: input.runs,
    failures: input.failures,
    maintenance_runs: input.maintenance_runs,
    availability: input.availability,
    downtime_minutes: input.availability.map(|a| (100.0 - a) / 100.0 * elapsed),
    budget_remaining: input.availability.map(|a| {
      if budget > 0.0 {
        1.0 - (100.0 - a) / budget
      } else if a >= 100.0 {
        1.0
      } else {
        0.0
      }
    }),
    met: input.availability.map(|a| a >= target),
    p50_ms: quantile(input.histogram, 0.5),
    p95_ms: quantile(input.histogram, 0.95),
    p99_ms: quantile(input.histogram, 0.99),
    apdex: apdex_of(input.runs, input.failures, input.degraded),
  }
}

fn availability_of(runs: i64, failures: i64) -> Option<f64> {
  (runs > 0).then(|| 100.0 * float(runs - failures) / float(runs))
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
  let (sum, count) = values.fold((0.0, 0_u32), |(sum, count), value| (sum + value, count + 1));
  (count > 0).then(|| sum / f64::from(count))
}

#[derive(Default)]
struct SlaExtras {
  latency_by_check: FxHashMap<Uuid, CheckLatency>,
  by_location: Vec<LocationSlaRow>,
  daily_rows: Vec<DailyTotals>,
}

async fn load_sla_extras(db: &sqlx::PgPool, check_ids: &[Uuid], range: &Range) -> ApiResult<SlaExtras> {
  if check_ids.is_empty() {
    return Ok(SlaExtras::default());
  }
  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let latency_rows = sqlx::query_as::<_, CheckLatencyRow>(
    "SELECT h.check_id,
            coalesce(sum(h.degraded), 0)::bigint AS degraded,
            coalesce(histogram_sum(h.histogram), '{}') AS histogram
     FROM check_stats_hourly h
     WHERE h.check_id = ANY($1)
       AND h.hour > $2::timestamptz - interval '1 hour'
       AND h.hour < $3
     GROUP BY h.check_id",
  )
  .bind(check_ids)
  .bind(range.from)
  .bind(range.to)
  .fetch_all(db)
  .await?;
  let mut latency_by_check: FxHashMap<Uuid, CheckLatency> = FxHashMap::default();
  for row in latency_rows {
    let mut entry = CheckLatency {
      degraded: row.degraded,
      histogram: [0; BUCKETS],
    };
    histogram_add(&mut entry.histogram, &row.histogram);
    latency_by_check.insert(row.check_id, entry);
  }

  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let loc_rows = sqlx::query_as::<_, LocationSlaDbRow>(
    "SELECT h.location_id,
            coalesce(l.name, h.location_id::text) AS location_name,
            coalesce(sum(h.runs - h.maintenance_runs), 0)::bigint AS runs,
            coalesce(sum(h.failures - h.maintenance_failures), 0)::bigint AS failures,
            coalesce(histogram_sum(h.histogram), '{}') AS histogram
     FROM check_stats_hourly h
     LEFT JOIN locations l ON l.id = h.location_id
     WHERE h.check_id = ANY($1)
       AND h.hour > $2::timestamptz - interval '1 hour'
       AND h.hour < $3
     GROUP BY h.location_id, l.name
     HAVING sum(h.runs - h.maintenance_runs) > 0
     ORDER BY location_name, h.location_id",
  )
  .bind(check_ids)
  .bind(range.from)
  .bind(range.to)
  .fetch_all(db)
  .await?;
  let by_location = loc_rows
    .into_iter()
    .map(|row| {
      let mut hist = [0_u32; BUCKETS];
      histogram_add(&mut hist, &row.histogram);
      let runs = row.runs.max(0);
      let failures = row.failures.clamp(0, runs);
      let uptime = availability_of(runs, failures).unwrap_or(100.0);
      LocationSlaRow {
        location_id: row.location_id,
        location_name: row.location_name,
        runs,
        failures,
        uptime,
        p95_ms: quantile(&hist, 0.95),
      }
    })
    .collect();

  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let daily_rows = sqlx::query_as::<_, DailyTotals>(
    "SELECT to_char(h.hour AT TIME ZONE $4, 'YYYY-MM-DD') AS day,
            coalesce(sum(h.runs - h.maintenance_runs), 0)::bigint AS runs,
            coalesce(sum(h.failures - h.maintenance_failures), 0)::bigint AS failures
     FROM check_stats_hourly h
     WHERE h.check_id = ANY($1)
       AND h.hour > $2::timestamptz - interval '1 hour'
       AND h.hour < $3
     GROUP BY 1
     ORDER BY 1",
  )
  .bind(check_ids)
  .bind(range.from)
  .bind(range.to)
  .bind(&range.timezone)
  .fetch_all(db)
  .await?;

  Ok(SlaExtras {
    latency_by_check,
    by_location,
    daily_rows,
  })
}

async fn build(state: &AppState, access: &OrgAccess, query: &SlaQuery) -> ApiResult<(SlaReport, String)> {
  let target = query.target.unwrap_or(DEFAULT_TARGET);
  if !(0.0..=100.0).contains(&target) || target.is_nan() {
    return Err(ApiError::invalid("target", "a target is a percentage"));
  }
  let range = range(state, query).await?;
  let projects = crate::auth::reached_projects(state, access, &query.project).await?;
  let reach = projects.as_deref().or_else(|| access.reachable());
  // Rollups are hourly, so an edge inside an hour (a month in a zone with a
  // half-hour offset) takes in that whole hour.
  let rows = sqlx::query_as!(
    Totals,
    r#"SELECT c.id AS check_id, c.name, c.kind, c.project_id, p.name AS project, p.slug AS project_slug, c.tags,
              coalesce(sum(h.runs), 0)::bigint AS "runs!", coalesce(sum(h.failures), 0)::bigint AS "failures!",
              coalesce(sum(h.maintenance_runs), 0)::bigint AS "maintenance_runs!",
              coalesce(sum(h.maintenance_failures), 0)::bigint AS "maintenance_failures!"
       FROM checks c
       JOIN projects p ON p.id = c.project_id
       LEFT JOIN check_stats_hourly h ON h.check_id = c.id AND h.hour > $2::timestamptz - interval '1 hour' AND h.hour < $3
       WHERE c.org_id = $1 AND ($4::text IS NULL OR $4 = ANY(c.tags)) AND ($5::uuid[] IS NULL OR c.project_id = ANY($5))
       GROUP BY c.id, p.name, p.slug
       ORDER BY c.name, c.id"#,
    access.org_id,
    range.from,
    range.to,
    query.tag.as_deref().map(|tag| tag.trim().to_lowercase()),
    reach,
  )
  .fetch_all(&state.db)
  .await?;

  let check_ids: Vec<Uuid> = rows.iter().map(|row| row.check_id).collect();
  let extras = load_sla_extras(&state.db, &check_ids, &range).await?;
  let label = range.label.clone();
  Ok((assemble_sla_report(&rows, extras, range, target), label))
}

fn assemble_sla_report(rows: &[Totals], extras: SlaExtras, range: Range, target: f64) -> SlaReport {
  let minutes = |span: Duration| float(span.num_seconds().max(0)) / 60.0;
  let total_range_minutes = minutes(range.to - range.from);
  let budget_minutes = (100.0 - target) / 100.0 * total_range_minutes;
  let elapsed = minutes(range.to.min(Utc::now()) - range.from);
  let empty_histogram = [0_u32; BUCKETS];
  let mut by_tag: BTreeMap<&str, Vec<&Totals>> = BTreeMap::new();
  for row in rows {
    for tag in &row.tags {
      by_tag.entry(tag).or_default().push(row);
    }
  }
  let group = |members: &[&Totals]| {
    let (runs, failures) = members.iter().fold((0, 0), |(runs, failures), row| {
      let (r, f) = row.counted();
      (runs + r, failures + f)
    });
    let maintenance_runs = members.iter().map(|row| row.maintenance_runs).sum();
    let mut degraded = 0_i64;
    let mut histogram = [0_u32; BUCKETS];
    for row in members {
      if let Some(lat) = extras.latency_by_check.get(&row.check_id) {
        degraded = degraded.saturating_add(lat.degraded);
        histogram_merge(&mut histogram, &lat.histogram);
      }
    }
    let availability = mean(members.iter().filter_map(|row| {
      let (r, f) = row.counted();
      availability_of(r, f)
    }));
    figures(
      &FiguresInput {
        runs,
        failures,
        degraded,
        maintenance_runs,
        availability,
        histogram: &histogram,
      },
      target,
      elapsed,
    )
  };
  let tags = by_tag
    .iter()
    .map(|(tag, members)| TagSla {
      tag: (*tag).to_owned(),
      checks: members.len(),
      figures: group(members),
    })
    .collect();
  let overall = group(&rows.iter().collect::<Vec<_>>());
  let checks = rows
    .iter()
    .map(|row| {
      let (runs, failures) = row.counted();
      let (degraded, histogram) = extras
        .latency_by_check
        .get(&row.check_id)
        .map_or((0, &empty_histogram), |lat| (lat.degraded, &lat.histogram));
      CheckSla {
        check_id: row.check_id,
        name: row.name.clone(),
        kind: row.kind.clone(),
        project_id: row.project_id,
        project: row.project.clone(),
        project_slug: row.project_slug.clone(),
        tags: row.tags.clone(),
        figures: figures(
          &FiguresInput {
            runs,
            failures,
            degraded,
            maintenance_runs: row.maintenance_runs,
            availability: availability_of(runs, failures),
            histogram,
          },
          target,
          elapsed,
        ),
      }
    })
    .collect();
  let burn_down = compute_burn_down(&extras.daily_rows, budget_minutes, total_range_minutes);
  SlaReport {
    from: range.from,
    to: range.to,
    timezone: range.timezone,
    target,
    budget_minutes,
    overall,
    checks,
    tags,
    burn_down,
    by_location: extras.by_location,
  }
}

/// Get an SLA report.
///
/// Uptime per check and per tag over a month or a range, with the error
/// budget left against a target.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/reports/sla", tag = "reports",
  params(("org" = String, Path), SlaQuery), responses((status = 200, body = SlaReport)))]
async fn sla(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(query): crate::extract::Query<SlaQuery>,
) -> ApiResult<Json<SlaReport>> {
  Ok(Json(build(&state, &access, &query).await?.0))
}

/// Export an SLA report as CSV.
///
/// The same report as CSV: one row per check, then one per tag, then the
/// overall figures.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/reports/sla.csv", tag = "reports",
  params(("org" = String, Path), SlaQuery),
  responses((status = 200, content_type = "text/csv", body = String)))]
async fn sla_csv(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(query): crate::extract::Query<SlaQuery>,
) -> ApiResult<impl IntoResponse> {
  let (report, label) = build(&state, &access, &query).await?;
  Ok((
    [
      (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
      (
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"sla-{label}.csv\""),
      ),
    ],
    to_csv(&report),
  ))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ReliabilityQuery {
  /// Days to look back (1 to 90; 30 when omitted).
  pub days: Option<i64>,
  /// Only this project's incidents and runs, by slug or id; without it,
  /// every project the caller reaches.
  pub project: Option<String>,
}

/// Count of failed runs attributed to one failure cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct FailureCauseCount {
  pub kind: String,
  pub count: i64,
}

/// One of the checks contributing the most incidents and downtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FailingCheckSummary {
  pub check_id: Uuid,
  pub check_name: String,
  pub project_slug: String,
  pub incidents: i64,
  pub downtime_seconds: i64,
}

/// Incident response speed, failure causes and top failing checks over a window.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReliabilityReport {
  pub days: i64,
  pub from: DateTime<Utc>,
  pub to: DateTime<Utc>,
  pub incidents_total: i64,
  pub incidents_open: i64,
  pub incidents_resolved: i64,
  pub mtta_seconds: Option<f64>,
  pub mttr_seconds: Option<f64>,
  pub failure_causes: Vec<FailureCauseCount>,
  pub top_failing_checks: Vec<FailingCheckSummary>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct IncidentSample {
  status: String,
  opened_at: DateTime<Utc>,
  acknowledged_at: Option<DateTime<Utc>>,
  resolved_at: Option<DateTime<Utc>>,
  check_id: Option<Uuid>,
  check_name: Option<String>,
  project_slug: String,
}

struct IncidentSummary {
  incidents_total: i64,
  incidents_open: i64,
  incidents_resolved: i64,
  mtta_seconds: Option<f64>,
  mttr_seconds: Option<f64>,
  top_failing_checks: Vec<FailingCheckSummary>,
}

fn summarize_incidents(rows: &[IncidentSample], now: DateTime<Utc>) -> IncidentSummary {
  let mut incidents_total = 0_i64;
  let mut incidents_open = 0_i64;
  let mut incidents_resolved = 0_i64;
  let mut ack_seconds_sum = 0.0_f64;
  let mut ack_count = 0_u32;
  let mut resolve_seconds_sum = 0.0_f64;
  let mut resolve_count = 0_u32;
  let mut by_check: FxHashMap<Uuid, FailingCheckSummary> = FxHashMap::default();

  for row in rows {
    incidents_total += 1;
    if row.status == "resolved" {
      incidents_resolved += 1;
    } else {
      incidents_open += 1;
    }
    if let Some(ack) = row.acknowledged_at {
      let millis = (ack - row.opened_at).num_milliseconds().max(0);
      ack_seconds_sum += float(millis) / 1000.0;
      ack_count = ack_count.saturating_add(1);
    }
    if let Some(resolved) = row.resolved_at {
      let millis = (resolved - row.opened_at).num_milliseconds().max(0);
      resolve_seconds_sum += float(millis) / 1000.0;
      resolve_count = resolve_count.saturating_add(1);
    }
    if let (Some(check_id), Some(check_name)) = (row.check_id, row.check_name.as_ref()) {
      let end = row.resolved_at.unwrap_or(now);
      let downtime = (end - row.opened_at).num_seconds().max(0);
      let entry = by_check.entry(check_id).or_insert_with(|| FailingCheckSummary {
        check_id,
        check_name: check_name.clone(),
        project_slug: row.project_slug.clone(),
        incidents: 0,
        downtime_seconds: 0,
      });
      entry.incidents += 1;
      entry.downtime_seconds = entry.downtime_seconds.saturating_add(downtime);
    }
  }

  let mut top_failing_checks: Vec<FailingCheckSummary> = by_check.into_values().collect();
  top_failing_checks.sort_by(|a, b| {
    b.incidents
      .cmp(&a.incidents)
      .then_with(|| b.downtime_seconds.cmp(&a.downtime_seconds))
      .then_with(|| a.check_name.cmp(&b.check_name))
  });
  top_failing_checks.truncate(10);

  IncidentSummary {
    incidents_total,
    incidents_open,
    incidents_resolved,
    mtta_seconds: (ack_count > 0).then(|| ack_seconds_sum / f64::from(ack_count)),
    mttr_seconds: (resolve_count > 0).then(|| resolve_seconds_sum / f64::from(resolve_count)),
    top_failing_checks,
  }
}

/// Get reliability metrics.
///
/// Incident volume, MTTA, MTTR, failure cause distribution and top failing
/// checks across the organization (or one project) over the last 1 to 90 days.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/reports/reliability", tag = "reports",
  params(("org" = String, Path), ReliabilityQuery), responses((status = 200, body = ReliabilityReport)))]
async fn reliability(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(query): crate::extract::Query<ReliabilityQuery>,
) -> ApiResult<Json<ReliabilityReport>> {
  let days = query
    .days
    .unwrap_or(DEFAULT_RELIABILITY_DAYS)
    .clamp(MIN_RELIABILITY_DAYS, MAX_RELIABILITY_DAYS);
  let only = reached_project(&state, &access, query.project.as_deref())
    .await?
    .map(|project| vec![project]);
  let projects = only.as_deref().or(access.reachable());
  let now = Utc::now();
  let since = now - Duration::days(days);

  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let incident_rows = sqlx::query_as::<_, IncidentSample>(
    "SELECT i.status, i.opened_at, i.acknowledged_at, i.resolved_at,
            i.check_id, c.name AS check_name, p.slug AS project_slug
     FROM incidents i
     JOIN projects p ON p.id = i.project_id
     LEFT JOIN checks c ON c.id = i.check_id
     WHERE i.org_id = $1
       AND p.deleted_at IS NULL
       AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
       AND i.opened_at >= $3
       AND i.resolution IS DISTINCT FROM 'not_an_incident'",
  )
  .bind(access.org_id)
  .bind(projects)
  .bind(since)
  .fetch_all(&state.db)
  .await?;

  // Static SQL with bound parameters; kept as runtime query so SQLX_OFFLINE builds stay green until `just prepare`.
  let failure_causes = sqlx::query_as::<_, FailureCauseCount>(
    "SELECT coalesce(nullif(r.detail->'verdict'->>'kind', ''), nullif(r.error_cause, ''), 'unknown') AS kind,
            count(*)::bigint AS count
     FROM runs r
     JOIN checks c ON c.id = r.check_id
     JOIN projects p ON p.id = c.project_id
     WHERE r.org_id = $1
       AND p.deleted_at IS NULL
       AND ($2::uuid[] IS NULL OR c.project_id = ANY($2))
       AND r.id >= uuid_floor($3::timestamptz - interval '1 day')
       AND r.started_at >= $3
       AND r.status IN ('failed', 'error')
     GROUP BY 1
     ORDER BY 2 DESC, 1 ASC
     LIMIT 15",
  )
  .bind(access.org_id)
  .bind(projects)
  .bind(since)
  .fetch_all(&state.db)
  .await?;

  let summary = summarize_incidents(&incident_rows, now);
  Ok(Json(ReliabilityReport {
    days,
    from: since,
    to: now,
    incidents_total: summary.incidents_total,
    incidents_open: summary.incidents_open,
    incidents_resolved: summary.incidents_resolved,
    mtta_seconds: summary.mtta_seconds,
    mttr_seconds: summary.mttr_seconds,
    failure_causes,
    top_failing_checks: summary.top_failing_checks,
  }))
}

fn to_csv(report: &SlaReport) -> String {
  let mut out = String::from(
    "type,name,project,kind,tags,runs,failures,maintenance_runs,availability_percent,downtime_minutes,\
     budget_remaining_percent,target_percent,met,from,to,p95_ms,apdex\n",
  );
  let mut row = |kind: &str, name: &str, project: &str, check_kind: &str, tags: &str, figures: &Figures| {
    let number = |value: Option<f64>, scale: f64| value.map_or_default(|v| format!("{:.4}", v * scale));
    let fields = [
      kind.to_owned(),
      cell(name),
      cell(project),
      check_kind.to_owned(),
      cell(tags),
      figures.runs.to_string(),
      figures.failures.to_string(),
      figures.maintenance_runs.to_string(),
      number(figures.availability, 1.0),
      number(figures.downtime_minutes, 1.0),
      number(figures.budget_remaining, 100.0),
      report.target.to_string(),
      figures.met.map_or_default(|met| met.to_string()),
      report.from.to_rfc3339(),
      report.to.to_rfc3339(),
      figures.p95_ms.map_or_default(|v| format!("{v:.2}")),
      figures.apdex.map_or_default(|v| format!("{v:.3}")),
    ];
    let _ = writeln!(out, "{}", fields.join(","));
  };
  for check in &report.checks {
    row(
      "check",
      &check.name,
      &check.project,
      &check.kind,
      &check.tags.join(" "),
      &check.figures,
    );
  }
  for tag in &report.tags {
    row("tag", &tag.tag, "", "", "", &tag.figures);
  }
  row("overall", "", "", "", "", &report.overall);
  out
}

/// Quotes a value that needs it, and defuses one a spreadsheet would run as
/// a formula: check names are typed by users.
fn cell(value: &str) -> String {
  let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
    format!("'{value}")
  } else {
    value.to_owned()
  };
  if value.contains([',', '"', '\n', '\r']) {
    format!("\"{}\"", value.replace('"', "\"\""))
  } else {
    value
  }
}

#[cfg(test)]
mod tests {
  use chrono::{Duration, TimeZone, Utc};
  use ferricheck_core::stats::BUCKETS;
  use uuid::Uuid;

  use super::{
    DailyTotals, FiguresInput, IncidentSample, apdex_of, cell, compute_burn_down, figures, parse_month,
    summarize_incidents,
  };

  #[test]
  fn months_parse() {
    assert_eq!(parse_month("2026-10"), Some((2026, 10)));
    assert_eq!(parse_month("2026-13"), None);
    assert_eq!(parse_month("2026-1"), None);
    assert_eq!(parse_month("october"), None);
  }

  #[test]
  fn budget_follows_the_target() {
    let empty = [0_u32; BUCKETS];
    let met = figures(
      &FiguresInput {
        runs: 1000,
        failures: 1,
        degraded: 0,
        maintenance_runs: 0,
        availability: Some(99.9),
        histogram: &empty,
      },
      99.9,
      43_200.0,
    );
    assert_eq!(met.met, Some(true));
    assert!(
      met.budget_remaining.unwrap().abs() < 1e-9,
      "exactly on target spends the budget"
    );
    let half = figures(
      &FiguresInput {
        runs: 1000,
        failures: 0,
        degraded: 0,
        maintenance_runs: 0,
        availability: Some(99.95),
        histogram: &empty,
      },
      99.9,
      43_200.0,
    );
    assert!((half.budget_remaining.unwrap() - 0.5).abs() < 1e-9);
    assert!((half.downtime_minutes.unwrap() - 21.6).abs() < 1e-9);
    let over = figures(
      &FiguresInput {
        runs: 100,
        failures: 2,
        degraded: 0,
        maintenance_runs: 0,
        availability: Some(98.0),
        histogram: &empty,
      },
      99.0,
      60.0,
    );
    assert_eq!(over.met, Some(false));
    assert!(over.budget_remaining.unwrap() < 0.0, "overspent budgets go negative");
    let none = figures(
      &FiguresInput {
        runs: 0,
        failures: 0,
        degraded: 0,
        maintenance_runs: 0,
        availability: None,
        histogram: &empty,
      },
      99.9,
      60.0,
    );
    assert_eq!(none.met, None);
  }

  #[test]
  fn apdex_weights_degraded_half_and_rounds_to_three_decimals() {
    assert_eq!(apdex_of(0, 0, 0), None);
    assert_eq!(apdex_of(100, 0, 0), Some(1.0));
    assert_eq!(apdex_of(100, 0, 20), Some(0.9));
    assert_eq!(apdex_of(100, 10, 20), Some(0.8));
    assert_eq!(apdex_of(100, 100, 0), Some(0.0));
    assert_eq!(apdex_of(3, 0, 1), Some(0.833));
    assert_eq!(apdex_of(10, 8, 5), Some(0.1), "degraded clamps to passing runs");
  }

  #[test]
  fn burn_down_tracks_cumulative_downtime_against_budget() {
    let days = vec![
      DailyTotals {
        day: "2026-10-01".to_owned(),
        runs: 100,
        failures: 0,
      },
      DailyTotals {
        day: "2026-10-02".to_owned(),
        runs: 100,
        failures: 1,
      },
      DailyTotals {
        day: "2026-10-03".to_owned(),
        runs: 100,
        failures: 2,
      },
    ];
    // 30-day 99.9% target => 43.2 min budget.
    // Day 1: 0 min -> 100% remaining.
    // Day 2: 14.4 min -> (1 - 14.4/43.2)*100 = 66.6667% remaining.
    // Day 3: 28.8 min (cumulative 43.2 min) -> 0% remaining.
    let points = compute_burn_down(&days, 43.2, 43_200.0);
    assert_eq!(points.len(), 3);
    assert_eq!(points[0].date, "2026-10-01");
    assert!((points[0].downtime_minutes - 0.0).abs() < 1e-9);
    assert!((points[0].budget_remaining_pct - 100.0).abs() < 1e-9);
    assert!((points[1].downtime_minutes - 14.4).abs() < 1e-9);
    assert!((points[1].budget_remaining_pct - (200.0 / 3.0)).abs() < 1e-6);
    assert!((points[2].downtime_minutes - 28.8).abs() < 1e-9);
    assert!(points[2].budget_remaining_pct.abs() < 1e-9);
  }

  #[test]
  fn reliability_summary_computes_mtta_mttr_and_top_failing_checks() {
    let now = Utc.with_ymd_and_hms(2026, 10, 10, 12, 0, 0).unwrap();
    let check_a = Uuid::from_u128(1);
    let check_b = Uuid::from_u128(2);
    let rows = vec![
      IncidentSample {
        status: "resolved".to_owned(),
        opened_at: now - Duration::minutes(60),
        acknowledged_at: Some(now - Duration::minutes(55)), // 300s MTTA
        resolved_at: Some(now - Duration::minutes(40)),     // 1200s MTTR
        check_id: Some(check_a),
        check_name: Some("Checkout".to_owned()),
        project_slug: "web".to_owned(),
      },
      IncidentSample {
        status: "resolved".to_owned(),
        opened_at: now - Duration::minutes(30),
        acknowledged_at: Some(now - Duration::minutes(20)), // 600s MTTA
        resolved_at: Some(now - Duration::minutes(10)),     // 1200s MTTR
        check_id: Some(check_a),
        check_name: Some("Checkout".to_owned()),
        project_slug: "web".to_owned(),
      },
      IncidentSample {
        status: "open".to_owned(),
        opened_at: now - Duration::minutes(15), // 900s open downtime
        acknowledged_at: None,
        resolved_at: None,
        check_id: Some(check_b),
        check_name: Some("Search".to_owned()),
        project_slug: "api".to_owned(),
      },
    ];
    let summary = summarize_incidents(&rows, now);
    assert_eq!(summary.incidents_total, 3);
    assert_eq!(summary.incidents_open, 1);
    assert_eq!(summary.incidents_resolved, 2);
    assert!((summary.mtta_seconds.unwrap() - 450.0).abs() < 1e-6);
    assert!((summary.mttr_seconds.unwrap() - 1200.0).abs() < 1e-6);
    assert_eq!(summary.top_failing_checks.len(), 2);
    assert_eq!(summary.top_failing_checks[0].check_id, check_a);
    assert_eq!(summary.top_failing_checks[0].incidents, 2);
    assert_eq!(summary.top_failing_checks[0].downtime_seconds, 2400);
    assert_eq!(summary.top_failing_checks[1].check_id, check_b);
    assert_eq!(summary.top_failing_checks[1].incidents, 1);
    assert_eq!(summary.top_failing_checks[1].downtime_seconds, 900);
  }

  #[test]
  fn cells_are_quoted_and_defused() {
    assert_eq!(cell("Checkout"), "Checkout");
    assert_eq!(cell("a, b"), "\"a, b\"");
    assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    assert_eq!(cell("=HYPERLINK(1)"), "'=HYPERLINK(1)");
  }
}
