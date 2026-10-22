//! Recording a browser check for a person in the web app. The runner opens
//! a headless browser as a ferridriver session listening on loopback,
//! streams its screencast and recorder up a socket to the control plane,
//! and dispatches the person's input that comes back down. When the person
//! stops, or a limit is reached, it reports the spec the recorder wrote.
//!
//! ferridriver's session socket answers a connection's commands in order
//! and a stream holds its connection, so the screencast, the recorder and
//! the commands each get a connection of their own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ferricheck_core::Viewport;
use ferricheck_core::recording::{
  RecordTask, RecordedStep, RecorderCommand, RecorderMode, RecordingEnd, RecordingOutcome, RunnerEvent, encode_frame,
};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::exec::Context;
use crate::exec::browser::{allowed_target, command, first_lines, job_dir, run_child};
use crate::secrets::Secrets;

/// Time for `session open` to launch the browser and publish it.
const STARTUP: Duration = Duration::from_secs(90);
/// The longest one command to the browser may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
/// Time for the recorder to hand back the spec once stopped.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const SCREENCAST_QUALITY: u8 = 70;
/// The largest frame the session may send; a screencast JPEG is far below.
const MAX_SESSION_FRAME: usize = 32 * 1024 * 1024;
const MAX_LOG: usize = 16 * 1024;
/// The file in a session's registry naming the runner process that opened
/// it.
const OWNER: &str = "runner.pid";

/// Records `task` and reports how it ended.
pub async fn record(ctx: &Context, plane: &ControlPlane, job: Uuid, task: &RecordTask) {
  let (outcome, session) = run(ctx, plane, job, task).await;
  // The spec goes up before the browser is closed, so the person sees it
  // as soon as possible.
  if outcome.end != RecordingEnd::Cancelled
    && let Err(error) = plane.finish_recording(job, &outcome).await
  {
    tracing::error!(%job, error = %format!("{error:#}"), "could not report the recording");
  }
  if let Some(session) = session {
    session.close().await;
  }
  tracing::info!(%job, end = outcome.end.as_str(), "recording ended");
}

fn failed(error: impl Into<String>) -> RecordingOutcome {
  RecordingOutcome {
    end: RecordingEnd::Error,
    spec: None,
    actions: Vec::new(),
    error: Some(error.into()),
  }
}

async fn run(ctx: &Context, plane: &ControlPlane, job: Uuid, task: &RecordTask) -> (RecordingOutcome, Option<Session>) {
  if let Err(error) = allowed_target(&task.url, ctx).await {
    return (failed(error), None);
  }
  let session = match Session::open(ctx, job, task).await {
    Ok(session) => session,
    Err(error) => return (failed(format!("{error:#}")), None),
  };
  let outcome = match drive(plane, job, task, &session).await {
    Ok(outcome) => outcome,
    Err(error) => failed(format!("{error:#}")),
  };
  (outcome, Some(session))
}

// ── the ferridriver session ──

/// A ferridriver session this runner opened, or tried to. Dropped without
/// [`Session::close`] (the job was taken away mid-recording, or it never
/// fully started), it closes itself in the background.
struct Session {
  ctx: Context,
  /// The session's registry: one per job, so ids never collide and
  /// nothing else on the machine sees it.
  registry: PathBuf,
  dir: PathBuf,
  id: String,
  pid: u32,
  address: String,
  token: String,
  closed: bool,
}

#[derive(Deserialize)]
struct Descriptor {
  id: String,
  endpoint: String,
  pid: u32,
}

/// The run's ferridriver config: a headless browser in the recording's
/// viewport, with the emulated device's user agent.
fn session_config(task: &RecordTask) -> serde_json::Value {
  let mut browser = json!({ "headless": true });
  if let Some(viewport) = task.viewport {
    browser["viewport"] = json!({ "width": viewport.width, "height": viewport.height });
  }
  if let Some(agent) = &task.user_agent {
    browser["chromeArgs"] = json!([format!("--user-agent={agent}")]);
  }
  json!({ "mcp": { "browser": browser } })
}

