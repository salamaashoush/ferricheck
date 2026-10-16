//! Heartbeat pings: the monitored job calls `/ping/{token}` when it
//! succeeds and `/ping/{token}/fail` when it knows it failed. Any method
//! works, so `curl -fsS` in a crontab is enough.

use std::sync::LazyLock;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::any;
use chrono::Utc;
use ferricheck_core::protocol::{RunDetail, RunReport};
use ferricheck_core::{RunStatus, Trigger};

use crate::engine::record::{CONTROL_PLANE_LOCATION, RunInput, record_run};
use crate::error::{ApiError, ApiResult};
use crate::limiter::Limiter;
use crate::state::AppState;

static PINGS: LazyLock<Limiter> = LazyLock::new(|| Limiter::new(30, Duration::from_secs(60)));

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/ping/{token}", any(success))
    .route("/ping/{token}/fail", any(failure))
    .layer(DefaultBodyLimit::max(64 * 1024))
}

async fn success(State(state): State<AppState>, Path(token): Path<String>, body: Bytes) -> ApiResult<StatusCode> {
  ping(&state, &token, RunStatus::Passed, &body).await
}

async fn failure(State(state): State<AppState>, Path(token): Path<String>, body: Bytes) -> ApiResult<StatusCode> {
  ping(&state, &token, RunStatus::Failed, &body).await
}

async fn ping(state: &AppState, token: &str, status: RunStatus, body: &[u8]) -> ApiResult<StatusCode> {
  if !PINGS.allow(token) {
    return Err(ApiError::TooMany("too many pings for this check"));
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
      job_id: None,
      trigger: Trigger::Api,
      attempt: 0,
      report: RunReport {
        status,
        started_at: Utc::now(),
        duration_ms: 0,
        error: (status == RunStatus::Failed).then(|| "The job reported a failure".to_owned()),
        detail: RunDetail {
          log,
          ..RunDetail::default()
        },
        artifacts: Vec::new(),
      },
    },
  )
  .await?;
  Ok(StatusCode::OK)
}
