//! Multi-window, multi-burn-rate Service Level Objectives (SLOs) following the
//! Google SRE Workbook Chapter 5 alerting model.
//!
//! Each [`SloDefinition`] specifies an objective (`target_pct` over
//! `window_days`), an [`SliKind`] (`Availability` or `LatencyBudget`), a
//! minimum sample guard (`min_runs_for_alert`), and a set of [`BurnRateRule`]s.
//! Every rule checks BOTH a long window and a paired short window so fast
//! outages page quickly while recoveries clear immediately without waiting for
//! the long window to drain.

use serde::{Deserialize, Serialize};

use crate::model::{RunStatus, Severity};

/// Default rolling compliance window in days.
pub const DEFAULT_WINDOW_DAYS: u16 = 30;
/// Default minimum number of judged runs in the long window before a rule may fire.
pub const DEFAULT_MIN_RUNS_FOR_ALERT: u64 = 10;
const MAX_NAME_LEN: usize = 128;
const MAX_WINDOW_DAYS: u16 = 365;

const fn default_window_days() -> u16 {
  DEFAULT_WINDOW_DAYS
}

const fn default_min_runs_for_alert() -> u64 {
  DEFAULT_MIN_RUNS_FOR_ALERT
}

/// How an individual judged run is classified as good or bad for an SLO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SliKind {
  /// A run is bad when its status is `failed` or `error`.
  Availability,
  /// A run is bad when it fails OR its duration exceeds `threshold_ms`.
  LatencyBudget {
    #[serde(rename = "thresholdMs")]
    threshold_ms: u32,
  },
}

impl SliKind {
  /// Returns `true` when a judged non-maintenance run violates this SLI.
  #[must_use]
  pub const fn is_bad_run(self, status: RunStatus, duration_ms: u32) -> bool {
    match self {
      Self::Availability => status.is_failure(),
      Self::LatencyBudget { threshold_ms } => status.is_failure() || duration_ms > threshold_ms,
    }
  }
}

/// One multi-window burn-rate alerting rule.
///
/// A rule fires only when BOTH `long_window_minutes` and `short_window_minutes`
/// exhibit a burn rate `>= burn_rate` (and the long window has at least
/// `min_runs_for_alert` judged runs). Requiring the short window prevents alert
/// flapping after a service has already recovered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BurnRateRule {
  pub name: String,
  pub severity: Severity,
  /// Error-budget consumption multiplier threshold (e.g. `14.4` burns 2% of a
  /// 30-day budget in 1 hour).
  pub burn_rate: f64,
  pub long_window_minutes: u32,
  pub short_window_minutes: u32,
}

impl BurnRateRule {
  /// Google SRE Workbook multi-window multi-burn-rate defaults:
  /// - Fast page (`Critical`): `>= 14.4x` over `(1h, 5m)` — 2% budget in 1h
  /// - Medium page (`Major`): `>= 6.0x` over `(6h, 30m)` — 5% budget in 6h
  /// - Slow ticket (`Minor`): `>= 3.0x` over `(24h, 2h)` — 10% budget in 24h
  #[must_use]
  pub fn sre_defaults() -> Vec<Self> {
    vec![
      Self {
        name: "fast_burn".to_owned(),
        severity: Severity::Critical,
        burn_rate: 14.4,
        long_window_minutes: 60,
        short_window_minutes: 5,
      },
      Self {
        name: "medium_burn".to_owned(),
        severity: Severity::Major,
        burn_rate: 6.0,
        long_window_minutes: 360,
        short_window_minutes: 30,
      },
      Self {
        name: "slow_burn".to_owned(),
        severity: Severity::Minor,
        burn_rate: 3.0,
        long_window_minutes: 1_440,
        short_window_minutes: 120,
      },
    ]
  }
}

/// Validation failure for an [`SloDefinition`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct SloValidationError {
  pub field: String,
  pub message: String,
}

/// Definition of a Service Level Objective evaluated against synthetic check runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SloDefinition {
  pub name: String,
  /// Objective attainment percentage strictly between `0.0` and `100.0` (e.g. `99.9`).
  pub target_pct: f64,
  /// Rolling compliance window in days (default `30`).
  #[serde(default = "default_window_days")]
  pub window_days: u16,
  pub sli_kind: SliKind,
  #[serde(default = "BurnRateRule::sre_defaults")]
  pub burn_rate_rules: Vec<BurnRateRule>,
  /// Minimum judged runs in a rule's long window required before it may fire.
  #[serde(default = "default_min_runs_for_alert")]
  pub min_runs_for_alert: u64,
}

