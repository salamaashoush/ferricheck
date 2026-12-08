//! A session's life on the runner's side: what the runner that claimed it
//! is to do, how it ended and what it kept, and the storage state it read
//! out of the browser; and ending sessions the control plane gave up on.

use anyhow::Context as _;
use axum::extract::State;
use axum::http::StatusCode;
use ferricheck_core::ScriptStyle;
use ferricheck_core::Viewport;
use ferricheck_core::protocol::Artifact;
use ferricheck_core::session::{
  DeviceScreen, EVIDENCE_LOG, FilledSecret, REPLAY_FRAMES, ReplayLimits, SavedState, SessionEnd, SessionEvidence,
  SessionOutcome, SessionTask, replay_segment, segment_of,
};
use serde_json::json;
use uuid::Uuid;

use super::{OPEN, timeline};
use crate::api::runner::JobToken;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Path, Reported};
use crate::notify::channels::WebhookEvent;
use crate::state::AppState;
use crate::storage::Storage;

/// The largest spec a runner may report.
const MAX_SPEC: usize = 512 * 1024;
/// The least time between two frames a replay keeps, unless input came
/// between: about two frames a second, measured in `docs/design/sessions.md`.
pub(crate) const FRAME_INTERVAL_MS: u32 = 500;

/// The status a session takes when it ends this way.
const fn status_for(end: SessionEnd) -> &'static str {
  match end {
    SessionEnd::Stopped | SessionEnd::TimeLimit | SessionEnd::Idle => "finished",
    SessionEnd::Cancelled => "cancelled",
    SessionEnd::Error | SessionEnd::RunnerLost | SessionEnd::NoRunner => "failed",
  }
}

/// Ends a session still open, and its job with it, telling the webhooks
/// subscribed to `session.ended`; `false` when it had already ended. The
/// caller publishes the change.
pub(crate) async fn finish_row(
  tx: &mut sqlx::PgConnection,
  id: Uuid,
  end: SessionEnd,
  error: Option<&str>,
) -> sqlx::Result<bool> {
  let ended = sqlx::query!(
    "UPDATE browser_sessions SET status = $2, ended_reason = $3, error = $4, ended_at = now(),
            relay_replica = NULL, relay_url = NULL, driver_id = NULL, driver_since = NULL, human_request = NULL,
            idle_at = NULL, clients = '{}'
     WHERE id = $1 AND status = ANY($5)
     RETURNING org_id, project_id, kind, recorder, name, labels, stopped_by",
    id,
    status_for(end),
    end.as_str(),
    error,
    &OPEN.map(str::to_owned),
  )
  .fetch_optional(&mut *tx)
  .await?;
  // A leased job the runner no longer finds renewed is one it stops.
  sqlx::query!(
    "UPDATE jobs SET status = 'cancelled', lease_until = NULL, platform_error = $2
     WHERE browser_session_id = $1 AND status IN ('queued', 'offered', 'leased')",
    id,
    status_for(end) == "failed",
  )
  .execute(&mut *tx)
  .await?;
  let Some(row) = ended else {
    return Ok(false);
  };
  sqlx::query!(
    "UPDATE browser_profiles SET writer_session_id = NULL WHERE writer_session_id = $1",
    id
  )
  .execute(&mut *tx)
  .await?;
  timeline(
    &mut *tx,
    id,
    "ended",
    row.stopped_by.as_deref().map(|name| (None, Some(name))),
    json!({ "reason": end.as_str(), "error": error }),
  )
  .await?;
  let data = json!({ "sessionId": id, "projectId": row.project_id, "kind": row.kind, "recorder": row.recorder,
                     "name": row.name, "labels": row.labels, "status": status_for(end),
                     "endedReason": end.as_str(), "error": error, "stoppedBy": row.stopped_by });
  crate::notify::emit(&mut *tx, row.org_id, WebhookEvent::SessionEnded, data).await?;
  Ok(true)
}

