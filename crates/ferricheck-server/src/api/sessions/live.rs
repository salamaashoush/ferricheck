//! The live half of a session: the runner's socket, the replica that
//! holds the session while it is connected, and every client meeting it
//! there or through another replica: the live view, a CDP client and an
//! MCP client. The holder counts who is connected, writes it on the row,
//! and lets go of control for a person whose every live view closed.

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use bytes::Bytes;
use ferricheck_core::SessionKind;
use ferricheck_core::mux::{Chunk, Control, DataKind, HttpRequestHead, Incoming, StreamReceiver};
use ferricheck_core::recording::{RecorderCommand, RecorderUpdate, RunnerEvent};
use ferricheck_core::session::{
  ActiveDisplay, Binary, MAX_STREAM_MESSAGE, MCP_REQUEST_HEADERS, MCP_RESPONSE_HEADERS, SessionDisplay, decode_binary,
};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message as Upstream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as UpstreamClose;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::runner::leased_session;
use super::{CONNECT_TOKEN_PREFIX, OPEN, action, drivable, load, names, release, timeline};
use crate::api::runner::JobToken;
use crate::auth::{Actor, AgentAudience, Minter, ProjectAccess};
use crate::crypto::{Crypto, hash_token};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Path, Query};
use crate::notify::channels::WebhookEvent;
use crate::relay::{RELAY_TOKEN_HEADER, Session as Held};
use crate::state::AppState;

/// How often an idle socket is pinged, inside the idle limits of the load
/// balancers between it and its peer.
const PING: Duration = Duration::from_secs(20);
/// The largest message a viewer's socket takes: a command, with room for
/// pasted text.
const MAX_COMMAND: usize = 64 * 1024;
/// How long a client of a session that has not started yet waits for it.
const READY_WAIT: Duration = Duration::from_mins(1);
/// The longest an MCP request waits for the server's answer to begin.
const MCP_ANSWER: Duration = Duration::from_mins(2);
const MAX_MCP_BODY: usize = 4 * 1024 * 1024;
/// How often the holder looks at who is connected.
const CLIENTS_TICK: Duration = Duration::from_secs(2);
/// How long the person in control may have no live view open (a reload, a
/// dropped connection) before control is let go.
const CONTROL_GRACE: Duration = Duration::from_secs(30);
/// How far the runner's idle deadline moves before the row hears of it.
const IDLE_SLACK_SECONDS: i64 = 15;
/// Minimum interval between DB fallback driver re-checks for a single viewer.
const DRIVER_RECHECK_COOLDOWN: Duration = Duration::from_millis(250);
/// Maximum frames fed into the runner socket before a single flush.
const RUNNER_BATCH_LIMIT: usize = 16;
/// Maximum text updates fed into a viewer socket per turn before flushing.
const VIEWER_UPDATE_BATCH_LIMIT: usize = 8;
/// Pending RTT pong replies per viewer.
const PONG_QUEUE: usize = 16;
/// Bounded text update queue for cross-replica proxied viewers.
const PROXY_TEXT_QUEUE: usize = 256;
/// Maximum inbound WebSocket message and frame size on a browser `/wland` client socket.
const MAX_WLAND_CLIENT_MESSAGE: usize = 4 * 1024 * 1024;
/// How long a `/wland` client waits for a newly-started runner to report its active display.
const WLAND_DISPLAY_WAIT: Duration = Duration::from_secs(10);

/// The live view, kept out of the request timeout and compression the other
/// API routes go through.
pub fn sockets() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(socket)).routes(routes!(wland))
}

/// The endpoints clients drive the browser through, which also take a
/// connect URL's token and an MCP client's access token. Outside the
/// request timeout: a CDP socket or an MCP event stream lasts as long as
/// its client.
pub fn endpoints() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(cdp))
    .routes(routes!(mcp_post, mcp_get, mcp_delete))
    .layer(axum::middleware::from_fn(mark_agent_audience))
}

async fn mark_agent_audience(mut request: Request, next: axum::middleware::Next) -> Response {
  request.extensions_mut().insert(AgentAudience);
  next.run(request).await
}

/// The runner's socket and the ones replicas open to each other.
pub fn streams() -> Router<AppState> {
  Router::new()
    .route("/runner/v1/sessions/{job}/socket", axum::routing::get(runner_socket))
    .route("/internal/v1/sessions/{id}/socket", axum::routing::get(internal_socket))
    .route("/internal/v1/sessions/{id}/cdp", axum::routing::get(internal_cdp))
    .route("/internal/v1/sessions/{id}/wland", axum::routing::get(internal_wland))
    .route("/internal/v1/sessions/{id}/mcp", axum::routing::any(internal_mcp))
    .route(
      "/internal/v1/sessions/{id}/command",
      axum::routing::post(internal_command),
    )
    .route(
      "/internal/v1/sessions/{id}/devtools",
      axum::routing::get(internal_devtools),
    )
}

// ── the runner's socket ──

/// The runner's socket: frames, recorded steps and stream data up;
/// commands and stream data down. The replica it lands on holds the
/// session and says so on the row, so every client can find it.
async fn runner_socket(
  State(state): State<AppState>,
  token: JobToken,
  Path(job): Path<Uuid>,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let leased = leased_session(&state, &token, job).await?;
  let (org, project, id, kind) = (leased.org, leased.project, leased.session, leased.kind);
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE + 64)
      .max_frame_size(MAX_STREAM_MESSAGE + 64)
      .on_upgrade(move |socket| async move {
        if let Err(error) = serve_runner(&state, (org, project), id, kind, socket).await {
          tracing::warn!(session = %id, error = %format!("{error:#}"), "session relay failed");
        }
      }),
  )
}

async fn serve_runner(
  state: &AppState,
  (org, project): (Uuid, Uuid),
  id: Uuid,
  kind: SessionKind,
  socket: WebSocket,
) -> anyhow::Result<()> {
  let mut events = state.hub.subscribe();
  let (session, outbox) = state.relay.open(id, kind);
  let counter = tokio::spawn(count_clients(state.clone(), (org, project), session.clone()));
  let (deadline_tx, mut deadline_rx) = watch::channel::<Option<Option<u64>>>(None);
  let deadline_writer = tokio::spawn({
    let state = state.clone();
    let ended = session.ended.clone();
    async move {
      let mut idle_at: Option<Noted> = None;
      loop {
        tokio::select! {
          changed = deadline_rx.changed() => {
            if changed.is_err() {
              return;
            }
            let next = *deadline_rx.borrow_and_update();
            if let Some(idle_ms) = next {
              deadlines(&state, (org, project), id, idle_ms, &mut idle_at).await;
            }
          },
          () = ended.cancelled() => return,
        }
      }
    }
  });
  let (display_tx, display_writer) = spawn_display_writer(state.clone(), (org, project), id, session.ended.clone());
  match hold(state, org, id).await? {
    None => {
      session.command(RecorderCommand::Cancel).await;
    },
    Some((true, _, _, _)) => {
      session.command(RecorderCommand::Stop).await;
    },
    Some((false, tunnel_id, has_proxy, tunnel_changed)) => {
      if !has_proxy && tunnel_changed {
        session
          .command(RecorderCommand::SetTunnel {
            enabled: tunnel_id.is_some(),
          })
          .await;
      }
    },
  }
  let (sink, mut stream) = socket.split();
  let writer = tokio::spawn(write_runner(sink, outbox, session.view(), session.ended.clone()));
  loop {
    tokio::select! {
      message = stream.next() => match message {
        Some(Ok(Message::Binary(message))) => take_binary(&session, &message),
        Some(Ok(Message::Text(text))) => match Control::parse(&text) {
          Some(control) => {
            session.streams.control(&control);
          },
          None => match serde_json::from_str::<RunnerEvent>(&text) {
            Ok(RunnerEvent::Deadlines { idle_ms, .. }) => {
              let _ = deadline_tx.send(Some(idle_ms));
            },
            Ok(RunnerEvent::Display { active, available }) => {
              session.runner_event(RunnerEvent::Display { active, available });
              let _ = display_tx.send(Some(active));
            },
            Ok(event) => session.runner_event(event),
            Err(error) => tracing::debug!(%error, "unreadable message from a runner"),
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        Some(Ok(_)) => {},
      },
      event = events.recv() => match event.ok().and_then(|event| control(&event, id)) {
        Some(Signal::Command(command)) => {
          session.command(command).await;
        },
        Some(Signal::Touch) => session.touch(),
        None => {},
      },
      () = session.ended.cancelled() => break,
      () = state.shutdown.cancelled() => break,
    }
  }
  state.relay.close(&session);
  writer.abort();
  counter.abort();
  deadline_writer.abort();
  display_writer.abort();
  // The runner came back on this replica, and the row names it already.
  if state.relay.get(id).is_some() {
    return Ok(());
  }
  let_go(state, org, id).await
}

/// A frame for viewers, or a stream's data for its client.
fn take_binary(session: &Held, message: &Bytes) {
  match decode_binary(message) {
    Some(Binary::Frame(frame)) => session.frame(message.slice(message.len() - frame.len()..)),
    Some(Binary::Data { stream, kind, payload }) => session.streams.deliver(
      stream,
      Chunk {
        kind,
        payload: message.slice(message.len() - payload.len()..),
      },
    ),
    None => tracing::debug!("unreadable binary message from a runner"),
  }
}

/// The idle deadline last written on the row: none while a client keeps
/// the session busy.
#[derive(Clone, Copy)]
struct Noted(Option<chrono::DateTime<chrono::Utc>>);

/// Writes when the runner will end the session idle, once it moved far
/// enough from what the row says for anyone to notice.
async fn deadlines(
  state: &AppState,
  (org, project): (Uuid, Uuid),
  id: Uuid,
  idle_ms: Option<u64>,
  written: &mut Option<Noted>,
) {
  let idle_at = idle_ms.map(|ms| chrono::Utc::now() + chrono::Duration::milliseconds(i64::try_from(ms).unwrap_or(0)));
  let moved = match (*written, idle_at) {
    (Some(Noted(Some(was))), Some(now)) => (now - was).num_seconds().abs() > IDLE_SLACK_SECONDS,
    (Some(Noted(None)), None) => false,
    _ => true,
  };
  if !moved {
    return;
  }
  let result = async {
    let mut tx = state.db.begin().await?;
    sqlx::query!(
      "UPDATE browser_sessions SET idle_at = $2 WHERE id = $1 AND status = 'active'",
      id,
      idle_at
    )
    .execute(&mut *tx)
    .await?;
    publish(
      &mut *tx,
      org,
      Some(project),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "idleAt": idle_at }),
    )
    .await?;
    tx.commit().await
  }
  .await;
  match result {
    Ok(()) => *written = Some(Noted(idle_at)),
    Err(error) => tracing::debug!(session = %id, %error, "could not note a session's idle deadline"),
  }
}

/// Spawns a background writer that persists the latest active display transport
/// without blocking the runner WebSocket read loop.
fn spawn_display_writer(
  state: AppState,
  owner: (Uuid, Uuid),
  id: Uuid,
  ended: tokio_util::sync::CancellationToken,
) -> (watch::Sender<Option<ActiveDisplay>>, tokio::task::JoinHandle<()>) {
  let (tx, mut rx) = watch::channel::<Option<ActiveDisplay>>(None);
  let task = tokio::spawn(async move {
    loop {
      tokio::select! {
        changed = rx.changed() => {
          if changed.is_err() {
            return;
          }
          let next = *rx.borrow_and_update();
          if let Some(active) = next {
            persist_display(&state, owner, id, active).await;
          }
        },
        () = ended.cancelled() => return,
      }
    }
  });
  (tx, task)
}

