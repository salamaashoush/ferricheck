//! What a session showed and logged, kept once it ended: its frames, the
//! pages it visited, its console and its network, as the runner recorded
//! them with secrets and credentials redacted. They live under the
//! session's own prefix, the frames in numbered segments and the rest in one
//! log, and go with its row.

use std::io::Read as _;

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse as _, Response};
use chrono::{DateTime, Utc};
use ferricheck_core::detail::{ConsoleEntry, Frame, NetworkEntry};
use ferricheck_core::session::{EVIDENCE_LOG, EvidenceLog, PageEvent, SessionEvidence};
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::load;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::state::AppState;

/// The largest evidence log read back, unpacked.
const MAX_LOG: u64 = 64 * 1024 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(replay))
    .routes(routes!(frame))
    .routes(routes!(console))
    .routes(routes!(network))
    .routes(routes!(timeline))
}

/// The session's evidence as the row keeps it, once the caller may read it.
async fn kept(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<SessionEvidence> {
  load(state, access, id).await?;
  let evidence = sqlx::query_scalar!(
    "SELECT evidence FROM browser_sessions WHERE id = $1 AND project_id = $2",
    id,
    access.project_id
  )
  .fetch_one(&state.db)
  .await?;
  evidence
    .and_then(|value| serde_json::from_value::<SessionEvidence>(value).ok())
    .filter(|evidence| !evidence.artifacts.is_empty())
    .ok_or(ApiError::NotFound("replay"))
}

fn key_of<'a>(evidence: &'a SessionEvidence, name: &str) -> ApiResult<&'a str> {
  evidence
    .artifacts
    .iter()
    .find(|artifact| artifact.name == name)
    .map(|artifact| artifact.key.as_str())
    .ok_or(ApiError::NotFound("replay"))
}

async fn log(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<EvidenceLog> {
  let evidence = kept(state, access, id).await?;
  let key = key_of(&evidence, EVIDENCE_LOG)?;
  Ok(read_log(state, key).await?)
}

/// The evidence log stored at `key`.
pub(crate) async fn read_log(state: &AppState, key: &str) -> anyhow::Result<EvidenceLog> {
  let packed = state.storage.get(key).await?.bytes().await?;
  let mut unpacked = Vec::new();
  flate2::read::GzDecoder::new(packed.as_ref())
    .take(MAX_LOG)
    .read_to_end(&mut unpacked)?;
  Ok(serde_json::from_slice(&unpacked)?)
}

/// A session's replay: its frames, each served by `.../replay/frames/{n}`,
/// and the pages it visited, on one clock from `startedAt`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Replay {
  pub started_at: DateTime<Utc>,
  pub duration_ms: u64,
  pub frames: Vec<Frame>,
  /// The frames stopped at the plan's size limit before it ended.
  pub truncated: bool,
  pub pages: Vec<PageEvent>,
}

/// Get a session's replay.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/replay", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = Replay), (status = 404, description = "It kept no replay")))]
async fn replay(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Replay>> {
  let (_, _, id) = path;
  let duration_ms = kept(&state, &access, id).await?.duration_ms;
  let log = log(&state, &access, id).await?;
  Ok(Json(Replay {
    started_at: log.started_at,
    duration_ms,
    frames: log.frames,
    truncated: log.truncated,
    pages: log.pages,
  }))
}

/// Get a replay frame.
///
/// One frame of a session's replay, a JPEG, by its place in the replay.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/replay/frames/{n}", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("n" = u32, Path)),
  responses((status = 200, content_type = "image/jpeg", body = Vec<u8>), (status = 404)))]
async fn frame(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, u32)>,
) -> ApiResult<Response> {
  let (_, _, id, n) = path;
  let evidence = kept(&state, &access, id).await?;
  let key = key_of(&evidence, &evidence.frames_artifact(n))?;
  let entry = ferricheck_core::session::frame_entry(n);
  let image = state
    .storage
    .zip_entry(key, &entry)
    .await?
    .ok_or(ApiError::NotFound("frame"))?;
  Ok(
    (
      [
        (header::CONTENT_TYPE, "image/jpeg"),
        (header::CACHE_CONTROL, "private, max-age=86400, immutable"),
      ],
      image,
    )
      .into_response(),
  )
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionConsole {
  pub started_at: DateTime<Utc>,
  pub entries: Vec<ConsoleEntry>,
}

/// Get a session's console.
///
/// What the session's pages logged to their console, and their uncaught
/// errors, in order.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/console", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = SessionConsole), (status = 404, description = "It kept no replay")))]
async fn console(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SessionConsole>> {
  let (_, _, id) = path;
  let log = log(&state, &access, id).await?;
  Ok(Json(SessionConsole {
    started_at: log.started_at,
    entries: log.console,
  }))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionNetwork {
  pub started_at: DateTime<Utc>,
  pub entries: Vec<NetworkEntry>,
}

/// Get a session's network log.
///
/// The requests the session's pages made: method, URL, status, timing and
/// sizes, headers with credentials redacted, no bodies.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/network", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = SessionNetwork), (status = 404, description = "It kept no replay")))]
async fn network(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SessionNetwork>> {
  let (_, _, id) = path;
  let log = log(&state, &access, id).await?;
  Ok(Json(SessionNetwork {
    started_at: log.started_at,
    entries: log.network,
  }))
}

/// One thing that happened to a session: opened, started, control taken or
/// released, extended, a person asked for and answering, a state saved,
/// ended; or, from its replay, a page opened, navigated or closed.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimelineItem {
  pub at: DateTime<Utc>,
  pub kind: String,
  pub actor: Option<String>,
  #[schema(value_type = Object)]
  pub data: serde_json::Value,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTimeline {
  pub items: Vec<TimelineItem>,
}

/// Get a session's timeline.
///
/// What happened to a session, oldest first: its own events and, once it
/// ended with a replay, the pages it visited.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/timeline", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = SessionTimeline)))]
async fn timeline(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SessionTimeline>> {
  let (_, _, id) = path;
  load(&state, &access, id).await?;
  let mut items: Vec<TimelineItem> = sqlx::query!(
    "SELECT at, kind, actor_name, data FROM browser_session_events WHERE session_id = $1 ORDER BY id",
    id
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| TimelineItem {
    at: row.at,
    kind: row.kind,
    actor: row.actor_name,
    data: row.data,
  })
  .collect();
  if let Ok(log) = log(&state, &access, id).await {
    items.extend(log.pages.into_iter().map(|page| TimelineItem {
      at: log.started_at + chrono::Duration::milliseconds(i64::from(page.at_ms)),
      kind: format!(
          "page_{}",
          serde_json::to_value(page.kind)
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .unwrap_or_default()
        ),
      actor: None,
      data: serde_json::json!({ "page": page.page, "url": page.url, "title": page.title, "atMs": page.at_ms }),
    }));
    items.sort_by_key(|item| item.at);
  }
  Ok(Json(SessionTimeline { items }))
}
