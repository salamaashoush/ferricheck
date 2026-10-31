//! Recording a browser check by hand: a `ferridriver` session with the
//! recorder on (see `crate::api::sessions`). These routes keep the shape
//! recordings had before sessions, and add only what a recording is beyond
//! a session: the spec and the actions it recorded.

use axum::Json;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::{SessionKind, Viewport};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::sessions::{self, NewSession};
use crate::api::types::{Cursor, Page};
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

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

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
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
  /// How `spec` is written, the style a check made from it takes.
  pub style: ferricheck_core::ScriptStyle,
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
  /// The caller may stop or cancel it: whoever started it, or an admin of
  /// its project, holding the right to edit checks there.
  pub drivable: bool,
}

struct Row {
  id: Uuid,
  project_id: Uuid,
  location_id: Uuid,
  url: Option<String>,
  device: Option<String>,
  viewport: Option<serde_json::Value>,
  status: String,
  ended_reason: Option<String>,
  error: Option<String>,
  spec: Option<String>,
  script_style: String,
  actions: serde_json::Value,
  max_seconds: i32,
  idle_seconds: i32,
  stop_requested_at: Option<DateTime<Utc>>,
  created_by: Option<Uuid>,
  api_key_id: Option<Uuid>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  ended_at: Option<DateTime<Utc>>,
}

impl Row {
  fn for_caller(self, access: &ProjectAccess) -> Recording {
    Recording {
      drivable: sessions::may_drive_one(access, true, self.created_by, self.api_key_id),
      id: self.id,
      project_id: self.project_id,
      project_slug: access.project_slug.clone(),
      location_id: self.location_id,
      url: self.url.unwrap_or_default(),
      device: self.device,
      viewport: self.viewport.and_then(|value| serde_json::from_value(value).ok()),
      // A session's `active` is a recording's `recording`.
      status: if self.status == "active" {
        "recording".to_owned()
      } else {
        self.status
      },
      ended_reason: self.ended_reason,
      error: self.error,
      spec: self.spec,
      style: if self.script_style == "script" {
        ferricheck_core::ScriptStyle::Script
      } else {
        ferricheck_core::ScriptStyle::Test
      },
      actions: self.actions,
      max_seconds: self.max_seconds,
      idle_seconds: self.idle_seconds,
      stop_requested: self.stop_requested_at.is_some(),
      created_at: self.created_at,
      started_at: self.started_at,
      ended_at: self.ended_at,
    }
  }
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Recording> {
  let row = sqlx::query_as!(
    Row,
    "SELECT id, project_id, location_id, url, device, viewport, status, ended_reason, error, spec, script_style, actions,
            max_seconds, idle_seconds, stop_requested_at, created_by, api_key_id, created_at, started_at, ended_at
     FROM browser_sessions
     WHERE id = $1 AND project_id = $2 AND recorder",
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("recording"))?;
  Ok(row.for_caller(access))
}

/// The project's recent recordings, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/recordings", tag = "recordings", params(("org" = String, Path), ("project" = String, Path), Cursor),
  responses((status = 200, body = Page<Recording>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<Recording>>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Row,
    "SELECT id, project_id, location_id, url, device, viewport, status, ended_reason, error, spec, script_style, actions,
            max_seconds, idle_seconds, stop_requested_at, created_by, api_key_id, created_at, started_at, ended_at
     FROM browser_sessions
     WHERE project_id = $1 AND recorder AND id < $2
     ORDER BY id DESC LIMIT $3",
    access.project_id,
    cursor.before(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  let rows: Vec<Recording> = rows.into_iter().map(|row| row.for_caller(&access)).collect();
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/recordings/{id}", tag = "recordings",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording)))]
async fn get_recording(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, _, id) = path;
  Ok(Json(load(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecordingInput {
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
  /// One of the project's tunnels for the browser's connections to leave
  /// through, to record against a site only the tunnel's network reaches.
  #[serde(default)]
  pub tunnel_id: Option<Uuid>,
}

/// Starts a recording: a runner at the location opens the page, and the
/// recording's socket shows it and takes input. Refused with 429 when the
/// plan's quota of open sessions is reached or no runner there can start
/// it within a few seconds.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/recordings", tag = "recordings", params(("org" = String, Path), ("project" = String, Path)),
  request_body = RecordingInput,
  responses((status = 201, body = Recording), (status = 429, description = "Over the quota, or no runner has room")))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<RecordingInput>,
) -> ApiResult<(StatusCode, Json<Recording>)> {
  let id = sessions::open(
    &state,
    &access,
    NewSession {
      location_id: input.location_id,
      tunnel_id: input.tunnel_id,
      kind: SessionKind::Ferridriver,
      recorder: true,
      url: Some(input.url),
      device: input.device,
      viewport: input.viewport,
      name: None,
      idle_seconds: None,
      max_seconds: None,
      noun: "recording",
    },
  )
  .await?;
  Ok((StatusCode::CREATED, Json(load(&state, &access, id).await?)))
}

/// Ends a recording and keeps what it recorded: the runner stops the
/// recorder and reports the spec, which the recording then holds. One no
/// runner has started yet is cancelled instead.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/recordings/{id}/stop", tag = "recordings",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording), (status = 409)))]
async fn stop(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  let session = sessions::drivable(&state, &access, id).await?;
  let action = if session.status == "queued" {
    "recording.cancelled"
  } else {
    "recording.stopped"
  };
  sessions::stop(&state, &access, &session, action).await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// Ends a recording and keeps nothing.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/recordings/{id}/cancel", tag = "recordings",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Recording), (status = 409)))]
async fn cancel(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Recording>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  sessions::drivable(&state, &access, id).await?;
  sessions::cancel(&state, &access, id, "recording.cancelled").await?;
  Ok(Json(load(&state, &access, id).await?))
}

/// The recording's live view: binary messages are screencast frames (an
/// 8-byte header holding the viewport's width and height as big-endian
/// `u32`s, then a JPEG), text messages are `RecorderUpdate`s. Send
/// `RecorderCommand`s as text to drive the page.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/recordings/{id}/socket", tag = "recordings",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn socket(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  sessions::live_view(state, access, id, &headers, upgrade).await
}