/// Persists the runner's active display transport on the session row and
/// publishes a session update so API callers and web clients observe it.
async fn persist_display(state: &AppState, (org, project): (Uuid, Uuid), id: Uuid, active: ActiveDisplay) {
  let result = async {
    let mut tx = state.db.begin().await?;
    // Static SQL with no user input (bound parameters only); keeps SQLX_OFFLINE green until `just prepare`.
    sqlx::query("UPDATE browser_sessions SET active_display = $2 WHERE id = $1")
      .bind(id)
      .bind(active.as_str())
      .execute(&mut *tx)
      .await?;
    publish(
      &mut *tx,
      org,
      Some(project),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "activeDisplay": active }),
    )
    .await?;
    tx.commit().await
  }
  .await;
  if let Err(error) = result {
    tracing::debug!(session = %id, %error, "could not persist a session's active display");
  }
}

/// Counts who is connected to the session held here, writes it on the row
/// when it changes, and lets go of control for a person in control whose
/// every live view has been closed for a while.
async fn count_clients(state: AppState, (org, project): (Uuid, Uuid), session: std::sync::Arc<Held>) {
  let mut written = None;
  let mut absent_since: Option<tokio::time::Instant> = None;
  loop {
    tokio::select! {
      () = session.clients_changed.notified() => {},
      () = tokio::time::sleep(CLIENTS_TICK) => {},
      () = session.ended.cancelled() => return,
    }
    let watching = session.watching();
    let streams = u32::try_from(session.streams.len().saturating_sub(session.wland_stream_count())).unwrap_or(u32::MAX);
    let clients = super::Clients {
      viewers: u32::try_from(watching.len()).unwrap_or(u32::MAX),
      cdp: if session.kind == SessionKind::Cdp { streams } else { 0 },
      mcp: if session.kind == SessionKind::Mcp { streams } else { 0 },
    };
    if written != Some(clients) {
      let result = async {
        let mut tx = state.db.begin().await?;
        sqlx::query!(
          "UPDATE browser_sessions SET clients = $2 WHERE id = $1 AND status = 'active'",
          session.id,
          json!(clients),
        )
        .execute(&mut *tx)
        .await?;
        publish(
          &mut *tx,
          org,
          Some(project),
          EventKind::SessionUpdated,
          json!({ "sessionId": session.id, "clients": clients }),
        )
        .await?;
        tx.commit().await
      }
      .await;
      if result.is_ok() {
        written = Some(clients);
      }
    }
    let driver = sqlx::query!(
      r#"SELECT s.driver_id, (SELECT u.name FROM users u WHERE u.id = s.driver_id) AS driver_name
         FROM browser_sessions s WHERE s.id = $1"#,
      session.id
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    let Some(driver) = driver.filter(|row| row.driver_id.is_some()) else {
      absent_since = None;
      continue;
    };
    if watching.contains(&driver.driver_id) {
      absent_since = None;
      continue;
    }
    let since = *absent_since.get_or_insert_with(tokio::time::Instant::now);
    if since.elapsed() < CONTROL_GRACE {
      continue;
    }
    absent_since = None;
    let released = async {
      let mut tx = state.db.begin().await?;
      release(
        &mut tx,
        org,
        project,
        session.id,
        driver.driver_id,
        driver.driver_name.as_deref(),
        "left",
      )
      .await?;
      tx.commit().await
    }
    .await;
    if let Err(error) = released {
      tracing::debug!(session = %session.id, %error, "could not let go of a session's control");
    }
  }
}

/// Names this replica as the session's relay, so its clients find it, and
/// tells the webhooks subscribed to `session.started` the first time.
/// `None` when the session has ended, else `(stop_requested, tunnel_id,
/// has_proxy, tunnel_changed)` so a connecting or reconnecting runner can
/// reconcile a mid-session tunnel change without emitting noise on normal
/// sessions.
async fn hold(state: &AppState, org: Uuid, id: Uuid) -> anyhow::Result<Option<(bool, Option<Uuid>, bool, bool)>> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"UPDATE browser_sessions SET relay_replica = $2, relay_url = $3, status = 'active',
              started_at = coalesce(started_at, now())
       WHERE id = $1 AND status IN ('starting', 'active')
       RETURNING stop_requested_at, project_id, kind, recorder, name, url, labels,
                 old.started_at IS NULL AS "first!""#,
    id,
    state.relay.replica,
    state.config.internal_url.as_ref().map(url::Url::as_str),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(row) = row.as_ref().filter(|row| row.first) {
    timeline(&mut *tx, id, "started", None, json!({})).await?;
    crate::notify::emit(
      &mut *tx,
      org,
      WebhookEvent::SessionStarted,
      json!({ "sessionId": id, "projectId": row.project_id, "kind": row.kind, "recorder": row.recorder,
              "name": row.name, "url": row.url, "labels": row.labels }),
    )
    .await?;
  }
  if let Some(row) = &row {
    publish(
      &mut *tx,
      org,
      Some(row.project_id),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "status": "active" }),
    )
    .await?;
  }
  let egress = if row.is_some() {
    // Static SQL with no user input (bound parameter only); keeps SQLX_OFFLINE green until `just prepare`.
    sqlx::query_as::<_, (Option<Uuid>, bool, bool)>(
      "SELECT tunnel_id, proxy IS NOT NULL,
              EXISTS (SELECT 1 FROM browser_session_events WHERE session_id = $1 AND kind = 'tunnel_changed')
       FROM browser_sessions WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or((None, false, false))
  } else {
    (None, false, false)
  };
  tx.commit().await?;
  Ok(row.map(|row| (row.stop_requested_at.is_some(), egress.0, egress.1, egress.2)))
}

