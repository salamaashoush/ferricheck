//! The live half of a session: frames and recorded steps from the runner
//! to whoever watches, input from them back to the runner, and the byte
//! streams of the clients connected to the session's endpoint.
//!
//! The replica a session's runner connected to holds its [`Session`]. A
//! client that reached the same replica attaches to the session directly;
//! one that reached another replica is proxied to it, through the address
//! the holding replica wrote on the session's row. Frames never queue: each
//! viewer is sent the newest frame when its socket is ready for one, so a
//! slow viewer sees fewer frames rather than older ones. Streams are flow
//! controlled each on their own (`ferricheck_core::session`).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bytes::Bytes;
use ferricheck_core::SessionKind;
use ferricheck_core::detail::{ConsoleEntry, NetworkEntry};
use ferricheck_core::mux::{
  Control, HttpRequestHead, Outgoing, StreamKind, StreamReceiver, StreamSender, Streams, WLAND_WINDOW_BYTES,
};
use ferricheck_core::recording::{
  EmulationState, MAX_LIVE_CONSOLE, MAX_LIVE_NETWORK, PageList, RecordedStep, RecorderCommand, RecorderMode,
  RecorderUpdate, RunnerEvent,
};
use ferricheck_core::session::{ActiveDisplay, MAX_STREAMS};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Commands waiting for the runner. Pointer moves and nearby wheel ticks
/// coalesce at the tail; a full queue drops pointer moves and holds
/// everything else until there is room.
const COMMAND_QUEUE: usize = 256;
/// Maximum distance in CSS pixels for consecutive `MouseWheel` events to
/// coalesce their scroll deltas in-place.
const WHEEL_COALESCE_PX: f64 = 2.0;
/// Updates a viewer may fall behind by before it is sent the whole list
/// again instead.
const UPDATE_QUEUE: usize = 256;
/// Stream messages waiting for the runner's socket, across every stream;
/// each stream's own window keeps any one from filling it.
const STREAM_QUEUE: usize = 256;

/// The size a viewer that never said how large it shows the live view is
/// sent frames at: the page's own, which no screen exceeds.
pub const FULL_VIEW: (u32, u32) = (
  ferricheck_core::recording::MAX_VIEW,
  ferricheck_core::recording::MAX_VIEW,
);

/// The header a replica's request to another replica carries its token in.
pub const RELAY_TOKEN_HEADER: &str = "x-ferricheck-relay";
/// How long a token for another replica's socket is good for.
const RELAY_TOKEN_TTL: i64 = 60;

/// A token another replica presents to reach `purpose` of `subject` (a
/// session, or the replica itself) here, sealed with the key every replica
/// shares. The claim keeps the name `session` so replicas of the version
/// before tunnels still read it during a rolling upgrade.
pub fn relay_token(crypto: &crate::crypto::Crypto, subject: Uuid, purpose: &str) -> anyhow::Result<String> {
  use base64::Engine as _;
  let sealed = crypto.seal_json(
    crate::crypto::Purpose::Relay,
    &serde_json::json!({
      "session": subject,
      "purpose": purpose,
      "expires": chrono::Utc::now().timestamp() + RELAY_TOKEN_TTL,
    }),
  )?;
  Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sealed))
}

#[must_use]
pub fn relay_token_valid(crypto: &crate::crypto::Crypto, token: &str, subject: Uuid, purpose: &str) -> bool {
  use base64::Engine as _;
  let Ok(sealed) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token) else {
    return false;
  };
  let Ok(claims) = crypto.open_json::<serde_json::Value>(crate::crypto::Purpose::Relay, &sealed) else {
    return false;
  };
  claims["session"].as_str() == Some(subject.to_string().as_str())
    && claims["purpose"].as_str() == Some(purpose)
    && claims["expires"]
      .as_i64()
      .is_some_and(|expires| expires >= chrono::Utc::now().timestamp())
}

/// The sessions this replica holds, by session.
pub struct Relay {
  /// This process, as session rows name it. Fresh on every start, so a row
  /// naming a replica that restarted names none that is running.
  pub replica: Uuid,
  /// For sockets and requests to other replicas. HTTP/1.1 only: a
  /// WebSocket is an HTTP/1.1 upgrade.
  pub http: reqwest::Client,
  sessions: Mutex<FxHashMap<Uuid, Arc<Session>>>,
}

struct CommandQueueInner {
  queue: VecDeque<RecorderCommand>,
  closed: bool,
}

/// Bounded command queue that coalesces consecutive pointer moves and nearby
/// wheel ticks at the tail while preserving strict FIFO ordering for all
/// discrete input and control commands.
struct CommandQueue {
  inner: Mutex<CommandQueueInner>,
  capacity: usize,
  not_empty: Notify,
  not_full: Notify,
}

impl CommandQueue {
  fn new(capacity: usize) -> Arc<Self> {
    Arc::new(Self {
      inner: Mutex::new(CommandQueueInner {
        queue: VecDeque::with_capacity(capacity.min(64)),
        closed: false,
      }),
      capacity,
      not_empty: Notify::new(),
      not_full: Notify::new(),
    })
  }

