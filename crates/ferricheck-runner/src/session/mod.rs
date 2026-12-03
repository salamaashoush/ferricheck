//! Hosting a browser session for someone elsewhere. The runner serves a
//! browser, adds what the session's kind needs (an MCP server, a recorder),
//! opens a socket out to the control plane, and serves over it: the
//! screencast and input of the live view, the recorder's steps for a
//! recording, and a byte stream to the browser's local endpoint for each
//! client connected to the session (see `ferricheck_core::session`). Every
//! local endpoint listens on loopback behind a token; nothing is reachable
//! from outside the machine except through the control plane. Unless told
//! not to, it records a replay while it runs (`evidence`).
//!
//! The session ends when the control plane says so, when it goes unused for
//! its idle timeout (no client connected and nothing sent to it), at its
//! hard limit, or, for a draft, once its page was read, and the runner
//! reports how it ended with the replay it kept.

mod bridge;
mod cdp;
mod engine;
mod evidence;
mod ferridriver;
mod scripts;
mod served;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use ferricheck_core::detail::{ConsoleEntry, NetworkEntry};
use ferricheck_core::mux::{Chunk, Control, Outgoing, Streams};
use ferricheck_core::protocol::EnvVar;
use ferricheck_core::recording::{
  EmulationState, MAX_LIVE_CONSOLE, MAX_LIVE_NETWORK, MouseButton, PageList, RecordedStep, RecorderCommand,
  RecorderMode, RunnerEvent, is_http_url,
};
use ferricheck_core::session::{
  Binary, FilledSecret, MAX_STREAMS, SavedState, SessionEnd, SessionOutcome, SessionTask, decode_binary,
};
use ferricheck_core::{BrowserName, SessionKind};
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
pub(crate) use served::operator_switches;

/// The file in a session's registry naming the runner process that opened
/// it.
const OWNER: &str = "runner.pid";
/// The file in a session's registry naming the processes it started.
const CHILDREN: &str = "children.pid";
/// Stream messages waiting for the control plane's socket, across every
/// stream; each stream's own window keeps any one from filling it.
const STREAM_QUEUE: usize = 256;

/// How often the runner looks at whether its deadlines moved.
const DEADLINE_TICK: Duration = Duration::from_secs(5);
/// How far the idle deadline moves before the control plane hears of it.
const DEADLINE_SLACK: Duration = Duration::from_secs(5);

/// How the runner starts every session's browser.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct SessionConfig {
  /// Chromium switches every browser session's browser starts with,
  /// comma-separated: `--site-per-process` runs each site in a process of
  /// its own, as desktop Chrome does. No other switch is accepted, so none
  /// can undo the browser's containment; any other stops the runner at
  /// start. A draft's look at a page is a session and gets them; browser
  /// checks and suites do not.
  #[arg(
    long = "session-browser-args",
    value_name = "SWITCH",
    env = "FERRICHECK_SESSION_BROWSER_ARGS",
    value_delimiter = ',',
    allow_hyphen_values = true
  )]
  pub browser_args: Vec<String>,
}

/// Hosts `task` and reports how it ended. `values` are the job's, of which
/// the session holds the ones its task names for typing.
pub async fn host(ctx: &Context, plane: &ControlPlane, job: Uuid, task: &SessionTask, values: &[EnvVar]) {
  let fill: Vec<EnvVar> = values
    .iter()
    .filter(|value| task.fill.contains(&value.name))
    .cloned()
    .collect();
  let (outcome, browser) = run(ctx, plane, job, task, fill).await;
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
    evidence: None,
    secrets: Vec::new(),
    profile_state: None,
    profile_error: None,
  }
}