/// Stops naming this replica as the relay, unless another took over.
async fn let_go(state: &AppState, org: Uuid, id: Uuid) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let left = sqlx::query!(
    "UPDATE browser_sessions SET relay_replica = NULL, relay_url = NULL
     WHERE id = $1 AND relay_replica = $2 RETURNING status, project_id",
    id,
    state.relay.replica,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(left) = left {
    publish(
      &mut *tx,
      org,
      Some(left.project_id),
      EventKind::SessionUpdated,
      json!({ "sessionId": id, "status": left.status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

fn encode_outgoing(outgoing: ferricheck_core::mux::Outgoing) -> Message {
  match outgoing {
    ferricheck_core::mux::Outgoing::Control(control) => {
      Message::Text(serde_json::to_string(&control).unwrap_or_default().into())
    },
    ferricheck_core::mux::Outgoing::Data(data) => Message::Binary(data.into()),
  }
}

/// Sends the runner its commands and the streams' messages, and a ping when
/// there are none. Drains up to [`RUNNER_BATCH_LIMIT`] ready messages per
/// flush in priority order (`view` > `commands` > `streams` > `ping`).
async fn write_runner(
  mut sink: futures::stream::SplitSink<WebSocket, Message>,
  mut outbox: crate::relay::Outbox,
  mut view: watch::Receiver<(u32, u32)>,
  ended: tokio_util::sync::CancellationToken,
) {
  let mut ping = tokio::time::interval(PING);
  // A runner that just connected learns at once whether anyone watches.
  view.mark_changed();
  loop {
    let first = tokio::select! {
      biased;
      () = ended.cancelled() => break,
      Ok(()) = view.changed() => {
        let (width, height) = *view.borrow_and_update();
        Message::Text(serde_json::to_string(&RecorderCommand::View { width, height }).unwrap_or_default().into())
      },
      command = outbox.commands.recv() => match command {
        Some(command) => Message::Text(serde_json::to_string(&command).unwrap_or_default().into()),
        None => break,
      },
      outgoing = outbox.streams.recv() => match outgoing {
        Some(outgoing) => encode_outgoing(outgoing),
        None => break,
      },
      _ = ping.tick() => Message::Ping(Bytes::new()),
    };
    if sink.feed(first).await.is_err() {
      break;
    }
    let mut disconnected = false;
    for _ in 1..RUNNER_BATCH_LIMIT {
      let next = if view.has_changed().unwrap_or(false) {
        let (width, height) = *view.borrow_and_update();
        Some(Message::Text(
          serde_json::to_string(&RecorderCommand::View { width, height })
            .unwrap_or_default()
            .into(),
        ))
      } else if let Some(command) = outbox.commands.try_recv() {
        Some(Message::Text(
          serde_json::to_string(&command).unwrap_or_default().into(),
        ))
      } else {
        match outbox.streams.try_recv() {
          Ok(outgoing) => Some(encode_outgoing(outgoing)),
          Err(tokio::sync::mpsc::error::TryRecvError::Empty) => None,
          Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
            disconnected = true;
            None
          },
        }
      };
      let Some(message) = next else {
        break;
      };
      if sink.feed(message).await.is_err() {
        let _ = sink.close().await;
        return;
      }
    }
    if sink.flush().await.is_err() || disconnected {
      break;
    }
  }
  let _ = sink.close().await;
}

/// What a change to the session asks of its runner.
#[derive(Debug, PartialEq)]
enum Signal {
  Command(RecorderCommand),
  Touch,
}

/// To stop when someone ended the session, to give up when it was
/// cancelled, to reset its idle timer when someone asked to keep it, to
/// move its limit when it was extended, to switch its tunnel, to read its
/// state for a request.
fn control(event: &crate::events::Event, id: Uuid) -> Option<Signal> {
  if !names(event, id) {
    return None;
  }
  let data = &event.data;
  match data["status"].as_str() {
    Some("cancelled" | "failed") => Some(Signal::Command(RecorderCommand::Cancel)),
    _ if data["stopRequested"] == true => Some(Signal::Command(RecorderCommand::Stop)),
    _ if data["touched"] == true => Some(Signal::Touch),
    _ => {
      if let Some(max_seconds) = data["maxSeconds"].as_u64().and_then(|max| u32::try_from(max).ok()) {
        return Some(Signal::Command(RecorderCommand::Extend { max_seconds }));
      }
      if data["tunnel"].is_object() {
        return Some(Signal::Command(RecorderCommand::SetTunnel {
          enabled: data["tunnel"]["enabled"] == true,
        }));
      }
      let fill = &data["fillSecret"];
      if let (Some(request), Some(name), Some(host)) = (
        fill["request"].as_str().and_then(|request| request.parse().ok()),
        fill["name"].as_str(),
        fill["host"].as_str(),
      ) {
        return Some(Signal::Command(RecorderCommand::FillSecret {
          request,
          name: name.to_owned(),
          host: host.to_owned(),
        }));
      }
      data["saveState"]
        .as_str()
        .and_then(|request| request.parse().ok())
        .map(|request| Signal::Command(RecorderCommand::SaveState { request }))
    },
  }
}

// ── finding the session ──

/// Where a client finds the session.
enum Hub {
  Ended,
  Here(std::sync::Arc<Held>),
  There(url::Url),
  /// Held by a replica with no internal address to reach it by.
  Unreachable,
  Waiting,
}

async fn hub(state: &AppState, id: Uuid) -> Hub {
  let row = sqlx::query!(
    "SELECT status, relay_replica, relay_url FROM browser_sessions WHERE id = $1",
    id
  )
  .fetch_optional(&state.db)
  .await;
  let row = match row {
    Ok(Some(row)) => row,
    Ok(None) => return Hub::Ended,
    // The next look decides; a database hiccup ends nothing.
    Err(_) => return Hub::Waiting,
  };
  if !OPEN.contains(&row.status.as_str()) {
    return Hub::Ended;
  }
  match (row.relay_replica, row.relay_url) {
    (Some(replica), _) if replica == state.relay.replica => state.relay.get(id).map_or(Hub::Waiting, Hub::Here),
    (Some(_), Some(address)) => address.parse().map_or(Hub::Unreachable, Hub::There),
    (Some(_), None) => Hub::Unreachable,
    (None, _) => Hub::Waiting,
  }
}

/// Resolves when the session changes, or when events were missed.
async fn changed(events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::events::Event>>, id: Uuid) {
  loop {
    match events.recv().await {
      Ok(event) if names(&event, id) => return,
      Ok(_) => {},
      Err(_) => return,
    }
  }
}

const UNREACHABLE: &str = "Another server replica holds this session, and this one has no FERRICHECK_INTERNAL_URL \
                           to reach it by. Ask your administrator to set it on every replica.";

/// Where an endpoint's client meets the session.
enum Found {
  Here(std::sync::Arc<Held>),
  There(url::Url),
  /// Why there is nothing to connect to.
  Gone(&'static str),
}

/// Waits up to `patience` for the session's runner to connect somewhere.
async fn find(state: &AppState, id: Uuid, patience: Duration) -> Found {
  let mut events = state.hub.subscribe();
  let deadline = tokio::time::Instant::now() + patience;
  loop {
    match hub(state, id).await {
      Hub::Ended => return Found::Gone("the session has ended"),
      Hub::Here(session) => return Found::Here(session),
      Hub::There(address) => return Found::There(address),
      Hub::Unreachable => return Found::Gone(UNREACHABLE),
      Hub::Waiting => {},
    }
    tokio::select! {
      () = changed(&mut events, id) => {},
      () = tokio::time::sleep(Duration::from_secs(5)) => {},
      () = tokio::time::sleep_until(deadline) => return Found::Gone("the session's browser did not start in time"),
      () = state.shutdown.cancelled() => return Found::Gone("the server is shutting down"),
    }
  }
}

// ── the live view ──

/// What a viewer's input may do.
#[derive(Debug, Clone, Copy)]
struct Rights {
  /// The person watching, whose input counts only while they hold control.
  viewer: Option<Uuid>,
  /// Take control at all: whoever started the session, or a project admin.
  drive: bool,
  /// Use the recorder's controls: the session records.
  record: bool,
  /// Checked already by the replica that relayed the viewer here.
  relayed: bool,
}

fn current(driver: &watch::Receiver<Option<Uuid>>) -> Option<Uuid> {
  *driver.borrow()
}

/// The person in control of session `id` as it changes, read from its row
/// whenever a change to it names its driver.
fn follow_driver(state: &AppState, id: Uuid) -> (watch::Receiver<Option<Uuid>>, tokio::task::JoinHandle<()>) {
  let (sender, receiver) = watch::channel(None);
  let state = state.clone();
  let task = tokio::spawn(async move {
    let mut events = state.hub.subscribe();
    let read = || async {
      sqlx::query_scalar!("SELECT driver_id FROM browser_sessions WHERE id = $1", id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
        .flatten()
    };
    sender.send_replace(read().await);
    loop {
      match events.recv().await {
        Ok(event) if names(&event, id) && event.data.get("driver").is_some() => {
          sender.send_replace(read().await);
        },
        Ok(_) => {},
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
          sender.send_replace(read().await);
        },
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
      }
      if sender.is_closed() {
        return;
      }
    }
  });
  (receiver, task)
}

/// Watch a session live.
///
/// A session's live view: binary messages are screencast frames (an 8-byte
/// header holding the viewport's width and height as big-endian `u32`s,
/// then a JPEG), text messages are `RecorderUpdate`s. The person holding
/// control (`POST .../control`) drives the page by sending
/// `RecorderCommand`s as text; anyone else in the project watches. Every
/// viewer says how large it shows the frames, as `view` here and as a
/// `view` message whenever that changes, and frames are sent at the largest
/// size any viewer shows; a viewer that never says is sent them at the
/// page's own size.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/socket", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ViewQuery),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn socket(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(view): Query<ViewQuery>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  live_view(state, access, id, view.size()?, &headers, upgrade).await
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ViewQuery {
  /// The device pixels the viewer shows frames at, `<width>x<height>`;
  /// `0x0` for a viewer that shows none yet.
  view: Option<String>,
}

impl ViewQuery {
  fn size(&self) -> ApiResult<(u32, u32)> {
    let Some(view) = &self.view else {
      return Ok(crate::relay::FULL_VIEW);
    };
    parse_view(view).ok_or_else(|| ApiError::invalid("view", "view is <width>x<height> in device pixels"))
  }
}

fn parse_view(view: &str) -> Option<(u32, u32)> {
  let (width, height) = view.split_once('x')?;
  let size = (width.parse().ok()?, height.parse().ok()?);
  (size.0 <= ferricheck_core::recording::MAX_VIEW && size.1 <= ferricheck_core::recording::MAX_VIEW).then_some(size)
}

fn current_view(view: &parking_lot::Mutex<(u32, u32)>) -> (u32, u32) {
  *view.lock()
}

/// Result of parsing a single viewer text frame in one JSON pass.
#[derive(Debug, PartialEq)]
enum ParsedViewerMessage {
  View(u32, u32),
  Ping(u64),
  Command(RecorderCommand),
  /// A message variant from a newer web app: dropped quietly.
  Unknown,
  /// Malformed JSON or an invalid `view` message.
  Invalid(String),
}

/// Parses an incoming viewer WebSocket text frame in a single pass.
/// Only inspects the JSON `type` field on the error path so valid frames
/// perform zero extra `serde_json::Value` heap allocations.
fn parse_viewer_message(text: &str) -> ParsedViewerMessage {
  match serde_json::from_str::<RecorderCommand>(text) {
    Ok(command @ RecorderCommand::View { width, height }) => match command.validate() {
      Ok(()) => ParsedViewerMessage::View(width, height),
      Err(err) => ParsedViewerMessage::Invalid(err),
    },
    Ok(RecorderCommand::Ping { t }) => ParsedViewerMessage::Ping(t),
    Ok(command) => ParsedViewerMessage::Command(command),
    Err(error) => {
      if unknown_variant_error(&error, text) {
        ParsedViewerMessage::Unknown
      } else {
        ParsedViewerMessage::Invalid(format!("could not read the message: {error}"))
      }
    },
  }
}

fn unknown_variant_error(error: &serde_json::Error, text: &str) -> bool {
  #[derive(serde::Deserialize)]
  struct TypeTag<'a> {
    #[serde(rename = "type", borrow)]
    _kind: std::borrow::Cow<'a, str>,
  }
  error.to_string().starts_with("unknown variant") && serde_json::from_str::<TypeTag<'_>>(text).is_ok()
}

/// The live view's socket.
async fn live_view(
  state: AppState,
  access: ProjectAccess,
  id: Uuid,
  view: (u32, u32),
  headers: &HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  same_origin(&state, &access, headers)?;
  let session = load(&state, &access, id).await?;
  let needed = action(session.recorder);
  access.allow(needed)?;
  let rights = Rights {
    viewer: access.actor.user_id(),
    drive: session.can.contains(&super::SessionAction::Drive),
    record: session.recorder,
    relayed: false,
  };
  // A viewer who may drive holds the socket only while they still may; one
  // who loses it is cut off and reconnects to watch.
  let watching = crate::auth::Holder::of(&access, access.project_id);
  let holder = if rights.drive {
    watching.driving(super::starter_of(&session))
  } else {
    watching
  };
  Ok(upgrade.max_message_size(MAX_COMMAND).on_upgrade(move |socket| {
    crate::auth::guarded(
      state.clone(),
      holder,
      needed,
      serve_client(state, id, rights, view, socket),
    )
  }))
}

/// A browser sends cookies with a cross-site WebSocket too, and the
/// handshake is a GET, which the cookie check lets through.
fn same_origin(state: &AppState, access: &ProjectAccess, headers: &HeaderMap) -> ApiResult<()> {
  if matches!(access.actor, Actor::User { .. }) {
    let origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
    if origin != Some(state.config.public_origin().as_str()) {
      return Err(ApiError::Forbidden("cross-origin request refused"));
    }
  }
  Ok(())
}

/// Why a viewer stopped.
enum Left {
  /// The person hung up.
  Client,
  /// The runner's side went; look for it again.
  Runner,
}

/// A viewer's socket, its two directions apart: input is read while a frame
/// is still on its way out, so a slow link costs the viewer frames, never
/// the person's clicks and keys.
type Sink = futures::stream::SplitSink<WebSocket, Message>;
type Stream = futures::stream::SplitStream<WebSocket>;

async fn send(sink: &mut Sink, update: &RecorderUpdate) -> bool {
  let text = serde_json::to_string(update).unwrap_or_default();
  sink.send(Message::Text(text.into())).await.is_ok()
}

async fn serve_client(state: AppState, id: Uuid, rights: Rights, view: (u32, u32), socket: WebSocket) {
  let (driver, follower) = follow_driver(&state, id);
  let (mut sink, mut stream) = socket.split();
  let view = parking_lot::Mutex::new(view);
  serve_client_following(&state, id, rights, &driver, &view, &mut sink, &mut stream).await;
  follower.abort();
}

async fn serve_client_following(
  state: &AppState,
  id: Uuid,
  rights: Rights,
  driver: &watch::Receiver<Option<Uuid>>,
  view: &parking_lot::Mutex<(u32, u32)>,
  sink: &mut Sink,
  stream: &mut Stream,
) {
  let state = state.clone();
  let mut events = state.hub.subscribe();
  let mut told_waiting = false;
  let mut told_unreachable = false;
  loop {
    let wait = match hub(&state, id).await {
      Hub::Ended => {
        let _ = sink
          .send(Message::Close(Some(CloseFrame {
            code: 1000,
            reason: "the session ended".into(),
          })))
          .await;
        return;
      },
      Hub::Here(session) => {
        told_waiting = false;
        if matches!(
          serve_viewer(sink, stream, &session, &state, rights, driver, view).await,
          Left::Client
        ) {
          return;
        }
        false
      },
      Hub::There(address) => match upstream(
        &state,
        &address,
        id,
        Purpose::Socket,
        rights.viewer,
        Some(current_view(view)),
      )
      .await
      {
        Ok(upstream) => {
          told_waiting = false;
          if matches!(
            proxy(sink, stream, upstream, (&state, id), rights, driver, view).await,
            Left::Client
          ) {
            return;
          }
          false
        },
        Err(error) => {
          tracing::warn!(session = %id, %address, error = %format!("{error:#}"), "could not reach the replica relaying a session");
          true
        },
      },
      Hub::Unreachable => {
        if !told_unreachable {
          told_unreachable = true;
          let notice = RecorderUpdate::Notice {
            message: UNREACHABLE.to_owned(),
          };
          if !send(sink, &notice).await {
            return;
          }
        }
        true
      },
      Hub::Waiting => true,
    };
    // The runner's side just went: look again at once, since the session
    // may have ended or moved rather than be waiting.
    if !wait {
      continue;
    }
    if !told_waiting {
      told_waiting = true;
      if !send(sink, &RecorderUpdate::Waiting).await {
        return;
      }
    }
    tokio::select! {
      () = changed(&mut events, id) => {},
      message = stream.next() => match message {
        // Input with nobody to take it is dropped, though the viewer's size
        // is kept for when the session is here and RTT pings still answer.
        Some(Ok(Message::Text(text))) => match parse_viewer_message(&text) {
          ParsedViewerMessage::View(width, height) => {
            *view.lock() = (width, height);
          },
          ParsedViewerMessage::Ping(t) if !send(sink, &RecorderUpdate::Pong { t }).await => return,
          _ => {},
        },
        None | Some(Err(_) | Ok(Message::Close(_))) => return,
        Some(Ok(_)) => {},
      },
      () = tokio::time::sleep(Duration::from_secs(5)) => {},
      () = state.shutdown.cancelled() => return,
    }
  }
}

/// Checks an already-parsed command against `rights` and the current driver,
/// re-checking the session row (with a per-viewer cooldown) when the cached
/// driver disagrees so a click made right after taking control still lands.
async fn checked(
  state: &AppState,
  id: Uuid,
  command: RecorderCommand,
  rights: Rights,
  driver: &watch::Receiver<Option<Uuid>>,
  last_recheck: &mut Option<tokio::time::Instant>,
) -> Result<RecorderCommand, String> {
  let cached = current(driver);
  match check_command(&command, rights, cached) {
    Ok(()) => Ok(command),
    Err(err) if rights.drive && !rights.relayed && cached != rights.viewer && command.validate().is_ok() => {
      let now = tokio::time::Instant::now();
      if last_recheck.is_some_and(|at| now.duration_since(at) < DRIVER_RECHECK_COOLDOWN) {
        return Err(err);
      }
      *last_recheck = Some(now);
      let fresh = sqlx::query_scalar!("SELECT driver_id FROM browser_sessions WHERE id = $1", id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
        .flatten();
      check_command(&command, rights, fresh).map(|()| command)
    },
    Err(err) => Err(err),
  }
}

fn check_command(command: &RecorderCommand, rights: Rights, driver: Option<Uuid>) -> Result<(), String> {
  command.validate()?;
  if !rights.relayed {
    if !rights.drive {
      return Err("only whoever started this session, or a project admin, can take control of it".to_owned());
    }
    match driver {
      Some(driver) if Some(driver) == rights.viewer => {},
      Some(_) => return Err("someone else is in control of this session".to_owned()),
      None => return Err("take control of the session to drive it".to_owned()),
    }
  }
  let recorder_only = matches!(
    command,
    RecorderCommand::Mode { .. } | RecorderCommand::Assert { .. } | RecorderCommand::Stop
  );
  if recorder_only && !rights.record {
    return Err("this session does not record; end it from the sessions page or the API".to_owned());
  }
  Ok(())
}

#[cfg(test)]
fn unknown_kind(text: &str) -> bool {
  matches!(parse_viewer_message(text), ParsedViewerMessage::Unknown)
}

#[cfg(test)]
fn command(text: &str, rights: Rights, driver: Option<Uuid>) -> Result<RecorderCommand, String> {
  let command: RecorderCommand =
    serde_json::from_str(text).map_err(|error| format!("could not read the message: {error}"))?;
  check_command(&command, rights, driver).map(|()| command)
}

fn encode_update(update: &RecorderUpdate) -> Message {
  Message::Text(serde_json::to_string(update).unwrap_or_default().into())
}

async fn feed_snapshot(sink: &mut Sink, session: &Held) -> bool {
  let initial = session.snapshot();
  if initial.is_empty() {
    return true;
  }
  for update in &initial {
    if sink.feed(encode_update(update)).await.is_err() {
      return false;
    }
  }
  sink.flush().await.is_ok()
}

/// Feeds `first` plus up to `VIEWER_UPDATE_BATCH_LIMIT - 1` immediately ready
/// updates and flushes once, returning `Some(Left)` if the viewer or runner
/// disconnected.
async fn flush_viewer_updates(
  sink: &mut Sink,
  session: &Held,
  updates: &mut tokio::sync::broadcast::Receiver<RecorderUpdate>,
  first: Result<RecorderUpdate, tokio::sync::broadcast::error::RecvError>,
) -> Option<Left> {
  match first {
    Ok(update) => {
      if sink.feed(encode_update(&update)).await.is_err() {
        return Some(Left::Client);
      }
      let mut lagged = false;
      let mut closed = false;
      for _ in 1..VIEWER_UPDATE_BATCH_LIMIT {
        match updates.try_recv() {
          Ok(next) => {
            if sink.feed(encode_update(&next)).await.is_err() {
              return Some(Left::Client);
            }
          },
          Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
          Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
            lagged = true;
            break;
          },
          Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
            closed = true;
            break;
          },
        }
      }
      if lagged {
        for snap in session.snapshot() {
          if sink.feed(encode_update(&snap)).await.is_err() {
            return Some(Left::Client);
          }
        }
      }
      if sink.flush().await.is_err() {
        return Some(Left::Client);
      }
      closed.then_some(Left::Runner)
    },
    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
      (!feed_snapshot(sink, session).await).then_some(Left::Client)
    },
    Err(tokio::sync::broadcast::error::RecvError::Closed) => Some(Left::Runner),
  }
}

/// Relays between a viewer's socket and the session held here: the newest
/// frame whenever the socket can take one, every update, and its input,
/// read alongside whatever is being sent.
async fn serve_viewer(
  sink: &mut Sink,
  stream: &mut Stream,
  session: &std::sync::Arc<Held>,
  state: &AppState,
  rights: Rights,
  driver: &watch::Receiver<Option<Uuid>>,
  view: &parking_lot::Mutex<(u32, u32)>,
) -> Left {
  let counted = session.viewer(rights.viewer, *view.lock());
  let (mut frames, mut updates) = session.watch();
  let (notices, mut refused) = tokio::sync::mpsc::channel::<String>(NOTICE_QUEUE);
  let (pong_tx, mut pongs) = tokio::sync::mpsc::channel::<u64>(PONG_QUEUE);
  let read = async {
    let mut last_recheck: Option<tokio::time::Instant> = None;
    loop {
      match stream.next().await {
        Some(Ok(Message::Text(text))) => match parse_viewer_message(&text) {
          ParsedViewerMessage::View(width, height) => {
            *view.lock() = (width, height);
            counted.view(width, height);
          },
          ParsedViewerMessage::Ping(t) => {
            let _ = pong_tx.try_send(t);
          },
          ParsedViewerMessage::Command(cmd) => {
            match checked(state, session.id, cmd, rights, driver, &mut last_recheck).await {
              Ok(cmd) => {
                if !session.command(cmd).await {
                  return Left::Runner;
                }
              },
              // Refusals are only notices: one lost to a full queue costs nothing.
              Err(message) => {
                let _ = notices.try_send(message);
              },
            }
          },
          ParsedViewerMessage::Unknown => {
            tracing::debug!(session = %session.id, "dropped a live view message of a kind this version does not know");
          },
          ParsedViewerMessage::Invalid(message) => {
            let _ = notices.try_send(message);
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => return Left::Client,
        Some(Ok(_)) => {},
      }
    }
  };
  let write = async {
    if !feed_snapshot(sink, session).await {
      return Left::Client;
    }
    let mut ping = tokio::time::interval(PING);
    loop {
      tokio::select! {
        biased;
        () = session.ended.cancelled() => return Left::Runner,
        () = state.shutdown.cancelled() => return Left::Client,
        changed = frames.changed() => {
          if changed.is_err() {
            return Left::Runner;
          }
          let frame = frames.borrow_and_update().clone();
          if let Some(frame) = frame
            && sink.send(Message::Binary(frame)).await.is_err()
          {
            return Left::Client;
          }
        },
        Some(t) = pongs.recv() => {
          if !send(sink, &RecorderUpdate::Pong { t }).await {
            return Left::Client;
          }
        },
        Some(message) = refused.recv() => {
          if !send(sink, &RecorderUpdate::Notice { message }).await {
            return Left::Client;
          }
        },
        update = updates.recv() => {
          if let Some(left) = flush_viewer_updates(sink, session, &mut updates, update).await {
            return left;
          }
        },
        _ = ping.tick() => {
          if sink.send(Message::Ping(Bytes::new())).await.is_err() {
            return Left::Client;
          }
        },
      }
    }
  };
  tokio::select! {
    left = read => left,
    left = write => left,
  }
}

/// What a replica asks another replica's socket or request for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
  Socket,
  Cdp,
  Mcp,
  Wland,
  Command,
  Devtools,
}

impl Purpose {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Socket => "socket",
      Self::Cdp => "cdp",
      Self::Mcp => "mcp",
      Self::Wland => "wland",
      Self::Command => "command",
      Self::Devtools => "devtools",
    }
  }
}

/// A token another replica presents to reach `purpose` of session `id`
/// here, sealed with the key every replica shares.
fn relay_token(crypto: &Crypto, id: Uuid, purpose: Purpose) -> anyhow::Result<String> {
  crate::relay::relay_token(crypto, id, purpose.as_str())
}

fn relay_token_valid(crypto: &Crypto, token: &str, id: Uuid, purpose: Purpose) -> bool {
  crate::relay::relay_token_valid(crypto, token, id, purpose.as_str())
}

fn relayed(state: &AppState, headers: &HeaderMap, id: Uuid, purpose: Purpose) -> ApiResult<std::sync::Arc<Held>> {
  let token = headers
    .get(RELAY_TOKEN_HEADER)
    .and_then(|value| value.to_str().ok())
    .ok_or(ApiError::Unauthenticated)?;
  if !relay_token_valid(&state.crypto, token, id, purpose) {
    return Err(ApiError::Unauthenticated);
  }
  state.relay.get(id).ok_or(ApiError::NotFound("session"))
}

/// Dispatches `cmd` to the runner holding session `id` (locally or via the
/// holding replica's internal command endpoint).
pub(crate) async fn dispatch_command(state: &AppState, id: Uuid, cmd: RecorderCommand) -> ApiResult<()> {
  match hub(state, id).await {
    Hub::Here(session) => {
      if session.command(cmd).await {
        Ok(())
      } else {
        Err(ApiError::Conflict("the session is not live".to_owned()))
      }
    },
    Hub::There(address) => {
      let url = address
        .join(&format!("internal/v1/sessions/{id}/command"))
        .map_err(anyhow::Error::from)?;
      let response = state
        .relay
        .http
        .post(url)
        .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, Purpose::Command)?)
        .json(&cmd)
        .send()
        .await
        .map_err(|error| {
          ApiError::Unavailable(format!("the replica holding the session could not be reached: {error}"))
        })?;
      if response.status().is_success() {
        Ok(())
      } else if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::CONFLICT) {
        Err(ApiError::Conflict("the session is not live".to_owned()))
      } else {
        Err(ApiError::Unavailable(format!(
          "the replica holding the session answered with {}",
          response.status()
        )))
      }
    },
    Hub::Ended => Err(ApiError::Conflict("the session has ended".to_owned())),
    Hub::Waiting => Err(ApiError::Conflict("the session is not live".to_owned())),
    Hub::Unreachable => Err(ApiError::Unavailable(UNREACHABLE.to_owned())),
  }
}

