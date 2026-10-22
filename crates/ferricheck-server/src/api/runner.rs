//! The runner protocol (see `ferricheck_core::protocol`).

use std::collections::BTreeMap;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{post, put};
use axum::{Json, Router};
use ferricheck_core::capture::{CaptureDirective, CaptureMode, CaptureState, Keep};
use ferricheck_core::protocol::{
  Artifact, CheckSpec, ClaimRequest, ClaimResponse, EnvVar, Job, LiveStep, MAX_LIVE_STEPS, RunReport, Task,
};
use ferricheck_core::recording::RecordingEnd;
use ferricheck_core::{BrowserName, CheckConfig, CheckKind, ErrorCause, JobKind, TlsOptions, TraceContext, Trigger};
use rand::RngExt as _;
use serde_json::json;
use uuid::Uuid;

use crate::api::checks::{EnvOverride, TRIAL_ENV};
use crate::config::{MAX_CLAIM_WAIT, RUNNER_LEASE};
use crate::crypto::hash_token;
use crate::engine::record::{RunInput, record_run};
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::plans::Allowance;
use crate::state::AppState;
use crate::storage::{Storage, valid_artifact_name};

const MAX_ARTIFACT: usize = 64 * 1024 * 1024;
const MAX_JOBS_PER_CLAIM: u32 = 32;

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/runner/v1/claim", post(claim))
    .route(
      "/runner/v1/jobs/{job}/artifacts/{name}",
      put(upload).layer(DefaultBodyLimit::max(MAX_ARTIFACT)),
    )
    .route(
      "/runner/v1/jobs/{job}/report",
      post(report).layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
    )
    .route(
      "/runner/v1/jobs/{job}/progress",
      put(progress).layer(DefaultBodyLimit::max(512 * 1024)),
    )
    .route(
      "/runner/v1/recordings/{job}/finish",
      post(crate::api::recordings::finish).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
    )
}

/// The steps of a test someone is watching, replacing the last update.
/// Only a test still leased to this runner takes one.
async fn progress(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Path(job): Path<Uuid>,
  Json(mut steps): Json<Vec<LiveStep>>,
) -> ApiResult<StatusCode> {
  steps.truncate(MAX_LIVE_STEPS);
  sqlx::query!(
    "UPDATE jobs SET progress = $3 WHERE id = $1 AND runner_id = $2 AND status = 'leased' AND kind = 'trial'",
    job,
    runner.runner,
    serde_json::to_value(&steps).map_err(anyhow::Error::from)?,
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Clone, Copy)]
pub struct RunnerAuth {
  pub runner: Uuid,
  pub location: Uuid,
  /// Private locations belong to one organization; jobs from no other
  /// organization ever reach their runners.
  pub org: Option<Uuid>,
}

impl FromRequestParts<AppState> for RunnerAuth {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let token = parts
      .headers
      .get(header::AUTHORIZATION)
      .and_then(|v| v.to_str().ok())
      .and_then(|v| v.strip_prefix("Bearer "))
      .ok_or(ApiError::Unauthenticated)?;
    let row = sqlx::query!(
      "SELECT r.id, r.location_id, l.org_id FROM runners r JOIN locations l ON l.id = r.location_id
       WHERE r.token_hash = $1 AND r.revoked_at IS NULL",
      hash_token(token.trim()),
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthenticated)?;
    Ok(Self {
      runner: row.id,
      location: row.location_id,
      org: row.org_id,
    })
  }
}

