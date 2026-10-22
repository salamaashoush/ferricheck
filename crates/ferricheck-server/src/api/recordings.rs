//! Recording a browser check by hand. A recording is a job a runner at the
//! chosen location claims: it opens the page in a headless browser and
//! connects back with a socket of its own. The person's socket meets it on
//! the replica holding the runner's (see `crate::relay`); the runner
//! reports the spec when the recording ends.

use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ferricheck_core::Viewport;
use ferricheck_core::recording::{
  RecordTask, RecorderCommand, RecorderUpdate, RecordingEnd, RecordingOutcome, RunnerEvent,
};
use futures::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message as Upstream;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::runner::Caller;
use crate::api::types::{Cursor, Page};
use crate::auth::{Actor, OrgAccess};
use crate::crypto::Crypto;
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::{publish, wake_location};
use crate::relay::Session;
use crate::state::AppState;

/// Recordings an organization may have open at once; each holds a browser
/// on a runner.
const MAX_ACTIVE: i64 = 5;
/// How often an idle socket is pinged, inside the idle limits of the load
/// balancers between it and its peer.
const PING: Duration = Duration::from_secs(20);
/// How long a token for another replica's socket is good for.
const RELAY_TOKEN_TTL: i64 = 60;
const RELAY_TOKEN_HEADER: &str = "x-ferricheck-relay";
/// The largest spec a runner may report.
const MAX_SPEC: usize = 512 * 1024;
const ACTIVE: [&str; 3] = ["queued", "starting", "recording"];
/// The largest message a person's socket takes: a command, with room for
/// pasted text.
const MAX_COMMAND: usize = 64 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_recording))
    .routes(routes!(stop))
    .routes(routes!(cancel))
}

/// The person's socket, kept out of the request timeout and compression the
/// other API routes go through.
pub fn sockets() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(socket))
}

/// The runner's socket and the one replicas open to each other.
pub fn streams() -> Router<AppState> {
  Router::new()
    .route("/runner/v1/recordings/{job}/socket", axum::routing::get(runner_socket))
    .route(
      "/internal/v1/recordings/{id}/socket",
      axum::routing::get(internal_socket),
    )
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
  pub id: Uuid,
  pub project_id: Uuid,
  pub location_id: Uuid,
  pub url: String,
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  /// `queued`, `starting`, `recording`, `finished`, `failed`, `cancelled`.
  pub status: String,
  /// Why it ended: `stopped`, `time_limit`, `idle`, `error`, `cancelled`,
  /// `runner_lost` or `no_runner`.
  pub ended_reason: Option<String>,
  pub error: Option<String>,
  /// The recorded test, once it finished.
  pub spec: Option<String>,
  /// ferridriver's recorded actions, once it finished.
  #[schema(value_type = Vec<Object>)]
  pub actions: serde_json::Value,
  pub max_seconds: i32,
  pub idle_seconds: i32,
  /// The person asked it to stop; the runner is producing the spec.
  pub stop_requested: bool,
  pub created_at: DateTime<Utc>,
  pub started_at: Option<DateTime<Utc>>,
  pub ended_at: Option<DateTime<Utc>>,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  location_id: Uuid,
  url: String,
  device: Option<String>,
  viewport: Option<serde_json::Value>,
  status: String,
  ended_reason: Option<String>,
  error: Option<String>,
  spec: Option<String>,
  actions: serde_json::Value,
  max_seconds: i32,
  idle_seconds: i32,
  stop_requested_at: Option<DateTime<Utc>>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  ended_at: Option<DateTime<Utc>>,
}

impl From<Row> for Recording {
  fn from(row: Row) -> Self {
    Self {
      id: row.id,
      project_id: row.project_id,
      location_id: row.location_id,
      url: row.url,
      device: row.device,
      viewport: row.viewport.and_then(|value| serde_json::from_value(value).ok()),
      status: row.status,
      ended_reason: row.ended_reason,
      error: row.error,
      spec: row.spec,
      actions: row.actions,
      max_seconds: row.max_seconds,
      idle_seconds: row.idle_seconds,
      stop_requested: row.stop_requested_at.is_some(),
      created_at: row.created_at,
      started_at: row.started_at,
      ended_at: row.ended_at,
    }
  }
}

