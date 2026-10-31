//! The runner protocol (see `ferricheck_core::protocol`).

use std::collections::BTreeMap;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ferricheck_core::capture::{CaptureDirective, CaptureMode, CaptureState, Keep};
use ferricheck_core::protocol::{
  Artifact, ArtifactUpload, BrowserBuild, Capabilities, CheckSpec, ClaimRequest, ClaimResponse, EnvVar,
  HeartbeatRequest, HeartbeatResponse, Job, LiveStep, MAX_LABELS, MAX_LIVE_STEPS, Offer, PROTOCOL_VERSION,
  RegisterRequest, RegisterResponse, Requirements, ResourceSlots, RunReport, SESSION_PROTOCOL, Session, Slot,
  TUNNEL_PROTOCOL, Task, UploadTarget, valid_label,
};
use ferricheck_core::session::SessionEnd;
use ferricheck_core::tunnel::JobTunnel;
use ferricheck_core::{
  BrowserName, CheckConfig, CheckKind, ErrorCause, Isolation, JobKind, Resource, ScriptStyle, TlsOptions, TraceContext,
  Trigger,
};
use futures::StreamExt as _;
use rand::RngExt as _;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::api::checks::{EnvOverride, TRIAL_ENV};
use crate::api::types::required;
use crate::config::{MAX_CLAIM_WAIT, OFFER_TIMEOUT, RUNNER_LEASE, RUNNER_SESSION_TTL};
use crate::crypto::{hash_token, new_token};
use crate::engine::locations::{connected, unsupported};
use crate::engine::record::{RunInput, record_run};
use crate::error::{ApiError, ApiResult};
use crate::events::{publish, wake_location};
use crate::plans::Allowance;
use crate::state::AppState;
use crate::storage::{Storage, valid_artifact_name};

/// The largest artifact a job may keep. Uploads stream, so this bounds
/// storage, not memory.
pub const MAX_ARTIFACT: u64 = 512 * 1024 * 1024;
const MAX_JOBS_PER_CLAIM: u32 = 32;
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
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(mut steps): Json<Vec<LiveStep>>,
) -> ApiResult<StatusCode> {
  steps.truncate(MAX_LIVE_STEPS);
  sqlx::query!(
    "UPDATE jobs SET progress = $4 WHERE id = $1 AND status = 'leased' AND kind = 'trial'
       AND ((runner_id = $2 AND token_hash IS NULL) OR token_hash = $3)",
    job,
    caller.runner(),
    caller.token_hash(),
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
                    OR (r.previous_session_hash = $1 AND r.previous_session_expires_at > now()) AS "live!"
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
        )
      })
    } else {
      sqlx::query!(
        r#"SELECT r.id, r.location_id, l.org_id, r.paused_at IS NOT NULL OR r.drain_at IS NOT NULL AS "idle!",
                  l.deleted_at IS NOT NULL AS "location_deleted!", r.revoked_at IS NOT NULL AS "removed!"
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
        )
      })
    };
    let (runner, location, org, idle, location_deleted, removed, key_revoked, live) =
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

/// Who acts on a job: its token, or for a runner of the first protocol, the
/// runner token of the runner holding it.
pub enum Caller {
  Job(JobToken),
  Runner(RunnerAuth),
}

impl Caller {
  #[must_use]
  pub const fn runner(&self) -> Option<Uuid> {
    match self {
      Self::Runner(auth) => Some(auth.runner),
      Self::Job(_) => None,
    }
  }

  #[must_use]
  pub fn token_hash(&self) -> Option<&[u8]> {
    match self {
      Self::Job(token) => Some(&token.0),
      Self::Runner(_) => None,
    }
  }
}

impl FromRequestParts<AppState> for Caller {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    if is_job_token(bearer(parts)?) {
      Ok(Self::Job(JobToken::from_request_parts(parts, state).await?))
    } else {
      Ok(Self::Runner(RunnerAuth::from_request_parts(parts, state).await?))
    }
  }
}