/// Reads the live `DevTools` and recorder state for session `id` from the
/// replica holding its runner, or `None` if no runner is attached.
pub(crate) async fn read_live_state(state: &AppState, id: Uuid) -> ApiResult<Option<crate::relay::LiveDevtools>> {
  match hub(state, id).await {
    Hub::Here(session) => Ok(Some(session.live_state())),
    Hub::There(address) => {
      let url = address
        .join(&format!("internal/v1/sessions/{id}/devtools"))
        .map_err(anyhow::Error::from)?;
      let response = state
        .relay
        .http
        .get(url)
        .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, Purpose::Devtools)?)
        .send()
        .await
        .map_err(|error| {
          ApiError::Unavailable(format!("the replica holding the session could not be reached: {error}"))
        })?;
      if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
      }
      if !response.status().is_success() {
        return Err(ApiError::Unavailable(format!(
          "the replica holding the session answered with {}",
          response.status()
        )));
      }
      let live = response
        .json::<crate::relay::LiveDevtools>()
        .await
        .map_err(|error| ApiError::Unavailable(format!("could not read live state from holding replica: {error}")))?;
      Ok(Some(live))
    },
    Hub::Ended | Hub::Waiting => Ok(None),
    Hub::Unreachable => Err(ApiError::Unavailable(UNREACHABLE.to_owned())),
  }
}