  fn close(&self) {
    {
      let mut inner = self.inner.lock();
      inner.closed = true;
    }
    self.not_empty.notify_waiters();
    self.not_full.notify_waiters();
  }

  async fn push(&self, command: RecorderCommand, ended: &CancellationToken) -> bool {
    loop {
      if ended.is_cancelled() {
        return false;
      }
      let notified = self.not_full.notified();
      tokio::pin!(notified);
      // Register before locking so a concurrent `recv`/`try_recv` notification is never missed.
      notified.as_mut().enable();
      {
        let mut inner = self.inner.lock();
        if inner.closed {
          return false;
        }
        match (&command, inner.queue.back_mut()) {
          (RecorderCommand::MouseMove { x, y }, Some(RecorderCommand::MouseMove { x: bx, y: by })) => {
            *bx = *x;
            *by = *y;
            return true;
          },
          (
            RecorderCommand::MouseWheel { x, y, delta_x, delta_y },
            Some(RecorderCommand::MouseWheel {
              x: bx,
              y: by,
              delta_x: bdx,
              delta_y: bdy,
            }),
          ) if (*bx - *x).abs() <= WHEEL_COALESCE_PX && (*by - *y).abs() <= WHEEL_COALESCE_PX => {
            *bx = *x;
            *by = *y;
            *bdx += *delta_x;
            *bdy += *delta_y;
            return true;
          },
          _ => {},
        }
        if inner.queue.len() < self.capacity {
          inner.queue.push_back(command);
          drop(inner);
          self.not_empty.notify_one();
          return true;
        }
        if command.is_pointer_move() {
          return true;
        }
      }
      tokio::select! {
        () = notified => {},
        () = ended.cancelled() => return false,
      }
    }
  }

  async fn recv(&self) -> Option<RecorderCommand> {
    loop {
      let notified = self.not_empty.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      {
        let mut inner = self.inner.lock();
        if let Some(command) = inner.queue.pop_front() {
          drop(inner);
          self.not_full.notify_one();
          return Some(command);
        }
        if inner.closed {
          return None;
        }
      }
      notified.await;
    }
  }

  fn try_recv(&self) -> Option<RecorderCommand> {
    let command = self.inner.lock().queue.pop_front();
    if command.is_some() {
      self.not_full.notify_one();
    }
    command
  }
}

/// The runner writer's end of a session's coalescing command queue.
pub struct CommandReceiver(Arc<CommandQueue>);

impl CommandReceiver {
  pub async fn recv(&self) -> Option<RecorderCommand> {
    self.0.recv().await
  }

  #[must_use]
  pub fn try_recv(&self) -> Option<RecorderCommand> {
    self.0.try_recv()
  }
}

impl Drop for CommandReceiver {
  fn drop(&mut self) {
    self.0.close();
  }
}

/// What the runner's socket writer sends: recorder commands, and the
/// streams' messages.
pub struct Outbox {
  pub commands: CommandReceiver,
  pub streams: mpsc::Receiver<Outgoing>,
}

impl Outbox {
  /// Waits for the next queued command for the runner.
  pub async fn recv(&self) -> Option<RecorderCommand> {
    self.commands.recv().await
  }

  /// Non-blocking drain of the next queued command for batch flushing.
  #[must_use]
  pub fn try_recv(&self) -> Option<RecorderCommand> {
    self.commands.try_recv()
  }
}

impl Relay {
  pub fn new() -> anyhow::Result<Self> {
    Ok(Self {
      replica: Uuid::now_v7(),
      http: reqwest::Client::builder()
        .http1_only()
        .tcp_nodelay(true)
        .connect_timeout(std::time::Duration::from_secs(5))
        .build()?,
      sessions: Mutex::default(),
    })
  }

  /// A session for a runner that just connected, and what is to be sent
  /// to it. A session already held here (the runner's previous
  /// connection, not yet noticed as gone) is ended.
  pub fn open(&self, id: Uuid, kind: SessionKind) -> (Arc<Session>, Outbox) {
    let commands = CommandQueue::new(COMMAND_QUEUE);
    let command_receiver = CommandReceiver(commands.clone());
    let (stream_sender, stream_receiver) = mpsc::channel(STREAM_QUEUE);
    let session = Arc::new(Session {
      id,
      kind,
      commands,
      streams: Streams::new(stream_sender, MAX_STREAMS),
      frames: watch::channel(None).0,
      updates: broadcast::channel(UPDATE_QUEUE).0,
      display: watch::channel(None).0,
      wland_streams: AtomicU32::new(0),
      state: Mutex::default(),
      viewers: Mutex::default(),
      view: watch::channel((0, 0)).0,
      next_viewer: std::sync::atomic::AtomicU64::new(0),
      clients_changed: tokio::sync::Notify::new(),
      ended: CancellationToken::new(),
    });
    if let Some(previous) = self.sessions.lock().insert(id, session.clone()) {
      previous.ended.cancel();
      previous.commands.close();
    }
    (
      session,
      Outbox {
        commands: command_receiver,
        streams: stream_receiver,
      },
    )
  }

