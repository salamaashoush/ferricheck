//! Request budgets every replica shares, kept in Postgres as GCRA (the
//! generic cell rate algorithm). A key stores one theoretical arrival time:
//! each request pushes it a quota interval (window / limit) further, and a
//! request that would push it more than a window past the clock is refused.
//! That is a sliding window with no bucket edges to burst across, in one
//! row per key and one round trip per request (`rate_limit_take`).
//!
//! Responses carry `RateLimit-Policy` and `RateLimit`
//! (draft-ietf-httpapi-ratelimit-headers), and `Retry-After` on 429.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use sqlx::PgPool;

/// A budget: `limit` requests in any `window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
  /// The policy's name in the response headers.
  pub name: &'static str,
  pub limit: u32,
  pub window: Duration,
}

impl Quota {
  #[must_use]
  pub const fn per_minute(name: &'static str, limit: u32) -> Self {
    Self {
      name,
      limit,
      window: Duration::from_mins(1),
    }
  }

  fn interval(self) -> f64 {
    self.window.as_secs_f64() / f64::from(self.limit.max(1))
  }
}

/// Where one quota stands after a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
  pub quota: Quota,
  pub remaining: u32,
  /// Seconds until the whole quota is available again or, once it is
  /// spent, until the next request is let through: a client that waits `t`
  /// is never refused for this quota.
  pub reset: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
  pub allowed: bool,
  pub standings: Vec<Standing>,
  /// Seconds until a refused request would be let through.
  pub retry_after: u64,
}

/// Takes one request from every bucket, or from none when any is spent.
/// Buckets are `(key, quota)`; the key names who is counted.
pub async fn take(db: &PgPool, buckets: &[(String, Quota)]) -> sqlx::Result<Decision> {
  let (keys, intervals, windows): (Vec<String>, Vec<f64>, Vec<f64>) = if buckets.len() <= 1 {
    (
      buckets.iter().map(|(key, _)| key.clone()).collect(),
      buckets.iter().map(|(_, quota)| quota.interval()).collect(),
      buckets.iter().map(|(_, quota)| quota.window.as_secs_f64()).collect(),
    )
  } else {
    let mut sorted: Vec<&(String, Quota)> = buckets.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    (
      sorted.iter().map(|(key, _)| key.clone()).collect(),
      sorted.iter().map(|(_, quota)| quota.interval()).collect(),
      sorted.iter().map(|(_, quota)| quota.window.as_secs_f64()).collect(),
    )
  };
  let rows = sqlx::query!(
    r#"SELECT key AS "key!", allowed AS "allowed!", ahead AS "ahead!" FROM rate_limit_take($1, $2, $3)"#,
    &keys,
    &intervals,
    &windows,
  )
  .fetch_all(db)
  .await?;
  let mut decision = Decision {
    allowed: rows.iter().all(|row| row.allowed),
    standings: Vec::with_capacity(rows.len()),
    retry_after: 0,
  };
  // Reported in the caller's order, which is the order headers list them.
  for (key, quota) in buckets {
    let Some(row) = rows.iter().find(|row| &row.key == key) else {
      continue;
    };
    let window = quota.window.as_secs_f64();
    let ahead = row.ahead.clamp(0.0, window);
    let remaining = whole((window - ahead) / quota.interval());
    let next = seconds(row.ahead + quota.interval() - window).max(1);
    if !row.allowed {
      decision.retry_after = decision.retry_after.max(next);
    }
    decision.standings.push(Standing {
      quota: *quota,
      remaining,
      reset: if remaining == 0 { next } else { seconds(ahead) },
    });
  }
  Ok(decision)
}

/// Names a client address in a key. An IPv6 address counts by its /64, the
/// smallest prefix a subscriber is handed, or one host could take a new
/// budget with every address it holds.
#[must_use]
pub fn address(ip: Option<IpAddr>) -> String {
  match ip {
    Some(IpAddr::V4(ip)) => ip.to_string(),
    Some(IpAddr::V6(ip)) => ip.to_ipv4_mapped().map_or_else(
      || format!("{}/64", Ipv6Addr::from(u128::from(ip) & !((1_u128 << 64) - 1))),
      |ip| ip.to_string(),
    ),
    None => "unknown".to_owned(),
  }
}

/// Forgets a key's history: a successful sign-in clears its failures.
pub async fn forget(db: &PgPool, key: &str) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM rate_limits WHERE key = $1", key)
    .execute(db)
    .await?;
  Ok(())
}

