//! An organization's network allowlist, as every request for it is held to.
//!
//! The address is the one the rate limiter counts: the peer, or behind
//! `FERRICHECK_TRUST_PROXY` the right-most `X-Forwarded-For` entry; any
//! other forwarded header is never read. Sessions, API keys (exchanged CI
//! tokens included), OAuth tokens, everything MCP forwards, SCIM, respond
//! links and a session's connect URLs are member access and refused from
//! outside the list with 403. A calendar feed carries an organization with a
//! list only if its URL was made from inside it, since calendar servers read
//! it from anywhere. Runners, tunnels, public status pages, share links and
//! inbound webhooks are not member access, and never read it.
//!
//! A refusal is audited, at most once every ten minutes per address and
//! 30 times an hour per organization, so a scanner cannot flood the log;
//! the rest are counted by the hour and written as one entry once the hour
//! is over, so a scanner cannot hide later refusals by spending the budget
//! either.

use std::net::IpAddr;
use std::time::Duration;

use axum::extract::MatchedPath;
use axum::http::request::Parts;
use serde_json::json;
use uuid::Uuid;

use crate::api::audit;
use crate::auth::{Actor, Client};
use crate::error::ApiError;
use crate::limiter::{self, Quota};
use crate::state::AppState;

/// What a refusal says.
pub const REFUSAL: &str = "this organization admits requests only from its allowed networks";

/// The routes an owner's recovery pass opens: the allowlist itself.
pub const RECOVERY_ROUTES: &[&str] = &["/api/v1/orgs/{org}/network"];

const PER_ADDRESS: Quota = Quota {
  name: "network-refusal",
  limit: 1,
  window: Duration::from_mins(10),
};

const PER_ORG: Quota = Quota {
  name: "network-refusals",
  limit: 30,
  window: Duration::from_hours(1),
};

/// Whether `org`'s allowlist admits `ip`.
pub async fn admits(state: &AppState, org: Uuid, ip: Option<IpAddr>) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT org_network_admits($1, $2::text::inet) AS "admits!""#,
    org,
    ip.map(|ip| ip.to_canonical().to_string()),
  )
  .fetch_one(&state.db)
  .await
}

/// A request for `org` from `ip`, outside its allowlist: let through only
/// on the allowlist's own routes for a session holding an owner's recovery
/// pass, else audited (within its budget) and refused.
pub async fn outside(
  state: &AppState,
  parts: &Parts,
  actor: &Actor,
  org: Uuid,
  ip: Option<IpAddr>,
) -> Result<(), ApiError> {
  let route = parts.extensions.get::<MatchedPath>().map(MatchedPath::as_str);
  if let (Actor::User { session_id, .. }, Some(route)) = (actor, route)
    && RECOVERY_ROUTES.contains(&route)
    && passed(state, *session_id, org).await?
  {
    return Ok(());
  }
  let client = Client::of(parts, state);
  let who = audit::Actor {
    user: actor.user_id(),
    key: actor.key_id(),
    method: actor.auth_method(client.mcp.is_some()),
    client: Some(&client),
  };
  Err(refuse(state, org, ip, who, route, parts.method.as_str()).await?)
}

/// Audits a refusal from outside `org`'s allowlist, within its budget, and
/// answers the refusal.
pub async fn refuse(
  state: &AppState,
  org: Uuid,
  ip: Option<IpAddr>,
  actor: audit::Actor<'_>,
  route: Option<&str>,
  method: &str,
) -> Result<ApiError, ApiError> {
  let decision = limiter::take(
    &state.db,
    &[
      (format!("network:{org}:{}", limiter::address(ip)), PER_ADDRESS),
      (format!("network:{org}"), PER_ORG),
    ],
  )
  .await?;
  if decision.allowed {
    audit::write(
      &state.db,
      audit::Scope::Org(org),
      actor,
      "network.refused",
      ip.map_or_else(|| "unknown".to_owned(), |ip| ip.to_string()),
      json!({ "route": route, "method": method }),
    )
    .await?;
  } else {
    sqlx::query!(
      "INSERT INTO network_refusals_suppressed (org_id, hour, refusals) VALUES ($1, date_trunc('hour', now()), 1)
       ON CONFLICT (org_id, hour) DO UPDATE SET refusals = network_refusals_suppressed.refusals + 1",
      org
    )
    .execute(&state.db)
    .await?;
  }
  Ok(ApiError::Forbidden(REFUSAL))
}

/// Writes one entry for each hour gone by whose refusals past the budget
/// were only counted.
pub async fn summarize_suppressed(state: &AppState) -> sqlx::Result<()> {
  let mut tx = state.db.begin().await?;
  let hours = sqlx::query!(
    "DELETE FROM network_refusals_suppressed WHERE (org_id, hour) IN (
       SELECT org_id, hour FROM network_refusals_suppressed WHERE hour < date_trunc('hour', now())
       LIMIT 500 FOR UPDATE SKIP LOCKED)
     RETURNING org_id, hour, refusals"
  )
  .fetch_all(&mut *tx)
  .await?;
  for hour in hours {
    audit::write(
      &mut *tx,
      audit::Scope::Org(hour.org_id),
      audit::Actor::SYSTEM,
      "network.refusals_suppressed",
      hour.hour.to_rfc3339(),
      json!({ "hour": hour.hour, "refusals": hour.refusals }),
    )
    .await?;
  }
  tx.commit().await
}

