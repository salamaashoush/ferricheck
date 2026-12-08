//! Pure multi-window SLO aggregation, burn-rate evaluation, and alert payload
//! formatting.
//!
//! Combines coarse hourly rollups (`check_stats_hourly`) for long compliance
//! windows (7–90 days) with high-resolution recent minute buckets (from the
//! current weekly `runs` partition) so fast 5-minute burn-rate alerts fire
//! within a minute of an outage and clear immediately upon recovery without
//! double-counting the current hour.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};

use chrono::{DateTime, Duration, TimeZone as _, Utc};
use ferricheck_core::slo::{
  BurnRateRule, BurnRateVerdict, SliKind, SloAlertTransition, SloDefinition, SloEvaluation, WindowCounts,
};
use ferricheck_core::stats::{BUCKET_BOUNDS_MS, bucket_of};
use ferricheck_core::{RunStatus, Severity};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres};
use uuid::Uuid;

use crate::events::{EventKind, publish};

/// Hourly aggregate matching a row of `check_stats_hourly`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourlyBucket {
  /// Start of the UTC hour (`[hour, hour + 1h)`).
  pub hour: DateTime<Utc>,
  pub runs: u64,
  pub failures: u64,
  #[serde(default)]
  pub maintenance_runs: u64,
  #[serde(default)]
  pub maintenance_failures: u64,
  /// Optional latency histogram using `ferricheck_core::stats::BUCKET_BOUNDS_MS`.
  #[serde(default)]
  pub histogram: Vec<u32>,
  /// Optional exact count of judged non-maintenance runs violating a latency budget.
  #[serde(default)]
  pub slow_runs: Option<u64>,
}

impl HourlyBucket {
  /// Judged non-maintenance counts for `sli`.
  #[must_use]
  pub fn judged_counts(&self, sli: SliKind) -> WindowCounts {
    let total = self.runs.saturating_sub(self.maintenance_runs);
    let failures = self.failures.saturating_sub(self.maintenance_failures).min(total);
    let bad = match sli {
      SliKind::Availability => failures,
      SliKind::LatencyBudget { threshold_ms } => {
        if let Some(slow) = self.slow_runs {
          slow.max(failures).min(total)
        } else if !self.histogram.is_empty() {
          estimate_exceeding_threshold(&self.histogram, threshold_ms)
            .max(failures)
            .min(total)
        } else {
          failures
        }
      },
    };
    WindowCounts::new(total, bad)
  }
}

/// High-resolution one-minute bucket built from recent rows of `runs`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinuteBucket {
  /// Start of the UTC minute (`[minute, minute + 1m)`).
  pub minute: DateTime<Utc>,
  pub runs: u64,
  pub failures: u64,
  /// Judged non-maintenance runs that violated a latency SLI (failed or slow).
  #[serde(default)]
  pub slow_runs: u64,
  #[serde(default)]
  pub maintenance_runs: u64,
  #[serde(default)]
  pub maintenance_failures: u64,
}

impl MinuteBucket {
  /// Judged non-maintenance counts for `sli`.
  #[must_use]
  pub fn judged_counts(&self, sli: SliKind) -> WindowCounts {
    let total = self.runs.saturating_sub(self.maintenance_runs);
    let failures = self.failures.saturating_sub(self.maintenance_failures).min(total);
    let bad = match sli {
      SliKind::Availability => failures,
      SliKind::LatencyBudget { .. } => self.slow_runs.max(failures).min(total),
    };
    WindowCounts::new(total, bad)
  }
}

/// One raw judged run used to construct recent [`MinuteBucket`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSample {
  pub started_at: DateTime<Utc>,
  pub status: RunStatus,
  pub duration_ms: u32,
  pub in_maintenance: bool,
}

/// Truncates `ts` down to the start of its UTC minute.
#[must_use]
pub fn minute_floor(ts: DateTime<Utc>) -> DateTime<Utc> {
  let secs = ts.timestamp().div_euclid(60) * 60;
  Utc.timestamp_opt(secs, 0).single().unwrap_or(ts)
}

/// Aggregates raw [`RunSample`]s into chronologically sorted [`MinuteBucket`]s
/// for `sli`.
#[must_use]
pub fn bucket_samples(samples: &[RunSample], sli: SliKind) -> Vec<MinuteBucket> {
  let mut by_minute: BTreeMap<DateTime<Utc>, MinuteBucket> = BTreeMap::new();
  for sample in samples {
    let minute = minute_floor(sample.started_at);
    let entry = by_minute.entry(minute).or_insert_with(|| MinuteBucket {
      minute,
      ..MinuteBucket::default()
    });
    entry.runs = entry.runs.saturating_add(1);
    let failed = sample.status.is_failure();
    if failed {
      entry.failures = entry.failures.saturating_add(1);
    }
    if sample.in_maintenance {
      entry.maintenance_runs = entry.maintenance_runs.saturating_add(1);
      if failed {
        entry.maintenance_failures = entry.maintenance_failures.saturating_add(1);
      }
    } else if sli.is_bad_run(sample.status, sample.duration_ms) {
      entry.slow_runs = entry.slow_runs.saturating_add(1);
    }
  }
  by_minute.into_values().collect()
}

/// Estimates how many runs in a `check_stats_hourly` latency histogram exceeded
/// `threshold_ms`. Buckets strictly above `threshold_ms` are counted in full;
/// the bucket straddling `threshold_ms` is linearly interpolated.
#[must_use]
#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "interpolated count and rounded positive minutes are finite non-negative values cast to u64"
)]
pub fn estimate_exceeding_threshold(histogram: &[u32], threshold_ms: u32) -> u64 {
  let target_bucket = bucket_of(threshold_ms);
  let mut exceeding = 0_u64;
  for (index, &count) in histogram.iter().enumerate() {
    if count == 0 {
      continue;
    }
    if index > target_bucket {
      exceeding = exceeding.saturating_add(u64::from(count));
    } else if index == target_bucket
      && let Some(&upper) = BUCKET_BOUNDS_MS.get(index)
      && threshold_ms < upper
    {
      let lower = if index == 0 { 0 } else { BUCKET_BOUNDS_MS[index - 1] };
      let span = f64::from(upper.saturating_sub(lower));
      if span > 0.0 {
        let above_fraction = f64::from(upper - threshold_ms) / span;
        let partial = (f64::from(count) * above_fraction).round().max(0.0) as u64;
        exceeding = exceeding.saturating_add(partial);
      }
    }
  }
  exceeding
}

/// Combined historical rollups and recent minute-level buckets for one SLO.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BucketedHistory {
  pub hourly: Vec<HourlyBucket>,
  pub minutes: Vec<MinuteBucket>,
  /// Optional explicit cutover timestamp where `minutes` supersedes `hourly`.
  /// Defaults to the earliest timestamp in `minutes` when `None`.
  pub recent_since: Option<DateTime<Utc>>,
}

impl BucketedHistory {
  /// Creates a [`BucketedHistory`] from hourly rollups and recent minute buckets.
  #[must_use]
  pub const fn new(hourly: Vec<HourlyBucket>, minutes: Vec<MinuteBucket>) -> Self {
    Self {
      hourly,
      minutes,
      recent_since: None,
    }
  }

  /// Sets an explicit handoff boundary between `hourly` and `minutes`.
  #[must_use]
  pub const fn with_recent_since(mut self, recent_since: DateTime<Utc>) -> Self {
    self.recent_since = Some(recent_since);
    self
  }

  /// Sums judged non-maintenance counts across `[now - window, now)`.
  ///
  /// Any hourly bucket overlapping the `minutes` coverage (`hour + 1h > split`)
  /// is excluded so partial current-hour rollups are never double-counted.
  #[must_use]
  pub fn window_counts(&self, now: DateTime<Utc>, window: Duration, sli: SliKind) -> WindowCounts {
    let start = now - window;
    let split = self
      .recent_since
      .or_else(|| self.minutes.iter().map(|bucket| bucket.minute).min());

    let mut acc = WindowCounts::default();

    for bucket in &self.hourly {
      if bucket.hour < start || bucket.hour >= now {
        continue;
      }
      if let Some(cutoff) = split
        && bucket.hour + Duration::hours(1) > cutoff
      {
        continue;
      }
      acc = acc.saturating_add(bucket.judged_counts(sli));
    }

    for bucket in &self.minutes {
      if bucket.minute < start || bucket.minute >= now {
        continue;
      }
      if let Some(cutoff) = split
        && bucket.minute < cutoff
      {
        continue;
      }
      acc = acc.saturating_add(bucket.judged_counts(sli));
    }

    acc
  }
}

/// Evaluates `def` at timestamp `now` against `history`, computing both the full
/// rolling compliance window and every multi-window burn-rate rule.
#[must_use]
pub fn evaluate_slo(
  def: &SloDefinition,
  history: &BucketedHistory,
  now: DateTime<Utc>,
  previous_firing: Option<Severity>,
) -> SloEvaluation {
  let full_window = Duration::days(i64::from(def.window_days));
  let full_counts = history.window_counts(now, full_window, def.sli_kind);
  def.evaluate_with(full_counts, previous_firing, |minutes| {
    history.window_counts(now, Duration::minutes(i64::from(minutes)), def.sli_kind)
  })
}

/// Alert lifecycle event emitted when an SLO transitions state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SloAlertEvent {
  BurnRateFiring,
  BurnRateResolved,
}

impl SloAlertEvent {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::BurnRateFiring => "slo.burn_rate.firing",
      Self::BurnRateResolved => "slo.burn_rate.resolved",
    }
  }

  /// Short alert lifecycle state (`"firing"` or `"resolved"`).
  #[must_use]
  pub const fn state(self) -> &'static str {
    match self {
      Self::BurnRateFiring => "firing",
      Self::BurnRateResolved => "resolved",
    }
  }
}