async fn claim(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Json(request): Json<ClaimRequest>,
) -> ApiResult<Json<ClaimResponse>> {
  let lease = RUNNER_LEASE.as_secs_f64();
  let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
  sqlx::query!(
    "UPDATE runners SET last_seen_at = now(), version = $2, capacity = $3, slots = $4, in_flight = $5,
                        ferridriver_version = $6, browsers = $7
     WHERE id = $1",
    runner.runner,
    request.version,
    i32::try_from(request.capacity).unwrap_or(i32::MAX),
    i32::try_from(request.slots).unwrap_or(i32::MAX),
    count(request.in_flight.len()),
    request.ferridriver.as_deref(),
    serde_json::to_value(&request.browsers).map_err(anyhow::Error::from)?,
  )
  .execute(&state.db)
  .await?;

  // Renewing doubles as finding out which in-flight jobs were taken away.
  let renewed = sqlx::query_scalar!(
    "UPDATE jobs SET lease_until = now() + make_interval(secs => $3)
     WHERE id = ANY($1) AND runner_id = $2 AND status = 'leased' RETURNING id",
    &request.in_flight,
    runner.runner,
    lease,
  )
  .fetch_all(&state.db)
  .await?;
  let cancelled: Vec<Uuid> = request
    .in_flight
    .iter()
    .filter(|id| !renewed.contains(id))
    .copied()
    .collect();

  let capacity = request.capacity.min(MAX_JOBS_PER_CLAIM);
  if capacity == 0 {
    return respond(&state, runner, Vec::new(), cancelled).await;
  }
  let wait = Duration::from_millis(u64::from(request.wait_ms)).min(MAX_CLAIM_WAIT);
  let deadline = tokio::time::Instant::now() + wait;
  let waker = state.hub.waker(runner.location);
  loop {
    // Registered before looking, so a job queued between the look and the
    // wait still wakes us.
    let notified = waker.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let jobs = take_jobs(&state, runner, capacity).await?;
    if !jobs.is_empty() {
      return respond(&state, runner, jobs, cancelled).await;
    }
    if tokio::time::timeout_at(deadline, notified).await.is_err() {
      return respond(&state, runner, Vec::new(), cancelled).await;
    }
  }
}

/// The claim's answer, with how much work is still waiting at the
/// location, which the runner exposes for autoscaling.
async fn respond(
  state: &AppState,
  runner: RunnerAuth,
  jobs: Vec<Job>,
  cancelled: Vec<Uuid>,
) -> ApiResult<Json<ClaimResponse>> {
  let queued = sqlx::query_scalar!(
    r#"SELECT count(*) AS "count!" FROM jobs
       WHERE location_id = $1 AND status = 'queued' AND scheduled_at <= now() AND ($2::uuid IS NULL OR org_id = $2)"#,
    runner.location,
    runner.org,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(ClaimResponse {
    jobs,
    cancelled,
    queued: u32::try_from(queued).unwrap_or(u32::MAX),
  }))
}

struct Claimed {
  id: Uuid,
  org_id: Uuid,
  check_id: Option<Uuid>,
  kind: String,
  attempt: i16,
  trigger: String,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
  payload: Option<serde_json::Value>,
  check_kind: Option<String>,
  config: Option<serde_json::Value>,
  timeout_ms: Option<i32>,
  degraded_ms: Option<i32>,
  project_id: Option<Uuid>,
  environment_id: Option<Uuid>,
  variables: Option<serde_json::Value>,
  kept_failures: Option<i32>,
  since_kept_failure: Option<i64>,
  since_baseline: Option<i64>,
  trace_propagation: bool,
  trace_state: Option<String>,
  trace_capture: Option<String>,
  video_capture: Option<String>,
  recording_id: Option<Uuid>,
}