/// Ends sessions the control plane gave up on, telling whoever watches.
/// One whose runner went keeps the replay as its last checkpoint left it.
pub(crate) async fn end_all(state: &AppState, ended: &[(Uuid, SessionEnd, &str)]) -> anyhow::Result<()> {
  for (id, how, error) in ended {
    let org = sqlx::query_scalar!("SELECT org_id FROM browser_sessions WHERE id = $1", id)
      .fetch_optional(&state.db)
      .await?;
    let evidence = match org {
      Some(org) if *how != SessionEnd::Cancelled => checkpointed(state, org, *id).await,
      _ => None,
    };
    let mut tx = state.db.begin().await?;
    let finished = finish_row(&mut tx, *id, *how, Some(error)).await?;
    if finished
      && let Some(session) = sqlx::query!("SELECT org_id, project_id FROM browser_sessions WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
    {
      if let Some(evidence) = &evidence {
        sqlx::query!(
          "UPDATE browser_sessions SET evidence = $2 WHERE id = $1 AND evidence IS NULL",
          id,
          serde_json::to_value(evidence)?,
        )
        .execute(&mut *tx)
        .await?;
      }
      publish(
        &mut *tx,
        session.org_id,
        Some(session.project_id),
        EventKind::SessionUpdated,
        json!({ "sessionId": id, "status": status_for(*how) }),
      )
      .await?;
    }
    tx.commit().await?;
  }
  Ok(())
}

/// What a runner that claimed a session's job is to do. Marks the session
/// as starting.
pub(crate) async fn task(state: &AppState, id: Uuid) -> anyhow::Result<SessionTask> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"UPDATE browser_sessions s SET status = 'starting' WHERE id = $1 AND status IN ('queued', 'starting')
       RETURNING org_id, project_id, kind, recorder, url, device, viewport, max_seconds, idle_seconds, script_style,
                 record, browser_file_id, profile_id, profile_write, proxy, browser,
                 (SELECT r.credentials FROM agent_runs r WHERE r.id = s.agent_run_id) AS fill"#,
    id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| anyhow::anyhow!("the session has ended"))?;
  publish(
    &mut *tx,
    row.org_id,
    Some(row.project_id),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "status": "starting" }),
  )
  .await?;
  tx.commit().await?;
  let device = row.device.as_deref().and_then(crate::api::editor::device);
  let viewport = row
    .viewport
    .map(serde_json::from_value::<Viewport>)
    .transpose()
    .context("the session's viewport could not be read")?
    .or_else(|| {
      device.map(|device| Viewport {
        width: device.viewport.width,
        height: device.viewport.height,
      })
    });
  let host = row
    .url
    .as_deref()
    .and_then(|url| url::Url::parse(url).ok())
    .and_then(|url| url.host_str().map(str::to_owned))
    .unwrap_or_else(|| "page".to_owned());
  let limits = crate::api::data::effective_for(state, &state.db, row.org_id).await?;
  let replay = row.record.then(|| ReplayLimits {
    max_bytes: limits.max_video_bytes(),
    frame_interval_ms: FRAME_INTERVAL_MS,
  });
  let storage_state = starting_state(state, (row.org_id, row.project_id), row.browser_file_id, row.profile_id).await?;
  let proxy = row
    .proxy
    .map(serde_json::from_value)
    .transpose()
    .context("the session's proxy could not be read")?;
  let emulation = super::load_emulation(&state.db, &[id])
    .await?
    .remove(&id)
    .unwrap_or_default();
  Ok(SessionTask {
    session_id: id,
    kind: row.kind.parse()?,
    url: row.url,
    recorder: row.recorder,
    title: format!("recorded on {host}"),
    style: row.script_style.parse().unwrap_or(ScriptStyle::Test),
    viewport,
    user_agent: device
      .map(|device| device.user_agent.clone())
      .filter(|agent| !agent.is_empty()),
    screen: device.map(|device| DeviceScreen {
      scale_factor: device.device_scale_factor,
      mobile: device.is_mobile,
      touch: device.has_touch,
    }),
    color_scheme: emulation.color_scheme,
    locale: emulation.locale,
    timezone: emulation.timezone,
    geolocation: emulation.geolocation,
    max_seconds: u32::try_from(row.max_seconds).unwrap_or(900),
    idle_seconds: u32::try_from(row.idle_seconds).unwrap_or(300),
    extendable_to: limits.max_session_seconds,
    replay,
    storage_state,
    fill: row.fill.unwrap_or_default(),
    socket_url: state.config.session_url.as_ref().map(ToString::to_string),
    proxy,
    save_profile: row.profile_id.is_some() && row.profile_write,
    browser: row.browser.parse()?,
    extra_headers: emulation.extra_headers,
    display: emulation.display,
    navigation_policy: emulation.navigation_policy,
    enable_webmcp: emulation.enable_webmcp,
  })
}

