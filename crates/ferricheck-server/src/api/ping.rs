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

use crate::auth::ClientIp;
use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_run};
use crate::error::{ApiError, ApiResult};
use crate::extract::Path;
use crate::limiter::{self, Quota};
use crate::state::AppState;

/// Pings per check, across every replica.
const PINGS: Quota = Quota::per_minute("pings", 30);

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
  ping(&state, &token, RunStatus::Passed, sender(&method, ip, &headers), &body).await
}

async fn failure(
  State(state): State<AppState>,
  Path(token): Path<String>,
  method: Method,
  ClientIp(ip): ClientIp,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<StatusCode> {
  ping(&state, &token, RunStatus::Failed, sender(&method, ip, &headers), &body).await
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

async fn ping(state: &AppState, token: &str, status: RunStatus, from: Ping, body: &[u8]) -> ApiResult<StatusCode> {
  let decision = limiter::take(&state.db, &[(format!("ping:{token}"), PINGS)]).await?;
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
      job_id: None,
      trigger: Trigger::Api,
      attempt: 0,
      delivery: 0,
      retry_of: None,
      judged_location_id: None,
      missed_deadline: false,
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