async fn run(
  ctx: &Context,
  plane: &ControlPlane,
  job: Uuid,
  task: &SessionTask,
  fill: Vec<EnvVar>,
) -> (SessionOutcome, Option<served::Served>) {
  if let Some(url) = &task.url
    && let Err(error) = allowed_target(url, ctx).await
  {
    return (failed(error), None);
  }
  let local = match local_client() {
    Ok(client) => client,
    Err(error) => return (failed(format!("{error:#}")), None),
  };
  let served = match served::Served::start(ctx, job, task).await {
    Ok(served) => served,
    Err(error) => return (failed(format!("{error:#}")), None),
  };
  // Firefox and WebKit are watched, and their state loaded and read, with
  // scripts through what launched them.
  let mut link = None;
  if task.browser != BrowserName::Chromium {
    match engine_link(&served, &local).await {
      Ok(opened) => link = Some(opened),
      Err(error) => return (failed(format!("{error:#}")), Some(served)),
    }
  }
  let redacted = match apply_storage_state(ctx, job, &served, &mut link, task.storage_state.as_ref()).await {
    Ok(values) => values,
    Err(error) => return (failed(format!("{error:#}")), Some(served)),
  };
  // What the agent may type is redacted from the start, from the replay and
  // from every answer of the session's MCP server, so the model reading
  // them never sees it.
  let typed_values = fill
    .iter()
    .fold(crate::secrets::Secrets::new(Vec::new()), |secrets, value| {
      secrets.redacting(&value.name, vec![value.value.clone()])
    });
  let hidden = typed_values.hides_anything().then(|| Arc::new(typed_values.clone()));
  let initial_emulation = cdp::AppliedEmulation::from_task(task);
  let history = Shared::default();
  if initial_emulation.has_any() {
    history.lock().emulation = Some(initial_emulation.to_state());
  }
  let (updates_tx, updates) = mpsc::unbounded_channel::<(u64, RunnerEvent)>();
  let recorder = start_recorder(
    ctx,
    plane,
    job,
    task,
    &served,
    &local,
    typed_values.redacting("STORAGE_STATE", redacted),
    make_live_sink(history.clone(), updates_tx.clone()),
  )
  .await;
  let gateway = task.socket_url.as_deref().and_then(|url| url::Url::parse(url).ok());
  let reader = StateReader {
    ctx: ctx.clone(),
    plane: plane.clone(),
    job,
    browser: Reach::Cdp(served.inside_url.clone()),
  };
  let mut state = None;
  let mut outcome = match live(
    &served,
    task,
    &local,
    recorder.as_ref(),
    (history, (updates_tx, updates)),
    initial_emulation,
    (reader, link),
  )
  .await
  {
    Ok(mut live) => {
      live.fill = fill;
      live.hidden = hidden;
      state.clone_from(&live.state);
      match drive(plane, job, live, local, gateway).await {
        Ok(outcome) => outcome,
        Err(error) => failed(format!("{error:#}")),
      }
    },
    Err(error) => failed(format!("{error:#}")),
  };
  // Read while the browser is still open; a discarded session writes
  // nothing back.
  if task.save_profile
    && outcome.end != SessionEnd::Cancelled
    && let Some(state) = state
  {
    match state.get().await {
      Ok(state) => outcome.profile_state = Some(state),
      Err(error) => outcome.profile_error = Some(format!("{error:#}")),
    }
  }
  if let Some(recorder) = recorder
    && outcome.end != SessionEnd::Cancelled
  {
    outcome.evidence = recorder.finish().await;
  }
  (outcome, Some(served))
}

/// Where a Firefox or `WebKit` session's scripts run: the session host of a
/// live view session, or the MCP server every client of an MCP session
/// reaches.
async fn engine_link(served: &served::Served, local: &reqwest::Client) -> anyhow::Result<engine::Link> {
  if let Some(host) = &served.host {
    return Ok(engine::Link::Host(host.connect().await?));
  }
  match served.view() {
    Some(bridge::Endpoint::Mcp { url, token }) => engine::Link::mcp(&url, &token, local).await,
    _ => anyhow::bail!("the session's browser has nothing to watch it through"),
  }
}

/// Loads `storage_state` into the browser and returns its secret values for redaction.
async fn apply_storage_state(
  ctx: &Context,
  job: Uuid,
  served: &served::Served,
  link: &mut Option<engine::Link>,
  storage_state: Option<&serde_json::Value>,
) -> anyhow::Result<Vec<String>> {
  let Some(state) = storage_state else {
    return Ok(Vec::new());
  };
  match link {
    Some(link) => {
      link
        .run(engine::SET_STATE, serde_json::json!([state]))
        .await
        .map_err(|error| anyhow::anyhow!("could not start from the browser file: {error:#}"))?;
    },
    None => scripts::set_state(ctx, job, &served.inside_url, state).await?,
  }
  Ok(ferricheck_core::browser::storage_state_values(&state.to_string()))
}

#[allow(clippy::too_many_arguments)]
async fn start_recorder(
  ctx: &Context,
  plane: &ControlPlane,
  job: Uuid,
  task: &SessionTask,
  served: &served::Served,
  local: &reqwest::Client,
  secrets: crate::secrets::Secrets,
  live_sink: evidence::LiveSink,
) -> Option<evidence::Recorder> {
  let pages = (task.browser == BrowserName::Chromium).then_some(served.cdp_url.as_str());
  let replay = task.replay.map(|limits| evidence::ReplayTarget {
    dir: crate::exec::files::private_dir(&ctx.work_dir, job).join("replay"),
    limits,
    plane: plane.clone(),
    job,
  });
  match evidence::Recorder::start(pages, local, replay, secrets, Some(live_sink)).await {
    Ok(recorder) => Some(recorder),
    Err(error) => {
      tracing::warn!(%job, error = %format!("{error:#}"), "the session has no live DevTools or replay");
      None
    },
  }
}

fn make_live_sink(history: Shared, updates: mpsc::UnboundedSender<(u64, RunnerEvent)>) -> evidence::LiveSink {
  Arc::new(move |event: RunnerEvent| {
    let sequence = {
      let mut history = history.lock();
      match &event {
        RunnerEvent::Console { entry } => history.push_console(entry.clone()),
        RunnerEvent::Network { entry } => history.upsert_network(entry.clone()),
        _ => {},
      }
      history.sequence += 1;
      history.sequence
    };
    let _ = updates.send((sequence, event));
  })
}