/// Human-readable alert or recovery notification payload for an SLO transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloAlertPayload {
  pub event: SloAlertEvent,
  pub slo_id: Uuid,
  pub slo_name: String,
  #[serde(default)]
  pub project_id: Uuid,
  pub project: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub severity: Option<Severity>,
  pub title: String,
  pub summary: String,
  pub target_pct: f64,
  pub attainment_pct: f64,
  #[serde(default)]
  pub burn_rate: f64,
  pub budget_remaining_pct: f64,
  pub budget_consumed_pct: f64,
  #[serde(default)]
  pub window_days: u16,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exhaustion_eta_minutes: Option<f64>,
  pub firing_rules: Vec<BurnRateVerdict>,
  pub evaluated_at: DateTime<Utc>,
}

impl SloAlertPayload {
  /// Formats this transition as a `{ type, timestamp, data }` notification
  /// payload for the `notifications` outbox pipeline.
  #[must_use]
  pub fn notification_body(&self) -> serde_json::Value {
    json!({
      "type": self.event.as_str(),
      "timestamp": self.evaluated_at,
      "data": {
        "sloId": self.slo_id,
        "sloName": self.slo_name,
        "projectId": self.project_id,
        "project": self.project,
        "state": self.event.state(),
        "severity": self.severity.map(Severity::as_str),
        "title": self.title,
        "summary": self.summary,
        "targetPct": self.target_pct,
        "attainmentPct": self.attainment_pct,
        "burnRate": self.burn_rate,
        "budgetRemainingPct": self.budget_remaining_pct,
        "budgetConsumedPct": self.budget_consumed_pct,
        "windowDays": self.window_days,
        "window": format!("{}d", self.window_days),
        "exhaustionEtaMinutes": self.exhaustion_eta_minutes,
        "firingRules": self.firing_rules,
        "evaluatedAt": self.evaluated_at,
      }
    })
  }
}

/// Maps an SLO transition to the `(route_event, route_severity)` pair matched
/// against `alert_routes.events` and `alert_routes.severities`.
#[must_use]
pub const fn route_filter_for_transition(
  event: SloAlertEvent,
  current_severity: Option<Severity>,
  previous_severity: Option<Severity>,
) -> (&'static str, &'static str) {
  match event {
    SloAlertEvent::BurnRateFiring => {
      let severity = match current_severity {
        Some(severity) => severity,
        None => Severity::Major,
      };
      ("opened", severity.as_str())
    },
    SloAlertEvent::BurnRateResolved => {
      let severity = match previous_severity {
        Some(severity) => severity,
        None => Severity::Major,
      };
      ("resolved", severity.as_str())
    },
  }
}

/// Formats a duration in minutes for human-readable alerts (`45m`, `2h 30m`, `3d 4h`).
#[must_use]
#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "interpolated count and rounded positive minutes are finite non-negative values cast to u64"
)]
pub fn format_duration_minutes(minutes: f64) -> String {
  if !minutes.is_finite() || minutes <= 0.0 {
    return "0m".to_owned();
  }
  let total_mins = minutes.round() as u64;
  let days = total_mins / (24 * 60);
  let hours = (total_mins % (24 * 60)) / 60;
  let mins = total_mins % 60;
  if days > 0 {
    if hours > 0 {
      format!("{days}d {hours}h")
    } else {
      format!("{days}d")
    }
  } else if hours > 0 {
    if mins > 0 {
      format!("{hours}h {mins}m")
    } else {
      format!("{hours}h")
    }
  } else {
    format!("{mins}m")
  }
}

const fn severity_label(severity: Severity) -> &'static str {
  match severity {
    Severity::Critical => "CRITICAL",
    Severity::Major => "MAJOR",
    Severity::Minor => "MINOR",
  }
}

/// Builds a human-readable alert or recovery payload when `evaluation.transition`
/// is [`SloAlertTransition::Firing`] or [`SloAlertTransition::Resolved`].
/// Returns `None` for [`SloAlertTransition::NoChange`].
#[must_use]
pub fn format_alert_payload(
  slo_id: Uuid,
  project_id: Uuid,
  project: &str,
  def: &SloDefinition,
  evaluation: &SloEvaluation,
  evaluated_at: DateTime<Utc>,
) -> Option<SloAlertPayload> {
  match evaluation.transition {
    SloAlertTransition::NoChange => None,
    SloAlertTransition::Firing(severity) => {
      let firing_rules: Vec<BurnRateVerdict> = evaluation.verdicts.iter().filter(|v| v.firing).cloned().collect();
      let peak_rate = firing_rules.iter().map(|v| v.long_burn_rate).fold(0.0_f64, f64::max);
      let title = format!(
        "[{}] SLO \"{}\" burning error budget at {peak_rate:.1}x",
        severity_label(severity),
        def.name
      );
      let mut summary = format!(
        "Project {project}: SLO \"{}\" ({:.3}% target over {}d) is at {:.3}% attainment with {:.1}% error budget remaining.",
        def.name, def.target_pct, def.window_days, evaluation.attainment_pct, evaluation.budget_remaining_pct
      );
      if let Some(eta) = evaluation.exhaustion_eta_minutes {
        if eta <= 0.0 {
          summary.push_str(" Error budget is already exhausted.");
        } else {
          let _ = write!(
            summary,
            " Estimated budget exhaustion in {}.",
            format_duration_minutes(eta)
          );
        }
      }
      if !firing_rules.is_empty() {
        summary.push_str(" Firing rules:");
        for rule in &firing_rules {
          let _ = write!(
            summary,
            " {} ({}m={:.1}x, {}m={:.1}x, threshold {:.1}x);",
            rule.rule_name,
            rule.long_window_minutes,
            rule.long_burn_rate,
            rule.short_window_minutes,
            rule.short_burn_rate,
            rule.burn_rate_threshold
          );
        }
        summary.pop();
        summary.push('.');
      }
      Some(SloAlertPayload {
        event: SloAlertEvent::BurnRateFiring,
        slo_id,
        slo_name: def.name.clone(),
        project_id,
        project: project.to_owned(),
        severity: Some(severity),
        title,
        summary,
        target_pct: def.target_pct,
        attainment_pct: evaluation.attainment_pct,
        burn_rate: peak_rate,
        budget_remaining_pct: evaluation.budget_remaining_pct,
        budget_consumed_pct: evaluation.budget_consumed_pct,
        window_days: def.window_days,
        exhaustion_eta_minutes: evaluation.exhaustion_eta_minutes,
        firing_rules,
        evaluated_at,
      })
    },
    SloAlertTransition::Resolved => {
      let title = format!("SLO \"{}\" burn rate recovered", def.name);
      let summary = format!(
        "Project {project}: SLO \"{}\" ({:.3}% target over {}d) burn rate alert resolved. Current attainment is {:.3}% with {:.1}% error budget remaining.",
        def.name, def.target_pct, def.window_days, evaluation.attainment_pct, evaluation.budget_remaining_pct
      );
      Some(SloAlertPayload {
        event: SloAlertEvent::BurnRateResolved,
        slo_id,
        slo_name: def.name.clone(),
        project_id,
        project: project.to_owned(),
        severity: None,
        title,
        summary,
        target_pct: def.target_pct,
        attainment_pct: evaluation.attainment_pct,
        burn_rate: 0.0,
        budget_remaining_pct: evaluation.budget_remaining_pct,
        budget_consumed_pct: evaluation.budget_consumed_pct,
        window_days: def.window_days,
        exhaustion_eta_minutes: evaluation.exhaustion_eta_minutes,
        firing_rules: Vec::new(),
        evaluated_at,
      })
    },
  }
}

impl fmt::Display for SloAlertPayload {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}\n{}", self.title, self.summary)
  }
}

/// Truncates `ts` down to the start of its UTC hour.
#[must_use]
pub fn hour_floor(ts: DateTime<Utc>) -> DateTime<Utc> {
  let secs = ts.timestamp().div_euclid(3_600) * 3_600;
  Utc.timestamp_opt(secs, 0).single().unwrap_or(ts)
}

/// Persisted Service Level Objective row from the `slos` table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SloRow {
  pub id: Uuid,
  pub org_id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub description: String,
  pub check_ids: Vec<Uuid>,
  pub sli_kind: String,
  pub latency_threshold_ms: Option<i32>,
  pub target_pct: f64,
  pub window_days: i32,
  pub burn_rate_rules: serde_json::Value,
  pub min_runs_for_alert: i32,
  pub enabled: bool,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

impl SloRow {
  /// Parses the persisted `sli_kind` + `latency_threshold_ms` into a core [`SliKind`].
  #[must_use]
  pub fn parse_sli_kind(&self) -> SliKind {
    match self.sli_kind.as_str() {
      "latency_budget" => {
        let threshold_ms = self
          .latency_threshold_ms
          .and_then(|ms| u32::try_from(ms).ok())
          .filter(|&ms| ms > 0)
          .unwrap_or(1);
        SliKind::LatencyBudget { threshold_ms }
      },
      _ => SliKind::Availability,
    }
  }

  /// Parses the persisted JSONB `burn_rate_rules` array.
  #[must_use]
  pub fn parse_burn_rate_rules(&self) -> Vec<BurnRateRule> {
    serde_json::from_value(self.burn_rate_rules.clone()).unwrap_or_default()
  }

  /// Builds the core [`SloDefinition`] used by the pure evaluation engine.
  #[must_use]
  pub fn to_definition(&self) -> SloDefinition {
    SloDefinition {
      name: self.name.clone(),
      target_pct: self.target_pct,
      window_days: u16::try_from(self.window_days.clamp(1, 365)).unwrap_or(28),
      sli_kind: self.parse_sli_kind(),
      burn_rate_rules: self.parse_burn_rate_rules(),
      min_runs_for_alert: u64::try_from(self.min_runs_for_alert.max(1)).unwrap_or(20),
    }
  }
}

/// Persisted burn-rate alert state for one rule of an SLO (`slo_alert_states`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SloAlertState {
  pub rule_name: String,
  pub firing: bool,
  pub fired_at: Option<DateTime<Utc>>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub last_burn_rate_long: Option<f64>,
  pub last_burn_rate_short: Option<f64>,
  pub updated_at: DateTime<Utc>,
}