async fn take_jobs(state: &AppState, runner: RunnerAuth, capacity: u32) -> ApiResult<Vec<Job>> {
  let lease = RUNNER_LEASE.as_secs_f64();
  let rows = sqlx::query_as!(
    Claimed,
    r#"WITH picked AS (
         SELECT id FROM jobs
         WHERE location_id = $1 AND status = 'queued' AND scheduled_at <= now()
           AND ($4::uuid IS NULL OR org_id = $4)
         ORDER BY scheduled_at
         LIMIT $2
         FOR UPDATE SKIP LOCKED
       ),
       leased AS (
         UPDATE jobs j SET status = 'leased', runner_id = $3, leased_at = now(),
                           lease_until = now() + make_interval(secs => $5)
         FROM picked WHERE j.id = picked.id
         RETURNING j.id, j.org_id, j.check_id, j.kind, j.attempt, j.trigger, j.retry_of, j.judged_location_id,
                   j.payload, j.recording_id
       )
       SELECT l.id AS "id!", l.org_id AS "org_id!", l.check_id, l.kind AS "kind!", l.attempt AS "attempt!",
              l.trigger AS "trigger!", l.retry_of, l.judged_location_id, l.payload,
              c.kind AS "check_kind?", c.config AS "config?", c.timeout_ms AS "timeout_ms?", c.degraded_ms,
              c.project_id AS "project_id?", c.environment_id, c.variables AS "variables?",
              cs.kept_failures AS "kept_failures?",
              extract(epoch FROM now() - cs.last_kept_failure_at)::bigint AS since_kept_failure,
              extract(epoch FROM now() - cs.last_baseline_at)::bigint AS since_baseline,
              coalesce(ob.trace_propagation, true) AS "trace_propagation!", ob.trace_state AS "trace_state?",
              o.trace_capture, o.video_capture, l.recording_id
       FROM leased l JOIN organizations o ON o.id = l.org_id
       LEFT JOIN checks c ON c.id = l.check_id
       LEFT JOIN capture_state cs ON cs.check_id = l.check_id AND cs.location_id = $1
       LEFT JOIN org_observability ob ON ob.org_id = l.org_id"#,
    runner.location,
    i64::from(capacity),
    runner.runner,
    runner.org,
    lease,
  )
  .fetch_all(&state.db)
  .await?;
  if rows.is_empty() {
    return Ok(Vec::new());
  }
  let location_tls = sqlx::query_scalar!("SELECT tls FROM locations WHERE id = $1", runner.location)
    .fetch_one(&state.db)
    .await?;
  let location_tls: TlsOptions = serde_json::from_value(location_tls).unwrap_or_default();
  let mut jobs = Vec::with_capacity(rows.len());
  for row in rows {
    match build_job(state, &row, &location_tls).await {
      Ok(job) => jobs.push(job),
      Err(error) => unrunnable(state, &runner, &row, &error).await?,
    }
  }
  if !jobs.is_empty() {
    metrics::counter!("ferricheck_jobs_claimed_total").increment(jobs.len() as u64);
  }
  Ok(jobs)
}

/// A job that cannot be described cannot run; record why instead of handing
/// a runner something broken. It is the platform's failure, never the
/// check's.
async fn unrunnable(state: &AppState, runner: &RunnerAuth, row: &Claimed, error: &anyhow::Error) -> ApiResult<()> {
  tracing::error!(job = %row.id, %error, "unrunnable job");
  let report = RunReport {
    status: ferricheck_core::RunStatus::Error,
    started_at: chrono::Utc::now(),
    duration_ms: 0,
    error: Some(format!("the job could not be prepared: {error:#}")),
    cause: Some(ErrorCause::Platform),
    detail: ferricheck_core::protocol::RunDetail::default(),
    artifacts: Vec::new(),
    trace: None,
    browser: None,
  };
  if let (Ok(JobKind::Run), Some(check_id)) = (row.kind.parse::<JobKind>(), row.check_id) {
    record_run(
      state,
      RunInput {
        org_id: row.org_id,
        check_id,
        location_id: runner.location,
        runner_id: Some(runner.runner),
        job_id: Some(row.id),
        trigger: row.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(row.attempt).unwrap_or(0),
        retry_of: row.retry_of,
        judged_location_id: row.judged_location_id,
        report,
      },
    )
    .await?;
  } else {
    sqlx::query!(
      "UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text WHERE id = $1",
      row.id,
      serde_json::to_value(&report).map_err(anyhow::Error::from)?,
      TRIAL_ENV,
    )
    .execute(&state.db)
    .await?;
    if let Some(recording) = row.recording_id {
      let reason = format!("The recording could not be started: {error:#}");
      crate::api::recordings::end_all(state, &[(recording, RecordingEnd::Error, reason.as_str())]).await?;
    }
  }
  Ok(())
}

