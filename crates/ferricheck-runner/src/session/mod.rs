//! Hosting a browser session for someone elsewhere. The runner starts the
//! browser the session's kind needs, opens a socket out to the control
//! plane, and serves over it: the screencast and input of the live view,
//! the recorder for a recording, and a byte stream to the browser's local
//! endpoint for each client connected to the session (see
//! `ferricheck_core::session`). Every local endpoint listens on loopback
//! behind a token; nothing is reachable from outside the machine except
//! through the control plane.
//!
//! The session ends when the control plane says so, when it goes unused for
//! its idle timeout (no client connected and nothing sent to it), or at its
//! hard limit, and the runner reports how it ended.

mod bridge;
mod cdp;
mod credentials;
mod ferridriver;
mod served;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use ferricheck_core::SessionKind;
use ferricheck_core::mux::{Chunk, Control, Outgoing, Streams};
use ferricheck_core::recording::{RecordedStep, RecorderCommand, RecorderMode, RunnerEvent};
use ferricheck_core::session::{Binary, MAX_STREAMS, SessionEnd, SessionOutcome, SessionTask, decode_binary};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::exec::Context;
use crate::exec::browser::allowed_target;

/// The file in a session's registry naming the runner process that opened
/// it.
const OWNER: &str = "runner.pid";
/// The file in a session's registry naming the processes it started.
const CHILDREN: &str = "children.pid";
/// Stream messages waiting for the control plane's socket, across every
/// stream; each stream's own window keeps any one from filling it.
const STREAM_QUEUE: usize = 256;

/// Hosts `task` and reports how it ended.
pub async fn host(ctx: &Context, plane: &ControlPlane, job: Uuid, task: &SessionTask) {
  let (outcome, browser) = run(ctx, plane, job, task).await;
  // A recording's spec goes up before the browser is closed, so the person
  // sees it as soon as possible.
  if outcome.end != SessionEnd::Cancelled
    && let Err(error) = plane.finish_session(job, &outcome).await
  {
    tracing::error!(%job, error = %format!("{error:#}"), "could not report the session");
  }
  if let Some(browser) = browser {
    browser.close().await;
  }
  tracing::info!(%job, end = outcome.end.as_str(), "session ended");
}

fn failed(error: impl Into<String>) -> SessionOutcome {
  SessionOutcome {
    end: SessionEnd::Error,
    spec: None,
    actions: Vec::new(),
    error: Some(error.into()),
  }
}

/// The browser a session runs, which outlives the live view to be closed
/// after the outcome is reported.
enum Browser {
  Ferridriver(ferridriver::Session),
  Served(served::Served),
}

impl Browser {
  async fn close(self) {
    match self {
      Self::Ferridriver(session) => session.close().await,
      Self::Served(served) => served.close().await,
    }
  }
}

async fn run(ctx: &Context, plane: &ControlPlane, job: Uuid, task: &SessionTask) -> (SessionOutcome, Option<Browser>) {
  if let Some(url) = &task.url
    && let Err(error) = allowed_target(url, ctx).await
  {
    return (failed(error), None);
  }
  let local = match local_client() {
    Ok(client) => client,
    Err(error) => return (failed(format!("{error:#}")), None),
  };
  let started = match task.kind {
    SessionKind::Ferridriver => match ferridriver::Session::open(ctx, job, task).await {
      Ok(session) => {
        let live = session.live(task).await;
        (Browser::Ferridriver(session), live)
      },
      Err(error) => return (failed(format!("{error:#}")), None),
    },
    SessionKind::Cdp | SessionKind::Mcp => match served::Served::start(ctx, job, task).await {
      Ok(served) => {
        let live = served.live(task, &local).await;
        (Browser::Served(served), live)
      },
      Err(error) => return (failed(format!("{error:#}")), None),
    },
  };
  let (browser, live) = started;
  let outcome = match live {
    Ok(live) => match drive(plane, job, live, local).await {
      Ok(outcome) => outcome,
      Err(error) => failed(format!("{error:#}")),
    },
    Err(error) => failed(format!("{error:#}")),
  };
  (outcome, Some(browser))
}