const fn severity_rank(severity: Severity) -> u8 {
  match severity {
    Severity::Critical => 3,
    Severity::Major => 2,
    Severity::Minor => 1,
  }
}

fn previous_firing_severity(rules: &[BurnRateRule], states: &[SloAlertState]) -> Option<Severity> {
  let severity_by_rule: HashMap<&str, Severity> =
    rules.iter().map(|rule| (rule.name.as_str(), rule.severity)).collect();
  let mut highest: Option<Severity> = None;
  for state in states {
    if !state.firing {
      continue;
    }
    if let Some(&candidate) = severity_by_rule.get(state.rule_name.as_str()) {
      highest = match highest {
        Some(existing) if severity_rank(existing) >= severity_rank(candidate) => Some(existing),
        _ => Some(candidate),
      };
    }
  }
  highest
}

/// Loads all persisted [`SloAlertState`] rows for `slo_id`, ordered by rule name.
pub async fn load_slo_alert_states<'e, E>(executor: E, slo_id: Uuid) -> Result<Vec<SloAlertState>, sqlx::Error>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query_as!(
    SloAlertState,
    "SELECT rule_name, firing, fired_at, resolved_at, last_burn_rate_long, last_burn_rate_short, updated_at
     FROM slo_alert_states
     WHERE slo_id = $1
     ORDER BY rule_name",
    slo_id,
  )
  .fetch_all(executor)
  .await
}

/// Which checks an SLO covers: either an explicit list or every check in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SloCheckScope<'a> {
  Explicit(&'a [Uuid]),
  AllProjectChecks(Uuid),
}

impl<'a> SloCheckScope<'a> {
  /// Classifies a configured `check_ids` slice: empty means all checks in `project_id`.
  #[must_use]
  pub const fn from_configured(project_id: Uuid, check_ids: &'a [Uuid]) -> Self {
    if check_ids.is_empty() {
      Self::AllProjectChecks(project_id)
    } else {
      Self::Explicit(check_ids)
    }
  }
}

/// Resolves which check IDs an SLO covers, calling `load_project_checks` only
/// when `configured` is empty ("All project checks").
pub fn resolve_slo_check_ids<E>(
  project_id: Uuid,
  configured: &[Uuid],
  load_project_checks: impl FnOnce(Uuid) -> Result<Vec<Uuid>, E>,
) -> Result<Vec<Uuid>, E> {
  match SloCheckScope::from_configured(project_id, configured) {
    SloCheckScope::Explicit(ids) => Ok(ids.to_vec()),
    SloCheckScope::AllProjectChecks(pid) => load_project_checks(pid),
  }
}

/// Resolves the effective check IDs for an SLO against `conn`.
///
/// When `configured` is empty ("All project checks"), loads every check in
/// `project_id` belonging to a non-deleted project.
async fn resolve_check_ids_on(
  conn: &mut sqlx::PgConnection,
  project_id: Uuid,
  configured: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
  match SloCheckScope::from_configured(project_id, configured) {
    SloCheckScope::Explicit(ids) => Ok(ids.to_vec()),
    SloCheckScope::AllProjectChecks(pid) => {
      // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
      sqlx::query_scalar(
        "SELECT c.id
         FROM checks c
         JOIN projects p ON p.id = c.project_id
         WHERE c.project_id = $1
           AND p.deleted_at IS NULL
         ORDER BY c.id",
      )
      .bind(pid)
      .fetch_all(conn)
      .await
    },
  }
}

/// Loads historical hourly rollups (`check_stats_hourly`) and recent minute
/// buckets (from `runs`) for `check_ids` (or all checks in `project_id` when
/// `check_ids` is empty) over the full window required by `def`, aligned on a
/// UTC hour boundary so the current hour is never double-counted.
pub async fn load_slo_history(
  pool: &PgPool,
  project_id: Uuid,
  check_ids: &[Uuid],
  def: &SloDefinition,
  now: DateTime<Utc>,
) -> Result<BucketedHistory, sqlx::Error> {
  let mut conn = pool.acquire().await?;
  load_slo_history_on(&mut conn, project_id, check_ids, def, now).await
}

async fn load_slo_history_on(
  conn: &mut sqlx::PgConnection,
  project_id: Uuid,
  check_ids: &[Uuid],
  def: &SloDefinition,
  now: DateTime<Utc>,
) -> Result<BucketedHistory, sqlx::Error> {
  let resolved_check_ids = resolve_check_ids_on(conn, project_id, check_ids).await?;
  if resolved_check_ids.is_empty() {
    return Ok(BucketedHistory::default());
  }
  let check_ids = resolved_check_ids.as_slice();

  let max_rule_minutes = def
    .burn_rate_rules
    .iter()
    .map(|rule| i64::from(rule.long_window_minutes))
    .max()
    .unwrap_or(0);
  let full_window = Duration::days(i64::from(def.window_days));
  let max_window = full_window.max(Duration::minutes(max_rule_minutes));
  let hourly_since = hour_floor(now - max_window);
  let recent_since = hour_floor(now - Duration::hours(24)).max(hourly_since);

  let hourly = if hourly_since < recent_since {
    let rows = sqlx::query!(
      r#"SELECT hour,
                coalesce(sum(runs), 0)::bigint AS "runs!",
                coalesce(sum(failures), 0)::bigint AS "failures!",
                coalesce(sum(maintenance_runs), 0)::bigint AS "maintenance_runs!",
                coalesce(sum(maintenance_failures), 0)::bigint AS "maintenance_failures!",
                coalesce(histogram_sum(histogram), '{}') AS "histogram!"
         FROM check_stats_hourly
         WHERE check_id = ANY($1)
           AND hour >= $2
           AND hour < $3
         GROUP BY hour
         ORDER BY hour"#,
      check_ids,
      hourly_since,
      recent_since,
    )
    .fetch_all(&mut *conn)
    .await?;

    rows
      .into_iter()
      .map(|row| HourlyBucket {
        hour: row.hour,
        runs: u64::try_from(row.runs).unwrap_or(0),
        failures: u64::try_from(row.failures).unwrap_or(0),
        maintenance_runs: u64::try_from(row.maintenance_runs).unwrap_or(0),
        maintenance_failures: u64::try_from(row.maintenance_failures).unwrap_or(0),
        histogram: row
          .histogram
          .into_iter()
          .map(|count| u32::try_from(count).unwrap_or(0))
          .collect(),
        slow_runs: None,
      })
      .collect()
  } else {
    Vec::new()
  };

  let run_id_floor = crate::engine::history::uuid_floor(recent_since - Duration::hours(1));
  let recent_rows = sqlx::query!(
    r#"SELECT r.started_at, r.status, r.duration_ms, r.in_maintenance
       FROM runs r
       WHERE r.check_id = ANY($1)
         AND r.id >= $2
         AND r.started_at >= $3
         AND r.started_at < $4
         AND coalesce(r.error_cause, '') <> 'platform'
         AND NOT EXISTS (SELECT 1 FROM runs retry WHERE retry.retry_of = r.id)
       ORDER BY r.started_at"#,
    check_ids,
    run_id_floor,
    recent_since,
    now,
  )
  .fetch_all(&mut *conn)
  .await?;

  let samples: Vec<RunSample> = recent_rows
    .into_iter()
    .map(|row| RunSample {
      started_at: row.started_at,
      status: row.status.parse::<RunStatus>().unwrap_or(RunStatus::Error),
      duration_ms: u32::try_from(row.duration_ms).unwrap_or(0),
      in_maintenance: row.in_maintenance,
    })
    .collect();
  let minutes = bucket_samples(&samples, def.sli_kind);

  Ok(BucketedHistory::new(hourly, minutes).with_recent_since(recent_since))
}

/// Evaluates `slo` at `now` against `check_stats_hourly`, recent `runs`, and
/// the SLO's currently persisted `slo_alert_states`.
pub async fn evaluate_slo_from_db(
  pool: &PgPool,
  slo: &SloRow,
  now: DateTime<Utc>,
) -> Result<SloEvaluation, sqlx::Error> {
  let def = slo.to_definition();
  let states = load_slo_alert_states(pool, slo.id).await?;
  let previous_firing = previous_firing_severity(&def.burn_rate_rules, &states);
  let history = load_slo_history(pool, slo.project_id, &slo.check_ids, &def, now).await?;
  Ok(evaluate_slo(&def, &history, now, previous_firing))
}

/// Persists firing and resolved burn-rate rule transitions into
/// `slo_alert_states` within an existing transaction.
pub async fn sync_slo_alert_states_in_tx(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  slo_id: Uuid,
  evaluation: &SloEvaluation,
  now: DateTime<Utc>,
) -> Result<Vec<SloAlertState>, sqlx::Error> {
  let active_names: Vec<String> = evaluation
    .verdicts
    .iter()
    .map(|verdict| verdict.rule_name.clone())
    .collect();

  sqlx::query!(
    "DELETE FROM slo_alert_states
     WHERE slo_id = $1 AND NOT (rule_name = ANY($2))",
    slo_id,
    &active_names,
  )
  .execute(&mut **tx)
  .await?;

  for verdict in &evaluation.verdicts {
    let fired_at = verdict.firing.then_some(now);
    sqlx::query!(
      r#"INSERT INTO slo_alert_states (
           slo_id, rule_name, firing, fired_at, resolved_at, last_burn_rate_long, last_burn_rate_short, updated_at
         )
         VALUES ($1, $2, $3, $4, NULL, $5, $6, $7)
         ON CONFLICT (slo_id, rule_name) DO UPDATE SET
           firing = EXCLUDED.firing,
           fired_at = CASE
             WHEN EXCLUDED.firing AND NOT slo_alert_states.firing THEN EXCLUDED.updated_at
             ELSE slo_alert_states.fired_at
           END,
           resolved_at = CASE
             WHEN NOT EXCLUDED.firing AND slo_alert_states.firing THEN EXCLUDED.updated_at
             WHEN EXCLUDED.firing THEN NULL
             ELSE slo_alert_states.resolved_at
           END,
           last_burn_rate_long = EXCLUDED.last_burn_rate_long,
           last_burn_rate_short = EXCLUDED.last_burn_rate_short,
           updated_at = EXCLUDED.updated_at"#,
      slo_id,
      verdict.rule_name,
      verdict.firing,
      fired_at,
      verdict.long_burn_rate,
      verdict.short_burn_rate,
      now,
    )
    .execute(&mut **tx)
    .await?;
  }

  load_slo_alert_states(&mut **tx, slo_id).await
}