fn make_redactor(
  recorder: Option<&evidence::Recorder>,
  history: Shared,
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
) -> evidence::Redact {
  let inner = recorder.map(evidence::Recorder::redactor);
  Arc::new(move |name: &str, value: &str| {
    if let Some(redact) = &inner {
      redact(name, value);
    }
    let snapshot = {
      let mut history = history.lock();
      history.redact_devtools(name, value);
      (!value.is_empty() && (!history.console.is_empty() || !history.network.is_empty())).then(|| {
        history.sequence += 1;
        (
          history.sequence,
          RunnerEvent::Devtools {
            console: history.console.iter().cloned().collect(),
            network: history.network.iter().cloned().collect(),
          },
        )
      })
    };
    if let Some(update) = snapshot {
      let _ = updates.send(update);
    }
  })
}

/// The live view over a served browser: the runner's own `DevTools`
/// connection watching the page opened last, input through it (or, for a
/// recording, through the recorder's session). A Firefox or `WebKit`
/// browser is watched and driven with
/// scripts over `link` instead, a recording's input played by them too.
async fn live(
  served: &served::Served,
  task: &SessionTask,
  local: &reqwest::Client,
  recorder: Option<&evidence::Recorder>,
  (history, (updates_tx, updates)): (Shared, Updates),
  emulation: cdp::AppliedEmulation,
  (state, link): (StateReader, Option<engine::Link>),
) -> anyhow::Result<Live> {
  if let Some(link) = link {
    return watch_engine(
      served,
      task,
      recorder,
      (history, (updates_tx, updates)),
      emulation,
      (state, link),
    )
    .await;
  }
  let (frames_tx, frames) = watch::channel(None);
  let (pages_tx, pages) = watch::channel(PageList::default());
  let (watched_tx, watched) = oneshot::channel();
  let notices = updates_tx.clone();
  // A recording's page is the recorder's to open, so its spec starts with it.
  let url = task.url.as_deref().filter(|_| !task.recorder);
  let typed = ferridriver::Typed::new(Some(make_redactor(recorder, history.clone(), notices.clone())));
  let input = cdp::watch(
    &served.cdp_url,
    local,
    frames_tx,
    cdp::Watching {
      url,
      viewport: task.viewport,
      tap: recorder.and_then(evidence::Recorder::tap),
      pages: pages_tx,
      emulation,
      // A sandbox's browser runs in a Linux container, whatever the host.
      mac: cfg!(target_os = "macos") && state.ctx.sandbox.is_none(),
    },
    watched_tx,
  )
  .await?;
  let (session, done) = match &served.host {
    Some(host) => {
      let (done_tx, done) = oneshot::channel();
      let controls = host
        .record(task, (history.clone(), typed.clone()), updates_tx, done_tx)
        .await?;
      (Some(controls), done)
    },
    None => (None, watched),
  };
  let mut live = Live::new(
    task,
    (frames, pages),
    history,
    (notices, updates),
    Driver {
      input,
      session,
      scripted: false,
    },
    Some(done),
    served.endpoint(),
  );
  live.ctx = Some(state.ctx.clone());
  live.typed = Some(typed);
  live.mark = recorder.and_then(evidence::Recorder::marker);
  live.state = Some(state);
  Ok(live)
}

/// The live view over a Firefox or `WebKit` browser, watched and driven
/// with scripts over `link`, a recording's input played by them too.
async fn watch_engine(
  served: &served::Served,
  task: &SessionTask,
  recorder: Option<&evidence::Recorder>,
  (history, (updates_tx, updates)): (Shared, Updates),
  emulation: cdp::AppliedEmulation,
  (mut state, link): (StateReader, engine::Link),
) -> anyhow::Result<Live> {
  let (frames_tx, frames) = watch::channel(None);
  let (pages_tx, pages) = watch::channel(PageList::default());
  let (watched_tx, watched) = oneshot::channel();
  let notices = updates_tx.clone();
  let typed = ferridriver::Typed::new(Some(make_redactor(recorder, history.clone(), notices.clone())));
  let (input, scripts) = engine::watch(
    link,
    (frames_tx, pages_tx),
    engine::Watching {
      // A recording's page is the recorder's to open.
      url: task.url.as_deref().filter(|_| !task.recorder),
      tap: recorder.and_then(evidence::Recorder::tap),
      observer: recorder.map(evidence::Recorder::observer),
      host: served.host.as_ref(),
      emulation,
    },
    watched_tx,
  )
  .await?;
  let (session, done) = match &served.host {
    Some(host) if task.recorder => {
      let (done_tx, done) = oneshot::channel();
      let controls = host
        .record(task, (history.clone(), typed.clone()), updates_tx, done_tx)
        .await?;
      (Some(controls), done)
    },
    _ => (None, watched),
  };
  state.browser = Reach::Engine(scripts);
  let mut live = Live::new(
    task,
    (frames, pages),
    history,
    (notices, updates),
    Driver {
      input,
      session,
      scripted: true,
    },
    Some(done),
    served.endpoint(),
  );
  live.ctx = Some(state.ctx.clone());
  live.typed = Some(typed);
  live.mark = recorder.and_then(evidence::Recorder::marker);
  live.state = Some(state);
  Ok(live)
}