/// Fresh ids for one job's requests: the trace, and the span that stands
/// for the run.
fn new_trace(state: Option<&str>) -> TraceContext {
  let mut rng = rand::rng();
  loop {
    let trace: [u8; 16] = rng.random();
    let span: [u8; 8] = rng.random();
    let context = TraceContext {
      trace_id: hex::encode(trace),
      span_id: hex::encode(span),
      state: state.map(str::to_owned),
    };
    // All zeros is the one value the specification forbids.
    if context.is_valid() {
      return context;
    }
  }
}

async fn build_job(state: &AppState, row: &Claimed, location_tls: &TlsOptions) -> anyhow::Result<Job> {
  let kind: JobKind = row.kind.parse()?;
  let (mut task, values) = match kind {
    JobKind::Run => {
      let check_kind: CheckKind = row
        .check_kind
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("check deleted"))?
        .parse()?;
      let config = CheckConfig::from_parts(check_kind, row.config.clone().unwrap_or_default())?;
      let spec = CheckSpec {
        check_id: row.check_id,
        config,
        timeout_ms: u32::try_from(row.timeout_ms.unwrap_or(10_000)).unwrap_or(10_000),
        degraded_ms: row.degraded_ms.and_then(|ms| u32::try_from(ms).ok()),
      };
      let values = Values {
        project: row.project_id,
        environment: row.environment_id,
        variables: row
          .variables
          .clone()
          .map(serde_json::from_value)
          .transpose()?
          .unwrap_or_default(),
        overrides: Vec::new(),
      };
      (Task::Check { spec: Box::new(spec) }, values)
    },
    JobKind::Trial => {
      let payload = row
        .payload
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("trial without payload"))?;
      let config: CheckConfig = serde_json::from_value(payload["config"].clone())?;
      let spec = CheckSpec {
        check_id: None,
        config,
        timeout_ms: payload["timeoutMs"]
          .as_u64()
          .and_then(|v| u32::try_from(v).ok())
          .unwrap_or(10_000),
        degraded_ms: None,
      };
      let id = |key: &str| payload[key].as_str().and_then(|id| id.parse().ok());
      let values = Values {
        project: id("projectId"),
        environment: id("environmentId"),
        variables: serde_json::from_value(payload["variables"].clone()).unwrap_or_default(),
        overrides: crate::api::checks::trial_env(state, payload)?,
      };
      (Task::Check { spec: Box::new(spec) }, values)
    },
    JobKind::Explore => {
      let payload = row
        .payload
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("explore without payload"))?;
      let url = payload["url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("explore without url"))?
        .to_owned();
      let browser: BrowserName = serde_json::from_value(payload["browser"].clone()).unwrap_or_default();
      (Task::Explore { url, browser }, Values::default())
    },
    JobKind::Recording => {
      let recording = row
        .recording_id
        .ok_or_else(|| anyhow::anyhow!("recording job without a recording"))?;
      let task = crate::api::recordings::task(state, recording).await?;
      (Task::Record(task), Values::default())
    },
  };
  // A private location's CA bundle and client certificate fill in what the
  // check leaves unset, before values are chosen, so the ones they name
  // travel with the job.
  if let Task::Check { spec } = &mut task
    && let Some(tls) = spec.config.tls_mut()
  {
    *tls = tls.over(location_tls);
  }
  let trace = match &task {
    Task::Check { spec } if row.trace_propagation && spec.config.propagates_trace() => {
      Some(new_trace(row.trace_state.as_deref()))
    },
    _ => None,
  };
  let env = values_for(state, row.org_id, &task, values).await?;
  let attempt = u16::try_from(row.attempt).unwrap_or(0);
  let capture = capture_for(kind, &task, row, attempt);
  Ok(Job {
    id: row.id,
    kind,
    attempt,
    task,
    env,
    lease_ms: u32::try_from(RUNNER_LEASE.as_millis()).unwrap_or(u32::MAX),
    capture,
    trace,
  })
}