/// Persists firing and resolved transitions from `evaluation` into
/// `slo_alert_states` in its own transaction and returns the updated states.
pub async fn sync_slo_alert_states(
  pool: &PgPool,
  slo_id: Uuid,
  evaluation: &SloEvaluation,
  now: DateTime<Utc>,
) -> Result<Vec<SloAlertState>, sqlx::Error> {
  let mut tx = pool.begin().await?;
  let states = sync_slo_alert_states_in_tx(&mut tx, slo_id, evaluation, now).await?;
  tx.commit().await?;
  Ok(states)
}

/// Loads one project SLO by id, evaluates it live against `check_stats_hourly`
/// and recent `runs`, and returns its row, evaluation, and current alert states.
pub async fn evaluate_project_slo(
  pool: &PgPool,
  project_id: Uuid,
  slo_id: Uuid,
  now: DateTime<Utc>,
) -> Result<Option<(SloRow, SloEvaluation, Vec<SloAlertState>)>, sqlx::Error> {
  let row = sqlx::query_as!(
    SloRow,
    "SELECT id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
            target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at
     FROM slos
     WHERE id = $1 AND project_id = $2",
    slo_id,
    project_id,
  )
  .fetch_optional(pool)
  .await?;
  let Some(row) = row else {
    return Ok(None);
  };
  let def = row.to_definition();
  let states = load_slo_alert_states(pool, row.id).await?;
  let previous_firing = previous_firing_severity(&def.burn_rate_rules, &states);
  let history = load_slo_history(pool, row.project_id, &row.check_ids, &def, now).await?;
  let evaluation = evaluate_slo(&def, &history, now, previous_firing);
  Ok(Some((row, evaluation, states)))
}

struct EnabledSloClaim {
  id: Uuid,
  org_id: Uuid,
  project_id: Uuid,
  project_slug: String,
  name: String,
  description: String,
  check_ids: Vec<Uuid>,
  sli_kind: String,
  latency_threshold_ms: Option<i32>,
  target_pct: f64,
  window_days: i32,
  burn_rate_rules: serde_json::Value,
  min_runs_for_alert: i32,
  enabled: bool,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
}

impl EnabledSloClaim {
  fn into_parts(self) -> (SloRow, String) {
    let slug = self.project_slug;
    let row = SloRow {
      id: self.id,
      org_id: self.org_id,
      project_id: self.project_id,
      name: self.name,
      description: self.description,
      check_ids: self.check_ids,
      sli_kind: self.sli_kind,
      latency_threshold_ms: self.latency_threshold_ms,
      target_pct: self.target_pct,
      window_days: self.window_days,
      burn_rate_rules: self.burn_rate_rules,
      min_runs_for_alert: self.min_runs_for_alert,
      enabled: self.enabled,
      created_at: self.created_at,
      updated_at: self.updated_at,
    };
    (row, slug)
  }
}

/// A matched `alert_routes` entry (explicit or fallback).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MatchedAlertRoute {
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  pub fallback: bool,
  pub events: Vec<String>,
}

/// One target row from `escalation_targets` across any step of a policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct PolicyTarget {
  pub policy_id: Uuid,
  pub position: i16,
  pub channel_id: Option<Uuid>,
  pub schedule_id: Option<Uuid>,
  pub user_id: Option<Uuid>,
}

/// Resolved notification recipients for an SLO burn-rate transition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedSloRecipients {
  pub channels: Vec<Uuid>,
  pub users: Vec<Uuid>,
  pub notify_admins: bool,
}

impl ResolvedSloRecipients {
  fn is_empty(&self) -> bool {
    self.channels.is_empty() && self.users.is_empty() && !self.notify_admins
  }
}

/// Expands a single escalation policy to ONLY the lowest `position` step that
/// resolves to at least one active recipient (channel, on-call responder, or
/// direct member) so higher escalation tiers are not paged simultaneously.
fn expand_policy_first_active_step(
  policy_id: Uuid,
  policy_targets: &[PolicyTarget],
  on_call_by_schedule: &BTreeMap<Uuid, Option<Uuid>>,
  active_channels: &BTreeSet<Uuid>,
  active_members: &BTreeSet<Uuid>,
  out: &mut ResolvedSloRecipients,
) {
  let mut steps: BTreeMap<i16, Vec<&PolicyTarget>> = BTreeMap::new();
  for target in policy_targets.iter().filter(|target| target.policy_id == policy_id) {
    steps.entry(target.position).or_default().push(target);
  }
  for step_targets in steps.into_values() {
    let mut step_channels = Vec::new();
    let mut step_users = Vec::new();
    for target in step_targets {
      if let Some(channel_id) = target.channel_id
        && active_channels.contains(&channel_id)
      {
        step_channels.push(channel_id);
      }
      if let Some(user_id) = target.user_id
        && active_members.contains(&user_id)
      {
        step_users.push(user_id);
      }
      if let Some(schedule_id) = target.schedule_id
        && let Some(Some(user_id)) = on_call_by_schedule.get(&schedule_id)
        && active_members.contains(user_id)
      {
        step_users.push(*user_id);
      }
    }
    if !step_channels.is_empty() || !step_users.is_empty() {
      out.channels.extend(step_channels);
      out.users.extend(step_users);
      break;
    }
  }
}

fn expand_route_targets(
  routes: &[MatchedAlertRoute],
  policy_targets: &[PolicyTarget],
  on_call_by_schedule: &BTreeMap<Uuid, Option<Uuid>>,
  active_channels: &BTreeSet<Uuid>,
  active_members: &BTreeSet<Uuid>,
) -> ResolvedSloRecipients {
  let mut out = ResolvedSloRecipients::default();
  for route in routes {
    if let Some(channel_id) = route.channel_id {
      if active_channels.contains(&channel_id) {
        out.channels.push(channel_id);
      }
      continue;
    }
    if let Some(policy_id) = route.policy_id {
      expand_policy_first_active_step(
        policy_id,
        policy_targets,
        on_call_by_schedule,
        active_channels,
        active_members,
        &mut out,
      );
      continue;
    }
    if route.fallback {
      out.notify_admins = true;
    }
  }
  out.channels.sort_unstable();
  out.channels.dedup();
  out.users.sort_unstable();
  out.users.dedup();
  out
}

/// Resolves matched alert routes for `route_event`, falling back to
/// `fallback_routes` ONLY when no explicit route matches the SLO's scope and
/// severity at all. Matched routes are then filtered by `route_event` (so an
/// explicit route subscribed only to `opened` produces zero route recipients on
/// `resolved` rather than triggering admin fallback), escalation policies
/// notify only the lowest `position` step that resolves to at least one active
/// recipient, and channels explicitly subscribed to the SLO event are merged.
#[must_use]
#[expect(
  clippy::too_many_arguments,
  reason = "pure SLO recipient resolution takes each pre-fetched lookup table explicitly"
)]
pub fn resolve_slo_recipients(
  explicit_routes: &[MatchedAlertRoute],
  fallback_routes: &[MatchedAlertRoute],
  route_event: &str,
  policy_targets: &[PolicyTarget],
  on_call_by_schedule: &BTreeMap<Uuid, Option<Uuid>>,
  active_channels: &BTreeSet<Uuid>,
  active_members: &BTreeSet<Uuid>,
  subscribed_channels: &[Uuid],
) -> ResolvedSloRecipients {
  let scope_routes = if explicit_routes.is_empty() {
    fallback_routes
  } else {
    explicit_routes
  };
  let event_routes: Vec<MatchedAlertRoute> = scope_routes
    .iter()
    .filter(|route| route.events.iter().any(|event| event == route_event))
    .cloned()
    .collect();
  let mut resolved = expand_route_targets(
    &event_routes,
    policy_targets,
    on_call_by_schedule,
    active_channels,
    active_members,
  );
  resolved.channels.extend(subscribed_channels.iter().copied());
  resolved.channels.sort_unstable();
  resolved.channels.dedup();
  resolved
}

async fn load_policy_targets_and_schedules(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  org_id: Uuid,
  policy_ids: &[Uuid],
) -> Result<(Vec<PolicyTarget>, BTreeMap<Uuid, Option<Uuid>>), sqlx::Error> {
  if policy_ids.is_empty() {
    return Ok((Vec::new(), BTreeMap::new()));
  }
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let policy_targets: Vec<PolicyTarget> = sqlx::query_as(
    "SELECT t.policy_id, t.position, t.channel_id, t.schedule_id, t.user_id
     FROM escalation_targets t
     WHERE t.org_id = $1
       AND t.policy_id = ANY($2)
     ORDER BY t.policy_id, t.position, t.ordinal",
  )
  .bind(org_id)
  .bind(policy_ids)
  .fetch_all(&mut **tx)
  .await?;

  let mut schedule_ids: Vec<Uuid> = policy_targets.iter().filter_map(|target| target.schedule_id).collect();
  schedule_ids.sort_unstable();
  schedule_ids.dedup();

  let mut on_call_by_schedule = BTreeMap::new();
  if !schedule_ids.is_empty() {
    let db_now = crate::oncall::now(tx).await?;
    for schedule_id in schedule_ids {
      let responder = crate::oncall::on_call_at(tx, schedule_id, db_now).await?;
      on_call_by_schedule.insert(schedule_id, responder);
    }
  }
  Ok((policy_targets, on_call_by_schedule))
}