/// How the runner reaches the browser to read its storage state: a
/// `DevTools` endpoint as the session's processes reach it, or the live
/// view's scripts.
#[derive(Clone)]
enum Reach {
  Cdp(String),
  Engine(engine::Scripts),
}

/// What reads the browser's storage state when the control plane asks.
#[derive(Clone)]
struct StateReader {
  ctx: Context,
  plane: ControlPlane,
  job: Uuid,
  browser: Reach,
}

impl StateReader {
  async fn get(&self) -> anyhow::Result<serde_json::Value> {
    match &self.browser {
      Reach::Cdp(browser) => scripts::get_state(&self.ctx, self.job, browser).await,
      Reach::Engine(scripts) => scripts.run(engine::GET_STATE, serde_json::json!([])).await,
    }
  }

  /// Reads the state for `request` and hands it to the control plane, off
  /// the session's loop: the script takes a moment.
  fn read(&self, request: Uuid) {
    let reader = self.clone();
    tokio::spawn(async move {
      let saved = match reader.get().await {
        Ok(state) => SavedState {
          request,
          state: Some(state),
          error: None,
        },
        Err(error) => SavedState {
          request,
          state: None,
          error: Some(format!("{error:#}")),
        },
      };
      if let Err(error) = reader.plane.saved_state(reader.job, &saved).await {
        tracing::warn!(job = %reader.job, error = %format!("{error:#}"), "could not hand over a session's state");
      }
    });
  }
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

/// What was recorded so far, plus recent live `DevTools` entries and active
/// emulation state, numbered so a reconnected socket's snapshot and the
/// updates queued behind it never repeat an event.
#[derive(Default)]
struct History {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
  console: VecDeque<ConsoleEntry>,
  network: VecDeque<NetworkEntry>,
  emulation: Option<EmulationState>,
  sequence: u64,
}

impl History {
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