/// For the session's own endpoints on loopback: HTTP/1.1, since a
/// WebSocket is an HTTP/1.1 upgrade, and never through the runner's proxy.
pub(crate) fn local_client() -> anyhow::Result<reqwest::Client> {
  Ok(
    reqwest::Client::builder()
      .http1_only()
      .no_proxy()
      .connect_timeout(Duration::from_secs(5))
      .build()?,
  )
}

/// Where a session keeps its bookkeeping: outside its job's directory, so
/// it outlives it.
#[must_use]
pub fn registry_dir(ctx: &Context, job: Uuid) -> PathBuf {
  ctx.work_dir.join("sessions").join(job.to_string())
}

/// The directory for a session's bookkeeping, naming the runner that
/// opened it.
async fn registry(ctx: &Context, job: Uuid) -> anyhow::Result<PathBuf> {
  let registry = registry_dir(ctx, job);
  tokio::fs::create_dir_all(&registry).await?;
  tokio::fs::write(registry.join(OWNER), std::process::id().to_string()).await?;
  Ok(registry)
}

/// Closes what sessions of a runner that is no longer running left behind.
/// A session's browser outlives the runner that opened it, so one that was
/// killed leaves its browsers open until a runner sharing its work
/// directory starts. Sessions of a runner still running are left alone.
pub async fn sweep(ctx: &Context) {
  let Ok(mut registries) = tokio::fs::read_dir(ctx.work_dir.join("sessions")).await else {
    return;
  };
  while let Ok(Some(entry)) = registries.next_entry().await {
    let registry = entry.path();
    let owner = tokio::fs::read_to_string(registry.join(OWNER))
      .await
      .ok()
      .and_then(|pid| pid.trim().parse::<u32>().ok());
    if let Some(owner) = owner
      && alive(owner).await
    {
      continue;
    }
    let children = tokio::fs::read_to_string(registry.join(CHILDREN))
      .await
      .unwrap_or_default();
    for pid in children.split_whitespace().filter_map(|pid| pid.parse::<u32>().ok()) {
      if is_ferridriver(pid).await {
        terminate(pid);
      }
    }
    if ferridriver::close_left(ctx, &registry).await {
      tracing::info!(registry = %registry.display(), "closed the sessions a previous runner left");
      let _ = tokio::fs::remove_dir_all(&registry).await;
    }
  }
}

#[cfg(unix)]
async fn alive(pid: u32) -> bool {
  tokio::process::Command::new("kill")
    .args(["-0", &pid.to_string()])
    .stderr(std::process::Stdio::null())
    .status()
    .await
    .is_ok_and(|status| status.success())
}

#[cfg(not(unix))]
async fn alive(pid: u32) -> bool {
  tokio::process::Command::new("tasklist")
    .args(["/FI", &format!("PID eq {pid}"), "/NH"])
    .output()
    .await
    .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
}

/// Whether `pid` is still a ferridriver process, and not another that took
/// its number since.
#[cfg(unix)]
async fn is_ferridriver(pid: u32) -> bool {
  tokio::process::Command::new("ps")
    .args(["-p", &pid.to_string(), "-o", "comm="])
    .output()
    .await
    .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("ferridriver"))
}

#[cfg(not(unix))]
async fn is_ferridriver(pid: u32) -> bool {
  tokio::process::Command::new("tasklist")
    .args(["/FI", &format!("PID eq {pid}"), "/NH"])
    .output()
    .await
    .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("ferridriver"))
}

#[cfg(unix)]
async fn kill(pid: u32) {
  let _ = tokio::process::Command::new("kill")
    .args(["-KILL", &pid.to_string()])
    .status()
    .await;
}

