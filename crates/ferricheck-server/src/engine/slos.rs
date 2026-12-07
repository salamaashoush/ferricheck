//! Pure multi-window SLO aggregation, burn-rate evaluation, and alert payload
//! formatting.
//!
//! Combines coarse hourly rollups (`check_stats_hourly`) for long compliance
//! windows (7–90 days) with high-resolution recent minute buckets (from the
//! current weekly `runs` partition) so fast 5-minute burn-rate alerts fire
//! within a minute of an outage and clear immediately upon recovery without
//! double-counting the current hour.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use chrono::{DateTime, Duration, TimeZone as _, Utc};
use ferricheck_core::slo::{BurnRateVerdict, SliKind, SloAlertTransition, SloDefinition, SloEvaluation, WindowCounts};
use ferricheck_core::stats::{BUCKET_BOUNDS_MS, bucket_of};
use ferricheck_core::{RunStatus, Severity};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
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
}

/// Human-readable alert or recovery notification payload for an SLO transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloAlertPayload {
  pub event: SloAlertEvent,
  pub slo_id: Uuid,
  pub slo_name: String,
  pub project: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub severity: Option<Severity>,
  pub title: String,
  pub summary: String,
  pub target_pct: f64,
  pub attainment_pct: f64,
  pub budget_remaining_pct: f64,
  pub budget_consumed_pct: f64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exhaustion_eta_minutes: Option<f64>,
  pub firing_rules: Vec<BurnRateVerdict>,
  pub evaluated_at: DateTime<Utc>,
}

/// Formats a duration in minutes for human-readable alerts (`45m`, `2h 30m`, `3d 4h`).
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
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
        project: project.to_owned(),
        severity: Some(severity),
        title,
        summary,
        target_pct: def.target_pct,
        attainment_pct: evaluation.attainment_pct,
        budget_remaining_pct: evaluation.budget_remaining_pct,
        budget_consumed_pct: evaluation.budget_consumed_pct,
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
        project: project.to_owned(),
        severity: None,
        title,
        summary,
        target_pct: def.target_pct,
        attainment_pct: evaluation.attainment_pct,
        budget_remaining_pct: evaluation.budget_remaining_pct,
        budget_consumed_pct: evaluation.budget_consumed_pct,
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
    assert!(format_alert_payload(Uuid::nil(), "core", &slo, &eval, now).is_none());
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

    let payload = format_alert_payload(Uuid::nil(), "payments", &slo, &firing_eval, now).unwrap();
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

    let resolved = format_alert_payload(Uuid::nil(), "payments", &slo, &full_recovery, after_120m).unwrap();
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

    let payload = format_alert_payload(Uuid::nil(), "search", &slo, &eval, now).unwrap();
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
}
