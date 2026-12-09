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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use ferricheck_core::BrowserName;
use ferricheck_core::detail::{ConsoleEntry, NetworkEntry};
use ferricheck_core::mux::{Chunk, Control, Outgoing, StreamKind, Streams, WLAND_WINDOW_BYTES};
use ferricheck_core::protocol::EnvVar;
use ferricheck_core::recording::{
  EmulationState, MAX_LIVE_CONSOLE, MAX_LIVE_NETWORK, MouseButton, PageList, RecordedStep, RecorderCommand,
  RecorderMode, RunnerEvent, is_http_url,
};
use ferricheck_core::session::{
  ActiveDisplay, Binary, FilledSecret, MAX_STREAMS, SavedState, SessionEnd, SessionOutcome, SessionTask, decode_binary,
};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::egress::{Egress, TunnelSocket, Upstream};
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
/// Bounded drop-oldest capacity for high-volume live console & network events.
const DEVTOOLS_QUEUE: usize = 512;
/// Maximum `DevTools` events drained per batch in `upload()`.
const DEVTOOLS_BATCH: usize = 8;

/// How often the runner looks at whether its deadlines moved.
const DEADLINE_TICK: Duration = Duration::from_secs(5);
/// How far the idle deadline moves before the control plane hears of it.
const DEADLINE_SLACK: Duration = Duration::from_secs(5);

/// How the runner starts every session's browser.
#[derive(Debug, Clone, clap::Args)]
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

  /// The `wlandr` headless Wayland compositor binary for headed live-view
  /// sessions on Linux.
  #[arg(long, env = "FERRICHECK_WLANDR", default_value = "wlandr")]
  pub wlandr: PathBuf,
}

impl Default for SessionConfig {
  fn default() -> Self {
    Self {
      browser_args: Vec::new(),
      wlandr: PathBuf::from("wlandr"),
    }
  }
}

/// Live egress swap handle: switches a non-proxy session between its tunnel
/// and direct runner egress mid-session without restarting the browser.
#[derive(Clone)]
struct TunnelSwap {
  egress: Arc<Egress>,
  direct_ctx: Context,
  plane: ControlPlane,
  job: Uuid,
}

impl TunnelSwap {
  fn apply(&self, enabled: bool) {
    if enabled {
      let socket = TunnelSocket::new(self.plane.clone(), self.job);
      self.egress.set_upstream(Upstream::Tunnel(socket));
    } else if self.egress.is_tunnel() {
      self
        .egress
        .set_upstream(Upstream::Direct(Box::new(self.direct_ctx.clone())));
    }
  }
}

