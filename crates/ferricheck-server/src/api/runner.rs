//! The runner protocol (see `ferricheck_core::protocol`).

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use ferricheck_core::bot_auth::BotAuthSignerConfig;
use ferricheck_core::capture::{CaptureDirective, CaptureMode, CaptureState, Keep};
use ferricheck_core::protocol::{
  Artifact, ArtifactUpload, Capabilities, CheckSpec, ClaimRequest, ClaimResponse, EnvVar, HeartbeatRequest,
  HeartbeatResponse, Job, LiveStep, MAX_LABELS, MAX_LIVE_STEPS, Offer, PROTOCOL_VERSION, RegisterRequest,
  RegisterResponse, Requirements, RunReport, Session, Task, UploadTarget, valid_label,
};
use ferricheck_core::session::SessionEnd;
use ferricheck_core::tunnel::JobTunnel;
use ferricheck_core::{CheckConfig, CheckKind, ErrorCause, JobKind, Resource, TlsOptions, TraceContext, Trigger};
use futures::StreamExt as _;
use rand::RngExt as _;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::api::checks::{EnvOverride, TRIAL_ENV};
use crate::api::types::required;
use crate::config::{MAX_CLAIM_WAIT, OFFER_TIMEOUT, QUEUE_AGING, RUNNER_LEASE, RUNNER_SESSION_TTL};
use crate::crypto::{hash_token, new_token};
use crate::engine::locations::{connected, unsupported};
use crate::engine::record::{JobHolder, RunInput, RunJob, record_run};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{publish, wake_location};
use crate::extract::{Json, Path, Reported};
use crate::plans::{Allowance, Plan};
use crate::state::AppState;
use crate::storage::{Storage, valid_artifact_name};

/// The largest artifact a job may keep. Uploads stream, so this bounds
/// storage, not memory.
pub const MAX_ARTIFACT: u64 = 512 * 1024 * 1024;
const MAX_JOBS_PER_CLAIM: u32 = 32;
/// The most waiting jobs a claim's answer counts: enough to tell a
/// location short of runners, without reading its whole queue.
pub const QUEUED_SHOWN: i64 = 1000;
/// How long a presigned upload URL stays good.
const PRESIGN_TTL: Duration = Duration::from_mins(15);
pub const JOB_TOKEN_PREFIX: &str = "fcj";
pub const SESSION_TOKEN_PREFIX: &str = "fcs";
pub const LOCATION_KEY_PREFIX: &str = "fcl";

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/runner/v1/register", post(register))
    .route("/runner/v1/claim", post(claim))
    .route("/runner/v1/heartbeat", post(heartbeat))
    .route("/runner/v1/goodbye", post(goodbye))
    .route("/runner/v1/jobs/{job}/ack", post(ack))
    .route("/runner/v1/jobs/{job}/release", post(release))
    .route("/runner/v1/jobs/{job}/artifacts", post(upload_target))
    .route(
      "/runner/v1/jobs/{job}/report",
      // A browser check's report carries every test's steps, as a suite
      // unit's event batches do.
      post(report).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
    )
    .route(
      "/runner/v1/jobs/{job}/progress",
      put(progress).layer(DefaultBodyLimit::max(512 * 1024)),
    )
    .route(
      "/runner/v1/sessions/{job}/finish",
      post(crate::api::sessions::finish).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
    )
    .route(
      "/runner/v1/sessions/{job}/state",
      post(crate::api::sessions::saved_state).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
    )
    .route(
      "/runner/v1/sessions/{job}/filled",
      post(crate::api::sessions::filled_secret).layer(DefaultBodyLimit::max(64 * 1024)),
    )
    .route("/runner/v1/jobs/{job}/manifest", get(suite_manifest))
    .route(
      "/runner/v1/jobs/{job}/events",
      post(suite_events).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
    )
    .route("/runner/v1/jobs/{job}/outcome", post(suite_outcome))
    .route("/runner/v1/jobs/{job}/listing", post(listing_outcome))
    .route("/runner/v1/jobs/{job}/baselines", get(job_baselines))
    .route(
      "/runner/v1/jobs/{job}/blobs/missing",
      post(job_missing_blobs).layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
    )
}

/// Artifact bodies, streamed into storage. Outside the bounded routes: a
/// large video on a slow link takes longer than an API request may.
pub fn uploads() -> Router<AppState> {
  Router::new()
    .route(
      "/runner/v1/jobs/{job}/artifacts/{name}",
      put(upload).layer(DefaultBodyLimit::disable()),
    )
    // A cold cache downloads a suite's whole tree, node_modules included,
    // for longer than an API request may take.
    .route(
      "/runner/v1/jobs/{job}/blobs",
      post(suite_blobs).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
    )
    // A job's screenshots, kept by content like a suite's files.
    .route("/runner/v1/jobs/{job}/blobs/upload", post(job_upload_blobs))
}

/// The steps of a test someone is watching, replacing the last update.
/// Only a test still leased to its runner takes one.
async fn progress(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(mut steps): Reported<Vec<LiveStep>>,
) -> ApiResult<StatusCode> {
  steps.truncate(MAX_LIVE_STEPS);
  sqlx::query!(
    "UPDATE jobs SET progress = $3 WHERE id = $1 AND status = 'leased' AND kind = 'trial' AND token_hash = $2",
    job,
    token.hash(),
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
  /// It called with a session token it registered for, which its
  /// heartbeat renews.
  pub session: bool,
  /// Paused or draining when it called: a claim is answered at once, with
  /// nothing.
  pub idle: bool,
  /// When the call was let in, by the database's clock. A goodbye recorded
  /// after it came from a later call, so this one may not undo it; `None`
  /// for the runner registering, which always starts afresh.
  pub admitted_at: Option<DateTime<Utc>>,
}

fn bearer(parts: &Parts) -> ApiResult<&str> {
  parts
    .headers
    .get(header::AUTHORIZATION)
    .and_then(|v| v.to_str().ok())
    .and_then(|v| v.strip_prefix("Bearer "))
    .map(str::trim)
    .ok_or(ApiError::Unauthenticated)
}

fn has_prefix(token: &str, prefix: &str) -> bool {
  token.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('_'))
}

fn is_job_token(token: &str) -> bool {
  has_prefix(token, JOB_TOKEN_PREFIX)
}

/// Why a runner that is known but may no longer work is turned away: `410`
/// with the reason, so the process stops instead of retrying.
fn gone(location_deleted: bool, removed: bool, key_revoked: bool) -> Option<ApiError> {
  let reason = if location_deleted {
    "the runner's location was deleted"
  } else if removed && key_revoked {
    "the key the runner joined with was revoked"
  } else if removed {
    "the runner was removed from its location"
  } else {
    return None;
  };
  Some(ApiError::Gone(reason.to_owned()))
}

impl FromRequestParts<AppState> for RunnerAuth {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let token = bearer(parts)?;
    if is_job_token(token) || has_prefix(token, LOCATION_KEY_PREFIX) {
      return Err(ApiError::Unauthenticated);
    }
    let session = has_prefix(token, SESSION_TOKEN_PREFIX);
    let hash = hash_token(token);
    // A removed runner is still found, so it is told why rather than
    // refused like a stranger. A session token is also found once it has
    // expired, and refused with `401`, which sends the runner to register
    // again.
    let row = if session {
      sqlx::query!(
        r#"SELECT r.id, r.location_id, l.org_id, r.paused_at IS NOT NULL OR r.drain_at IS NOT NULL AS "idle!",
                  l.deleted_at IS NOT NULL AS "location_deleted!", r.revoked_at IS NOT NULL AS "removed!",
                  coalesce(k.revoked_at <= r.revoked_at, false) AS "key_revoked!",
                  (r.session_hash = $1 AND r.session_expires_at > now())
                    OR (r.previous_session_hash = $1 AND r.previous_session_expires_at > now()) AS "live!",
                  now() AS "admitted_at!"
           FROM runners r JOIN locations l ON l.id = r.location_id
           LEFT JOIN location_keys k ON k.id = r.key_id
           WHERE r.session_hash = $1 OR r.previous_session_hash = $1"#,
        hash,
      )
      .fetch_optional(&state.db)
      .await?
      .map(|r| {
        (
          r.id,
          r.location_id,
          r.org_id,
          r.idle,
          r.location_deleted,
          r.removed,
          r.key_revoked,
          r.live,
          r.admitted_at,
        )
      })
    } else {
      sqlx::query!(
        r#"SELECT r.id, r.location_id, l.org_id, r.paused_at IS NOT NULL OR r.drain_at IS NOT NULL AS "idle!",
                  l.deleted_at IS NOT NULL AS "location_deleted!", r.revoked_at IS NOT NULL AS "removed!",
                  now() AS "admitted_at!"
           FROM runners r JOIN locations l ON l.id = r.location_id
           WHERE r.token_hash = $1"#,
        hash,
      )
      .fetch_optional(&state.db)
      .await?
      .map(|r| {
        (
          r.id,
          r.location_id,
          r.org_id,
          r.idle,
          r.location_deleted,
          r.removed,
          false,
          true,
          r.admitted_at,
        )
      })
    };
    let (runner, location, org, idle, location_deleted, removed, key_revoked, live, admitted_at) =
      row.ok_or(ApiError::Unauthenticated)?;
    if let Some(refusal) = gone(location_deleted, removed, key_revoked) {
      return Err(refusal);
    }
    if !live {
      return Err(ApiError::Unauthenticated);
    }
    Ok(Self {
      runner,
      location,
      org,
      session,
      idle,
      admitted_at: Some(admitted_at),
    })
  }
}

/// A job's own token, which the routes that take it check against the job
/// in the path.
pub struct JobToken(Vec<u8>);

impl JobToken {
  #[must_use]
  pub fn hash(&self) -> &[u8] {
    &self.0
  }
}

impl FromRequestParts<AppState> for JobToken {
  type Rejection = ApiError;

  fn from_request_parts(parts: &mut Parts, _: &AppState) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
    let token = bearer(parts).and_then(|token| {
      if is_job_token(token) {
        Ok(Self(hash_token(token)))
      } else {
        Err(ApiError::Unauthenticated)
      }
    });
    std::future::ready(token)
  }
}

/// A register, claim or heartbeat body from a runner of the current
/// protocol. An older runner is refused with `426`, naming the protocol it
/// needs, before its body is read as the current one, which it would not
/// parse as.
pub struct Current<T>(pub T);

impl<T: serde::de::DeserializeOwned> FromRequest<AppState> for Current<T> {
  type Rejection = ApiError;

  async fn from_request(request: Request, state: &AppState) -> Result<Self, Self::Rejection> {
    let Json(body) = Json::<serde_json::Value>::from_request(request, state).await?;
    // A runner of the first protocol sent no version at all.
    let protocol = body.get("protocol").and_then(serde_json::Value::as_u64).unwrap_or(1);
    if protocol < u64::from(PROTOCOL_VERSION) {
      return Err(ApiError::UpgradeRequired(format!(
        "this runner speaks runner protocol {protocol}, and this control plane needs {PROTOCOL_VERSION}. {}",
        crate::engine::locations::UPGRADE
      )));
    }
    serde_json::from_value(body)
      .map(Self)
      .map_err(|error| ApiError::Unprocessable(error.to_string()))
  }
}

fn validate(capabilities: &Capabilities) -> ApiResult<()> {
  if capabilities.labels.len() > MAX_LABELS {
    return Err(ApiError::Unprocessable(format!(
      "a runner carries at most {MAX_LABELS} labels"
    )));
  }
  if let Some(label) = capabilities.labels.iter().find(|label| !valid_label(label)) {
    return Err(ApiError::Unprocessable(format!("{label} is not a valid label")));
  }
  Ok(())
}