async fn load_active_channels_and_members(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  org_id: Uuid,
  candidate_channels: &[Uuid],
  candidate_users: &[Uuid],
) -> Result<(BTreeSet<Uuid>, BTreeSet<Uuid>), sqlx::Error> {
  let active_channels: BTreeSet<Uuid> = if candidate_channels.is_empty() {
    BTreeSet::new()
  } else {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    let rows: Vec<Uuid> = sqlx::query_scalar(
      "SELECT ch.id
       FROM alert_channels ch
       WHERE ch.org_id = $1
         AND ch.id = ANY($2)
         AND ch.enabled
         AND ch.deleted_at IS NULL",
    )
    .bind(org_id)
    .bind(candidate_channels)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().collect()
  };

  let active_members: BTreeSet<Uuid> = if candidate_users.is_empty() {
    BTreeSet::new()
  } else {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    let rows: Vec<Uuid> = sqlx::query_scalar(
      "SELECT m.user_id
       FROM memberships m
       WHERE m.org_id = $1
         AND m.user_id = ANY($2)",
    )
    .bind(org_id)
    .bind(candidate_users)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().collect()
  };

  Ok((active_channels, active_members))
}

async fn load_slo_recipients(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  slo: &SloRow,
  route_event: &str,
  route_severity: &str,
  slo_event: &str,
) -> Result<ResolvedSloRecipients, sqlx::Error> {
  let effective_check_ids = resolve_check_ids_on(tx, slo.project_id, &slo.check_ids).await?;

  // Match explicit routes by scope/severity WITHOUT filtering `r.events` in SQL
  // so a route subscribed only to `opened` does not fall back to admin emails
  // when `resolved` fires.
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let explicit_routes: Vec<MatchedAlertRoute> = sqlx::query_as(
    "SELECT r.channel_id, r.policy_id, r.fallback, r.events
     FROM alert_routes r
     WHERE r.org_id = $1
       AND r.subject = 'incidents'
       AND NOT r.fallback
       AND (r.project_id IS NULL OR r.project_id = $2)
       AND (r.check_id IS NULL OR r.check_id = ANY($3))
       AND (
         cardinality(r.tags) = 0
         OR EXISTS (SELECT 1 FROM checks c WHERE c.id = ANY($3) AND r.tags && c.tags)
       )
       AND $4 = ANY(r.severities)
     ORDER BY r.created_at, r.id",
  )
  .bind(slo.org_id)
  .bind(slo.project_id)
  .bind(&effective_check_ids)
  .bind(route_severity)
  .fetch_all(&mut **tx)
  .await?;

  // Only load fallback routes when NO explicit route matched the SLO scope/severity.
  let fallback_routes: Vec<MatchedAlertRoute> = if explicit_routes.is_empty() {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    sqlx::query_as(
      "SELECT r.channel_id, r.policy_id, r.fallback, r.events
       FROM alert_routes r
       WHERE r.org_id = $1
         AND r.fallback
       ORDER BY r.id",
    )
    .bind(slo.org_id)
    .fetch_all(&mut **tx)
    .await?
  } else {
    Vec::new()
  };

  let active_routes: Vec<&MatchedAlertRoute> = if explicit_routes.is_empty() {
    &fallback_routes
  } else {
    &explicit_routes
  }
  .iter()
  .filter(|route| route.events.iter().any(|event| event == route_event))
  .collect();

  let mut policy_ids: Vec<Uuid> = active_routes.iter().filter_map(|route| route.policy_id).collect();
  policy_ids.sort_unstable();
  policy_ids.dedup();

  let (policy_targets, on_call_by_schedule) = load_policy_targets_and_schedules(tx, slo.org_id, &policy_ids).await?;

  let mut candidate_channels: Vec<Uuid> = active_routes
    .iter()
    .filter_map(|route| route.channel_id)
    .chain(policy_targets.iter().filter_map(|target| target.channel_id))
    .collect();
  candidate_channels.sort_unstable();
  candidate_channels.dedup();

  let mut candidate_users: Vec<Uuid> = policy_targets
    .iter()
    .filter_map(|target| target.user_id)
    .chain(on_call_by_schedule.values().flatten().copied())
    .collect();
  candidate_users.sort_unstable();
  candidate_users.dedup();

  let (active_channels, active_members) =
    load_active_channels_and_members(tx, slo.org_id, &candidate_channels, &candidate_users).await?;

  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let subscribed: Vec<Uuid> = sqlx::query_scalar(
    "SELECT ch.id
     FROM alert_channels ch
     WHERE ch.org_id = $1
       AND ch.enabled
       AND ch.deleted_at IS NULL
       AND $2 = ANY(ch.events)",
  )
  .bind(slo.org_id)
  .bind(slo_event)
  .fetch_all(&mut **tx)
  .await?;

  Ok(resolve_slo_recipients(
    &explicit_routes,
    &fallback_routes,
    route_event,
    &policy_targets,
    &on_call_by_schedule,
    &active_channels,
    &active_members,
    &subscribed,
  ))
}

const WITHDRAW_PENDING_SLO_FIRING_SQL: &str = "UPDATE notifications
   SET status = 'not_sent',
       response_excerpt = 'resolved before it went out'
   WHERE org_id = $1
     AND event = 'slo.burn_rate.firing'
     AND status = 'pending'
     AND attempts = 0
     AND next_attempt_at > now()
     AND payload->'data'->>'sloId' = $2";

const fn should_withdraw_pending_firing(event: SloAlertEvent) -> bool {
  matches!(event, SloAlertEvent::BurnRateResolved)
}

/// Cancels any still-pending delayed `slo.burn_rate.firing` notifications for
/// `slo_id` so a burn-rate alert that recovered before a user's delay elapsed
/// is never sent after recovery.
async fn withdraw_pending_slo_firing(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  org_id: Uuid,
  slo_id: Uuid,
) -> Result<u64, sqlx::Error> {
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let result = sqlx::query(WITHDRAW_PENDING_SLO_FIRING_SQL)
    .bind(org_id)
    .bind(slo_id.to_string())
    .execute(&mut **tx)
    .await?;
  Ok(result.rows_affected())
}

/// Enqueues `notifications` outbox rows for an SLO burn-rate transition,
/// matching the project's and organization's `alert_routes` — expanding only
/// the lowest active step of matched escalation policies and falling back to
/// the organization's fallback route only when no explicit route matches scope
/// and severity — plus any channel explicitly subscribed to the SLO event.
/// On recovery, withdraws any still-pending delayed firing notifications first.
async fn enqueue_slo_notifications(
  tx: &mut sqlx::Transaction<'_, Postgres>,
  slo: &SloRow,
  payload: &SloAlertPayload,
  previous_firing: Option<Severity>,
) -> Result<usize, sqlx::Error> {
  if should_withdraw_pending_firing(payload.event) {
    withdraw_pending_slo_firing(tx, slo.org_id, slo.id).await?;
  }
  let (route_event, route_severity) = route_filter_for_transition(payload.event, payload.severity, previous_firing);
  let resolved = load_slo_recipients(tx, slo, route_event, route_severity, payload.event.as_str()).await?;
  if resolved.is_empty() {
    return Ok(0);
  }

  let body = payload.notification_body();
  let mut enqueued = 0_usize;

  if resolved.notify_admins {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    sqlx::query("INSERT INTO notifications (org_id, event, payload) VALUES ($1, $2, $3)")
      .bind(slo.org_id)
      .bind(payload.event.as_str())
      .bind(&body)
      .execute(&mut **tx)
      .await?;
    enqueued += 1;
  }

  if !resolved.channels.is_empty() {
    // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
    let result = sqlx::query(
      "INSERT INTO notifications (org_id, channel_id, event, payload)
       SELECT $1, channel_id, $2, $3
       FROM unnest($4::uuid[]) AS channel_id",
    )
    .bind(slo.org_id)
    .bind(payload.event.as_str())
    .bind(&body)
    .bind(&resolved.channels)
    .execute(&mut **tx)
    .await?;
    enqueued += usize::try_from(result.rows_affected()).unwrap_or(resolved.channels.len());
  }

  if !resolved.users.is_empty() {
    let result = match payload.event {
      SloAlertEvent::BurnRateFiring => {
        let urgency = if route_severity == "minor" {
          "not_urgent"
        } else {
          "urgent"
        };
        // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
        sqlx::query(
          "INSERT INTO notifications (org_id, user_id, method, event, payload, next_attempt_at)
           SELECT $1, person, r.method, $2, $3, now() + make_interval(mins => r.after_minutes)
           FROM unnest($4::uuid[]) AS person
           CROSS JOIN LATERAL (
             SELECT method, min(after_minutes) AS after_minutes
             FROM (
               SELECT CASE WHEN n.method = 'push' THEN 'push' ELSE 'email' END AS method,
                      n.after_minutes
               FROM notification_rules n
               WHERE n.user_id = person AND n.urgency = $5
               UNION ALL
               SELECT 'email', 0
               WHERE NOT EXISTS (
                 SELECT 1 FROM notification_rules n
                 WHERE n.user_id = person AND n.urgency = $5
               )
             ) rules
             GROUP BY method
           ) r",
        )
        .bind(slo.org_id)
        .bind(payload.event.as_str())
        .bind(&body)
        .bind(&resolved.users)
        .bind(urgency)
        .execute(&mut **tx)
        .await?
      },
      SloAlertEvent::BurnRateResolved => {
        // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
        sqlx::query(
          "INSERT INTO notifications (org_id, user_id, method, event, payload)
           SELECT $1, person, 'email', $2, $3
           FROM unnest($4::uuid[]) AS person",
        )
        .bind(slo.org_id)
        .bind(payload.event.as_str())
        .bind(&body)
        .bind(&resolved.users)
        .execute(&mut **tx)
        .await?
      },
    };
    enqueued += usize::try_from(result.rows_affected()).unwrap_or(resolved.users.len());
  }

  Ok(enqueued)
}

