//! Summaries of what a scenario timed.

use std::time::Duration;

use serde_json::{Value, json};

/// p50, p95, p99 and the extremes of `samples`, in milliseconds.
pub fn summary(samples: &[Duration]) -> Value {
  if samples.is_empty() {
    return json!({ "n": 0 });
  }
  let mut sorted = samples.to_vec();
  sorted.sort();
  let at = |p: usize| ms(sorted[(sorted.len() * p / 100).min(sorted.len() - 1)]);
  json!({
    "n": sorted.len(),
    "p50Ms": at(50),
    "p95Ms": at(95),
    "p99Ms": at(99),
    "maxMs": ms(sorted[sorted.len() - 1]),
  })
}

pub fn ms(duration: Duration) -> f64 {
  (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

/// Bytes as MiB.
pub fn mib(bytes: u64) -> f64 {
  f64::from(u32::try_from(bytes >> 10).unwrap_or(u32::MAX)) / 1024.0
}

/// `count` per second over `took`, to one decimal.
pub fn rate(count: usize, took: Duration) -> f64 {
  let count = u32::try_from(count).map_or(f64::from(u32::MAX), f64::from);
  (count / took.as_secs_f64().max(0.001) * 10.0).round() / 10.0
}
