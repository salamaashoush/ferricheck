//! How a check's runs are spread over its locations and when a failure
//! counts: the settings that keep one flaky location or one dropped packet
//! from waking someone.

use serde::{Deserialize, Serialize};

use crate::model::{RetryBackoff, RunStrategy};

/// The longest a retry waits, however the backoff grows.
pub const MAX_RETRY_DELAY_SECONDS: u32 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunPolicy {
  /// How long a failed attempt waits before its retry.
  #[serde(default)]
  pub retry_delay_seconds: u32,
  #[serde(default)]
  pub retry_backoff: RetryBackoff,
  /// Retry a failed attempt from another of the check's locations that has
  /// a runner online, so trouble on one location's own network does not
  /// count as the check failing. The retry is judged for the location
  /// whose attempt failed; with no other location online it runs where the
  /// attempt did.
  #[serde(default)]
  pub retry_elsewhere: bool,
  /// Locations that must be failing before an incident opens; capped at the
  /// check's location count.
  #[serde(default = "one")]
  pub location_quorum: u8,
  #[serde(default)]
  pub run_strategy: RunStrategy,
}

const fn one() -> u8 {
  1
}

impl Default for RunPolicy {
  fn default() -> Self {
    Self {
      retry_delay_seconds: 0,
      retry_backoff: RetryBackoff::default(),
      retry_elsewhere: false,
      location_quorum: 1,
      run_strategy: RunStrategy::default(),
    }
  }
}

impl RunPolicy {
  /// Seconds to wait before retry number `attempt` (1 for the first retry).
  #[must_use]
  pub fn retry_delay(self, attempt: u16) -> u32 {
    let base = self.retry_delay_seconds;
    let step = u32::from(attempt.max(1));
    let delay = match self.retry_backoff {
      RetryBackoff::Fixed => base,
      RetryBackoff::Linear => base.saturating_mul(step),
      RetryBackoff::Exponential => base.saturating_mul(2_u32.saturating_pow(step - 1)),
    };
    delay.min(MAX_RETRY_DELAY_SECONDS)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn backoff_grows_and_stops_at_the_cap() {
    let policy = |backoff| RunPolicy {
      retry_delay_seconds: 30,
      retry_backoff: backoff,
      ..RunPolicy::default()
    };
    assert_eq!(policy(RetryBackoff::Fixed).retry_delay(3), 30);
    assert_eq!(policy(RetryBackoff::Linear).retry_delay(3), 90);
    assert_eq!(policy(RetryBackoff::Exponential).retry_delay(3), 120);
    assert_eq!(
      policy(RetryBackoff::Exponential).retry_delay(10),
      MAX_RETRY_DELAY_SECONDS
    );
    assert_eq!(RunPolicy::default().retry_delay(1), 0);
  }

  #[test]
  fn absent_fields_take_their_defaults() {
    let policy: RunPolicy = serde_json::from_value(serde_json::json!({ "runStrategy": "round_robin" })).unwrap();
    assert_eq!(policy.run_strategy, RunStrategy::RoundRobin);
    assert_eq!(policy.location_quorum, 1);
    assert!(!policy.retry_elsewhere);
  }
}