/// What the run keeps: everything for someone authoring the check, else
/// the check's policy, and either way no more than the organization's data
/// controls allow.
fn capture_for(kind: JobKind, task: &Task, row: &Claimed, attempt: u16) -> CaptureDirective {
  let capture = match task {
    // Someone is authoring this check and wants to see every step, pass or fail.
    Task::Check { spec } if kind == JobKind::Trial => spec.config.capture().map(|policy| CaptureDirective {
      trace: Keep::Always,
      video: if policy.video == CaptureMode::Never {
        Keep::Never
      } else {
        Keep::Always
      },
    }),
    Task::Check { spec } => spec.config.capture().map(|policy| {
      let seconds = |value: Option<i64>| value.map(|s| u64::try_from(s).unwrap_or(0));
      policy.directive(CaptureState {
        attempt,
        kept_failures: row.kept_failures.and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
        since_kept_failure: seconds(row.since_kept_failure),
        since_baseline: seconds(row.since_baseline),
      })
    }),
    Task::Explore { .. } | Task::Record(_) => None,
  };
  // Held to the organization's data controls as they stand now, tests
  // included: a check saved before they tightened keeps no more than they
  // allow. Plans bind when a check is saved, so a downgrade leaves running
  // checks alone.
  let allowed = |setting: Option<&str>| setting.and_then(Allowance::parse).unwrap_or(Allowance::Always);
  let (trace_allowed, video_allowed) = (
    allowed(row.trace_capture.as_deref()),
    allowed(row.video_capture.as_deref()),
  );
  capture
    .map(|directive| CaptureDirective {
      trace: trace_allowed.clamp(directive.trace),
      video: video_allowed.clamp(directive.video),
    })
    .unwrap_or_default()
}

/// Where a job's values come from, most specific last.
#[derive(Default)]
struct Values {
  project: Option<Uuid>,
  environment: Option<Uuid>,
  /// The check's own variables.
  variables: BTreeMap<String, String>,
  /// A test's own values, which stand in for secrets of the same name.
  overrides: Vec<EnvOverride>,
}

/// Only the secrets and variables the definition mentions by name: a runner
/// never holds more of an organization's secrets than the job in hand
/// needs. Each name comes from the most specific place that defines it: a
/// test's own values, the check's variables, its environment, its project,
/// the organization.
async fn values_for(state: &AppState, org: Uuid, task: &Task, values: Values) -> anyhow::Result<Vec<EnvVar>> {
  let Task::Check { spec } = task else {
    return Ok(Vec::new());
  };
  let text = serde_json::to_string(&spec.config)?;
  // A page load's trace keeps its URL as loaded, so it never gets a secret
  // to fill in, whatever the definition says.
  let secrets = !matches!(spec.config, CheckConfig::Performance(_));
  let mut env: Vec<EnvVar> = values
    .overrides
    .into_iter()
    .filter(|var| secrets && mentions(&text, &var.name))
    .map(|var| EnvVar {
      name: var.name,
      value: var.value,
      secret: true,
    })
    .collect();
  for (name, value) in values.variables {
    if mentions(&text, &name) && !env.iter().any(|var| var.name == name) {
      env.push(EnvVar {
        name,
        value,
        secret: false,
      });
    }
  }
  for row in crate::api::variables::resolve(&state.db, org, values.project, values.environment).await? {
    if !mentions(&text, &row.name) || env.iter().any(|var| var.name == row.name) {
      continue;
    }
    let value = match (row.value, row.ciphertext) {
      (Some(value), _) => value,
      (None, Some(sealed)) if secrets => String::from_utf8(state.crypto.open(&sealed)?)?,
      _ => continue,
    };
    env.push(EnvVar {
      name: row.name,
      value,
      secret: row.secret,
    });
  }
  Ok(env)
}

/// `NAME` as a whole identifier, so `TOKEN` does not match `API_TOKEN_2`.
fn mentions(text: &str, name: &str) -> bool {
  let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
  text.match_indices(name).any(|(at, _)| {
    let before = text[..at].chars().next_back();
    let after = text[at + name.len()..].chars().next();
    !before.is_some_and(ident) && !after.is_some_and(ident)
  })
}

struct LeasedJob {
  org_id: Uuid,
  check_id: Option<Uuid>,
  location_id: Uuid,
  kind: String,
  trigger: String,
  attempt: i16,
  draft_id: Option<Uuid>,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
}