/// A token for the session's socket: letters and digits, which an endpoint
/// string carries as they are.
fn session_token() -> String {
  format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// `host:port` of a `ws://host:port/?token=...` endpoint.
fn endpoint_address(endpoint: &str) -> Option<&str> {
  let rest = endpoint.strip_prefix("ws://")?;
  let address = rest.split(['/', '?']).next()?;
  (!address.is_empty()).then_some(address)
}

impl Session {
  /// `ferridriver` in `cwd`, with the same environment as a browser check's:
  /// nothing of the runner's beyond what the browser needs to start.
  fn command(&self, cwd: &Path) -> tokio::process::Command {
    let mut command = command(&self.ctx, cwd, &Secrets::default());
    command
      .env("FERRIDRIVER_SESSION_DIR", &self.registry)
      .env("FERRIDRIVER_SESSION_TOKEN", &self.token);
    command
  }

  async fn open(ctx: &Context, job: Uuid, task: &RecordTask) -> anyhow::Result<Self> {
    let dir = job_dir(ctx, job);
    let registry = ctx.work_dir.join("sessions").join(job.to_string());
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::create_dir_all(&registry).await?;
    tokio::fs::write(registry.join(OWNER), std::process::id().to_string()).await?;
    tokio::fs::write(dir.join("ferridriver.json"), session_config(task).to_string()).await?;
    let mut session = Self {
      ctx: ctx.clone(),
      registry,
      dir,
      id: format!("recording-{}", job.simple()),
      pid: 0,
      address: String::new(),
      token: session_token(),
      closed: false,
    };
    let mut open = session.command(&session.dir);
    open.args([
      "session",
      "open",
      &session.id,
      "--config",
      "ferridriver.json",
      "--no-inherit",
      "--headless",
      "--host",
      "127.0.0.1",
      "--port",
      "0",
    ]);
    let opened = run_child(open, STARTUP, MAX_LOG)
      .await
      .map_err(|(_, error)| anyhow::anyhow!("could not start the browser: {error}"))?;
    if !opened.success {
      anyhow::bail!(
        "could not start the browser:\n{}",
        first_lines(&format!("{}{}", opened.stdout, opened.stderr), 20)
      );
    }
    let mut list = session.command(&session.dir);
    list.args(["session", "list", "--format", "json"]);
    let listed = run_child(list, Duration::from_secs(20), MAX_LOG)
      .await
      .map_err(|(_, error)| anyhow::anyhow!("could not find the browser's session: {error}"))?;
    let descriptor = serde_json::from_str::<Vec<Descriptor>>(&listed.stdout)
      .ok()
      .and_then(|all| all.into_iter().find(|descriptor| descriptor.id == session.id))
      .ok_or_else(|| anyhow::anyhow!("the browser's session was not published"))?;
    session.pid = descriptor.pid;
    endpoint_address(&descriptor.endpoint)
      .ok_or_else(|| anyhow::anyhow!("the browser's session has no TCP endpoint"))?
      .clone_into(&mut session.address);
    Ok(session)
  }

  async fn connect(&self) -> anyhow::Result<Connection> {
    Connection::open(&self.address, &self.token).await
  }

  /// Closes the browser, killing the session's host if it does not go.
  async fn close(mut self) {
    self.closed = true;
    self.shut().await;
  }

  /// Run from the registry, which outlives the job's directory: a session
  /// dropped with its job is closed after that directory is gone.
  async fn shut(&self) {
    let mut command = self.command(&self.registry);
    command.args(["session", "close", &self.id]);
    let closed = run_child(command, Duration::from_secs(20), MAX_LOG)
      .await
      .is_ok_and(|finished| finished.success);
    if !closed && self.pid != 0 {
      tracing::warn!(
        session = self.id,
        pid = self.pid,
        "the browser's session did not close; killing it"
      );
      kill(self.pid).await;
    }
    let _ = tokio::fs::remove_dir_all(&self.registry).await;
  }
}

/// Closes the sessions a runner that is no longer running left behind. A
/// session's host outlives the runner that opened it, so one that was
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
    let mut command = command(ctx, &ctx.work_dir, &Secrets::default());
    command
      .env("FERRIDRIVER_SESSION_DIR", &registry)
      .args(["session", "close-all"]);
    match run_child(command, Duration::from_secs(60), MAX_LOG).await {
      Ok(finished) if finished.success => {
        tracing::info!(registry = %registry.display(), "closed the recording sessions a previous runner left");
        let _ = tokio::fs::remove_dir_all(&registry).await;
      },
      Ok(finished) => {
        tracing::warn!(registry = %registry.display(), output = %first_lines(&finished.stderr, 5), "could not close a previous runner's sessions");
      },
      Err((_, error)) => {
        tracing::warn!(registry = %registry.display(), error, "could not close a previous runner's sessions");
      },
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

impl Drop for Session {
  fn drop(&mut self) {
    if self.closed {
      return;
    }
    let orphan = Self {
      ctx: self.ctx.clone(),
      registry: self.registry.clone(),
      dir: self.dir.clone(),
      id: self.id.clone(),
      pid: self.pid,
      address: String::new(),
      token: self.token.clone(),
      closed: true,
    };
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
      runtime.spawn(async move { orphan.shut().await });
    }
  }
}

// ── the session's wire: JSON frames ended by a NUL byte ──

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerFrame {
  Event {
    #[serde(flatten)]
    payload: EventPayload,
  },
  Response {
    id: u64,
    ok: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    error: Option<String>,
  },
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum EventPayload {
  Frame {
    data: String,
    viewport_width: u32,
    viewport_height: u32,
  },
  Recorded {
    action: serde_json::Value,
    code: String,
    #[serde(default)]
    replaces_previous: bool,
  },
  RecorderMode {
    mode: String,
  },
  #[serde(other)]
  Other,
}

struct Connection {
  reader: BufReader<OwnedReadHalf>,
  writer: OwnedWriteHalf,
  next: u64,
}

struct Reply {
  ok: bool,
  text: String,
  error: Option<String>,
}

impl Connection {
  async fn open(address: &str, token: &str) -> anyhow::Result<Self> {
    let stream = TcpStream::connect(address).await?;
    stream.set_nodelay(true)?;
    let (reader, writer) = stream.into_split();
    let mut connection = Self {
      reader: BufReader::new(reader),
      writer,
      next: 0,
    };
    let reply = connection.call("session.auth", json!({ "token": token })).await?;
    if !reply.ok {
      anyhow::bail!(
        "the browser's session refused the runner: {}",
        reply.error.unwrap_or_default()
      );
    }
    Ok(connection)
  }

  async fn send(&mut self, verb: &str, args: serde_json::Value) -> anyhow::Result<u64> {
    let id = self.next;
    self.next += 1;
    let mut frame = serde_json::to_vec(&json!({ "id": id, "verb": verb, "args": args }))?;
    frame.push(0);
    self.writer.write_all(&frame).await?;
    self.writer.flush().await?;
    Ok(id)
  }

  async fn read(&mut self) -> anyhow::Result<Option<ServerFrame>> {
    let mut frame = Vec::new();
    let read = (&mut self.reader)
      .take(u64::try_from(MAX_SESSION_FRAME).unwrap_or(u64::MAX))
      .read_until(0, &mut frame)
      .await?;
    if read == 0 {
      return Ok(None);
    }
    if frame.pop() != Some(0) {
      anyhow::bail!("the browser's session sent an unterminated or oversized frame");
    }
    Ok(Some(serde_json::from_slice(&frame)?))
  }

  /// Sends a command and waits for its response, passing over events.
  async fn call(&mut self, verb: &str, args: serde_json::Value) -> anyhow::Result<Reply> {
    let id = self.send(verb, args).await?;
    loop {
      match self.read().await? {
        Some(ServerFrame::Response {
          id: answered,
          ok,
          text,
          error,
        }) if answered == id => return Ok(Reply { ok, text, error }),
        Some(_) => {},
        None => anyhow::bail!("the browser's session closed the connection"),
      }
    }
  }
}

/// The session call that carries out `command`; `None` for the ones the
/// recording loop handles itself.
fn session_call(command: &RecorderCommand) -> Option<(&'static str, serde_json::Value)> {
  let input = |args: serde_json::Value| Some(("input", args));
  match command {
    RecorderCommand::MouseMove { x, y } => input(json!({ "type": "mouse_move", "x": x, "y": y })),
    RecorderCommand::MouseDown {
      x,
      y,
      button,
      click_count,
    } => input(json!({ "type": "mouse_down", "x": x, "y": y, "button": button.as_str(), "click_count": click_count })),
    RecorderCommand::MouseUp {
      x,
      y,
      button,
      click_count,
    } => input(json!({ "type": "mouse_up", "x": x, "y": y, "button": button.as_str(), "click_count": click_count })),
    RecorderCommand::MouseWheel { x, y, delta_x, delta_y } => {
      input(json!({ "type": "mouse_wheel", "x": x, "y": y, "delta_x": delta_x, "delta_y": delta_y }))
    },
    RecorderCommand::KeyDown { key } => input(json!({ "type": "key_down", "key": key })),
    RecorderCommand::KeyUp { key } => input(json!({ "type": "key_up", "key": key })),
    RecorderCommand::InsertText { text } => input(json!({ "type": "insert_text", "text": text })),
    RecorderCommand::Mode { mode } => Some(("recorder.mode", json!({ "mode": mode.as_str() }))),
    RecorderCommand::Assert { kind } => Some(("recorder.assert", json!({ "kind": kind }))),
    RecorderCommand::Stop | RecorderCommand::Cancel => None,
  }
}

// ── the recording ──

/// What was recorded so far, numbered so a reconnected socket's snapshot
/// and the updates queued behind it never repeat a step.
#[derive(Default)]
struct History {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
  sequence: u64,
}

type Shared = Arc<Mutex<History>>;

/// Reads the screencast, keeping only the newest frame.
async fn screencast(mut connection: Connection, frames: watch::Sender<Option<Vec<u8>>>) {
  if connection
    .send("screencast", json!({ "quality": SCREENCAST_QUALITY }))
    .await
    .is_err()
  {
    return;
  }
  while let Ok(Some(frame)) = connection.read().await {
    if let ServerFrame::Event {
      payload: EventPayload::Frame {
        data,
        viewport_width,
        viewport_height,
      },
    } = frame
      && let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(data)
    {
      let viewport = Viewport {
        width: viewport_width,
        height: viewport_height,
      };
      frames.send_replace(Some(encode_frame(viewport, &jpeg)));
    }
  }
}

/// Starts the recorder and reads what it records until it ends, answering
/// with its end: an error, when it ended without being asked to.
async fn recorder(
  mut connection: Connection,
  task: RecordTask,
  history: Shared,
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  done: oneshot::Sender<anyhow::Result<()>>,
) {
  let args = json!({ "language": "ts", "target": "test", "title": task.title, "url": task.url });
  let started = connection.send("recorder.start", args).await;
  let result = async {
    started?;
    loop {
      let frame = connection
        .read()
        .await?
        .ok_or_else(|| anyhow::anyhow!("the browser closed"))?;
      let event = match frame {
        ServerFrame::Response { ok, error, .. } => {
          if ok {
            return Ok(());
          }
          anyhow::bail!("{}", error.unwrap_or_else(|| "the recorder stopped".to_owned()));
        },
        ServerFrame::Event {
          payload:
            EventPayload::Recorded {
              action,
              code,
              replaces_previous,
            },
        } => {
          let step = RecordedStep { action, code };
          let mut history = history.lock();
          RecordedStep::push(&mut history.steps, step.clone(), replaces_previous);
          history.sequence += 1;
          (
            history.sequence,
            RunnerEvent::Recorded {
              step,
              replaces_previous,
            },
          )
        },
        ServerFrame::Event {
          payload: EventPayload::RecorderMode { mode },
        } => {
          let Ok(mode) = serde_json::from_value::<RecorderMode>(serde_json::Value::String(mode)) else {
            continue;
          };
          let mut history = history.lock();
          history.mode = mode;
          history.sequence += 1;
          (history.sequence, RunnerEvent::Mode { mode })
        },
        ServerFrame::Event { .. } => continue,
      };
      let _ = updates.send(event);
    }
  }
  .await;
  let _ = done.send(result);
}

/// One connection's sender: the step list first, then every update and the
/// newest frame whenever the socket can take one. Hands the update queue
/// back when the connection ends, for the next one.
async fn upload(
  mut sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, Message>,
  mut frames: watch::Receiver<Option<Vec<u8>>>,
  mut updates: mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
  history: Shared,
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
      _ = ping.tick() => Message::Ping(bytes::Bytes::new()),
    };
    if sink.send(message).await.is_err() {
      break;
    }
  }
  let _ = sink.close().await;
  updates
}