  #[must_use]
  pub fn get(&self, id: Uuid) -> Option<Arc<Session>> {
    self.sessions.lock().get(&id).cloned()
  }

  /// Ends `session` and forgets it, unless a newer one for the same
  /// session has taken its place.
  pub fn close(&self, session: &Arc<Session>) {
    session.ended.cancel();
    session.commands.close();
    session.streams.close_all();
    let mut sessions = self.sessions.lock();
    if sessions
      .get(&session.id)
      .is_some_and(|current| Arc::ptr_eq(current, session))
    {
      sessions.remove(&session.id);
    }
  }
}

/// What the runner told, kept for viewers who join later.
#[derive(Default)]
struct Told {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
  /// The browser's tabs, once the runner said.
  pages: Option<PageList>,
  /// Recent live console entries, bounded to [`MAX_LIVE_CONSOLE`].
  console: VecDeque<ConsoleEntry>,
  /// Recent live network entries, bounded to [`MAX_LIVE_NETWORK`].
  network: VecDeque<NetworkEntry>,
  /// Active browser emulation state, once the runner said.
  emulation: Option<EmulationState>,
}

impl Told {
  fn push_console(&mut self, entry: ConsoleEntry) {
    if self.console.len() >= MAX_LIVE_CONSOLE {
      self.console.pop_front();
    }
    self.console.push_back(entry);
  }

  fn upsert_network(&mut self, entry: NetworkEntry) {
    if let Some(existing) = self.network.iter_mut().find(|item| item.id == entry.id) {
      *existing = entry;
      return;
    }
    if self.network.len() >= MAX_LIVE_NETWORK {
      self.network.pop_front();
    }
    self.network.push_back(entry);
  }

  fn set_devtools(&mut self, console: Vec<ConsoleEntry>, network: Vec<NetworkEntry>) {
    let console_skip = console.len().saturating_sub(MAX_LIVE_CONSOLE);
    self.console = console.into_iter().skip(console_skip).collect();
    let network_skip = network.len().saturating_sub(MAX_LIVE_NETWORK);
    self.network = network.into_iter().skip(network_skip).collect();
  }
}

/// A point-in-time snapshot of a live session's `DevTools` and recorder state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDevtools {
  pub console: Vec<ConsoleEntry>,
  pub network: Vec<NetworkEntry>,
  pub pages: Option<PageList>,
  pub emulation: Option<EmulationState>,
  pub steps: Vec<RecordedStep>,
}

/// One session's relay while its runner is connected here.
pub struct Session {
  pub id: Uuid,
  pub kind: SessionKind,
  commands: Arc<CommandQueue>,
  /// The streams of the clients connected to the session's endpoint.
  pub streams: Arc<Streams>,
  /// The newest frame message, as viewers are sent it.
  frames: watch::Sender<Option<Bytes>>,
  updates: broadcast::Sender<RecorderUpdate>,
  /// Active live-view display transport and alternatives advertised by the runner.
  display: watch::Sender<Option<(ActiveDisplay, Vec<ActiveDisplay>)>>,
  /// Active Wayland (`wland`) mux streams, tracked separately so `count_clients`
  /// never counts them as CDP or MCP clients.
  wland_streams: AtomicU32,
  state: Mutex<Told>,
  /// The live views open here, each by the person watching when there is
  /// one, for the session's count of who is connected.
  viewers: Mutex<Vec<Watcher>>,
  /// The largest size any viewer shows the live view at, in device pixels,
  /// for the runner to send frames at; 0 by 0 while nobody watches.
  view: watch::Sender<(u32, u32)>,
  next_viewer: std::sync::atomic::AtomicU64,
  /// Woken when a viewer comes or goes.
  pub clients_changed: tokio::sync::Notify,
  /// Cancelled when the runner's connection ends.
  pub ended: CancellationToken,
}

struct Watcher {
  id: u64,
  person: Option<Uuid>,
  /// The device pixels it shows frames at; 0 by 0 when it shows none.
  view: (u32, u32),
}

/// A live view counted among a session's viewers until it is dropped.
pub struct Viewer {
  session: Arc<Session>,
  id: u64,
}

impl Viewer {
  /// The live view now shows frames at `width` by `height` device pixels,
  /// or none at 0 by 0.
  pub fn view(&self, width: u32, height: u32) {
    let mut viewers = self.session.viewers.lock();
    if let Some(watcher) = viewers.iter_mut().find(|watcher| watcher.id == self.id) {
      watcher.view = (width, height);
    }
    self.session.resize(&viewers);
  }
}

impl Drop for Viewer {
  fn drop(&mut self) {
    let mut viewers = self.session.viewers.lock();
    viewers.retain(|watcher| watcher.id != self.id);
    self.session.resize(&viewers);
    drop(viewers);
    self.session.clients_changed.notify_one();
  }
}

/// Counts an open Wayland (`wland`) mux stream separately from CDP/MCP streams
/// until it is dropped.
pub struct WlandStreamGuard {
  session: Arc<Session>,
}