async fn leased_job(state: &AppState, runner: RunnerAuth, job: Uuid) -> ApiResult<LeasedJob> {
  sqlx::query_as!(
    LeasedJob,
    "SELECT org_id, check_id, location_id, kind, trigger, attempt, draft_id, retry_of, judged_location_id FROM jobs
     WHERE id = $1 AND runner_id = $2 AND status = 'leased'",
    job,
    runner.runner,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Conflict("the job is not leased to this runner".to_owned()))
}

async fn upload(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Path(path): Path<(Uuid, String)>,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<Json<Artifact>> {
  let (job, name) = path;
  if !valid_artifact_name(&name) {
    return Err(ApiError::BadRequest("invalid artifact name".to_owned()));
  }
  let leased = leased_job(&state, runner, job).await?;
  let content_type = headers
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("application/octet-stream")
    .to_owned();
  let key = Storage::artifact_key(leased.org_id, leased.check_id, job, &name);
  let size = body.len() as u64;
  state.storage.put(&key, body).await?;
  Ok(Json(Artifact {
    name,
    key,
    content_type,
    size,
    kind: None,
    expires_at: None,
  }))
}

async fn report(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Path(job): Path<Uuid>,
  Json(report): Json<RunReport>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, runner, job).await?;
  // Artifacts must be ones this job uploaded.
  let prefix = Storage::artifact_key(leased.org_id, leased.check_id, job, "");
  if report.artifacts.iter().any(|a| !a.key.starts_with(&prefix)) {
    return Err(ApiError::BadRequest("artifact from another job".to_owned()));
  }
  match leased.kind.parse::<JobKind>()? {
    JobKind::Run => {
      let check_id = leased
        .check_id
        .ok_or(ApiError::Conflict("job has no check".to_owned()))?;
      let outcome = record_run(
        &state,
        RunInput {
          org_id: leased.org_id,
          check_id,
          location_id: leased.location_id,
          runner_id: Some(runner.runner),
          job_id: Some(job),
          trigger: leased.trigger.parse().unwrap_or(Trigger::Schedule),
          attempt: u16::try_from(leased.attempt).unwrap_or(0),
          retry_of: leased.retry_of,
          judged_location_id: leased.judged_location_id,
          report,
        },
      )
      .await?;
      if outcome.opened_incident.is_some() && state.ai.is_some() {
        let (state, org, run) = (state.clone(), leased.org_id, outcome.run_id);
        tokio::spawn(async move {
          if let Err(error) = crate::api::runs::diagnose_run(&state, org, run, None).await {
            tracing::warn!(%error, "automatic diagnosis failed");
          }
        });
      }
    },
    JobKind::Recording => {
      return Err(ApiError::BadRequest(
        "a recording reports how it ended through its finish endpoint".to_owned(),
      ));
    },
    JobKind::Trial | JobKind::Explore => {
      let mut tx = state.db.begin().await?;
      sqlx::query!(
        "UPDATE jobs SET status = 'done', lease_until = NULL, result = $2, payload = payload - $3::text WHERE id = $1",
        job,
        serde_json::to_value(&report).map_err(anyhow::Error::from)?,
        TRIAL_ENV,
      )
      .execute(&mut *tx)
      .await?;
      publish(
        &mut *tx,
        leased.org_id,
        "job.completed",
        json!({ "jobId": job, "status": report.status }),
      )
      .await?;
      tx.commit().await?;
      if let Some(draft) = leased.draft_id {
        crate::api::drafts::advance(state.clone(), draft, job);
      }
    },
  }
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::mentions;

  #[test]
  fn secret_names_match_whole_identifiers() {
    assert!(mentions(r#"{"url":"https://x/{{TOKEN}}"}"#, "TOKEN"));
    assert!(mentions("process.env.TOKEN)", "TOKEN"));
    assert!(!mentions("process.env.API_TOKEN_2", "TOKEN"));
    assert!(!mentions("TOKENS", "TOKEN"));
  }
}
