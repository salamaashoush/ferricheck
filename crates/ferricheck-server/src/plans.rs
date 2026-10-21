//! What each plan allows. Enforced when checks are created or changed, so a
//! downgrade leaves existing checks running until someone edits them.

use ferricheck_core::CheckKind;
use ferricheck_core::capture::{CaptureMode, CapturePolicy};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
  pub max_checks: i64,
  pub max_browser_checks: i64,
  pub min_interval_seconds: u32,
  pub min_browser_interval_seconds: u32,
  pub max_locations_per_check: usize,
  pub max_members: i64,
  pub retention_days: u32,
  /// Days a run's trace, video and screenshots are kept; its summary stays
  /// as long as the run.
  pub artifact_days: u32,
  pub trace: Allowance,
  pub video: Allowance,
  pub ai: bool,
}

/// How far a plan lets a check keep an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Allowance {
  Never,
  /// On failure or on retry, not on every run.
  OnFailure,
  Always,
}

#[must_use]
pub fn limits(plan: &str) -> Limits {
  match plan {
    "team" => Limits {
      max_checks: 200,
      max_browser_checks: 50,
      min_interval_seconds: 30,
      min_browser_interval_seconds: 60,
      max_locations_per_check: 6,
      max_members: 25,
      retention_days: 90,
      artifact_days: 30,
      trace: Allowance::Always,
      video: Allowance::OnFailure,
      ai: true,
    },
    "enterprise" => Limits {
      max_checks: 100_000,
      max_browser_checks: 10_000,
      min_interval_seconds: 10,
      min_browser_interval_seconds: 30,
      max_locations_per_check: 20,
      max_members: 10_000,
      retention_days: 400,
      artifact_days: 90,
      trace: Allowance::Always,
      video: Allowance::Always,
      ai: true,
    },
    _ => Limits {
      max_checks: 20,
      max_browser_checks: 3,
      min_interval_seconds: 60,
      min_browser_interval_seconds: 600,
      max_locations_per_check: 2,
      max_members: 3,
      retention_days: 30,
      artifact_days: 7,
      trace: Allowance::OnFailure,
      video: Allowance::Never,
      ai: true,
    },
  }
}

impl Limits {
  /// Why `policy` is not allowed on this plan, if it is not.
  #[must_use]
  pub fn capture_refusal(&self, policy: CapturePolicy) -> Option<&'static str> {
    let refused = |mode: CaptureMode, allowance: Allowance| match allowance {
      Allowance::Always => false,
      Allowance::OnFailure => mode == CaptureMode::Always,
      Allowance::Never => mode != CaptureMode::Never,
    };
    if refused(policy.trace, self.trace) {
      return Some(match self.trace {
        Allowance::Never => "your plan does not keep traces",
        _ => "your plan keeps a trace on failure or retry, not on every run",
      });
    }
    if refused(policy.video, self.video) {
      return Some(match self.video {
        Allowance::Never => "your plan does not record video",
        _ => "your plan keeps video on failure or retry, not on every run",
      });
    }
    None
  }

  #[must_use]
  pub const fn min_interval(&self, kind: CheckKind) -> u32 {
    match kind {
      CheckKind::Browser | CheckKind::Performance => self.min_browser_interval_seconds,
      CheckKind::Http
      | CheckKind::Tcp
      | CheckKind::Heartbeat
      | CheckKind::Dns
      | CheckKind::Ssl
      | CheckKind::Multistep => self.min_interval_seconds,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn capture_follows_the_plan() {
    let policy = |trace, video| CapturePolicy { trace, video };
    let free = limits("free");
    assert!(free.capture_refusal(CapturePolicy::default()).is_none());
    assert!(
      free
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::Never))
        .is_some()
    );
    assert!(
      free
        .capture_refusal(policy(CaptureMode::OnFailure, CaptureMode::OnFailure))
        .is_some()
    );
    let team = limits("team");
    assert!(
      team
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::OnRetry))
        .is_none()
    );
    assert!(
      team
        .capture_refusal(policy(CaptureMode::OnFailure, CaptureMode::Always))
        .is_some()
    );
    assert!(
      limits("enterprise")
        .capture_refusal(policy(CaptureMode::Always, CaptureMode::Always))
        .is_none()
    );
  }
}