/// Whether `session` holds an unexpired recovery pass for `org`.
pub async fn passed(state: &AppState, session: Uuid, org: Uuid) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM network_recovery_passes
                      WHERE session_id = $1 AND org_id = $2 AND expires_at > now()) AS "e!""#,
    session,
    org,
  )
  .fetch_one(&state.db)
  .await
}

/// A network an allowlist names: an address, or an address and a prefix
/// length with no bits set past it, in canonical form.
pub fn parse_cidr(text: &str) -> Result<String, String> {
  let text = text.trim();
  let (address, prefix) = match text.split_once('/') {
    Some((address, prefix)) => (address, Some(prefix)),
    None => (text, None),
  };
  let address: IpAddr = address
    .parse()
    .map_err(|_| format!("{text} is not an IPv4 or IPv6 address or range"))?;
  let width: u8 = if address.is_ipv4() { 32 } else { 128 };
  let prefix: u8 = match prefix {
    Some(prefix) => prefix
      .parse()
      .ok()
      .filter(|prefix| *prefix <= width)
      .ok_or_else(|| format!("{text} has a prefix length past {width}"))?,
    None => width,
  };
  if prefix == 0 {
    return Err("a range covering every address admits everyone; clear the list instead".to_owned());
  }
  let bits = match address {
    IpAddr::V4(ip) => u128::from(u32::from(ip)),
    IpAddr::V6(ip) => u128::from(ip),
  };
  let host = u32::from(width - prefix);
  let mask = if host >= 128 { 0 } else { u128::MAX << host };
  let masked = match address {
    IpAddr::V4(_) => mask & u128::from(u32::MAX),
    IpAddr::V6(_) => mask,
  };
  if bits & !masked != 0 {
    return Err(format!(
      "{text} has bits set past its prefix length; the range starts at {}",
      match address {
        IpAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::from(u32::try_from(bits & masked).unwrap_or(0))),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::from(bits & masked)),
      }
    ));
  }
  Ok(format!("{address}/{prefix}"))
}

/// Whether `ip` is in `cidr`, a range [`parse_cidr`] wrote.
#[must_use]
pub fn contains(cidr: &str, ip: IpAddr) -> bool {
  let Some((address, prefix)) = cidr.split_once('/') else {
    return false;
  };
  let (Ok(address), Ok(prefix)) = (address.parse::<IpAddr>(), prefix.parse::<u32>()) else {
    return false;
  };
  let (net, ip, width) = match (address, ip) {
    (IpAddr::V4(net), IpAddr::V4(ip)) => (u128::from(u32::from(net)), u128::from(u32::from(ip)), 32),
    (IpAddr::V6(net), IpAddr::V6(ip)) => (u128::from(net), u128::from(ip), 128),
    (IpAddr::V4(net), IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
      Some(ip) => (u128::from(u32::from(net)), u128::from(u32::from(ip)), 32),
      None => return false,
    },
    (IpAddr::V6(_), IpAddr::V4(_)) => return false,
  };
  let host = width - prefix.min(width);
  let mask = if host >= 128 { 0 } else { u128::MAX << host };
  net & mask == ip & mask
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ranges_are_written_canonically_and_checked() {
    assert_eq!(parse_cidr("203.0.113.0/24").unwrap(), "203.0.113.0/24");
    assert_eq!(parse_cidr(" 198.51.100.7 ").unwrap(), "198.51.100.7/32");
    assert_eq!(parse_cidr("2001:db8::/32").unwrap(), "2001:db8::/32");
    assert_eq!(parse_cidr("2001:db8::1").unwrap(), "2001:db8::1/128");
    assert!(parse_cidr("203.0.113.5/24").unwrap_err().contains("203.0.113.0"));
    assert!(parse_cidr("10.0.0.0/33").is_err());
    assert!(parse_cidr("0.0.0.0/0").is_err());
    assert!(parse_cidr("::/0").is_err());
    assert!(parse_cidr("office").is_err());
  }

  #[test]
  fn an_address_is_in_its_range() {
    let v4: IpAddr = "203.0.113.9".parse().unwrap();
    assert!(contains("203.0.113.0/24", v4));
    assert!(!contains("203.0.114.0/24", v4));
    assert!(contains("203.0.113.9/32", v4));
    let mapped: IpAddr = "::ffff:203.0.113.9".parse().unwrap();
    assert!(contains("203.0.113.0/24", mapped));
    let v6: IpAddr = "2001:db8:1::5".parse().unwrap();
    assert!(contains("2001:db8::/32", v6));
    assert!(!contains("2001:db9::/32", v6));
    assert!(!contains("203.0.113.0/24", v6));
  }
}
