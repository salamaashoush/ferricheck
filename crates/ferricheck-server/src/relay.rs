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

use bytes::Bytes;
use ferricheck_core::SessionKind;
use ferricheck_core::detail::{ConsoleEntry, NetworkEntry};
use ferricheck_core::mux::{Control, HttpRequestHead, Outgoing, StreamReceiver, StreamSender, Streams};
use ferricheck_core::recording::{
  EmulationState, MAX_LIVE_CONSOLE, MAX_LIVE_NETWORK, PageList, RecordedStep, RecorderCommand, RecorderMode,
  RecorderUpdate, RunnerEvent,
};
use ferricheck_core::session::MAX_STREAMS;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Commands waiting for the runner. A full queue drops pointer moves and
/// holds everything else until there is room.
const COMMAND_QUEUE: usize = 256;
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

/// What the runner's socket writer sends: recorder commands, and the
/// streams' messages.
pub struct Outbox {
  pub commands: mpsc::Receiver<RecorderCommand>,
  pub streams: mpsc::Receiver<Outgoing>,
}

impl Relay {
  pub fn new() -> anyhow::Result<Self> {
    Ok(Self {
      replica: Uuid::now_v7(),
      http: reqwest::Client::builder()
        .http1_only()
        .connect_timeout(std::time::Duration::from_secs(5))
        .build()?,
      sessions: Mutex::default(),
    })
  }

  /// A session for a runner that just connected, and what is to be sent
  /// to it. A session already held here (the runner's previous
  /// connection, not yet noticed as gone) is ended.
  pub fn open(&self, id: Uuid, kind: SessionKind) -> (Arc<Session>, Outbox) {
    let (commands, command_receiver) = mpsc::channel(COMMAND_QUEUE);
    let (stream_sender, stream_receiver) = mpsc::channel(STREAM_QUEUE);
    let session = Arc::new(Session {
      id,
      kind,
      commands,
      streams: Streams::new(stream_sender, MAX_STREAMS),
      frames: watch::channel(None).0,
      updates: broadcast::channel(UPDATE_QUEUE).0,
      state: Mutex::default(),
      viewers: Mutex::default(),
      view: watch::channel((0, 0)).0,
      next_viewer: std::sync::atomic::AtomicU64::new(0),
      clients_changed: tokio::sync::Notify::new(),
      ended: CancellationToken::new(),
    });
    if let Some(previous) = self.sessions.lock().insert(id, session.clone()) {
      previous.ended.cancel();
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

/// One session's relay while its runner is connected here.
pub struct Session {
  pub id: Uuid,
  pub kind: SessionKind,
  commands: mpsc::Sender<RecorderCommand>,
  /// The streams of the clients connected to the session's endpoint.
  pub streams: Arc<Streams>,
  /// The newest frame message, as viewers are sent it.
  frames: watch::Sender<Option<Bytes>>,
  updates: broadcast::Sender<RecorderUpdate>,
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
        // Deadlines go to the session's row, not to its viewers.
        RunnerEvent::Deadlines { .. } => return,
      }
    };
    // No viewer is not an error.
    let _ = self.updates.send(update);
  }

  /// Every step so far, the tabs, buffered `DevTools` entries, and active
  /// emulation state, for a viewer that is new or fell behind.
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
    updates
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
    if command.is_pointer_move() {
      return !matches!(
        self.commands.try_send(command),
        Err(mpsc::error::TrySendError::Closed(_))
      );
    }
    tokio::select! {
      sent = self.commands.send(command) => sent.is_ok(),
      () = self.ended.cancelled() => false,
    }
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
    let id = self.streams.next_id();
    let (sender, receiver) = self.streams.open(id)?;
    sender
      .announce(Control::StreamOpen {
        stream: id,
        endpoint: self.kind,
        request,
      })
      .await
      .ok()?;
    Some((sender, receiver))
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
    let (session, mut outbox) = relay.open(Uuid::now_v7(), SessionKind::Ferridriver);
    for _ in 0..COMMAND_QUEUE {
      assert!(session.command(RecorderCommand::MouseMove { x: 1.0, y: 1.0 }).await);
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
    outbox.commands.recv().await.unwrap();
    assert!(press.await.unwrap());
    let mut last = None;
    while let Ok(command) = outbox.commands.try_recv() {
      last = Some(command);
    }
    assert_eq!(last, Some(RecorderCommand::KeyDown { key: "a".into() }));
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
    assert_eq!(endpoint, SessionKind::Cdp);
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
}