/// What the runner said about itself, kept for the locations page and for
/// telling whether any runner at its location can run a job. The labels of
/// the key it joined with are merged into its own; the merged set is
/// returned for matching.
/// Refuses a runner that would serve a public pool without a sandbox: such
/// a pool runs every organization's code. The embedded runner's own pool
/// `local` requires only what its runner gives, so it is not refused here.
async fn admits<'e, E>(executor: E, location: Uuid, isolation: ferricheck_core::Isolation) -> ApiResult<()>
where
  E: sqlx::PgExecutor<'e>,
{
  let requires = sqlx::query_scalar!(
    r#"SELECT org_id IS NULL AND isolation = 'sandbox' AS "requires!" FROM locations WHERE id = $1"#,
    location
  )
  .fetch_optional(executor)
  .await?
  .unwrap_or(false);
  if requires && isolation != ferricheck_core::Isolation::Sandbox {
    return Err(ApiError::Forbidden(
      "a public pool runs every organization's code, so its runners must run each job in a sandbox: start this runner with FERRICHECK_SANDBOX",
    ));
  }
  Ok(())
}

async fn advertise(
  state: &AppState,
  runner: RunnerAuth,
  version: &str,
  protocol: u32,
  capabilities: &Capabilities,
) -> ApiResult<Vec<String>> {
  admits(&state.db, runner.location, capabilities.isolation).await?;
  let slots = capabilities.slots.cpu;
  let before = sqlx::query!(
    r#"UPDATE runners r SET last_seen_at = now(), goodbye_at = NULL, version = $2, capacity = $3, slots = $4,
                            in_flight = $5, ferridriver_version = $6, browsers = $7,
                            capabilities = jsonb_set($8, '{labels}', to_jsonb(m.labels)), protocol = $9,
                            capabilities_changed_at = CASE
                              WHEN r.capabilities - 'slots' IS DISTINCT FROM jsonb_set($8, '{labels}', to_jsonb(m.labels)) - 'slots'
                              THEN now() ELSE r.capabilities_changed_at END
       FROM (SELECT ARRAY(SELECT DISTINCT label FROM unnest($10::text[] || coalesce(
                (SELECT k.labels FROM runners o JOIN location_keys k ON k.id = o.key_id WHERE o.id = $1),
                '{}')) AS label ORDER BY label) AS labels) m
       WHERE r.id = $1 AND (r.goodbye_at IS NULL OR $11::timestamptz IS NULL OR r.goodbye_at < $11)
       RETURNING old.last_seen_at AS "previous?", m.labels AS "labels!",
                 old.last_seen_at IS NULL OR old.last_seen_at <= now() - interval '2 minutes'
                   OR old.goodbye_at IS NOT NULL AS "reconnected!""#,
    runner.runner,
    version,
    i32::try_from(slots.free).unwrap_or(i32::MAX),
    i32::try_from(slots.total).unwrap_or(i32::MAX),
    i32::try_from(slots.total.saturating_sub(slots.free)).unwrap_or(i32::MAX),
    capabilities.ferridriver.as_deref(),
    serde_json::to_value(&capabilities.browsers).map_err(anyhow::Error::from)?,
    serde_json::to_value(capabilities).map_err(anyhow::Error::from)?,
    i16::try_from(protocol.min(PROTOCOL_VERSION)).unwrap_or(i16::MAX),
    &capabilities.labels,
    runner.admitted_at,
  )
  .fetch_optional(&state.db)
  .await?
  // It said goodbye after this call was let in: the call is a late one
  // from the process that stopped, and must not mark it online again.
  .ok_or(ApiError::Unauthenticated)?;
  // Calling in after two minutes of silence, after saying goodbye, or for
  // the first time, starts a connection the runner's page lists.
  if before.reconnected {
    connected(
      state,
      runner.runner,
      runner.org,
      runner.location,
      version,
      before.previous,
    )
    .await?;
  }
  Ok(before.labels)
}

/// Refuses a runner older than the operator's minimum with `426`, saying
/// how to upgrade, so it stops rather than retrying.
fn supported(state: &AppState, version: &str) -> ApiResult<()> {
  match unsupported(version, state.config.min_runner_version.as_deref()) {
    Some(reason) => Err(ApiError::UpgradeRequired(reason)),
    None => Ok(()),
  }
}

async fn claim(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Current(request): Current<ClaimRequest>,
) -> ApiResult<Json<ClaimResponse>> {
  supported(&state, &request.version)?;
  validate(&request.capabilities)?;
  let capabilities = Capabilities {
    labels: advertise(
      &state,
      runner,
      &request.version,
      request.protocol,
      &request.capabilities,
    )
    .await?,
    ..request.capabilities.clone()
  };
  let room = Room {
    cpu: if runner.idle {
      0
    } else {
      capabilities.free(Resource::Cpu).min(MAX_JOBS_PER_CLAIM)
    },
    browser: capabilities.free(Resource::Browser).min(MAX_JOBS_PER_CLAIM),
  };
  let started = std::time::Instant::now();
  let taken = long_poll(&state, runner, room, request.wait_ms, |state| {
    take(state, runner, &capabilities, room)
  })
  .await?;
  metrics::histogram!("ferricheck_claim_wait_seconds",
    "outcome" => if taken.is_empty() { "empty" } else { "offered" })
  .record(started.elapsed().as_secs_f64());
  let offers = taken
    .into_iter()
    .map(|job| Offer {
      id: job.id,
      token: job.token,
      requirements: job.requirements,
    })
    .collect();
  respond(&state, runner, offers).await
}

/// Renews the leases of `jobs`; returns the ones no longer leased to the
/// runner, which it must stop.
async fn renew(state: &AppState, runner: RunnerAuth, jobs: &[Uuid]) -> ApiResult<Vec<Uuid>> {
  if jobs.is_empty() {
    return Ok(Vec::new());
  }
  let renewed = sqlx::query_scalar!(
    "UPDATE jobs SET lease_until = now() + make_interval(secs => $3)
     WHERE id = ANY($1) AND runner_id = $2 AND status = 'leased' RETURNING id",
    jobs,
    runner.runner,
    RUNNER_LEASE.as_secs_f64(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(jobs.iter().filter(|id| !renewed.contains(id)).copied().collect())
}

#[derive(Debug, Clone, Copy)]
struct Room {
  cpu: u32,
  browser: u32,
}

/// Looks for work until some is found or the wait is up, parked in the
/// location's lane in between so an idle runner costs no queries. A
/// wakeup reaches one parked runner; after looking, that runner passes it
/// on while due work is left at the location (work it does not fit, or
/// more than it had room for), so a burst of jobs wakes as many runners as
/// it needs and a single job wakes one.
async fn long_poll<'a, F, Fut>(
  state: &'a AppState,
  runner: RunnerAuth,
  room: Room,
  wait_ms: u32,
  mut take: F,
) -> ApiResult<Vec<Taken>>
where
  F: FnMut(&'a AppState) -> Fut,
  Fut: Future<Output = ApiResult<Vec<Taken>>>,
{
  if room.cpu == 0 {
    return Ok(Vec::new());
  }
  let deadline = tokio::time::Instant::now() + Duration::from_millis(u64::from(wait_ms)).min(MAX_CLAIM_WAIT);
  let mut woken_by = None;
  loop {
    // Parked before looking, so a job queued between the look and the
    // wait still wakes it.
    let mut parked = state.hub.park(runner.location);
    let taken = take(state).await?;
    if let Some(seq) = woken_by
      && due_work_left(state, runner).await?
    {
      state.hub.pass(runner.location, seq);
    }
    if !taken.is_empty() {
      return Ok(taken);
    }
    match tokio::time::timeout_at(deadline, parked.woken()).await {
      Ok(Some(seq)) => woken_by = Some(seq),
      Ok(None) | Err(_) => return Ok(Vec::new()),
    }
  }
}

async fn due_work_left(state: &AppState, runner: RunnerAuth) -> ApiResult<bool> {
  Ok(
    sqlx::query_scalar!(
      r#"SELECT coalesce((SELECT w.queued FROM queue_waiting($1, $2, 1) w), 0) > 0 AS "left!""#,
      runner.location,
      runner.org,
    )
    .persistent(false)
    .fetch_one(&state.db)
    .await?,
  )
}

/// The claim's answer, with how much work is still waiting at the
/// location, up to [`QUEUED_SHOWN`], which the runner exposes for
/// autoscaling.
async fn respond(state: &AppState, runner: RunnerAuth, offers: Vec<Offer>) -> ApiResult<Json<ClaimResponse>> {
  let queued = sqlx::query_scalar!(
    r#"SELECT coalesce((SELECT w.queued FROM queue_waiting($1, $2, $3) w), 0) AS "queued!""#,
    runner.location,
    runner.org,
    QUEUED_SHOWN,
  )
  .persistent(false)
  .fetch_one(&state.db)
  .await?;
  let control = sqlx::query!(
    r#"SELECT paused_at IS NOT NULL AS "paused!", drain_at IS NOT NULL AS "drain!" FROM runners WHERE id = $1"#,
    runner.runner,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(ClaimResponse {
    queued: u32::try_from(queued).unwrap_or(u32::MAX),
    offers,
    protocol: PROTOCOL_VERSION,
    paused: control.paused,
    drain: control.drain,
  }))
}

struct Taken {
  id: Uuid,
  token: String,
  requirements: Requirements,
}

/// A job a claim took, as the claim's update returns it.
#[derive(serde::Deserialize)]
struct TakenRow {
  id: Uuid,
  kind: String,
  resource: String,
  browser: Option<String>,
  browsers: Vec<String>,
  labels: Vec<String>,
  isolation: String,
  /// Which of the claim's tokens it was given, counting from 1.
  token: usize,
  /// Seconds from when it fell due until this claim took it.
  waited: f64,
}

impl TakenRow {
  fn requirements(self) -> anyhow::Result<Requirements> {
    Ok(Requirements {
      kind: self.kind.parse()?,
      resource: self.resource.parse()?,
      browser: self.browser.as_deref().map(str::parse).transpose()?,
      browsers: self
        .browsers
        .iter()
        .map(|name| name.parse())
        .collect::<Result<_, _>>()?,
      labels: self.labels,
      isolation: self.isolation.parse()?,
    })
  }
}

/// Takes queued jobs the runner can run and has a slot for, best first:
/// by priority, then the organization with the fewest jobs held at this
/// location (counting the ones this claim gives it, so a claim interleaves
/// organizations), then whichever must start soonest. A job queued longer
/// than `QUEUE_AGING` ranks at a scheduled run's priority, so a stream of
/// higher priority work delays it by that much at most and never starves
/// it.
///
/// A job running customer code goes only to a runner isolating it as
/// strictly as its pool requires (a sandbox on every public pool), checked
/// against the pool as it stands as well as against the requirement the
/// job took from it when queued.
///
/// A location's cap on the jobs its runners hold (`location_room`) is read
/// without locking the location, so concurrent claims may pass it by one
/// claim's batch rather than queue behind each other. On a public location
/// an organization's plan caps the jobs it holds there at once
/// (`max_concurrent_jobs`, `max_concurrent_browser_jobs`), counted with the
/// jobs held that fairness counts and read the same way.
///
/// Ranking reads only the candidates `claim_candidates` picks through the
/// queue's indexes, so a claim costs the same with a hundred jobs waiting
/// or a hundred thousand. The candidates' plan is kept per connection
/// (`claim_candidates_kept`), which cannot read jobs whole; the rest of the
/// statement is planned for each claim, as the queue's counts are
/// (`queue_waiting`): a plan kept from when the jobs table was small reads
/// it whole once it is not. sqlx keeps a plan only
/// for the statements it caches, and only a scalar query may opt out, so
/// the claim answers with its jobs as JSON. Locking then walks a window of the ranking and
/// skips rows another claim holds, so concurrent claims share the head of
/// the queue instead of colliding on it.
#[expect(
  clippy::too_many_lines,
  reason = "atomic claim SQL query and parameter binding are kept together as one unit"
)]
async fn take(state: &AppState, runner: RunnerAuth, capabilities: &Capabilities, room: Room) -> ApiResult<Vec<Taken>> {
  let (tokens, hashes) = job_tokens(room.cpu);
  let (kinds, browsers) = offered_to(capabilities);
  let window = i64::from(room.cpu) * 4 + 64;
  let caps = SharedCaps::for_state(state);
  let wland_capable = capabilities
    .wlandr
    .as_deref()
    .is_some_and(|version| !version.trim().is_empty());
  // Static SQL with bound parameters only; kept as runtime query so SQLX_OFFLINE stays green until `just prepare`.
  let rows = sqlx::query_scalar::<_, serde_json::Value>(
    r"WITH held AS (SELECT * FROM held_at($1)),
       candidates AS (
         SELECT c.* FROM claim_candidates_kept($1, $2, $4, $9, $10, $11, $12, $6, $5, $13, $14) c
         -- A paused location or runner, or a draining one, is offered nothing;
         -- the runner stays parked on the location's wakeups until resumed.
         WHERE NOT EXISTS (SELECT 1 FROM locations l WHERE l.id = $1
                           AND (l.paused_at IS NOT NULL OR l.deleted_at IS NOT NULL))
           AND NOT EXISTS (SELECT 1 FROM runners r WHERE r.id = $3 AND coalesce(r.paused_at, r.drain_at) IS NOT NULL)
           -- Mixed-runner pool safety: sessions explicitly requesting Wayland only go to wland-capable runners.
           AND ($18 OR c.kind <> 'session' OR NOT EXISTS (
                 SELECT 1 FROM jobs j WHERE j.id = c.id AND j.payload->>'display' = 'wayland'
               ))
       ),
       due AS (
         SELECT c.id, c.org_id, c.kind, c.resource, c.tier, c.due_by,
                coalesce(h.n, 0) + row_number() OVER (PARTITION BY c.org_id, c.tier ORDER BY c.due_by, c.id) AS turn
         FROM (SELECT *,
                      -- 30 is a scheduled run's priority (job_priority), the highest work has.
                      CASE WHEN scheduled_at <= now() - make_interval(secs => $14)
                           THEN greatest(priority, 30) ELSE priority END AS tier
               FROM candidates) c
         LEFT JOIN held h ON h.org_id = c.org_id
       ),
       -- On a shared pool each organization holds at most its plan's jobs.
       room AS (
         SELECT w.org_id, s.cpu, s.browser
         FROM (SELECT DISTINCT org_id FROM due) w LEFT JOIN held h ON h.org_id = w.org_id
         CROSS JOIN LATERAL shared_room(w.org_id, coalesce(h.cpu, 0), coalesce(h.browser, 0), $15, $16, $17) s
         WHERE EXISTS (SELECT 1 FROM locations l WHERE l.id = $1 AND l.org_id IS NULL)
       ),
       allowed AS (
         SELECT d.* FROM (
           SELECT due.*, row_number() OVER (PARTITION BY org_id, resource, kind = 'session'
                                            ORDER BY tier DESC, turn, due_by, id) AS taken
           FROM due
         ) d
         LEFT JOIN room m ON m.org_id = d.org_id
         WHERE d.kind = 'session' OR m.org_id IS NULL
            OR d.taken <= CASE d.resource WHEN 'browser' THEN m.browser ELSE m.cpu END
       ),
       ranked AS (
         SELECT id, resource,
                row_number() OVER (ORDER BY tier DESC, turn, due_by, id) AS place,
                row_number() OVER (PARTITION BY resource ORDER BY tier DESC, turn, due_by, id) AS nth
         FROM allowed
       ),
       browser_jobs AS (
         SELECT j.id, r.place FROM ranked r JOIN jobs j ON j.id = r.id
         WHERE r.resource = 'browser' AND r.nth <= $13 AND j.status = 'queued'
         ORDER BY r.place LIMIT least($6, location_room($1, $5))
         FOR UPDATE OF j SKIP LOCKED
       ),
       cpu_jobs AS (
         SELECT j.id, r.place FROM ranked r JOIN jobs j ON j.id = r.id
         WHERE r.resource = 'cpu' AND r.nth <= $13 AND j.status = 'queued'
         ORDER BY r.place LIMIT location_room($1, $5)
         FOR UPDATE OF j SKIP LOCKED
       ),
       picked AS (
         SELECT id, row_number() OVER (ORDER BY place) AS n
         FROM (SELECT * FROM browser_jobs UNION ALL SELECT * FROM cpu_jobs) c
         ORDER BY place LIMIT location_room($1, $5)
       ),
       taken AS (
         UPDATE jobs j SET status = 'offered', runner_id = $3, lease_until = now() + make_interval(secs => $7),
                           leased_at = NULL, token_hash = t.hash, tunnel_id = NULL
         FROM picked p JOIN unnest($8::bytea[]) WITH ORDINALITY AS t(hash, n) ON t.n = p.n
         WHERE j.id = p.id
         RETURNING j.id, j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation, t.n AS token,
                   extract(epoch FROM now() - j.scheduled_at)::float8 AS waited
       )
       SELECT coalesce(jsonb_agg(taken), '[]') AS taken FROM taken",
  )
  .bind(runner.location)
  .bind(runner.org)
  .bind(runner.runner)
  .bind(kinds.as_slice())
  .bind(i64::from(room.cpu))
  .bind(i64::from(room.browser.min(room.cpu)))
  .bind(OFFER_TIMEOUT.as_secs_f64())
  .bind(&hashes)
  .bind(browsers.as_slice())
  .bind(&capabilities.labels)
  .bind(capabilities.isolation.as_str())
  .bind(capabilities.slots.browser.total > 0)
  .bind(window)
  .bind(QUEUE_AGING.as_secs_f64())
  .bind(caps.plans.as_slice())
  .bind(&caps.cpu)
  .bind(&caps.browser)
  .bind(wland_capable)
  .persistent(false)
  .fetch_one(&state.claims)
  .await?;
  handed_out(serde_json::from_value(rows).map_err(anyhow::Error::from)?, &tokens)
}