impl Drop for WlandStreamGuard {
  fn drop(&mut self) {
    self.session.wland_streams.fetch_sub(1, Ordering::Relaxed);
    self.session.clients_changed.notify_one();
  }
}

impl Session {
  /// Counts a live view, by `person` when one is watching, until the
  /// returned guard is dropped.
  #[must_use]
  pub fn viewer(self: &Arc<Self>, person: Option<Uuid>, (width, height): (u32, u32)) -> Viewer {
    let id = self.next_viewer.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
      let mut viewers = self.viewers.lock();
      viewers.push(Watcher {
        id,
        person,
        view: (width, height),
      });
      self.resize(&viewers);
    }
    self.clients_changed.notify_one();
    Viewer {
      session: self.clone(),
      id,
    }
  }

  /// The people watching, one entry per live view.
  #[must_use]
  pub fn watching(&self) -> Vec<Option<Uuid>> {
    self.viewers.lock().iter().map(|watcher| watcher.person).collect()
  }

  /// The size the runner is to send frames at, as it changes.
  #[must_use]
  pub fn view(&self) -> watch::Receiver<(u32, u32)> {
    self.view.subscribe()
  }

  /// Takes the largest of the viewers' sizes as the runner's. With nobody
  /// watching, the newest frame goes too: the runner sends none while
  /// unwatched, so it would be stale for whoever watches next.
  fn resize(&self, viewers: &[Watcher]) {
    let largest = viewers.iter().fold((0, 0), |(width, height), watcher| {
      (width.max(watcher.view.0), height.max(watcher.view.1))
    });
    let watched = largest.0 > 0 && largest.1 > 0;
    let view = if watched { largest } else { (0, 0) };
    self.view.send_if_modified(|current| {
      let changed = *current != view;
      *current = view;
      changed
    });
    if !watched {
      self.frames.send_replace(None);
    }
  }

  pub fn frame(&self, message: Bytes) {
    self.frames.send_replace(Some(message));
  }

  /// Updates the active display transport and available alternatives reported
  /// by the runner.
  pub fn set_display(&self, active: ActiveDisplay, available: Vec<ActiveDisplay>) {
    self.display.send_replace(Some((active, available)));
  }

  /// The display transport the runner most recently reported as active, if any.
  #[must_use]
  pub fn active_display(&self) -> Option<ActiveDisplay> {
    self.display.borrow().as_ref().map(|(active, _)| *active)
  }

  /// Watches changes to the runner's active display transport.
  #[must_use]
  pub fn subscribe_display(&self) -> watch::Receiver<Option<(ActiveDisplay, Vec<ActiveDisplay>)>> {
    self.display.subscribe()
  }

  /// Number of open Wayland (`wland`) mux streams on this session.
  #[must_use]
  pub fn wland_stream_count(&self) -> usize {
    usize::try_from(self.wland_streams.load(Ordering::Relaxed)).unwrap_or(usize::MAX)
  }

  /// Takes in what the runner reported and passes it on to every viewer.
  pub fn runner_event(&self, event: RunnerEvent) {
    let update = {
      let mut state = self.state.lock();
      match event {
        RunnerEvent::Steps { steps, mode } => {
          state.steps.clone_from(&steps);
          state.mode = mode;
          RecorderUpdate::Steps { steps, mode }
        },
        RunnerEvent::Recorded {
          step,
          replaces_previous,
          replaces_index,
        } => {
          RecordedStep::push(&mut state.steps, step.clone(), replaces_previous, replaces_index);
          RecorderUpdate::Recorded {
            step,
            replaces_previous,
            replaces_index,
          }
        },
        RunnerEvent::Mode { mode } => {
          state.mode = mode;
          RecorderUpdate::Mode { mode }
        },
        RunnerEvent::Notice { message } => RecorderUpdate::Notice { message },
        RunnerEvent::Pages(pages) => {
          state.pages = Some(pages.clone());
          RecorderUpdate::Pages(pages)
        },
        RunnerEvent::Picker(picker) => RecorderUpdate::Picker(picker),
        RunnerEvent::Devtools { console, network } => {
          state.set_devtools(console, network);
          RecorderUpdate::Devtools {
            console: state.console.iter().cloned().collect(),
            network: state.network.iter().cloned().collect(),
          }
        },
        RunnerEvent::Console { entry } => {
          state.push_console(entry.clone());
          RecorderUpdate::Console { entry }
        },
        RunnerEvent::Network { entry } => {
          state.upsert_network(entry.clone());
          RecorderUpdate::Network { entry }
        },
        RunnerEvent::Emulation(emulation) => {
          state.emulation = Some(emulation.clone());
          RecorderUpdate::Emulation(emulation)
        },
        RunnerEvent::Display { active, available } => {
          self.set_display(active, available.clone());
          RecorderUpdate::Display { active, available }
        },
        // Deadlines go to the session's row, not to its viewers.
        RunnerEvent::Deadlines { .. } => return,
      }
    };
    // No viewer is not an error.
    let _ = self.updates.send(update);
  }

  /// Every step so far, the tabs, buffered `DevTools` entries, active
  /// emulation state, and display state, for a viewer that is new or fell behind.
  #[must_use]
  pub fn snapshot(&self) -> Vec<RecorderUpdate> {
    let state = self.state.lock();
    let mut updates = vec![RecorderUpdate::Steps {
      steps: state.steps.clone(),
      mode: state.mode,
    }];
    updates.extend(state.pages.clone().map(RecorderUpdate::Pages));
    if !state.console.is_empty() || !state.network.is_empty() {
      updates.push(RecorderUpdate::Devtools {
        console: state.console.iter().cloned().collect(),
        network: state.network.iter().cloned().collect(),
      });
    }
    updates.extend(state.emulation.clone().map(RecorderUpdate::Emulation));
    drop(state);
    if let Some((active, available)) = self.display.borrow().clone() {
      updates.push(RecorderUpdate::Display { active, available });
    }
    updates
  }

  /// Point-in-time snapshot of live `DevTools` buffers, pages, emulation,
  /// and recorded steps.
  #[must_use]
  pub fn live_state(&self) -> LiveDevtools {
    let state = self.state.lock();
    LiveDevtools {
      console: state.console.iter().cloned().collect(),
      network: state.network.iter().cloned().collect(),
      pages: state.pages.clone(),
      emulation: state.emulation.clone(),
      steps: state.steps.clone(),
    }
  }

  /// A new viewer: the frame stream, starting with the newest frame, and
  /// the updates after [`Session::snapshot`].
  #[must_use]
  pub fn watch(&self) -> (watch::Receiver<Option<Bytes>>, broadcast::Receiver<RecorderUpdate>) {
    let mut frames = self.frames.subscribe();
    frames.mark_changed();
    (frames, self.updates.subscribe())
  }

  /// Queues `command` for the runner. `false` once the runner is gone.
  pub async fn command(&self, command: RecorderCommand) -> bool {
    self.commands.push(command, &self.ended).await
  }

  /// Tells the runner someone wants the session kept; one lost to a full
  /// queue is followed by the next.
  pub fn touch(&self) {
    let _ = self.streams_out().try_send(Outgoing::Control(Control::Touch));
  }

  fn streams_out(&self) -> &mpsc::Sender<Outgoing> {
    self.streams.sender()
  }

  /// A stream to the session's endpoint for a client, opened on the
  /// runner's side as well; `None` when the session carries all the
  /// streams it may or the runner is gone.
  pub async fn open_stream(&self, request: Option<HttpRequestHead>) -> Option<(StreamSender, StreamReceiver)> {
    self.open_stream_kind(StreamKind::from(self.kind), request).await
  }

  /// A stream to `endpoint` on the session's runner, using the larger Wayland
  /// flow-control window for [`StreamKind::Wland`].
  pub async fn open_stream_kind(
    &self,
    endpoint: StreamKind,
    request: Option<HttpRequestHead>,
  ) -> Option<(StreamSender, StreamReceiver)> {
    let id = self.streams.next_id();
    let (sender, receiver) = if endpoint == StreamKind::Wland {
      self.streams.open_with_window(id, 128, WLAND_WINDOW_BYTES)?
    } else {
      self.streams.open(id)?
    };
    sender
      .announce(Control::StreamOpen {
        stream: id,
        endpoint,
        request,
      })
      .await
      .ok()?;
    Some((sender, receiver))
  }

  /// Opens a Wayland (`wland`) display stream, gated on the runner having
  /// advertised [`ActiveDisplay::Wayland`] so older runners never receive an
  /// unknown `StreamKind::Wland`.
  pub async fn open_wland_stream(self: &Arc<Self>) -> Option<(StreamSender, StreamReceiver, WlandStreamGuard)> {
    if self.active_display() != Some(ActiveDisplay::Wayland) {
      return None;
    }
    self.wland_streams.fetch_add(1, Ordering::Relaxed);
    let guard = WlandStreamGuard { session: self.clone() };
    let (sender, receiver) = self.open_stream_kind(StreamKind::Wland, None).await?;
    Some((sender, receiver, guard))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn step(code: &str) -> RecordedStep {
    RecordedStep {
      action: serde_json::json!({ "type": "click" }),
      code: code.to_owned(),
    }
  }

  #[tokio::test]
  async fn a_viewer_gets_the_newest_frame_and_never_a_backlog() {
    let relay = Relay::new().unwrap();
    let (session, _outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);
    session.frame(Bytes::from_static(b"first"));
    let (mut frames, _) = session.watch();
    for n in 0..100 {
      session.frame(Bytes::from(format!("frame {n}")));
    }
    assert!(frames.has_changed().unwrap());
    assert_eq!(frames.borrow_and_update().as_deref(), Some(b"frame 99".as_slice()));
    assert!(!frames.has_changed().unwrap());
  }

  #[tokio::test]
  async fn steps_reach_viewers_and_the_snapshot() {
    let relay = Relay::new().unwrap();
    let (session, _outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);
    let (_, mut updates) = session.watch();
    session.runner_event(RunnerEvent::Steps {
      steps: vec![step("goto")],
      mode: RecorderMode::Recording,
    });
    session.runner_event(RunnerEvent::Recorded {
      step: step("click"),
      replaces_previous: false,
      replaces_index: None,
    });
    session.runner_event(RunnerEvent::Recorded {
      step: step("dblclick"),
      replaces_previous: true,
      replaces_index: None,
    });
    // A step the recorder rewrote in place, as a fill made a secret.
    session.runner_event(RunnerEvent::Recorded {
      step: step("goto again"),
      replaces_previous: false,
      replaces_index: Some(0),
    });
    session.runner_event(RunnerEvent::Mode {
      mode: RecorderMode::AssertingText,
    });
    assert!(matches!(updates.recv().await.unwrap(), RecorderUpdate::Steps { .. }));
    assert!(matches!(
      updates.recv().await.unwrap(),
      RecorderUpdate::Recorded {
        replaces_previous: false,
        ..
      }
    ));
    let Some(RecorderUpdate::Steps { steps, mode }) = session.snapshot().into_iter().next() else {
      panic!("a snapshot is the step list");
    };
    let codes: Vec<&str> = steps.iter().map(|s| s.code.as_str()).collect();
    assert_eq!(codes, ["goto again", "dblclick"]);
    assert_eq!(mode, RecorderMode::AssertingText);
  }

  #[tokio::test]
  async fn a_full_queue_drops_pointer_moves_and_holds_the_rest() {
    let relay = Relay::new().unwrap();
    let (session, outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);
    for i in 0..COMMAND_QUEUE {
      assert!(session.command(RecorderCommand::KeyDown { key: format!("k{i}") }).await);
    }
    assert!(
      session.command(RecorderCommand::MouseMove { x: 2.0, y: 2.0 }).await,
      "a dropped move is not a closed relay"
    );
    let press = {
      let session = session.clone();
      tokio::spawn(async move { session.command(RecorderCommand::KeyDown { key: "a".into() }).await })
    };
    tokio::task::yield_now().await;
    assert!(!press.is_finished(), "a key press waits for room");
    outbox.recv().await.unwrap();
    assert!(press.await.unwrap());
    let mut last = None;
    while let Some(command) = outbox.try_recv() {
      last = Some(command);
    }
    assert_eq!(last, Some(RecorderCommand::KeyDown { key: "a".into() }));
  }

  #[tokio::test]
  async fn command_queue_coalesces_moves_and_wheels_without_reordering_clicks() {
    use ferricheck_core::recording::MouseButton;

    let relay = Relay::new().unwrap();
    let (session, outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);

    // Consecutive MouseMove overwrites in-place.
    assert!(session.command(RecorderCommand::MouseMove { x: 10.0, y: 20.0 }).await);
    assert!(session.command(RecorderCommand::MouseMove { x: 30.0, y: 40.0 }).await);
    assert!(session.command(RecorderCommand::MouseMove { x: 50.0, y: 60.0 }).await);

    // Discrete click is NOT reordered before the move, nor coalesced with later moves.
    assert!(
      session
        .command(RecorderCommand::MouseDown {
          x: 50.0,
          y: 60.0,
          button: MouseButton::Left,
          click_count: 1,
        })
        .await
    );
    assert!(session.command(RecorderCommand::MouseMove { x: 70.0, y: 80.0 }).await);

    // Consecutive MouseWheel within 2px sums deltas and updates (x, y).
    assert!(
      session
        .command(RecorderCommand::MouseWheel {
          x: 100.0,
          y: 200.0,
          delta_x: 1.5,
          delta_y: 40.0,
        })
        .await
    );
    assert!(
      session
        .command(RecorderCommand::MouseWheel {
          x: 101.5,
          y: 199.0,
          delta_x: -0.5,
          delta_y: 60.0,
        })
        .await
    );
    // MouseWheel more than 2px away starts a new entry.
    assert!(
      session
        .command(RecorderCommand::MouseWheel {
          x: 150.0,
          y: 200.0,
          delta_x: 0.0,
          delta_y: 25.0,
        })
        .await
    );

    let mut drained = Vec::new();
    while let Some(cmd) = outbox.try_recv() {
      drained.push(cmd);
    }
    assert_eq!(
      drained,
      vec![
        RecorderCommand::MouseMove { x: 50.0, y: 60.0 },
        RecorderCommand::MouseDown {
          x: 50.0,
          y: 60.0,
          button: MouseButton::Left,
          click_count: 1,
        },
        RecorderCommand::MouseMove { x: 70.0, y: 80.0 },
        RecorderCommand::MouseWheel {
          x: 101.5,
          y: 199.0,
          delta_x: 1.0,
          delta_y: 100.0,
        },
        RecorderCommand::MouseWheel {
          x: 150.0,
          y: 200.0,
          delta_x: 0.0,
          delta_y: 25.0,
        },
      ]
    );
  }

  #[tokio::test]
  async fn live_state_returns_devtools_pages_emulation_and_steps() {
    use ferricheck_core::ColorScheme;
    use ferricheck_core::detail::{ConsoleSource, RequestPhases};
    use ferricheck_core::recording::PageTab;

    let relay = Relay::new().unwrap();
    let (session, _outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);

    let empty = session.live_state();
    assert_eq!(empty.console.len(), 0);
    assert_eq!(empty.network.len(), 0);
    assert!(empty.pages.is_none());
    assert!(empty.emulation.is_none());
    assert_eq!(empty.steps.len(), 0);

    session.runner_event(RunnerEvent::Steps {
      steps: vec![step("await page.goto('https://example.com')")],
      mode: RecorderMode::Recording,
    });
    session.runner_event(RunnerEvent::Pages(PageList {
      pages: vec![PageTab {
        id: "p1".into(),
        title: "Example".into(),
        url: "https://example.com".into(),
      }],
      watched: Some("p1".into()),
    }));
    session.runner_event(RunnerEvent::Console {
      entry: ConsoleEntry {
        at_ms: Some(12),
        source: ConsoleSource::Page,
        level: "error".into(),
        text: "boom".into(),
        location: Some("https://example.com/app.js:1".into()),
      },
    });
    session.runner_event(RunnerEvent::Network {
      entry: NetworkEntry {
        id: "r1".into(),
        method: "GET".into(),
        url: "https://example.com/api".into(),
        status: 500,
        failure: None,
        mime_type: "application/json".into(),
        size_bytes: Some(42),
        start_ms: 15,
        duration_ms: 8.5,
        phases: RequestPhases::default(),
        protocol: None,
        server_ip: None,
        step_id: None,
        request_headers: Vec::new(),
        response_headers: Vec::new(),
      },
    });
    session.runner_event(RunnerEvent::Emulation(EmulationState {
      color_scheme: Some(ColorScheme::Dark),
      ..EmulationState::default()
    }));

    let live = session.live_state();
    assert_eq!(live.steps.len(), 1);
    assert_eq!(live.steps[0].code, "await page.goto('https://example.com')");
    assert_eq!(live.pages.as_ref().unwrap().watched.as_deref(), Some("p1"));
    assert_eq!(live.console.len(), 1);
    assert_eq!(live.console[0].text, "boom");
    assert_eq!(live.network.len(), 1);
    assert_eq!(live.network[0].status, 500);
    assert_eq!(live.emulation.as_ref().unwrap().color_scheme, Some(ColorScheme::Dark));
  }

  #[tokio::test]
  async fn a_reconnected_runner_replaces_its_old_session() {
    let relay = Relay::new().unwrap();
    let id = Uuid::now_v7();
    let (old, _) = relay.open(id, SessionKind::Cdp);
    let (new, _) = relay.open(id, SessionKind::Cdp);
    assert!(old.ended.is_cancelled());
    relay.close(&old);
    assert!(relay.get(id).is_some_and(|current| Arc::ptr_eq(&current, &new)));
    relay.close(&new);
    assert!(relay.get(id).is_none());
    assert!(!new.command(RecorderCommand::Stop).await, "nobody is listening");
  }

  #[tokio::test]
  async fn a_client_stream_opens_on_the_runner_s_side_and_ends_with_its_socket() {
    let relay = Relay::new().unwrap();
    let (session, mut outbox) = relay.open(Uuid::now_v7(), SessionKind::Cdp);
    let (_sender, mut receiver) = session.open_stream(None).await.unwrap();
    let Some(Outgoing::Control(Control::StreamOpen { endpoint, request, .. })) = outbox.streams.recv().await else {
      panic!("the runner is told about the stream first");
    };
    assert_eq!(endpoint, StreamKind::Cdp);
    assert!(request.is_none());
    session.touch();
    assert!(matches!(
      outbox.streams.recv().await,
      Some(Outgoing::Control(Control::Touch))
    ));
    relay.close(&session);
    assert_eq!(
      receiver.recv().await,
      None,
      "the runner's socket took the stream with it"
    );
  }

  #[tokio::test]
  async fn devtools_ring_buffers_and_emulation_reach_snapshots() {
    use ferricheck_core::ColorScheme;
    use ferricheck_core::detail::{ConsoleSource, RequestPhases};

    let relay = Relay::new().unwrap();
    let (session, _outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);
    let (_, mut updates) = session.watch();

    // Push more than MAX_LIVE_CONSOLE entries; oldest should be evicted.
    for i in 0..(MAX_LIVE_CONSOLE + 25) {
      session.runner_event(RunnerEvent::Console {
        entry: ConsoleEntry {
          at_ms: Some(u32::try_from(i).unwrap()),
          source: ConsoleSource::Page,
          level: "log".into(),
          text: format!("msg-{i}"),
          location: None,
        },
      });
    }

    // Push more than MAX_LIVE_NETWORK entries and upsert an existing one by id.
    for i in 0..(MAX_LIVE_NETWORK + 10) {
      session.runner_event(RunnerEvent::Network {
        entry: NetworkEntry {
          id: format!("req-{i}"),
          method: "GET".into(),
          url: format!("https://example.com/{i}"),
          status: 0,
          failure: None,
          mime_type: String::new(),
          size_bytes: None,
          start_ms: u32::try_from(i).unwrap(),
          duration_ms: 0.0,
          phases: RequestPhases::default(),
          protocol: None,
          server_ip: None,
          step_id: None,
          request_headers: Vec::new(),
          response_headers: Vec::new(),
        },
      });
    }
    // Upsert the last network entry with completion status.
    let last_id = format!("req-{}", MAX_LIVE_NETWORK + 9);
    session.runner_event(RunnerEvent::Network {
      entry: NetworkEntry {
        id: last_id.clone(),
        method: "GET".into(),
        url: format!("https://example.com/{}", MAX_LIVE_NETWORK + 9),
        status: 200,
        failure: None,
        mime_type: "text/html".into(),
        size_bytes: Some(1024),
        start_ms: u32::try_from(MAX_LIVE_NETWORK + 9).unwrap(),
        duration_ms: 42.0,
        phases: RequestPhases::default(),
        protocol: None,
        server_ip: None,
        step_id: None,
        request_headers: Vec::new(),
        response_headers: Vec::new(),
      },
    });

    let emu = EmulationState {
      color_scheme: Some(ColorScheme::Dark),
      locale: Some("en-GB".into()),
      timezone: Some("Europe/Berlin".into()),
      ..EmulationState::default()
    };
    session.runner_event(RunnerEvent::Emulation(emu.clone()));

    // Lagged/late-joining viewer gets bounded Devtools + Emulation in snapshot().
    assert!(matches!(
      updates.recv().await,
      Err(broadcast::error::RecvError::Lagged(_))
    ));
    let snap = session.snapshot();
    let devtools = snap.iter().find_map(|u| match u {
      RecorderUpdate::Devtools { console, network } => Some((console, network)),
      _ => None,
    });
    let (console, network) = devtools.expect("devtools in snapshot");
    assert_eq!(console.len(), MAX_LIVE_CONSOLE);
    assert_eq!(console.first().unwrap().text, "msg-25");
    assert_eq!(console.last().unwrap().text, format!("msg-{}", MAX_LIVE_CONSOLE + 24));
    assert_eq!(network.len(), MAX_LIVE_NETWORK);
    assert_eq!(network.first().unwrap().id, "req-10");
    assert_eq!(network.last().unwrap().id, last_id);
    assert_eq!(network.last().unwrap().status, 200);
    assert_eq!(network.last().unwrap().size_bytes, Some(1024));

    let emu_update = snap.iter().find_map(|u| match u {
      RecorderUpdate::Emulation(state) => Some(state),
      _ => None,
    });
    assert_eq!(emu_update, Some(&emu));
  }

  #[tokio::test]
  async fn wland_stream_requires_wayland_active_display_and_tracks_count() {
    let relay = Relay::new().unwrap();
    let (session, mut outbox) = relay.open(Uuid::now_v7(), SessionKind::Cdp);
    let (_, mut updates) = session.watch();

    // Older runner that never announced Wayland: never sent StreamKind::Wland.
    assert!(session.open_wland_stream().await.is_none());
    assert!(outbox.streams.try_recv().is_err());
    assert_eq!(session.wland_stream_count(), 0);

    // Screencast active: still refused.
    session.runner_event(RunnerEvent::Display {
      active: ActiveDisplay::Screencast,
      available: vec![ActiveDisplay::Screencast],
    });
    assert_eq!(session.active_display(), Some(ActiveDisplay::Screencast));
    assert!(session.open_wland_stream().await.is_none());
    assert!(outbox.streams.try_recv().is_err());

    // Wayland active: broadcast to viewers, included in snapshot, and stream opens.
    session.runner_event(RunnerEvent::Display {
      active: ActiveDisplay::Wayland,
      available: vec![ActiveDisplay::Wayland, ActiveDisplay::Screencast],
    });
    assert_eq!(session.active_display(), Some(ActiveDisplay::Wayland));
    assert!(matches!(
      updates.recv().await.unwrap(),
      RecorderUpdate::Display {
        active: ActiveDisplay::Screencast,
        ..
      }
    ));
    assert!(matches!(
      updates.recv().await.unwrap(),
      RecorderUpdate::Display {
        active: ActiveDisplay::Wayland,
        ..
      }
    ));
    assert!(session.snapshot().iter().any(|update| matches!(
      update,
      RecorderUpdate::Display {
        active: ActiveDisplay::Wayland,
        available
      } if available == &[ActiveDisplay::Wayland, ActiveDisplay::Screencast]
    )));

    let (_sender, _receiver, guard) = session.open_wland_stream().await.unwrap();
    let Some(Outgoing::Control(Control::StreamOpen { endpoint, request, .. })) = outbox.streams.recv().await else {
      panic!("expected StreamOpen for wland");
    };
    assert_eq!(endpoint, StreamKind::Wland);
    assert!(request.is_none());
    assert_eq!(session.streams.len(), 1);
    assert_eq!(session.wland_stream_count(), 1);
    assert_eq!(session.streams.len().saturating_sub(session.wland_stream_count()), 0);

    drop(guard);
    assert_eq!(session.wland_stream_count(), 0);
  }
}
