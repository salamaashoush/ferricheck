//! What each plan allows. Enforced when checks are created or changed, so a
//! downgrade leaves existing checks running until someone edits them.

use ferricheck_core::CheckKind;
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
  pub ai: bool,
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
      ai: true,
    },
  }
}

impl Limits {
  #[must_use]
  pub const fn min_interval(&self, kind: CheckKind) -> u32 {
    match kind {
      CheckKind::Browser | CheckKind::Performance => self.min_browser_interval_seconds,
      CheckKind::Http | CheckKind::Tcp | CheckKind::Heartbeat => self.min_interval_seconds,
    }
  }
}
