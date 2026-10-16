//! A fixed-window counter per key, for login and other abuse-prone routes.
//! Per replica: a determined attacker gets N attempts per replica, which is
//! still a hard cap, and needs no shared store.

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;

#[derive(Debug)]
pub struct Limiter {
  window: Duration,
  max: u32,
  hits: Mutex<FxHashMap<String, (Instant, u32)>>,
}

impl Limiter {
  #[must_use]
  pub fn new(max: u32, window: Duration) -> Self {
    Self {
      window,
      max,
      hits: Mutex::default(),
    }
  }

  /// Counts a hit; `false` once the key is over its budget for the window.
  pub fn allow(&self, key: &str) -> bool {
    let now = Instant::now();
    let mut hits = self.hits.lock();
    if hits.len() > 50_000 {
      hits.retain(|_, (start, _)| now.duration_since(*start) < self.window);
    }
    let entry = hits.entry(key.to_owned()).or_insert((now, 0));
    if now.duration_since(entry.0) >= self.window {
      *entry = (now, 0);
    }
    entry.1 += 1;
    entry.1 <= self.max
  }

  pub fn reset(&self, key: &str) {
    self.hits.lock().remove(key);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn caps_each_key() {
    let limiter = Limiter::new(2, Duration::from_secs(60));
    assert!(limiter.allow("a"));
    assert!(limiter.allow("a"));
    assert!(!limiter.allow("a"));
    assert!(limiter.allow("b"));
    limiter.reset("a");
    assert!(limiter.allow("a"));
  }
}