/// Drops keys whose budget has been whole for a while; they hold nothing a
/// fresh row would not.
pub async fn sweep(db: &PgPool) -> sqlx::Result<u64> {
  Ok(
    // Rows a request holds are skipped, so the sweep never waits on one.
    sqlx::query!(
      "DELETE FROM rate_limits WHERE key IN (
         SELECT key FROM rate_limits WHERE tat < now() - interval '1 hour' FOR UPDATE SKIP LOCKED
       )"
    )
    .execute(db)
    .await?
    .rows_affected(),
  )
}

fn whole(value: f64) -> u32 {
  Duration::try_from_secs_f64(value.max(0.0)).map_or(u32::MAX, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

fn seconds(value: f64) -> u64 {
  Duration::try_from_secs_f64(value.max(0.0)).map_or(u64::MAX, |d| d.as_secs() + u64::from(d.subsec_nanos() > 0))
}

impl Decision {
  /// `RateLimit-Policy` and `RateLimit`, one list member per quota.
  #[must_use]
  pub fn header_values(&self) -> (String, String) {
    let mut policy = String::with_capacity(self.standings.len() * 24);
    let mut current = String::with_capacity(self.standings.len() * 24);
    for (index, s) in self.standings.iter().enumerate() {
      if index > 0 {
        policy.push_str(", ");
        current.push_str(", ");
      }
      let _ = write!(
        policy,
        "\"{}\";q={};w={}",
        s.quota.name,
        s.quota.limit,
        s.quota.window.as_secs()
      );
      let _ = write!(current, "\"{}\";r={};t={}", s.quota.name, s.remaining, s.reset);
    }
    (policy, current)
  }

  pub fn write_headers(&self, headers: &mut HeaderMap) {
    if self.standings.is_empty() {
      return;
    }
    let (policy, current) = self.header_values();
    if let (Ok(policy), Ok(current)) = (HeaderValue::from_str(&policy), HeaderValue::from_str(&current)) {
      headers.insert("ratelimit-policy", policy);
      headers.insert("ratelimit", current);
    }
    if !self.allowed {
      headers.insert(axum::http::header::RETRY_AFTER, HeaderValue::from(self.retry_after));
    }
  }
}

/// Where the request's authentication leaves its rate-limit decision, for
/// [`headers`] to put on whatever response the handler makes.
#[derive(Debug, Clone, Default)]
pub struct Slot(Arc<OnceLock<Decision>>);

impl Slot {
  pub fn fill(&self, decision: Decision) {
    let _ = self.0.set(decision);
  }
}

/// Middleware: gives the request a [`Slot`] and copies the decision into
/// the response's headers.
pub async fn headers(mut request: Request, next: Next) -> Response {
  let slot = Slot::default();
  request.extensions_mut().insert(slot.clone());
  let mut response = next.run(request).await;
  if let Some(decision) = slot.0.get() {
    decision.write_headers(response.headers_mut());
  }
  response
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ipv6_counts_by_its_64() {
    let one: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
    let two: IpAddr = "2001:db8:1:2:bbbb::9".parse().unwrap();
    let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
    assert_eq!(address(Some(one)), "2001:db8:1:2::/64");
    assert_eq!(address(Some(one)), address(Some(two)));
    assert_ne!(address(Some(one)), address(Some(other)));
    assert_eq!(address(Some("203.0.113.7".parse().unwrap())), "203.0.113.7");
    assert_eq!(address(Some("::ffff:203.0.113.7".parse().unwrap())), "203.0.113.7");
    assert_eq!(address(None), "unknown");
  }

  #[test]
  fn headers_follow_the_draft() {
    let decision = Decision {
      allowed: false,
      standings: vec![
        Standing {
          quota: Quota::per_minute("key", 600),
          remaining: 0,
          reset: 60,
        },
        Standing {
          quota: Quota::per_minute("org", 1200),
          remaining: 17,
          reset: 59,
        },
      ],
      retry_after: 1,
    };
    let (policy, current) = decision.header_values();
    assert_eq!(policy, r#""key";q=600;w=60, "org";q=1200;w=60"#);
    assert_eq!(current, r#""key";r=0;t=60, "org";r=17;t=59"#);
    let mut headers = HeaderMap::new();
    decision.write_headers(&mut headers);
    assert_eq!(headers["retry-after"], "1");
  }
}