/// Why the loop stopped.
enum Ending {
  End(RecordingEnd),
  Failed(anyhow::Error),
}

/// A recording under way: the browser's streams running, the limits
/// counting down.
struct Live {
  commands: Connection,
  frames: watch::Receiver<Option<Vec<u8>>>,
  history: Shared,
  notices: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  /// Held by the uploader of the connection in use, if there is one.
  updates: Option<mpsc::UnboundedReceiver<(u64, RunnerEvent)>>,
  done: oneshot::Receiver<anyhow::Result<()>>,
  limit: Instant,
  idle: Instant,
  idle_for: Duration,
}

impl Live {
  async fn start(session: &Session, task: &RecordTask) -> anyhow::Result<Self> {
    let commands = session.connect().await?;
    let (frames_tx, frames) = watch::channel(None);
    tokio::spawn(screencast(session.connect().await?, frames_tx));
    let history = Shared::default();
    let (updates_tx, updates) = mpsc::unbounded_channel();
    let notices = updates_tx.clone();
    let (done_tx, done) = oneshot::channel();
    tokio::spawn(recorder(
      session.connect().await?,
      task.clone(),
      history.clone(),
      updates_tx,
      done_tx,
    ));
    let now = Instant::now();
    let idle_for = Duration::from_secs(u64::from(task.idle_seconds));
    Ok(Self {
      commands,
      frames,
      history,
      notices,
      updates: Some(updates),
      done,
      limit: now + Duration::from_secs(u64::from(task.max_seconds)),
      idle: now + idle_for,
      idle_for,
    })
  }

