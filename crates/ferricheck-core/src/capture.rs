//! What a run keeps beyond its summary: the trace, the video. A check sets
//! a policy; the control plane turns it into a directive per job, because
//! only it knows whether this is a retry, how many failures of the current
//! outage already kept theirs, and when a passing baseline is due.

use serde::{Deserialize, Serialize};

/// When to keep an artifact, as a check's owner chooses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
  Always,
  #[default]
  OnFailure,
  /// Attempts after the first, passed or failed.
  OnRetry,
  Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CapturePolicy {
  #[serde(default)]
  pub trace: CaptureMode,
  #[serde(default = "never")]
  pub video: CaptureMode,
  /// A screenshot of each test's page as it ended. Browser checks only.
  #[serde(default)]
  pub screenshot: CaptureMode,
  /// Every request and response of the run as a HAR archive, which a
  /// project can keep to replay. Browser checks only.
  #[serde(default = "never")]
  pub har: CaptureMode,
}

const fn never() -> CaptureMode {
  CaptureMode::Never
}

impl Default for CapturePolicy {
  fn default() -> Self {
    Self {
      trace: CaptureMode::OnFailure,
      video: CaptureMode::Never,
      screenshot: CaptureMode::OnFailure,
      har: CaptureMode::Never,
    }
  }
}

impl CapturePolicy {
  /// The trace alone, for the kinds that keep nothing else.
  #[must_use]
  pub const fn trace_only(trace: CaptureMode) -> Self {
    Self {
      trace,
      video: CaptureMode::Never,
      screenshot: CaptureMode::Never,
      har: CaptureMode::Never,
    }
  }
}

/// Whether the runner keeps an artifact, decided before the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Keep {
  Always,
  #[default]
  OnFailure,
  Never,
}

impl Keep {
  #[must_use]
  pub const fn keeps(self, failed: bool) -> bool {
    match self {
      Self::Always => true,
      Self::OnFailure => failed,
      Self::Never => false,
    }
  }
}

/// The control plane's instruction to the runner for one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CaptureDirective {
  #[serde(default)]
  pub trace: Keep,
  #[serde(default = "keep_never")]
  pub video: Keep,
  /// A control plane that predates screenshot policies keeps a failing
  /// run's screenshot, as before.
  #[serde(default)]
  pub screenshot: Keep,
  #[serde(default = "keep_never")]
  pub har: Keep,
}

const fn keep_never() -> Keep {
  Keep::Never
}

/// What the control plane knows when it hands out a job.
#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureState {
  pub attempt: u16,
  /// Failures at this location in the current outage whose artifacts were
  /// kept; past [`OUTAGE_FULL_CAPTURES`] only one per [`OUTAGE_SAMPLE`] is.
  pub kept_failures: u32,
  /// Seconds since a failure at this location last kept its artifacts.
  pub since_kept_failure: Option<u64>,
  /// Seconds since a passing run at this location last kept its trace.
  pub since_baseline: Option<u64>,
}

/// Failures of one outage that always keep their evidence.
pub const OUTAGE_FULL_CAPTURES: u32 = 3;
/// After those, one failure per this many seconds keeps it.
pub const OUTAGE_SAMPLE: u64 = 600;
/// A passing run keeps its trace at most this often, as the comparison
/// baseline.
pub const BASELINE_EVERY: u64 = 3600;

impl CapturePolicy {
  /// The directive for one job.
  #[must_use]
  pub fn directive(self, state: CaptureState) -> CaptureDirective {
    let failures_allowed = state.kept_failures < OUTAGE_FULL_CAPTURES
      || state.since_kept_failure.is_none_or(|seconds| seconds >= OUTAGE_SAMPLE);
    let baseline_due = state.since_baseline.is_none_or(|seconds| seconds >= BASELINE_EVERY);
    let keep = |mode: CaptureMode, baseline: bool| {
      let always = match mode {
        CaptureMode::Always => true,
        CaptureMode::OnRetry => state.attempt > 0,
        CaptureMode::OnFailure => baseline && baseline_due,
        CaptureMode::Never => false,
      };
      if always {
        Keep::Always
      } else if mode == CaptureMode::OnFailure && failures_allowed {
        Keep::OnFailure
      } else {
        Keep::Never
      }
    };
    CaptureDirective {
      trace: keep(self.trace, true),
      video: keep(self.video, false),
      screenshot: keep(self.screenshot, false),
      har: keep(self.har, false),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn state() -> CaptureState {
    CaptureState {
      since_baseline: Some(10),
      ..CaptureState::default()
    }
  }

  #[test]
  fn defaults_keep_the_trace_of_a_failure_only() {
    let directive = CapturePolicy::default().directive(state());
    assert_eq!(directive.trace, Keep::OnFailure);
    assert_eq!(directive.video, Keep::Never);
  }

  #[test]
  fn a_due_baseline_keeps_a_passing_trace() {
    let directive = CapturePolicy::default().directive(CaptureState {
      since_baseline: None,
      ..state()
    });
    assert_eq!(directive.trace, Keep::Always);
  }

  #[test]
  fn an_outage_stops_keeping_every_failure() {
    let policy = CapturePolicy {
      trace: CaptureMode::OnFailure,
      video: CaptureMode::OnFailure,
      ..CapturePolicy::default()
    };
    let busy = CaptureState {
      kept_failures: 3,
      since_kept_failure: Some(120),
      ..state()
    };
    assert_eq!(policy.directive(busy).trace, Keep::Never);
    assert_eq!(policy.directive(busy).video, Keep::Never);
    let sampled = CaptureState {
      since_kept_failure: Some(600),
      ..busy
    };
    assert_eq!(policy.directive(sampled).trace, Keep::OnFailure);
  }

  #[test]
  fn on_retry_keeps_later_attempts_only() {
    let policy = CapturePolicy {
      trace: CaptureMode::OnRetry,
      video: CaptureMode::OnRetry,
      screenshot: CaptureMode::OnRetry,
      har: CaptureMode::OnRetry,
    };
    assert_eq!(policy.directive(state()).trace, Keep::Never);
    assert_eq!(policy.directive(state()).har, Keep::Never);
    let retry = CaptureState { attempt: 1, ..state() };
    assert_eq!(policy.directive(retry).video, Keep::Always);
    assert_eq!(policy.directive(retry).screenshot, Keep::Always);
    assert_eq!(policy.directive(retry).har, Keep::Always);
  }

  #[test]
  fn an_old_check_reads_with_the_default_policy() {
    let policy: CapturePolicy = serde_json::from_str(r#"{"trace":"on_failure","video":"never"}"#).unwrap();
    assert_eq!(policy, CapturePolicy::default());
    assert_eq!(policy.directive(state()).screenshot, Keep::OnFailure);
    assert_eq!(policy.directive(state()).har, Keep::Never);
    let directive: CaptureDirective = serde_json::from_str(r#"{"trace":"always","video":"never"}"#).unwrap();
    assert_eq!((directive.screenshot, directive.har), (Keep::OnFailure, Keep::Never));
  }
}
