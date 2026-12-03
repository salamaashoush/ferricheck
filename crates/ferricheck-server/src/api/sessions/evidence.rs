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
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::load;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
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

/// Optional filters for live or archived console and network logs.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct EvidenceQuery {
  /// Console level filter: `error`, `warning`, `log`, `info`, `debug`, or
  /// `errors_and_warnings`.
  pub level: Option<String>,
  /// Keep only failed entries (console `error`/`warning`, or network status >= 400
  /// or status 0 / failure excluding `/favicon.ico`).
  pub failed_only: Option<bool>,
  /// Case-insensitive substring match against the entry URL (or console location).
  pub url_contains: Option<String>,
  /// Maximum number of entries to return, clamped to 1..=200. When `live` is
  /// true, returns the newest entries.
  pub limit: Option<usize>,
}

pub(super) fn is_console_error(entry: &ConsoleEntry) -> bool {
  entry.level.eq_ignore_ascii_case("error")
}

fn is_console_warning(entry: &ConsoleEntry) -> bool {
  entry.level.eq_ignore_ascii_case("warning") || entry.level.eq_ignore_ascii_case("warn")
}

fn is_favicon_url(raw: &str) -> bool {
  raw
    .split(['?', '#'])
    .next()
    .is_some_and(|path| path.ends_with("/favicon.ico"))
}

pub(super) fn is_failed_network(entry: &NetworkEntry) -> bool {
  if is_favicon_url(&entry.url) {
    return false;
  }
  entry.status >= 400 || entry.status == 0 || entry.failure.is_some()
}

fn apply_limit<T>(entries: &mut Vec<T>, limit: Option<usize>, live: bool) {
  let Some(raw) = limit else {
    return;
  };
  let limit = raw.clamp(1, 200);
  if entries.len() <= limit {
    return;
  }
  if live {
    let drop_count = entries.len() - limit;
    entries.drain(..drop_count);
  } else {
    entries.truncate(limit);
  }
}

fn filter_console(entries: &mut Vec<ConsoleEntry>, query: &EvidenceQuery, live: bool) -> ApiResult<()> {
  if let Some(level) = query.level.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let level = level.to_ascii_lowercase();
    match level.as_str() {
      "error" => entries.retain(is_console_error),
      "warning" | "warn" => entries.retain(is_console_warning),
      "log" => entries.retain(|e| e.level.eq_ignore_ascii_case("log")),
      "info" => entries.retain(|e| e.level.eq_ignore_ascii_case("info")),
      "debug" => entries.retain(|e| e.level.eq_ignore_ascii_case("debug")),
      "errors_and_warnings" => entries.retain(|e| is_console_error(e) || is_console_warning(e)),
      _ => {
        return Err(ApiError::invalid(
          "level",
          "level must be error, warning, log, info, debug, or errors_and_warnings",
        ));
      },
    }
  }
  if query.failed_only == Some(true) {
    entries.retain(|e| is_console_error(e) || is_console_warning(e));
  }
  if let Some(needle) = query.url_contains.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let needle = needle.to_ascii_lowercase();
    entries.retain(|e| {
      e.location
        .as_deref()
        .is_some_and(|loc| loc.to_ascii_lowercase().contains(&needle))
    });
  }
  apply_limit(entries, query.limit, live);
  Ok(())
}

fn filter_network(entries: &mut Vec<NetworkEntry>, query: &EvidenceQuery, live: bool) {
  if query.failed_only == Some(true) {
    entries.retain(is_failed_network);
  }
  if let Some(needle) = query.url_contains.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let needle = needle.to_ascii_lowercase();
    entries.retain(|e| e.url.to_ascii_lowercase().contains(&needle));
  }
  apply_limit(entries, query.limit, live);
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionConsole {
  pub started_at: DateTime<Utc>,
  pub entries: Vec<ConsoleEntry>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub live: bool,
}

/// Get a session's console.
///
/// What the session's pages logged to their console, and their uncaught
/// errors, in order. While the session is open, reads directly from the live
/// relay buffer.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/console", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), EvidenceQuery),
  responses((status = 200, body = SessionConsole), (status = 404, description = "It kept no replay")))]
async fn console(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<EvidenceQuery>,
) -> ApiResult<Json<SessionConsole>> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  let (started_at, mut entries, live) = if session.status.open() {
    let live_state = super::live::read_live_state(&state, id).await?;
    let started_at = session.started_at.unwrap_or(session.created_at);
    let entries = live_state.map_or_else(Vec::new, |s| s.console);
    (started_at, entries, true)
  } else {
    let log = log(&state, &access, id).await?;
    (log.started_at, log.console, false)
  };
  filter_console(&mut entries, &query, live)?;
  Ok(Json(SessionConsole {
    started_at,
    entries,
    live,
  }))
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionNetwork {
  pub started_at: DateTime<Utc>,
  pub entries: Vec<NetworkEntry>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub live: bool,
}