/// Total and bad judged run counts over one time window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WindowCounts {
  pub total: u64,
  pub bad: u64,
}

impl WindowCounts {
  #[must_use]
  pub const fn new(total: u64, bad: u64) -> Self {
    Self { total, bad }
  }

  #[must_use]
  pub const fn good(self) -> u64 {
    self.total.saturating_sub(self.bad)
  }

  #[must_use]
  pub const fn saturating_add(self, other: Self) -> Self {
    Self {
      total: self.total.saturating_add(other.total),
      bad: self.bad.saturating_add(other.bad),
    }
  }

  /// Fraction of runs in this window that violated the SLI, in `0.0..=1.0`.
  #[must_use]
  #[expect(
    clippy::cast_precision_loss,
    reason = "run counts fit well within f64's 53-bit significand for ratio display"
  )]
  pub fn bad_ratio(self) -> f64 {
    if self.total == 0 {
      return 0.0;
    }
    (self.bad.min(self.total) as f64) / (self.total as f64)
  }

  /// Burn rate relative to `error_budget_fraction`: `bad_ratio / error_budget_fraction`.
  #[must_use]
  pub fn burn_rate(self, error_budget_fraction: f64) -> f64 {
    if self.total == 0 || !error_budget_fraction.is_finite() || error_budget_fraction <= 0.0 {
      return 0.0;
    }
    self.bad_ratio() / error_budget_fraction
  }
}

/// Paired long-window and short-window counts for evaluating one [`BurnRateRule`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RuleWindowCounts {
  pub long: WindowCounts,
  pub short: WindowCounts,
}

/// Outcome of evaluating a single [`BurnRateRule`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BurnRateVerdict {
  pub rule_name: String,
  pub firing: bool,
  pub long_burn_rate: f64,
  pub short_burn_rate: f64,
  pub severity: Severity,
  pub burn_rate_threshold: f64,
  pub long_window_minutes: u32,
  pub short_window_minutes: u32,
  pub long_counts: WindowCounts,
  pub short_counts: WindowCounts,
  pub sufficient_samples: bool,
}

/// State transition between the previous and current SLO burn-rate evaluations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "transition", content = "severity", rename_all = "snake_case")]
pub enum SloAlertTransition {
  /// Newly firing, or escalated to a higher [`Severity`].
  Firing(Severity),
  /// Was previously firing and all rules have now cleared.
  Resolved,
  /// Steady state (still healthy, or still firing at the same or lower severity).
  NoChange,
}

/// Complete snapshot produced by evaluating an [`SloDefinition`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SloEvaluation {
  /// Allowed failure fraction: `1.0 - target_pct / 100.0`.
  pub error_budget_fraction: f64,
  /// Judged counts across the full rolling compliance window.
  pub window_counts: WindowCounts,
  /// Actual SLI attainment percentage across the full window (`100.0` when no runs exist).
  pub attainment_pct: f64,
  /// Percentage of the rolling error budget consumed (may exceed `100.0` when overspent).
  pub budget_consumed_pct: f64,
  /// Percentage of the rolling error budget remaining (negative when overspent).
  pub budget_remaining_pct: f64,
  /// Estimated minutes until the remaining budget hits `0` at the active burn rate.
  /// `Some(0.0)` when already exhausted; `None` when not actively burning.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exhaustion_eta_minutes: Option<f64>,
  /// Per-rule burn-rate verdicts in rule definition order.
  pub verdicts: Vec<BurnRateVerdict>,
  /// Highest severity among currently firing rules, if any.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub active_severity: Option<Severity>,
  /// Alert transition relative to the prior evaluation's active severity.
  pub transition: SloAlertTransition,
}

const fn severity_rank(severity: Severity) -> u8 {
  match severity {
    Severity::Critical => 3,
    Severity::Major => 2,
    Severity::Minor => 1,
  }
}

const fn higher_severity(current: Option<Severity>, candidate: Severity) -> Severity {
  match current {
    Some(existing) if severity_rank(existing) >= severity_rank(candidate) => existing,
    _ => candidate,
  }
}