/// Receives a validated command from another replica for a session held here.
async fn internal_command(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
  crate::extract::Json(cmd): crate::extract::Json<RecorderCommand>,
) -> ApiResult<StatusCode> {
  let session = relayed(&state, &headers, id, Purpose::Command)?;
  if !session.command(cmd).await {
    return Err(ApiError::Conflict("the session's runner is not connected".to_owned()));
  }
  Ok(StatusCode::NO_CONTENT)
}

/// Returns a live `DevTools` snapshot for a session held here to another replica.
async fn internal_devtools(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
) -> ApiResult<crate::extract::Json<crate::relay::LiveDevtools>> {
  let session = relayed(&state, &headers, id, Purpose::Devtools)?;
  Ok(crate::extract::Json(session.live_state()))
}

async fn upstream(
  state: &AppState,
  address: &url::Url,
  id: Uuid,
  purpose: Purpose,
  viewer: Option<Uuid>,
  view: Option<(u32, u32)>,
) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
  let mut url = address.join(&format!("internal/v1/sessions/{id}/{}", purpose.as_str()))?;
  if let Some(viewer) = viewer {
    url.query_pairs_mut().append_pair("viewer", &viewer.to_string());
  }
  if let Some((width, height)) = view {
    url.query_pairs_mut().append_pair("view", &format!("{width}x{height}"));
  }
  let request = state
    .relay
    .http
    .get(url)
    .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, purpose)?);
  ferricheck_core::recording::websocket(request).await
}

async fn flush_proxy_texts(
  sink: &mut Sink,
  text_rx: &mut tokio::sync::mpsc::Receiver<String>,
  first: Option<String>,
) -> Option<Left> {
  let Some(first) = first else {
    return Some(Left::Runner);
  };
  if sink.feed(Message::Text(first.into())).await.is_err() {
    return Some(Left::Client);
  }
  let mut closed = false;
  for _ in 1..VIEWER_UPDATE_BATCH_LIMIT {
    match text_rx.try_recv() {
      Ok(next) => {
        if sink.feed(Message::Text(next.into())).await.is_err() {
          return Some(Left::Client);
        }
      },
      Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
      Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
        closed = true;
        break;
      },
    }
  }
  if sink.flush().await.is_err() {
    return Some(Left::Client);
  }
  closed.then_some(Left::Runner)
}

async fn pump_proxy_down(
  mut down: futures::stream::SplitStream<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>>,
  frame_tx: watch::Sender<Option<Bytes>>,
  text_tx: tokio::sync::mpsc::Sender<String>,
) -> Left {
  while let Some(message) = down.next().await {
    match message {
      Ok(Upstream::Binary(frame)) => {
        frame_tx.send_replace(Some(frame));
      },
      Ok(Upstream::Text(text)) => {
        if text_tx.send(text.as_str().to_owned()).await.is_err() {
          break;
        }
      },
      Ok(Upstream::Close(_)) | Err(_) => break,
      Ok(_) => {},
    }
  }
  Left::Runner
}

/// Relays between a viewer's socket here and the session on another
/// replica, each direction on its own. Binary frames are conflated through
/// a local latest-frame slot so slow viewer links never queue stale frames,
/// while RTT pings are answered locally without an extra hop.
async fn proxy(
  sink: &mut Sink,
  stream: &mut Stream,
  upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  (state, id): (&AppState, Uuid),
  rights: Rights,
  driver: &watch::Receiver<Option<Uuid>>,
  view: &parking_lot::Mutex<(u32, u32)>,
) -> Left {
  let (mut up, down) = upstream.split();
  let (notices, mut refused) = tokio::sync::mpsc::channel::<String>(NOTICE_QUEUE);
  let (pong_tx, mut pongs) = tokio::sync::mpsc::channel::<u64>(PONG_QUEUE);
  let (frame_tx, mut frame_rx) = watch::channel::<Option<Bytes>>(None);
  let (text_tx, mut text_rx) = tokio::sync::mpsc::channel::<String>(PROXY_TEXT_QUEUE);
  let pump_down = pump_proxy_down(down, frame_tx, text_tx);
  let read = async {
    let mut last_recheck: Option<tokio::time::Instant> = None;
    loop {
      match stream.next().await {
        Some(Ok(Message::Text(text))) => match parse_viewer_message(&text) {
          ParsedViewerMessage::View(width, height) => {
            *view.lock() = (width, height);
            if up.send(Upstream::Text(text.as_str().into())).await.is_err() {
              return Left::Runner;
            }
          },
          ParsedViewerMessage::Ping(t) => {
            let _ = pong_tx.try_send(t);
          },
          ParsedViewerMessage::Command(cmd) => match checked(state, id, cmd, rights, driver, &mut last_recheck).await {
            Ok(_) => {
              if up.send(Upstream::Text(text.as_str().into())).await.is_err() {
                return Left::Runner;
              }
            },
            Err(message) => {
              let _ = notices.try_send(message);
            },
          },
          ParsedViewerMessage::Unknown => {
            tracing::debug!(session = %id, "dropped a live view message of a kind this version does not know");
          },
          ParsedViewerMessage::Invalid(message) => {
            let _ = notices.try_send(message);
          },
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => {
          let _ = up.close().await;
          return Left::Client;
        },
        Some(Ok(_)) => {},
      }
    }
  };
  let write = async {
    let mut ping = tokio::time::interval(PING);
    loop {
      tokio::select! {
        biased;
        () = state.shutdown.cancelled() => return Left::Client,
        changed = frame_rx.changed() => {
          if changed.is_err() {
            return Left::Runner;
          }
          let frame = frame_rx.borrow_and_update().clone();
          if let Some(frame) = frame
            && sink.send(Message::Binary(frame)).await.is_err()
          {
            return Left::Client;
          }
        },
        Some(t) = pongs.recv() => {
          if !send(sink, &RecorderUpdate::Pong { t }).await {
            return Left::Client;
          }
        },
        Some(message) = refused.recv() => {
          if !send(sink, &RecorderUpdate::Notice { message }).await {
            return Left::Client;
          }
        },
        text = text_rx.recv() => {
          if let Some(left) = flush_proxy_texts(sink, &mut text_rx, text).await {
            return left;
          }
        },
        _ = ping.tick() => {
          if sink.send(Message::Ping(Bytes::new())).await.is_err() {
            return Left::Client;
          }
        },
      }
    }
  };
  tokio::select! {
    left = read => left,
    left = write => left,
    left = pump_down => left,
  }
}

#[derive(serde::Deserialize)]
struct Relayed {
  viewer: Option<Uuid>,
  view: Option<String>,
}

/// The live view another replica opens to relay a viewer of a session held
/// here; that replica checked what the viewer may do, and says who they
/// are so the viewer counts here.
async fn internal_socket(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  Query(relayed_for): Query<Relayed>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let session = relayed(&state, &headers, id, Purpose::Socket)?;
  let rights = Rights {
    viewer: relayed_for.viewer,
    drive: true,
    record: true,
    relayed: true,
  };
  let (_, unchecked) = watch::channel::<Option<Uuid>>(None);
  let view = parking_lot::Mutex::new(
    relayed_for
      .view
      .as_deref()
      .and_then(parse_view)
      .unwrap_or(crate::relay::FULL_VIEW),
  );
  Ok(
    upgrade
      .max_message_size(MAX_COMMAND)
      .on_upgrade(move |socket| async move {
        let (mut sink, mut stream) = socket.split();
        serve_viewer(&mut sink, &mut stream, &session, &state, rights, &unchecked, &view).await;
        let _ = sink.send(Message::Close(None)).await;
      }),
  )
}

// ── the endpoints ──

/// Refusals of a viewer's input waiting to be told.
const NOTICE_QUEUE: usize = 16;

/// Who connects to a session's endpoint: the holder of a connect URL's
/// token, or a caller of the API.
pub enum EndpointCaller {
  Token {
    session: Uuid,
    endpoint: SessionKind,
    org: Uuid,
    project: Uuid,
    minter: Minter,
    ip: Option<std::net::IpAddr>,
  },
  Access(Box<ProjectAccess>),
}

fn query_token(parts: &Parts) -> Option<String> {
  let query = parts.uri.query()?;
  url::form_urlencoded::parse(query.as_bytes())
    .find(|(name, _)| name == "token")
    .map(|(_, value)| value.into_owned())
}

impl FromRequestParts<AppState> for EndpointCaller {
  type Rejection = ApiError;

  async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
    let bearer = crate::auth::bearer(parts)
      .filter(|token| {
        token
          .strip_prefix(CONNECT_TOKEN_PREFIX)
          .is_some_and(|rest| rest.starts_with('_'))
      })
      .map(str::to_owned);
    let Some(token) = query_token(parts).or(bearer) else {
      return Ok(Self::Access(Box::new(
        ProjectAccess::from_request_parts(parts, state).await?,
      )));
    };
    let params = RawPathParams::from_request_parts(parts, state)
      .await
      .map_err(|_| ApiError::Unauthenticated)?;
    let param = |name: &str| {
      params
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
    };
    let (slug, project, id) = (
      param("org"),
      param("project"),
      param("id").and_then(|id| id.parse::<Uuid>().ok()),
    );
    let row = sqlx::query!(
      r#"SELECT t.session_id, t.endpoint, o.slug, o.id AS org_id, p.slug AS project_slug, p.id AS project_id,
                t.created_by, t.api_key_id, t.agent_grant_id,
                (SELECT k.ci_job FROM api_keys k WHERE k.id = t.api_key_id) AS api_key_job
         FROM browser_session_tokens t
         JOIN browser_sessions s ON s.id = t.session_id
         JOIN organizations o ON o.id = s.org_id AND o.deletion_requested_at IS NULL
         JOIN projects p ON p.id = s.project_id
         WHERE t.token_hash = $1 AND t.expires_at > now()"#,
      hash_token(&token),
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthenticated)?;
    // A token opens its own session's endpoint and nothing else; any other
    // answers as no credential at all.
    let own_project = project
      .as_deref()
      .is_some_and(|named| named == row.project_slug || named == row.project_id.to_string());
    if slug.as_deref() != Some(row.slug.as_str()) || !own_project || id != Some(row.session_id) {
      return Err(ApiError::Unauthenticated);
    }
    // A connect URL drives the browser as whoever minted it: member access.
    let client = crate::auth::Client::of(parts, state);
    if !crate::network::admits(state, row.org_id, client.ip).await? {
      let actor = crate::api::audit::Actor {
        user: row.created_by,
        key: row.api_key_id,
        method: if row.api_key_id.is_some() { "api_key" } else { "session" },
        client: Some(&client),
      };
      let route = parts
        .extensions
        .get::<axum::extract::MatchedPath>()
        .map(axum::extract::MatchedPath::as_str);
      return Err(crate::network::refuse(state, row.org_id, client.ip, actor, route, parts.method.as_str()).await?);
    }
    Ok(Self::Token {
      session: row.session_id,
      endpoint: row.endpoint.parse()?,
      org: row.org_id,
      project: row.project_id,
      minter: Minter {
        user: row.created_by,
        key: row.api_key_id,
        grant: row.agent_grant_id,
        job: row.api_key_job,
      },
      ip: client.ip,
    })
  }
}