fn count(n: usize) -> i32 {
  i32::try_from(n).unwrap_or(i32::MAX)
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
async fn advertise(
  state: &AppState,
  runner: RunnerAuth,
  version: &str,
  protocol: u32,
  capabilities: &Capabilities,
) -> ApiResult<Vec<String>> {
  let slots = capabilities.slots.cpu;
  let before = sqlx::query!(
    r#"UPDATE runners r SET last_seen_at = now(), goodbye_at = NULL, version = $2, capacity = $3, slots = $4,
                            in_flight = $5, ferridriver_version = $6, browsers = $7,
                            capabilities = jsonb_set($8, '{labels}', to_jsonb(m.labels)), protocol = $9
       FROM (SELECT ARRAY(SELECT DISTINCT label FROM unnest($10::text[] || coalesce(
                (SELECT k.labels FROM runners o JOIN location_keys k ON k.id = o.key_id WHERE o.id = $1),
                '{}')) AS label ORDER BY label) AS labels) m
       WHERE r.id = $1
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
  )
  .fetch_one(&state.db)
  .await?;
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
  Json(request): Json<ClaimRequest>,
) -> ApiResult<Json<ClaimResponse>> {
  supported(&state, &request.version)?;
  match &request.capabilities {
    Some(advertised) if request.protocol >= 2 => {
      validate(advertised)?;
      let capabilities = Capabilities {
        labels: advertise(&state, runner, &request.version, request.protocol, advertised).await?,
        ..advertised.clone()
      };
      let room = Room {
        cpu: if runner.idle {
          0
        } else {
          capabilities.free(Resource::Cpu).min(MAX_JOBS_PER_CLAIM)
        },
        browser: capabilities.free(Resource::Browser).min(MAX_JOBS_PER_CLAIM),
      };
      let taken = long_poll(&state, runner, room, request.wait_ms, |state| {
        take(state, runner, &capabilities, room, Hold::Offer)
      })
      .await?;
      let offers = taken
        .into_iter()
        .map(|job| Offer {
          id: job.id,
          token: job.token,
          requirements: job.requirements,
        })
        .collect();
      respond(&state, runner, Vec::new(), offers, Vec::new()).await
    },
    _ => claim_first_protocol(&state, runner, &request).await,
  }
}

/// A runner of the first protocol: it advertises nothing, so it is handed
/// whatever its location queues, leased at once, and renews those leases
/// by listing the jobs in its next claim.
async fn claim_first_protocol(
  state: &AppState,
  runner: RunnerAuth,
  request: &ClaimRequest,
) -> ApiResult<Json<ClaimResponse>> {
  let before = sqlx::query!(
    r#"UPDATE runners SET last_seen_at = now(), goodbye_at = NULL, version = $2, capacity = $3, slots = $4,
                          in_flight = $5, ferridriver_version = $6, browsers = $7, capabilities = NULL, protocol = 1
       WHERE id = $1
       RETURNING old.last_seen_at AS "previous?",
                 old.last_seen_at IS NULL OR old.last_seen_at <= now() - interval '2 minutes'
                   OR old.goodbye_at IS NOT NULL AS "reconnected!""#,
    runner.runner,
    request.version,
    i32::try_from(request.capacity).unwrap_or(i32::MAX),
    i32::try_from(request.slots).unwrap_or(i32::MAX),
    count(request.in_flight.len()),
    request.ferridriver.as_deref(),
    serde_json::to_value(&request.browsers).map_err(anyhow::Error::from)?,
  )
  .fetch_one(&state.db)
  .await?;
  if before.reconnected {
    connected(
      state,
      runner.runner,
      runner.org,
      runner.location,
      &request.version,
      before.previous,
    )
    .await?;
  }
  let cancelled = renew(state, runner, &request.in_flight).await?;
  let capacity = request.capacity.min(MAX_JOBS_PER_CLAIM);
  let anything = first_protocol_capabilities(capacity);
  let room = Room {
    cpu: capacity,
    browser: capacity,
  };
  let taken = long_poll(state, runner, room, request.wait_ms, |state| {
    take(state, runner, &anything, room, Hold::Lease)
  })
  .await?;
  let jobs = build_all(state, &taken.iter().map(|job| job.id).collect::<Vec<_>>()).await?;
  if !jobs.is_empty() {
    metrics::counter!("ferricheck_jobs_claimed_total").increment(jobs.len() as u64);
  }
  respond(state, runner, jobs, Vec::new(), cancelled).await
}

/// What a runner of the first protocol is taken to be: able to run every
/// kind of job on every browser, with no labels.
fn first_protocol_capabilities(capacity: u32) -> Capabilities {
  let slot = Slot {
    total: capacity,
    free: capacity,
  };
  Capabilities {
    kinds: JobKind::FIRST_PROTOCOL.to_vec(),
    browsers: BrowserName::ALL
      .into_iter()
      .map(|name| BrowserBuild {
        name,
        version: String::new(),
      })
      .collect(),
    browsers_probed: true,
    ferridriver: None,
    os: String::new(),
    arch: String::new(),
    slots: ResourceSlots {
      cpu: slot,
      browser: slot,
    },
    labels: Vec::new(),
    isolation: Isolation::Process,
    plain_scripts: false,
  }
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

/// Looks for work until some is found or the wait is up, parked on the
/// location's wakeups in between so an idle runner costs no queries.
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
  let waker = state.hub.waker(runner.location);
  loop {
    // Registered before looking, so a job queued between the look and the
    // wait still wakes us.
    let notified = waker.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let taken = take(state).await?;
    if !taken.is_empty() {
      return Ok(taken);
    }
    if tokio::time::timeout_at(deadline, notified).await.is_err() {
      return Ok(Vec::new());
    }
  }
}

/// The claim's answer, with how much work is still waiting at the
/// location, which the runner exposes for autoscaling.
async fn respond(
  state: &AppState,
  runner: RunnerAuth,
  jobs: Vec<Job>,
  offers: Vec<Offer>,
  cancelled: Vec<Uuid>,
) -> ApiResult<Json<ClaimResponse>> {
  let answer = sqlx::query!(
    r#"SELECT (SELECT count(*) FROM jobs
               WHERE location_id = $1 AND status = 'queued' AND scheduled_at <= now()
                 AND ($2::uuid IS NULL OR org_id = $2)) AS "queued!",
              r.paused_at IS NOT NULL AS "paused!", r.drain_at IS NOT NULL AS "drain!"
       FROM runners r WHERE r.id = $3"#,
    runner.location,
    runner.org,
    runner.runner,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(ClaimResponse {
    jobs,
    cancelled,
    queued: u32::try_from(answer.queued).unwrap_or(u32::MAX),
    offers,
    protocol: PROTOCOL_VERSION,
    paused: answer.paused,
    drain: answer.drain,
  }))
}

