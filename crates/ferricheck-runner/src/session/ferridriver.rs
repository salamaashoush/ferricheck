//! A ferridriver session host listening on loopback: a recording's
//! recorder, connected to the session's served browser, whose recorder
//! writes the steps a person takes in the live view; or, for a Firefox or
//! `WebKit` live view session, the host that launched the browser itself,
//! which the live view drives with scripts. The steps go up as they are
//! recorded and the spec is reported at the end.
//!
//! ferridriver's session socket answers a connection's commands in order
//! and a stream holds its connection, so the recorder and the recorder's
//! controls each get a connection of their own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use bytes::{BufMut as _, Bytes, BytesMut};
use ferricheck_core::recording::{
  FRAME_HEADER, PageList, PageTab, RecordedStep, RecorderCommand, RecorderMode, RunnerEvent, is_secret_name,
};
use ferricheck_core::session::{FRAME_TAG, RecordedSecret, SessionTask};
use ferricheck_core::{BrowserName, Viewport};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use super::Shared;
use super::evidence::{FrameTap, Observer, Tab};
use crate::exec::Context;
use crate::exec::browser::{Ferridriver, command, first_lines, job_dir, run_child};
use crate::secrets::Secrets;

/// Time for `session open` to attach to the browser and publish it.
const STARTUP: Duration = Duration::from_secs(90);
/// The longest one command to the browser may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
/// Time for the recorder to hand back the spec once stopped.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest frame the session may send.
const MAX_SESSION_FRAME: usize = 32 * 1024 * 1024;
const MAX_LOG: usize = 16 * 1024;
/// The session registry inside a sandbox, on its scratch file system.
const SANDBOX_REGISTRY: &str = "/tmp/ferridriver-sessions";

// ── the ferridriver session ──

/// A ferridriver session this runner opened on a served browser, or tried
/// to. Dropped without [`Session::close`] (the job was taken away
/// mid-session, or it never fully started), it closes itself in the
/// background.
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
  /// The runner's end of the pipe on the session host's input: the host
  /// ends, closing its browser, when it closes.
  tie: Option<std::io::PipeWriter>,
}

#[derive(Deserialize)]
struct Descriptor {
  id: String,
  endpoint: String,
  pid: u32,
}

/// What the session host binds: the served browser at a `DevTools`
/// endpoint, as the session's own processes reach it, or a browser of the
/// task's engine it launches itself.
pub(crate) enum Bind<'a> {
  Connect(&'a str),
  Launch,
}