/// Hosts `task` and reports how it ended. `values` are the job's, of which
/// the session holds the ones its task names for typing and renders any
/// `{{NAME}}` placeholders in `task.extra_headers`.
#[expect(
  clippy::too_many_arguments,
  reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
)]
pub async fn host(
  ctx: &Context,
  direct_ctx: &Context,
  egress: Option<Arc<Egress>>,
  plane: &ControlPlane,
  job: Uuid,
  task: &SessionTask,
  values: &[EnvVar],
  wlandr_available: bool,
) {
  let fill: Vec<EnvVar> = values
    .iter()
    .filter(|value| task.fill.contains(&value.name))
    .cloned()
    .collect();
  let tunnel_swap = egress.filter(|_| task.proxy.is_none()).map(|egress| TunnelSwap {
    egress,
    direct_ctx: direct_ctx.clone(),
    plane: plane.clone(),
    job,
  });
  let (outcome, browser) = run(ctx, plane, job, task, values, fill, tunnel_swap, wlandr_available).await;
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

async fn check_startup_target(url: &str, ctx: &Context) -> Result<(), String> {
  if ctx.egress.is_none() {
    allowed_target(url, ctx).await?;
  }
  Ok(())
}

/// Renders `{{NAME}}` templates in `headers` using `secrets`, rejecting any
/// entry whose rendered value contains ASCII control characters without ever
/// logging header values.
fn render_extra_headers(
  headers: &[ferricheck_core::check::Header],
  secrets: &crate::secrets::Secrets,
) -> Vec<(String, String)> {
  headers
    .iter()
    .filter_map(|header| {
      let name = header.name.trim();
      if name.is_empty() {
        return None;
      }
      let value = secrets.render(&header.value);
      if value.bytes().any(|byte| byte.is_ascii_control()) {
        tracing::warn!(
          header = name,
          "skipping extra header with control characters in rendered value"
        );
        return None;
      }
      Some((name.to_owned(), value))
    })
    .collect()
}

fn initial_history(initial_emulation: &cdp::AppliedEmulation, has_wland: bool) -> Shared {
  let history = Shared::default();
  {
    let mut guard = history.lock();
    if initial_emulation.has_any() {
      guard.emulation = Some(initial_emulation.to_state());
    }
    guard.display = if has_wland {
      (
        ActiveDisplay::Wayland,
        vec![ActiveDisplay::Wayland, ActiveDisplay::Screencast],
      )
    } else {
      (ActiveDisplay::Screencast, vec![ActiveDisplay::Screencast])
    };
  }
  history
}

#[expect(
  clippy::too_many_arguments,
  reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
)]
async fn run(
  ctx: &Context,
  plane: &ControlPlane,
  job: Uuid,
  task: &SessionTask,
  values: &[EnvVar],
  fill: Vec<EnvVar>,
  tunnel_swap: Option<TunnelSwap>,
  wlandr_available: bool,
) -> (SessionOutcome, Option<served::Served>) {
  if let Some(url) = &task.url
    && let Err(error) = check_startup_target(url, ctx).await
  {
    return (failed(error), None);
  }
  let local = match local_client() {
    Ok(client) => client,
    Err(error) => return (failed(format!("{error:#}")), None),
  };
  // `session_secrets` holds every job variable for `{{NAME}}` rendering and
  // automatically redacts all `secret: true` variables (including secrets
  // interpolated into `extra_headers`). Any plain `fill` variables are also
  // redacted so the model reading MCP answers or evidence never sees them.
  let session_secrets = fill
    .iter()
    .filter(|value| !value.secret)
    .fold(crate::secrets::Secrets::new(values.to_vec()), |secrets, value| {
      secrets.redacting(&value.name, vec![value.value.clone()])
    });
  let extra_headers = Arc::new(render_extra_headers(&task.extra_headers, &session_secrets));
  let served = match served::Served::start(ctx, job, task, &extra_headers, wlandr_available).await {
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
  let hidden = session_secrets
    .hides_anything()
    .then(|| Arc::new(session_secrets.clone()));
  let initial_emulation = cdp::AppliedEmulation::from_task(task);
  let history = initial_history(&initial_emulation, served.wland_url.is_some());
  let (updates_tx, updates) = mpsc::unbounded_channel::<(u64, RunnerEvent)>();
  let devtools = Arc::new(DevtoolsQueue::default());
  let recorder = start_recorder(
    ctx,
    plane,
    job,
    task,
    &served,
    &local,
    session_secrets.redacting("STORAGE_STATE", redacted),
    make_live_sink(history.clone(), updates_tx.clone(), devtools.clone()),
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
    (history, (updates_tx, updates), devtools),
    (initial_emulation, extra_headers),
    (reader, link, tunnel_swap),
  )
  .await
  {
    Ok(mut live) => {
      live.fill = Arc::new(fill);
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

#[expect(
  clippy::too_many_arguments,
  reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
)]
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

/// Bounded drop-oldest queue for high-volume live `Console` and `Network`
/// events so page-load bursts can never starve video frames or control events.
#[derive(Default)]
struct DevtoolsQueue {
  items: Mutex<VecDeque<(u64, RunnerEvent)>>,
  notify: Notify,
}

impl DevtoolsQueue {
  fn push(&self, sequence: u64, event: RunnerEvent) {
    {
      let mut items = self.items.lock();
      if items.len() >= DEVTOOLS_QUEUE {
        items.pop_front();
      }
      items.push_back((sequence, event));
    }
    self.notify.notify_one();
  }

  async fn wait_ready(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if !self.items.lock().is_empty() {
        return;
      }
      notified.await;
    }
  }

  fn drain_batch(&self, max: usize, seen: u64, out: &mut Vec<Message>, encode: &impl Fn(&RunnerEvent) -> Message) {
    let mut items = self.items.lock();
    while out.len() < max {
      let Some((sequence, event)) = items.pop_front() else {
        break;
      };
      if sequence > seen {
        out.push(encode(&event));
      }
    }
  }
}

fn make_live_sink(
  history: Shared,
  updates: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  devtools: Arc<DevtoolsQueue>,
) -> evidence::LiveSink {
  Arc::new(move |event: RunnerEvent| {
    let is_devtools = matches!(event, RunnerEvent::Console { .. } | RunnerEvent::Network { .. });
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
    if is_devtools {
      devtools.push(sequence, event);
    } else {
      let _ = updates.send((sequence, event));
    }
  })
}

fn make_event_sink(history: Shared, updates: mpsc::UnboundedSender<(u64, RunnerEvent)>) -> cdp::EventSink {
  Arc::new(move |event: RunnerEvent| {
    let sequence = {
      let mut history = history.lock();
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
  let seen = Mutex::new(FxHashSet::<(String, String)>::default());
  Arc::new(move |name: &str, value: &str| {
    if value.is_empty() || !seen.lock().insert((name.to_owned(), value.to_owned())) {
      return;
    }
    if let Some(redact) = &inner {
      redact(name, value);
    }
    let snapshot = {
      let mut history = history.lock();
      history.redact_devtools(name, value);
      (!history.console.is_empty() || !history.network.is_empty()).then(|| {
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
/// connection watching the page opened last, input through it (including
/// during recording on Chromium, via pipelined CDP). A Firefox or `WebKit`
/// browser is watched and driven with scripts over `link` instead.
async fn live(
  served: &served::Served,
  task: &SessionTask,
  local: &reqwest::Client,
  recorder: Option<&evidence::Recorder>,
  (history, (updates_tx, updates), devtools): (Shared, Updates, Arc<DevtoolsQueue>),
  (emulation, extra_headers): (cdp::AppliedEmulation, Arc<Vec<(String, String)>>),
  (state, link, tunnel_swap): (StateReader, Option<engine::Link>, Option<TunnelSwap>),
) -> anyhow::Result<Live> {
  if let Some(link) = link {
    return watch_engine(
      served,
      task,
      recorder,
      (history, (updates_tx, updates), devtools),
      (emulation, extra_headers),
      (state, link, tunnel_swap),
    )
    .await;
  }
  let (frames_tx, frames) = watch::channel(None);
  let (pages_tx, pages) = watch::channel(PageList::default());
  let (watched_tx, watched) = oneshot::channel();
  let notices = updates_tx.clone();
  let pacer = Arc::new(cdp::FramePacer::default());
  // A recording's page is the recorder's to open, so its spec starts with it.
  let url = task.url.as_deref().filter(|_| !task.recorder);
  let typed = ferridriver::Typed::new(Some(make_redactor(recorder, history.clone(), notices.clone())));
  let asserting = history.lock().asserting.clone();
  let active_wland = Arc::new(AtomicBool::new(false));
  let replay_mark = recorder.and_then(evidence::Recorder::marker);
  let input = cdp::watch(
    &served.cdp_url,
    local,
    frames_tx,
    cdp::Watching {
      url,
      viewport: task.viewport,
      tap: recorder.and_then(evidence::Recorder::tap),
      replay_mark: replay_mark.clone(),
      pages: pages_tx,
      emulation,
      extra_headers,
      pacer: pacer.clone(),
      emit: make_event_sink(history.clone(), notices.clone()),
      asserting,
      wland_active: active_wland.clone(),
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
    devtools,
    pacer,
    Driver {
      input,
      session,
      scripted: false,
    },
    (Some(state.ctx.clone()), replay_mark),
    Some(done),
    served.endpoint(),
    served.wland_url.clone(),
    active_wland,
  );
  live.typed = Some(typed);
  live.state = Some(state);
  live.tunnel_swap = tunnel_swap;
  Ok(live)
}

/// The live view over a Firefox or `WebKit` browser, watched and driven
/// with scripts over `link`, a recording's input played by them too.
async fn watch_engine(
  served: &served::Served,
  task: &SessionTask,
  recorder: Option<&evidence::Recorder>,
  (history, (updates_tx, updates), devtools): (Shared, Updates, Arc<DevtoolsQueue>),
  (emulation, extra_headers): (cdp::AppliedEmulation, Arc<Vec<(String, String)>>),
  (mut state, link, tunnel_swap): (StateReader, engine::Link, Option<TunnelSwap>),
) -> anyhow::Result<Live> {
  let (frames_tx, frames) = watch::channel(None);
  let (pages_tx, pages) = watch::channel(PageList::default());
  let (watched_tx, watched) = oneshot::channel();
  let notices = updates_tx.clone();
  let pacer = Arc::new(cdp::FramePacer::default());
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
      apply_initial_viewport: served.wland_url.is_some() && task.browser == BrowserName::Webkit,
      extra_headers,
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
    devtools,
    pacer,
    Driver {
      input,
      session,
      scripted: true,
    },
    (Some(state.ctx.clone()), recorder.and_then(evidence::Recorder::marker)),
    Some(done),
    served.endpoint(),
    served.wland_url.clone(),
    Arc::new(AtomicBool::new(false)),
  );
  live.typed = Some(typed);
  live.state = Some(state);
  live.tunnel_swap = tunnel_swap;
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
      .tcp_nodelay(true)
      .no_proxy()
      .connect_timeout(Duration::from_secs(5))
      .build()?,
  )
}

/// Where a session keeps its host-side bookkeeping (`runner.pid`, `children.pid`,
/// and on non-sandboxed runs `ferridriver`'s session registry): under
/// `<work_dir>/sessions/<job>`, outside [`crate::exec::browser::job_dir`] and
/// never bind-mounted into sandbox containers so untrusted scripts cannot read
/// or tamper with host PIDs. Inside sandboxes `ferridriver` uses
/// `/tmp/ferridriver-sessions` on the container's scratch filesystem, so
/// sessions need no extra bind mount and can claim warm standby containers.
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

async fn sweep_registry(ctx: &Context, registry: &std::path::Path) {
  let owner = tokio::fs::read_to_string(registry.join(OWNER))
    .await
    .ok()
    .and_then(|pid| pid.trim().parse::<u32>().ok());
  if let Some(owner) = owner
    && alive(owner).await
  {
    return;
  }
  let children = tokio::fs::read_to_string(registry.join(CHILDREN))
    .await
    .unwrap_or_default();
  for pid in children.split_whitespace().filter_map(|pid| pid.parse::<u32>().ok()) {
    if is_ferridriver(pid).await {
      terminate(pid);
    }
  }
  if ferridriver::close_left(ctx, registry).await {
    tracing::info!(registry = %registry.display(), "closed the sessions a previous runner left");
    let _ = tokio::fs::remove_dir_all(registry).await;
  }
}

/// Closes what sessions of a runner that is no longer running left behind.
/// A session's browser outlives the runner that opened it, so one that was
/// killed leaves its browsers open until a runner sharing its work
/// directory starts. Sessions of a runner still running are left alone.
pub async fn sweep(ctx: &Context) {
  if let Ok(mut registries) = tokio::fs::read_dir(ctx.work_dir.join("sessions")).await {
    while let Ok(Some(entry)) = registries.next_entry().await {
      sweep_registry(ctx, &entry.path()).await;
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

/// Whether `pid` is still a ferridriver or `wlandr` process, and not another
/// that took its number since.
#[cfg(unix)]
async fn is_ferridriver(pid: u32) -> bool {
  tokio::process::Command::new("ps")
    .args(["-p", &pid.to_string(), "-o", "comm="])
    .output()
    .await
    .is_ok_and(|output| {
      let comm = String::from_utf8_lossy(&output.stdout);
      comm.contains("ferridriver") || comm.contains("wlandr")
    })
}

#[cfg(not(unix))]
async fn is_ferridriver(pid: u32) -> bool {
  tokio::process::Command::new("tasklist")
    .args(["/FI", &format!("PID eq {pid}"), "/NH"])
    .output()
    .await
    .is_ok_and(|output| {
      let out = String::from_utf8_lossy(&output.stdout);
      out.contains("ferridriver") || out.contains("wlandr")
    })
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

const fn is_asserting_mode(mode: RecorderMode) -> bool {
  matches!(
    mode,
    RecorderMode::AssertingVisibility | RecorderMode::AssertingText | RecorderMode::AssertingValue
  )
}

/// What was recorded so far, plus recent live `DevTools` entries and active
/// emulation state, numbered so a reconnected socket's snapshot and the
/// updates queued behind it never repeat an event.
struct History {
  steps: Vec<RecordedStep>,
  mode: RecorderMode,
  /// Shared with `cdp.rs` and `InputWorker` so `<select>` pickers do not
  /// intercept clicks while the recorder is in an element-assertion mode.
  asserting: Arc<AtomicBool>,
  console: VecDeque<ConsoleEntry>,
  network: VecDeque<NetworkEntry>,
  emulation: Option<EmulationState>,
  /// Active live-view display transport and any available alternatives.
  display: (ActiveDisplay, Vec<ActiveDisplay>),
  sequence: u64,
}

impl Default for History {
  fn default() -> Self {
    Self {
      steps: Vec::new(),
      mode: RecorderMode::default(),
      asserting: Arc::new(AtomicBool::new(false)),
      console: VecDeque::new(),
      network: VecDeque::new(),
      emulation: None,
      display: (ActiveDisplay::Screencast, vec![ActiveDisplay::Screencast]),
      sequence: 0,
    }
  }
}

impl History {
  fn set_mode(&mut self, mode: RecorderMode) {
    self.mode = mode;
    self.asserting.store(is_asserting_mode(mode), Ordering::Relaxed);
  }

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

/// How a person's input reaches the page: ALL pointer/keyboard input goes
/// directly to `self.input` (pipelined CDP on Chromium even while recording,
/// or the engine link on Firefox/WebKit), while only recorder control commands
/// (`Mode`, `Assert`, `TreatAsSecret`) go to `ferridriver::Connection`.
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
      Some(connection) if !input => connection.dispatch(command, shown).await,
      _ => self.input.dispatch(command.clone()).await,
    }
  }
}

/// Coalescing FIFO queue between `Live::relay` and the browser input consumer
/// task: overwrites consecutive tail `MouseMove`s in-place, sums consecutive
/// nearby tail `MouseWheel` deltas (within 2 px), and preserves strict ordering
/// before all discrete events.
#[derive(Default)]
struct InputQueue {
  items: Mutex<VecDeque<RecorderCommand>>,
  closed: AtomicBool,
  notify: Notify,
}

impl InputQueue {
  fn push(&self, command: RecorderCommand) {
    {
      let mut queue = self.items.lock();
      match (&command, queue.back_mut()) {
        (RecorderCommand::MouseMove { x, y }, Some(RecorderCommand::MouseMove { x: prev_x, y: prev_y })) => {
          *prev_x = *x;
          *prev_y = *y;
        },
        (
          RecorderCommand::MouseWheel { x, y, delta_x, delta_y },
          Some(RecorderCommand::MouseWheel {
            x: prev_x,
            y: prev_y,
            delta_x: horiz,
            delta_y: vert,
          }),
        ) if (*prev_x - *x).abs() <= 2.0 && (*prev_y - *y).abs() <= 2.0 => {
          *prev_x = *x;
          *prev_y = *y;
          *horiz += *delta_x;
          *vert += *delta_y;
        },
        _ => queue.push_back(command),
      }
    }
    self.notify.notify_one();
  }

  async fn pop(&self) -> Option<RecorderCommand> {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if let Some(command) = self.items.lock().pop_front() {
        return Some(command);
      }
      if self.closed.load(Ordering::Acquire) {
        return None;
      }
      notified.await;
    }
  }

  fn close(&self) {
    self.closed.store(true, Ordering::Release);
    self.notify.notify_waiters();
  }
}

/// Whether `command` is a discrete user action that should mark the replay
/// frame recorder (`MouseMove` intentionally excluded).
const fn marks_replay(command: &RecorderCommand) -> bool {
  matches!(
    command,
    RecorderCommand::MouseDown { .. }
      | RecorderCommand::MouseUp { .. }
      | RecorderCommand::MouseWheel { .. }
      | RecorderCommand::KeyDown { .. }
      | RecorderCommand::InsertText { .. }
      | RecorderCommand::Pick { .. }
      | RecorderCommand::Navigate { .. }
      | RecorderCommand::GoBack
      | RecorderCommand::GoForward
      | RecorderCommand::Reload
      | RecorderCommand::NewTab { .. }
      | RecorderCommand::ClosePage { .. }
      | RecorderCommand::SetEmulation(_)
  )
}

/// Decoupled consumer that drains `InputQueue` and dispatches browser input,
/// navigation, and emulation commands without ever stalling `Live::relay`.
struct InputWorker {
  driver: Driver,
  pages: watch::Receiver<PageList>,
  history: Shared,
  asserting: Arc<AtomicBool>,
  notices: mpsc::UnboundedSender<(u64, RunnerEvent)>,
  mark: Option<evidence::InputMark>,
  ctx: Option<Context>,
  /// On Firefox/WebKit (`driver.scripted`), a left press that opened a
  /// dropdown's options swallows its matching release.
  released: bool,
}

impl InputWorker {
  async fn run(mut self, queue: Arc<InputQueue>) -> Driver {
    while let Some(command) = queue.pop().await {
      self.execute(command).await;
    }
    self.driver
  }

  fn event(&self, event: RunnerEvent) {
    let sequence = {
      let mut history = self.history.lock();
      history.sequence += 1;
      history.sequence
    };
    let _ = self.notices.send((sequence, event));
  }

  fn notice(&self, message: String) {
    self.event(RunnerEvent::Notice { message });
  }

  async fn execute(&mut self, command: RecorderCommand) {
    if marks_replay(&command)
      && let Some(mark) = &self.mark
    {
      mark();
    }
    match command {
      RecorderCommand::SelectPage { page } => self.driver.input.select(page).await,
      RecorderCommand::Pick { index } => self.driver.input.pick(index).await,
      RecorderCommand::Navigate { .. }
      | RecorderCommand::GoBack
      | RecorderCommand::GoForward
      | RecorderCommand::Reload
      | RecorderCommand::NewTab { .. }
      | RecorderCommand::ClosePage { .. }
      | RecorderCommand::SetEmulation(_) => self.chrome_or_emulate(command).await,
      // Firefox/WebKit still query `<select>` asynchronously here (off the WS
      // read loop). Chromium handles `<select>` at 0-RTT inside `ACTIVITY_SCRIPT`.
      RecorderCommand::MouseDown {
        x,
        y,
        button: MouseButton::Left,
        ..
      } if self.driver.scripted && !self.asserting.load(Ordering::Relaxed) => {
        if let Some(picker) = self.driver.input.picker_at(x, y).await {
          self.released = true;
          self.event(RunnerEvent::Picker(picker));
        } else {
          let shown = self.pages.borrow().watched.clone();
          if let Err(error) = self.driver.dispatch(&command, shown.as_deref()).await {
            self.notice(format!("{error:#}"));
          }
        }
      },
      RecorderCommand::MouseUp { .. } if self.driver.scripted && self.released => {
        self.released = false;
      },
      command @ RecorderCommand::Mode { mode } => {
        let shown = self.pages.borrow().watched.clone();
        match self.driver.dispatch(&command, shown.as_deref()).await {
          Ok(()) => self.asserting.store(is_asserting_mode(mode), Ordering::Relaxed),
          Err(error) => self.notice(format!("{error:#}")),
        }
      },
      command => {
        let shown = self.pages.borrow().watched.clone();
        if let Err(error) = self.driver.dispatch(&command, shown.as_deref()).await {
          self.notice(format!("{error:#}"));
        }
      },
    }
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
        if let Err(error) = self.driver.input.navigate(url.clone()).await {
          self.notice(format!("{error:#}"));
        } else if let Some(connection) = &mut self.driver.session
          && self.history.lock().mode == RecorderMode::Recording
          && let Err(error) = connection.record_navigate(&url).await
        {
          tracing::debug!(error = %format!("{error:#}"), "recorder did not record explicit navigation");
        }
      },
      RecorderCommand::GoBack => {
        if let Err(error) = self.driver.input.go_back().await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::GoForward => {
        if let Err(error) = self.driver.input.go_forward().await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::Reload => {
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
        if let Err(error) = self.driver.input.new_tab(url).await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::ClosePage { page } => {
        if let Err(error) = self.driver.input.close_page(page).await {
          self.notice(format!("{error:#}"));
        }
      },
      RecorderCommand::SetEmulation(patch) => {
        if let Err(error) = RecorderCommand::SetEmulation(patch.clone()).validate() {
          self.notice(error);
          return;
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
  /// Bounded drop-oldest queue for high-volume console & network bursts.
  devtools: Arc<DevtoolsQueue>,
  /// Adaptive screencast Ack pacer shared with `cdp::read`.
  pacer: Arc<cdp::FramePacer>,
  /// Direct handle for non-blocking control commands (`View`, `FillSecret`).
  input: cdp::Input,
  /// Coalesced queue feeding `input_worker`.
  input_queue: Arc<InputQueue>,
  /// Background worker executing queued browser input/navigation commands.
  input_worker: Option<tokio::task::JoinHandle<Driver>>,
  /// Resolves when the recorder or the browser ends on its own.
  done: Option<oneshot::Receiver<anyhow::Result<()>>>,
  /// Where clients' streams go on this machine.
  endpoint: Option<bridge::Endpoint>,
  /// `wlandr` WebSocket endpoint (`ws://127.0.0.1:<port>/ws`), when Wayland is active.
  wland_url: Option<String>,
  /// Open CDP/MCP client streams; while > 0 the session will not time out idle.
  api_streams: Arc<AtomicUsize>,
  /// Open `wland` viewer streams; kept separate from `api_streams` so an idle
  /// viewer does not defeat the idle timeout.
  wland_streams: Arc<AtomicUsize>,
  /// True while at least one `wland` viewer stream is open; shared with `cdp::Watching`.
  active_wland: Arc<AtomicBool>,
  /// Signalled whenever inbound client->`wlandr` data arrives so active Wayland
  /// input refreshes the idle deadline.
  wland_activity: Arc<Notify>,
  recorder: bool,
  started: Instant,
  limit: Instant,
  idle: Instant,
  idle_for: Duration,
  /// The streams of the connection in use.
  streams: Option<Arc<Streams>>,
  /// The values the built-in agent may have typed into the page.
  fill: Arc<Vec<EnvVar>>,
  /// The same values, redacted from the MCP server's answers.
  hidden: Option<Arc<crate::secrets::Secrets>>,
  /// Tells the replay input reached the page (for `FillSecret`).
  mark: Option<evidence::InputMark>,
  /// The secrets typed while recording.
  typed: Option<ferridriver::Typed>,
  state: Option<StateReader>,
  /// Live egress swap handle for `RecorderCommand::SetTunnel`.
  tunnel_swap: Option<TunnelSwap>,
  /// The deadlines last reported: idle (none while busy) and the limit.
  reported: Option<(Option<Instant>, Instant)>,
}

type Updates = (
  mpsc::UnboundedSender<(u64, RunnerEvent)>,
  mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
);

impl Live {
  #[expect(
    clippy::too_many_arguments,
    reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
  )]
  fn new(
    task: &SessionTask,
    (frames, pages): (watch::Receiver<Option<Bytes>>, watch::Receiver<PageList>),
    history: Shared,
    (notices, updates): Updates,
    devtools: Arc<DevtoolsQueue>,
    pacer: Arc<cdp::FramePacer>,
    driver: Driver,
    (ctx, mark): (Option<Context>, Option<evidence::InputMark>),
    done: Option<oneshot::Receiver<anyhow::Result<()>>>,
    endpoint: Option<bridge::Endpoint>,
    wland_url: Option<String>,
    active_wland: Arc<AtomicBool>,
  ) -> Self {
    let now = Instant::now();
    let idle_for = Duration::from_secs(u64::from(task.idle_seconds));
    let input = driver.input.clone();
    let input_queue = Arc::new(InputQueue::default());
    let asserting = history.lock().asserting.clone();
    let worker = InputWorker {
      driver,
      pages: pages.clone(),
      history: history.clone(),
      asserting,
      notices: notices.clone(),
      mark: mark.clone(),
      ctx,
      released: false,
    };
    let input_worker = tokio::spawn(worker.run(input_queue.clone()));
    Self {
      frames,
      pages,
      history,
      notices,
      updates: Some(updates),
      devtools,
      pacer,
      input,
      input_queue,
      input_worker: Some(input_worker),
      done,
      endpoint,
      wland_url,
      api_streams: Arc::new(AtomicUsize::new(0)),
      wland_streams: Arc::new(AtomicUsize::new(0)),
      active_wland,
      wland_activity: Arc::new(Notify::new()),
      recorder: task.recorder,
      started: now,
      limit: now + Duration::from_secs(u64::from(task.max_seconds)),
      idle: now + idle_for,
      idle_for,
      streams: None,
      fill: Arc::new(Vec::new()),
      hidden: None,
      mark,
      typed: None,
      state: None,
      tunnel_swap: None,
      reported: None,
    }
  }

  fn active(&mut self) {
    self.idle = Instant::now() + self.idle_for;
  }

  /// Tells the control plane when the session will end by itself, when
  /// that moved since it last heard, or at once with `force`.
  fn report_deadlines(&mut self, force: bool) {
    let now = Instant::now();
    let busy = self.api_streams.load(Ordering::Relaxed) > 0;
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

  /// Resolves when a limit is reached or the browser ends on its own. An API
  /// client (`cdp`/`mcp`) connected keeps the session from going idle; an open
  /// `wland` viewer alone does not.
  async fn ended(&mut self) -> Ending {
    loop {
      tokio::select! {
        () = tokio::time::sleep_until(self.limit) => return Ending::End(SessionEnd::TimeLimit),
        () = tokio::time::sleep_until(self.idle) => {
          if self.api_streams.load(Ordering::Relaxed) > 0 {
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
    endpoint: StreamKind,
    request: Option<ferricheck_core::mux::HttpRequestHead>,
  ) {
    if endpoint == StreamKind::Wland {
      let Some(url) = self.wland_url.clone() else {
        streams.refuse(stream, "this session has no wland endpoint");
        return;
      };
      let Some((sender, receiver)) = streams.open_with_window(stream, 128, WLAND_WINDOW_BYTES) else {
        streams.refuse(stream, "this session has no room for another client");
        return;
      };
      let wland_streams = self.wland_streams.clone();
      let active_wland = self.active_wland.clone();
      let input = self.input.clone();
      let activity = self.wland_activity.clone();
      let on_activity: bridge::ActivityCallback = Arc::new(move || {
        activity.notify_one();
      });
      if wland_streams.fetch_add(1, Ordering::AcqRel) == 0 {
        active_wland.store(true, Ordering::Release);
        input.set_wland_active(true);
      }
      let local = local.clone();
      bridges.spawn(async move {
        struct WlandGuard {
          count: Arc<AtomicUsize>,
          active: Arc<AtomicBool>,
          input: cdp::Input,
        }
        impl Drop for WlandGuard {
          fn drop(&mut self) {
            if self.count.fetch_sub(1, Ordering::AcqRel) == 1 {
              self.active.store(false, Ordering::Release);
              self.input.set_wland_active(false);
            }
          }
        }
        let _guard = WlandGuard {
          count: wland_streams,
          active: active_wland,
          input,
        };
        bridge::run(
          bridge::Endpoint::Wland { url },
          local,
          None,
          (sender, receiver),
          None,
          Some(on_activity),
        )
        .await;
      });
      return;
    }
    let target = self.endpoint.clone().filter(|target| target.kind() == endpoint);
    let opened = target.and_then(|target| streams.open(stream).map(|halves| (target, halves)));
    let Some((target, (sender, receiver))) = opened else {
      streams.refuse(
        stream,
        &format!("this session has no {endpoint} endpoint, or no room for another client"),
      );
      return;
    };
    let api_streams = self.api_streams.clone();
    api_streams.fetch_add(1, Ordering::AcqRel);
    let local = local.clone();
    let hidden = self.hidden.clone();
    bridges.spawn(async move {
      struct ApiGuard(Arc<AtomicUsize>);
      impl Drop for ApiGuard {
        fn drop(&mut self) {
          self.0.fetch_sub(1, Ordering::AcqRel);
        }
      }
      let _guard = ApiGuard(api_streams);
      bridge::run(target, local, request, (sender, receiver), hidden, None).await;
    });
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
      self.devtools.clone(),
      self.pacer.clone(),
      self.history.clone(),
      outgoing,
      stop.clone(),
    ));
    self.report_deadlines(true);
    let mut tick = tokio::time::interval(DEADLINE_TICK);
    let wland_activity = self.wland_activity.clone();
    let ending = loop {
      let message = tokio::select! {
        ending = self.ended() => break Some(ending),
        message = stream.next() => message,
        // Finished bridges are reaped as they go, so the set stays small.
        Some(_) = bridges.join_next(), if !bridges.is_empty() => continue,
        () = wland_activity.notified() => {
          self.active();
          continue;
        },
        _ = tick.tick() => {
          self.report_deadlines(false);
          continue;
        },
      };
      match message {
        Some(Ok(Message::Binary(message))) => {
          if self.api_streams.load(Ordering::Relaxed) > 0 {
            self.active();
          }
          if let Some(Binary::Data { stream, kind, payload }) = decode_binary(&message) {
            let payload = message.slice(message.len() - payload.len()..);
            streams.deliver(stream, Chunk { kind, payload });
          }
        },
        Some(Ok(Message::Text(text))) => {
          if let Some(control) = Control::parse(&text) {
            match control {
              Control::StreamOpen {
                stream,
                endpoint,
                request,
              } => {
                self.active();
                self.accept(&streams, &mut bridges, local, stream, endpoint, request);
              },
              Control::Touch => self.active(),
              // Flow-control credit and stream close frames must not keep an
              // idle `wland` viewer's session alive.
              other => {
                streams.control(&other);
              },
            }
            continue;
          }
          self.active();
          let Ok(command) = serde_json::from_str::<RecorderCommand>(&text) else {
            continue;
          };
          if let Some(ending) = self.command(command) {
            break Some(ending);
          }
        },
        Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
        Some(Ok(_)) => {},
      }
    };
    streams.close_all();
    bridges.shutdown().await;
    self.api_streams.store(0, Ordering::Release);
    self.wland_streams.store(0, Ordering::Release);
    if self.active_wland.swap(false, Ordering::AcqRel) {
      self.input.set_wland_active(false);
    }
    self.streams = None;
    stop.cancel();
    match uploader.await {
      Ok(queue) => self.updates = Some(queue),
      Err(error) => return Some(Ending::Failed(anyhow::anyhow!("the uploader failed: {error}"))),
    }
    ending
  }

  /// Carries out one command from the control plane without ever blocking the
  /// WebSocket read loop: control commands execute immediately (or spawn off-loop),
  /// while browser input/navigation commands enter the coalesced `InputQueue`.
  fn command(&mut self, command: RecorderCommand) -> Option<Ending> {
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
        let fill = self.fill.clone();
        let pages = self.pages.clone();
        let input = self.input.clone();
        let mark = self.mark.clone();
        let reply_to = self.state.as_ref().map(|state| (state.plane.clone(), state.job));
        tokio::spawn(async move {
          let error = fill_secret(&fill, &pages, &input, mark.as_ref(), &name, &host)
            .await
            .err();
          if let Some((plane, job)) = reply_to {
            let filled = FilledSecret { request, error };
            if let Err(error) = plane.filled_secret(job, &filled).await {
              tracing::warn!(%job, error = %format!("{error:#}"), "could not answer a fill");
            }
          }
        });
      },
      RecorderCommand::SetTunnel { enabled } => {
        if let Some(swap) = &self.tunnel_swap {
          swap.apply(enabled);
        }
      },
      RecorderCommand::View { width, height } => self.input.view_nonblocking(width, height),
      RecorderCommand::Ping { .. } => {},
      command => self.input_queue.push(command),
    }
    None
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
    self.input_queue.close();
    let mut driver = match self.input_worker.take() {
      Some(worker) => worker.await.ok(),
      None => None,
    };
    if let Some(driver) = &driver {
      driver.input.last_frame().await;
    } else {
      self.input.last_frame().await;
    }
    let end = match ending {
      Ending::End(end) => end,
      Ending::Failed(error) => return Err(error),
    };
    let recorded = matches!(end, SessionEnd::Stopped | SessionEnd::TimeLimit | SessionEnd::Idle) && self.recorder;
    let (spec, actions, secrets) = match driver.as_mut().and_then(|d| d.session.as_mut()) {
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

/// Types the job's value `name` into the focused element of the page the
/// live view shows, which must be on `host`: a value is typed only into
/// the site it belongs to, whatever a page asked for.
async fn fill_secret(
  fill: &[EnvVar],
  pages: &watch::Receiver<PageList>,
  input: &cdp::Input,
  mark: Option<&evidence::InputMark>,
  name: &str,
  host: &str,
) -> Result<(), String> {
  let value = fill
    .iter()
    .find(|value| value.name == name)
    .map(|value| value.value.clone())
    .ok_or_else(|| format!("{name} is not one of the values this session may type"))?;
  if value.is_empty() {
    return Err(format!("{name} is empty"));
  }
  let shown = {
    let pages = pages.borrow();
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
  if let Some(mark) = mark {
    mark();
  }
  input
    .dispatch(RecorderCommand::InsertText { text: value })
    .await
    .map_err(|error| format!("{error:#}"))
}

enum UploadWork {
  Single { message: Message, frame_seq: Option<u64> },
  Batch,
  Skip,
  Stop,
}

fn encode_event(event: &RunnerEvent) -> Message {
  Message::Text(serde_json::to_string(event).unwrap_or_default().into())
}

fn format_outgoing(out: Outgoing) -> Message {
  match out {
    Outgoing::Control(control) => Message::Text(serde_json::to_string(&control).unwrap_or_default().into()),
    Outgoing::Data(data) => Message::Binary(Bytes::from(data)),
  }
}

fn take_frame(frames: &mut watch::Receiver<Option<Bytes>>, pacer: &cdp::FramePacer) -> UploadWork {
  let seq = pacer.produced();
  match frames.borrow_and_update().clone() {
    Some(frame) => UploadWork::Single {
      message: Message::Binary(frame),
      frame_seq: Some(seq),
    },
    None => UploadWork::Skip,
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
)]
async fn next_upload_work(
  frames: &mut watch::Receiver<Option<Bytes>>,
  pages: &mut watch::Receiver<PageList>,
  updates: &mut mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
  devtools: &DevtoolsQueue,
  pacer: &cdp::FramePacer,
  outgoing: &mut mpsc::Receiver<Outgoing>,
  ping: &mut tokio::time::Interval,
  stop: &CancellationToken,
  seen: u64,
  prefer_frame: &mut bool,
  batch: &mut Vec<Message>,
) -> UploadWork {
  let frames_first = *prefer_frame;
  let take_pages = |changed: Result<(), watch::error::RecvError>, pages: &mut watch::Receiver<PageList>| {
    if changed.is_err() {
      UploadWork::Stop
    } else {
      let list = pages.borrow_and_update().clone();
      UploadWork::Single {
        message: encode_event(&RunnerEvent::Pages(list)),
        frame_seq: None,
      }
    }
  };
  let take_update = |update: Option<(u64, RunnerEvent)>| match update {
    Some((sequence, event)) if sequence > seen => UploadWork::Single {
      message: encode_event(&event),
      frame_seq: None,
    },
    Some(_) => UploadWork::Skip,
    None => UploadWork::Stop,
  };
  let take_out = |out: Option<Outgoing>| match out {
    Some(out) => UploadWork::Single {
      message: format_outgoing(out),
      frame_seq: None,
    },
    None => UploadWork::Stop,
  };
  let take_devtools = |batch: &mut Vec<Message>| {
    devtools.drain_batch(DEVTOOLS_BATCH, seen, batch, &encode_event);
    if batch.is_empty() {
      UploadWork::Skip
    } else {
      UploadWork::Batch
    }
  };
  if frames_first {
    tokio::select! {
      biased;
      () = stop.cancelled() => UploadWork::Stop,
      changed = pages.changed() => take_pages(changed, pages),
      update = updates.recv() => take_update(update),
      changed = frames.changed() => {
        *prefer_frame = false;
        if changed.is_err() { UploadWork::Stop } else { take_frame(frames, pacer) }
      },
      out = outgoing.recv() => { *prefer_frame = true; take_out(out) },
      () = devtools.wait_ready() => take_devtools(batch),
      _ = ping.tick() => UploadWork::Single { message: Message::Ping(Bytes::new()), frame_seq: None },
    }
  } else {
    tokio::select! {
      biased;
      () = stop.cancelled() => UploadWork::Stop,
      changed = pages.changed() => take_pages(changed, pages),
      update = updates.recv() => take_update(update),
      out = outgoing.recv() => { *prefer_frame = true; take_out(out) },
      changed = frames.changed() => {
        *prefer_frame = false;
        if changed.is_err() { UploadWork::Stop } else { take_frame(frames, pacer) }
      },
      () = devtools.wait_ready() => take_devtools(batch),
      _ = ping.tick() => UploadWork::Single { message: Message::Ping(Bytes::new()), frame_seq: None },
    }
  }
}

/// One connection's sender: the step list first, then high-priority updates
/// and tab lists, video frames fairly alternated with mux stream traffic, and
/// batched low-priority `DevTools` console/network events so page-load storms
/// never freeze the live view. Hands the update queue back when the connection
/// ends, for the next.
#[expect(
  clippy::too_many_arguments,
  reason = "session lifecycle helper takes distinct stream, browser, and configuration handles explicitly"
)]
async fn upload(
  mut sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, Message>,
  (mut frames, mut pages): (watch::Receiver<Option<Bytes>>, watch::Receiver<PageList>),
  mut updates: mpsc::UnboundedReceiver<(u64, RunnerEvent)>,
  devtools: Arc<DevtoolsQueue>,
  pacer: Arc<cdp::FramePacer>,
  history: Shared,
  mut outgoing: mpsc::Receiver<Outgoing>,
  stop: CancellationToken,
) -> mpsc::UnboundedReceiver<(u64, RunnerEvent)> {
  let (snapshot, display_snapshot, devtools_snapshot, emulation, seen) = {
    let history = history.lock();
    let steps = RunnerEvent::Steps {
      steps: history.steps.clone(),
      mode: history.mode,
    };
    let (active, available) = history.display.clone();
    let display = RunnerEvent::Display { active, available };
    let devtools_snapshot =
      (!history.console.is_empty() || !history.network.is_empty()).then(|| RunnerEvent::Devtools {
        console: history.console.iter().cloned().collect(),
        network: history.network.iter().cloned().collect(),
      });
    let emulation = history.emulation.clone().map(RunnerEvent::Emulation);
    (steps, display, devtools_snapshot, emulation, history.sequence)
  };
  if sink.send(encode_event(&snapshot)).await.is_err() {
    pacer.reset();
    return updates;
  }
  if sink.send(encode_event(&display_snapshot)).await.is_err() {
    pacer.reset();
    return updates;
  }
  if let Some(devtools_snapshot) = &devtools_snapshot
    && sink.send(encode_event(devtools_snapshot)).await.is_err()
  {
    pacer.reset();
    return updates;
  }
  if let Some(emulation) = &emulation
    && sink.send(encode_event(emulation)).await.is_err()
  {
    pacer.reset();
    return updates;
  }
  frames.mark_changed();
  pages.mark_changed();
  let mut ping = tokio::time::interval(Duration::from_secs(20));
  let mut prefer_frame = true;
  let mut batch: Vec<Message> = Vec::with_capacity(DEVTOOLS_BATCH);
  loop {
    batch.clear();
    let work = next_upload_work(
      &mut frames,
      &mut pages,
      &mut updates,
      &devtools,
      &pacer,
      &mut outgoing,
      &mut ping,
      &stop,
      seen,
      &mut prefer_frame,
      &mut batch,
    )
    .await;
    match work {
      UploadWork::Skip => {},
      UploadWork::Stop => break,
      UploadWork::Single { message, frame_seq } => {
        if sink.send(message).await.is_err() {
          break;
        }
        if let Some(seq) = frame_seq {
          pacer.mark_sent(seq);
        }
      },
      UploadWork::Batch => {
        let mut failed = false;
        for message in batch.drain(..) {
          if sink.feed(message).await.is_err() {
            failed = true;
            break;
          }
        }
        if failed || sink.flush().await.is_err() {
          break;
        }
      },
    }
  }
  pacer.reset();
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
    let devtools = Arc::new(DevtoolsQueue::default());
    let sink = make_live_sink(history.clone(), updates_tx.clone(), devtools.clone());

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
    // Console/network events route into `devtools` rather than high-priority `updates`.
    assert!(updates_rx.try_recv().is_err());
    let last_seq = history.lock().sequence;

    let typed = ferridriver::Typed::new(Some(make_redactor(None, history.clone(), updates_tx)));
    typed.keep(RecordedSecret {
      name: "PASSWORD".into(),
      value: "hunter2-typed".into(),
    });
    // Calling keep again with the exact same secret must not re-emit a redundant 400-entry snapshot.
    typed.keep(RecordedSecret {
      name: "PASSWORD".into(),
      value: "hunter2-typed".into(),
    });

    let (snapshot_seq, event) = updates_rx
      .try_recv()
      .expect("redactor must emit a refreshed Devtools snapshot");
    assert!(snapshot_seq > last_seq, "snapshot sequence must advance");
    assert!(
      updates_rx.try_recv().is_err(),
      "duplicate secret value must not re-emit a redundant Devtools snapshot"
    );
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
      Arc::new(DevtoolsQueue::default()),
      Arc::new(cdp::FramePacer::default()),
      Driver {
        input: cdp::Input::from_sender(req_tx),
        session: None,
        scripted: false,
      },
      (
        Some(crate::exec::testing::ctx(false, crate::exec::net::Proxies::none())),
        None,
      ),
      None,
      None,
      None,
      Arc::new(AtomicBool::new(false)),
    );

    // Loopback and cloud metadata IPs must be refused when ctx.egress is None.
    assert!(
      live
        .command(RecorderCommand::Navigate {
          url: "http://127.0.0.1/admin".into(),
        })
        .is_none(),
      "SSRF refusal must not end the session"
    );
    assert!(
      live
        .command(RecorderCommand::NewTab {
          url: Some("http://169.254.169.254/latest/meta-data/".into()),
        })
        .is_none(),
      "SSRF refusal on new_tab must not end the session"
    );
    assert!(
      live
        .command(RecorderCommand::Navigate {
          url: "file:///etc/passwd".into(),
        })
        .is_none(),
      "non-HTTP URL refusal must not end the session"
    );

    // Wait for the decoupled input worker to emit all three notices.
    for _ in 0..3 {
      let (_, event) = tokio::time::timeout(Duration::from_secs(2), updates.recv())
        .await
        .expect("timed out waiting for notice")
        .expect("expected notice");
      assert!(matches!(event, RunnerEvent::Notice { .. }), "{event:?}");
    }
    assert!(
      req_rx.try_recv().is_err(),
      "blocked navigation commands must never reach the browser"
    );
    live.input_queue.close();
  }

  #[tokio::test]
  async fn input_queue_coalesces_moves_and_wheels_while_preserving_discrete_order() {
    let queue = InputQueue::default();

    // Consecutive MouseMoves overwrite in-place.
    queue.push(RecorderCommand::MouseMove { x: 1.0, y: 2.0 });
    queue.push(RecorderCommand::MouseMove { x: 10.0, y: 20.0 });
    queue.push(RecorderCommand::MouseMove { x: 50.0, y: 60.0 });

    // Discrete MouseDown stops coalescing; subsequent MouseMoves stay after it.
    queue.push(RecorderCommand::MouseDown {
      x: 50.0,
      y: 60.0,
      button: MouseButton::Left,
      click_count: 1,
    });
    queue.push(RecorderCommand::MouseMove { x: 55.0, y: 65.0 });
    queue.push(RecorderCommand::MouseMove { x: 70.0, y: 80.0 });

    // Nearby MouseWheels (within 2px) sum deltas in-place; far wheel starts a new entry.
    queue.push(RecorderCommand::MouseWheel {
      x: 100.0,
      y: 200.0,
      delta_x: 0.0,
      delta_y: 40.0,
    });
    queue.push(RecorderCommand::MouseWheel {
      x: 101.5,
      y: 199.0,
      delta_x: 5.0,
      delta_y: 60.0,
    });
    queue.push(RecorderCommand::MouseWheel {
      x: 300.0,
      y: 400.0,
      delta_x: 0.0,
      delta_y: -30.0,
    });
    queue.push(RecorderCommand::KeyDown { key: "Enter".into() });
    queue.close();

    let mut drained = Vec::new();
    while let Some(cmd) = queue.pop().await {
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
          delta_x: 5.0,
          delta_y: 100.0,
        },
        RecorderCommand::MouseWheel {
          x: 300.0,
          y: 400.0,
          delta_x: 0.0,
          delta_y: -30.0,
        },
        RecorderCommand::KeyDown { key: "Enter".into() },
      ]
    );
    assert!(!marks_replay(&RecorderCommand::MouseMove { x: 0.0, y: 0.0 }));
    assert!(marks_replay(&RecorderCommand::MouseDown {
      x: 0.0,
      y: 0.0,
      button: MouseButton::Left,
      click_count: 1,
    }));
  }

  #[tokio::test]
  async fn startup_skips_allowed_target_dns_when_egress_is_present() {
    let direct_ctx = crate::exec::testing::ctx(false, crate::exec::net::Proxies::none());
    // Without egress, loopback is refused at startup.
    assert!(
      check_startup_target("http://127.0.0.1:3000", &direct_ctx)
        .await
        .is_err()
    );

    // With egress wired, tunnel-only private hostnames pass startup without local DNS failure.
    let egress = Egress::start(Upstream::Direct(Box::new(direct_ctx.clone())))
      .await
      .unwrap();
    let through_ctx = direct_ctx.through(egress.settings());
    assert!(
      check_startup_target("http://app.internal.invalid:3000", &through_ctx)
        .await
        .is_ok(),
      "startup must defer target resolution to the egress proxy when ctx.egress is Some"
    );
  }

  #[tokio::test]
  async fn set_tunnel_command_swaps_egress_upstream_immediately() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let direct_ctx = crate::exec::testing::ctx(false, crate::exec::net::Proxies::none());
    let egress = Arc::new(
      Egress::start(Upstream::Direct(Box::new(direct_ctx.clone())))
        .await
        .unwrap(),
    );
    let settings = egress.settings().clone();
    let plane = ControlPlane::new("http://127.0.0.1:1".parse().unwrap(), "token", &[]).unwrap();

    let task = dummy_task();
    let (_frames_tx, frames) = watch::channel(None);
    let (_pages_tx, pages) = watch::channel(PageList::default());
    let (notices, _updates) = mpsc::unbounded_channel();
    let (req_tx, _req_rx) = mpsc::channel(8);
    let mut live = Live::new(
      &task,
      (frames, pages),
      Shared::default(),
      (notices, mpsc::unbounded_channel().1),
      Arc::new(DevtoolsQueue::default()),
      Arc::new(cdp::FramePacer::default()),
      Driver {
        input: cdp::Input::from_sender(req_tx),
        session: None,
        scripted: false,
      },
      (None, None),
      None,
      None,
      None,
      Arc::new(AtomicBool::new(false)),
    );
    live.tunnel_swap = Some(TunnelSwap {
      egress: egress.clone(),
      direct_ctx,
      plane,
      job: Uuid::now_v7(),
    });

    let probe = |settings: crate::egress::Settings| async move {
      use base64::Engine as _;
      let auth =
        base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", settings.username, settings.password));
      let mut stream = tokio::net::TcpStream::connect(settings.address).await.unwrap();
      let req = format!("CONNECT 127.0.0.1:9999 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n");
      stream.write_all(req.as_bytes()).await.unwrap();
      let mut buf = [0u8; 64];
      let n = stream.read(&mut buf).await.unwrap();
      String::from_utf8_lossy(&buf[..n]).into_owned()
    };

    // Initial direct upstream refuses loopback (403 Forbidden), and redundant `SetTunnel { enabled: false }` is a no-op.
    assert!(!egress.is_tunnel());
    assert!(live.command(RecorderCommand::SetTunnel { enabled: false }).is_none());
    assert!(!egress.is_tunnel());
    let initial = probe(settings.clone()).await;
    assert!(initial.starts_with("HTTP/1.1 403"), "{initial}");

    // `SetTunnel { enabled: true }` swaps to TunnelSocket (fails connecting to unreachable plane with 503).
    assert!(live.command(RecorderCommand::SetTunnel { enabled: true }).is_none());
    assert!(egress.is_tunnel());
    let via_tunnel = probe(settings.clone()).await;
    assert!(via_tunnel.starts_with("HTTP/1.1 503"), "{via_tunnel}");

    // `SetTunnel { enabled: false }` swaps back to Direct (403 Forbidden again).
    assert!(live.command(RecorderCommand::SetTunnel { enabled: false }).is_none());
    assert!(!egress.is_tunnel());
    let back_direct = probe(settings).await;
    assert!(back_direct.starts_with("HTTP/1.1 403"), "{back_direct}");

    live.input_queue.close();
  }

  #[test]
  fn devtools_queue_caps_at_512_dropping_oldest_and_drains_in_batches() {
    let queue = DevtoolsQueue::default();
    for seq in 1..=(DEVTOOLS_QUEUE as u64 + 50) {
      queue.push(
        seq,
        RunnerEvent::Console {
          entry: ConsoleEntry {
            at_ms: Some(u32::try_from(seq).unwrap()),
            source: ConsoleSource::Page,
            level: "log".into(),
            text: format!("msg-{seq}"),
            location: None,
          },
        },
      );
    }
    assert_eq!(queue.items.lock().len(), DEVTOOLS_QUEUE);
    let encode = |event: &RunnerEvent| Message::Text(serde_json::to_string(event).unwrap().into());
    let mut batch = Vec::new();
    queue.drain_batch(DEVTOOLS_BATCH, 0, &mut batch, &encode);
    assert_eq!(batch.len(), DEVTOOLS_BATCH);
    // Oldest 50 were dropped, so first drained message is `msg-51`.
    let Message::Text(first) = &batch[0] else {
      panic!("expected text message");
    };
    assert!(first.contains("msg-51"), "{first}");
  }

  #[test]
  fn render_extra_headers_interpolates_secrets_and_drops_control_chars() {
    let secrets = crate::secrets::Secrets::new(vec![
      EnvVar {
        name: "WAF_TOKEN".into(),
        value: "super-secret-waf-token".into(),
        secret: true,
      },
      EnvVar {
        name: "BAD_VAR".into(),
        value: "evil\r\nHeader: 1".into(),
        secret: true,
      },
    ]);
    let headers = vec![
      ferricheck_core::check::Header {
        name: " X-WAF-Bypass ".into(),
        value: "Bearer {{WAF_TOKEN}}".into(),
      },
      ferricheck_core::check::Header {
        name: "X-Injected".into(),
        value: "{{BAD_VAR}}".into(),
      },
    ];
    let rendered = render_extra_headers(&headers, &secrets);
    assert_eq!(
      rendered,
      vec![("X-WAF-Bypass".to_owned(), "Bearer super-secret-waf-token".to_owned())]
    );
    assert_eq!(
      secrets.redact(&rendered[0].1),
      "Bearer <secret>WAF_TOKEN</secret>",
      "secret values interpolated into extra headers are redacted"
    );
  }

  #[test]
  fn session_config_defaults_wlandr_binary_name() {
    let config = SessionConfig::default();
    assert_eq!(config.browser_args, Vec::<String>::new());
    assert_eq!(config.wlandr, PathBuf::from("wlandr"));
  }

  #[tokio::test]
  async fn idle_wland_viewer_does_not_suppress_idle_timeout_while_api_stream_does() {
    let mut task = dummy_task();
    task.idle_seconds = 1;
    let (_frames_tx, frames) = watch::channel(None);
    let (_pages_tx, pages) = watch::channel(PageList::default());
    let (notices, _updates) = mpsc::unbounded_channel();
    let (req_tx, _req_rx) = mpsc::channel(8);
    let active_wland = Arc::new(AtomicBool::new(true));
    let mut live = Live::new(
      &task,
      (frames, pages),
      Shared::default(),
      (notices, mpsc::unbounded_channel().1),
      Arc::new(DevtoolsQueue::default()),
      Arc::new(cdp::FramePacer::default()),
      Driver {
        input: cdp::Input::from_sender(req_tx),
        session: None,
        scripted: false,
      },
      (None, None),
      None,
      None,
      Some("ws://127.0.0.1:9999/ws".to_owned()),
      active_wland,
    );
    live.wland_streams.store(1, Ordering::Relaxed);
    live.idle = Instant::now() + Duration::from_millis(20);

    // An open `wland` stream alone does not prevent idle expiry.
    let ended = tokio::time::timeout(Duration::from_secs(1), live.ended())
      .await
      .expect("wland stream alone must not block idle timeout");
    assert!(matches!(ended, Ending::End(SessionEnd::Idle)));

    // An open API stream suppresses idle expiry.
    live.api_streams.store(1, Ordering::Relaxed);
    live.idle = Instant::now() + Duration::from_millis(20);
    assert!(
      tokio::time::timeout(Duration::from_millis(80), live.ended())
        .await
        .is_err(),
      "open API stream must suppress idle timeout"
    );
    live.input_queue.close();
  }
}