/// How a claimed job is held: offered to a runner that acknowledges it
/// when it starts, or leased at once to a runner of the first protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
  Offer,
  Lease,
}

struct Taken {
  id: Uuid,
  token: String,
  requirements: Requirements,
}

/// A job a claim took, as the claim's update returns it.
struct TakenRow {
  id: Uuid,
  kind: String,
  resource: String,
  browser: Option<String>,
  browsers: Vec<String>,
  labels: Vec<String>,
  isolation: String,
  hash: Vec<u8>,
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
/// organizations), then whichever must start soonest.
///
/// A job running customer code goes only to a runner isolating it as
/// strictly as its pool requires (a sandbox on every public pool), checked
/// against the pool as it stands as well as against the requirement the
/// job took from it when queued.
///
/// A location's cap on the jobs its runners hold (`location_room`) is read
/// without locking the location, so concurrent claims may pass it by one
/// claim's batch rather than queue behind each other.
///
/// Ranking reads every due job at the location the runner fits, so a
/// claim costs a sort over the location's due queue. Locking then walks a
/// window of the ranking a few times larger than the room and skips rows
/// another claim holds, so concurrent claims share the head of the queue
/// instead of colliding on it, and the lock step never joins the whole
/// backlog.
async fn take(
  state: &AppState,
  runner: RunnerAuth,
  capabilities: &Capabilities,
  room: Room,
  hold: Hold,
) -> ApiResult<Vec<Taken>> {
  let tokens: Vec<String> = (0..room.cpu).map(|_| new_token(JOB_TOKEN_PREFIX)).collect();
  let hashes: Vec<Vec<u8>> = tokens.iter().map(|token| hash_token(token)).collect();
  let (status, seconds) = match hold {
    Hold::Offer => ("offered", OFFER_TIMEOUT.as_secs_f64()),
    Hold::Lease => ("leased", RUNNER_LEASE.as_secs_f64()),
  };
  let kinds: Vec<&str> = capabilities.kinds.iter().map(|kind| kind.as_str()).collect();
  let browsers: Vec<&str> = capabilities.browsers.iter().map(|build| build.name.as_str()).collect();
  let window = i64::from(room.cpu) * 4 + 64;
  let rows = sqlx::query_as!(
    TakenRow,
    r#"WITH held AS (
         SELECT org_id, count(*) AS n FROM jobs
         WHERE location_id = $1 AND status IN ('offered', 'leased')
         GROUP BY org_id
       ),
       due AS (
         SELECT j.id, j.resource, j.priority, coalesce(j.deadline, j.scheduled_at) AS due_by,
                coalesce(h.n, 0) + row_number() OVER (
                  PARTITION BY j.org_id, j.priority ORDER BY coalesce(j.deadline, j.scheduled_at), j.id) AS turn
         FROM jobs j LEFT JOIN held h ON h.org_id = j.org_id
         WHERE j.location_id = $1 AND j.status = 'queued' AND j.scheduled_at <= now()
           AND (j.deadline IS NULL OR j.deadline > now())
           AND ($2::uuid IS NULL OR j.org_id = $2)
           -- A location limited to chosen projects is never offered another
           -- project's work, whatever queued it there.
           AND location_grants($1, j.project_id)
           AND job_matches(j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation, $4, $10, $11, $12, $13)
           AND pool_admits((SELECT l.isolation FROM locations l WHERE l.id = $1), j.kind, j.browser, $12)
           -- A paused location or runner, or a draining one, is offered nothing;
           -- the runner stays parked on the location's wakeups until resumed.
           AND NOT EXISTS (SELECT 1 FROM locations l WHERE l.id = $1
                           AND (l.paused_at IS NOT NULL OR l.deleted_at IS NOT NULL))
           AND NOT EXISTS (SELECT 1 FROM runners r WHERE r.id = $3 AND coalesce(r.paused_at, r.drain_at) IS NOT NULL)
       ),
       ranked AS (
         SELECT id, resource,
                row_number() OVER (ORDER BY priority DESC, turn, due_by, id) AS place,
                row_number() OVER (PARTITION BY resource ORDER BY priority DESC, turn, due_by, id) AS nth
         FROM due
       ),
       browser_jobs AS (
         SELECT j.id, r.place FROM ranked r JOIN jobs j ON j.id = r.id
         WHERE r.resource = 'browser' AND r.nth <= $14 AND j.status = 'queued'
         ORDER BY r.place LIMIT least($6, location_room($1, $5))
         FOR UPDATE OF j SKIP LOCKED
       ),
       cpu_jobs AS (
         SELECT j.id, r.place FROM ranked r JOIN jobs j ON j.id = r.id
         WHERE r.resource = 'cpu' AND r.nth <= $14 AND j.status = 'queued'
         ORDER BY r.place LIMIT location_room($1, $5)
         FOR UPDATE OF j SKIP LOCKED
       ),
       picked AS (
         SELECT id, row_number() OVER (ORDER BY place) AS n
         FROM (SELECT * FROM browser_jobs UNION ALL SELECT * FROM cpu_jobs) c
         ORDER BY place LIMIT location_room($1, $5)
       )
       UPDATE jobs j SET status = $7, runner_id = $3, lease_until = now() + make_interval(secs => $8),
                         leased_at = CASE WHEN $7 = 'leased' THEN now() END,
                         delivery = j.delivery + CASE WHEN $7 = 'leased' THEN 1 ELSE 0 END,
                         token_hash = CASE WHEN $7 = 'offered' THEN t.hash END,
                         tunnel_id = CASE WHEN $7 = 'leased' THEN job_tunnel(j) END
       FROM picked p JOIN unnest($9::bytea[]) WITH ORDINALITY AS t(hash, n) ON t.n = p.n
       WHERE j.id = p.id
       RETURNING j.id, j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation, t.hash AS "hash!""#,
    runner.location,
    runner.org,
    runner.runner,
    &kinds as &[&str],
    i64::from(room.cpu),
    i64::from(room.browser.min(room.cpu)),
    status,
    seconds,
    &hashes,
    &browsers as &[&str],
    &capabilities.labels,
    capabilities.isolation.as_str(),
    capabilities.slots.browser.total > 0,
    window,
  )
  .fetch_all(&state.db)
  .await?;
  let mut taken = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(at) = hashes.iter().position(|hash| *hash == row.hash) else {
      continue;
    };
    let id = row.id;
    taken.push(Taken {
      id,
      token: tokens[at].clone(),
      requirements: row.requirements()?,
    });
  }
  Ok(taken)
}

