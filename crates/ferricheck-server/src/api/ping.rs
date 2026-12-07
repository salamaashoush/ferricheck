//! Heartbeat pings: the monitored job calls `/ping/{token}` when it
//! succeeds and `/ping/{token}/fail` when it knows it failed. Any method
//! works, so `curl -fsS` in a crontab is enough.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::routing::any;
use chrono::Utc;
use ferricheck_core::detail::Ping;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};
use sha2::{Digest, Sha256};

use crate::auth::ClientIp;
use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_run};
use crate::error::{ApiError, ApiResult};
use crate::extract::Path;
use crate::limiter::{self, Quota};
use crate::state::AppState;

/// Pings per check, across every replica.
const PINGS: Quota = Quota::per_minute("pings", 30);
/// Pings per source address, across every replica, so probing random tokens
/// cannot flood `rate_limits` or enumerate checks.
const PINGS_PER_ADDRESS: Quota = Quota::per_minute("pings_ip", 300);

fn token_bucket_key(token: &str) -> String {
  let digest = Sha256::digest(token.as_bytes());
  format!("ping:{}", hex::encode(&digest[..16]))
}

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/ping/{token}", any(success))
    .route("/ping/{token}/fail", any(failure))
    .layer(DefaultBodyLimit::max(64 * 1024))
}

async fn success(
  State(state): State<AppState>,
  Path(token): Path<String>,
  method: Method,
  ClientIp(ip): ClientIp,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<StatusCode> {
  ping(
    &state,
    &token,
    ip,
    RunStatus::Passed,
    sender(&method, ip, &headers),
    &body,
  )
  .await
}

async fn failure(
  State(state): State<AppState>,
  Path(token): Path<String>,
  method: Method,
  ClientIp(ip): ClientIp,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<StatusCode> {
  ping(
    &state,
    &token,
    ip,
    RunStatus::Failed,
    sender(&method, ip, &headers),
    &body,
  )
  .await
}

fn sender(method: &Method, ip: Option<std::net::IpAddr>, headers: &HeaderMap) -> Ping {
  Ping {
    method: method.to_string(),
    address: ip.map(|ip| ip.to_string()),
    user_agent: headers
      .get(header::USER_AGENT)
      .and_then(|v| v.to_str().ok())
      .map(|ua| ua.chars().take(200).collect()),
  }
}

async fn ping(
  state: &AppState,
  token: &str,
  ip: Option<std::net::IpAddr>,
  status: RunStatus,
  from: Ping,
  body: &[u8],
) -> ApiResult<StatusCode> {
  let ip_decision = limiter::take(
    &state.db,
    &[(format!("ping-ip:{}", limiter::address(ip)), PINGS_PER_ADDRESS)],
  )
  .await?;
  if !ip_decision.allowed {
    return Err(ApiError::RateLimited(ip_decision.retry_after));
  }
  let decision = limiter::take(&state.db, &[(token_bucket_key(token), PINGS)]).await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  let check = sqlx::query!(
    r#"UPDATE heartbeat_deadlines d SET
         last_ping_at = now(),
         deadline_at = now() + make_interval(secs => (c.config->>'periodSeconds')::int + coalesce((c.config->>'graceSeconds')::int, 0))
       FROM checks c
       WHERE c.ping_token = $1 AND c.enabled AND d.check_id = c.id
       RETURNING c.id, c.org_id"#,
    token,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  let log = (!body.is_empty()).then(|| String::from_utf8_lossy(&body[..body.len().min(10_000)]).into_owned());
  record_run(
    state,
    RunInput {
      org_id: check.org_id,
      check_id: check.id,
      location_id: CONTROL_PLANE_LOCATION,
      runner_id: None,
      job: None,
      trigger: Trigger::Api,
      attempt: 0,
      delivery: 0,
      retry_of: None,
      judged_location_id: None,
      report: RunReport {
        status,
        started_at: Utc::now(),
        duration_ms: 0,
        error: (status == RunStatus::Failed).then(|| "The job reported a failure".to_owned()),
        cause: None,
        detail: RunDetail {
          log,
          ping: Some(from),
          ..RunDetail::default()
        },
        artifacts: Vec::new(),
        trace: None,
        browser: None,
        results: None,
      },
    },
  )
  .await?;
  Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ping_rate_limit_key_hashes_raw_token() {
    let raw = "hb_secret_token_value_12345";
    let key = token_bucket_key(raw);
    assert!(key.starts_with("ping:"));
    assert!(!key.contains(raw));
    assert_eq!(key.len(), "ping:".len() + 32);
    assert_eq!(key, token_bucket_key(raw));
    assert_ne!(key, token_bucket_key("hb_other_token_value_67890"));
  }
}