  fn redact_devtools(&mut self, name: &str, value: &str) {
    if value.is_empty() {
      return;
    }
    let secrets = crate::secrets::Secrets::default().redacting(name, vec![value.to_owned()]);
    for entry in &mut self.console {
      secrets.redact_in_place(&mut entry.text);
      if let Some(location) = &mut entry.location {
        secrets.redact_in_place(location);
      }
    }
    for entry in &mut self.network {
      secrets.redact_in_place(&mut entry.url);
      if let Some(failure) = &mut entry.failure {
        secrets.redact_in_place(failure);
      }
      for (_, header_value) in entry
        .request_headers
        .iter_mut()
        .chain(entry.response_headers.iter_mut())
      {
        secrets.redact_in_place(header_value);
      }
    }
  }
}

type Shared = Arc<Mutex<History>>;

/// How a person's input reaches the page: through the browser's `DevTools`
/// Protocol on the page being watched, or for a recording through the
/// recorder's session, which records it. On Firefox and `WebKit` the live
/// view's scripts play the input on the tab shown, a recording's too, and
/// the recorder takes its controls alone.
struct Driver {
  input: cdp::Input,
  session: Option<ferridriver::Connection>,
  scripted: bool,
}

impl Driver {
  /// `shown` is the tab the live view shows: the person's input is for it,
  /// whichever page the recorder last drove.
  async fn dispatch(&mut self, command: &RecorderCommand, shown: Option<&str>) -> anyhow::Result<()> {
    let input = matches!(
      command,
      RecorderCommand::MouseMove { .. }
        | RecorderCommand::MouseDown { .. }
        | RecorderCommand::MouseUp { .. }
        | RecorderCommand::MouseWheel { .. }
        | RecorderCommand::KeyDown { .. }
        | RecorderCommand::KeyUp { .. }
        | RecorderCommand::InsertText { .. }
    );
    match &mut self.session {
      Some(connection) if !(self.scripted && input) => connection.dispatch(command, shown).await,
      _ => self.input.dispatch(command.clone()).await,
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
  frames: watch::Receiver<Option<Bytes>>,
  /// The browser's tabs and the one the live view shows.
  pages: watch::Receiver<PageList>,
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
  started: Instant,
  limit: Instant,
  idle: Instant,
  idle_for: Duration,
  /// The streams of the connection in use; open ones keep the session
  /// from going idle.
  streams: Option<Arc<Streams>>,
  /// The values the built-in agent may have typed into the page.
  fill: Vec<EnvVar>,
  /// The same values, redacted from the MCP server's answers.
  hidden: Option<Arc<crate::secrets::Secrets>>,
  /// Tells the replay input reached the page.
  mark: Option<evidence::InputMark>,
  /// The secrets typed while recording.
  typed: Option<ferridriver::Typed>,
  state: Option<StateReader>,
  /// Runner execution context (for SSRF checks on live navigation when `egress.is_none()`).
  ctx: Option<Context>,
  /// The deadlines last reported: idle (none while busy) and the limit.
  reported: Option<(Option<Instant>, Instant)>,
  /// A press opened a dropdown's options instead, so its release is not
  /// the page's either.
  released: bool,
}

type Updates = (
  mpsc::UnboundedSender<(u64, RunnerEvent)>,
  mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
);

impl Live {
  fn new(
    task: &SessionTask,
    (frames, pages): (watch::Receiver<Option<Bytes>>, watch::Receiver<PageList>),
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
      pages,
      history,
      notices,
      updates: Some(updates),
      driver,
      done,
      endpoint,
      recorder: task.recorder,
      started: now,
      limit: now + Duration::from_secs(u64::from(task.max_seconds)),
      idle: now + idle_for,
      idle_for,
      streams: None,
      fill: Vec::new(),
      hidden: None,
      mark: None,
      typed: None,
      state: None,
      ctx: None,
      reported: None,
      released: false,
    }
  }

  fn active(&mut self) {
    self.idle = Instant::now() + self.idle_for;
  }

  /// Tells the control plane when the session will end by itself, when
  /// that moved since it last heard, or at once with `force`.
  fn report_deadlines(&mut self, force: bool) {
    let now = Instant::now();
    let busy = self.streams.as_ref().is_some_and(|streams| !streams.is_empty());
    let idle = (!busy).then_some(self.idle);
    let moved = match self.reported {
      None => true,
      Some((was_idle, was_limit)) => {
        let slack = |a: Instant, b: Instant| a.max(b) - a.min(b) > DEADLINE_SLACK;
        was_limit != self.limit
          || match (was_idle, idle) {
            (Some(was), Some(now)) => slack(was, now),
            (None, None) => false,
            _ => true,
          }
      },
    };
    if !force && !moved {
      return;
    }
    self.reported = Some((idle, self.limit));
    let millis = |at: Instant| u64::try_from(at.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
    self.event(RunnerEvent::Deadlines {
      idle_ms: idle.map(millis),
      limit_ms: millis(self.limit),
    });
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
    bridges.spawn(bridge::run(
      target,
      local.clone(),
      request,
      (sender, receiver),
      self.hidden.clone(),
    ));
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
      (self.frames.clone(), self.pages.clone()),
      queue,
      self.history.clone(),
      outgoing,
      stop.clone(),
    ));
    self.report_deadlines(true);
    let mut tick = tokio::time::interval(DEADLINE_TICK);
    let ending = loop {
      let message = tokio::select! {
        ending = self.ended() => break Some(ending),
        message = stream.next() => message,
        // Finished bridges are reaped as they go, so the set stays small.
        Some(_) = bridges.join_next(), if !bridges.is_empty() => continue,
        _ = tick.tick() => {
          self.report_deadlines(false);
          continue;
        },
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
          if let Some(ending) = self.command(command).await {
            break Some(ending);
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

  /// Carries out one command from the control plane; the session's end
  /// when it asks for it.
  async fn command(&mut self, command: RecorderCommand) -> Option<Ending> {
    match command {
      RecorderCommand::Stop => return Some(Ending::End(SessionEnd::Stopped)),
      RecorderCommand::Cancel => return Some(Ending::End(SessionEnd::Cancelled)),
      RecorderCommand::Extend { max_seconds } => {
        self.limit = self.started + Duration::from_secs(u64::from(max_seconds));
        self.report_deadlines(true);
      },
      RecorderCommand::SaveState { request } => {
        if let Some(state) = &self.state {
          state.read(request);
        }
      },
      RecorderCommand::FillSecret { request, name, host } => {
        let error = self.fill_secret(&name, &host).await.err();
        if let Some(state) = &self.state {
          let (plane, job) = (state.plane.clone(), state.job);
          tokio::spawn(async move {
            let filled = FilledSecret { request, error };
            if let Err(error) = plane.filled_secret(job, &filled).await {
              tracing::warn!(%job, error = %format!("{error:#}"), "could not answer a fill");
            }
          });
        }
      },
      RecorderCommand::View { width, height } => self.driver.input.view(width, height).await,
      RecorderCommand::SelectPage { page } => self.driver.input.select(page).await,
      RecorderCommand::Pick { index } => {
        if let Some(mark) = &self.mark {
          mark();
        }
        self.driver.input.pick(index).await;
      },
      RecorderCommand::Navigate { .. }
      | RecorderCommand::GoBack
      | RecorderCommand::GoForward
      | RecorderCommand::Reload
      | RecorderCommand::NewTab { .. }
      | RecorderCommand::SetEmulation(_) => self.chrome_or_emulate(command).await,
      RecorderCommand::MouseDown {
        x,
        y,
        button: MouseButton::Left,
        ..
      } if let Some(picker) = self.driver.input.picker_at(x, y).await => {
        // The browser would open its own list, which no screencast
        // shows; the viewer offers the options and the press and its
        // release go nowhere.
        self.released = true;
        self.event(RunnerEvent::Picker(picker));
      },
      RecorderCommand::MouseUp { .. } if self.released => self.released = false,
      command => {
        if let Some(mark) = &self.mark {
          mark();
        }
        let shown = self.pages.borrow().watched.clone();
        if let Err(error) = self.driver.dispatch(&command, shown.as_deref()).await {
          self.notice(format!("{error:#}"));
        }
      },
    }
    None
  }

  /// Carries out live browser chrome and mid-session emulation commands,
  /// enforcing SSRF checks on navigation URLs and surfacing errors as notices
  /// without ending the session.
  async fn chrome_or_emulate(&mut self, command: RecorderCommand) {
    match command {
      RecorderCommand::Navigate { url } => {
        if let Err(error) = check_navigation_target(&url, self.ctx.as_ref()).await {
          self.notice(error);
          return;
        }
        if let Some(mark) = &self.mark {
          mark();
        }
        if let Err(error) = self.driver.input.navigate(url).await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::GoBack => {
        if let Some(mark) = &self.mark {
          mark();
        }
        if let Err(error) = self.driver.input.go_back().await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::GoForward => {
        if let Some(mark) = &self.mark {
          mark();
        }
        if let Err(error) = self.driver.input.go_forward().await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::Reload => {
        if let Some(mark) = &self.mark {
          mark();
        }
        if let Err(error) = self.driver.input.reload().await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::NewTab { url } => {
        if let Some(ref target) = url
          && let Err(error) = check_navigation_target(target, self.ctx.as_ref()).await
        {
          self.notice(error);
          return;
        }
        if let Some(mark) = &self.mark {
          mark();
        }
        if let Err(error) = self.driver.input.new_tab(url).await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::SetEmulation(patch) => {
        if let Err(error) = RecorderCommand::SetEmulation(patch.clone()).validate() {
          self.notice(error);
          return;
        }
        if let Some(mark) = &self.mark {
          mark();
        }
        match self.driver.input.set_emulation(patch).await {
          Ok((emulation, notice)) => {
            let sequence = {
              let mut history = self.history.lock();
              history.emulation = Some(emulation.clone());
              history.sequence += 1;
              history.sequence
            };
            let _ = self.notices.send((sequence, RunnerEvent::Emulation(emulation)));
            if let Some(message) = notice {
              self.notice(message);
            }
          },
          Err(error) => self.notice(format!("{error:#}")),
        }
      },
      _ => {},
    }
  }

  /// Types the job's value `name` into the focused element of the page the
  /// live view shows, which must be on `host`: a value is typed only into
  /// the site it belongs to, whatever a page asked for.
  async fn fill_secret(&mut self, name: &str, host: &str) -> Result<(), String> {
    let value = self
      .fill
      .iter()
      .find(|value| value.name == name)
      .map(|value| value.value.clone())
      .ok_or_else(|| format!("{name} is not one of the values this session may type"))?;
    if value.is_empty() {
      return Err(format!("{name} is empty"));
    }
    let shown = {
      let pages = self.pages.borrow();
      pages
        .watched
        .as_ref()
        .and_then(|watched| pages.pages.iter().find(|page| &page.id == watched))
        .map(|page| page.url.clone())
    };
    let on = shown
      .as_deref()
      .and_then(|url| url::Url::parse(url).ok())
      .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
    if on.as_deref() != Some(host.to_ascii_lowercase().as_str()) {
      return Err(format!(
        "the page shown is on {}, not {host}; {name} is typed only there",
        on.as_deref().unwrap_or("no site")
      ));
    }
    if let Some(mark) = &self.mark {
      mark();
    }
    self
      .driver
      .input
      .dispatch(RecorderCommand::InsertText { text: value })
      .await
      .map_err(|error| format!("{error:#}"))
  }

  /// Tells whoever watches that a command failed. Delivered on the current
  /// connection or lost with it: a notice is about the moment it happened,
  /// and no snapshot holds it.
  fn notice(&self, message: String) {
    self.event(RunnerEvent::Notice { message });
  }

  fn event(&self, event: RunnerEvent) {
    let sequence = {
      let mut history = self.history.lock();
      history.sequence += 1;
      history.sequence
    };
    let _ = self.notices.send((sequence, event));
  }

  /// The outcome: for a recording that ran its course, what the recorder
  /// wrote.
  async fn finish(mut self, ending: Ending) -> anyhow::Result<SessionOutcome> {
    self.driver.input.last_frame().await;
    let end = match ending {
      Ending::End(end) => end,
      Ending::Failed(error) => return Err(error),
    };
    let recorded = matches!(end, SessionEnd::Stopped | SessionEnd::TimeLimit | SessionEnd::Idle) && self.recorder;
    let (spec, actions, secrets) = match &mut self.driver.session {
      Some(connection) if recorded => {
        let recorded = connection.stop_recorder().await?;
        let secrets = match &self.typed {
          Some(typed) => typed.all(recorded.secrets),
          None => recorded.secrets,
        };
        (Some(recorded.spec), recorded.actions, secrets)
      },
      _ => (None, Vec::new(), Vec::new()),
    };
    Ok(SessionOutcome {
      end,
      spec,
      actions,
      error: None,
      evidence: None,
      secrets,
      profile_state: None,
      profile_error: None,
    })
  }
}

/// One connection's sender: the step list first, then every update, the
/// streams' messages, and the newest frame whenever the socket can take
/// one. Hands the update queue back when the connection ends, for the next.
async fn upload(
  mut sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, Message>,
  (mut frames, mut pages): (watch::Receiver<Option<Bytes>>, watch::Receiver<PageList>),
  mut updates: mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
  history: Shared,
  mut outgoing: mpsc::Receiver<Outgoing>,
  stop: CancellationToken,
) -> mpsc::UnboundedReceiver<(u64, RunnerEvent)> {
  let (snapshot, devtools, emulation, seen) = {
    let history = history.lock();
    let steps = RunnerEvent::Steps {
      steps: history.steps.clone(),
      mode: history.mode,
    };
    let devtools = (!history.console.is_empty() || !history.network.is_empty()).then(|| RunnerEvent::Devtools {
      console: history.console.iter().cloned().collect(),
      network: history.network.iter().cloned().collect(),
    });
    let emulation = history.emulation.clone().map(RunnerEvent::Emulation);
    (steps, devtools, emulation, history.sequence)
  };
  let text = |event: &RunnerEvent| Message::Text(serde_json::to_string(event).unwrap_or_default().into());
  if sink.send(text(&snapshot)).await.is_err() {
    return updates;
  }
  if let Some(devtools) = &devtools
    && sink.send(text(devtools)).await.is_err()
  {
    return updates;
  }
  if let Some(emulation) = &emulation
    && sink.send(text(emulation)).await.is_err()
  {
    return updates;
  }
  frames.mark_changed();
  pages.mark_changed();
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
      changed = pages.changed() => {
        if changed.is_err() {
          break;
        }
        let list = pages.borrow_and_update().clone();
        text(&RunnerEvent::Pages(list))
      },
      changed = frames.changed() => {
        if changed.is_err() {
          break;
        }
        let frame = frames.borrow_and_update().clone();
        match frame {
          Some(frame) => Message::Binary(frame),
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

/// Enforces URL syntax and (when no egress proxy is active) the runner's SSRF
/// target policy before navigating a live tab.
async fn check_navigation_target(url: &str, ctx: Option<&Context>) -> Result<(), String> {
  if !is_http_url(url) {
    return Err("only http and https URLs are allowed".to_owned());
  }
  if let Some(ctx) = ctx
    && ctx.egress.is_none()
  {
    allowed_target(url, ctx).await?;
  }
  Ok(())
}

async fn drive(
  plane: &ControlPlane,
  job: Uuid,
  mut live: Live,
  local: reqwest::Client,
  gateway: Option<url::Url>,
) -> anyhow::Result<SessionOutcome> {
  let mut backoff = Duration::from_millis(250);
  let ending = loop {
    let socket = tokio::select! {
      socket = plane.session_socket(job, gateway.as_ref()) => socket,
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

#[cfg(test)]
mod tests {
  use ferricheck_core::detail::{ConsoleSource, RequestPhases};
  use ferricheck_core::session::RecordedSecret;

  use super::*;

  fn dummy_task() -> SessionTask {
    serde_json::from_value(serde_json::json!({
      "sessionId": Uuid::nil(),
      "kind": "ferridriver",
      "maxSeconds": 600,
      "idleSeconds": 120,
    }))
    .unwrap()
  }

  #[test]
  fn history_ring_buffers_cap_at_200_and_re_redact_on_typed_keep() {
    let history = Shared::default();
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();
    let sink = make_live_sink(history.clone(), updates_tx.clone());

    for i in 0..(MAX_LIVE_CONSOLE + 15) {
      sink(RunnerEvent::Console {
        entry: ConsoleEntry {
          at_ms: Some(u32::try_from(i).unwrap()),
          source: ConsoleSource::Page,
          level: "log".into(),
          text: format!("line-{i} pw=hunter2-typed"),
          location: Some("https://shop.example/?pw=hunter2-typed".into()),
        },
      });
    }
    for i in 0..(MAX_LIVE_NETWORK + 10) {
      sink(RunnerEvent::Network {
        entry: NetworkEntry {
          id: format!("req-{i}"),
          method: "GET".into(),
          url: format!("https://shop.example/{i}?pw=hunter2-typed"),
          status: 0,
          failure: Some("ERR hunter2-typed".into()),
          mime_type: String::new(),
          size_bytes: None,
          start_ms: u32::try_from(i).unwrap(),
          duration_ms: 0.0,
          phases: RequestPhases::default(),
          protocol: None,
          server_ip: None,
          step_id: None,
          request_headers: vec![("X-Debug".into(), "hunter2-typed".into())],
          response_headers: Vec::new(),
        },
      });
    }
    // Upsert an existing request by id; count stays capped at MAX_LIVE_NETWORK.
    let updated_id = format!("req-{}", MAX_LIVE_NETWORK + 9);
    sink(RunnerEvent::Network {
      entry: NetworkEntry {
        id: updated_id.clone(),
        method: "GET".into(),
        url: "https://shop.example/final?pw=hunter2-typed".into(),
        status: 200,
        failure: None,
        mime_type: "text/plain".into(),
        size_bytes: Some(42),
        start_ms: 1,
        duration_ms: 5.0,
        phases: RequestPhases::default(),
        protocol: None,
        server_ip: None,
        step_id: None,
        request_headers: vec![("X-Debug".into(), "hunter2-typed".into())],
        response_headers: Vec::new(),
      },
    });
    let mut last_seq = 0;
    while let Ok((seq, _)) = updates_rx.try_recv() {
      last_seq = seq;
    }

    let typed = ferridriver::Typed::new(Some(make_redactor(None, history.clone(), updates_tx)));
    typed.keep(RecordedSecret {
      name: "PASSWORD".into(),
      value: "hunter2-typed".into(),
    });

    let (snapshot_seq, event) = updates_rx
      .try_recv()
      .expect("redactor must emit a refreshed Devtools snapshot");
    assert!(snapshot_seq > last_seq, "snapshot sequence must advance");
    let RunnerEvent::Devtools { console, network } = event else {
      panic!("expected Devtools snapshot, got {event:?}");
    };
    assert_eq!(console.len(), MAX_LIVE_CONSOLE);
    assert_eq!(network.len(), MAX_LIVE_NETWORK);
    let snapshot_json = serde_json::to_string(&(&console, &network)).unwrap();
    assert!(!snapshot_json.contains("hunter2-typed"), "{snapshot_json}");
    assert!(snapshot_json.contains("<secret>PASSWORD</secret>"), "{snapshot_json}");

    let guard = history.lock();
    assert_eq!(guard.console.len(), MAX_LIVE_CONSOLE);
    assert_eq!(guard.network.len(), MAX_LIVE_NETWORK);
    assert_eq!(guard.network.back().unwrap().id, updated_id);
    assert_eq!(guard.network.back().unwrap().status, 200);
    let dumped = serde_json::to_string(&(&guard.console, &guard.network)).unwrap();
    assert!(!dumped.contains("hunter2-typed"), "{dumped}");
    assert!(dumped.contains("<secret>PASSWORD</secret>"), "{dumped}");
  }

  #[test]
  fn make_redactor_skips_devtools_snapshot_when_history_is_empty() {
    let history = Shared::default();
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();
    let redact = make_redactor(None, history, updates_tx);
    redact("TOKEN", "super-secret");
    assert!(updates_rx.try_recv().is_err());
  }

  #[tokio::test]
  async fn navigate_and_new_tab_enforce_ssrf_without_ending_session() {
    let task = dummy_task();
    let (_frames_tx, frames) = watch::channel(None);
    let (_pages_tx, pages) = watch::channel(PageList::default());
    let history = Shared::default();
    let (notices, mut updates) = mpsc::unbounded_channel();
    let (req_tx, mut req_rx) = mpsc::channel(8);
    let mut live = Live::new(
      &task,
      (frames, pages),
      history,
      (notices, mpsc::unbounded_channel().1),
      Driver {
        input: cdp::Input(req_tx),
        session: None,
        scripted: false,
      },
      None,
      None,
    );
    live.ctx = Some(crate::exec::testing::ctx(false, crate::exec::net::Proxies::none()));

    // Loopback and cloud metadata IPs must be refused when ctx.egress is None.
    assert!(
      live
        .command(RecorderCommand::Navigate {
          url: "http://127.0.0.1/admin".into(),
        })
        .await
        .is_none(),
      "SSRF refusal must not end the session"
    );
    assert!(
      live
        .command(RecorderCommand::NewTab {
          url: Some("http://169.254.169.254/latest/meta-data/".into()),
        })
        .await
        .is_none(),
      "SSRF refusal on new_tab must not end the session"
    );
    assert!(
      live
        .command(RecorderCommand::Navigate {
          url: "file:///etc/passwd".into(),
        })
        .await
        .is_none(),
      "non-HTTP URL refusal must not end the session"
    );
    assert!(
      req_rx.try_recv().is_err(),
      "blocked navigation commands must never reach the browser"
    );

    // Three notices emitted.
    for _ in 0..3 {
      let (_, event) = updates.try_recv().expect("expected notice");
      assert!(matches!(event, RunnerEvent::Notice { .. }), "{event:?}");
    }
  }
}