  /// Resolves when a limit is reached or the recorder ends on its own.
  async fn ended(&mut self) -> Ending {
    tokio::select! {
      () = tokio::time::sleep_until(self.limit) => Ending::End(RecordingEnd::TimeLimit),
      () = tokio::time::sleep_until(self.idle) => Ending::End(RecordingEnd::Idle),
      result = &mut self.done => match result {
        Ok(Err(error)) => Ending::Failed(error),
        Ok(Ok(())) | Err(_) => Ending::Failed(anyhow::anyhow!("the recorder stopped on its own")),
      },
    }
  }

  /// Relays over one connection to the control plane until it drops
  /// (`None`) or the recording ends.
  async fn relay(&mut self, socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>) -> Option<Ending> {
    let (sink, mut stream) = socket.split();
    let stop = CancellationToken::new();
    let Some(queue) = self.updates.take() else {
      return Some(Ending::Failed(anyhow::anyhow!("the update queue was lost")));
    };
    let uploader = tokio::spawn(upload(
      sink,
      self.frames.clone(),
      queue,
      self.history.clone(),
      stop.clone(),
    ));
    let ending = loop {
      let message = tokio::select! {
        ending = self.ended() => break Some(ending),
        message = stream.next() => message,
      };
      let text = match message {
        Some(Ok(Message::Text(text))) => text,
        Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
        Some(Ok(_)) => continue,
      };
      let Ok(command) = serde_json::from_str::<RecorderCommand>(&text) else {
        continue;
      };
      self.idle = Instant::now() + self.idle_for;
      match command {
        RecorderCommand::Stop => break Some(Ending::End(RecordingEnd::Stopped)),
        RecorderCommand::Cancel => break Some(Ending::End(RecordingEnd::Cancelled)),
        command => {
          if let Err(error) = dispatch(&mut self.commands, &command).await {
            self.notice(format!("{error:#}"));
          }
        },
      }
    };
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
  async fn finish(mut self, ending: Ending) -> anyhow::Result<RecordingOutcome> {
    let end = match ending {
      Ending::End(RecordingEnd::Cancelled) => {
        return Ok(RecordingOutcome {
          end: RecordingEnd::Cancelled,
          spec: None,
          actions: Vec::new(),
          error: None,
        });
      },
      Ending::End(end) => end,
      Ending::Failed(error) => return Err(error),
    };
    let reply = tokio::time::timeout(STOP_TIMEOUT, self.commands.call("recorder.stop", json!({})))
      .await
      .map_err(|_| anyhow::anyhow!("the recorder did not hand back the spec in time"))??;
    if !reply.ok {
      anyhow::bail!("the recorder could not finish: {}", reply.error.unwrap_or_default());
    }
    let result: RecorderResult = serde_json::from_str(&reply.text)?;
    Ok(RecordingOutcome {
      end,
      spec: Some(result.source),
      actions: result.actions,
      error: None,
    })
  }
}

async fn drive(
  plane: &ControlPlane,
  job: Uuid,
  task: &RecordTask,
  session: &Session,
) -> anyhow::Result<RecordingOutcome> {
  let mut live = Live::start(session, task).await?;
  let mut backoff = Duration::from_millis(250);
  let ending = loop {
    let socket = tokio::select! {
      socket = plane.recording_socket(job) => socket,
      ending = live.ended() => break ending,
    };
    match socket {
      Ok(socket) => {
        backoff = Duration::from_millis(250);
        if let Some(ending) = live.relay(socket).await {
          break ending;
        }
      },
      Err(error) => {
        tracing::warn!(%job, error = %format!("{error:#}"), retry_in = ?backoff, "recording socket failed");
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

async fn dispatch(connection: &mut Connection, command: &RecorderCommand) -> anyhow::Result<()> {
  let Some((verb, args)) = session_call(command) else {
    return Ok(());
  };
  let reply = tokio::time::timeout(COMMAND_TIMEOUT, connection.call(verb, args))
    .await
    .map_err(|_| anyhow::anyhow!("the browser did not answer in time"))??;
  if reply.ok {
    Ok(())
  } else {
    Err(anyhow::anyhow!(
      "{}",
      reply.error.unwrap_or_else(|| format!("{verb} failed"))
    ))
  }
}

#[derive(Deserialize)]
struct RecorderResult {
  source: String,
  #[serde(default)]
  actions: Vec<serde_json::Value>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::recording::{MouseButton, PageAssertion};

  #[test]
  fn commands_become_the_session_calls_ferridriver_documents() {
    let call = |command: RecorderCommand| session_call(&command).unwrap();
    assert_eq!(
      call(RecorderCommand::MouseDown {
        x: 120.0,
        y: 35.5,
        button: MouseButton::Left,
        click_count: 2
      }),
      (
        "input",
        json!({ "type": "mouse_down", "x": 120.0, "y": 35.5, "button": "left", "click_count": 2 })
      )
    );
    assert_eq!(
      call(RecorderCommand::MouseWheel {
        x: 1.0,
        y: 2.0,
        delta_x: 0.0,
        delta_y: 120.0
      }),
      (
        "input",
        json!({ "type": "mouse_wheel", "x": 1.0, "y": 2.0, "delta_x": 0.0, "delta_y": 120.0 })
      )
    );
    assert_eq!(
      call(RecorderCommand::InsertText {
        text: "salama@example.com".into()
      }),
      ("input", json!({ "type": "insert_text", "text": "salama@example.com" }))
    );
    assert_eq!(
      call(RecorderCommand::KeyDown { key: "Enter".into() }),
      ("input", json!({ "type": "key_down", "key": "Enter" }))
    );
    assert_eq!(
      call(RecorderCommand::Mode {
        mode: RecorderMode::AssertingVisibility
      }),
      ("recorder.mode", json!({ "mode": "assertingVisibility" }))
    );
    assert_eq!(
      call(RecorderCommand::Assert {
        kind: PageAssertion::Title
      }),
      ("recorder.assert", json!({ "kind": "title" }))
    );
    assert!(session_call(&RecorderCommand::Stop).is_none());
  }

  #[test]
  fn reads_the_session_events_it_relays() {
    let frame: ServerFrame = serde_json::from_value(json!({
      "type": "event", "id": 1, "event": "frame", "data": "/9j/", "timestamp_ms": 1_730_000_000_500_u64,
      "viewport_width": 390, "viewport_height": 844,
    }))
    .unwrap();
    assert!(matches!(
      frame,
      ServerFrame::Event {
        payload: EventPayload::Frame {
          viewport_width: 390,
          ..
        }
      }
    ));
    let recorded: ServerFrame = serde_json::from_value(json!({
      "type": "event", "id": 1, "event": "recorded",
      "action": { "type": "click", "selector": "internal:role=button[name=\"Go\"i]", "locator": "getByRole('button', { name: 'Go' })" },
      "code": "await page.getByRole('button', { name: 'Go' }).click();",
    }))
    .unwrap();
    assert!(matches!(
      recorded,
      ServerFrame::Event {
        payload: EventPayload::Recorded {
          replaces_previous: false,
          ..
        }
      }
    ));
    let console: ServerFrame = serde_json::from_value(
      json!({ "type": "event", "id": 1, "event": "console", "level": "log", "message": "x", "ts_ms": 1 }),
    )
    .unwrap();
    assert!(matches!(
      console,
      ServerFrame::Event {
        payload: EventPayload::Other
      }
    ));
  }

  #[test]
  fn the_session_config_carries_the_device() {
    let task = RecordTask {
      recording_id: Uuid::nil(),
      url: "https://example.com".into(),
      title: "recorded on example.com".into(),
      viewport: Some(Viewport {
        width: 390,
        height: 844,
      }),
      user_agent: Some("Mozilla/5.0 (iPhone)".into()),
      max_seconds: 900,
      idle_seconds: 300,
    };
    let config = session_config(&task);
    assert_eq!(config["mcp"]["browser"]["viewport"]["width"], 390);
    assert_eq!(
      config["mcp"]["browser"]["chromeArgs"][0],
      "--user-agent=Mozilla/5.0 (iPhone)"
    );
    assert_eq!(config["mcp"]["browser"]["headless"], true);
  }

  #[test]
  fn reads_the_address_out_of_an_endpoint() {
    assert_eq!(
      endpoint_address("ws://127.0.0.1:51616/?token=abc"),
      Some("127.0.0.1:51616")
    );
    assert_eq!(endpoint_address("ws://127.0.0.1:9300"), Some("127.0.0.1:9300"));
    assert_eq!(endpoint_address("/tmp/session.sock"), None);
  }
}