/// Checks that `caller` may use `endpoint` of session `id` now, answering
/// who holds the connection and what it must stay allowed to do.
async fn authorize(
  state: &AppState,
  caller: EndpointCaller,
  id: Uuid,
  endpoint: SessionKind,
  headers: &HeaderMap,
) -> ApiResult<(crate::auth::Holder, crate::access::ProjectAction)> {
  match caller {
    EndpointCaller::Token {
      session,
      endpoint: granted,
      org,
      project,
      minter,
      ip,
    } => {
      if session != id || granted != endpoint {
        return Err(ApiError::Unauthenticated);
      }
      let session = sqlx::query!(
        r#"SELECT s.status = ANY($2) AS "open!", s.recorder, s.created_by, s.api_key_id, p.slug,
                  (SELECT k.ci_job FROM api_keys k WHERE k.id = s.api_key_id) AS api_key_job,
                  p.archived_at IS NOT NULL AS "archived!"
           FROM browser_sessions s JOIN projects p ON p.id = s.project_id WHERE s.id = $1"#,
        id,
        &OPEN.map(str::to_owned),
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or(ApiError::Unauthenticated)?;
      // The URL drives the session for whoever minted it, so it holds only
      // while they could still drive it themselves, by the rule `drivable`
      // and every recheck apply.
      let action = action(session.recorder);
      let starter = crate::auth::Opener {
        user: session.created_by,
        key: session.api_key_id,
        job: session.api_key_job,
      };
      let may = crate::auth::standing_now(state, org, project, minter)
        .await?
        .is_some_and(|standing| crate::auth::may_drive(standing, action, minter, starter));
      if !may {
        return Err(ApiError::Unauthenticated);
      }
      if session.archived {
        return Err(crate::auth::archived(&session.slug));
      }
      if !session.open {
        return Err(ApiError::Gone("the session has ended".to_owned()));
      }
      let holder = crate::auth::Holder {
        org,
        project,
        minter,
        session: None,
        ip,
        network_exempt: false,
        drives: Some(starter),
      };
      Ok((holder, action))
    },
    EndpointCaller::Access(access) => {
      same_origin(state, &access, headers)?;
      let session = drivable(state, &access, id).await?;
      if session.kind != endpoint {
        return Err(ApiError::NotFound("endpoint"));
      }
      if !session.status.open() {
        return Err(ApiError::Gone("the session has ended".to_owned()));
      }
      Ok((
        crate::auth::Holder::of(&access, access.project_id).driving(super::starter_of(&session)),
        action(session.recorder),
      ))
    },
  }
}

/// Connect to a session over CDP.
///
/// A `cdp` session's `DevTools` endpoint: a WebSocket a CDP client
/// (`connectOverCDP`, `ferridriver test --connect`) dials, relayed message
/// for message to the browser. Takes the token of a connect URL as
/// `?token=`, an API key or an MCP client's access token with
/// `sessions:run`. A session not started yet is waited for.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 101, description = "Switches to a WebSocket")))]
async fn cdp(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  let (holder, needed) = authorize(&state, caller, id, SessionKind::Cdp, &headers).await?;
  tracing::info!(session = %id, "CDP client connected");
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE)
      .on_upgrade(move |socket| crate::auth::guarded(state.clone(), holder, needed, serve_cdp(state, id, socket))),
  )
}

async fn close_socket(mut socket: WebSocket, code: u16, reason: &str) {
  let _ = socket
    .send(Message::Close(Some(CloseFrame {
      code,
      reason: reason.to_owned().into(),
    })))
    .await;
}

async fn serve_cdp(state: AppState, id: Uuid, socket: WebSocket) {
  match find(&state, id, READY_WAIT).await {
    Found::Here(session) => cdp_local(socket, &session).await,
    Found::There(address) => match upstream(&state, &address, id, Purpose::Cdp, None, None).await {
      Ok(upstream) => pipe(socket, upstream).await,
      Err(error) => {
        tracing::warn!(session = %id, %address, error = %format!("{error:#}"), "could not reach the replica relaying a session");
        close_socket(socket, 1011, "the replica holding the session could not be reached").await;
      },
    },
    Found::Gone(reason) => close_socket(socket, 1011, reason).await,
  }
}

fn to_upstream(message: Message) -> Option<Upstream> {
  match message {
    Message::Text(text) => Some(Upstream::Text(text.as_str().into())),
    Message::Binary(data) => Some(Upstream::Binary(data)),
    _ => None,
  }
}

/// A CDP client's socket bridged to a stream on the runner's socket held
/// here. Each direction runs on its own, so a client slow to read never
/// stops its own requests from going out, nor the other way round.
async fn cdp_local(socket: WebSocket, session: &Held) {
  let Some((sender, mut receiver)) = session.open_stream(None).await else {
    close_socket(socket, 1013, "the session has as many connections as it takes").await;
    return;
  };
  let (mut sink, mut stream) = socket.split();
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      let sent = match &message {
        Message::Text(text) => sender.send(DataKind::Text, text.as_bytes()).await,
        Message::Binary(data) => sender.send(DataKind::Binary, data).await,
        Message::Close(_) => break,
        Message::Ping(_) | Message::Pong(_) => Ok(()),
      };
      if sent.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  };
  let down = async move {
    let mut ping = tokio::time::interval(PING);
    let close = loop {
      let message = tokio::select! {
        incoming = receiver.recv() => match incoming {
          Some(Incoming::Data(chunk)) => match chunk.kind {
            DataKind::Text => match String::from_utf8(chunk.payload.to_vec()) {
              Ok(text) => Message::Text(text.into()),
              Err(_) => break Some((1007, "the browser sent text that is not UTF-8".to_owned())),
            },
            DataKind::Binary | DataKind::Bytes => Message::Binary(chunk.payload),
          },
          Some(Incoming::Response { .. }) => continue,
          Some(Incoming::End(None)) => break Some((1000, "the browser closed the connection".to_owned())),
          Some(Incoming::End(Some(error))) => break Some((1011, error)),
          None => break Some((1011, "the runner's connection to the session dropped".to_owned())),
        },
        _ = ping.tick() => Message::Ping(Bytes::new()),
      };
      if sink.send(message).await.is_err() {
        break None;
      }
    };
    if let Some((code, reason)) = close {
      let reason: String = reason.chars().take(120).collect();
      let _ = sink
        .send(Message::Close(Some(CloseFrame {
          code,
          reason: reason.into(),
        })))
        .await;
    }
  };
  tokio::select! {
    () = up => {},
    () = down => {},
  }
}

/// A client's socket here and the holding replica's socket for it, joined
/// message for message, each direction on its own.
async fn pipe(socket: WebSocket, upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>) {
  let (mut sink, mut stream) = socket.split();
  let (mut to_holder, mut from_holder) = upstream.split();
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      if matches!(message, Message::Close(_)) {
        break;
      }
      if let Some(message) = to_upstream(message)
        && to_holder.send(message).await.is_err()
      {
        return;
      }
    }
    let _ = to_holder.close().await;
  };
  let down = async move {
    let mut ping = tokio::time::interval(PING);
    loop {
      let message = tokio::select! {
        message = from_holder.next() => match message {
          Some(Ok(Upstream::Text(text))) => Message::Text(text.as_str().into()),
          Some(Ok(Upstream::Binary(data))) => Message::Binary(data),
          Some(Ok(Upstream::Close(frame))) => {
            let frame = frame.map(|UpstreamClose { code, reason }| CloseFrame {
              code: code.into(),
              reason: reason.as_str().into(),
            });
            let _ = sink.send(Message::Close(frame)).await;
            return;
          },
          Some(Ok(_)) => continue,
          Some(Err(_)) | None => {
            let _ = sink
              .send(Message::Close(Some(CloseFrame {
                code: 1011,
                reason: "the replica holding the session went away".into(),
              })))
              .await;
            return;
          },
        },
        _ = ping.tick() => Message::Ping(Bytes::new()),
      };
      if sink.send(message).await.is_err() {
        return;
      }
    }
  };
  tokio::select! {
    () = up => {},
    () = down => {},
  }
}

/// The CDP socket another replica opens to relay a client of a session held
/// here; that replica checked the client.
async fn internal_cdp(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let session = relayed(&state, &headers, id, Purpose::Cdp)?;
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE)
      .on_upgrade(move |socket| async move { cdp_local(socket, &session).await }),
  )
}

// ── Wayland (`wland`) display stream ──

/// Aborts its background task if the owning future is dropped (e.g. auth revocation).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
  fn drop(&mut self) {
    self.0.abort();
  }
}

/// Connect to a session's Wayland (`wland`) display stream.
///
/// Binary WebSocket stream carrying the lossless `wland` display and input
/// protocol for the signed-in user currently holding control of a
/// Wayland-backed session.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/wland", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses(
    (status = 101, description = "Switches to a WebSocket"),
    (status = 403, description = "Only a signed-in user who can drive the session may connect"),
    (status = 409, description = "Session is using screencast display or caller does not hold control"),
    (status = 410, description = "The session has ended")
  ))]
async fn wland(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  same_origin(&state, &access, &headers)?;
  let session = drivable(&state, &access, id).await?;
  let Some(me) = access.actor.user_id() else {
    return Err(ApiError::Forbidden(
      "only a signed-in user can connect to Wayland display",
    ));
  };
  if !session.status.open() {
    return Err(ApiError::Gone("the session has ended".to_owned()));
  }
  if session.display == SessionDisplay::Screencast || session.active_display == Some(ActiveDisplay::Screencast) {
    return Err(ApiError::Conflict(
      "this session is using screencast display, not Wayland".to_owned(),
    ));
  }
  if session.driver.as_ref().map(|driver| driver.user_id) != Some(me) {
    return Err(ApiError::Conflict(
      "take control of the session before connecting to Wayland display".to_owned(),
    ));
  }
  let needed = action(session.recorder);
  let holder = crate::auth::Holder::of(&access, access.project_id).driving(super::starter_of(&session));
  Ok(
    upgrade
      .max_message_size(MAX_WLAND_CLIENT_MESSAGE)
      .max_frame_size(MAX_WLAND_CLIENT_MESSAGE)
      .on_upgrade(move |socket| {
        crate::auth::guarded(state.clone(), holder, needed, serve_wland(state, id, me, socket))
      }),
  )
}

/// Resolves once `me` no longer holds control of the session (released or
/// taken over). Waits for updates from `follow_driver` so its initial `None`
/// placeholder before the first DB read never false-triggers.
async fn wait_driver_lost(driver: &mut watch::Receiver<Option<Uuid>>, me: Uuid) {
  loop {
    if driver.changed().await.is_err() || *driver.borrow_and_update() != Some(me) {
      return;
    }
  }
}

/// Waits briefly for a newly-started runner to report its active display
/// transport; returns `true` only once [`ActiveDisplay::Wayland`] is active.
async fn wait_for_wayland_display(session: &Held) -> bool {
  if let Some(active) = session.active_display() {
    return active == ActiveDisplay::Wayland;
  }
  let mut display_rx = session.subscribe_display();
  let deadline = tokio::time::Instant::now() + WLAND_DISPLAY_WAIT;
  loop {
    if let Some((active, _)) = *display_rx.borrow_and_update() {
      return active == ActiveDisplay::Wayland;
    }
    tokio::select! {
      changed = display_rx.changed() => {
        if changed.is_err() {
          return false;
        }
      },
      () = tokio::time::sleep_until(deadline) => return false,
      () = session.ended.cancelled() => return false,
    }
  }
}

async fn serve_wland(state: AppState, id: Uuid, me: Uuid, socket: WebSocket) {
  let (mut driver, follower) = follow_driver(&state, id);
  let _abort = AbortOnDrop(follower);
  let found = tokio::select! {
    found = find(&state, id, READY_WAIT) => found,
    () = wait_driver_lost(&mut driver, me) => {
      close_socket(socket, 4009, "control of the session was released or taken over").await;
      return;
    },
  };
  match found {
    Found::Here(session) => {
      wland_local(&state, socket, &session, Some(me), wait_driver_lost(&mut driver, me)).await;
    },
    Found::There(address) => {
      let dialed = tokio::select! {
        dialed = upstream(&state, &address, id, Purpose::Wland, Some(me), None) => dialed,
        () = wait_driver_lost(&mut driver, me) => {
          close_socket(socket, 4009, "control of the session was released or taken over").await;
          return;
        },
      };
      match dialed {
        Ok(upstream) => pipe_wland(&state, socket, upstream, wait_driver_lost(&mut driver, me)).await,
        Err(error) => {
          tracing::warn!(session = %id, %address, error = %format!("{error:#}"), "could not reach the replica relaying a session");
          close_socket(socket, 1011, "the replica holding the session could not be reached").await;
        },
      }
    },
    Found::Gone(reason) => close_socket(socket, 1011, reason).await,
  }
}