/// The host's ferridriver config: the page it opens takes the session's
/// viewport, as a check's would.
///
/// Headed `WebKit` on Wayland (`wlandr`) rejects `Emulation.setDeviceMetricsOverride`
/// during initial page creation (`protocol error: Failed to resize window`) before
/// its GTK window finishes its first compositor configure; passing `viewport: null`
/// lets the window open cleanly, and any explicit viewport is applied right after
/// via `page.setViewportSize`.
pub(super) fn host_config(task: &SessionTask, extra_headers: &[(String, String)], headed: bool) -> serde_json::Value {
  let mut browser = json!({ "headless": !headed });
  if headed && task.browser == BrowserName::Webkit {
    browser["viewport"] = serde_json::Value::Null;
  } else if let Some(viewport) = task.viewport {
    browser["viewport"] = json!({ "width": viewport.width, "height": viewport.height });
  }
  // The device's screen as context options, so the recording's pages,
  // popups included, are the device's as a check's would be.
  if let Some(screen) = task.screen {
    browser["deviceScaleFactor"] = json!(screen.scale_factor);
    browser["isMobile"] = json!(screen.mobile);
    browser["hasTouch"] = json!(screen.touch);
  }
  if let Some(agent) = &task.user_agent {
    browser["userAgent"] = json!(agent);
  }
  if !extra_headers.is_empty() {
    let headers: serde_json::Map<String, serde_json::Value> = extra_headers
      .iter()
      .map(|(name, value)| (name.clone(), json!(value)))
      .collect();
    browser["extraHTTPHeaders"] = serde_json::Value::Object(headers);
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
    // ferridriver refuses a registry another user owns, and a sandbox's
    // view of the runner's mount can show the host's owner rather than the
    // container's user: there the registry is the container's own.
    let registry = match &self.ctx.sandbox {
      Some(_) => Path::new(SANDBOX_REGISTRY),
      None => self.registry.as_path(),
    };
    command
      .env("FERRIDRIVER_SESSION_DIR", registry)
      .env("FERRIDRIVER_SESSION_TOKEN", &self.token);
    command
  }

  /// Opens a session host on the browser `bind` names.
  pub(crate) async fn open(
    ctx: &Context,
    job: Uuid,
    task: &SessionTask,
    extra_headers: &[(String, String)],
    registry: &Path,
    bind: Bind<'_>,
    wayland_dir: Option<&Path>,
  ) -> anyhow::Result<Self> {
    let dir = job_dir(ctx, job);
    let registry = registry.to_path_buf();
    let headed = wayland_dir.is_some();
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(
      dir.join("recorder.json"),
      host_config(task, extra_headers, headed).to_string(),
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
      tie: None,
    };
    let mut open = session.command(&session.dir);
    open.args([
      "session",
      "open",
      &session.id,
      "--config",
      "recorder.json",
      "--no-inherit",
      "--host",
      "127.0.0.1",
      "--port",
      "0",
    ]);
    match bind {
      Bind::Connect(browser) => {
        open.args(["--connect", browser]);
      },
      Bind::Launch => {
        open.args(["--browser", task.browser.as_str()]);
        if let Some(runtime_dir) = wayland_dir {
          open.arg("--headed");
          super::served::apply_wayland_env(&mut open, runtime_dir);
        }
        // Every context leaves through the job's proxy; the variable keeps
        // its credentials off the command line and out of the config file.
        if let Some(egress) = &ctx.egress {
          open.env("FERRIDRIVER_MCP__BROWSER__PROXY", egress.context_proxy().to_string());
        }
      },
    }
    session.tie = open.tie()?;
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
      .ok_or_else(|| anyhow::anyhow!("the recorder's session was not published"))?;
    session.pid = descriptor.pid;
    let address = endpoint_address(&descriptor.endpoint)
      .ok_or_else(|| anyhow::anyhow!("the browser's session has no TCP endpoint"))?;
    session.address = match &ctx.sandbox {
      Some(container) => container.reach_address(address).await?,
      None => address.to_owned(),
    };
    Ok(session)
  }

  pub(crate) async fn connect(&self) -> anyhow::Result<Connection> {
    Connection::open(&self.address, &self.token).await
  }

  /// Starts the recorder, which opens the task's page itself so the spec
  /// starts with it, writing what it records into `history` and telling
  /// `updates`; `done` hears when it ends on its own. Answers the
  /// connection its controls go through once the recorder is in every
  /// page.
  pub(crate) async fn record(
    &self,
    task: &SessionTask,
    recorded: (Shared, Typed),
    updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
    done: oneshot::Sender<anyhow::Result<()>>,
  ) -> anyhow::Result<Connection> {
    let controls = self.connect().await?;
    let stream = self.connect().await?;
    Ok(start_recording(controls, stream, task.clone(), recorded, updates, done).await)
  }

  /// Streams native screencast frames and push page-list updates from the
  /// session host (`WebKit` `Screencast.startScreencast`, Firefox `BiDi` ~15 fps
  /// + navigation captures, Chromium CDP screencast) until dropped.
  pub(crate) async fn screencast(
    &self,
    frames: watch::Sender<Option<Bytes>>,
    pages: watch::Sender<PageList>,
    tap: Option<FrameTap>,
    observer: Option<Observer>,
    watched: Arc<AtomicBool>,
  ) -> anyhow::Result<Screencast> {
    let mut connection = self.connect().await?;
    connection.send("screencast", json!({ "quality": 70 })).await?;
    let (ended_tx, ended) = oneshot::channel();
    let last_frame: Arc<parking_lot::Mutex<Option<Bytes>>> = Arc::new(parking_lot::Mutex::new(None));
    let cached_frame = Arc::clone(&last_frame);
    let task = tokio::spawn(async move {
      let mut reason = Ok(());
      loop {
        match connection.read().await {
          Ok(Some(ServerFrame::Event {
            payload:
              EventPayload::Frame {
                data,
                viewport_width,
                viewport_height,
              },
          })) => {
            let is_watched = watched.load(Ordering::Relaxed);
            let viewport = Viewport {
              width: viewport_width,
              height: viewport_height,
            };
            let header_len = 1 + FRAME_HEADER;
            let est = base64::decoded_len_estimate(data.len());
            let mut buf = BytesMut::with_capacity(header_len + est);
            buf.put_u8(FRAME_TAG);
            buf.put_u32(viewport.width);
            buf.put_u32(viewport.height);
            buf.resize(header_len + est, 0);
            if let Ok(written) =
              base64::engine::general_purpose::STANDARD.decode_slice(data.as_bytes(), &mut buf[header_len..])
            {
              buf.truncate(header_len + written);
              let tagged = buf.freeze();
              *cached_frame.lock() = Some(tagged.clone());
              if let Some(tap) = &tap {
                tap(viewport, tagged.slice(header_len..));
              }
              if is_watched {
                frames.send_replace(Some(tagged));
              }
            }
          },
          Ok(Some(ServerFrame::Event {
            payload: EventPayload::Pages { pages: listed },
          })) => {
            if let Some(observer) = &observer {
              let read: Vec<Tab<'_>> = listed
                .iter()
                .map(|entry| Tab {
                  url: &entry.url,
                  title: &entry.title,
                })
                .collect();
              observer.tabs(&read);
            }
            let list = page_list(&listed);
            pages.send_if_modified(|current| {
              let changed = *current != list;
              if changed {
                *current = list;
              }
              changed
            });
          },
          Ok(Some(ServerFrame::Response { ok: false, error, .. })) => {
            reason = Err(anyhow::anyhow!(
              "{}",
              error.unwrap_or_else(|| "the browser's screencast stopped".to_owned())
            ));
            break;
          },
          Ok(Some(ServerFrame::Response { ok: true, .. }) | None) => break,
          Ok(Some(ServerFrame::Event { .. })) => {},
          Err(error) => {
            reason = Err(error);
            break;
          },
        }
      }
      let _ = ended_tx.send(reason);
    });
    Ok(Screencast {
      task: task.abort_handle(),
      ended: Some(ended),
      last_frame,
    })
  }

  /// Closes the browser, killing the session's host if it does not go.
  pub(crate) async fn close(mut self) {
    self.closed = true;
    self.shut().await;
  }

  /// Run from the registry on non-sandboxed runs (which outlives the job's
  /// directory: a session dropped with its job is closed after that directory
  /// is gone), or from `/tmp` inside a sandbox where the host registry is
  /// never bind-mounted.
  async fn shut(&self) {
    let cwd = if self.ctx.sandbox.is_some() {
      Path::new("/tmp")
    } else {
      self.registry.as_path()
    };
    let mut command = self.command(cwd);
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
      tie: self.tie.take(),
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

/// A live native screencast task against a ferridriver session host; dropping
/// it aborts the stream and closes its dedicated connection.
pub(crate) struct Screencast {
  task: tokio::task::AbortHandle,
  ended: Option<oneshot::Receiver<anyhow::Result<()>>>,
  last_frame: Arc<parking_lot::Mutex<Option<Bytes>>>,
}

impl Screencast {
  /// Resolves when the screencast stream exits (browser closed or failed).
  pub(crate) fn take_ended(&mut self) -> Option<oneshot::Receiver<anyhow::Result<()>>> {
    self.ended.take()
  }

  /// Most recent frame decoded from the screencast, even if it arrived while
  /// no viewer was watching (e.g. a static `WebKit` page that finished painting
  /// before a viewer opened its socket).
  pub(crate) fn last_frame(&self) -> Option<Bytes> {
    self.last_frame.lock().clone()
  }
}

impl Drop for Screencast {
  fn drop(&mut self) {
    self.task.abort();
  }
}

#[derive(Debug, Deserialize)]
pub(crate) struct PageEntry {
  pub(crate) page: String,
  pub(crate) url: String,
  #[serde(default)]
  pub(crate) title: String,
  #[serde(default)]
  pub(crate) selected: bool,
}

fn page_list(entries: &[PageEntry]) -> PageList {
  let watched = entries
    .iter()
    .find(|entry| entry.selected)
    .or_else(|| entries.first())
    .map(|entry| entry.page.clone());
  PageList {
    pages: entries
      .iter()
      .map(|entry| PageTab {
        id: entry.page.clone(),
        title: entry.title.clone(),
        url: entry.url.clone(),
      })
      .collect(),
    watched,
  }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum EventPayload {
  Frame {
    data: String,
    viewport_width: u32,
    viewport_height: u32,
  },
  Pages {
    pages: Vec<PageEntry>,
  },
  Recorded {
    action: serde_json::Value,
    code: String,
    #[serde(default)]
    replaces_previous: bool,
    /// The earlier step this one rewrites, when the recorder rewrote one.
    #[serde(default, alias = "replacesIndex")]
    replaces_index: Option<u32>,
  },
  /// A value typed into a secret field, which the steps read as
  /// `process.env.<name>`: the only message carrying it.
  Secret {
    name: String,
    value: String,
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
  buf: Vec<u8>,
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
      buf: Vec::with_capacity(64 * 1024),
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
    const MAX_KEPT_BUF: usize = 2 * 1024 * 1024;
    self.buf.clear();
    if self.buf.capacity() > MAX_KEPT_BUF {
      self.buf.shrink_to(64 * 1024);
    }
    let read = (&mut self.reader)
      .take(u64::try_from(MAX_SESSION_FRAME).unwrap_or(u64::MAX))
      .read_until(0, &mut self.buf)
      .await?;
    if read == 0 {
      return Ok(None);
    }
    if self.buf.pop() != Some(0) {
      anyhow::bail!("the browser's session sent an unterminated or oversized frame");
    }
    Ok(Some(serde_json::from_slice(&self.buf)?))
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

  /// Runs `code` with `args` against the bound browser's default context,
  /// as `page`, `context` and `request` see it, and answers its value.
  pub(crate) async fn run(&mut self, code: &str, args: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    let reply = tokio::time::timeout(COMMAND_TIMEOUT, self.call("run", json!({ "code": code, "args": args })))
      .await
      .map_err(|_| anyhow::anyhow!("the browser did not answer in time"))??;
    if !reply.ok {
      anyhow::bail!("{}", reply.error.unwrap_or_else(|| "the script failed".to_owned()));
    }
    super::engine::script_value(&serde_json::from_str(&reply.text)?)
  }

  /// Carries out `command` on the page `page` names (a target id), the
  /// tab the live view shows, or else the context's active page.
  pub(crate) async fn dispatch(&mut self, command: &RecorderCommand, page: Option<&str>) -> anyhow::Result<()> {
    let Some((verb, mut args)) = session_call(command) else {
      return Ok(());
    };
    if verb == "input"
      && let Some(page) = page
    {
      args["page"] = json!(page);
    }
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

  /// Selects `page` (target id) on the bound context, bringing it to front so
  /// subsequent `input` commands and the active screencast follow it.
  pub(crate) async fn select_page(&mut self, page: &str) -> anyhow::Result<Vec<PageEntry>> {
    let reply = tokio::time::timeout(COMMAND_TIMEOUT, self.call("page.select", json!({ "page": page })))
      .await
      .map_err(|_| anyhow::anyhow!("the browser did not answer in time"))??;
    if !reply.ok {
      anyhow::bail!("{}", reply.error.unwrap_or_else(|| "page.select failed".to_owned()));
    }
    Ok(serde_json::from_str(&reply.text)?)
  }

  /// Records an explicit address-bar navigation on the active recorder.
  pub(crate) async fn record_navigate(&mut self, url: &str) -> anyhow::Result<()> {
    let reply = tokio::time::timeout(COMMAND_TIMEOUT, self.call("recorder.navigate", json!({ "url": url })))
      .await
      .map_err(|_| anyhow::anyhow!("the browser did not answer in time"))??;
    if reply.ok {
      Ok(())
    } else {
      anyhow::bail!(
        "{}",
        reply.error.unwrap_or_else(|| "recorder.navigate failed".to_owned())
      );
    }
  }

  /// Stops the recorder and returns what it wrote: the spec, its actions
  /// and the secrets the spec reads.
  pub(crate) async fn stop_recorder(&mut self) -> anyhow::Result<Recorded> {
    let reply = tokio::time::timeout(STOP_TIMEOUT, self.call("recorder.stop", json!({})))
      .await
      .map_err(|_| anyhow::anyhow!("the recorder did not hand back the spec in time"))??;
    if !reply.ok {
      anyhow::bail!("the recorder could not finish: {}", reply.error.unwrap_or_default());
    }
    let result: RecorderResult = serde_json::from_str(&reply.text)?;
    Ok(Recorded {
      spec: result.source,
      actions: result.actions,
      secrets: result.secrets,
    })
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
    RecorderCommand::TreatAsSecret { step, name } => Some(("recorder.secret", json!({ "step": step, "name": name }))),
    RecorderCommand::Stop
    | RecorderCommand::Cancel
    | RecorderCommand::Extend { .. }
    | RecorderCommand::SaveState { .. }
    | RecorderCommand::FillSecret { .. }
    | RecorderCommand::View { .. }
    | RecorderCommand::SelectPage { .. }
    | RecorderCommand::ClosePage { .. }
    | RecorderCommand::Pick { .. }
    | RecorderCommand::Navigate { .. }
    | RecorderCommand::GoBack
    | RecorderCommand::GoForward
    | RecorderCommand::Reload
    | RecorderCommand::NewTab { .. }
    | RecorderCommand::SetEmulation(_)
    | RecorderCommand::SetTunnel { .. }
    | RecorderCommand::Ping { .. } => None,
  }
}

/// `recorder.start`'s arguments for `task`. A value typed into a secret
/// field becomes `process.env.NAME` in the steps, and only the `secret`
/// event carries it.
fn start_args(task: &SessionTask) -> serde_json::Value {
  let (language, target) = match task.style {
    ferricheck_core::ScriptStyle::Test => ("ts", "test"),
    ferricheck_core::ScriptStyle::Script => ("ts", "plain"),
    ferricheck_core::ScriptStyle::Bdd => ("gherkin", "script"),
  };
  json!({ "language": language, "target": target, "title": task.title, "url": task.url, "secrets": "env" })
}

/// Starts recording on `stream` and answers `controls` once the recorder
/// says its first mode, which ferridriver sends when it is in every page:
/// input before then goes unrecorded, so a viewer handed the controls
/// sooner could drive steps the recording never sees. A recorder that ends
/// first answers too; `done` says why.
async fn start_recording(
  controls: Connection,
  stream: Connection,
  task: SessionTask,
  recorded: (Shared, Typed),
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  done: oneshot::Sender<anyhow::Result<()>>,
) -> Connection {
  let (attached, ready) = oneshot::channel();
  tokio::spawn(recorder(stream, task, recorded, updates, attached, done));
  let _ = ready.await;
  controls
}

/// Starts the recorder and reads what it records until it ends, answering
/// with its end: an error, when it ended without being asked to.
/// `attached` hears the recorder's first mode.
async fn recorder(
  mut connection: Connection,
  task: SessionTask,
  (history, typed): (Shared, Typed),
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  attached: oneshot::Sender<()>,
  done: oneshot::Sender<anyhow::Result<()>>,
) {
  let mut attached = Some(attached);
  let started = connection.send("recorder.start", start_args(&task)).await;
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
              replaces_index,
            },
        } => {
          let step = RecordedStep { action, code };
          let mut history = history.lock();
          RecordedStep::push(&mut history.steps, step.clone(), replaces_previous, replaces_index);
          history.sequence += 1;
          (
            history.sequence,
            RunnerEvent::Recorded {
              step,
              replaces_previous,
              replaces_index,
            },
          )
        },
        // Kept on the runner and in the finish report alone: nothing of
        // it goes up the socket.
        ServerFrame::Event {
          payload: EventPayload::Secret { name, value },
        } => {
          typed.keep(RecordedSecret { name, value });
          continue;
        },
        ServerFrame::Event {
          payload: EventPayload::RecorderMode { mode },
        } => {
          if let Some(attached) = attached.take() {
            let _ = attached.send(());
          }
          let Ok(mode) = serde_json::from_value::<RecorderMode>(serde_json::Value::String(mode)) else {
            continue;
          };
          let mut history = history.lock();
          history.set_mode(mode);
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
  #[serde(default)]
  secrets: Vec<RecordedSecret>,
}

/// What a recording wrote.
pub(crate) struct Recorded {
  pub spec: String,
  pub actions: Vec<serde_json::Value>,
  pub secrets: Vec<RecordedSecret>,
}

/// The secrets typed while recording, kept in memory on the runner until
/// the finish report carries them, each redacted from the replay as it
/// arrives.
#[derive(Clone)]
pub(crate) struct Typed {
  kept: Arc<parking_lot::Mutex<Vec<RecordedSecret>>>,
  redact: Option<super::evidence::Redact>,
}

impl Typed {
  pub(crate) fn new(redact: Option<super::evidence::Redact>) -> Self {
    Self {
      kept: Arc::default(),
      redact,
    }
  }

  /// Keeps `secret`, in place of one of the same name. A name the spec
  /// could not read it by is not a secret the recorder made.
  pub(crate) fn keep(&self, secret: RecordedSecret) {
    if !is_secret_name(&secret.name) {
      return;
    }
    if let Some(redact) = &self.redact {
      redact(&secret.name, &secret.value);
    }
    let mut kept = self.kept.lock();
    kept.retain(|kept| kept.name != secret.name);
    kept.push(secret);
  }

  /// Every secret kept, with the recorder's own final list taking
  /// precedence.
  pub(crate) fn all(&self, last: Vec<RecordedSecret>) -> Vec<RecordedSecret> {
    for secret in last {
      self.keep(secret);
    }
    self.kept.lock().clone()
  }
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
          viewport_height: 844,
          ..
        }
      }
    ));
    let pages: ServerFrame = serde_json::from_value(json!({
      "type": "event", "id": 1, "event": "pages",
      "pages": [
        { "page": "p1", "url": "https://a.test/", "title": "A", "selected": false },
        { "page": "p2", "url": "https://b.test/", "title": "B", "selected": true },
      ]
    }))
    .unwrap();
    let ServerFrame::Event {
      payload: EventPayload::Pages { pages },
    } = pages
    else {
      panic!("expected pages event");
    };
    let list = page_list(&pages);
    assert_eq!(list.watched.as_deref(), Some("p2"));
    assert_eq!(list.pages.len(), 2);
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

  /// A session host that lets every connection in, and whose recorder
  /// says its first mode only once `release` fires.
  async fn host(release: Arc<tokio::sync::Notify>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
      while let Ok((stream, _)) = listener.accept().await {
        let release = release.clone();
        tokio::spawn(async move {
          let (reader, mut writer) = stream.into_split();
          let mut reader = BufReader::new(reader);
          loop {
            let mut frame = Vec::new();
            if reader.read_until(0, &mut frame).await.unwrap_or(0) == 0 {
              return;
            }
            frame.pop();
            let command: serde_json::Value = serde_json::from_slice(&frame).unwrap();
            let reply = if command["verb"] == "recorder.start" {
              release.notified().await;
              json!({ "type": "event", "id": command["id"], "event": "recorder_mode", "mode": "recording" })
            } else {
              json!({ "type": "response", "id": command["id"], "ok": true })
            };
            let mut bytes = serde_json::to_vec(&reply).unwrap();
            bytes.push(0);
            if writer.write_all(&bytes).await.is_err() {
              return;
            }
          }
        });
      }
    });
    address
  }

  #[tokio::test]
  async fn a_recording_hands_over_its_controls_once_the_recorder_is_in_every_page() {
    let release = Arc::new(tokio::sync::Notify::new());
    let address = host(release.clone()).await;
    let controls = Connection::open(&address, "token").await.unwrap();
    let stream = Connection::open(&address, "token").await.unwrap();
    let task: SessionTask = serde_json::from_value(json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "url": "https://shop.example.com/", "recorder": true,
      "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let (updates, _updates) = mpsc::unbounded_channel();
    let (done, _done) = oneshot::channel();
    let started = start_recording(
      controls,
      stream,
      task,
      (Shared::default(), Typed::new(None)),
      updates,
      done,
    );
    tokio::pin!(started);
    assert!(
      tokio::time::timeout(Duration::from_millis(300), &mut started)
        .await
        .is_err(),
      "the controls came before the recorder was in every page"
    );
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), started)
      .await
      .expect("the controls once the recorder is in every page");
  }

  #[test]
  fn recordings_keep_typed_secrets_out_of_their_steps() {
    let task: SessionTask = serde_json::from_value(json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "url": "https://shop.example.com/", "recorder": true,
      "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    assert_eq!(start_args(&task)["secrets"], "env");
    assert_eq!(
      session_call(&RecorderCommand::TreatAsSecret {
        step: 3,
        name: "API_KEY".into()
      }),
      Some(("recorder.secret", json!({ "step": 3, "name": "API_KEY" })))
    );
    let secret: ServerFrame = serde_json::from_value(
      json!({ "type": "event", "id": 1, "event": "secret", "name": "PASSWORD", "value": "hunter2-typed" }),
    )
    .unwrap();
    assert!(matches!(
      secret,
      ServerFrame::Event {
        payload: EventPayload::Secret { ref name, ref value }
      } if name == "PASSWORD" && value == "hunter2-typed"
    ));
    for replaced in [json!({ "replaces_index": 2 }), json!({ "replacesIndex": 2 })] {
      let mut frame = json!({ "type": "event", "id": 1, "event": "recorded",
                              "action": { "type": "fill", "value": null, "secret": "PASSWORD" },
                              "code": "await page.getByLabel('Password').fill(process.env.PASSWORD);" });
      frame
        .as_object_mut()
        .unwrap()
        .extend(replaced.as_object().unwrap().clone());
      let ServerFrame::Event {
        payload: EventPayload::Recorded { replaces_index, .. },
      } = serde_json::from_value(frame).unwrap()
      else {
        panic!("a recorded step");
      };
      assert_eq!(replaces_index, Some(2));
    }

    let redacted = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let typed = Typed::new(Some({
      let redacted = redacted.clone();
      Arc::new(move |name: &str, value: &str| redacted.lock().push((name.to_owned(), value.to_owned())))
    }));
    typed.keep(RecordedSecret {
      name: "PASSWORD".into(),
      value: "hunter2-typed".into(),
    });
    typed.keep(RecordedSecret {
      name: "not a name".into(),
      value: "elsewhere".into(),
    });
    let all = typed.all(vec![RecordedSecret {
      name: "PASSWORD".into(),
      value: "hunter2-typed".into(),
    }]);
    assert_eq!(all.len(), 1, "one per name, and only names the spec can read");
    assert_eq!(redacted.lock()[0], ("PASSWORD".to_owned(), "hunter2-typed".to_owned()));
    assert!(
      !format!("{all:?}").contains("hunter2"),
      "a secret's value is never printed"
    );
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

  #[test]
  fn start_args_maps_bdd_to_gherkin_script() {
    let task: SessionTask = serde_json::from_value(json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "url": "https://shop.example.com/", "recorder": true,
      "style": "bdd", "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let args = start_args(&task);
    assert_eq!(args["language"], "gherkin");
    assert_eq!(args["target"], "script");
  }

  #[test]
  fn host_config_includes_extra_http_headers_and_headed_flag() {
    let task: SessionTask = serde_json::from_value(json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let without = host_config(&task, &[], false);
    assert_eq!(without["mcp"]["browser"]["headless"], true);
    assert!(without["mcp"]["browser"].get("extraHTTPHeaders").is_none());

    let with = host_config(&task, &[("X-WAF-Bypass".into(), "token-value".into())], true);
    assert_eq!(with["mcp"]["browser"]["headless"], false);
    assert_eq!(
      with["mcp"]["browser"]["extraHTTPHeaders"]["X-WAF-Bypass"],
      "token-value"
    );

    let webkit_task: SessionTask = serde_json::from_value(json!({
      "sessionId": Uuid::nil(), "kind": "ferridriver", "browser": "webkit",
      "viewport": { "width": 1024, "height": 768 }, "maxSeconds": 900, "idleSeconds": 300,
    }))
    .unwrap();
    let webkit_headless = host_config(&webkit_task, &[], false);
    assert_eq!(webkit_headless["mcp"]["browser"]["viewport"]["width"], 1024);
    let webkit_headed = host_config(&webkit_task, &[], true);
    assert_eq!(webkit_headed["mcp"]["browser"]["viewport"], serde_json::Value::Null);
  }
}
