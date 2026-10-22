//! The live half of a recording: frames and recorded steps from the runner
//! to whoever watches, input from them back to the runner.
//!
//! The replica a recording's runner connected to holds its [`Session`]. A
//! person's socket that reached the same replica attaches to the session
//! directly; one that reached another replica is proxied to it, through the
//! address the holding replica wrote on the recording row. Frames never
//! queue: each viewer is sent the newest frame when its socket is ready for
//! one, so a slow viewer sees fewer frames rather than older ones.

use std::sync::Arc;

use bytes::Bytes;
use ferricheck_core::recording::{RecordedStep, RecorderCommand, RecorderMode, RecorderUpdate, RunnerEvent};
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

/// The sessions this replica holds, by recording.
pub struct Relay {
  /// This process, as recording rows name it. Fresh on every start, so a
  /// row naming a replica that restarted names none that is running.
  pub replica: Uuid,
  /// For sockets to other replicas. HTTP/1.1 only: a WebSocket is an
  /// HTTP/1.1 upgrade.
  pub http: reqwest::Client,
  sessions: Mutex<FxHashMap<Uuid, Arc<Session>>>,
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

  /// A session for a runner that just connected, and the commands meant
  /// for it. A session the recording already had here (the runner's
  /// previous connection, not yet noticed as gone) is ended.
  pub fn open(&self, recording: Uuid) -> (Arc<Session>, mpsc::Receiver<RecorderCommand>) {
    let (commands, receiver) = mpsc::channel(COMMAND_QUEUE);
    let session = Arc::new(Session {
      recording,
      commands,
      frames: watch::channel(None).0,
      updates: broadcast::channel(UPDATE_QUEUE).0,
      state: Mutex::default(),
      ended: CancellationToken::new(),
    });
    if let Some(previous) = self.sessions.lock().insert(recording, session.clone()) {
      previous.ended.cancel();
    }
    (session, receiver)
  }

  #[must_use]
  pub fn get(&self, recording: Uuid) -> Option<Arc<Session>> {
    self.sessions.lock().get(&recording).cloned()
  }

  /// Ends `session` and forgets it, unless a newer one for the recording
  /// has taken its place.
  pub fn close(&self, session: &Arc<Session>) {
    session.ended.cancel();
    let mut sessions = self.sessions.lock();
    if sessions
      .get(&session.recording)
      .is_some_and(|current| Arc::ptr_eq(current, session))
    {
      sessions.remove(&session.recording);
    }
  }
}

#[derive(Default)]
struct Steps {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
}

/// One recording's relay while its runner is connected here.
pub struct Session {
  pub recording: Uuid,
  commands: mpsc::Sender<RecorderCommand>,
  /// The newest frame message, as the runner sent it.
  frames: watch::Sender<Option<Bytes>>,
  updates: broadcast::Sender<RecorderUpdate>,
  state: Mutex<Steps>,
  /// Cancelled when the runner's connection ends.
  pub ended: CancellationToken,
}

impl Session {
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
        } => {
          RecordedStep::push(&mut state.steps, step.clone(), replaces_previous);
          RecorderUpdate::Recorded {
            step,
            replaces_previous,
          }
        },
        RunnerEvent::Mode { mode } => {
          state.mode = mode;
          RecorderUpdate::Mode { mode }
        },
        RunnerEvent::Notice { message } => RecorderUpdate::Notice { message },
      }
    };
    // No viewer is not an error.
    let _ = self.updates.send(update);
  }

  /// Every step so far, for a viewer that is new or fell behind.
  #[must_use]
  pub fn snapshot(&self) -> RecorderUpdate {
    let state = self.state.lock();
    RecorderUpdate::Steps {
      steps: state.steps.clone(),
      mode: state.mode,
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
    let (session, _commands) = relay.open(Uuid::now_v7());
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
    let (session, _commands) = relay.open(Uuid::now_v7());
    let (_, mut updates) = session.watch();
    session.runner_event(RunnerEvent::Steps {
      steps: vec![step("goto")],
      mode: RecorderMode::Recording,
    });
    session.runner_event(RunnerEvent::Recorded {
      step: step("click"),
      replaces_previous: false,
    });
    session.runner_event(RunnerEvent::Recorded {
      step: step("dblclick"),
      replaces_previous: true,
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
    let RecorderUpdate::Steps { steps, mode } = session.snapshot() else {
      panic!("a snapshot is the step list");
    };
    let codes: Vec<&str> = steps.iter().map(|s| s.code.as_str()).collect();
    assert_eq!(codes, ["goto", "dblclick"]);
    assert_eq!(mode, RecorderMode::AssertingText);
  }

  #[tokio::test]
  async fn a_full_queue_drops_pointer_moves_and_holds_the_rest() {
    let relay = Relay::new().unwrap();
    let (session, mut commands) = relay.open(Uuid::now_v7());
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
    commands.recv().await.unwrap();
    assert!(press.await.unwrap());
    let mut last = None;
    while let Ok(command) = commands.try_recv() {
      last = Some(command);
    }
    assert_eq!(last, Some(RecorderCommand::KeyDown { key: "a".into() }));
  }

  #[tokio::test]
  async fn a_reconnected_runner_replaces_its_old_session() {
    let relay = Relay::new().unwrap();
    let recording = Uuid::now_v7();
    let (old, _) = relay.open(recording);
    let (new, _) = relay.open(recording);
    assert!(old.ended.is_cancelled());
    relay.close(&old);
    assert!(relay.get(recording).is_some_and(|current| Arc::ptr_eq(&current, &new)));
    relay.close(&new);
    assert!(relay.get(recording).is_none());
    assert!(!new.command(RecorderCommand::Stop).await, "nobody is listening");
  }
}