/// Bridges a `/wland` WebSocket to a `StreamKind::Wland` mux stream on the
/// locally-held session with strictly ordered, lossless binary framing.
async fn wland_local(
  state: &AppState,
  socket: WebSocket,
  session: &std::sync::Arc<Held>,
  viewer: Option<Uuid>,
  driver_lost: impl std::future::Future<Output = ()>,
) {
  // Count the driver in presence with (0, 0) view so CDP JPEG screencast encoding stays off.
  let _counted = session.viewer(viewer, (0, 0));
  tokio::pin!(driver_lost);
  let ready = tokio::select! {
    ready = wait_for_wayland_display(session) => ready,
    () = &mut driver_lost => {
      close_socket(socket, 4009, "control of the session was released or taken over").await;
      return;
    },
    () = state.shutdown.cancelled() => {
      close_socket(socket, 1001, "the server is shutting down").await;
      return;
    },
  };
  if !ready {
    close_socket(socket, 4409, "Wayland display is not active on this session").await;
    return;
  }
  let Some((sender, receiver, wland_guard)) = session.open_wland_stream().await else {
    let (code, reason) = if session.active_display() == Some(ActiveDisplay::Wayland) {
      (1013, "the session has as many connections as it takes")
    } else {
      (4409, "Wayland display is not active on this session")
    };
    close_socket(socket, code, reason).await;
    return;
  };
  let (mut sink, stream) = socket.split();
  let close = pump_wland_stream(
    &mut sink,
    stream,
    sender,
    receiver,
    &mut driver_lost,
    &session.ended,
    &state.shutdown,
  )
  .await;
  drop(wland_guard);
  if let Some((code, reason)) = close {
    let reason: String = reason.chars().take(120).collect();
    let _ = sink
      .send(Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
      })))
      .await;
  }
}

/// Pumps strictly ordered, lossless binary messages between a `/wland` client
/// socket and its runner mux stream until either side ends, control is lost,
/// or the session/server shuts down.
async fn pump_wland_stream(
  sink: &mut Sink,
  mut stream: Stream,
  sender: ferricheck_core::mux::StreamSender,
  mut receiver: StreamReceiver,
  driver_lost: impl std::future::Future<Output = ()>,
  ended: &tokio_util::sync::CancellationToken,
  shutdown: &tokio_util::sync::CancellationToken,
) -> Option<(u16, String)> {
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      let sent = match &message {
        Message::Binary(data) => sender.send(DataKind::Binary, data).await,
        Message::Text(text) => sender.send(DataKind::Text, text.as_bytes()).await,
        Message::Close(_) => break,
        Message::Ping(_) | Message::Pong(_) => Ok(()),
      };
      if sent.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  };
  let down = async {
    let mut ping = tokio::time::interval(PING);
    loop {
      let message = tokio::select! {
        incoming = receiver.recv() => match incoming {
          Some(Incoming::Data(chunk)) => match chunk.kind {
            DataKind::Binary | DataKind::Bytes => Message::Binary(chunk.payload),
            DataKind::Text => match String::from_utf8(chunk.payload.to_vec()) {
              Ok(text) => Message::Text(text.into()),
              Err(_) => return Some((1007, "Wayland display sent invalid UTF-8 text".to_owned())),
            },
          },
          Some(Incoming::Response { .. }) => continue,
          Some(Incoming::End(None)) => return Some((1000, "the Wayland display closed the connection".to_owned())),
          Some(Incoming::End(Some(error))) => return Some((1011, error)),
          None => return Some((1011, "the runner's connection to the session dropped".to_owned())),
        },
        _ = ping.tick() => Message::Ping(Bytes::new()),
      };
      if sink.send(message).await.is_err() {
        return None;
      }
    }
  };
  tokio::select! {
    () = up => None,
    close = down => close,
    () = driver_lost => Some((4009, "control of the session was released or taken over".to_owned())),
    () = ended.cancelled() => Some((1011, "the runner's connection to the session dropped".to_owned())),
    () = shutdown.cancelled() => Some((1001, "the server is shutting down".to_owned())),
  }
}

/// Bridges a `/wland` client socket to the holding replica's internal `/wland`
/// socket with strictly ordered, lossless frames while enforcing driver control.
async fn pipe_wland(
  state: &AppState,
  socket: WebSocket,
  upstream: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  driver_lost: impl std::future::Future<Output = ()>,
) {
  let (mut sink, mut stream) = socket.split();
  let (mut to_holder, mut from_holder) = upstream.split();
  let close = {
    let up = async move {
      while let Some(Ok(message)) = stream.next().await {
        if matches!(message, Message::Close(_)) {
          break;
        }
        if let Some(message) = to_upstream(message)
          && to_holder.send(message).await.is_err()
        {
          return;
        }
      }
      let _ = to_holder.close().await;
    };
    let down = async {
      let mut ping = tokio::time::interval(PING);
      loop {
        let message = tokio::select! {
          message = from_holder.next() => match message {
            Some(Ok(Upstream::Text(text))) => Message::Text(text.as_str().into()),
            Some(Ok(Upstream::Binary(data))) => Message::Binary(data),
            Some(Ok(Upstream::Close(frame))) => {
              return Some(frame.map(|UpstreamClose { code, reason }| CloseFrame {
                code: code.into(),
                reason: reason.as_str().into(),
              }));
            },
            Some(Ok(_)) => continue,
            Some(Err(_)) | None => {
              return Some(Some(CloseFrame {
                code: 1011,
                reason: "the replica holding the session went away".into(),
              }));
            },
          },
          _ = ping.tick() => Message::Ping(Bytes::new()),
        };
        if sink.send(message).await.is_err() {
          return None;
        }
      }
    };
    tokio::select! {
      () = up => None,
      close = down => close,
      () = driver_lost => Some(Some(CloseFrame {
        code: 4009,
        reason: "control of the session was released or taken over".into(),
      })),
      () = state.shutdown.cancelled() => Some(Some(CloseFrame {
        code: 1001,
        reason: "the server is shutting down".into(),
      })),
    }
  };
  if let Some(frame) = close {
    let _ = sink.send(Message::Close(frame)).await;
  }
}

/// The Wayland (`wland`) display socket another replica opens to relay a
/// driver of a session held here; that replica checked authentication and
/// control, and passes `viewer` so presence stays counted here.
async fn internal_wland(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  Query(relayed_for): Query<Relayed>,
  headers: HeaderMap,
  upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
  let session = relayed(&state, &headers, id, Purpose::Wland)?;
  Ok(
    upgrade
      .max_message_size(MAX_STREAM_MESSAGE)
      .max_frame_size(MAX_STREAM_MESSAGE)
      .on_upgrade(move |socket| async move {
        wland_local(&state, socket, &session, relayed_for.viewer, std::future::pending()).await;
      }),
  )
}

/// Send to a session's MCP endpoint.
///
/// An `mcp` session's MCP endpoint (streamable HTTP): each request is
/// relayed to ferridriver's MCP server for the session's browser, its
/// answer streamed back. Takes the token of a connect URL as `?token=`, an
/// API key or an MCP client's access token with `sessions:run`.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "The MCP server's answer, JSON or an event stream")))]
async fn mcp_post(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

/// Stream from a session's MCP endpoint.
///
/// The MCP endpoint's event stream for messages the server starts.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "An event stream")))]
async fn mcp_get(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

/// End a session's MCP connection.
///
/// Ends the client's MCP session on the server; the browser session stays.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp", tag = "sessions",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, description = "The MCP server's answer")))]
async fn mcp_delete(
  State(state): State<AppState>,
  caller: EndpointCaller,
  Path(path): Path<(String, String, Uuid)>,
  request: Request,
) -> ApiResult<Response> {
  mcp(state, caller, path.2, request).await
}

async fn mcp(state: AppState, caller: EndpointCaller, id: Uuid, request: Request) -> ApiResult<Response> {
  let (holder, needed) = authorize(&state, caller, id, SessionKind::Mcp, request.headers()).await?;
  let answer = match find(&state, id, READY_WAIT).await {
    Found::Here(session) => mcp_local(&session, request).await?,
    Found::There(address) => mcp_remote(&state, &address, id, request).await?,
    Found::Gone(reason) => return Err(ApiError::Unavailable(reason.to_owned())),
  };
  // An event stream lasts; it ends once its holder loses the session.
  let (parts, body) = answer.into_parts();
  let lost = crate::auth::until_revoked(state, holder, needed);
  let body = axum::body::Body::from_stream(futures::StreamExt::take_until(body.into_data_stream(), lost));
  Ok(Response::from_parts(parts, body))
}

fn kept_headers(headers: &HeaderMap, allowed: &[&str]) -> Vec<(String, String)> {
  headers
    .iter()
    .filter(|(name, _)| allowed.contains(&name.as_str()))
    .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned())))
    .collect()
}

fn header_map(headers: &[(String, String)], allowed: &[&str]) -> HeaderMap {
  let mut map = HeaderMap::new();
  for (name, value) in headers {
    let name = name.to_ascii_lowercase();
    if !allowed.contains(&name.as_str()) {
      continue;
    }
    if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(value)) {
      map.append(name, value);
    }
  }
  map
}