#[cfg(not(unix))]
async fn kill(pid: u32) {
  let _ = tokio::process::Command::new("taskkill")
    .args(["/F", "/PID", &pid.to_string()])
    .status()
    .await;
}

/// Asks a process to end, as a supervisor would, so it closes its browser.
#[cfg(unix)]
fn terminate(pid: u32) {
  if let Ok(pid) = i32::try_from(pid) {
    let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
  }
}

#[cfg(not(unix))]
fn terminate(pid: u32) {
  let _ = std::process::Command::new("taskkill")
    .args(["/PID", &pid.to_string()])
    .spawn();
}

// ── the live session ──

/// What was recorded so far, numbered so a reconnected socket's snapshot
/// and the updates queued behind it never repeat a step.
#[derive(Default)]
struct History {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
  sequence: u64,
}

type Shared = Arc<Mutex<History>>;

/// How a person's input reaches the page.
enum Driver {
  /// Through ferridriver's session protocol.
  Session(ferridriver::Connection),
  /// Through the browser's `DevTools` Protocol, on the page being watched.
  Cdp(cdp::Input),
}

impl Driver {
  async fn dispatch(&mut self, command: &RecorderCommand) -> anyhow::Result<()> {
    match self {
      Self::Session(connection) => connection.dispatch(command).await,
      Self::Cdp(input) => input.dispatch(command.clone()).await,
    }
  }
}

/// Why the loop stopped.
enum Ending {
  End(SessionEnd),
  Failed(anyhow::Error),
}

/// A session under way: the browser's streams running, the limits counting
/// down.
struct Live {
  /// The newest screencast frame, tagged for the control plane's socket.
  frames: watch::Receiver<Option<Vec<u8>>>,
  history: Shared,
  notices: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  /// Held by the uploader of the connection in use, if there is one.
  updates: Option<mpsc::UnboundedReceiver<(u64, RunnerEvent)>>,
  driver: Driver,
  /// Resolves when the recorder or the browser ends on its own.
  done: Option<oneshot::Receiver<anyhow::Result<()>>>,
  /// Where clients' streams go on this machine.
  endpoint: Option<bridge::Endpoint>,
  recorder: bool,
  limit: Instant,
  idle: Instant,
  idle_for: Duration,
  /// The streams of the connection in use; open ones keep the session
  /// from going idle.
  streams: Option<Arc<Streams>>,
}

type Updates = (
  mpsc::UnboundedSender<(u64, RunnerEvent)>,
  mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
);

impl Live {
  fn new(
    task: &SessionTask,
    frames: watch::Receiver<Option<Vec<u8>>>,
    history: Shared,
    (notices, updates): Updates,
    driver: Driver,
    done: Option<oneshot::Receiver<anyhow::Result<()>>>,
    endpoint: Option<bridge::Endpoint>,
  ) -> Self {
    let now = Instant::now();
    let idle_for = Duration::from_secs(u64::from(task.idle_seconds));
    Self {
      frames,
      history,
      notices,
      updates: Some(updates),
      driver,
      done,
      endpoint,
      recorder: task.recorder,
      limit: now + Duration::from_secs(u64::from(task.max_seconds)),
      idle: now + idle_for,
      idle_for,
      streams: None,
    }
  }

  fn active(&mut self) {
    self.idle = Instant::now() + self.idle_for;
  }

  /// Resolves when a limit is reached or the browser ends on its own. A
  /// client connected keeps the session from going idle.
  async fn ended(&mut self) -> Ending {
    loop {
      tokio::select! {
        () = tokio::time::sleep_until(self.limit) => return Ending::End(SessionEnd::TimeLimit),
        () = tokio::time::sleep_until(self.idle) => {
          if self.streams.as_ref().is_some_and(|streams| !streams.is_empty()) {
            self.active();
            continue;
          }
          return Ending::End(SessionEnd::Idle);
        },
        result = async {
          match &mut self.done {
            Some(done) => done.await,
            None => std::future::pending().await,
          }
        } => return match result {
          Ok(Err(error)) => Ending::Failed(error),
          Ok(Ok(())) | Err(_) => Ending::Failed(anyhow::anyhow!("the browser stopped on its own")),
        },
      }
    }
  }