async fn load(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Recording> {
  let row = sqlx::query_as!(
    Row,
    "SELECT id, project_id, location_id, url, device, viewport, status, ended_reason, error, spec, actions,
            max_seconds, idle_seconds, stop_requested_at, created_at, started_at, ended_at
     FROM recordings WHERE id = $1 AND org_id = $2 AND ($3::uuid[] IS NULL OR project_id = ANY($3))",
    id,
    access.org_id,
    access.visible(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("recording"))?;
  Ok(row.into())
}

/// Recent recordings, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/recordings", tag = "recordings", params(("org" = String, Path), Cursor),
  responses((status = 200, body = Page<Recording>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<Recording>>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    "SELECT id, project_id, location_id, url, device, viewport, status, ended_reason, error, spec, actions,
            max_seconds, idle_seconds, stop_requested_at, created_at, started_at, ended_at
     FROM recordings WHERE org_id = $1 AND id < $2 AND ($4::uuid[] IS NULL OR project_id = ANY($4))
     ORDER BY id DESC LIMIT $3",
    access.org_id,
    cursor.before(),
    limit + 1,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  let rows: Vec<Recording> = rows.into_iter().map(Recording::from).collect();
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/recordings/{id}", tag = "recordings",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording)))]
async fn get_recording(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, id) = path;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecordingInput {
  /// Where the check will live; the recording belongs to it.
  pub project_id: Uuid,
  /// Where the browser runs: a location with a runner online.
  pub location_id: Uuid,
  /// The page the recording opens on.
  pub url: String,
  /// A device from the editor's device list, whose viewport and user agent
  /// the browser takes.
  #[serde(default)]
  pub device: Option<String>,
  /// The viewport, overriding the device's.
  #[serde(default)]
  pub viewport: Option<Viewport>,
}

/// The starting URL and the device, checked.
fn validate(input: &RecordingInput) -> ApiResult<(url::Url, Option<String>)> {
  let url = url::Url::parse(input.url.trim()).map_err(|e| ApiError::invalid("url", format!("invalid URL: {e}")))?;
  if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
    return Err(ApiError::invalid("url", "the URL must be http or https"));
  }
  let device = input
    .device
    .as_deref()
    .map(str::trim)
    .filter(|device| !device.is_empty());
  if let Some(device) = device
    && !crate::api::editor::is_device(device)
  {
    return Err(ApiError::invalid("device", format!("no device is called {device}")));
  }
  if let Some(viewport) = input.viewport
    && !((200..=4000).contains(&viewport.width) && (200..=4000).contains(&viewport.height))
  {
    return Err(ApiError::invalid(
      "viewport",
      "the viewport must be between 200 and 4000 pixels each way",
    ));
  }
  Ok((url, device.map(str::to_owned)))
}

/// Starts a recording: a runner at the location opens the page, and the
/// recording's socket shows it and takes input.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/recordings", tag = "recordings", params(("org" = String, Path)),
  request_body = RecordingInput, responses((status = 201, body = Recording)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RecordingInput>,
) -> ApiResult<(StatusCode, Json<Recording>)> {
  access.write_in(input.project_id, "project")?;
  let (url, device) = validate(&input)?;
  let device = device.as_deref();
  let mut tx = state.db.begin().await?;
  // Serializes concurrent creates in one organization, so the limit holds.
  sqlx::query!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let usable = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2)
          AND EXISTS (SELECT 1 FROM locations WHERE id = $3 AND id <> $4 AND (org_id IS NULL OR org_id = $2)) AS "ok!""#,
    input.project_id,
    access.org_id,
    input.location_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_one(&mut *tx)
  .await?;
  if !usable {
    return Err(ApiError::Unprocessable("unknown project or location".to_owned()));
  }
  let active = sqlx::query_scalar!(
    r#"SELECT count(*) AS "count!" FROM recordings WHERE org_id = $1 AND status = ANY($2)"#,
    access.org_id,
    &ACTIVE.map(str::to_owned),
  )
  .fetch_one(&mut *tx)
  .await?;
  if active >= MAX_ACTIVE {
    return Err(ApiError::Conflict(format!(
      "at most {MAX_ACTIVE} recordings can be open at once; stop one first"
    )));
  }
  let max_seconds = i32::try_from(state.config.recording_max_minutes.max(1).saturating_mul(60)).unwrap_or(i32::MAX);
  let idle_seconds = i32::try_from(state.config.recording_idle_seconds.max(10)).unwrap_or(i32::MAX);
  let row = sqlx::query_as!(
    Row,
    "INSERT INTO recordings (org_id, project_id, location_id, url, device, viewport, max_seconds, idle_seconds, created_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     RETURNING id, project_id, location_id, url, device, viewport, status, ended_reason, error, spec, actions,
               max_seconds, idle_seconds, stop_requested_at, created_at, started_at, ended_at",
    access.org_id,
    input.project_id,
    input.location_id,
    url.as_str(),
    device,
    input
      .viewport
      .map(|viewport| json!({ "width": viewport.width, "height": viewport.height })),
    max_seconds,
    idle_seconds,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO jobs (org_id, location_id, kind, trigger, payload, recording_id, created_by)
     VALUES ($1, $2, 'recording', 'manual', $3, $4, $5)",
    access.org_id,
    input.location_id,
    json!({ "projectId": input.project_id }),
    row.id,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  wake_location(&mut *tx, input.location_id).await?;
  publish(
    &mut *tx,
    access.org_id,
    "recording.updated",
    json!({ "recordingId": row.id, "status": row.status }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "recording.created",
    row.id,
    json!({ "url": row.url, "locationId": input.location_id, "device": device }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(row.into())))
}

/// The project a recording belongs to and its status, for a change to it.
async fn writable(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<(Uuid, String)> {
  let row = sqlx::query!(
    "SELECT project_id, status FROM recordings WHERE id = $1 AND org_id = $2",
    id,
    access.org_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("recording"))?;
  access.write_in(row.project_id, "recording")?;
  Ok((row.project_id, row.status))
}

/// Ends a recording and keeps what it recorded: the runner stops the
/// recorder and reports the spec, which the recording then holds. One no
/// runner has started yet is cancelled instead.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/recordings/{id}/stop", tag = "recordings",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording), (status = 409)))]
async fn stop(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, id) = path;
  let (_, status) = writable(&state, &access, id).await?;
  if status == "queued" {
    return cancel_recording(&state, &access, id).await;
  }
  let mut tx = state.db.begin().await?;
  let stopped = sqlx::query_scalar!(
    "UPDATE recordings SET stop_requested_at = coalesce(stop_requested_at, now())
     WHERE id = $1 AND status IN ('starting', 'recording') RETURNING status",
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::Conflict(format!("the recording has already ended ({status})")))?;
  publish(
    &mut *tx,
    access.org_id,
    "recording.updated",
    json!({ "recordingId": id, "status": stopped, "stopRequested": true }),
  )
  .await?;
  audit::record(&mut *tx, &access, "recording.stopped", id, json!({})).await?;
  tx.commit().await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Ends a recording and keeps nothing.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/recordings/{id}/cancel", tag = "recordings",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording), (status = 409)))]
async fn cancel(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, id) = path;
  writable(&state, &access, id).await?;
  cancel_recording(&state, &access, id).await
}

async fn cancel_recording(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Json<Recording>> {
  let mut tx = state.db.begin().await?;
  let ended = end(&mut tx, id, RecordingEnd::Cancelled, None).await?;
  if !ended {
    return Err(ApiError::Conflict("the recording has already ended".to_owned()));
  }
  publish(
    &mut *tx,
    access.org_id,
    "recording.updated",
    json!({ "recordingId": id, "status": "cancelled" }),
  )
  .await?;
  audit::record(&mut *tx, access, "recording.cancelled", id, json!({})).await?;
  tx.commit().await?;
  Ok(Json(load(state, access, id).await?))
}

/// The status a recording takes when it ends this way.
const fn status_for(end: RecordingEnd) -> &'static str {
  match end {
    RecordingEnd::Stopped | RecordingEnd::TimeLimit | RecordingEnd::Idle => "finished",
    RecordingEnd::Cancelled => "cancelled",
    RecordingEnd::Error | RecordingEnd::RunnerLost | RecordingEnd::NoRunner => "failed",
  }
}

/// Ends a recording still open, and its job with it; `false` when it had
/// already ended. The caller publishes the change.
pub(crate) async fn end(
  tx: &mut sqlx::PgConnection,
  id: Uuid,
  end: RecordingEnd,
  error: Option<&str>,
) -> sqlx::Result<bool> {
  let ended = sqlx::query_scalar!(
    "UPDATE recordings SET status = $2, ended_reason = $3, error = $4, ended_at = now(),
            relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND status = ANY($5) RETURNING id",
    id,
    status_for(end),
    end.as_str(),
    error,
    &ACTIVE.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?
  .is_some();
  // A leased job the runner no longer finds renewed is one it stops.
  sqlx::query!(
    "UPDATE jobs SET status = 'cancelled', lease_until = NULL
     WHERE recording_id = $1 AND status IN ('queued', 'offered', 'leased')",
    id,
  )
  .execute(&mut *tx)
  .await?;
  Ok(ended)
}

/// Ends recordings the control plane gave up on, telling whoever watches.
pub(crate) async fn end_all(state: &AppState, ended: &[(Uuid, RecordingEnd, &str)]) -> anyhow::Result<()> {
  for (id, how, error) in ended {
    let mut tx = state.db.begin().await?;
    if end(&mut tx, *id, *how, Some(error)).await?
      && let Some(org) = sqlx::query_scalar!("SELECT org_id FROM recordings WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
    {
      publish(
        &mut *tx,
        org,
        "recording.updated",
        json!({ "recordingId": id, "status": status_for(*how) }),
      )
      .await?;
    }
    tx.commit().await?;
  }
  Ok(())
}

/// What a runner that claimed a recording's job is to do. Marks the
/// recording as starting.
pub(crate) async fn task(state: &AppState, recording: Uuid) -> anyhow::Result<RecordTask> {
  let row = sqlx::query!(
    "UPDATE recordings SET status = 'starting' WHERE id = $1 AND status IN ('queued', 'starting')
     RETURNING org_id, url, device, viewport, max_seconds, idle_seconds",
    recording,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| anyhow::anyhow!("the recording has ended"))?;
  publish(
    &state.db,
    row.org_id,
    "recording.updated",
    json!({ "recordingId": recording, "status": "starting" }),
  )
  .await?;
  let device = row.device.as_deref().and_then(crate::api::editor::device);
  let viewport = row
    .viewport
    .and_then(|value| serde_json::from_value::<Viewport>(value).ok())
    .or_else(|| {
      device.map(|device| Viewport {
        width: device.viewport.width,
        height: device.viewport.height,
      })
    });
  let host = url::Url::parse(&row.url)
    .ok()
    .and_then(|url| url.host_str().map(str::to_owned))
    .unwrap_or_else(|| "page".to_owned());
  Ok(RecordTask {
    recording_id: recording,
    url: row.url,
    title: format!("recorded on {host}"),
    viewport,
    user_agent: device
      .map(|device| device.user_agent.clone())
      .filter(|agent| !agent.is_empty()),
    max_seconds: u32::try_from(row.max_seconds).unwrap_or(900),
    idle_seconds: u32::try_from(row.idle_seconds).unwrap_or(300),
  })
}

// ── the runner's side ──

/// The recording behind a job leased to the caller.
async fn leased_recording(state: &AppState, caller: &Caller, job: Uuid) -> ApiResult<(Uuid, Uuid)> {
  let row = sqlx::query!(
    r#"SELECT j.org_id, j.recording_id AS "recording_id!" FROM jobs j
       WHERE j.id = $1 AND ((j.runner_id = $2 AND j.token_hash IS NULL) OR j.token_hash = $3)
         AND j.status = 'leased' AND j.kind = 'recording'
         AND j.recording_id IS NOT NULL"#,
    job,
    caller.runner(),
    caller.token_hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Conflict(
    "the recording's job is not leased to this runner".to_owned(),
  ))?;
  Ok((row.org_id, row.recording_id))
}

/// How the recording ended, with its spec. Ends the job too.
pub async fn finish(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  Json(outcome): Json<RecordingOutcome>,
) -> ApiResult<StatusCode> {
  let (org, recording) = leased_recording(&state, &caller, job).await?;
  if outcome.spec.as_ref().is_some_and(|spec| spec.len() > MAX_SPEC) {
    return Err(ApiError::BadRequest("the spec is too large".to_owned()));
  }
  let keeps = outcome.end.keeps_spec();
  let mut tx = state.db.begin().await?;
  let status = sqlx::query_scalar!(
    "UPDATE recordings SET status = $2, ended_reason = $3, error = $4, spec = $5, actions = $6, ended_at = now(),
            relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND status = ANY($7) RETURNING status",
    recording,
    status_for(outcome.end),
    outcome.end.as_str(),
    outcome.error.as_deref(),
    outcome.spec.as_deref().filter(|_| keeps),
    serde_json::Value::Array(if keeps { outcome.actions } else { Vec::new() }),
    &ACTIVE.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?;
  sqlx::query!("UPDATE jobs SET status = 'done', lease_until = NULL WHERE id = $1", job)
    .execute(&mut *tx)
    .await?;
  if let Some(status) = status {
    publish(
      &mut *tx,
      org,
      "recording.updated",
      json!({ "recordingId": recording, "status": status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The runner's socket: frames and recorded steps up, commands down. The
/// replica it lands on holds the recording's session and says so on the
/// row, so the person's socket can find it.
async fn runner_socket(
  State(state): State<AppState>,
  caller: Caller,
  Path(job): Path<Uuid>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (org, recording) = leased_recording(&state, &caller, job).await?;
  Ok(
    upgrade
      .max_message_size(16 * 1024 * 1024)
      .on_upgrade(move |socket| async move {
        if let Err(error) = serve_runner(&state, org, recording, socket).await {
          tracing::warn!(%recording, error = %format!("{error:#}"), "recording relay failed");
        }
      }),
  )
}

async fn serve_runner(state: &AppState, org: Uuid, recording: Uuid, socket: WebSocket) -> anyhow::Result<()> {
  let mut events = state.hub.subscribe();
  let (session, commands) = state.relay.open(recording);
  match hold(state, org, recording).await? {
    None => {
      session.command(RecorderCommand::Cancel).await;
    },
    Some(true) => {
      session.command(RecorderCommand::Stop).await;
    },
    Some(false) => {},
  }
  let (sink, mut stream) = socket.split();
  let writer = tokio::spawn(command_runner(sink, commands, session.ended.clone()));
  loop {
    tokio::select! {
      message = stream.next() => match message {
        Some(Ok(Message::Binary(frame))) => session.frame(frame),
        Some(Ok(Message::Text(text))) => match serde_json::from_str::<RunnerEvent>(&text) {
          Ok(event) => session.runner_event(event),
          Err(error) => tracing::debug!(%error, "unreadable message from a runner"),
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        Some(Ok(_)) => {},
      },
      event = events.recv() => {
        if let Some(command) = event.ok().and_then(|event| control(&event, recording)) {
          session.command(command).await;
        }
      },
      () = session.ended.cancelled() => break,
      () = state.shutdown.cancelled() => break,
    }
  }
  state.relay.close(&session);
  writer.abort();
  // The runner came back on this replica, and the row names it already.
  if state.relay.get(recording).is_some() {
    return Ok(());
  }
  release(state, org, recording).await
}

/// Names this replica as the recording's relay, so viewers find it. `None`
/// when the recording has ended, else whether a stop was already asked for.
async fn hold(state: &AppState, org: Uuid, recording: Uuid) -> anyhow::Result<Option<bool>> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "UPDATE recordings SET relay_replica = $2, relay_url = $3, status = 'recording',
            started_at = coalesce(started_at, now())
     WHERE id = $1 AND status IN ('starting', 'recording')
     RETURNING stop_requested_at",
    recording,
    state.relay.replica,
    state.config.internal_url.as_ref().map(url::Url::as_str),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if row.is_some() {
    publish(
      &mut *tx,
      org,
      "recording.updated",
      json!({ "recordingId": recording, "status": "recording" }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(row.map(|row| row.stop_requested_at.is_some()))
}

/// Stops naming this replica as the relay, unless another took over.
async fn release(state: &AppState, org: Uuid, recording: Uuid) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let left = sqlx::query!(
    "UPDATE recordings SET relay_replica = NULL, relay_url = NULL WHERE id = $1 AND relay_replica = $2 RETURNING status",
    recording,
    state.relay.replica,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(left) = left {
    publish(
      &mut *tx,
      org,
      "recording.updated",
      json!({ "recordingId": recording, "status": left.status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// Sends the runner its commands, and a ping when there are none.
async fn command_runner(
  mut sink: futures::stream::SplitSink<WebSocket, Message>,
  mut commands: tokio::sync::mpsc::Receiver<RecorderCommand>,
  ended: tokio_util::sync::CancellationToken,
) {
  let mut ping = tokio::time::interval(PING);
  loop {
    let message = tokio::select! {
      command = commands.recv() => match command {
        Some(command) => Message::Text(serde_json::to_string(&command).unwrap_or_default().into()),
        None => break,
      },
      _ = ping.tick() => Message::Ping(bytes::Bytes::new()),
      () = ended.cancelled() => break,
    };
    if sink.send(message).await.is_err() {
      break;
    }
  }
  let _ = sink.close().await;
}

/// What a change to the recording asks of its runner: to stop when the
/// person asked for the spec, to give up when it was cancelled.
fn control(event: &crate::events::Event, recording: Uuid) -> Option<RecorderCommand> {
  if !names(event, recording) {
    return None;
  }
  match event.data["status"].as_str() {
    Some("cancelled" | "failed") => Some(RecorderCommand::Cancel),
    _ if event.data["stopRequested"] == true => Some(RecorderCommand::Stop),
    _ => None,
  }
}

fn names(event: &crate::events::Event, recording: Uuid) -> bool {
  event.kind == "recording.updated" && event.data["recordingId"].as_str() == Some(recording.to_string().as_str())
}

// ── the person's side ──

/// The recording's live view: binary messages are screencast frames (an
/// 8-byte header holding the viewport's width and height as big-endian
/// `u32`s, then a JPEG), text messages are `RecorderUpdate`s. Send
/// `RecorderCommand`s as text to drive the page.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/recordings/{id}/socket", tag = "recordings",
  params(("org" = String, Path), ("id" = Uuid, Path)),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn socket(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, id) = path;
  // A browser sends cookies with a cross-site WebSocket too, and the
  // handshake is a GET, which the cookie check lets through.
  if matches!(access.actor, Actor::User { .. }) {
    let origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
    if origin != Some(state.config.public_origin().as_str()) {
      return Err(ApiError::Forbidden("cross-origin request refused"));
    }
  }
  writable(&state, &access, id).await?;
  Ok(
    upgrade
      .max_message_size(MAX_COMMAND)
      .on_upgrade(move |socket| serve_client(state, id, socket)),
  )
}

/// Where a person's socket finds the recording's session.
enum Hub {
  Ended,
  Here(std::sync::Arc<Session>),
  There(url::Url),
  /// Held by a replica with no internal address to reach it by.
  Unreachable,
  Waiting,
}

async fn hub(state: &AppState, recording: Uuid) -> Hub {
  let row = sqlx::query!(
    "SELECT status, relay_replica, relay_url FROM recordings WHERE id = $1",
    recording
  )
  .fetch_optional(&state.db)
  .await;
  let row = match row {
    Ok(Some(row)) => row,
    Ok(None) => return Hub::Ended,
    // The next look decides; a database hiccup ends nothing.
    Err(_) => return Hub::Waiting,
  };
  if !ACTIVE.contains(&row.status.as_str()) {
    return Hub::Ended;
  }
  match (row.relay_replica, row.relay_url) {
    (Some(replica), _) if replica == state.relay.replica => state.relay.get(recording).map_or(Hub::Waiting, Hub::Here),
    (Some(_), Some(address)) => address.parse().map_or(Hub::Unreachable, Hub::There),
    (Some(_), None) => Hub::Unreachable,
    (None, _) => Hub::Waiting,
  }
}

/// Why a viewer stopped.
enum Left {
  /// The person hung up.
  Client,
  /// The runner's side went; look for it again.
  Runner,
}

async fn send(socket: &mut WebSocket, update: &RecorderUpdate) -> bool {
  let text = serde_json::to_string(update).unwrap_or_default();
  socket.send(Message::Text(text.into())).await.is_ok()
}

async fn serve_client(state: AppState, recording: Uuid, mut socket: WebSocket) {
  let mut events = state.hub.subscribe();
  let mut told_waiting = false;
  let mut told_unreachable = false;
  loop {
    let wait = match hub(&state, recording).await {
      Hub::Ended => {
        let _ = socket
          .send(Message::Close(Some(CloseFrame {
            code: 1000,
            reason: "the recording ended".into(),
          })))
          .await;
        return;
      },
      Hub::Here(session) => {
        told_waiting = false;
        if matches!(serve_viewer(&mut socket, &session, &state).await, Left::Client) {
          return;
        }
        false
      },
      Hub::There(address) => match upstream(&state, &address, recording).await {
        Ok(upstream) => {
          told_waiting = false;
          if matches!(proxy(&mut socket, upstream, &state).await, Left::Client) {
            return;
          }
          false
        },
        Err(error) => {
          tracing::warn!(%recording, %address, error = %format!("{error:#}"), "could not reach the replica relaying a recording");
          true
        },
      },
      Hub::Unreachable => {
        if !told_unreachable {
          told_unreachable = true;
          let message = "Another server replica holds this recording, and this one has no FERRICHECK_INTERNAL_URL \
                         to reach it by. Ask your administrator to set it on every replica.";
          if !send(
            &mut socket,
            &RecorderUpdate::Notice {
              message: message.to_owned(),
            },
          )
          .await
          {
            return;
          }
        }
        true
      },
      Hub::Waiting => true,
    };
    // The runner's side just went: look again at once, since the recording
    // may have ended or moved rather than be waiting.
    if !wait {
      continue;
    }
    if !told_waiting {
      told_waiting = true;
      if !send(&mut socket, &RecorderUpdate::Waiting).await {
        return;
      }
    }
    tokio::select! {
      () = changed(&mut events, recording) => {},
      message = socket.recv() => {
        // Input with nobody to take it is dropped; a hang-up ends it all.
        if matches!(message, None | Some(Err(_) | Ok(Message::Close(_)))) {
          return;
        }
      },
      () = tokio::time::sleep(Duration::from_secs(5)) => {},
      () = state.shutdown.cancelled() => return,
    }
  }
}

/// Resolves when the recording changes, or when events were missed.
async fn changed(events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::events::Event>>, recording: Uuid) {
  loop {
    match events.recv().await {
      Ok(event) if names(&event, recording) => return,
      Ok(_) => {},
      Err(_) => return,
    }
  }
}

fn command(text: &str) -> Result<RecorderCommand, String> {
  let command: RecorderCommand =
    serde_json::from_str(text).map_err(|error| format!("could not read the message: {error}"))?;
  command.validate()?;
  Ok(command)
}

/// Relays between a viewer's socket and the session held here: the newest
/// frame whenever the socket can take one, every update, and its input.
async fn serve_viewer(socket: &mut WebSocket, session: &Session, state: &AppState) -> Left {
  let (mut frames, mut updates) = session.watch();
  if !send(socket, &session.snapshot()).await {
    return Left::Client;
  }
  let mut ping = tokio::time::interval(PING);
  loop {
    tokio::select! {
      () = session.ended.cancelled() => return Left::Runner,
      () = state.shutdown.cancelled() => return Left::Client,
      message = socket.recv() => match message {
        Some(Ok(Message::Text(text))) => match command(&text) {
          Ok(command) => {
            if !session.command(command).await {
              return Left::Runner;
            }
          },
          Err(message) => {
            if !send(socket, &RecorderUpdate::Notice { message }).await {
              return Left::Client;
            }
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => return Left::Client,
        Some(Ok(_)) => {},
      },
      update = updates.recv() => {
        let update = match update {
          Ok(update) => update,
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => session.snapshot(),
          Err(tokio::sync::broadcast::error::RecvError::Closed) => return Left::Runner,
        };
        if !send(socket, &update).await {
          return Left::Client;
        }
      },
      changed = frames.changed() => {
        if changed.is_err() {
          return Left::Runner;
        }
        let frame = frames.borrow_and_update().clone();
        if let Some(frame) = frame
          && socket.send(Message::Binary(frame)).await.is_err()
        {
          return Left::Client;
        }
      },
      _ = ping.tick() => {
        if socket.send(Message::Ping(bytes::Bytes::new())).await.is_err() {
          return Left::Client;
        }
      },
    }
  }
}

/// A token another replica presents to open the socket for `recording`
/// here, sealed with the key every replica shares.
fn relay_token(crypto: &Crypto, recording: Uuid) -> anyhow::Result<String> {
  use base64::Engine as _;
  let sealed =
    crypto.seal_json(&json!({ "recording": recording, "expires": Utc::now().timestamp() + RELAY_TOKEN_TTL }))?;
  Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sealed))
}

fn relay_token_valid(crypto: &Crypto, token: &str, recording: Uuid) -> bool {
  use base64::Engine as _;
  let Ok(sealed) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token) else {
    return false;
  };
  let Ok(claims) = crypto.open_json::<serde_json::Value>(&sealed) else {
    return false;
  };
  claims["recording"].as_str() == Some(recording.to_string().as_str())
    && claims["expires"]
      .as_i64()
      .is_some_and(|expires| expires >= Utc::now().timestamp())
}

async fn upstream(
  state: &AppState,
  address: &url::Url,
  recording: Uuid,
) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
  let url = address.join(&format!("internal/v1/recordings/{recording}/socket"))?;
  let request = state
    .relay
    .http
    .get(url)
    .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, recording)?);
  ferricheck_core::recording::websocket(request).await
}

/// Relays between a viewer's socket here and the session on another
/// replica. The person's input is checked here as well as there, so
/// nothing malformed crosses between replicas.
async fn proxy(
  socket: &mut WebSocket,
  upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  state: &AppState,
) -> Left {
  let (mut up, mut down) = upstream.split();
  let mut ping = tokio::time::interval(PING);
  loop {
    tokio::select! {
      () = state.shutdown.cancelled() => return Left::Client,
      message = socket.recv() => match message {
        Some(Ok(Message::Text(text))) => match command(&text) {
          Ok(_) => {
            if up.send(Upstream::Text(text.as_str().into())).await.is_err() {
              return Left::Runner;
            }
          },
          Err(message) => {
            if !send(socket, &RecorderUpdate::Notice { message }).await {
              return Left::Client;
            }
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => {
          let _ = up.close().await;
          return Left::Client;
        },
        Some(Ok(_)) => {},
      },
      message = down.next() => {
        let relayed = match message {
          Some(Ok(Upstream::Text(text))) => Message::Text(text.as_str().into()),
          Some(Ok(Upstream::Binary(frame))) => Message::Binary(frame),
          Some(Ok(Upstream::Close(_)) | Err(_)) | None => return Left::Runner,
          Some(Ok(_)) => continue,
        };
        if socket.send(relayed).await.is_err() {
          let _ = up.close().await;
          return Left::Client;
        }
      },
      _ = ping.tick() => {
        if socket.send(Message::Ping(bytes::Bytes::new())).await.is_err() {
          return Left::Client;
        }
      },
    }
  }
}

/// The socket another replica opens to relay a person's view of a session
/// held here.
async fn internal_socket(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let token = headers
    .get(RELAY_TOKEN_HEADER)
    .and_then(|value| value.to_str().ok())
    .ok_or(ApiError::Unauthenticated)?;
  if !relay_token_valid(&state.crypto, token, id) {
    return Err(ApiError::Unauthenticated);
  }
  let session = state.relay.get(id).ok_or(ApiError::NotFound("recording session"))?;
  Ok(
    upgrade
      .max_message_size(MAX_COMMAND)
      .on_upgrade(move |mut socket| async move {
        serve_viewer(&mut socket, &session, &state).await;
        let _ = socket.send(Message::Close(None)).await;
      }),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  fn event(data: serde_json::Value) -> crate::events::Event {
    crate::events::Event {
      org_id: Uuid::nil(),
      kind: "recording.updated".to_owned(),
      data,
    }
  }

  #[test]
  fn changes_to_the_recording_become_commands_for_its_runner() {
    let id = Uuid::now_v7();
    let stop = event(json!({ "recordingId": id, "status": "recording", "stopRequested": true }));
    assert_eq!(control(&stop, id), Some(RecorderCommand::Stop));
    let cancelled = event(json!({ "recordingId": id, "status": "cancelled" }));
    assert_eq!(control(&cancelled, id), Some(RecorderCommand::Cancel));
    let started = event(json!({ "recordingId": id, "status": "recording" }));
    assert_eq!(control(&started, id), None);
    assert_eq!(control(&stop, Uuid::now_v7()), None, "another recording's stop");
  }

  #[test]
  fn the_socket_takes_only_well_formed_commands() {
    assert_eq!(
      command(r#"{"type":"insert_text","text":"salama@example.com"}"#),
      Ok(RecorderCommand::InsertText {
        text: "salama@example.com".into()
      })
    );
    assert!(command(r#"{"type":"cancel"}"#).is_err());
    assert!(command(r#"{"type":"run","code":"process.exit()"}"#).is_err());
    assert!(command("not json").is_err());
  }

  #[test]
  fn a_relay_token_opens_only_its_recording() {
    let crypto = Crypto::from_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    let recording = Uuid::now_v7();
    let token = relay_token(&crypto, recording).unwrap();
    assert!(relay_token_valid(&crypto, &token, recording));
    assert!(!relay_token_valid(&crypto, &token, Uuid::now_v7()));
    let other = Crypto::from_base64("HxwdHh8AAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRo=").unwrap();
    assert!(!relay_token_valid(&other, &token, recording), "sealed with another key");
    assert!(!relay_token_valid(&crypto, "not-a-token", recording));
  }

  #[test]
  fn recordings_end_in_the_status_their_reason_implies() {
    assert_eq!(status_for(RecordingEnd::Idle), "finished");
    assert_eq!(status_for(RecordingEnd::RunnerLost), "failed");
    assert_eq!(status_for(RecordingEnd::Cancelled), "cancelled");
  }
}
