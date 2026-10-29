//! A `ferridriver` session: a headless browser opened as a ferridriver
//! session listening on loopback, whose screencast streams up to the
//! control plane and whose input comes back down; with the recorder on, the
//! steps it records go up too and its spec is reported at the end.
//!
//! ferridriver's session socket answers a connection's commands in order
//! and a stream holds its connection, so the screencast, the recorder and
//! the commands each get a connection of their own.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use ferricheck_core::Viewport;
use ferricheck_core::recording::{RecordedStep, RecorderCommand, RecorderMode, RunnerEvent};
use ferricheck_core::session::{SessionTask, encode_tagged_frame};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use super::{Driver, Live, Shared, registry};
use crate::exec::Context;
use crate::exec::browser::{Ferridriver, command, first_lines, job_dir, run_child};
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

// ── the ferridriver session ──

/// A ferridriver session this runner opened, or tried to. Dropped without
/// [`Session::close`] (the job was taken away mid-session, or it never
/// fully started), it closes itself in the background.
pub(crate) struct Session {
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

/// The run's ferridriver config: a headless browser in the session's
/// viewport, with the emulated device's user agent, leaving through the
/// job's egress proxy when it has one.
fn session_config(task: &SessionTask, egress: Option<&crate::egress::Settings>) -> serde_json::Value {
  let mut browser = json!({ "headless": true });
  if let Some(egress) = egress {
    browser["proxy"] = egress.browser(ferricheck_core::BrowserName::Chromium);
  }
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
pub(crate) fn session_token() -> String {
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
  fn command(&self, cwd: &Path) -> Ferridriver {
    let mut command = command(&self.ctx, cwd, &Secrets::default());
    command
      .env("FERRIDRIVER_SESSION_DIR", &self.registry)
      .env("FERRIDRIVER_SESSION_TOKEN", &self.token);
    command
  }

  pub(crate) async fn open(ctx: &Context, job: Uuid, task: &SessionTask) -> anyhow::Result<Self> {
    let dir = job_dir(ctx, job);
    let registry = registry(ctx, job).await?;
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(
      dir.join("ferridriver.json"),
      session_config(task, ctx.egress.as_ref()).to_string(),
    )
    .await?;
    let mut session = Self {
      ctx: ctx.clone(),
      registry,
      dir,
      id: format!("session-{}", job.simple()),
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
    // The recorder opens the page itself, so the spec starts with it.
    if let Some(url) = task.url.as_deref().filter(|_| !task.recorder) {
      open.arg(url);
    }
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
    let address = endpoint_address(&descriptor.endpoint)
      .ok_or_else(|| anyhow::anyhow!("the browser's session has no TCP endpoint"))?;
    session.address = match &ctx.sandbox {
      Some(container) => container.reach_address(address).await?,
      None => address.to_owned(),
    };
    Ok(session)
  }

  async fn connect(&self) -> anyhow::Result<Connection> {
    Connection::open(&self.address, &self.token).await
  }

  /// The live view over the session: the screencast, the commands
  /// connection and, for a recording, the recorder.
  pub(crate) async fn live(&self, task: &SessionTask) -> anyhow::Result<Live> {
    let commands = self.connect().await?;
    let (frames_tx, frames) = watch::channel(None);
    tokio::spawn(screencast(self.connect().await?, frames_tx));
    let history = Shared::default();
    let (updates_tx, updates) = mpsc::unbounded_channel();
    let notices = updates_tx.clone();
    let done = if task.recorder {
      let (done_tx, done) = oneshot::channel();
      tokio::spawn(recorder(
        self.connect().await?,
        task.clone(),
        history.clone(),
        updates_tx,
        done_tx,
      ));
      Some(done)
    } else {
      None
    };
    Ok(Live::new(
      task,
      frames,
      history,
      (notices, updates),
      Driver::Session(commands),
      done,
      None,
    ))
  }

  /// Closes the browser, killing the session's host if it does not go.
  pub(crate) async fn close(mut self) {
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
    // In a sandbox the pid is the container's own, naming some other
    // process here; the container's removal ends the session there.
    if !closed && self.pid != 0 && self.ctx.sandbox.is_none() {
      tracing::warn!(
        session = self.id,
        pid = self.pid,
        "the browser's session did not close; killing it"
      );
      super::kill(self.pid).await;
    }
    let _ = tokio::fs::remove_dir_all(&self.registry).await;
  }
}

/// Closes the ferridriver sessions in a registry a runner no longer running
/// left behind; `false` when they would not close.
pub(crate) async fn close_left(ctx: &Context, registry: &Path) -> bool {
  let mut command = command(ctx, &ctx.work_dir, &Secrets::default());
  command
    .env("FERRIDRIVER_SESSION_DIR", registry)
    .args(["session", "close-all"]);
  match run_child(command, Duration::from_secs(60), MAX_LOG).await {
    Ok(finished) if finished.success => true,
    Ok(finished) => {
      tracing::warn!(registry = %registry.display(), output = %first_lines(&finished.stderr, 5), "could not close a previous runner's sessions");
      false
    },
    Err((_, error)) => {
      tracing::warn!(registry = %registry.display(), error, "could not close a previous runner's sessions");
      false
    },
  }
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

pub(crate) struct Connection {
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

  /// Carries out a person's command on the page.
  pub(crate) async fn dispatch(&mut self, command: &RecorderCommand) -> anyhow::Result<()> {
    let Some((verb, args)) = session_call(command) else {
      return Ok(());
    };
    let reply = tokio::time::timeout(COMMAND_TIMEOUT, self.call(verb, args))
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

  /// Stops the recorder and returns the spec and actions it wrote.
  pub(crate) async fn stop_recorder(&mut self) -> anyhow::Result<(String, Vec<serde_json::Value>)> {
    let reply = tokio::time::timeout(STOP_TIMEOUT, self.call("recorder.stop", json!({})))
      .await
      .map_err(|_| anyhow::anyhow!("the recorder did not hand back the spec in time"))??;
    if !reply.ok {
      anyhow::bail!("the recorder could not finish: {}", reply.error.unwrap_or_default());
    }
    let result: RecorderResult = serde_json::from_str(&reply.text)?;
    Ok((result.source, result.actions))
  }
}

/// The session call that carries out `command`; `None` for the ones the
/// session loop handles itself.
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
      frames.send_replace(Some(encode_tagged_frame(viewport, &jpeg)));
    }
  }
}

/// Starts the recorder and reads what it records until it ends, answering
/// with its end: an error, when it ended without being asked to.
async fn recorder(
  mut connection: Connection,
  task: SessionTask,
  history: Shared,
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  done: oneshot::Sender<anyhow::Result<()>>,
) {
  let target = match task.style {
    ferricheck_core::ScriptStyle::Test => "test",
    ferricheck_core::ScriptStyle::Script => "plain",
  };
  let args = json!({ "language": "ts", "target": target, "title": task.title, "url": task.url });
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

#[derive(Deserialize)]
struct RecorderResult {
  source: String,
  #[serde(default)]
  actions: Vec<serde_json::Value>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::SessionKind;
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
    let task = SessionTask {
      session_id: Uuid::nil(),
      kind: SessionKind::Ferridriver,
      url: Some("https://example.com".into()),
      recorder: true,
      title: "recorded on example.com".into(),
      style: ferricheck_core::ScriptStyle::Script,
      viewport: Some(Viewport {
        width: 390,
        height: 844,
      }),
      user_agent: Some("Mozilla/5.0 (iPhone)".into()),
      max_seconds: 900,
      idle_seconds: 300,
    };
    let config = session_config(&task, None);
    assert_eq!(config["mcp"]["browser"]["viewport"]["width"], 390);
    assert_eq!(
      config["mcp"]["browser"]["chromeArgs"][0],
      "--user-agent=Mozilla/5.0 (iPhone)"
    );
    assert_eq!(config["mcp"]["browser"]["headless"], true);
    assert!(config["mcp"]["browser"].get("proxy").is_none());
    let egress = crate::egress::Settings {
      address: "127.0.0.1:4100".parse().unwrap(),
      username: "job".into(),
      password: "secret".into(),
    };
    let proxied = session_config(&task, Some(&egress));
    assert_eq!(proxied["mcp"]["browser"]["proxy"]["server"], "http://127.0.0.1:4100");
    assert_eq!(proxied["mcp"]["browser"]["proxy"]["username"], "job");
    assert_eq!(proxied["mcp"]["browser"]["proxy"]["bypass"], "<-loopback>");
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