  /// Takes a client's stream: bridged to the local endpoint, or refused
  /// when this session has no endpoint of that kind.
  fn accept(
    &self,
    streams: &Arc<Streams>,
    bridges: &mut JoinSet<()>,
    local: &reqwest::Client,
    stream: u32,
    endpoint: SessionKind,
    request: Option<ferricheck_core::mux::HttpRequestHead>,
  ) {
    let target = self.endpoint.clone().filter(|target| target.kind() == endpoint);
    let opened = target.and_then(|target| streams.open(stream).map(|halves| (target, halves)));
    let Some((target, (sender, receiver))) = opened else {
      let _ = streams.sender().try_send(Outgoing::Control(Control::StreamEnd {
        stream,
        error: Some(format!(
          "this session has no {endpoint} endpoint, or no room for another client"
        )),
      }));
      return;
    };
    bridges.spawn(bridge::run(target, local.clone(), request, sender, receiver));
  }

  /// Relays over one connection to the control plane until it drops
  /// (`None`) or the session ends.
  async fn relay(
    &mut self,
    socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
    local: &reqwest::Client,
  ) -> Option<Ending> {
    let (sink, mut stream) = socket.split();
    let stop = CancellationToken::new();
    let Some(queue) = self.updates.take() else {
      return Some(Ending::Failed(anyhow::anyhow!("the update queue was lost")));
    };
    let (out, outgoing) = mpsc::channel(STREAM_QUEUE);
    let streams = Streams::new(out, MAX_STREAMS);
    self.streams = Some(streams.clone());
    let mut bridges = JoinSet::new();
    let uploader = tokio::spawn(upload(
      sink,
      self.frames.clone(),
      queue,
      self.history.clone(),
      outgoing,
      stop.clone(),
    ));
    let ending = loop {
      let message = tokio::select! {
        ending = self.ended() => break Some(ending),
        message = stream.next() => message,
        // Finished bridges are reaped as they go, so the set stays small.
        Some(_) = bridges.join_next(), if !bridges.is_empty() => continue,
      };
      match message {
        Some(Ok(Message::Binary(message))) => {
          self.active();
          if let Some(Binary::Data { stream, kind, payload }) = decode_binary(&message) {
            let payload = message.slice(message.len() - payload.len()..);
            streams.deliver(stream, Chunk { kind, payload });
          }
        },
        Some(Ok(Message::Text(text))) => {
          self.active();
          if let Some(control) = Control::parse(&text) {
            match control {
              Control::StreamOpen {
                stream,
                endpoint,
                request,
              } => self.accept(&streams, &mut bridges, local, stream, endpoint, request),
              Control::Touch => {},
              other => {
                streams.control(&other);
              },
            }
            continue;
          }
          let Ok(command) = serde_json::from_str::<RecorderCommand>(&text) else {
            continue;
          };
          match command {
            RecorderCommand::Stop => break Some(Ending::End(SessionEnd::Stopped)),
            RecorderCommand::Cancel => break Some(Ending::End(SessionEnd::Cancelled)),
            command => {
              if let Err(error) = self.driver.dispatch(&command).await {
                self.notice(format!("{error:#}"));
              }
            },
          }
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
        Some(Ok(_)) => {},
      }
    };
    streams.close_all();
    bridges.shutdown().await;
    self.streams = None;
    stop.cancel();
    match uploader.await {
      Ok(queue) => self.updates = Some(queue),
      Err(error) => return Some(Ending::Failed(anyhow::anyhow!("the uploader failed: {error}"))),
    }
    ending
  }

  /// Tells whoever watches that a command failed. Delivered on the current
  /// connection or lost with it: a notice is about the moment it happened,
  /// and no snapshot holds it.
  fn notice(&self, message: String) {
    let sequence = {
      let mut history = self.history.lock();
      history.sequence += 1;
      history.sequence
    };
    let _ = self.notices.send((sequence, RunnerEvent::Notice { message }));
  }

  /// The outcome: for a recording that ran its course, what the recorder
  /// wrote.
  async fn finish(mut self, ending: Ending) -> anyhow::Result<SessionOutcome> {
    let end = match ending {
      Ending::End(end) => end,
      Ending::Failed(error) => return Err(error),
    };
    let recorded = matches!(end, SessionEnd::Stopped | SessionEnd::TimeLimit | SessionEnd::Idle) && self.recorder;
    let (spec, actions) = match &mut self.driver {
      Driver::Session(connection) if recorded => {
        let (spec, actions) = connection.stop_recorder().await?;
        (Some(spec), actions)
      },
      _ => (None, Vec::new()),
    };
    Ok(SessionOutcome {
      end,
      spec,
      actions,
      error: None,
    })
  }
}

/// One connection's sender: the step list first, then every update, the
/// streams' messages, and the newest frame whenever the socket can take
/// one. Hands the update queue back when the connection ends, for the next.
async fn upload(
  mut sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, Message>,
  mut frames: watch::Receiver<Option<Vec<u8>>>,
  mut updates: mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
  history: Shared,
  mut outgoing: mpsc::Receiver<Outgoing>,
  stop: CancellationToken,
) -> mpsc::UnboundedReceiver<(u64, RunnerEvent)> {
  let (snapshot, seen) = {
    let history = history.lock();
    (
      RunnerEvent::Steps {
        steps: history.steps.clone(),
        mode: history.mode,
      },
      history.sequence,
    )
  };
  let text = |event: &RunnerEvent| Message::Text(serde_json::to_string(event).unwrap_or_default().into());
  if sink.send(text(&snapshot)).await.is_err() {
    return updates;
  }
  frames.mark_changed();
  let mut ping = tokio::time::interval(Duration::from_secs(20));
  loop {
    let message = tokio::select! {
      biased;
      () = stop.cancelled() => break,
      update = updates.recv() => match update {
        Some((sequence, event)) if sequence > seen => text(&event),
        Some(_) => continue,
        None => break,
      },
      out = outgoing.recv() => match out {
        Some(Outgoing::Control(control)) => Message::Text(serde_json::to_string(&control).unwrap_or_default().into()),
        Some(Outgoing::Data(data)) => Message::Binary(Bytes::from(data)),
        None => break,
      },
      changed = frames.changed() => {
        if changed.is_err() {
          break;
        }
        let frame = frames.borrow_and_update().clone();
        match frame {
          Some(frame) => Message::Binary(frame.into()),
          None => continue,
        }
      },
      _ = ping.tick() => Message::Ping(Bytes::new()),
    };
    if sink.send(message).await.is_err() {
      break;
    }
  }
  let _ = sink.close().await;
  updates
}

async fn drive(
  plane: &ControlPlane,
  job: Uuid,
  mut live: Live,
  local: reqwest::Client,
) -> anyhow::Result<SessionOutcome> {
  let mut backoff = Duration::from_millis(250);
  let ending = loop {
    let socket = tokio::select! {
      socket = plane.session_socket(job) => socket,
      ending = live.ended() => break ending,
    };
    match socket {
      Ok(socket) => {
        backoff = Duration::from_millis(250);
        if let Some(ending) = live.relay(socket, &local).await {
          break ending;
        }
      },
      Err(error) => {
        tracing::warn!(%job, error = %format!("{error:#}"), retry_in = ?backoff, "session socket failed");
        tokio::select! {
          () = tokio::time::sleep(backoff) => {},
          ending = live.ended() => break ending,
        }
        backoff = (backoff * 2).min(Duration::from_secs(10));
      },
    }
  };
  live.finish(ending).await
}