async fn evaluate_one_slo(
  pool: &PgPool,
  slo_id: Uuid,
  now: DateTime<Utc>,
) -> Result<Option<SloAlertPayload>, sqlx::Error> {
  // Static SQL with no user input; pre-read SLO metadata before starting the
  // FOR UPDATE transaction so heavy `runs`/`check_stats_hourly` history scans
  // hold no row lock and never acquire a second connection while a tx is open.
  let pre_row: Option<SloRow> = sqlx::query_as(
    "SELECT s.id, s.org_id, s.project_id, s.name, s.description, s.check_ids, s.sli_kind,
            s.latency_threshold_ms, s.target_pct, s.window_days, s.burn_rate_rules,
            s.min_runs_for_alert, s.enabled, s.created_at, s.updated_at
     FROM slos s
     JOIN projects p ON p.id = s.project_id
     WHERE s.id = $1 AND s.enabled AND p.deleted_at IS NULL",
  )
  .bind(slo_id)
  .fetch_optional(pool)
  .await?;
  let Some(pre_row) = pre_row else {
    return Ok(None);
  };
  let pre_def = pre_row.to_definition();
  let mut history = load_slo_history(pool, pre_row.project_id, &pre_row.check_ids, &pre_def, now).await?;

  let mut tx = pool.begin().await?;
  let claimed = sqlx::query_as!(
    EnabledSloClaim,
    r#"SELECT s.id, s.org_id, s.project_id, p.slug AS project_slug, s.name, s.description, s.check_ids,
                s.sli_kind, s.latency_threshold_ms, s.target_pct, s.window_days, s.burn_rate_rules,
                s.min_runs_for_alert, s.enabled, s.created_at, s.updated_at
         FROM slos s
         JOIN projects p ON p.id = s.project_id
         WHERE s.id = $1 AND s.enabled AND p.deleted_at IS NULL
         FOR UPDATE OF s SKIP LOCKED"#,
    slo_id,
  )
  .fetch_optional(&mut *tx)
  .await?;

  let Some(claimed) = claimed else {
    tx.rollback().await?;
    return Ok(None);
  };
  let (row, project_slug) = claimed.into_parts();
  let def = row.to_definition();
  if row.check_ids != pre_row.check_ids
    || def.window_days != pre_def.window_days
    || def.sli_kind != pre_def.sli_kind
    || def.burn_rate_rules != pre_def.burn_rate_rules
  {
    history = load_slo_history_on(&mut tx, row.project_id, &row.check_ids, &def, now).await?;
  }
  let states = load_slo_alert_states(&mut *tx, row.id).await?;
  let previous_firing = previous_firing_severity(&def.burn_rate_rules, &states);
  let evaluation = evaluate_slo(&def, &history, now, previous_firing);
  sync_slo_alert_states_in_tx(&mut tx, row.id, &evaluation, now).await?;

  let payload = format_alert_payload(row.id, row.project_id, &project_slug, &def, &evaluation, now);
  if let Some(payload) = &payload {
    let enqueued = enqueue_slo_notifications(&mut tx, &row, payload, previous_firing).await?;
    publish(
      &mut *tx,
      row.org_id,
      Some(row.project_id),
      EventKind::AlertingUpdated,
      json!({
        "sloId": row.id,
        "event": payload.event.as_str(),
        "state": payload.event.state(),
        "notificationsEnqueued": enqueued,
      }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(payload)
}

/// Periodic evaluator hook: evaluates every enabled SLO across active projects,
/// claiming each row with `FOR UPDATE SKIP LOCKED` so concurrent replicas never
/// emit duplicate alert transitions, persists updated `slo_alert_states`,
/// enqueues notifications for firing or resolved transitions, emits
/// [`EventKind::AlertingUpdated`], and returns the transition payloads.
pub async fn evaluate_all_slos(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<SloAlertPayload>, sqlx::Error> {
  let ids = sqlx::query_scalar!(
    "SELECT s.id
     FROM slos s
     JOIN projects p ON p.id = s.project_id
     WHERE s.enabled AND p.deleted_at IS NULL
     ORDER BY s.id"
  )
  .fetch_all(pool)
  .await?;

  let mut payloads = Vec::new();
  for slo_id in ids {
    match evaluate_one_slo(pool, slo_id, now).await {
      Ok(Some(payload)) => payloads.push(payload),
      Ok(None) => {},
      Err(error) => {
        tracing::warn!(%error, %slo_id, "SLO evaluation failed; continuing with remaining SLOs");
      },
    }
  }

  Ok(payloads)
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::stats::BUCKETS;

  fn ts(unix_secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(unix_secs, 0).unwrap()
  }

  /// Exact UTC hour boundary (`1_730_001_600 == 480_556 * 3600`).
  fn hour_ts() -> DateTime<Utc> {
    ts(1_730_001_600)
  }

  /// Builds 29 full days of clean hourly buckets plus `recent_minutes` of minute
  /// buckets ending at `now`, where `bad_in_minute` returns how many of the
  /// `runs_per_min` runs failed in each minute offset before `now` (1 = most recent).
  fn build_history(
    now: DateTime<Utc>,
    runs_per_min: u64,
    recent_minutes: i64,
    bad_in_minute: impl Fn(i64) -> u64,
  ) -> BucketedHistory {
    let recent_start = now - Duration::minutes(recent_minutes);
    let mut hourly = Vec::new();
    // 29 days of hourly history ending strictly before `recent_start`.
    let mut cursor = now - Duration::days(30);
    while cursor + Duration::hours(1) <= recent_start {
      hourly.push(HourlyBucket {
        hour: cursor,
        runs: runs_per_min * 60,
        failures: 0,
        ..HourlyBucket::default()
      });
      cursor += Duration::hours(1);
    }

    let mut minutes = Vec::new();
    for age_min in 1..=recent_minutes {
      let minute = now - Duration::minutes(age_min);
      let bad = bad_in_minute(age_min);
      minutes.push(MinuteBucket {
        minute,
        runs: runs_per_min,
        failures: bad,
        slow_runs: bad,
        maintenance_runs: 0,
        maintenance_failures: 0,
      });
    }
    BucketedHistory::new(hourly, minutes).with_recent_since(recent_start)
  }

  #[test]
  fn ninety_nine_point_nine_under_zero_errors_emits_no_alert() {
    let now = ts(1_730_000_000);
    let slo = SloDefinition::new("Payments API", 99.9, SliKind::Availability);
    let history = build_history(now, 10, 24 * 60, |_| 0);

    let eval = evaluate_slo(&slo, &history, now, None);
    assert!((eval.attainment_pct - 100.0).abs() < 1e-9);
    assert!((eval.budget_remaining_pct - 100.0).abs() < 1e-9);
    assert!((eval.budget_consumed_pct - 0.0).abs() < 1e-9);
    assert_eq!(eval.exhaustion_eta_minutes, None);
    assert_eq!(eval.transition, SloAlertTransition::NoChange);
    assert!(format_alert_payload(Uuid::nil(), Uuid::nil(), "core", &slo, &eval, now).is_none());
  }

  #[test]
  fn sudden_outage_fires_critical_and_recovery_clears_via_short_window() {
    let now = hour_ts();
    let slo = SloDefinition::new("Payments API", 99.9, SliKind::Availability);

    // Phase 1: 100% outage for the most recent 10 minutes (1 run/min).
    let outage = build_history(now, 1, 24 * 60, |age_min| u64::from(age_min <= 10));
    let firing_eval = evaluate_slo(&slo, &outage, now, None);
    assert!(firing_eval.verdicts[0].firing, "14.4x fast burn must fire");
    assert_eq!(firing_eval.transition, SloAlertTransition::Firing(Severity::Critical));

    let payload = format_alert_payload(Uuid::nil(), Uuid::nil(), "payments", &slo, &firing_eval, now).unwrap();
    assert_eq!(payload.event, SloAlertEvent::BurnRateFiring);
    assert_eq!(payload.severity, Some(Severity::Critical));
    assert!(payload.title.contains("[CRITICAL]"));
    assert!(payload.title.contains("Payments API"));
    assert!(payload.summary.contains("fast_burn"));
    assert!(payload.to_string().contains("Estimated budget exhaustion in"));

    // Phase 2: 5 minutes later, outage has recovered (ages 1..=5 are 0% error,
    // while ages 6..=15 STILL hold the 10 failed runs inside the 1h long window!).
    let after_5m = now + Duration::minutes(5);
    let recovered_5m = build_history(after_5m, 1, 24 * 60, |age_min| u64::from((6..=15).contains(&age_min)));
    let eval_5m = evaluate_slo(&slo, &recovered_5m, after_5m, firing_eval.active_severity);

    assert!(
      eval_5m.verdicts[0].long_burn_rate >= 14.4,
      "1h long window still holds residual burn ({})",
      eval_5m.verdicts[0].long_burn_rate
    );
    assert!(
      eval_5m.verdicts[0].short_burn_rate.abs() < 1e-9,
      "5m short window must be clean"
    );
    assert!(
      !eval_5m.verdicts[0].firing,
      "short-window hysteresis must immediately silence the 14.4x Critical rule"
    );

    // On a fast-page-only SLO, recovery at +5m immediately resolves the alert.
    let mut fast_only = slo.clone();
    fast_only.burn_rate_rules.truncate(1);
    let fast_resolved = evaluate_slo(&fast_only, &recovered_5m, after_5m, Some(Severity::Critical));
    assert_eq!(fast_resolved.transition, SloAlertTransition::Resolved);
    assert_eq!(fast_resolved.exhaustion_eta_minutes, None);

    // Phase 3: after 120 clean minutes, even the 24h/2h slow rule clears while
    // the 24h long window still holds all 10 historical outage failures.
    let after_120m = now + Duration::minutes(120);
    let recovered_120m = build_history(after_120m, 1, 24 * 60, |age_min| {
      u64::from((121..=130).contains(&age_min))
    });
    let full_recovery = evaluate_slo(&slo, &recovered_120m, after_120m, firing_eval.active_severity);
    assert!(
      full_recovery.verdicts[2].long_burn_rate >= 3.0,
      "24h long window still contains the historical outage"
    );
    assert!(full_recovery.verdicts.iter().all(|v| !v.firing));
    assert_eq!(full_recovery.transition, SloAlertTransition::Resolved);

    let resolved =
      format_alert_payload(Uuid::nil(), Uuid::nil(), "payments", &slo, &full_recovery, after_120m).unwrap();
    assert_eq!(resolved.event, SloAlertEvent::BurnRateResolved);
    assert_eq!(resolved.severity, None);
    assert!(resolved.title.contains("recovered"));
    assert_eq!(resolved.firing_rules, Vec::new());
  }

  #[test]
  fn slow_one_percent_leak_triggers_medium_and_slow_without_critical() {
    let now = hour_ts();
    let slo = SloDefinition::new("Search API", 99.9, SliKind::Availability);
    // 100 runs/min with 1 bad/min => steady 1% error rate => 10x burn rate everywhere.
    let history = build_history(now, 100, 24 * 60, |_| 1);
    let eval = evaluate_slo(&slo, &history, now, None);

    assert!(!eval.verdicts[0].firing, "10x < 14.4x Critical");
    assert!(eval.verdicts[1].firing, "10x >= 6.0x Major");
    assert!(eval.verdicts[2].firing, "10x >= 3.0x Minor");
    assert_eq!(eval.active_severity, Some(Severity::Major));
    assert_eq!(eval.transition, SloAlertTransition::Firing(Severity::Major));

    let payload = format_alert_payload(Uuid::nil(), Uuid::nil(), "search", &slo, &eval, now).unwrap();
    assert!(payload.title.contains("[MAJOR]"));
    assert_eq!(payload.firing_rules.len(), 2);
  }

  #[test]
  fn latency_sli_samples_and_hourly_histograms_evaluate_correctly() {
    let now = hour_ts();
    let slo = SloDefinition::new("Checkout p95", 99.0, SliKind::LatencyBudget { threshold_ms: 500 });

    // Build 1 hour of raw samples: 60 runs, all HTTP-passed, but the most recent
    // 20 minutes are slow (800ms > 500ms threshold) -> 20/60 = 33.3% bad (33.3x burn!)
    // and 5/5 = 100% bad in 5m (100x burn!).
    let samples: Vec<RunSample> = (1..=60)
      .map(|age_min| RunSample {
        started_at: now - Duration::minutes(age_min) + Duration::seconds(15),
        status: RunStatus::Passed,
        duration_ms: if age_min <= 20 { 800 } else { 120 },
        in_maintenance: false,
      })
      .collect();
    let minutes = bucket_samples(&samples, slo.sli_kind);

    // Plus an older hourly bucket with histogram: 90 fast (100ms) + 10 slow (1000ms).
    let mut histogram = vec![0_u32; BUCKETS];
    histogram[bucket_of(100)] = 90;
    histogram[bucket_of(1_000)] = 10;
    let hourly = vec![HourlyBucket {
      hour: now - Duration::hours(2),
      runs: 100,
      failures: 0,
      histogram,
      ..HourlyBucket::default()
    }];

    let history = BucketedHistory::new(hourly, minutes).with_recent_since(now - Duration::hours(1));
    let eval = evaluate_slo(&slo, &history, now, None);

    // Full window: 100 hourly (10 slow) + 60 minute (20 slow) = 160 total, 30 bad.
    assert_eq!(eval.window_counts, WindowCounts::new(160, 30));
    assert!(
      eval.verdicts[0].firing,
      "latency breach must trigger fast Critical burn"
    );
    assert_eq!(eval.transition, SloAlertTransition::Firing(Severity::Critical));
  }

  #[test]
  fn min_runs_guard_and_maintenance_exclusion_prevent_spurious_alerts() {
    let now = ts(1_730_000_000);
    let mut slo = SloDefinition::new("Nightly batch", 99.9, SliKind::Availability);
    slo.min_runs_for_alert = 10;

    // 5 failing runs during maintenance + 4 failing judged runs -> only 4 judged (< 10).
    let mut samples = Vec::new();
    for age_min in 1..=9 {
      samples.push(RunSample {
        started_at: now - Duration::minutes(age_min),
        status: RunStatus::Failed,
        duration_ms: 100,
        in_maintenance: age_min > 4,
      });
    }
    let minutes = bucket_samples(&samples, slo.sli_kind);
    let history = BucketedHistory::new(vec![], minutes);
    let eval = evaluate_slo(&slo, &history, now, None);

    assert_eq!(eval.window_counts, WindowCounts::new(4, 4));
    assert!(eval.verdicts.iter().all(|v| !v.firing));
    assert_eq!(eval.transition, SloAlertTransition::NoChange);
  }

  #[test]
  fn overlapping_current_hour_rollup_is_not_double_counted() {
    let hour_start = hour_ts();
    let eval_at = hour_start + Duration::minutes(30);

    let hourly = vec![
      HourlyBucket {
        hour: hour_start - Duration::hours(1),
        runs: 60,
        failures: 1,
        ..HourlyBucket::default()
      },
      // Partial current hour also present in check_stats_hourly; must be superseded by minutes!
      HourlyBucket {
        hour: hour_start,
        runs: 30,
        failures: 5,
        ..HourlyBucket::default()
      },
    ];
    let minutes = vec![MinuteBucket {
      minute: hour_start + Duration::minutes(25),
      runs: 30,
      failures: 5,
      ..MinuteBucket::default()
    }];

    let history = BucketedHistory::new(hourly, minutes).with_recent_since(hour_start);
    let counts = history.window_counts(eval_at, Duration::hours(2), SliKind::Availability);
    assert_eq!(counts, WindowCounts::new(90, 6));
    assert_eq!(format_duration_minutes(150.0), "2h 30m");
    assert_eq!(format_duration_minutes(1_500.0), "1d 1h");
    assert_eq!(format_duration_minutes(0.0), "0m");
  }

  #[test]
  fn slo_row_conversion_and_previous_firing_severity() {
    let now = hour_ts();
    assert_eq!(hour_floor(now + Duration::minutes(47)), now);

    let rules = BurnRateRule::sre_defaults();
    let row = SloRow {
      id: Uuid::nil(),
      org_id: Uuid::nil(),
      project_id: Uuid::nil(),
      name: "Checkout latency".to_owned(),
      description: String::new(),
      check_ids: vec![],
      sli_kind: "latency_budget".to_owned(),
      latency_threshold_ms: Some(750),
      target_pct: 99.5,
      window_days: 28,
      burn_rate_rules: serde_json::to_value(&rules).unwrap(),
      min_runs_for_alert: 25,
      enabled: true,
      created_at: now,
      updated_at: now,
    };
    let def = row.to_definition();
    assert_eq!(def.sli_kind, SliKind::LatencyBudget { threshold_ms: 750 });
    assert_eq!(def.window_days, 28);
    assert_eq!(def.min_runs_for_alert, 25);
    assert_eq!(def.burn_rate_rules.len(), 3);

    let states = vec![
      SloAlertState {
        rule_name: "slow_burn".to_owned(),
        firing: true,
        fired_at: Some(now),
        resolved_at: None,
        last_burn_rate_long: Some(4.0),
        last_burn_rate_short: Some(4.0),
        updated_at: now,
      },
      SloAlertState {
        rule_name: "medium_burn".to_owned(),
        firing: true,
        fired_at: Some(now),
        resolved_at: None,
        last_burn_rate_long: Some(7.0),
        last_burn_rate_short: Some(7.0),
        updated_at: now,
      },
      SloAlertState {
        rule_name: "fast_burn".to_owned(),
        firing: false,
        fired_at: None,
        resolved_at: Some(now),
        last_burn_rate_long: Some(1.0),
        last_burn_rate_short: Some(0.0),
        updated_at: now,
      },
    ];
    assert_eq!(previous_firing_severity(&rules, &states), Some(Severity::Major));
  }

  #[test]
  fn notification_body_and_transition_filtering_cover_firing_steady_and_resolved() {
    let now = hour_ts();
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    let slo_id = Uuid::now_v7();
    let project_id = Uuid::now_v7();

    // Firing transition: None -> Critical
    let outage = build_history(now, 1, 24 * 60, |age_min| u64::from(age_min <= 10));
    let firing_eval = evaluate_slo(&slo, &outage, now, None);
    let firing_payload = format_alert_payload(slo_id, project_id, "checkout", &slo, &firing_eval, now).unwrap();
    assert_eq!(firing_payload.window_days, slo.window_days);
    assert!(firing_payload.burn_rate >= 14.4);

    let firing_body = firing_payload.notification_body();
    assert_eq!(firing_body["type"], "slo.burn_rate.firing");
    assert_eq!(firing_body["data"]["sloId"], slo_id.to_string());
    assert_eq!(firing_body["data"]["projectId"], project_id.to_string());
    assert_eq!(firing_body["data"]["sloName"], "Checkout API");
    assert_eq!(firing_body["data"]["state"], "firing");
    assert_eq!(firing_body["data"]["severity"], "critical");
    assert_eq!(firing_body["data"]["targetPct"], 99.9);
    assert_eq!(firing_body["data"]["windowDays"], slo.window_days);
    assert_eq!(firing_body["data"]["window"], format!("{}d", slo.window_days));
    assert!(firing_body["data"]["burnRate"].as_f64().unwrap() >= 14.4);
    assert!(firing_body["data"]["budgetRemainingPct"].as_f64().is_some());

    assert_eq!(
      route_filter_for_transition(firing_payload.event, firing_payload.severity, None),
      ("opened", "critical")
    );

    // Steady state: Critical -> Critical produces NoChange and no notification payload.
    let steady_eval = evaluate_slo(&slo, &outage, now, Some(Severity::Critical));
    assert_eq!(steady_eval.transition, SloAlertTransition::NoChange);
    assert!(format_alert_payload(slo_id, project_id, "checkout", &slo, &steady_eval, now).is_none());

    // Escalation: Major -> Critical produces a new Firing(Critical) transition.
    let escalated_eval = evaluate_slo(&slo, &outage, now, Some(Severity::Major));
    assert_eq!(
      escalated_eval.transition,
      SloAlertTransition::Firing(Severity::Critical)
    );
    assert!(format_alert_payload(slo_id, project_id, "checkout", &slo, &escalated_eval, now).is_some());

    // Resolved transition: Critical -> None preserves previous severity for route matching.
    let clean = build_history(now, 10, 24 * 60, |_| 0);
    let resolved_eval = evaluate_slo(&slo, &clean, now, Some(Severity::Critical));
    let resolved_payload = format_alert_payload(slo_id, project_id, "checkout", &slo, &resolved_eval, now).unwrap();
    let resolved_body = resolved_payload.notification_body();
    assert_eq!(resolved_body["type"], "slo.burn_rate.resolved");
    assert_eq!(resolved_body["data"]["state"], "resolved");
    assert_eq!(resolved_body["data"]["burnRate"], 0.0);
    assert_eq!(resolved_body["data"]["window"], format!("{}d", slo.window_days));
    assert_eq!(
      route_filter_for_transition(
        resolved_payload.event,
        resolved_payload.severity,
        Some(Severity::Critical)
      ),
      ("resolved", "critical")
    );
    assert_eq!(
      route_filter_for_transition(resolved_payload.event, resolved_payload.severity, None),
      ("resolved", "major")
    );
  }

  #[test]
  fn empty_check_ids_triggers_project_wide_resolution() {
    let project_id = Uuid::now_v7();
    let check_a = Uuid::now_v7();
    let check_b = Uuid::now_v7();

    assert_eq!(
      SloCheckScope::from_configured(project_id, &[]),
      SloCheckScope::AllProjectChecks(project_id)
    );
    assert_eq!(
      SloCheckScope::from_configured(project_id, &[check_a]),
      SloCheckScope::Explicit(&[check_a])
    );

    // Empty check_ids must invoke project-wide lookup rather than short-circuiting to [].
    let mut called_with = None;
    let resolved: Vec<Uuid> = resolve_slo_check_ids::<()>(project_id, &[], |pid| {
      called_with = Some(pid);
      Ok(vec![check_a, check_b])
    })
    .unwrap();
    assert_eq!(called_with, Some(project_id));
    assert_eq!(resolved, vec![check_a, check_b]);

    // A project with genuinely zero checks resolves to empty after querying.
    let mut zero_called = false;
    let empty_project: Vec<Uuid> = resolve_slo_check_ids::<()>(project_id, &[], |_| {
      zero_called = true;
      Ok(Vec::new())
    })
    .unwrap();
    assert!(zero_called);
    assert_eq!(empty_project, Vec::<Uuid>::new());

    // Explicit check_ids bypasses project-wide lookup.
    let explicit: Vec<Uuid> = resolve_slo_check_ids::<()>(project_id, &[check_a], |_| {
      panic!("explicit check_ids must not trigger project-wide lookup");
    })
    .unwrap();
    assert_eq!(explicit, vec![check_a]);
  }

  fn policy_target(
    policy_id: Uuid,
    position: i16,
    channel_id: Option<Uuid>,
    schedule_id: Option<Uuid>,
    user_id: Option<Uuid>,
  ) -> PolicyTarget {
    PolicyTarget {
      policy_id,
      position,
      channel_id,
      schedule_id,
      user_id,
    }
  }

  fn route(channel_id: Option<Uuid>, policy_id: Option<Uuid>, fallback: bool, events: &[&str]) -> MatchedAlertRoute {
    MatchedAlertRoute {
      channel_id,
      policy_id,
      fallback,
      events: events.iter().map(|&e| e.to_owned()).collect(),
    }
  }

  #[test]
  fn slo_policy_target_resolution_notifies_only_lowest_active_step_and_avoids_recovery_fallback_spam() {
    let (policy_id, ch_step0, ch_step2, ch_disabled, ch_subscribed) = (
      Uuid::now_v7(),
      Uuid::now_v7(),
      Uuid::now_v7(),
      Uuid::now_v7(),
      Uuid::now_v7(),
    );
    let (schedule_active, schedule_empty) = (Uuid::now_v7(), Uuid::now_v7());
    let (user_oncall, user_member, user_former) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());

    let active_channels: BTreeSet<Uuid> = [ch_step0, ch_step2, ch_subscribed].into_iter().collect();
    let active_members: BTreeSet<Uuid> = [user_oncall, user_member].into_iter().collect();
    let on_call: BTreeMap<Uuid, Option<Uuid>> = [(schedule_active, Some(user_oncall)), (schedule_empty, None)]
      .into_iter()
      .collect();

    // Unsorted positions to verify BTreeMap orders by ascending `position`.
    let targets = vec![
      policy_target(policy_id, 2, Some(ch_step2), None, None),
      policy_target(policy_id, 2, Some(ch_disabled), None, None),
      policy_target(policy_id, 2, None, None, Some(user_former)),
      policy_target(policy_id, 1, None, Some(schedule_empty), None),
      policy_target(policy_id, 1, None, None, Some(user_member)),
      policy_target(policy_id, 0, Some(ch_step0), None, None),
      policy_target(policy_id, 0, None, Some(schedule_active), None),
    ];
    let explicit_opened_only = [route(None, Some(policy_id), false, &["opened"])];
    let admin_fallback = [route(None, None, true, &["opened", "resolved"])];

    // 1. Escalation ladder preservation: on firing, ONLY step 0 (lowest active
    //    position) is notified — step 1 (`user_member`) and step 2 (`ch_step2`)
    //    are NOT paged simultaneously.
    let resolved = resolve_slo_recipients(
      &explicit_opened_only,
      &admin_fallback,
      "opened",
      &targets,
      &on_call,
      &active_channels,
      &active_members,
      &[ch_subscribed, ch_step0],
    );
    let mut expected_channels = vec![ch_step0, ch_subscribed];
    expected_channels.sort_unstable();
    assert_eq!(resolved.channels, expected_channels);
    assert_eq!(resolved.users, vec![user_oncall]);
    assert!(!resolved.notify_admins);

    // 2. When step 0 has no active recipients (disabled channel + empty schedule),
    //    expansion advances to step 1 (`user_member`) and stops before step 2 (`ch_step2`).
    let step0_empty_targets = vec![
      policy_target(policy_id, 0, Some(ch_disabled), None, None),
      policy_target(policy_id, 0, None, Some(schedule_empty), None),
      policy_target(policy_id, 1, None, None, Some(user_member)),
      policy_target(policy_id, 2, Some(ch_step2), None, None),
    ];
    let step1_resolved = resolve_slo_recipients(
      &explicit_opened_only,
      &admin_fallback,
      "opened",
      &step0_empty_targets,
      &on_call,
      &active_channels,
      &active_members,
      &[],
    );
    assert_eq!(step1_resolved.channels, Vec::<Uuid>::new());
    assert_eq!(step1_resolved.users, vec![user_member]);
    assert!(!step1_resolved.notify_admins);

    // 3. No fallback spam on recovery: explicit route matched scope/severity but
    //    is only subscribed to `opened`; on `resolved`, produces 0 recipients
    //    and MUST NOT fall back to admin emails.
    let recovery = resolve_slo_recipients(
      &explicit_opened_only,
      &admin_fallback,
      "resolved",
      &targets,
      &on_call,
      &active_channels,
      &active_members,
      &[],
    );
    assert!(recovery.is_empty(), "must not fall back to admins: {recovery:?}");
    assert!(!recovery.notify_admins);

    // 4. When NO explicit route matches scope/severity at all, fallback activates.
    let fallback_admins = resolve_slo_recipients(
      &[],
      &admin_fallback,
      "opened",
      &targets,
      &on_call,
      &active_channels,
      &active_members,
      &[ch_subscribed],
    );
    assert_eq!(fallback_admins.channels, vec![ch_subscribed]);
    assert_eq!(fallback_admins.users, Vec::<Uuid>::new());
    assert!(fallback_admins.notify_admins);

    // 5. Fallback route pointing to a policy expands only its lowest active step.
    let policy_fallback = [route(None, Some(policy_id), true, &["opened", "resolved"])];
    let fallback_via_policy = resolve_slo_recipients(
      &[],
      &policy_fallback,
      "opened",
      &targets,
      &on_call,
      &active_channels,
      &active_members,
      &[],
    );
    assert_eq!(fallback_via_policy.channels, vec![ch_step0]);
    assert_eq!(fallback_via_policy.users, vec![user_oncall]);
    assert!(!fallback_via_policy.notify_admins);
  }

  #[test]
  fn recovery_withdraws_pending_delayed_firing_notifications() {
    assert!(!should_withdraw_pending_firing(SloAlertEvent::BurnRateFiring));
    assert!(should_withdraw_pending_firing(SloAlertEvent::BurnRateResolved));

    // Verify SQL targets `status = 'not_sent'` on still-pending delayed
    // `slo.burn_rate.firing` rows matching `payload->'data'->>'sloId'`.
    assert!(WITHDRAW_PENDING_SLO_FIRING_SQL.contains("status = 'not_sent'"));
    assert!(WITHDRAW_PENDING_SLO_FIRING_SQL.contains("event = 'slo.burn_rate.firing'"));
    assert!(WITHDRAW_PENDING_SLO_FIRING_SQL.contains("status = 'pending'"));
    assert!(WITHDRAW_PENDING_SLO_FIRING_SQL.contains("payload->'data'->>'sloId' = $2"));

    // Verify firing payload encodes `data.sloId` as the UUID string matched by `$2`.
    let now = hour_ts();
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    let slo_id = Uuid::now_v7();
    let project_id = Uuid::now_v7();
    let outage = build_history(now, 1, 24 * 60, |age_min| u64::from(age_min <= 10));
    let firing_eval = evaluate_slo(&slo, &outage, now, None);
    let firing_payload = format_alert_payload(slo_id, project_id, "checkout", &slo, &firing_eval, now).unwrap();
    let body = firing_payload.notification_body();
    assert_eq!(body["type"], "slo.burn_rate.firing");
    assert_eq!(body["data"]["sloId"].as_str(), Some(slo_id.to_string().as_str()));
  }
}
