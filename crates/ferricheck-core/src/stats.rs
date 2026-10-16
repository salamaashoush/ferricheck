//! Fixed latency buckets for the hourly rollup. Changing the bounds
//! invalidates every stored histogram, so add a migration with any change.

/// Upper bounds in milliseconds; the last bucket is everything above.
pub const BUCKET_BOUNDS_MS: [u32; 24] = [
  2, 5, 10, 25, 50, 75, 100, 150, 200, 300, 400, 500, 750, 1_000, 1_500, 2_000, 3_000, 5_000, 7_500, 10_000, 15_000,
  20_000, 30_000, 60_000,
];

pub const BUCKETS: usize = BUCKET_BOUNDS_MS.len() + 1;

#[must_use]
pub fn bucket_of(duration_ms: u32) -> usize {
  BUCKET_BOUNDS_MS.partition_point(|&bound| bound < duration_ms)
}

/// A histogram with one run in the bucket for `duration_ms`.
#[must_use]
pub fn single(duration_ms: u32) -> [i32; BUCKETS] {
  let mut histogram = [0; BUCKETS];
  histogram[bucket_of(duration_ms)] = 1;
  histogram
}

/// The `quantile` (0 to 1) of a histogram, interpolated linearly inside the
/// bucket it falls in. `None` when the histogram is empty.
#[must_use]
pub fn quantile(histogram: &[u32], quantile: f64) -> Option<f64> {
  let total = histogram.iter().fold(0_u32, |sum, &count| sum.saturating_add(count));
  if total == 0 {
    return None;
  }
  let rank = quantile.clamp(0.0, 1.0) * f64::from(total);
  let mut seen = 0_u32;
  for (index, &count) in histogram.iter().enumerate() {
    if count == 0 {
      continue;
    }
    let before = f64::from(seen);
    seen = seen.saturating_add(count);
    if f64::from(seen) >= rank {
      let lower = if index == 0 {
        0.0
      } else {
        f64::from(BUCKET_BOUNDS_MS[index - 1])
      };
      let upper = BUCKET_BOUNDS_MS
        .get(index)
        .map_or(lower * 2.0, |&bound| f64::from(bound));
      return Some(lower + (upper - lower) * ((rank - before) / f64::from(count)));
    }
  }
  BUCKET_BOUNDS_MS.last().map(|&bound| f64::from(bound))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn buckets_are_upper_inclusive() {
    assert_eq!(bucket_of(0), 0);
    assert_eq!(bucket_of(2), 0);
    assert_eq!(bucket_of(3), 1);
    assert_eq!(bucket_of(25), 3);
    assert_eq!(bucket_of(26), 4);
    assert_eq!(bucket_of(60_000), BUCKETS - 2);
    assert_eq!(bucket_of(90_000), BUCKETS - 1);
  }

  #[test]
  fn quantiles_land_in_their_bucket() {
    let mut histogram = vec![0_u32; BUCKETS];
    histogram[bucket_of(90)] = 90;
    histogram[bucket_of(900)] = 10;
    let p50 = quantile(&histogram, 0.5).unwrap();
    assert!((75.0..=100.0).contains(&p50), "{p50}");
    let p95 = quantile(&histogram, 0.95).unwrap();
    assert!((750.0..=1000.0).contains(&p95), "{p95}");
    assert_eq!(quantile(&[0; BUCKETS], 0.5), None);
  }
}