/// Get a session's network log.
///
/// The requests the session's pages made: method, URL, status, timing and
/// sizes, headers with credentials redacted, no bodies. While the session is
/// open, reads directly from the live relay buffer.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/network", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), EvidenceQuery),
  responses((status = 200, body = SessionNetwork), (status = 404, description = "It kept no replay")))]
async fn network(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<EvidenceQuery>,
) -> ApiResult<Json<SessionNetwork>> {
  let (_, _, id) = path;
  let session = load(&state, &access, id).await?;
  let (started_at, mut entries, live) = if session.status.open() {
    let live_state = super::live::read_live_state(&state, id).await?;
    let started_at = session.started_at.unwrap_or(session.created_at);
    let entries = live_state.map_or_else(Vec::new, |s| s.network);
    (started_at, entries, true)
  } else {
    let log = log(&state, &access, id).await?;
    (log.started_at, log.network, false)
  };
  filter_network(&mut entries, &query, live);
  Ok(Json(SessionNetwork {
    started_at,
    entries,
    live,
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

#[cfg(test)]
mod tests {
  use ferricheck_core::detail::{ConsoleSource, RequestPhases};

  use super::*;

  fn console_entry(level: &str, text: &str, location: Option<&str>) -> ConsoleEntry {
    ConsoleEntry {
      at_ms: Some(1),
      source: ConsoleSource::Page,
      level: level.to_owned(),
      text: text.to_owned(),
      location: location.map(str::to_owned),
    }
  }

  fn net_entry(id: &str, url: &str, status: u16, failure: Option<&str>) -> NetworkEntry {
    NetworkEntry {
      id: id.to_owned(),
      method: "GET".to_owned(),
      url: url.to_owned(),
      status,
      failure: failure.map(str::to_owned),
      mime_type: String::new(),
      size_bytes: None,
      start_ms: 0,
      duration_ms: 1.0,
      phases: RequestPhases::default(),
      protocol: None,
      server_ip: None,
      step_id: None,
      request_headers: Vec::new(),
      response_headers: Vec::new(),
    }
  }

  #[test]
  fn console_filtering_supports_levels_failed_only_url_and_live_limit() {
    let base = vec![
      console_entry("log", "m1", Some("https://app.example.com/a.js")),
      console_entry("warning", "m2", Some("https://app.example.com/b.js")),
      console_entry("error", "m3", Some("https://API.example.com/c.js")),
      console_entry("error", "m4", Some("https://app.example.com/d.js")),
    ];

    let mut entries = base.clone();
    filter_console(
      &mut entries,
      &EvidenceQuery {
        level: Some("errors_and_warnings".into()),
        ..Default::default()
      },
      true,
    )
    .unwrap();
    assert_eq!(entries.len(), 3);

    let mut entries = base.clone();
    filter_console(
      &mut entries,
      &EvidenceQuery {
        failed_only: Some(true),
        url_contains: Some("api.example".into()),
        ..Default::default()
      },
      true,
    )
    .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "m3");

    // Live limit keeps newest entries; non-live keeps earliest entries.
    let mut live_entries = base.clone();
    filter_console(
      &mut live_entries,
      &EvidenceQuery {
        limit: Some(2),
        ..Default::default()
      },
      true,
    )
    .unwrap();
    assert_eq!(
      live_entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
      ["m3", "m4"]
    );

    let mut ended_entries = base;
    filter_console(
      &mut ended_entries,
      &EvidenceQuery {
        limit: Some(2),
        ..Default::default()
      },
      false,
    )
    .unwrap();
    assert_eq!(
      ended_entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
      ["m1", "m2"]
    );
  }

  #[test]
  fn network_filtering_excludes_favicon_and_supports_url_and_limit() {
    let mut entries = vec![
      net_entry("1", "https://example.com/", 200, None),
      net_entry("2", "https://example.com/favicon.ico", 404, None),
      net_entry("3", "https://example.com/api/orders", 500, None),
      net_entry(
        "4",
        "https://example.com/api/auth",
        0,
        Some("net::ERR_CONNECTION_REFUSED"),
      ),
    ];
    filter_network(
      &mut entries,
      &EvidenceQuery {
        failed_only: Some(true),
        url_contains: Some("/API/".into()),
        limit: Some(1),
        ..Default::default()
      },
      true,
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "4");
  }
}