const fn compute_transition(previous_firing: Option<Severity>, current_firing: Option<Severity>) -> SloAlertTransition {
  match (previous_firing, current_firing) {
    (None, Some(severity)) => SloAlertTransition::Firing(severity),
    (Some(previous), Some(current)) if severity_rank(current) > severity_rank(previous) => {
      SloAlertTransition::Firing(current)
    },
    (Some(_), None) => SloAlertTransition::Resolved,
    (None, None) | (Some(_), Some(_)) => SloAlertTransition::NoChange,
  }
}

impl SloDefinition {
  /// Constructs an SLO with `DEFAULT_WINDOW_DAYS`, `BurnRateRule::sre_defaults()`,
  /// and `DEFAULT_MIN_RUNS_FOR_ALERT`.
  #[must_use]
  pub fn new(name: impl Into<String>, target_pct: f64, sli_kind: SliKind) -> Self {
    Self {
      name: name.into(),
      target_pct,
      window_days: DEFAULT_WINDOW_DAYS,
      sli_kind,
      burn_rate_rules: BurnRateRule::sre_defaults(),
      min_runs_for_alert: DEFAULT_MIN_RUNS_FOR_ALERT,
    }
  }

  /// Validates target bounds, window size, latency threshold, and burn-rate rules.
  pub fn validate(&self) -> Result<(), SloValidationError> {
    let err = |field: &str, message: &str| SloValidationError {
      field: field.to_owned(),
      message: message.to_owned(),
    };
    let trimmed = self.name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
      return Err(err("name", "name must be between 1 and 128 characters"));
    }
    if !self.target_pct.is_finite() || self.target_pct <= 0.0 || self.target_pct >= 100.0 {
      return Err(err("targetPct", "target must be strictly between 0 and 100"));
    }
    if self.window_days == 0 || self.window_days > MAX_WINDOW_DAYS {
      return Err(err("windowDays", "window must be between 1 and 365 days"));
    }
    if let SliKind::LatencyBudget { threshold_ms } = self.sli_kind
      && threshold_ms == 0
    {
      return Err(err(
        "sliKind.thresholdMs",
        "latency threshold must be greater than zero",
      ));
    }
    for (idx, rule) in self.burn_rate_rules.iter().enumerate() {
      if rule.name.trim().is_empty() {
        return Err(err(&format!("burnRateRules[{idx}].name"), "rule name cannot be empty"));
      }
      if !rule.burn_rate.is_finite() || rule.burn_rate <= 0.0 {
        return Err(err(
          &format!("burnRateRules[{idx}].burnRate"),
          "burn rate threshold must be a positive finite number",
        ));
      }
      if rule.short_window_minutes == 0 {
        return Err(err(
          &format!("burnRateRules[{idx}].shortWindowMinutes"),
          "short window must be at least 1 minute",
        ));
      }
      if rule.long_window_minutes < rule.short_window_minutes {
        return Err(err(
          &format!("burnRateRules[{idx}].longWindowMinutes"),
          "long window must be at least as large as short window",
        ));
      }
    }
    Ok(())
  }

  /// Error budget fraction `1.0 - target_pct / 100.0` (e.g. `0.001` for `99.9%`).
  #[must_use]
  pub fn error_budget_fraction(&self) -> f64 {
    (1.0 - self.target_pct / 100.0).clamp(0.0, 1.0)
  }

  /// Total compliance window duration in minutes (`window_days * 1440`).
  #[must_use]
  pub fn window_minutes(&self) -> f64 {
    f64::from(self.window_days) * 24.0 * 60.0
  }

  /// Evaluates the SLO using a lookup function returning [`WindowCounts`] for
  /// any requested window length in minutes.
  #[must_use]
  pub fn evaluate_with<F>(
    &self,
    window_counts: WindowCounts,
    previous_firing: Option<Severity>,
    mut counts_for_minutes: F,
  ) -> SloEvaluation
  where
    F: FnMut(u32) -> WindowCounts,
  {
    let rule_counts: Vec<RuleWindowCounts> = self
      .burn_rate_rules
      .iter()
      .map(|rule| RuleWindowCounts {
        long: counts_for_minutes(rule.long_window_minutes),
        short: counts_for_minutes(rule.short_window_minutes),
      })
      .collect();
    self.evaluate(window_counts, &rule_counts, previous_firing)
  }

  /// Evaluates the SLO from full-window counts and per-rule `(long, short)`
  /// window counts (aligned by index with `self.burn_rate_rules`).
  #[must_use]
  pub fn evaluate(
    &self,
    window_counts: WindowCounts,
    rule_counts: &[RuleWindowCounts],
    previous_firing: Option<Severity>,
  ) -> SloEvaluation {
    let error_budget_fraction = self.error_budget_fraction();
    let bad_ratio = window_counts.bad_ratio();
    let attainment_pct = (1.0 - bad_ratio) * 100.0;
    let budget_consumed_pct = if error_budget_fraction > 0.0 {
      (bad_ratio / error_budget_fraction) * 100.0
    } else if window_counts.bad > 0 {
      f64::INFINITY
    } else {
      0.0
    };
    let budget_remaining_pct = 100.0 - budget_consumed_pct;

    let mut verdicts = Vec::with_capacity(self.burn_rate_rules.len());
    let mut active_severity: Option<Severity> = None;

    for (idx, rule) in self.burn_rate_rules.iter().enumerate() {
      let counts = rule_counts.get(idx).copied().unwrap_or_default();
      let long_burn_rate = counts.long.burn_rate(error_budget_fraction);
      let short_burn_rate = counts.short.burn_rate(error_budget_fraction);
      let sufficient_samples = counts.long.total >= self.min_runs_for_alert && counts.short.total > 0;
      let firing = sufficient_samples && long_burn_rate >= rule.burn_rate && short_burn_rate >= rule.burn_rate;
      if firing {
        active_severity = Some(higher_severity(active_severity, rule.severity));
      }
      verdicts.push(BurnRateVerdict {
        rule_name: rule.name.clone(),
        firing,
        long_burn_rate,
        short_burn_rate,
        severity: rule.severity,
        burn_rate_threshold: rule.burn_rate,
        long_window_minutes: rule.long_window_minutes,
        short_window_minutes: rule.short_window_minutes,
        long_counts: counts.long,
        short_counts: counts.short,
        sufficient_samples,
      });
    }

    let exhaustion_eta_minutes = estimate_exhaustion_eta_minutes(
      budget_remaining_pct,
      self.window_minutes(),
      &verdicts,
      window_counts,
      error_budget_fraction,
    );
    let transition = compute_transition(previous_firing, active_severity);

    SloEvaluation {
      error_budget_fraction,
      window_counts,
      attainment_pct,
      budget_consumed_pct,
      budget_remaining_pct,
      exhaustion_eta_minutes,
      verdicts,
      active_severity,
      transition,
    }
  }
}