/// The storage state a session starts from: its browser file's, else its
/// profile's, opened for the job.
async fn starting_state(
  state: &AppState,
  (org, project): (Uuid, Uuid),
  file: Option<Uuid>,
  profile: Option<Uuid>,
) -> anyhow::Result<Option<serde_json::Value>> {
  if let Some(file) = file {
    let sealed = sqlx::query_scalar!(
      "SELECT ciphertext FROM browser_files WHERE id = $1 AND project_id = $2",
      file,
      project
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| anyhow::anyhow!("the browser file it starts from was deleted"))?;
    return Ok(Some(serde_json::from_slice(
      &state
        .keys
        .open(org, crate::crypto::Purpose::BrowserFile, &sealed)
        .await?,
    )?));
  }
  match profile {
    Some(profile) => crate::api::browser_profiles::starting_state(state, org, profile).await,
    None => Ok(None),
  }
}

/// The session behind a job leased with `token`.
pub(super) struct Leased {
  pub org: Uuid,
  pub project: Uuid,
  pub session: Uuid,
  pub kind: ferricheck_core::SessionKind,
}

pub(super) async fn leased_session(state: &AppState, token: &JobToken, job: Uuid) -> ApiResult<Leased> {
  let row = sqlx::query!(
    r#"SELECT j.org_id, j.project_id, j.browser_session_id AS "session_id!",
              (SELECT s.kind FROM browser_sessions s WHERE s.id = j.browser_session_id) AS kind
       FROM jobs j
       WHERE j.id = $1 AND j.token_hash = $2
         AND j.status = 'leased' AND j.kind = 'session' AND j.browser_session_id IS NOT NULL"#,
    job,
    token.hash(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Conflict(
    "the session's job is not leased to this runner".to_owned(),
  ))?;
  Ok(Leased {
    org: row.org_id,
    project: row.project_id,
    session: row.session_id,
    kind: row.kind.as_deref().unwrap_or_default().parse().unwrap_or_default(),
  })
}

/// The evidence the runner reported, keeping only artifacts the store holds
/// under the session's own prefix, at the size it holds them.
async fn settle(state: &AppState, org: Uuid, id: Uuid, evidence: Option<SessionEvidence>) -> Option<SessionEvidence> {
  let mut evidence = evidence?;
  let prefix = Storage::session_prefix(org, id);
  let mut kept: Vec<Artifact> = Vec::new();
  for mut artifact in std::mem::take(&mut evidence.artifacts) {
    let named = matches!(artifact.name.as_str(), REPLAY_FRAMES | EVIDENCE_LOG) || segment_of(&artifact.name).is_some();
    if !named || !artifact.key.starts_with(&prefix) {
      continue;
    }
    if let Ok(size) = state.storage.size(&artifact.key).await {
      artifact.size = size;
      kept.push(artifact);
    }
  }
  if !kept.iter().any(|artifact| artifact.name == EVIDENCE_LOG) {
    return None;
  }
  evidence.artifacts = kept;
  Some(evidence)
}

/// The replay as the runner's last checkpoint left it under the session's
/// prefix: its log, which names only frames whose segments were already up,
/// and those segments.
pub(crate) async fn checkpointed(state: &AppState, org: Uuid, id: Uuid) -> Option<SessionEvidence> {
  let key = Storage::session_artifact_key(org, id, EVIDENCE_LOG);
  let size = state.storage.size(&key).await.ok()?;
  let log = super::evidence::read_log(state, &key).await.ok()?;
  let mut segments: Vec<u32> = Vec::new();
  for (n, frame) in log.frames.iter().enumerate() {
    let segment = segment_of(&frame.trace)?;
    if usize::try_from(segment).ok()? == segments.len() {
      segments.push(u32::try_from(n).ok()?);
    }
  }
  let mut artifacts = Vec::new();
  for segment in 0..u32::try_from(segments.len()).ok()? {
    let name = replay_segment(segment);
    let key = Storage::session_artifact_key(org, id, &name);
    let size = state.storage.size(&key).await.ok()?;
    artifacts.push(Artifact {
      name,
      key,
      content_type: ferricheck_core::session::REPLAY_CONTENT_TYPE.to_owned(),
      size,
      kind: None,
      expires_at: None,
    });
  }
  artifacts.push(Artifact {
    name: EVIDENCE_LOG.to_owned(),
    key,
    content_type: "application/gzip".to_owned(),
    size,
    kind: None,
    expires_at: None,
  });
  Some(SessionEvidence {
    artifacts,
    frames: u32::try_from(log.frames.len()).unwrap_or(u32::MAX),
    truncated: log.truncated,
    pages: u32::try_from(log.pages.len()).unwrap_or(u32::MAX),
    console: u32::try_from(log.console.len()).unwrap_or(u32::MAX),
    requests: u32::try_from(log.network.len()).unwrap_or(u32::MAX),
    duration_ms: log.duration_ms,
    segments,
  })
}

/// How the session ended, with a recording's spec and the replay it kept.
/// Ends the job too.
pub async fn finish(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(outcome): Reported<SessionOutcome>,
) -> ApiResult<StatusCode> {
  let leased = leased_session(&state, &token, job).await?;
  let id = leased.session;
  if outcome.spec.as_ref().is_some_and(|spec| spec.len() > MAX_SPEC) {
    return Err(ApiError::BadRequest("the spec is too large".to_owned()));
  }
  let keeps = outcome.end.keeps_spec();
  // A replay whose last upload failed keeps what its checkpoints put up.
  let evidence = match settle(&state, leased.org, id, outcome.evidence).await {
    Some(evidence) => Some(evidence),
    None => checkpointed(&state, leased.org, id).await,
  };
  let mut tx = state.db.begin().await?;
  // Written before the row ends, which lets go of the profile.
  let unsaved = match (&outcome.profile_state, &outcome.profile_error) {
    (Some(storage), _) => crate::api::browser_profiles::save(&mut tx, &state, (leased.org, id), storage).await?,
    (None, Some(error)) => Some(error.clone()),
    (None, None) => None,
  };
  if let Some(why) = unsaved {
    timeline(
      &mut *tx,
      id,
      "profile_not_saved",
      None,
      json!({ "error": ferricheck_core::text::clip(&why, MAX_STATE_ERROR) }),
    )
    .await?;
  } else if outcome.profile_state.is_some() {
    timeline(&mut *tx, id, "profile_saved", None, json!({})).await?;
  }
  let ended = finish_row(&mut tx, id, outcome.end, outcome.error.as_deref()).await?;
  if ended {
    let actions = if keeps { outcome.actions } else { Vec::new() };
    if keeps && outcome.spec.is_some() {
      super::secrets::keep(&mut tx, &state, (leased.org, id), outcome.secrets, &actions).await?;
    }
    sqlx::query!(
      "UPDATE browser_sessions SET spec = $2, actions = $3, evidence = $4 WHERE id = $1",
      id,
      outcome.spec.as_deref().filter(|_| keeps),
      serde_json::Value::Array(actions),
      evidence
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(anyhow::Error::from)?,
    )
    .execute(&mut *tx)
    .await?;
  }
  sqlx::query!(
    "UPDATE jobs SET status = 'done', lease_until = NULL, platform_error = $2 WHERE id = $1",
    job,
    status_for(outcome.end) == "failed",
  )
  .execute(&mut *tx)
  .await?;
  if ended {
    publish(
      &mut *tx,
      leased.org,
      Some(leased.project),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "status": status_for(outcome.end) }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The storage state a runner read out of its session's browser for the
/// request the session holds: saved as the project's browser file the
/// request named, which the waiting request then answers with.
pub async fn saved_state(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(saved): Reported<SavedState>,
) -> ApiResult<StatusCode> {
  let leased = leased_session(&state, &token, job).await?;
  let id = leased.session;
  let request = sqlx::query_scalar!(
    "SELECT state_request FROM browser_sessions WHERE id = $1 AND state_request->>'id' = $2",
    id,
    saved.request.to_string(),
  )
  .fetch_optional(&state.db)
  .await?
  .flatten()
  .ok_or_else(|| ApiError::Conflict("nobody is waiting for that state".to_owned()))?;
  let mut tx = state.db.begin().await?;
  let outcome = match (saved.state, saved.error) {
    (Some(content), _) => {
      let name = request["name"].as_str().unwrap_or_default().to_owned();
      let user = request["userId"].as_str().and_then(|user| user.parse::<Uuid>().ok());
      let replace = request["replace"].as_bool().unwrap_or(false);
      let file = crate::api::browser_files::StorageState {
        org: leased.org,
        project: leased.project,
        name: &name,
        content: &content,
        by: user,
        replace,
      };
      // A file that cannot be saved is answered with why, so its writes
      // roll back alone.
      let mut save = sqlx::Connection::begin(&mut *tx).await?;
      match crate::api::browser_files::save_storage_state(&state, &mut save, file).await {
        Ok(file) => {
          save.commit().await?;
          json!({ "request": saved.request, "fileId": file })
        },
        Err(error) => {
          save.rollback().await?;
          json!({ "request": saved.request, "error": error.to_string() })
        },
      }
    },
    (None, error) => {
      let error = error.unwrap_or_else(|| "the browser gave no state".to_owned());
      json!({ "request": saved.request, "error": ferricheck_core::text::clip(&error, MAX_STATE_ERROR) })
    },
  };
  publish(
    &mut *tx,
    leased.org,
    Some(leased.project),
    EventKind::SessionUpdated,
    json!({ "sessionId": id, "stateSaved": outcome }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Whether the runner typed the value the session was asked to type,
/// passed on to whoever waits for it.
pub async fn filled_secret(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  Reported(filled): Reported<FilledSecret>,
) -> ApiResult<StatusCode> {
  let leased = leased_session(&state, &token, job).await?;
  let mut tx = state.db.begin().await?;
  publish(
    &mut *tx,
    leased.org,
    Some(leased.project),
    EventKind::SessionUpdated,
    json!({ "sessionId": leased.session, "secretFilled": {
      "request": filled.request,
      "error": filled.error.as_deref().map(|error| ferricheck_core::text::clip(error, MAX_STATE_ERROR)),
    } }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// The most of a runner's word on why it could not read a session's state
/// that is passed on.
const MAX_STATE_ERROR: usize = 1000;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sessions_end_in_the_status_their_reason_implies() {
    assert_eq!(status_for(SessionEnd::Idle), "finished");
    assert_eq!(status_for(SessionEnd::RunnerLost), "failed");
    assert_eq!(status_for(SessionEnd::Cancelled), "cancelled");
  }
}