/// A token for each job a claim may take, and the hash it is kept as.
fn job_tokens(count: u32) -> (Vec<String>, Vec<Vec<u8>>) {
  let tokens: Vec<String> = (0..count).map(|_| new_token(JOB_TOKEN_PREFIX)).collect();
  let hashes = tokens.iter().map(|token| hash_token(token)).collect();
  (tokens, hashes)
}

/// The kinds of job and the browsers a runner says it runs.
fn offered_to(capabilities: &Capabilities) -> (Vec<&str>, Vec<&str>) {
  (
    capabilities.kinds.iter().map(|kind| kind.as_str()).collect(),
    capabilities.browsers.iter().map(|build| build.name.as_str()).collect(),
  )
}

/// The jobs a claim took, each with the token its hash was made from.
fn handed_out(rows: Vec<TakenRow>, tokens: &[String]) -> ApiResult<Vec<Taken>> {
  let mut taken = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(at) = row.token.checked_sub(1).filter(|at| *at < tokens.len()) else {
      continue;
    };
    let id = row.id;
    metrics::histogram!("ferricheck_job_queue_age_seconds", "kind" => row.kind.clone()).record(row.waited.max(0.0));
    taken.push(Taken {
      id,
      token: tokens[at].clone(),
      requirements: row.requirements()?,
    });
  }
  Ok(taken)
}

/// Each plan's caps on shared pools, as `shared_room` takes them.
struct SharedCaps {
  plans: Vec<&'static str>,
  cpu: Vec<i64>,
  browser: Vec<i64>,
}

impl SharedCaps {
  fn for_state(state: &AppState) -> Self {
    if state.config.plans_active() {
      Self {
        plans: Plan::ALL.iter().map(|plan| plan.as_str()).collect(),
        cpu: Plan::ALL.iter().map(|plan| plan.limits().max_concurrent_jobs).collect(),
        browser: Plan::ALL
          .iter()
          .map(|plan| plan.limits().max_concurrent_browser_jobs)
          .collect(),
      }
    } else {
      let limits = crate::plans::unrestricted(state.config.retention_days);
      Self {
        plans: Plan::ALL.iter().map(|plan| plan.as_str()).collect(),
        cpu: vec![limits.max_concurrent_jobs; Plan::ALL.len()],
        browser: vec![limits.max_concurrent_browser_jobs; Plan::ALL.len()],
      }
    }
  }
}

/// Renews the leases of the jobs the runner is running and passes on any
/// it must stop: at once when one already has, otherwise as soon as one is
/// taken away, within the wait. It also answers at once when an admin
/// pauses, resumes, drains or removes the runner, and hands a registered
/// runner its next session token once the current one is half spent.
async fn heartbeat(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Current(request): Current<HeartbeatRequest>,
) -> ApiResult<Json<HeartbeatResponse>> {
  validate(&request.capabilities)?;
  // Subscribed before renewing, so a job taken away in between is not missed.
  let mut withdrawn = state.hub.withdrawn();
  advertise(
    &state,
    runner,
    &request.version,
    request.protocol,
    &request.capabilities,
  )
  .await?;
  let mut cancelled = renew(&state, runner, &request.running).await?;
  let deadline = tokio::time::Instant::now() + Duration::from_millis(u64::from(request.wait_ms)).min(MAX_CLAIM_WAIT);
  while cancelled.is_empty() {
    tokio::select! {
      next = withdrawn.recv() => match next {
        Ok(job) if job.runner == runner.runner && job.job.is_nil() => break,
        Ok(job) if job.runner == runner.runner => cancelled.push(job.job),
        // Something may have been missed: answer, and the next heartbeat's
        // renewal finds out.
        Ok(job) if job.runner.is_nil() => break,
        Ok(_) => {},
        Err(RecvError::Lagged(_) | RecvError::Closed) => break,
      },
      () = tokio::time::sleep_until(deadline) => break,
      () = state.shutdown.cancelled() => break,
    }
  }
  let session = if runner.session {
    renew_session(&state, runner.runner).await?
  } else {
    None
  };
  let control = sqlx::query!(
    r#"SELECT paused_at IS NOT NULL AS "paused!", drain_at IS NOT NULL AS "drain!" FROM runners WHERE id = $1"#,
    runner.runner,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(HeartbeatResponse {
    cancelled,
    lease_ms: u32::try_from(RUNNER_LEASE.as_millis()).unwrap_or(u32::MAX),
    paused: control.paused,
    drain: control.drain,
    session,
  }))
}

fn session_ttl_ms() -> u64 {
  u64::try_from(RUNNER_SESSION_TTL.as_millis()).unwrap_or(u64::MAX)
}

/// The runner's next session token, once less than half of the current
/// one's life is left. The current one keeps working until it expires, so
/// a claim already sent with it is not refused.
async fn renew_session(state: &AppState, runner: Uuid) -> ApiResult<Option<Session>> {
  let token = new_token(SESSION_TOKEN_PREFIX);
  let renewed = sqlx::query_scalar!(
    "UPDATE runners SET previous_session_hash = session_hash, previous_session_expires_at = session_expires_at,
                        session_hash = $2, session_expires_at = now() + make_interval(secs => $3)
     WHERE id = $1 AND goodbye_at IS NULL
       AND session_expires_at < now() + make_interval(secs => $3::float8 / 2) RETURNING id",
    runner,
    hash_token(&token),
    RUNNER_SESSION_TTL.as_secs_f64(),
  )
  .fetch_optional(&state.db)
  .await?;
  Ok(renewed.map(|_| Session {
    token,
    ttl_ms: session_ttl_ms(),
  }))
}

/// Why a location key no longer lets runners register.
const fn unusable_key(location_deleted: bool, revoked: bool, expired: bool) -> Option<&'static str> {
  if location_deleted {
    Some("the key's location was deleted")
  } else if revoked {
    Some("the location key was revoked")
  } else if expired {
    Some("the location key has expired")
  } else {
    None
  }
}