fn estimate_exhaustion_eta_minutes(
  budget_remaining_pct: f64,
  window_minutes: f64,
  verdicts: &[BurnRateVerdict],
  window_counts: WindowCounts,
  error_budget_fraction: f64,
) -> Option<f64> {
  if budget_remaining_pct <= 0.0 {
    return Some(0.0);
  }
  let active_burn_rate = if verdicts.is_empty() {
    window_counts.burn_rate(error_budget_fraction)
  } else {
    // Use the sustained active burn rate (`min(long, short)`) across rules so
    // recovery (short == 0) immediately reports no active exhaustion.
    verdicts
      .iter()
      .map(|verdict| verdict.long_burn_rate.min(verdict.short_burn_rate))
      .fold(0.0_f64, f64::max)
  };
  if !active_burn_rate.is_finite() || active_burn_rate <= 0.0 {
    return None;
  }
  let remaining_fraction = budget_remaining_pct / 100.0;
  Some((remaining_fraction * window_minutes) / active_burn_rate)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
  }

  #[test]
  fn sre_defaults_match_workbook_thresholds() {
    let rules = BurnRateRule::sre_defaults();
    assert_eq!(rules.len(), 3);

    assert_eq!(rules[0].severity, Severity::Critical);
    assert!(approx_eq(rules[0].burn_rate, 14.4, 1e-9));
    assert_eq!((rules[0].long_window_minutes, rules[0].short_window_minutes), (60, 5));

    assert_eq!(rules[1].severity, Severity::Major);
    assert!(approx_eq(rules[1].burn_rate, 6.0, 1e-9));
    assert_eq!((rules[1].long_window_minutes, rules[1].short_window_minutes), (360, 30));

    assert_eq!(rules[2].severity, Severity::Minor);
    assert!(approx_eq(rules[2].burn_rate, 3.0, 1e-9));
    assert_eq!(
      (rules[2].long_window_minutes, rules[2].short_window_minutes),
      (1_440, 120)
    );
  }

  #[test]
  fn ninety_nine_point_nine_with_zero_errors_stays_healthy() {
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    assert!(slo.validate().is_ok());

    let eval = slo.evaluate_with(WindowCounts::new(43_200, 0), None, |minutes| {
      WindowCounts::new(u64::from(minutes), 0)
    });

    assert!(approx_eq(eval.error_budget_fraction, 0.001, 1e-12));
    assert!(approx_eq(eval.attainment_pct, 100.0, 1e-9));
    assert!(approx_eq(eval.budget_consumed_pct, 0.0, 1e-9));
    assert!(approx_eq(eval.budget_remaining_pct, 100.0, 1e-9));
    assert_eq!(eval.exhaustion_eta_minutes, None);
    assert_eq!(eval.active_severity, None);
    assert_eq!(eval.transition, SloAlertTransition::NoChange);
    assert!(eval.verdicts.iter().all(|v| !v.firing));
  }

  #[test]
  fn sudden_total_outage_triggers_fast_critical_alert() {
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    // 1 run/min; last 5 minutes are 100% failing out of a 30-day window.
    // 1h window: 5/60 = 8.33% bad -> burn rate = 83.33x (>= 14.4x)
    // 5m window: 5/5 = 100% bad -> burn rate = 1000x (>= 14.4x)
    let eval = slo.evaluate_with(WindowCounts::new(43_200, 5), None, |minutes| match minutes {
      5 => WindowCounts::new(5, 5),
      30 => WindowCounts::new(30, 5),
      60 => WindowCounts::new(60, 5),
      120 => WindowCounts::new(120, 5),
      360 => WindowCounts::new(360, 5),
      1_440 => WindowCounts::new(1_440, 5),
      other => WindowCounts::new(u64::from(other), 5),
    });

    assert!(eval.verdicts[0].firing, "14.4x fast burn must fire");
    assert_eq!(eval.verdicts[0].severity, Severity::Critical);
    assert!(eval.verdicts[0].long_burn_rate > 80.0);
    assert!(approx_eq(eval.verdicts[0].short_burn_rate, 1_000.0, 1e-6));
    assert_eq!(eval.active_severity, Some(Severity::Critical));
    assert_eq!(eval.transition, SloAlertTransition::Firing(Severity::Critical));
    assert!(eval.exhaustion_eta_minutes.is_some_and(|eta| eta > 0.0 && eta < 600.0));
  }

  #[test]
  fn recovery_clears_alert_immediately_via_short_window_hysteresis() {
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    // Outage ended 5 minutes ago:
    // - 1h long window STILL holds 10 failed runs (16.7% -> 166.7x burn rate!)
    // - 5m short window now has 0 failures (0x burn rate!)
    // - 30m/2h short windows also cleared or below threshold
    let rule_counts = [
      RuleWindowCounts {
        long: WindowCounts::new(60, 10),
        short: WindowCounts::new(5, 0),
      },
      RuleWindowCounts {
        long: WindowCounts::new(360, 10),
        short: WindowCounts::new(30, 0),
      },
      RuleWindowCounts {
        long: WindowCounts::new(1_440, 10),
        short: WindowCounts::new(120, 0),
      },
    ];

    let eval = slo.evaluate(WindowCounts::new(43_200, 10), &rule_counts, Some(Severity::Critical));

    assert!(
      eval.verdicts[0].long_burn_rate > 14.4,
      "long window still holds residual errors"
    );
    assert!(approx_eq(eval.verdicts[0].short_burn_rate, 0.0, 1e-9));
    assert!(!eval.verdicts[0].firing, "short window cleared must silence rule");
    assert!(eval.verdicts.iter().all(|v| !v.firing));
    assert_eq!(eval.active_severity, None);
    assert_eq!(eval.transition, SloAlertTransition::Resolved);
    assert_eq!(eval.exhaustion_eta_minutes, None);
  }

  #[test]
  fn slow_one_percent_leak_triggers_medium_and_slow_without_critical() {
    let slo = SloDefinition::new("Checkout API", 99.9, SliKind::Availability);
    // Steady 1% error rate on a 99.9% SLO -> burn rate = 0.01 / 0.001 = 10.0x everywhere!
    // 10.0x < 14.4x (Critical does NOT fire), >= 6.0x (Major fires), >= 3.0x (Minor fires).
    let eval = slo.evaluate_with(WindowCounts::new(100_000, 1_000), None, |minutes| {
      let total = u64::from(minutes) * 100;
      let bad = total / 100;
      WindowCounts::new(total, bad)
    });

    assert!(!eval.verdicts[0].firing, "10x must not trigger 14.4x Critical");
    assert!(eval.verdicts[1].firing, "10x must trigger 6.0x Major");
    assert!(eval.verdicts[2].firing, "10x must trigger 3.0x Minor");
    assert_eq!(eval.active_severity, Some(Severity::Major));
    assert_eq!(eval.transition, SloAlertTransition::Firing(Severity::Major));

    // Re-evaluating at same severity produces NoChange (no duplicate paging).
    let repeat = slo.evaluate_with(WindowCounts::new(100_000, 1_000), Some(Severity::Major), |minutes| {
      let total = u64::from(minutes) * 100;
      WindowCounts::new(total, total / 100)
    });
    assert_eq!(repeat.transition, SloAlertTransition::NoChange);
  }

  #[test]
  fn min_runs_for_alert_guard_prevents_low_volume_false_pages() {
    let mut slo = SloDefinition::new("Low-frequency check", 99.9, SliKind::Availability);
    slo.min_runs_for_alert = 10;

    // 100% failure rate, but only 4 runs in the 1h long window (< 10).
    let rule_counts = [
      RuleWindowCounts {
        long: WindowCounts::new(4, 4),
        short: WindowCounts::new(1, 1),
      },
      RuleWindowCounts {
        long: WindowCounts::new(8, 4),
        short: WindowCounts::new(2, 2),
      },
      RuleWindowCounts {
        long: WindowCounts::new(9, 4),
        short: WindowCounts::new(3, 3),
      },
    ];
    let eval = slo.evaluate(WindowCounts::new(9, 4), &rule_counts, None);

    assert!(eval.verdicts.iter().all(|v| !v.sufficient_samples));
    assert!(eval.verdicts.iter().all(|v| !v.firing));
    assert_eq!(eval.active_severity, None);
    assert_eq!(eval.transition, SloAlertTransition::NoChange);
  }

  #[test]
  fn latency_sli_classifies_slow_and_failed_runs_as_bad() {
    let sli = SliKind::LatencyBudget { threshold_ms: 500 };
    assert!(!sli.is_bad_run(RunStatus::Passed, 120));
    assert!(!sli.is_bad_run(RunStatus::Passed, 500));
    assert!(sli.is_bad_run(RunStatus::Passed, 501));
    assert!(sli.is_bad_run(RunStatus::Degraded, 600));
    assert!(!sli.is_bad_run(RunStatus::Degraded, 400));
    assert!(sli.is_bad_run(RunStatus::Failed, 50));
    assert!(sli.is_bad_run(RunStatus::Error, 10));
  }

  #[test]
  fn validation_and_escalation_behave_as_expected() {
    let mut bad_target = SloDefinition::new("API", 100.0, SliKind::Availability);
    assert!(bad_target.validate().is_err());
    bad_target.target_pct = 99.5;
    assert!(bad_target.validate().is_ok());

    let bad_latency = SloDefinition::new("API", 99.0, SliKind::LatencyBudget { threshold_ms: 0 });
    assert!(bad_latency.validate().is_err());

    // Escalation from Major -> Critical emits Firing(Critical).
    let slo = SloDefinition::new("API", 99.9, SliKind::Availability);
    let escalated = slo.evaluate_with(WindowCounts::new(10_000, 500), Some(Severity::Major), |minutes| {
      WindowCounts::new(u64::from(minutes).max(10), u64::from(minutes).max(10))
    });
    assert_eq!(escalated.transition, SloAlertTransition::Firing(Severity::Critical));
    assert_eq!(escalated.exhaustion_eta_minutes, Some(0.0));
    assert!(escalated.budget_remaining_pct < 0.0);
  }
}