/// Renews the leases of the jobs the runner is running and passes on any
/// it must stop: at once when one already has, otherwise as soon as one is
/// taken away, within the wait. It also answers at once when an admin
/// pauses, resumes, drains or removes the runner, and hands a registered
/// runner its next session token once the current one is half spent.
async fn heartbeat(
  State(state): State<AppState>,
  runner: RunnerAuth,
  Json(request): Json<HeartbeatRequest>,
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
     WHERE id = $1 AND session_expires_at < now() + make_interval(secs => $3::float8 / 2) RETURNING id",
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
  Json(request): Json<RegisterRequest>,
) -> ApiResult<Json<RegisterResponse>> {
  let token = headers
    .get(header::AUTHORIZATION)
    .and_then(|v| v.to_str().ok())
    .and_then(|v| v.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| has_prefix(token, LOCATION_KEY_PREFIX))
    .ok_or(ApiError::Unauthenticated)?;
  if request.protocol < 3 {
    return Err(ApiError::Unprocessable(
      "registering needs runner protocol 3 or later".to_owned(),
    ));
  }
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
  // Shared, so a revocation waits for this registration and then reaches
  // the runner it made.
  let key = sqlx::query!(
    r#"SELECT k.id, k.location_id, l.org_id, k.revoked_at IS NOT NULL AS "revoked!",
              coalesce(k.expires_at <= now(), false) AS "expired!", l.deleted_at IS NOT NULL AS "location_deleted!"
       FROM location_keys k JOIN locations l ON l.id = k.location_id
       WHERE k.token_hash = $1
       FOR SHARE OF k"#,
    hash_token(token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  if let Some(reason) = unusable_key(key.location_deleted, key.revoked, key.expired) {
    return Err(ApiError::Gone(reason.to_owned()));
  }
  supported(&state, &request.version)?;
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
      "runner.updated",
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
      "runner.updated",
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
  runner_protocol: i16,
  runner_plain_scripts: bool,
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
              j.tunnel_id, t.name AS "tunnel_name?",
              coalesce((SELECT r.protocol FROM runners r WHERE r.id = j.runner_id), 1::smallint) AS "runner_protocol!",
              coalesce((SELECT (r.capabilities->>'plainScripts')::boolean FROM runners r WHERE r.id = j.runner_id),
                       false) AS "runner_plain_scripts!"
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
    let location_tls: TlsOptions = serde_json::from_value(row.location_tls.clone()).unwrap_or_default();
    match build_job(state, &row, &location_tls).await {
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
        job_id: Some(row.id),
        trigger: row.trigger.parse().unwrap_or(Trigger::Schedule),
        attempt: u16::try_from(row.attempt).unwrap_or(0),
        delivery: u16::try_from(row.delivery).unwrap_or(0),
        retry_of: row.retry_of,
        judged_location_id: row.judged_location_id,
        missed_deadline: false,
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
        project: Some(row.project_id),
        environment: id("environmentId"),
        variables: serde_json::from_value(payload["variables"].clone()).unwrap_or_default(),
        overrides: crate::api::checks::trial_env(state, payload)?,
        names: Vec::new(),
      };
      (Task::Check { spec: Box::new(spec) }, values)
    },
    JobKind::Session => {
      let session = row
        .browser_session_id
        .ok_or_else(|| anyhow::anyhow!("session job without a session"))?;
      // Sessions are hosted on a served browser with a replay since this
      // protocol; an older runner would host one without either.
      if u32::try_from(row.runner_protocol).unwrap_or(0) < SESSION_PROTOCOL {
        anyhow::bail!(
          "the runner that took it speaks runner protocol {}, older than the {SESSION_PROTOCOL} a browser session needs. {}",
          row.runner_protocol,
          crate::engine::locations::UPGRADE
        );
      }
      let task = crate::api::sessions::task(state, session).await?;
      (Task::Session(task), Values::default())
    },
    JobKind::Recording => anyhow::bail!("recordings are queued as sessions"),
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

/// The tunnel the job's traffic leaves through, when it names one the
/// runner can use.
fn tunnel_for(row: &Claimed) -> anyhow::Result<Option<JobTunnel>> {
  let Some(id) = row.tunnel_id else {
    return Ok(None);
  };
  let name = row
    .tunnel_name
    .clone()
    .ok_or_else(|| anyhow::anyhow!("the tunnel it names was deleted or closed"))?;
  if u32::try_from(row.runner_protocol).unwrap_or(0) < TUNNEL_PROTOCOL {
    anyhow::bail!(
      "it goes through the tunnel {name}, and the runner that took it speaks runner protocol {}, older than the {TUNNEL_PROTOCOL} a job through a tunnel needs. {}",
      row.runner_protocol,
      crate::engine::locations::UPGRADE
    );
  }
  Ok(Some(JobTunnel { id, name }))
}

/// A plain script a runner from before plain scripts would run as a test
/// file, and fail as one that declares no tests: such a check is not handed
/// to it, and a recording it hosts writes a test file, as it always did.
async fn styled_for(state: &AppState, row: &Claimed, task: &mut Task) -> anyhow::Result<()> {
  if row.runner_plain_scripts {
    return Ok(());
  }
  match task {
    Task::Check { spec } => {
      if let CheckConfig::Browser(config) = &spec.config
        && config.style == ScriptStyle::Script
      {
        anyhow::bail!("it is a plain script, and the runner that took it is too old to run one; upgrade it");
      }
    },
    Task::Session(session) if session.recorder && session.style == ScriptStyle::Script => {
      session.style = ScriptStyle::Test;
      sqlx::query!(
        "UPDATE browser_sessions SET script_style = 'test' WHERE id = $1",
        session.session_id
      )
      .execute(&state.db)
      .await?;
    },
    _ => {},
  }
  Ok(())
}

async fn build_job(state: &AppState, row: &Claimed, location_tls: &TlsOptions) -> anyhow::Result<Job> {
  let kind: JobKind = row.kind.parse()?;
  let tunnel = tunnel_for(row)?;
  let (mut task, values) = task_for(state, kind, row).await?;
  styled_for(state, row, &mut task).await?;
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
    Task::Check { spec } => crate::api::browser_files::for_job(state, values.project, &spec.config).await?,
    _ => Vec::new(),
  };
  let env = values_for(state, row.org_id, &task, values).await?;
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
  })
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
  capture
    .map(|directive| CaptureDirective {
      trace: trace_allowed.clamp(directive.trace),
      video: video_allowed.clamp(directive.video),
      ..directive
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
  /// The names a suite run asked for: its code is not a definition the
  /// control plane can read for mentions.
  names: Vec<String>,
}

/// Only the secrets and variables the definition mentions by name: a runner
/// never holds more of an organization's secrets than the job in hand
/// needs. Each name comes from the most specific place that defines it: a
/// test's own values, the check's variables, its environment, its project,
/// the organization.
async fn values_for(state: &AppState, org: Uuid, task: &Task, values: Values) -> anyhow::Result<Vec<EnvVar>> {
  if let Task::Suite(_) = task {
    return named_values(state, org, values).await;
  }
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

/// Exactly the secrets and variables a suite run named, each from the most
/// specific place that defines it. A name the runner reserves never goes,
/// whatever was saved before it was reserved.
async fn named_values(state: &AppState, org: Uuid, values: Values) -> anyhow::Result<Vec<EnvVar>> {
  if values.names.is_empty() {
    return Ok(Vec::new());
  }
  let mut env = Vec::new();
  for row in crate::api::variables::resolve(&state.db, org, values.project, values.environment).await? {
    if !values.names.contains(&row.name) || ferricheck_core::protocol::reserved_env_name(&row.name) {
      continue;
    }
    let value = match (row.value, row.ciphertext) {
      (Some(value), _) => value,
      (None, Some(sealed)) => String::from_utf8(state.crypto.open(&sealed)?)?,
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
  suite_unit_id: Option<Uuid>,
  suite_run_id: Option<Uuid>,
  location_id: Uuid,
  runner_id: Option<Uuid>,
  kind: String,
  trigger: String,
  attempt: i16,
  delivery: i16,
  draft_id: Option<Uuid>,
  retry_of: Option<Uuid>,
  judged_location_id: Option<Uuid>,
  browser_session_id: Option<Uuid>,
}

async fn leased_job(state: &AppState, caller: &Caller, job: Uuid) -> ApiResult<LeasedJob> {
  sqlx::query_as!(
    LeasedJob,
    r#"SELECT j.org_id, j.check_id, j.suite_unit_id,
              (SELECT u.suite_run_id FROM suite_units u WHERE u.id = j.suite_unit_id) AS suite_run_id,
              j.location_id, j.runner_id, j.kind, j.trigger, j.attempt, j.delivery, j.draft_id, j.retry_of,
              j.judged_location_id, j.browser_session_id
       FROM jobs j
       WHERE j.id = $1 AND j.status = 'leased'
         AND ((j.runner_id = $2 AND j.token_hash IS NULL) OR j.token_hash = $3)"#,
    job,
    caller.runner(),
    caller.token_hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Conflict("the job is not leased to this caller".to_owned()))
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
  let limit = crate::api::data::effective(&state.db, org)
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
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(upload): Json<ArtifactUpload>,
) -> ApiResult<Json<UploadTarget>> {
  if !valid_artifact_name(&upload.name) {
    return Err(ApiError::BadRequest("invalid artifact name".to_owned()));
  }
  let leased = leased_job(&state, &caller, job).await?;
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
  caller: Caller,
  Path(path): Path<(Uuid, String)>,
  headers: HeaderMap,
  body: Body,
) -> ApiResult<Json<Artifact>> {
  let (job, name) = path;
  if !valid_artifact_name(&name) {
    return Err(ApiError::BadRequest("invalid artifact name".to_owned()));
  }
  let leased = leased_job(&state, &caller, job).await?;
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
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(mut report): Json<RunReport>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, &caller, job).await?;
  // Artifacts must be ones this job uploaded.
  let prefix = leased.artifact_key(job, "");
  if report.artifacts.iter().any(|a| !a.key.starts_with(&prefix)) {
    return Err(ApiError::BadRequest("artifact from another job".to_owned()));
  }
  settle_artifacts(&state, leased.org_id, &mut report).await?;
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
          runner_id: leased.runner_id,
          job_id: Some(job),
          trigger: leased.trigger.parse().unwrap_or(Trigger::Schedule),
          attempt: u16::try_from(leased.attempt).unwrap_or(0),
          delivery: u16::try_from(leased.delivery).unwrap_or(0),
          retry_of: leased.retry_of,
          judged_location_id: leased.judged_location_id,
          missed_deadline: false,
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
    JobKind::Session | JobKind::Recording => {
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
    JobKind::Trial => {
      let mut tx = state.db.begin().await?;
      let project = sqlx::query_scalar!(
        r#"UPDATE jobs SET status = 'done', lease_until = NULL, result = $2, payload = payload - $3::text WHERE id = $1
           RETURNING project_id"#,
        job,
        serde_json::to_value(&report).map_err(anyhow::Error::from)?,
        TRIAL_ENV,
      )
      .fetch_one(&mut *tx)
      .await?;
      publish(
        &mut *tx,
        leased.org_id,
        Some(project),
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

/// The tree a suite unit runs in.
async fn suite_manifest(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
) -> ApiResult<axum::response::Response> {
  let leased = leased_job(&state, &caller, job).await?;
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
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(outcome): Json<ferricheck_core::suite::ListingOutcome>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, &caller, job).await?;
  if leased.kind != JobKind::Listing.as_str() {
    return Err(ApiError::BadRequest("this job lists no suite".to_owned()));
  }
  crate::api::suite_listings::finish(&state, leased.org_id, job, &outcome).await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The blobs a worker lacks, as one pack, in the order asked: a suite's
/// files, a job's baselines. Any blob of the job's organization may be
/// asked for: a digest is its content's, so naming one means already
/// knowing what it holds.
async fn suite_blobs(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(request): Json<ferricheck_core::suite::BlobRequest>,
) -> ApiResult<axum::response::Response> {
  let leased = leased_job(&state, &caller, job).await?;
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
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(batch): Json<ferricheck_core::suite::EventBatch>,
) -> ApiResult<Json<ferricheck_core::suite::EventAck>> {
  let leased = leased_job(&state, &caller, job).await?;
  let unit = leased.unit(job)?;
  Ok(Json(crate::engine::suites::ingest(&state, unit, batch).await?))
}

/// How a suite unit ended.
async fn suite_outcome(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(outcome): Json<ferricheck_core::suite::UnitOutcome>,
) -> ApiResult<StatusCode> {
  let leased = leased_job(&state, &caller, job).await?;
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
  caller: Caller,
  Path(job): Path<Uuid>,
  axum::extract::Query(query): axum::extract::Query<BaselineQuery>,
) -> ApiResult<Json<ferricheck_core::visual::BaselineSet>> {
  let leased = leased_job(&state, &caller, job).await?;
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
  let baselines =
    crate::engine::visual::baselines(&mut conn, &tests, &browser, platform, &branch, &default_branch).await?;
  Ok(Json(ferricheck_core::visual::BaselineSet { baselines }))
}

/// Which of a job's images the organization lacks.
async fn job_missing_blobs(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(request): Json<ferricheck_core::suite::BlobRequest>,
) -> ApiResult<Json<crate::api::blobs::MissingBlobs>> {
  let leased = leased_job(&state, &caller, job).await?;
  Ok(Json(crate::api::blobs::MissingBlobs {
    missing: crate::api::blobs::missing(&state, leased.org_id, request.digests).await?,
  }))
}

/// A job's images as a pack, kept by digest in its organization's blobs.
async fn job_upload_blobs(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  body: Body,
) -> ApiResult<Json<crate::api::blobs::UploadedBlobs>> {
  let leased = leased_job(&state, &caller, job).await?;
  Ok(Json(
    crate::api::blobs::receive_pack(&state, leased.org_id, body).await?,
  ))
}

#[cfg(test)]
mod tests {
  use super::{is_job_token, mentions};

  #[test]
  fn secret_names_match_whole_identifiers() {
    assert!(mentions(r#"{"url":"https://x/{{TOKEN}}"}"#, "TOKEN"));
    assert!(mentions("process.env.TOKEN)", "TOKEN"));
    assert!(!mentions("process.env.API_TOKEN_2", "TOKEN"));
    assert!(!mentions("TOKENS", "TOKEN"));
  }

  #[test]
  fn job_tokens_are_told_apart_by_prefix() {
    assert!(is_job_token("fcj_abc"));
    assert!(!is_job_token("fcr_abc"));
    assert!(!is_job_token("fcjabc"));
  }
}