/// A location key's holder joining its location: the same `instance` is
/// the same runner, a new one is a new runner named after its host. The
/// answer is a session token for claims and heartbeats.
async fn register(
  State(state): State<AppState>,
  headers: HeaderMap,
  Current(request): Current<RegisterRequest>,
) -> ApiResult<Json<RegisterResponse>> {
  let token = headers
    .get(header::AUTHORIZATION)
    .and_then(|v| v.to_str().ok())
    .and_then(|v| v.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| has_prefix(token, LOCATION_KEY_PREFIX))
    .ok_or(ApiError::Unauthenticated)?;
  validate(&request.capabilities)?;
  let hostname: String = request.hostname.trim().chars().take(255).collect();
  let name = required(
    "name",
    request
      .name
      .as_deref()
      .filter(|name| !name.trim().is_empty())
      .unwrap_or(&hostname),
    60,
  )?;
  let mut tx = state.db.begin().await?;
  // Locked, so a revocation waits for this registration and then reaches
  // the runner it made. Not shared: this transaction updates the key's last
  // use, and two registrations holding it shared would each wait for the
  // other to let go before updating it.
  let key = sqlx::query!(
    r#"SELECT k.id, k.location_id, l.org_id, k.revoked_at IS NOT NULL AS "revoked!",
              coalesce(k.expires_at <= now(), false) AS "expired!", l.deleted_at IS NOT NULL AS "location_deleted!"
       FROM location_keys k JOIN locations l ON l.id = k.location_id
       WHERE k.token_hash = $1
       FOR NO KEY UPDATE OF k"#,
    hash_token(token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  if let Some(reason) = unusable_key(key.location_deleted, key.revoked, key.expired) {
    return Err(ApiError::Gone(reason.to_owned()));
  }
  supported(&state, &request.version)?;
  admits(&mut *tx, key.location_id, request.capabilities.isolation).await?;
  let session = new_token(SESSION_TOKEN_PREFIX);
  let registered = sqlx::query!(
    r#"INSERT INTO runners (location_id, name, key_id, instance, hostname, session_hash, session_expires_at)
       VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
       ON CONFLICT (location_id, instance) WHERE instance IS NOT NULL AND revoked_at IS NULL
       DO UPDATE SET key_id = EXCLUDED.key_id, hostname = EXCLUDED.hostname, session_hash = EXCLUDED.session_hash,
                     session_expires_at = EXCLUDED.session_expires_at, previous_session_hash = NULL,
                     previous_session_expires_at = NULL, drain_at = NULL
       RETURNING id, old.id IS NULL AS "created!""#,
    key.location_id,
    name,
    key.id,
    request.instance,
    hostname,
    hash_token(&session),
    RUNNER_SESSION_TTL.as_secs_f64(),
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!("UPDATE location_keys SET last_used_at = now() WHERE id = $1", key.id)
    .execute(&mut *tx)
    .await?;
  if registered.created
    && let Some(org) = key.org_id
  {
    publish(
      &mut *tx,
      org,
      None,
      EventKind::RunnerUpdated,
      json!({ "locationId": key.location_id, "runnerId": registered.id, "change": "registered" }),
    )
    .await?;
  }
  tx.commit().await?;
  let runner = RunnerAuth {
    runner: registered.id,
    location: key.location_id,
    org: key.org_id,
    session: true,
    idle: false,
    admitted_at: None,
  };
  advertise(
    &state,
    runner,
    &request.version,
    request.protocol,
    &request.capabilities,
  )
  .await?;
  Ok(Json(RegisterResponse {
    runner_id: registered.id,
    session_token: session,
    session_ttl_ms: session_ttl_ms(),
  }))
}

/// The runner is stopping. Its connection closes now, so its silence
/// reads as a disconnect rather than a loss, and a drain it was asked for
/// is done. A registered runner's session ends with it.
async fn goodbye(State(state): State<AppState>, runner: RunnerAuth) -> ApiResult<StatusCode> {
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE runners SET goodbye_at = now(), drain_at = NULL,
                        session_hash = CASE WHEN instance IS NULL THEN session_hash END,
                        previous_session_hash = CASE WHEN instance IS NULL THEN previous_session_hash END
     WHERE id = $1",
    runner.runner,
  )
  .execute(&mut *tx)
  .await?;
  let closed = sqlx::query!(
    "UPDATE runner_connections SET disconnected_at = now() WHERE runner_id = $1 AND disconnected_at IS NULL",
    runner.runner,
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  if closed > 0
    && let Some(org) = runner.org
  {
    publish(
      &mut *tx,
      org,
      None,
      EventKind::RunnerUpdated,
      json!({ "locationId": runner.location, "runnerId": runner.runner, "change": "disconnected" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The runner starts an offered job: the offer becomes a lease, the
/// platform counts a delivery, and the runner gets what it needs to run
/// it, secrets included, only now.
async fn ack(State(state): State<AppState>, token: JobToken, Path(job): Path<Uuid>) -> ApiResult<Json<Job>> {
  let leased = sqlx::query_scalar!(
    "UPDATE jobs SET status = 'leased', leased_at = now(), lease_until = now() + make_interval(secs => $3),
                     delivery = delivery + 1, tunnel_id = job_tunnel(jobs)
     WHERE id = $1 AND token_hash = $2 AND status = 'offered' AND (deadline IS NULL OR deadline > now())
     RETURNING id",
    job,
    token.0,
    RUNNER_LEASE.as_secs_f64(),
  )
  .fetch_optional(&state.db)
  .await?;
  if leased.is_none() {
    let late = sqlx::query_scalar!(
      r#"SELECT (deadline <= now()) AS "late!" FROM jobs
         WHERE id = $1 AND token_hash = $2 AND status = 'offered' AND deadline IS NOT NULL"#,
      job,
      token.0,
    )
    .fetch_optional(&state.db)
    .await?;
    return Err(match late {
      Some(true) => ApiError::Gone("the run was not started before its deadline".to_owned()),
      _ => ApiError::Conflict("the offer has expired or been taken back".to_owned()),
    });
  }
  metrics::counter!("ferricheck_jobs_claimed_total").increment(1);
  let mut jobs = build_all(&state, &[job]).await?;
  jobs
    .pop()
    .ok_or_else(|| ApiError::Unprocessable("the job could not be prepared and was not run".to_owned()))
    .map(Json)
}

/// The runner will not start an offered job after all; it goes back to
/// the queue at once, counting no delivery.
async fn release(State(state): State<AppState>, token: JobToken, Path(job): Path<Uuid>) -> ApiResult<StatusCode> {
  let mut tx = state.db.begin().await?;
  let location = sqlx::query_scalar!(
    "UPDATE jobs SET status = 'queued', runner_id = NULL, lease_until = NULL
     WHERE id = $1 AND token_hash = $2 AND status = 'offered' RETURNING location_id",
    job,
    token.0,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict("the job is not offered with this token".to_owned()))?;
  wake_location(&mut *tx, location).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

struct Claimed {
  id: Uuid,
  org_id: Uuid,
  check_id: Option<Uuid>,
  location_id: Uuid,
  runner_id: Option<Uuid>,
  kind: String,
  attempt: i16,
  delivery: i16,
  trigger: String,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
  payload: Option<serde_json::Value>,
  check_kind: Option<String>,
  config: Option<serde_json::Value>,
  timeout_ms: Option<i32>,
  degraded_ms: Option<i32>,
  project_id: Uuid,
  environment_id: Option<Uuid>,
  variables: Option<serde_json::Value>,
  kept_failures: Option<i32>,
  since_kept_failure: Option<i64>,
  since_baseline: Option<i64>,
  trace_propagation: bool,
  trace_state: Option<String>,
  trace_capture: Option<String>,
  video_capture: Option<String>,
  browser_session_id: Option<Uuid>,
  suite_unit_id: Option<Uuid>,
  location_tls: serde_json::Value,
  tunnel_id: Option<Uuid>,
  tunnel_name: Option<String>,
}

/// What a runner needs to run each of `ids`, read as the job starts. A job
/// that cannot be described is settled here and left out.
async fn build_all(state: &AppState, ids: &[Uuid]) -> ApiResult<Vec<Job>> {
  if ids.is_empty() {
    return Ok(Vec::new());
  }
  let rows = sqlx::query_as!(
    Claimed,
    r#"SELECT j.id, j.org_id, j.check_id, j.location_id, j.runner_id, j.kind, j.attempt, j.delivery, j.trigger,
              j.retry_of, j.judged_location_id, j.payload,
              c.kind AS "check_kind?", c.config AS "config?", c.timeout_ms AS "timeout_ms?", c.degraded_ms,
              j.project_id, c.environment_id, c.variables AS "variables?",
              cs.kept_failures AS "kept_failures?",
              extract(epoch FROM now() - cs.last_kept_failure_at)::bigint AS since_kept_failure,
              extract(epoch FROM now() - cs.last_baseline_at)::bigint AS since_baseline,
              coalesce(ob.trace_propagation, true) AS "trace_propagation!", ob.trace_state AS "trace_state?",
              o.trace_capture, o.video_capture, j.browser_session_id, j.suite_unit_id, l.tls AS location_tls,
              j.tunnel_id, t.name AS "tunnel_name?"
       FROM jobs j JOIN organizations o ON o.id = j.org_id JOIN locations l ON l.id = j.location_id
       LEFT JOIN checks c ON c.id = j.check_id
       LEFT JOIN tunnels t ON t.id = j.tunnel_id AND t.closed_at IS NULL
       LEFT JOIN capture_state cs ON cs.check_id = j.check_id AND cs.location_id = j.location_id
       LEFT JOIN org_observability ob ON ob.org_id = j.org_id
       WHERE j.id = ANY($1)
       ORDER BY j.id"#,
    ids,
  )
  .fetch_all(&state.db)
  .await?;
  let mut jobs = Vec::with_capacity(rows.len());
  for row in rows {
    // A job run without its location's CA or client certificate would fail
    // for a reason that looks like the target's.
    let built = match <TlsOptions as serde::Deserialize>::deserialize(&row.location_tls) {
      Ok(location_tls) => build_job(state, &row, &location_tls).await,
      Err(error) => Err(anyhow::Error::from(error).context("the location's TLS settings could not be read")),
    };
    match built {
      Ok(job) => jobs.push(job),
      Err(error) => unrunnable(state, &row, &error).await?,
    }
  }
  Ok(jobs)
}

/// A job that cannot be described cannot run; record why instead of handing
/// a runner something broken. It is the platform's failure, never the
/// check's.
async fn unrunnable(state: &AppState, row: &Claimed, error: &anyhow::Error) -> ApiResult<()> {
  // A name nothing defines is the configuration's to fix, not the platform's.
  let (error, cause) = if let Some(unconfigured) = error.downcast_ref::<crate::api::variables::Unconfigured>() {
    tracing::info!(job = %row.id, %unconfigured, "job not sent");
    (unconfigured.to_string(), ErrorCause::Configuration)
  } else {
    tracing::error!(job = %row.id, %error, "unrunnable job");
    (
      format!("the job could not be prepared: {error:#}"),
      ErrorCause::Platform,
    )
  };
  let report = RunReport {
    status: ferricheck_core::RunStatus::Error,
    started_at: Utc::now(),
    duration_ms: 0,
    error: Some(error.clone()),
    cause: Some(cause),
    detail: ferricheck_core::protocol::RunDetail::default(),
    artifacts: Vec::new(),
    trace: None,
    browser: None,
    results: None,
  };
  if let (Ok(JobKind::Run), Some(check_id)) = (row.kind.parse::<JobKind>(), row.check_id) {
    record_run(
      state,
      RunInput {
        org_id: row.org_id,
        check_id,
        location_id: row.location_id,
        runner_id: row.runner_id,
        job: Some(RunJob {
          id: row.id,
          holder: JobHolder::Platform,
        }),
        trigger: row.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(row.attempt).unwrap_or(0),
        delivery: u16::try_from(row.delivery).unwrap_or(0),
        retry_of: row.retry_of,
        judged_location_id: row.judged_location_id,
        report,
      },
    )
    .await?;
  } else {
    sqlx::query!(
      "UPDATE jobs SET status = 'cancelled', result = $2, payload = payload - $3::text, platform_error = true
       WHERE id = $1",
      row.id,
      serde_json::to_value(&report).map_err(anyhow::Error::from)?,
      TRIAL_ENV,
    )
    .execute(&state.db)
    .await?;
    if let Some(session) = row.browser_session_id {
      let reason = format!("The session could not be started: {error:#}");
      crate::api::sessions::end_all(state, &[(session, SessionEnd::Error, reason.as_str())]).await?;
    }
    if let Some(unit) = row.suite_unit_id {
      let reason = format!("The tests could not be handed to a worker: {error:#}");
      crate::engine::suites::give_up(state, &[(unit, reason)]).await?;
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

/// What the job runs and where its values come from, by kind.
async fn task_for(state: &AppState, kind: JobKind, row: &Claimed) -> anyhow::Result<(Task, Values)> {
  Ok(match kind {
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
        project: Some(row.project_id),
        environment: row.environment_id,
        variables: row
          .variables
          .clone()
          .map(serde_json::from_value)
          .transpose()?
          .unwrap_or_default(),
        overrides: Vec::new(),
        names: Vec::new(),
      };
      (Task::Check { spec: Box::new(spec) }, values)
    },
    JobKind::Trial => {
      let payload = row
        .payload
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("trial without payload"))?;
      let config = <CheckConfig as serde::Deserialize>::deserialize(&payload["config"])?;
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
        project: Some(row.project_id),
        environment: id("environmentId"),
        variables: match &payload["variables"] {
          serde_json::Value::Null => BTreeMap::new(),
          variables => <BTreeMap<String, String> as serde::Deserialize>::deserialize(variables)
            .context("the test's variables could not be read")?,
        },
        overrides: crate::api::checks::trial_env(state, row.org_id, payload).await?,
        names: Vec::new(),
      };
      (Task::Check { spec: Box::new(spec) }, values)
    },
    JobKind::Session => session_task(state, row).await?,
    JobKind::Listing => {
      let payload = row
        .payload
        .clone()
        .ok_or_else(|| anyhow::anyhow!("listing without payload"))?;
      (
        Task::Listing(Box::new(serde_json::from_value(payload)?)),
        Values {
          project: Some(row.project_id),
          ..Values::default()
        },
      )
    },
    JobKind::Suite => {
      let unit = row
        .suite_unit_id
        .ok_or_else(|| anyhow::anyhow!("suite job without a unit"))?;
      let (task, values) = crate::engine::suites::task(state, unit, row.runner_id).await?;
      (
        Task::Suite(Box::new(task)),
        Values {
          project: Some(values.project),
          environment: values.environment,
          names: values.names,
          ..Values::default()
        },
      )
    },
  })
}

/// A session's task, and the values it reads: its proxy's credentials,
/// variables referenced in `extra_headers`, and for an agent's browser the
/// variables the agent may have typed.
async fn session_task(state: &AppState, row: &Claimed) -> anyhow::Result<(Task, Values)> {
  let session = row
    .browser_session_id
    .ok_or_else(|| anyhow::anyhow!("session job without a session"))?;
  let task = crate::api::sessions::task(state, session).await?;
  let names = task
    .proxy
    .as_ref()
    .and_then(|proxy| proxy.credentials.clone())
    .into_iter()
    .chain(task.fill.iter().cloned())
    .chain(task.extra_header_references())
    .collect();
  Ok((
    Task::Session(Box::new(task)),
    Values {
      project: Some(row.project_id),
      names,
      ..Values::default()
    },
  ))
}

/// The tunnel the job's traffic leaves through, when it names one.
fn tunnel_for(row: &Claimed) -> anyhow::Result<Option<JobTunnel>> {
  let Some(id) = row.tunnel_id else {
    return Ok(None);
  };
  let name = row
    .tunnel_name
    .clone()
    .ok_or_else(|| anyhow::anyhow!("the tunnel it names was deleted or closed"))?;
  Ok(Some(JobTunnel { id, name }))
}

async fn build_job(state: &AppState, row: &Claimed, location_tls: &TlsOptions) -> anyhow::Result<Job> {
  let kind: JobKind = row.kind.parse()?;
  let tunnel = tunnel_for(row)?;
  let (mut task, values) = task_for(state, kind, row).await?;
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
  let visual = {
    let suite_project = if matches!(task, Task::Suite(_)) {
      values.project
    } else {
      None
    };
    let config = match &task {
      Task::Check { spec } => Some(&spec.config),
      _ => None,
    };
    let mut conn = state.db.acquire().await?;
    crate::engine::visual::job_settings(&mut conn, config, suite_project).await?
  };
  let files = match &task {
    Task::Check { spec } => crate::api::browser_files::for_job(state, row.org_id, values.project, &spec.config).await?,
    _ => Vec::new(),
  };
  let received = values_for(state, row.org_id, &task, values).await?;
  if !received.record.values.is_empty() {
    sqlx::query!(
      "UPDATE jobs SET readings = $2 WHERE id = $1",
      row.id,
      serde_json::to_value(&received.record)?
    )
    .execute(&state.db)
    .await?;
  }
  if !received.missing.is_empty() {
    let whose = match &task {
      Task::Suite(_) => "this suite run",
      Task::Session(_) => "this session",
      _ => "this check",
    };
    return Err(crate::api::variables::Unconfigured::missing(&received.missing, whose).into());
  }
  if !received.unread.is_empty() {
    return Err(crate::api::variables::Unconfigured(received.unread.join("; ")).into());
  }
  let env = received.env;
  let bot_auth = bot_auth_for_job(state, row.org_id, row.project_id, &task, &env).await?;
  let attempt = u16::try_from(row.attempt).unwrap_or(0);
  let capture = capture_for(kind, &task, row, attempt);
  Ok(Job {
    id: row.id,
    kind,
    attempt,
    delivery: u16::try_from(row.delivery).unwrap_or(0),
    task,
    env,
    lease_ms: u32::try_from(RUNNER_LEASE.as_millis()).unwrap_or(u32::MAX),
    capture,
    trace,
    tunnel,
    visual,
    files,
    bot_auth,
  })
}

#[derive(sqlx::FromRow)]
struct ActiveSigningKeyRow {
  key_id: String,
  private_key_encrypted: Vec<u8>,
  org_slug: String,
  project_slug: String,
}

fn expand_env_template(template: &str, env: &[EnvVar]) -> String {
  let mut out = String::with_capacity(template.len());
  let mut rest = template;
  while let Some(start) = rest.find("{{") {
    out.push_str(&rest[..start]);
    let after = &rest[start + 2..];
    let Some(end) = after.find("}}") else {
      out.push_str(&rest[start..]);
      return out;
    };
    let name = after[..end].trim();
    if let Some(found) = env.iter().find(|var| var.name == name) {
      out.push_str(&found.value);
    } else {
      out.push_str(&rest[start..start + 2 + end + 2]);
    }
    rest = &after[end + 2..];
  }
  out.push_str(rest);
  out
}

fn push_unique(origins: &mut Vec<String>, candidate: &str) {
  let trimmed = candidate.trim();
  if !trimmed.is_empty() && !origins.iter().any(|existing| existing == trimmed) {
    origins.push(trimmed.to_owned());
  }
}

fn extract_http_origin(raw: &str) -> Option<String> {
  let parsed = url::Url::parse(raw.trim()).ok()?;
  if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
    return None;
  }
  Some(parsed.origin().ascii_serialization())
}

fn extract_script_origins(script: &str, origins: &mut Vec<String>) {
  let mut cursor = script;
  while let Some(offset) = cursor.find("http://").into_iter().chain(cursor.find("https://")).min() {
    let rest = &cursor[offset..];
    let end = rest
      .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '`' | ')' | ']' | '}' | '<' | '>' | ',' | ';'))
      .unwrap_or(rest.len());
    if let Some(origin) = extract_http_origin(&rest[..end]) {
      push_unique(origins, &origin);
    }
    cursor = &rest[end.max(1)..];
  }
}

fn is_https_signature_agent(url: &str) -> bool {
  url.starts_with("https://")
}

/// Normalizes a `trace_hosts` entry (which may be a bare hostname, bare
/// wildcard like `*.example.com`, or an explicit `http(s)://` origin) into an
/// `http://` or `https://` origin pattern accepted by RFC 9421 / `ferridriver`.
fn normalize_trace_host_origin(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
    return None;
  }
  if let Some(rest) = trimmed
    .strip_prefix("https://")
    .or_else(|| trimmed.strip_prefix("http://"))
  {
    let scheme = if trimmed.starts_with("https://") {
      "https"
    } else {
      "http"
    };
    if let Some(suffix) = rest.strip_prefix("*.") {
      let host_only = suffix.split('/').next().unwrap_or("");
      if host_only.is_empty() || host_only.contains(['?', '#', '@', '*']) {
        return None;
      }
      let probe = format!("{scheme}://a.{host_only}");
      let parsed = url::Url::parse(&probe).ok()?;
      parsed.host_str()?;
      return Some(format!("{scheme}://*.{host_only}"));
    }
    return extract_http_origin(trimmed);
  }
  if trimmed.contains(['/', '?', '#', '@']) {
    return None;
  }
  if let Some(suffix) = trimmed.strip_prefix("*.") {
    if suffix.is_empty() || suffix.contains('*') {
      return None;
    }
    let probe = format!("https://a.{suffix}");
    let parsed = url::Url::parse(&probe).ok()?;
    parsed.host_str()?;
    return Some(format!("https://*.{suffix}"));
  }
  extract_http_origin(&format!("https://{trimmed}"))
}

fn push_expanded_origin(origins: &mut Vec<String>, template: &str, env: &[EnvVar]) {
  let expanded = expand_env_template(template, env);
  if let Some(origin) = extract_http_origin(&expanded) {
    push_unique(origins, &origin);
  }
}

/// Derives the allowlisted origins for outbound RFC 9421 Web Bot Auth signing
/// when the job's check kind consumes and redacts `bot_auth`.
/// Returns `None` for non-outbound check kinds (`tcp`, `dns`, `ssl`,
/// `heartbeat`, `mcp`, `llm`), check kinds that do not consume `bot_auth`
/// (`performance`, `accessibility`), and non-check tasks.
fn bot_auth_origins(task: &Task, env: &[EnvVar]) -> Option<Vec<String>> {
  let Task::Check { spec } = task else {
    return None;
  };
  let mut origins = Vec::new();
  match &spec.config {
    CheckConfig::Http(cfg) => push_expanded_origin(&mut origins, &cfg.url, env),
    CheckConfig::Multistep(cfg) => {
      for step in &cfg.steps {
        push_expanded_origin(&mut origins, &step.request.url, env);
      }
    },
    CheckConfig::Browser(cfg) => {
      for host in &cfg.trace_hosts {
        let expanded = expand_env_template(host, env);
        if let Some(origin) = normalize_trace_host_origin(&expanded) {
          push_unique(&mut origins, &origin);
        }
      }
      if let Some(base_url) = &cfg.context.base_url {
        push_expanded_origin(&mut origins, base_url, env);
      }
      let expanded_script = expand_env_template(&cfg.script, env);
      extract_script_origins(&expanded_script, &mut origins);
    },
    CheckConfig::Audit(cfg) => push_expanded_origin(&mut origins, &cfg.url, env),
    CheckConfig::Heap(cfg) => push_expanded_origin(&mut origins, &cfg.url, env),
    CheckConfig::Webmcp(cfg) => push_expanded_origin(&mut origins, &cfg.url, env),
    CheckConfig::Performance(_)
    | CheckConfig::Accessibility(_)
    | CheckConfig::Tcp(_)
    | CheckConfig::Heartbeat(_)
    | CheckConfig::Dns(_)
    | CheckConfig::Ssl(_)
    | CheckConfig::Mcp(_)
    | CheckConfig::Llm(_) => return None,
  }
  Some(origins)
}

/// Loads and decrypts the project's active, non-expired Web Bot Auth Ed25519
/// signing key for outbound HTTP/browser jobs. Never logs private key bytes.
async fn bot_auth_for_job(
  state: &AppState,
  org_id: Uuid,
  project_id: Uuid,
  task: &Task,
  env: &[EnvVar],
) -> anyhow::Result<Option<BotAuthSignerConfig>> {
  if !is_https_signature_agent(state.config.public_url.as_str()) {
    tracing::debug!(
      public_url = %state.config.public_url,
      "skipping Web Bot Auth for job because public_url is not https://"
    );
    return Ok(None);
  }
  let Some(origins) = bot_auth_origins(task, env) else {
    return Ok(None);
  };
  if origins.is_empty() {
    return Ok(None);
  }
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let row = sqlx::query_as::<_, ActiveSigningKeyRow>(
    "SELECT k.key_id, k.private_key_encrypted, o.slug AS org_slug, p.slug AS project_slug
     FROM project_signing_keys k
     JOIN organizations o ON o.id = k.org_id
     JOIN projects p ON p.id = k.project_id
     WHERE k.org_id = $1
       AND k.project_id = $2
       AND k.state = 'active'
       AND k.revoked_at IS NULL
       AND (k.expires_at IS NULL OR k.expires_at > now())
     ORDER BY k.created_at DESC
     LIMIT 1",
  )
  .bind(org_id)
  .bind(project_id)
  .fetch_optional(&state.db)
  .await?;

  let Some(row) = row else {
    return Ok(None);
  };

  let signature_agent = crate::api::bot_auth::project_directory_url(state, &row.org_slug, &row.project_slug);
  if !is_https_signature_agent(&signature_agent) {
    tracing::debug!(
      signature_agent = %signature_agent,
      "skipping Web Bot Auth for job because Signature-Agent directory URL is not https://"
    );
    return Ok(None);
  }

  let decrypted = state
    .keys
    .open(org_id, crate::crypto::Purpose::IssuerKey, &row.private_key_encrypted)
    .await
    .context("opening project Web Bot Auth signing key")?;
  let seed: [u8; 32] = decrypted
    .try_into()
    .map_err(|_| anyhow::anyhow!("decrypted Web Bot Auth Ed25519 signing key seed must be 32 bytes"))?;
  let (config, derived_jwk) = BotAuthSignerConfig::from_seed(seed, signature_agent, origins);
  if derived_jwk.kid != row.key_id {
    anyhow::bail!("active Web Bot Auth signing key seed does not match stored key_id");
  }
  Ok(Some(config))
}

/// What the run keeps: everything for someone authoring the check, else
/// the check's policy, and either way no more than the organization's data
/// controls allow.
fn capture_for(kind: JobKind, task: &Task, row: &Claimed, attempt: u16) -> CaptureDirective {
  let capture = match task {
    // Someone is authoring this check and wants to see every step, pass or fail.
    Task::Check { spec } if kind == JobKind::Trial => spec.config.capture().map(|policy| {
      let recorded = |mode: CaptureMode| {
        if mode == CaptureMode::Never {
          Keep::Never
        } else {
          Keep::Always
        }
      };
      CaptureDirective {
        trace: Keep::Always,
        video: recorded(policy.video),
        screenshot: recorded(policy.screenshot),
        har: recorded(policy.har),
      }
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
    Task::Session(_) | Task::Suite(_) | Task::Listing(_) => None,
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
  capture.map_or_default(|directive| CaptureDirective {
    trace: trace_allowed.clamp(directive.trace),
    video: video_allowed.clamp(directive.video),
    ..directive
  })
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
  /// The names a suite run asked for: its code is not a definition the
  /// control plane can read for mentions.
  names: Vec<String>,
}

/// Exactly the variables the job reads, each from the most specific place
/// that defines it (`variables::readings`): a runner never holds more of an
/// organization's secrets than the job in hand reads. A check reads the
/// names its definition does (`CheckConfig::references`, the same rule its
/// saved `reads` come from), a suite run the names it asked for.
async fn values_for(state: &AppState, org: Uuid, task: &Task, values: Values) -> anyhow::Result<Received> {
  let (names, secrets) = match task {
    Task::Suite(_) | Task::Session(_) => (values.names.into_iter().collect(), true),
    // A page load's trace keeps its URL as loaded, so it never gets a
    // secret to fill in, whatever the definition says.
    Task::Check { spec } => (
      spec.config.references(),
      !matches!(spec.config, CheckConfig::Performance(_)),
    ),
    // A listing only names the tests in a suite.
    Task::Listing(_) => return Ok(Received::default()),
  };
  let (readings, missing) = crate::api::variables::readings(
    &state.db,
    org,
    values.project,
    values.environment,
    &names,
    &values.variables,
    &values.overrides,
  )
  .await?;
  let environment = crate::api::variables::environment_name(&state.db, values.environment).await?;
  let record = crate::api::variables::RunValues::of(environment, &readings, &missing);
  let mut env = Vec::new();
  let mut used = Vec::new();
  let mut unread = Vec::new();
  for reading in readings {
    // A name the runner reserves never goes, whatever was saved before it
    // was reserved.
    if (reading.secret && !secrets) || ferricheck_core::protocol::reserved_env_name(&reading.name) {
      continue;
    }
    if let Some((store, name, reference)) = &reading.store {
      let shared_with = match reading.source {
        crate::api::variables::ValueSource::Organization => None,
        _ => values.project,
      };
      match crate::stores::fetch(state, org, *store, reference, values.project, shared_with).await {
        Ok(value) => {
          used.extend(reading.variable.map(|(id, _)| id));
          env.push(EnvVar {
            name: reading.name,
            value,
            secret: true,
          });
        },
        Err(why) => unread.push(format!("{} could not be read from {name}: {why}", reading.name)),
      }
      continue;
    }
    let value = match (reading.value, reading.ciphertext) {
      (Some(value), _) => value,
      (None, Some(sealed)) => {
        String::from_utf8(state.keys.open(org, crate::crypto::Purpose::Variable, &sealed).await?)?
      },
      (None, None) => continue,
    };
    used.extend(reading.variable.map(|(id, _)| id));
    env.push(EnvVar {
      name: reading.name,
      value,
      secret: reading.secret,
    });
  }
  crate::api::variables::mark_used(&state.db, &used).await?;
  Ok(Received {
    env,
    record,
    missing,
    unread,
  })
}

/// What a job reads: its environment for the runner, the record its run
/// keeps, and the names nothing defined.
#[derive(Default)]
struct Received {
  env: Vec<EnvVar>,
  record: crate::api::variables::RunValues,
  missing: Vec<String>,
  /// Secrets their store would not give, each as a sentence.
  unread: Vec<String>,
}

struct LeasedJob {
  org_id: Uuid,
  project_id: Uuid,
  check_id: Option<Uuid>,
  suite_unit_id: Option<Uuid>,
  suite_run_id: Option<Uuid>,
  location_id: Uuid,
  runner_id: Option<Uuid>,
  kind: String,
  trigger: String,
  attempt: i16,
  delivery: i16,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
  browser_session_id: Option<Uuid>,
}

async fn leased_job(state: &AppState, token: &JobToken, job: Uuid) -> ApiResult<LeasedJob> {
  sqlx::query_as!(
    LeasedJob,
    r#"SELECT j.org_id, j.project_id, j.check_id, j.suite_unit_id,
              (SELECT u.suite_run_id FROM suite_units u WHERE u.id = j.suite_unit_id) AS suite_run_id,
              j.location_id, j.runner_id, j.kind, j.trigger, j.attempt, j.delivery, j.retry_of,
              j.judged_location_id, j.browser_session_id
       FROM jobs j
       WHERE j.id = $1 AND j.status = 'leased'
         AND j.token_hash = $2"#,
    job,
    token.hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(lease_lost)
}

fn lease_lost() -> ApiError {
  ApiError::Conflict("the job is not leased with this token".to_owned())
}

/// Whether the job ended with a report sent under this token before, one
/// that was the `platform`'s failure or not, rather than settled by a
/// sweep. A trial's report never marks it the platform's failure.
async fn reported(state: &AppState, token: &JobToken, job: Uuid, platform: bool) -> ApiResult<bool> {
  Ok(
    sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM jobs WHERE id = $1 AND token_hash = $2 AND status = 'done'
                          AND platform_error = ($3 AND kind <> 'trial')) AS "reported!""#,
      job,
      token.hash(),
      platform,
    )
    .fetch_one(&state.db)
    .await?,
  )
}

impl LeasedJob {
  /// Where the job's artifact `name` is stored: with its suite run, its
  /// session, its check, or the job itself.
  fn artifact_key(&self, job: Uuid, name: &str) -> String {
    match (self.suite_run_id, self.browser_session_id) {
      (Some(run), _) => Storage::suite_artifact_key(self.org_id, run, job, name),
      (None, Some(session)) => Storage::session_artifact_key(self.org_id, session, name),
      (None, None) => Storage::artifact_key(self.org_id, self.check_id, job, name),
    }
  }

  /// The suite unit this job runs; anything else is refused.
  fn unit(&self, job: Uuid) -> ApiResult<crate::engine::suites::UnitJob> {
    match (self.suite_unit_id, self.suite_run_id) {
      (Some(unit), Some(run)) => Ok(crate::engine::suites::UnitJob {
        job,
        org: self.org_id,
        unit,
        run,
      }),
      _ => Err(ApiError::BadRequest("this job does not run suite tests".to_owned())),
    }
  }
}

fn too_large(name: &str) -> ApiError {
  ApiError::TooLarge(format!(
    "{name} is over the {} MiB artifact limit",
    MAX_ARTIFACT / (1024 * 1024)
  ))
}

/// The most one artifact of `content_type` may hold for the job's
/// organization, and what to say when it holds more: its plan's video limit
/// for a video, the store's own for the rest.
async fn artifact_limit(
  state: &AppState,
  org: Uuid,
  content_type: &str,
) -> ApiResult<(u64, fn(&str, u64) -> ApiError)> {
  // A session's replay is its video, held to the same limit.
  if !content_type.starts_with("video/") && content_type != ferricheck_core::session::REPLAY_CONTENT_TYPE {
    return Ok((MAX_ARTIFACT, |name, _| too_large(name)));
  }
  let limit = crate::api::data::effective_for(state, &state.db, org)
    .await?
    .max_video_bytes()
    .min(MAX_ARTIFACT);
  Ok((limit, |name, limit| {
    ApiError::TooLarge(format!("{name} is over the {} MiB video limit", limit / (1024 * 1024)))
  }))
}

/// Where the runner puts an artifact: straight into the store through a
/// presigned URL when the store can sign one, otherwise the streaming
/// route below.
async fn upload_target(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Json(upload): Json<ArtifactUpload>,
) -> ApiResult<Json<UploadTarget>> {
  if !valid_artifact_name(&upload.name) {
    return Err(ApiError::BadRequest("invalid artifact name".to_owned()));
  }
  let leased = leased_job(&state, &token, job).await?;
  let (limit, refuse) = artifact_limit(&state, leased.org_id, &upload.content_type).await?;
  if upload.size > limit {
    return Err(refuse(&upload.name, limit));
  }
  let key = leased.artifact_key(job, &upload.name);
  let presigned = state
    .storage
    .presign_put(&key, &upload.content_type, PRESIGN_TTL)
    .await?;
  Ok(Json(UploadTarget {
    artifact: Artifact {
      name: upload.name,
      key,
      content_type: upload.content_type,
      size: upload.size,
      kind: None,
      expires_at: None,
    },
    presigned,
  }))
}

/// Streams an artifact into storage as it arrives, holding at most a
/// buffer of it in memory. One over the limit is refused and nothing of it
/// is kept.
async fn upload(
  State(state): State<AppState>,
  token: JobToken,
  Path(path): Path<(Uuid, String)>,
  headers: HeaderMap,
  body: Body,
) -> ApiResult<Json<Artifact>> {
  let (job, name) = path;
  if !valid_artifact_name(&name) {
    return Err(ApiError::BadRequest("invalid artifact name".to_owned()));
  }
  let leased = leased_job(&state, &token, job).await?;
  let declared = headers
    .get(header::CONTENT_LENGTH)
    .and_then(|v| v.to_str().ok())
    .and_then(|v| v.parse::<u64>().ok());
  let content_type = headers
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("application/octet-stream")
    .to_owned();
  let (limit, refuse) = artifact_limit(&state, leased.org_id, &content_type).await?;
  if declared.is_some_and(|size| size > limit) {
    return Err(refuse(&name, limit));
  }
  let key = leased.artifact_key(job, &name);
  let mut writer = state.storage.writer(&key)?;
  let mut stream = body.into_data_stream();
  let mut size = 0u64;
  while let Some(chunk) = stream.next().await {
    let failure = match chunk {
      Ok(chunk) => {
        size += chunk.len() as u64;
        if size > limit {
          Some(refuse(&name, limit))
        } else {
          writer
            .put(chunk)
            .await
            .err()
            .map(|error| ApiError::Internal(error.into()))
        }
      },
      Err(error) => Some(ApiError::BadRequest(format!("the upload was interrupted: {error}"))),
    };
    if let Some(failure) = failure {
      if let Err(error) = writer.abort().await {
        tracing::warn!(%key, %error, "aborting an upload failed");
      }
      return Err(failure);
    }
  }
  writer.shutdown().await.map_err(anyhow::Error::from)?;
  Ok(Json(Artifact {
    name,
    key,
    content_type,
    size,
    kind: None,
    expires_at: None,
  }))
}

/// Keeps the artifacts the store actually holds, with the size it holds,
/// and says which ones the report named but never arrived. A presigned
/// upload bypasses the control plane, so the store is the only witness,
/// and one that went past the limit is deleted here.
async fn settle_artifacts(state: &AppState, org: Uuid, report: &mut RunReport) -> ApiResult<()> {
  let sizes = futures::future::join_all(report.artifacts.iter().map(|a| state.storage.size(&a.key))).await;
  let mut notes = Vec::new();
  let mut missing = Vec::new();
  let mut kept = Vec::with_capacity(report.artifacts.len());
  for (mut artifact, size) in std::mem::take(&mut report.artifacts).into_iter().zip(sizes) {
    let (limit, refuse) = artifact_limit(state, org, &artifact.content_type).await?;
    match size {
      Ok(size) if size > limit => {
        if let Err(error) = state.storage.delete(&artifact.key).await {
          tracing::warn!(key = %artifact.key, %error, "deleting an oversize artifact failed");
        }
        notes.push(format!("{}, so it was not kept.", refuse(&artifact.name, limit)));
      },
      Ok(size) => {
        artifact.size = size;
        kept.push(artifact);
      },
      Err(_) => missing.push(artifact.name),
    }
  }
  report.artifacts = kept;
  if !missing.is_empty() {
    notes.push(format!("Not uploaded: {}.", missing.join(", ")));
  }
  if !notes.is_empty() {
    let note = notes.join(" ");
    report.detail.capture_note = Some(match report.detail.capture_note.take() {
      Some(previous) => format!("{previous} {note}"),
      None => note,
    });
  }
  Ok(())
}

async fn report(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(mut report): Reported<RunReport>,
) -> ApiResult<StatusCode> {
  let leased = match leased_job(&state, &token, job).await {
    Ok(leased) => leased,
    // A report sent again after the first landed but its answer was lost.
    Err(ApiError::Conflict(_)) if reported(&state, &token, job, report.is_platform_error()).await? => {
      return Ok(StatusCode::NO_CONTENT);
    },
    Err(error) => return Err(error),
  };
  // Artifacts must be ones this job uploaded.
  let prefix = leased.artifact_key(job, "");
  if report.artifacts.iter().any(|a| !a.key.starts_with(&prefix)) {
    return Err(ApiError::BadRequest("artifact from another job".to_owned()));
  }
  settle_artifacts(&state, leased.org_id, &mut report).await?;
  match leased.kind.parse::<JobKind>()? {
    JobKind::Run => Box::pin(report_run(&state, &token, job, &leased, report)).await?,
    JobKind::Session => {
      return Err(ApiError::BadRequest(
        "a session reports how it ended through its finish endpoint".to_owned(),
      ));
    },
    JobKind::Suite => {
      return Err(ApiError::BadRequest(
        "a suite unit reports how it ended through its outcome endpoint".to_owned(),
      ));
    },
    JobKind::Listing => {
      return Err(ApiError::BadRequest(
        "a listing reports what it listed through its listing endpoint".to_owned(),
      ));
    },
    JobKind::Trial => report_trial(&state, &token, job, &leased, &report).await?,
  }
  Ok(StatusCode::NO_CONTENT)
}

async fn report_run(
  state: &AppState,
  token: &JobToken,
  job: Uuid,
  leased: &LeasedJob,
  report: RunReport,
) -> ApiResult<()> {
  let check_id = leased
    .check_id
    .ok_or(ApiError::Conflict("job has no check".to_owned()))?;
  let platform = report.is_platform_error();
  let outcome = record_run(
    state,
    RunInput {
      org_id: leased.org_id,
      check_id,
      location_id: leased.location_id,
      runner_id: leased.runner_id,
      job: Some(RunJob {
        id: job,
        holder: JobHolder::Token(token.hash().to_vec()),
      }),
      trigger: leased.trigger.parse().unwrap_or(Trigger::Schedule),
      attempt: u16::try_from(leased.attempt).unwrap_or(0),
      delivery: u16::try_from(leased.delivery).unwrap_or(0),
      retry_of: leased.retry_of,
      judged_location_id: leased.judged_location_id,
      report,
    },
  )
  .await?;
  if outcome.superseded && !reported(state, token, job, platform).await? {
    return Err(lease_lost());
  }
  if let Some(incident) = outcome.opened_incident
    && !outcome.silenced
  {
    let (state, org, run) = (state.clone(), leased.org_id, outcome.run_id);
    tokio::spawn(async move {
      // The incident agent diagnoses the run as its first step; without it
      // the diagnosis is made alone.
      match crate::agent::start_for_incident(&state, org, incident).await {
        Ok(true) => {},
        Ok(false) => {
          if let Err(error) = crate::api::runs::diagnose_run(&state, org, run, None).await {
            tracing::info!(%error, %run, "no automatic diagnosis");
          }
        },
        Err(error) => tracing::warn!(%error, %incident, "could not start the incident agent"),
      }
    });
  }
  Ok(())
}

async fn report_trial(
  state: &AppState,
  token: &JobToken,
  job: Uuid,
  leased: &LeasedJob,
  report: &RunReport,
) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  let project = sqlx::query_scalar!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL, result = $2, payload = payload - $3::text
       WHERE id = $1 AND status = 'leased' AND token_hash = $4
       RETURNING project_id"#,
    job,
    serde_json::to_value(report).map_err(anyhow::Error::from)?,
    TRIAL_ENV,
    token.hash(),
  )
  .fetch_optional(&mut *tx)
  .await?;
  let Some(project) = project else {
    return if reported(state, token, job, report.is_platform_error()).await? {
      Ok(())
    } else {
      Err(lease_lost())
    };
  };
  publish(
    &mut *tx,
    leased.org_id,
    Some(project),
    EventKind::JobCompleted,
    json!({ "jobId": job, "status": report.status }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

/// The tree a suite unit runs in.
async fn suite_manifest(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
) -> ApiResult<axum::response::Response> {
  let leased = leased_job(&state, &token, job).await?;
  let digest = if leased.kind == JobKind::Listing.as_str() {
    sqlx::query_scalar!(
      r#"SELECT payload->>'manifest' AS "manifest!" FROM jobs WHERE id = $1"#,
      job
    )
    .fetch_one(&state.db)
    .await?
  } else {
    let unit = leased.unit(job)?;
    sqlx::query_scalar!("SELECT manifest FROM suite_runs WHERE id = $1", unit.run)
      .fetch_one(&state.db)
      .await?
  };
  let object = state
    .storage
    .get(&Storage::manifest_key(leased.org_id, &digest))
    .await
    .map_err(|_| ApiError::NotFound("manifest"))?;
  axum::response::Response::builder()
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from_stream(object.into_stream()))
    .map_err(|e| ApiError::Internal(e.into()))
}

/// What a worker listed for a listing job (`api/suite_listings.rs`).
async fn listing_outcome(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(outcome): Reported<ferricheck_core::suite::ListingOutcome>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, &token, job).await?;
  if leased.kind != JobKind::Listing.as_str() {
    return Err(ApiError::BadRequest("this job lists no suite".to_owned()));
  }
  crate::api::suite_listings::finish(&state, leased.org_id, leased.project_id, job, &outcome).await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The blobs a worker lacks, as one pack, in the order asked: a suite's
/// files, a job's baselines. Any blob of the job's organization may be
/// asked for: a digest is its content's, so naming one means already
/// knowing what it holds.
async fn suite_blobs(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Json(request): Json<ferricheck_core::suite::BlobRequest>,
) -> ApiResult<axum::response::Response> {
  let leased = leased_job(&state, &token, job).await?;
  if request.digests.len() > ferricheck_core::suite::MAX_MANIFEST_FILES {
    return Err(ApiError::BadRequest("too many blobs in one request".to_owned()));
  }
  let sizes: std::collections::HashMap<String, i64> = sqlx::query!(
    "SELECT digest, size FROM blobs WHERE org_id = $1 AND digest = ANY($2)",
    leased.org_id,
    &request.digests,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| (row.digest, row.size))
  .collect();
  if let Some(missing) = request.digests.iter().find(|digest| !sizes.contains_key(*digest)) {
    return Err(ApiError::Unprocessable(format!("no blob {missing}")));
  }
  let storage = state.storage.clone();
  let org = leased.org_id;
  let body: std::pin::Pin<Box<dyn futures::Stream<Item = std::io::Result<bytes::Bytes>> + Send>> =
    Box::pin(async_stream::try_stream! {
      for digest in request.digests {
        let size = u64::try_from(sizes[&digest]).unwrap_or(0);
        yield bytes::Bytes::from(ferricheck_core::suite::pack_header(&digest, size));
        let object = storage.get(&Storage::blob_key(org, &digest)).await.map_err(std::io::Error::other)?;
        let mut chunks = object.into_stream();
        while let Some(chunk) = chunks.next().await {
          yield chunk.map_err(std::io::Error::other)?;
        }
      }
    });
  axum::response::Response::builder()
    .header(header::CONTENT_TYPE, "application/octet-stream")
    .body(Body::from_stream(body))
    .map_err(|e| ApiError::Internal(e.into()))
}

/// A batch of the stream events a suite unit's ferridriver wrote.
async fn suite_events(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(batch): Reported<ferricheck_core::suite::EventBatch>,
) -> ApiResult<Json<ferricheck_core::suite::EventAck>> {
  let leased = leased_job(&state, &token, job).await?;
  let unit = leased.unit(job)?;
  Ok(Json(crate::engine::suites::ingest(&state, unit, batch).await?))
}

/// How a suite unit ended.
async fn suite_outcome(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(outcome): Reported<ferricheck_core::suite::UnitOutcome>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, &token, job).await?;
  let unit = leased.unit(job)?;
  crate::engine::suites::finish(&state, unit, &outcome).await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
struct BaselineQuery {
  /// Where the job's browser renders, as the worker names it.
  platform: String,
}

/// The baselines a job compares its screenshots against, for the platform
/// its browser renders on: its run's branch first, then the project's
/// default branch. A suite whose project keeps baselines in its repository
/// gets none.
async fn job_baselines(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  crate::extract::Query(query): crate::extract::Query<BaselineQuery>,
) -> ApiResult<Json<ferricheck_core::visual::BaselineSet>> {
  let leased = leased_job(&state, &token, job).await?;
  let platform = query.platform.trim();
  if platform.is_empty()
    || platform.len() > 64
    || !platform
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
  {
    return Err(ApiError::invalid("platform", "a platform such as linux-x64"));
  }
  let mut conn = state.db.acquire().await?;
  let scope = match (leased.suite_unit_id, leased.check_id) {
    (Some(unit), _) => sqlx::query!(
      r#"SELECT u.tests, r.browser, coalesce(nullif(r.branch, ''), p.visual_branch) AS "branch!", p.visual_branch,
                p.visual_baselines = 'managed' AS "managed!"
         FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id JOIN projects p ON p.id = r.project_id
         WHERE u.id = $1"#,
      unit
    )
    .fetch_optional(&mut *conn)
    .await?
    .filter(|row| row.managed)
    .map(|row| (row.tests, row.browser, row.branch, row.visual_branch)),
    (None, Some(check)) => sqlx::query!(
      r#"SELECT array(SELECT t.id FROM tests t WHERE t.check_id = c.id) AS "tests!",
                coalesce(c.config->>'browser', 'chromium') AS "browser!", p.visual_branch
         FROM checks c JOIN projects p ON p.id = c.project_id WHERE c.id = $1 AND c.kind = 'browser'"#,
      check
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(|row| (row.tests, row.browser, row.visual_branch.clone(), row.visual_branch)),
    _ => None,
  };
  let Some((tests, browser, branch, default_branch)) = scope else {
    return Ok(Json(ferricheck_core::visual::BaselineSet::default()));
  };
  let mut baselines =
    crate::engine::visual::baselines(&mut conn, &tests, &browser, platform, &branch, &default_branch).await?;
  if !baselines.is_empty() {
    #[derive(sqlx::FromRow)]
    struct VisualMaskRow {
      stable_id: String,
      name: String,
      regions: serde_json::Value,
    }
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    let mask_rows = sqlx::query_as::<_, VisualMaskRow>(
      "SELECT t.stable_id, m.name, m.regions
       FROM visual_masks m
       JOIN tests t ON t.id = m.test_id
       WHERE m.project_id = $1
         AND m.test_id = ANY($2)
         AND m.browser = CASE WHEN t.check_id IS NOT NULL
                               AND t.config_project IN ('chromium', 'firefox', 'webkit', 'lightpanda')
                              THEN t.config_project ELSE $3 END",
    )
    .bind(leased.project_id)
    .bind(&tests)
    .bind(&browser)
    .fetch_all(&mut *conn)
    .await?;
    let mut masks_by_key: std::collections::HashMap<(String, String), Vec<ferricheck_core::visual::IgnoreRegion>> =
      std::collections::HashMap::with_capacity(mask_rows.len());
    for row in mask_rows {
      if let Ok(regions) = serde_json::from_value::<Vec<ferricheck_core::visual::IgnoreRegion>>(row.regions)
        && !regions.is_empty()
      {
        masks_by_key.insert((row.stable_id, row.name), regions);
      }
    }
    attach_baseline_masks(&mut baselines, &masks_by_key);
  }
  Ok(Json(ferricheck_core::visual::BaselineSet { baselines }))
}

fn attach_baseline_masks(
  baselines: &mut [ferricheck_core::visual::BaselineFile],
  masks_by_key: &std::collections::HashMap<(String, String), Vec<ferricheck_core::visual::IgnoreRegion>>,
) {
  for baseline in baselines {
    if let Some(regions) = masks_by_key.get(&(baseline.stable_id.clone(), baseline.name.clone())) {
      baseline.masks.clone_from(regions);
    }
  }
}

/// Which of a job's images its project lacks.
async fn job_missing_blobs(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Json(request): Json<ferricheck_core::suite::BlobRequest>,
) -> ApiResult<Json<crate::api::blobs::MissingBlobs>> {
  let leased = leased_job(&state, &token, job).await?;
  Ok(Json(crate::api::blobs::MissingBlobs {
    missing: crate::api::blobs::missing(&state, leased.org_id, leased.project_id, request.digests).await?,
  }))
}

/// A job's images as a pack, kept by digest in its project's blobs.
async fn job_upload_blobs(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  body: Body,
) -> ApiResult<Json<crate::api::blobs::UploadedBlobs>> {
  let leased = leased_job(&state, &token, job).await?;
  Ok(Json(
    crate::api::blobs::receive_pack(&state, leased.org_id, leased.project_id, body).await?,
  ))
}

#[cfg(test)]
mod tests {
  use ferricheck_core::accessibility::AccessibilityConfig;
  use ferricheck_core::check::{
    ApiStep, BrowserConfig, BrowserContext, HttpConfig, MultistepConfig, PerformanceConfig, TcpConfig,
  };
  use ferricheck_core::protocol::{CheckSpec, EnvVar, Task};
  use ferricheck_core::{CheckConfig, TlsOptions};

  use super::{
    attach_baseline_masks, bot_auth_origins, is_https_signature_agent, is_job_token, normalize_trace_host_origin,
  };

  fn check_task(config: CheckConfig) -> Task {
    Task::Check {
      spec: Box::new(CheckSpec {
        check_id: None,
        config,
        timeout_ms: 10_000,
        degraded_ms: None,
      }),
    }
  }

  #[test]
  fn job_tokens_are_told_apart_by_prefix() {
    assert!(is_job_token("fcj_abc"));
    assert!(!is_job_token("fcr_abc"));
    assert!(!is_job_token("fcjabc"));
  }

  #[test]
  fn bot_auth_origins_extracts_for_outbound_http_and_browser_checks_only() {
    let env = vec![EnvVar {
      name: "API_HOST".to_owned(),
      value: "api.customer.example".to_owned(),
      secret: false,
    }];

    // HTTP with template expansion
    let http = check_task(CheckConfig::Http(HttpConfig {
      method: "GET".to_owned(),
      url: "https://{{API_HOST}}/v1/health".to_owned(),
      headers: Vec::new(),
      body: None,
      follow_redirects: true,
      verify_tls: true,
      assertions: Vec::new(),
      tls: TlsOptions::default(),
    }));
    assert_eq!(
      bot_auth_origins(&http, &env),
      Some(vec!["https://api.customer.example".to_owned()])
    );

    // Multistep deduplicates multiple steps
    let multistep = check_task(CheckConfig::Multistep(MultistepConfig {
      steps: vec![
        ApiStep {
          name: "login".to_owned(),
          request: HttpConfig {
            method: "POST".to_owned(),
            url: "https://auth.customer.example/login".to_owned(),
            headers: Vec::new(),
            body: None,
            follow_redirects: true,
            verify_tls: true,
            assertions: Vec::new(),
            tls: TlsOptions::default(),
          },
          extract: Vec::new(),
        },
        ApiStep {
          name: "profile".to_owned(),
          request: HttpConfig {
            method: "GET".to_owned(),
            url: "https://{{API_HOST}}/me".to_owned(),
            headers: Vec::new(),
            body: None,
            follow_redirects: true,
            verify_tls: true,
            assertions: Vec::new(),
            tls: TlsOptions::default(),
          },
          extract: Vec::new(),
        },
      ],
      tls: TlsOptions::default(),
    }));
    assert_eq!(
      bot_auth_origins(&multistep, &env),
      Some(vec![
        "https://auth.customer.example".to_owned(),
        "https://api.customer.example".to_owned(),
      ])
    );

    // Browser normalizes bare trace_hosts, expands base_url and templated script URLs
    let browser = check_task(CheckConfig::Browser(Box::new(BrowserConfig {
      script:
        "await page.goto('https://shop.customer.example/cart'); await page.goto('https://{{API_HOST}}/checkout');"
          .to_owned(),
      style: ferricheck_core::ScriptStyle::Script,
      browser: ferricheck_core::BrowserName::Chromium,
      browsers: Vec::new(),
      capture: ferricheck_core::capture::CapturePolicy::default(),
      context: BrowserContext {
        base_url: Some("https://app.customer.example".to_owned()),
        ..BrowserContext::default()
      },
      tls: TlsOptions::default(),
      trace_hosts: vec![
        "*.customer.example".to_owned(),
        "  edge.customer.example:8443  ".to_owned(),
        "https://already.customer.example/path".to_owned(),
        "   ".to_owned(),
        "bad host with spaces".to_owned(),
      ],
      visual: ferricheck_core::visual::VisualOptions::default(),
      metric_budgets: Vec::new(),
    })));
    assert_eq!(
      bot_auth_origins(&browser, &env),
      Some(vec![
        "https://*.customer.example".to_owned(),
        "https://edge.customer.example:8443".to_owned(),
        "https://already.customer.example".to_owned(),
        "https://app.customer.example".to_owned(),
        "https://shop.customer.example".to_owned(),
        "https://api.customer.example".to_owned(),
      ])
    );
  }

  #[test]
  fn bot_auth_origins_excludes_non_consumer_check_kinds() {
    let env: Vec<EnvVar> = Vec::new();
    // Performance and Accessibility do not consume/redact bot_auth, so they receive None.
    let perf = check_task(CheckConfig::Performance(
      serde_json::from_value::<PerformanceConfig>(serde_json::json!({
        "url": "https://app.customer.example/"
      }))
      .unwrap(),
    ));
    assert_eq!(bot_auth_origins(&perf, &env), None);

    let a11y = check_task(CheckConfig::Accessibility(
      serde_json::from_value::<AccessibilityConfig>(serde_json::json!({
        "url": "https://app.customer.example/"
      }))
      .unwrap(),
    ));
    assert_eq!(bot_auth_origins(&a11y, &env), None);

    // TCP (non-HTTP/browser) returns None
    let tcp = check_task(CheckConfig::Tcp(TcpConfig {
      host: "db.customer.example".to_owned(),
      port: 5432,
      send: None,
      assertions: Vec::new(),
    }));
    assert_eq!(bot_auth_origins(&tcp, &env), None);
  }

  #[test]
  fn trace_host_normalization_and_https_signature_agent_guard() {
    assert_eq!(
      normalize_trace_host_origin("api.example.com"),
      Some("https://api.example.com".to_owned())
    );
    assert_eq!(
      normalize_trace_host_origin("*.example.com"),
      Some("https://*.example.com".to_owned())
    );
    assert_eq!(
      normalize_trace_host_origin("https://*.example.com:8443"),
      Some("https://*.example.com:8443".to_owned())
    );
    assert_eq!(
      normalize_trace_host_origin("http://internal.local:8080/v1"),
      Some("http://internal.local:8080".to_owned())
    );
    assert_eq!(normalize_trace_host_origin(""), None);
    assert_eq!(normalize_trace_host_origin("bad/path"), None);
    assert_eq!(normalize_trace_host_origin("*."), None);

    assert!(is_https_signature_agent(
      "https://monitor.example.com/orgs/acme/projects/web/.well-known/http-message-signatures-directory"
    ));
    assert!(!is_https_signature_agent(
      "http://localhost:3000/orgs/acme/projects/web/.well-known/http-message-signatures-directory"
    ));
    assert!(!is_https_signature_agent("http://monitor.example.com"));
  }

  #[test]
  fn attach_baseline_masks_wires_matching_regions_by_stable_id_and_name() {
    let mut baselines = vec![
      ferricheck_core::visual::BaselineFile {
        stable_id: "t-1".to_owned(),
        name: "hero.png".to_owned(),
        path: "a.spec.ts/hero.png".to_owned(),
        digest: "abc".to_owned(),
        size: 100,
        masks: Vec::new(),
      },
      ferricheck_core::visual::BaselineFile {
        stable_id: "t-2".to_owned(),
        name: "footer.png".to_owned(),
        path: "a.spec.ts/footer.png".to_owned(),
        digest: "def".to_owned(),
        size: 200,
        masks: Vec::new(),
      },
    ];
    let region = ferricheck_core::visual::IgnoreRegion {
      x: 10,
      y: 20,
      width: 30,
      height: 40,
      reason: Some("clock".to_owned()),
    };
    let mut masks = std::collections::HashMap::new();
    masks.insert(("t-1".to_owned(), "hero.png".to_owned()), vec![region.clone()]);
    attach_baseline_masks(&mut baselines, &masks);
    assert_eq!(baselines[0].masks, vec![region]);
    assert_eq!(baselines[1].masks, Vec::new());
  }
}