/// One MCP request as a stream on the runner's socket held here: the
/// request's head and body up, the answer's head and body down as the
/// server writes them, an event stream included.
async fn mcp_local(session: &Held, request: Request) -> ApiResult<Response> {
  let (parts, body) = request.into_parts();
  let head = HttpRequestHead {
    method: parts.method.to_string(),
    headers: kept_headers(&parts.headers, MCP_REQUEST_HEADERS),
  };
  let Some((sender, mut receiver)) = session.open_stream(Some(head)).await else {
    return Err(ApiError::Unavailable(
      "the session has as many connections as it takes".to_owned(),
    ));
  };
  tokio::spawn(async move {
    let mut body = body.into_data_stream();
    let mut size = 0;
    while let Some(Ok(chunk)) = body.next().await {
      size += chunk.len();
      if size > MAX_MCP_BODY || sender.send(DataKind::Binary, &chunk).await.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  });
  let (status, headers) = match tokio::time::timeout(MCP_ANSWER, receiver.recv()).await {
    Ok(Some(Incoming::Response { status, headers })) => (status, headers),
    Ok(Some(Incoming::End(Some(error)))) => return Err(ApiError::Unavailable(error)),
    Ok(_) => {
      return Err(ApiError::Unavailable(
        "the session's MCP server did not answer".to_owned(),
      ));
    },
    Err(_) => {
      return Err(ApiError::Unavailable(
        "the session's MCP server took too long to answer".to_owned(),
      ));
    },
  };
  let mut response = Body::from_stream(answer(receiver)).into_response();
  *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
  *response.headers_mut() = header_map(&headers, MCP_RESPONSE_HEADERS);
  Ok(response)
}

/// The body of an MCP answer as it arrives.
fn answer(receiver: StreamReceiver) -> impl futures::Stream<Item = std::io::Result<Bytes>> {
  futures::stream::unfold(receiver, |mut receiver| async move {
    loop {
      match receiver.recv().await? {
        Incoming::Data(chunk) => return Some((Ok(chunk.payload), receiver)),
        Incoming::Response { .. } => {},
        Incoming::End(None) => return None,
        Incoming::End(Some(error)) => return Some((Err(std::io::Error::other(error)), receiver)),
      }
    }
  })
}

/// One MCP request relayed to the replica holding the session.
async fn mcp_remote(state: &AppState, address: &url::Url, id: Uuid, request: Request) -> ApiResult<Response> {
  let (parts, body) = request.into_parts();
  let url = address
    .join(&format!("internal/v1/sessions/{id}/mcp"))
    .map_err(anyhow::Error::from)?;
  let mut forwarded = state
    .relay
    .http
    .request(parts.method.clone(), url)
    .header(RELAY_TOKEN_HEADER, relay_token(&state.crypto, id, Purpose::Mcp)?)
    .body(reqwest::Body::wrap_stream(body.into_data_stream()));
  for (name, value) in kept_headers(&parts.headers, MCP_REQUEST_HEADERS) {
    forwarded = forwarded.header(name, value);
  }
  let answer = forwarded
    .send()
    .await
    .map_err(|error| ApiError::Unavailable(format!("the replica holding the session could not be reached: {error}")))?;
  let status = answer.status();
  let headers = kept_headers(answer.headers(), MCP_RESPONSE_HEADERS);
  let mut response = Body::from_stream(answer.bytes_stream()).into_response();
  *response.status_mut() = status;
  *response.headers_mut() = header_map(&headers, MCP_RESPONSE_HEADERS);
  Ok(response)
}

/// An MCP request another replica relays for a client of a session held
/// here; that replica checked the client.
async fn internal_mcp(State(state): State<AppState>, Path(id): Path<Uuid>, request: Request) -> ApiResult<Response> {
  let session = relayed(&state, request.headers(), id, Purpose::Mcp)?;
  mcp_local(&session, request).await
}

#[cfg(test)]
mod tests {
  use super::*;

  fn event(data: serde_json::Value) -> crate::events::Event {
    crate::events::Event::new(Uuid::nil(), None, EventKind::SessionUpdated, data)
  }

  #[test]
  fn changes_to_the_session_become_signals_for_its_runner() {
    let id = Uuid::now_v7();
    let stop = event(json!({ "sessionId": id, "status": "active", "stopRequested": true }));
    assert_eq!(control(&stop, id), Some(Signal::Command(RecorderCommand::Stop)));
    let cancelled = event(json!({ "sessionId": id, "status": "cancelled" }));
    assert_eq!(control(&cancelled, id), Some(Signal::Command(RecorderCommand::Cancel)));
    let touched = event(json!({ "sessionId": id, "touched": true }));
    assert_eq!(control(&touched, id), Some(Signal::Touch));
    let started = event(json!({ "sessionId": id, "status": "active" }));
    assert_eq!(control(&started, id), None);
    assert_eq!(control(&stop, Uuid::now_v7()), None, "another session's stop");
  }

  #[test]
  fn the_socket_takes_only_well_formed_permitted_commands() {
    let me = Some(Uuid::now_v7());
    let all = Rights {
      viewer: me,
      drive: true,
      record: true,
      relayed: false,
    };
    assert_eq!(
      command(r#"{"type":"insert_text","text":"salama@example.com"}"#, all, me),
      Ok(RecorderCommand::InsertText {
        text: "salama@example.com".into()
      })
    );
    assert!(command(r#"{"type":"cancel"}"#, all, me).is_err());
    assert!(command(r#"{"type":"extend","maxSeconds":60}"#, all, me).is_err());
    assert!(command(r#"{"type":"set_tunnel","enabled":true}"#, all, me).is_err());
    assert!(command(r#"{"type":"set_tunnel","enabled":false}"#, all, me).is_err());
    assert!(command(r#"{"type":"run","code":"process.exit()"}"#, all, me).is_err());
    assert!(command("not json", all, me).is_err());
    let watching = Rights { drive: false, ..all };
    assert!(command(r#"{"type":"mouse_move","x":1,"y":2}"#, watching, me).is_err());
    let browsing = Rights { record: false, ..all };
    assert!(command(r#"{"type":"mouse_move","x":1,"y":2}"#, browsing, me).is_ok());
    assert!(command(r#"{"type":"mode","mode":"assertingText"}"#, browsing, me).is_err());
    assert!(command(r#"{"type":"stop"}"#, browsing, me).is_err());
  }

  #[test]
  fn a_kind_of_message_this_version_does_not_know_is_dropped_quietly() {
    assert!(unknown_kind(r#"{"type":"zoom","level":2}"#));
    assert!(
      !unknown_kind(r#"{"type":"insert_text"}"#),
      "a known kind, malformed, is refused"
    );
    assert!(!unknown_kind(r#"{"type":"insert_text","text":"a"}"#));
    assert!(!unknown_kind("not json"));
    assert!(!unknown_kind(r#"{"kind":"zoom"}"#));
  }

  #[test]
  fn only_the_person_in_control_drives() {
    let me = Some(Uuid::now_v7());
    let rights = Rights {
      viewer: me,
      drive: true,
      record: false,
      relayed: false,
    };
    let click = r#"{"type":"mouse_down","x":1,"y":2}"#;
    assert!(command(click, rights, me).is_ok());
    assert!(command(click, rights, None).is_err(), "nobody took control");
    assert!(
      command(click, rights, Some(Uuid::now_v7())).is_err(),
      "someone else holds it"
    );
    let relayed = Rights {
      viewer: None,
      relayed: true,
      ..rights
    };
    assert!(command(click, relayed, None).is_ok(), "the relaying replica checked it");
  }

  #[test]
  fn extending_and_saving_state_reach_the_runner() {
    let id = Uuid::now_v7();
    let extended = event(json!({ "sessionId": id, "maxSeconds": 1800 }));
    assert_eq!(
      control(&extended, id),
      Some(Signal::Command(RecorderCommand::Extend { max_seconds: 1800 }))
    );
    let request = Uuid::now_v7();
    let save = event(json!({ "sessionId": id, "saveState": request }));
    assert_eq!(
      control(&save, id),
      Some(Signal::Command(RecorderCommand::SaveState { request }))
    );
    let attach_tunnel = event(json!({
      "sessionId": id,
      "tunnel": { "enabled": true, "tunnelId": Uuid::now_v7() }
    }));
    assert_eq!(
      control(&attach_tunnel, id),
      Some(Signal::Command(RecorderCommand::SetTunnel { enabled: true }))
    );
    let detach_tunnel = event(json!({
      "sessionId": id,
      "tunnel": { "enabled": false, "tunnelId": null }
    }));
    assert_eq!(
      control(&detach_tunnel, id),
      Some(Signal::Command(RecorderCommand::SetTunnel { enabled: false }))
    );
  }

  #[test]
  fn single_pass_viewer_parser_handles_ping_view_commands_and_unknown_variants() {
    assert_eq!(
      parse_viewer_message(r#"{"type":"ping","t":123456789}"#),
      ParsedViewerMessage::Ping(123_456_789)
    );
    assert_eq!(
      parse_viewer_message(r#"{"type":"view","width":1280,"height":720}"#),
      ParsedViewerMessage::View(1280, 720)
    );
    assert!(matches!(
      parse_viewer_message(r#"{"type":"view","width":999999,"height":720}"#),
      ParsedViewerMessage::Invalid(_)
    ));
    assert_eq!(
      parse_viewer_message(r#"{"type":"mouse_move","x":12,"y":34}"#),
      ParsedViewerMessage::Command(RecorderCommand::MouseMove { x: 12.0, y: 34.0 })
    );
    assert_eq!(
      parse_viewer_message(r#"{"type":"future_feature","x":1}"#),
      ParsedViewerMessage::Unknown
    );
    assert!(matches!(
      parse_viewer_message("not json"),
      ParsedViewerMessage::Invalid(_)
    ));
  }

  #[test]
  fn a_relay_token_opens_only_its_session_and_purpose() {
    let crypto = Crypto::from_base64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
    let id = Uuid::now_v7();
    let token = relay_token(&crypto, id, Purpose::Cdp).unwrap();
    assert!(relay_token_valid(&crypto, &token, id, Purpose::Cdp));
    assert!(!relay_token_valid(&crypto, &token, id, Purpose::Mcp));
    assert!(!relay_token_valid(&crypto, &token, id, Purpose::Wland));
    assert!(!relay_token_valid(&crypto, &token, Uuid::now_v7(), Purpose::Cdp));
    let wland_token = relay_token(&crypto, id, Purpose::Wland).unwrap();
    assert!(relay_token_valid(&crypto, &wland_token, id, Purpose::Wland));
    assert!(!relay_token_valid(&crypto, &wland_token, id, Purpose::Socket));
    assert!(!relay_token_valid(&crypto, &wland_token, id, Purpose::Cdp));
    let other = Crypto::from_base64("HxwdHh8AAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRo=").unwrap();
    assert!(
      !relay_token_valid(&other, &token, id, Purpose::Cdp),
      "sealed with another key"
    );
    assert!(!relay_token_valid(&crypto, "not-a-token", id, Purpose::Cdp));
  }

  #[test]
  fn mcp_requests_carry_only_the_protocol_s_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer fck_secret"));
    headers.insert(header::COOKIE, HeaderValue::from_static("fc_session=x"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("mcp-session-id", HeaderValue::from_static("abc"));
    let kept = kept_headers(&headers, MCP_REQUEST_HEADERS);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept.iter().all(|(name, _)| name != "authorization" && name != "cookie"));
    let back = header_map(
      &[
        ("Content-Type".into(), "text/event-stream".into()),
        ("set-cookie".into(), "x=y".into()),
      ],
      MCP_RESPONSE_HEADERS,
    );
    assert_eq!(back.len(), 1);
    assert_eq!(back[header::CONTENT_TYPE], "text/event-stream");
  }

  #[test]
  fn live_chrome_and_emulation_commands_require_active_driver() {
    let me = Some(Uuid::now_v7());
    let other = Some(Uuid::now_v7());
    let driver = Rights {
      viewer: me,
      drive: true,
      record: false,
      relayed: false,
    };
    let passive = Rights {
      viewer: me,
      drive: false,
      record: false,
      relayed: false,
    };
    let valid_commands = [
      r#"{"type":"navigate","url":"https://example.com"}"#,
      r#"{"type":"go_back"}"#,
      r#"{"type":"go_forward"}"#,
      r#"{"type":"reload"}"#,
      r#"{"type":"new_tab"}"#,
      r#"{"type":"new_tab","url":"https://example.com/about"}"#,
      r#"{"type":"set_emulation","colorScheme":"dark","viewport":{"width":393,"height":852}}"#,
    ];
    for text in valid_commands {
      assert!(command(text, driver, me).is_ok(), "active driver allowed: {text}");
      assert!(
        command(text, passive, me).is_err(),
        "passive viewer without drive right refused: {text}"
      );
      assert!(
        command(text, driver, None).is_err(),
        "driver without control refused: {text}"
      );
      assert!(
        command(text, driver, other).is_err(),
        "someone else holds control refused: {text}"
      );
    }
    // Malformed commands are refused even for the active driver.
    for malformed in [
      r#"{"type":"navigate","url":"file:///etc/passwd"}"#,
      r#"{"type":"navigate","url":"javascript:alert(1)"}"#,
      r#"{"type":"new_tab","url":"chrome://settings"}"#,
      r#"{"type":"set_emulation"}"#,
      r#"{"type":"set_emulation","viewport":{"width":50,"height":50}}"#,
    ] {
      assert!(
        command(malformed, driver, me).is_err(),
        "malformed refused: {malformed}"
      );
    }
  }
}
