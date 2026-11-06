use std::collections::BTreeMap;
use std::fmt::Write as _;

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::state::AppState;

const DEFAULT_TARGET: f64 = 99.9;
/// Rollups are kept this long, so a longer range would read as missing data.
const MAX_RANGE_DAYS: i64 = 400;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(sla)).routes(routes!(sla_csv))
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

/// Turns counts into figures against the target, over `elapsed` minutes.
fn figures(
  runs: i64,
  failures: i64,
  maintenance_runs: i64,
  availability: Option<f64>,
  target: f64,
  elapsed: f64,
) -> Figures {
  let budget = 100.0 - target;
  Figures {
    runs,
    failures,
    maintenance_runs,
    availability,
    downtime_minutes: availability.map(|a| (100.0 - a) / 100.0 * elapsed),
    budget_remaining: availability.map(|a| {
      if budget > 0.0 {
        1.0 - (100.0 - a) / budget
      } else if a >= 100.0 {
        1.0
      } else {
        0.0
      }
    }),
    met: availability.map(|a| a >= target),
  }
}

fn availability_of(runs: i64, failures: i64) -> Option<f64> {
  (runs > 0).then(|| 100.0 * float(runs - failures) / float(runs))
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
  let (sum, count) = values.fold((0.0, 0_u32), |(sum, count), value| (sum + value, count + 1));
  (count > 0).then(|| sum / f64::from(count))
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

  let minutes = |span: Duration| float(span.num_seconds().max(0)) / 60.0;
  let elapsed = minutes(range.to.min(Utc::now()) - range.from);
  let mut checks = Vec::with_capacity(rows.len());
  let mut by_tag: BTreeMap<&str, Vec<&Totals>> = BTreeMap::new();
  for row in &rows {
    for tag in &row.tags {
      by_tag.entry(tag).or_default().push(row);
    }
  }
  let group = |members: &[&Totals]| {
    let (runs, failures) = members.iter().fold((0, 0), |(runs, failures), row| {
      let (r, f) = row.counted();
      (runs + r, failures + f)
    });
    let maintenance = members.iter().map(|row| row.maintenance_runs).sum();
    let availability = mean(members.iter().filter_map(|row| {
      let (r, f) = row.counted();
      availability_of(r, f)
    }));
    figures(runs, failures, maintenance, availability, target, elapsed)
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
  for row in &rows {
    let (runs, failures) = row.counted();
    checks.push(CheckSla {
      check_id: row.check_id,
      name: row.name.clone(),
      kind: row.kind.clone(),
      project_id: row.project_id,
      project: row.project.clone(),
      project_slug: row.project_slug.clone(),
      tags: row.tags.clone(),
      figures: figures(
        runs,
        failures,
        row.maintenance_runs,
        availability_of(runs, failures),
        target,
        elapsed,
      ),
    });
  }
  Ok((
    SlaReport {
      from: range.from,
      to: range.to,
      timezone: range.timezone,
      target,
      budget_minutes: (100.0 - target) / 100.0 * minutes(range.to - range.from),
      overall,
      checks,
      tags,
    },
    range.label,
  ))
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

fn to_csv(report: &SlaReport) -> String {
  let mut out = String::from(
    "type,name,project,kind,tags,runs,failures,maintenance_runs,availability_percent,downtime_minutes,\
     budget_remaining_percent,target_percent,met,from,to\n",
  );
  let mut row = |kind: &str, name: &str, project: &str, check_kind: &str, tags: &str, figures: &Figures| {
    let number = |value: Option<f64>, scale: f64| value.map(|v| format!("{:.4}", v * scale)).unwrap_or_default();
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
      figures.met.map(|met| met.to_string()).unwrap_or_default(),
      report.from.to_rfc3339(),
      report.to.to_rfc3339(),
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
  use super::{cell, figures, parse_month};

  #[test]
  fn months_parse() {
    assert_eq!(parse_month("2026-10"), Some((2026, 10)));
    assert_eq!(parse_month("2026-13"), None);
    assert_eq!(parse_month("2026-1"), None);
    assert_eq!(parse_month("october"), None);
  }

  #[test]
  fn budget_follows_the_target() {
    let met = figures(1000, 1, 0, Some(99.9), 99.9, 43_200.0);
    assert_eq!(met.met, Some(true));
    assert!(
      met.budget_remaining.unwrap().abs() < 1e-9,
      "exactly on target spends the budget"
    );
    let half = figures(1000, 0, 0, Some(99.95), 99.9, 43_200.0);
    assert!((half.budget_remaining.unwrap() - 0.5).abs() < 1e-9);
    assert!((half.downtime_minutes.unwrap() - 21.6).abs() < 1e-9);
    let over = figures(100, 2, 0, Some(98.0), 99.0, 60.0);
    assert_eq!(over.met, Some(false));
    assert!(over.budget_remaining.unwrap() < 0.0, "overspent budgets go negative");
    assert_eq!(figures(0, 0, 0, None, 99.9, 60.0).met, None);
  }

  #[test]
  fn cells_are_quoted_and_defused() {
    assert_eq!(cell("Checkout"), "Checkout");
    assert_eq!(cell("a, b"), "\"a, b\"");
    assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    assert_eq!(cell("=HYPERLINK(1)"), "'=HYPERLINK(1)");
  }
}
