//! The live view of a served browser, over a `DevTools` connection of the
//! runner's own: it follows the page opened last (an agent's or a test's
//! context included), screencasts it, and dispatches the person's input
//! there. Its own connection, so the clients' connections are untouched.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use bytes::{BufMut as _, Bytes, BytesMut};
use ferricheck_core::recording::{
  EmulationState, FRAME_HEADER, MouseButton, PageList, PageTab, Picker, PickerOption, RecorderCommand, RunnerEvent,
  SetEmulation,
};
use ferricheck_core::session::{DeviceScreen, FRAME_TAG, SessionTask, encode_tagged_frame};
use ferricheck_core::{ColorScheme, Geolocation, Viewport};
use ferridriver_types::keyboard::{KeyStroke, Keyboard, mac_editing_commands};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

/// The longest one `DevTools` call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const SCREENCAST_QUALITY: u8 = 60;
const MAX_SCREENCAST_WIDTH: u32 = 1920;
const MAX_SCREENCAST_HEIGHT: u32 = 1080;
const DEFAULT_SCREEN_VIEW: (u32, u32) = (1280, 720);
/// Debounce window for `watched -> watched` viewport resize restarts.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(120);
/// Safety upper bound when deferring a `Page.screencastFrameAck` under uplink
/// backpressure so screencast can never deadlock.
const ACK_PACING_TIMEOUT: Duration = Duration::from_millis(50);
/// Pipelined CDP input IDs sit safely below `i32::MAX` (Chromium parses call
/// IDs as signed 32-bit ints) and above normal RPC IDs (`1..1_000_000_000`),
/// so `cdp::read` never locks `pending` on their normal replies.
const PIPELINED_DISCRETE_START: u64 = 1_000_000_000;
const PIPELINED_CONTINUOUS_START: u64 = 1_500_000_000;
const PIPELINED_RANGE_LEN: u64 = 500_000_000;
/// Events waiting for the watcher; screencast frames never queue here.
const EVENT_QUEUE: usize = 64;

/// Coordinates adaptive `Page.screencastFrameAck` pacing between `cdp::read`
/// (which produces frames) and `session::upload` (which writes them to the
/// uplink WebSocket).
#[derive(Default)]
pub(crate) struct FramePacer {
  produced: AtomicU64,
  sent: AtomicU64,
  notify: Notify,
}

impl FramePacer {
  pub(crate) fn produced(&self) -> u64 {
    self.produced.load(Ordering::Acquire)
  }

  /// Records a newly produced watched frame and returns how many frames are
  /// currently in flight (`produced - sent`).
  pub(crate) fn on_produced(&self) -> u64 {
    let produced = self.produced.fetch_add(1, Ordering::AcqRel) + 1;
    let sent = self.sent.load(Ordering::Acquire);
    produced.saturating_sub(sent)
  }

  /// Marks all frames up to `seq` as written to the uplink socket and wakes
  /// any deferred Ack task.
  pub(crate) fn mark_sent(&self, seq: u64) {
    self.sent.fetch_max(seq, Ordering::Release);
    self.notify.notify_waiters();
  }

  pub(crate) fn in_flight(&self) -> u64 {
    let produced = self.produced.load(Ordering::Acquire);
    let sent = self.sent.load(Ordering::Acquire);
    produced.saturating_sub(sent)
  }

  /// Clears in-flight backpressure when an uplink socket disconnects so any
  /// deferred Ack completes promptly.
  pub(crate) fn reset(&self) {
    let produced = self.produced.load(Ordering::Acquire);
    self.sent.fetch_max(produced, Ordering::Release);
    self.notify.notify_waiters();
  }
}

/// Callback for emitting asynchronous `RunnerEvent`s (such as zero-RTT
/// `<select>` pickers or discrete pipelined input error notices).
pub(crate) type EventSink = Arc<dyn Fn(RunnerEvent) + Send + Sync>;

type Pending = Arc<Mutex<FxHashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A `DevTools` connection: calls answered by id, events passed on.
#[derive(Clone)]
struct Cdp {
  writer: mpsc::Sender<Message>,
  pending: Pending,
  next: Arc<AtomicU64>,
  /// The newest frame of the watched page.
  frames: Arc<watch::Sender<Option<Bytes>>>,
  screen: Arc<Mutex<Screen>>,
  /// Mutable emulation overrides applied to watched and newly attached tabs.
  emulation: Arc<Mutex<AppliedEmulation>>,
  /// Extra HTTP headers applied via `Network.setExtraHTTPHeaders` on every attached tab.
  extra_headers: Arc<Vec<(String, String)>>,
}

/// Active browser emulation overrides, mutable mid-session.
#[derive(Debug, Clone, Default)]
pub(crate) struct AppliedEmulation {
  pub device: Option<String>,
  pub viewport: Option<Viewport>,
  pub screen: Option<DeviceScreen>,
  pub user_agent: Option<String>,
  pub color_scheme: Option<ColorScheme>,
  pub locale: Option<String>,
  pub timezone: Option<String>,
  pub geolocation: Option<Geolocation>,
}

impl AppliedEmulation {
  pub(crate) fn from_task(task: &SessionTask) -> Self {
    Self {
      device: None,
      viewport: if task.recorder { None } else { task.viewport },
      screen: if task.recorder { None } else { task.screen },
      user_agent: if task.recorder { None } else { task.user_agent.clone() },
      color_scheme: task.color_scheme,
      locale: task.locale.clone(),
      timezone: task.timezone.clone(),
      geolocation: task.geolocation,
    }
  }

  pub(crate) fn to_state(&self) -> EmulationState {
    EmulationState {
      device: self.device.clone(),
      viewport: self.viewport,
      screen: self.screen,
      user_agent: self.user_agent.clone(),
      color_scheme: self.color_scheme,
      locale: self.locale.clone(),
      timezone: self.timezone.clone(),
      geolocation: self.geolocation,
    }
  }

  pub(crate) fn has_any(&self) -> bool {
    self.viewport.is_some()
      || self.screen.is_some()
      || self.user_agent.is_some()
      || self.color_scheme.is_some()
      || self.locale.is_some()
      || self.timezone.is_some()
      || self.geolocation.is_some()
  }

  pub(crate) fn apply_patch(&mut self, patch: &SetEmulation) {
    if let Some(device) = &patch.device {
      self.device = (!device.is_empty()).then(|| device.clone());
    }
    if let Some(viewport) = patch.viewport {
      self.viewport = Some(viewport);
    }
    if let Some(screen) = patch.screen {
      self.screen = Some(screen);
    }
    if let Some(user_agent) = &patch.user_agent {
      self.user_agent = (!user_agent.is_empty()).then(|| user_agent.clone());
    }
    if let Some(color_scheme) = patch.color_scheme {
      self.color_scheme = Some(color_scheme);
    }
    if let Some(locale) = &patch.locale {
      self.locale = (!locale.is_empty()).then(|| locale.clone());
    }
    if let Some(timezone) = &patch.timezone {
      self.timezone = (!timezone.is_empty()).then(|| timezone.clone());
    }
    if patch.clear_geolocation {
      self.geolocation = None;
    } else if let Some(geo) = patch.geolocation {
      self.geolocation = Some(geo);
    }
  }
}

/// What the screencast is for: viewers, at the largest size any shows, and
/// the replay.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Screen {
  /// The device pixels the largest viewer shows; 0 by 0 when nobody
  /// watches. Until the control plane says, someone watches at the page's
  /// own size.
  view: (u32, u32),
  replay: bool,
}

impl Screen {
  const fn watched(self) -> bool {
    self.view.0 > 0 && self.view.1 > 0
  }

  const fn casts(self) -> bool {
    self.watched() || self.replay
  }

  /// `Page.startScreencast`'s parameters for a page of `page` CSS pixels,
  /// or `None` when nothing needs frames. Frames for viewers fit the
  /// largest of them (capped at 1920x1080 to avoid Retina over-capture);
  /// the replay alone takes the page at its CSS size.
  fn screencast(self, page: Option<Viewport>) -> Option<Value> {
    let mut params = json!({ "format": "jpeg", "quality": SCREENCAST_QUALITY, "everyNthFrame": 1 });
    if self.watched() {
      params["maxWidth"] = json!(self.view.0.min(MAX_SCREENCAST_WIDTH));
      params["maxHeight"] = json!(self.view.1.min(MAX_SCREENCAST_HEIGHT));
    } else if !self.replay {
      return None;
    } else if let Some(page) = page {
      params["maxWidth"] = json!(page.width.min(MAX_SCREENCAST_WIDTH));
      params["maxHeight"] = json!(page.height.min(MAX_SCREENCAST_HEIGHT));
    }
    Some(params)
  }
}

impl Cdp {
  async fn call(&self, method: &str, params: Value, session: Option<&str>) -> anyhow::Result<Value> {
    #[derive(Serialize)]
    struct Command<'a> {
      id: u64,
      method: &'a str,
      params: &'a Value,
      #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
      session_id: Option<&'a str>,
    }
    let id = self.next.fetch_add(1, Ordering::Relaxed);
    let payload = serde_json::to_string(&Command {
      id,
      method,
      params: &params,
      session_id: session,
    })?;
    let (answer, answered) = oneshot::channel();
    self.pending.lock().insert(id, answer);
    if self.writer.send(Message::Text(payload.into())).await.is_err() {
      anyhow::bail!("the browser's DevTools connection closed");
    }
    match tokio::time::timeout(CALL_TIMEOUT, answered).await {
      Ok(Ok(Ok(result))) => Ok(result),
      Ok(Ok(Err(error))) => anyhow::bail!("{method}: {error}"),
      Ok(Err(_)) => anyhow::bail!("the browser's DevTools connection closed"),
      Err(_) => {
        self.pending.lock().remove(&id);
        anyhow::bail!("the browser did not answer {method} in time")
      },
    }
  }
}

/// What the watcher is asked to do on the page it watches.
pub(super) enum Request {
  Dispatch(RecorderCommand, oneshot::Sender<anyhow::Result<()>>),
  /// A frame for the replay when the screencast has sent none of the page.
  LastFrame(oneshot::Sender<()>),
  /// How large the viewers show the live view, 0 by 0 when nobody does.
  View(u32, u32),
  /// Show and drive this tab.
  Select(String, oneshot::Sender<()>),
  /// Close this tab (refused when it is the last remaining tab).
  ClosePage(String, oneshot::Sender<anyhow::Result<()>>),
  /// The dropdown at this point of the watched page, if there is one.
  PickerAt(f64, f64, oneshot::Sender<Option<Picker>>),
  /// Choose this option of the dropdown last offered.
  Pick(u32, oneshot::Sender<()>),
  /// Navigate the watched tab to `url`.
  Navigate(String, oneshot::Sender<anyhow::Result<()>>),
  /// Navigate the watched tab back in its history.
  GoBack(oneshot::Sender<anyhow::Result<()>>),
  /// Navigate the watched tab forward in its history.
  GoForward(oneshot::Sender<anyhow::Result<()>>),
  /// Reload the watched tab.
  Reload(oneshot::Sender<anyhow::Result<()>>),
  /// Open a new tab, optionally navigating to `url`.
  NewTab(Option<String>, oneshot::Sender<anyhow::Result<()>>),
  /// Update emulation settings mid-session; returns updated state + optional non-fatal notice.
  SetEmulation(
    SetEmulation,
    oneshot::Sender<anyhow::Result<(EmulationState, Option<String>)>>,
  ),
}

/// Direct fast-path pipelined CDP input writer: sends pointer/keyboard CDP
/// commands straight onto the WebSocket writer channel without waiting for
/// `cdp::watch`'s actor loop or blocking on CDP round-trip replies.
struct FastInput {
  writer: mpsc::Sender<Message>,
  next_discrete: AtomicU64,
  next_continuous: AtomicU64,
  watched: Arc<Mutex<Watched>>,
  keyboard: Mutex<Keyboard>,
  touching: Arc<AtomicBool>,
  mac: bool,
}

impl FastInput {
  async fn dispatch(&self, command: &RecorderCommand) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct Command<'a> {
      id: u64,
      method: &'a str,
      params: &'a Value,
      #[serde(rename = "sessionId")]
      session_id: &'a str,
    }
    let (session, touch) = {
      let watched = self.watched.lock();
      (watched.session.clone(), watched.touch)
    };
    let Some(session) = session else {
      anyhow::bail!("there is no page to drive yet");
    };
    let built = {
      let mut keyboard = self.keyboard.lock();
      build_input_call(command, touch, &mut keyboard, &self.touching, self.mac)?
    };
    let Some((method, params)) = built else {
      return Ok(());
    };
    let continuous = matches!(
      command,
      RecorderCommand::MouseMove { .. } | RecorderCommand::MouseWheel { .. }
    );
    let id = if continuous {
      PIPELINED_CONTINUOUS_START + (self.next_continuous.fetch_add(1, Ordering::Relaxed) % PIPELINED_RANGE_LEN)
    } else {
      PIPELINED_DISCRETE_START + (self.next_discrete.fetch_add(1, Ordering::Relaxed) % PIPELINED_RANGE_LEN)
    };
    let payload = serde_json::to_string(&Command {
      id,
      method,
      params: &params,
      session_id: &session,
    })?;
    self
      .writer
      .send(Message::Text(payload.into()))
      .await
      .map_err(|_| anyhow::anyhow!("the browser's DevTools connection closed"))
  }
}

/// Where the person's input goes: the fast pipelined CDP writer for pointer
/// and keyboard commands on Chromium, and the watcher for page/chrome control.
#[derive(Clone)]
pub(crate) struct Input {
  requests: mpsc::Sender<Request>,
  fast: Option<Arc<FastInput>>,
}

impl Input {
  pub(super) fn from_sender(requests: mpsc::Sender<Request>) -> Self {
    Self { requests, fast: None }
  }

  pub(crate) async fn dispatch(&self, command: RecorderCommand) -> anyhow::Result<()> {
    let fast_eligible = matches!(
      command,
      RecorderCommand::MouseMove { .. }
        | RecorderCommand::MouseDown { .. }
        | RecorderCommand::MouseUp { .. }
        | RecorderCommand::MouseWheel { .. }
        | RecorderCommand::KeyDown { .. }
        | RecorderCommand::KeyUp { .. }
        | RecorderCommand::InsertText { .. }
    );
    if fast_eligible && let Some(fast) = &self.fast {
      return fast.dispatch(&command).await;
    }
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::Dispatch(command, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Sizes the screencast to the largest viewer, or stops sending frames
  /// while nobody watches, without blocking the caller when the request queue
  /// is busy.
  pub(crate) fn view_nonblocking(&self, width: u32, height: u32) {
    if let Err(mpsc::error::TrySendError::Full(req)) = self.requests.try_send(Request::View(width, height)) {
      let requests = self.requests.clone();
      tokio::spawn(async move {
        let _ = requests.send(req).await;
      });
    }
  }

  /// Shows the tab `page` in the live view.
  pub(crate) async fn select(&self, page: String) {
    let (done, answer) = oneshot::channel();
    if self.requests.send(Request::Select(page, done)).await.is_ok() {
      let _ = answer.await;
    }
  }

  /// Closes the tab `page`, refusing when it is the last remaining tab.
  pub(crate) async fn close_page(&self, page: String) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::ClosePage(page, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// The dropdown a press at `x`, `y` would open, focused, for the viewer
  /// to offer its options: the browser draws its list where no screencast
  /// sees it. (Used on Firefox/WebKit; Chromium detects `<select>` at 0-RTT
  /// inside `ACTIVITY_SCRIPT`.)
  pub(crate) async fn picker_at(&self, x: f64, y: f64) -> Option<Picker> {
    let (found, answer) = oneshot::channel();
    self.requests.send(Request::PickerAt(x, y, found)).await.ok()?;
    answer.await.ok().flatten()
  }

  /// Chooses the option at `index` of the dropdown last offered.
  pub(crate) async fn pick(&self, index: u32) {
    let (done, answer) = oneshot::channel();
    if self.requests.send(Request::Pick(index, done)).await.is_ok() {
      let _ = answer.await;
    }
  }

  /// Navigates the watched tab to `url`.
  pub(crate) async fn navigate(&self, url: String) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::Navigate(url, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Navigates the watched tab back in its history.
  pub(crate) async fn go_back(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::GoBack(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Navigates the watched tab forward in its history.
  pub(crate) async fn go_forward(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::GoForward(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Reloads the watched tab.
  pub(crate) async fn reload(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::Reload(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Opens a new tab, optionally navigating to `url`.
  pub(crate) async fn new_tab(&self, url: Option<String>) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::NewTab(url, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Applies emulation overrides mid-session.
  pub(crate) async fn set_emulation(&self, patch: SetEmulation) -> anyhow::Result<(EmulationState, Option<String>)> {
    let (done, answer) = oneshot::channel();
    self
      .requests
      .send(Request::SetEmulation(patch, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Gives the replay a frame of the watched page when the screencast sent
  /// it none: a session can end before the page's first frame arrives.
  pub(crate) async fn last_frame(&self) {
    let (done, answer) = oneshot::channel();
    if self.requests.send(Request::LastFrame(done)).await.is_ok() {
      let _ = answer.await;
    }
  }
}

/// The page being screencast: its target and the `DevTools` session on it.
#[derive(Default)]
struct Watched {
  target: Option<String>,
  session: Option<String>,
  /// The page's layout viewport when watching began, in CSS pixels: what
  /// input coordinates are in. A frame's own metadata can lag behind it.
  viewport: Option<Viewport>,
  /// The screencast has sent a frame of it.
  shown: bool,
  /// It emulates a touch screen, so the person's pointer touches it.
  touch: bool,
}

/// The isolated world the watcher listens for input in, which the page's
/// own scripts cannot see, and the binding it reports through.
const ACTIVITY_WORLD: &str = "live-view";
const ACTIVITY_BINDING: &str = "liveViewActivity";
/// Reports input that reached the page or any frame in it (a person's, an
/// agent's, a test's) as `input:<when>`, in milliseconds since the epoch,
/// at most every 250 ms; intercepts trusted left `mousedown` on native
/// single-select `<select>` elements at zero RTT (preventing the offscreen
/// native popup, focusing the element, saving `globalThis.__livePickEl`, and
/// reporting `picker:<json>`); and reports the top document's title as
/// `title:<title>` whenever it changes. Input dispatched over `DevTools` is
/// trusted, as a person's is; a page's own synthetic events are not.
const ACTIVITY_SCRIPT: &str = r"(() => {
  const tell = globalThis.liveViewActivity;
  let last = -Infinity;
  const report = (event) => {
    if (!event.isTrusted) return;
    const now = performance.now();
    if (now - last < 250) return;
    last = now;
    tell('input:' + Date.now());
  };
  for (const type of ['pointerdown', 'keydown', 'wheel', 'input'])
    addEventListener(type, report, { capture: true, passive: true });
  addEventListener('mousedown', (event) => {
    if (!event.isTrusted || event.button !== 0) return;
    let el = event.target;
    if (el instanceof HTMLOptionElement || el instanceof HTMLOptGroupElement) el = el.closest('select');
    else if (el instanceof Element && !(el instanceof HTMLSelectElement)) el = el.closest('select');
    if (!(el instanceof HTMLSelectElement) || el.disabled || el.multiple || el.size > 1) return;
    event.preventDefault();
    el.focus();
    globalThis.__livePickEl = el;
    const box = el.getBoundingClientRect();
    const options = [...el.options].map((option) => ({
      label: option.label || option.text,
      selected: option.selected,
      disabled: option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled),
    }));
    let crossOriginFrame = false;
    let ox = 0;
    let oy = 0;
    if (window.top !== window) {
      try {
        let w = window;
        while (w !== window.top && w.frameElement) {
          const fe = w.frameElement;
          const fb = fe.getBoundingClientRect();
          const fs = w.parent.getComputedStyle(fe);
          ox += fb.left + fe.clientLeft + (parseFloat(fs.paddingLeft) || 0);
          oy += fb.top + fe.clientTop + (parseFloat(fs.paddingTop) || 0);
          w = w.parent;
        }
        crossOriginFrame = w !== window.top;
      } catch (_) {
        crossOriginFrame = true;
      }
    }
    tell('picker:' + JSON.stringify({
      options,
      x: box.left + ox,
      y: box.top + oy,
      width: box.width,
      height: box.height,
      crossOriginFrame,
    }));
  }, { capture: true });
  let title = null;
  const titled = () => {
    if (document.title === title) return;
    title = document.title;
    tell('title:' + title);
  };
  // A document written over the one there (`document.open`) keeps the
  // window and this script, but not the head it watched.
  let watched = null;
  const watchTitle = () => {
    titled();
    if (!document.head || document.head === watched) return;
    watched = document.head;
    new MutationObserver(titled).observe(watched, { subtree: true, childList: true, characterData: true });
  };
  if (window.top !== window) return;
  addEventListener('DOMContentLoaded', watchTitle);
  addEventListener('load', watchTitle);
  if (document.readyState !== 'loading') watchTitle();
})()";
/// The most of a title the tab list carries.
const MAX_TITLE: usize = 200;

/// Reads an ancestor iframe element's content-box top-left corner relative to
/// its own viewport (used only when a `<select>` was clicked inside a
/// cross-origin iframe).
const FRAME_OFFSET_FN: &str = r"function () {
  const box = this.getBoundingClientRect();
  const style = getComputedStyle(this);
  return {
    x: box.left + this.clientLeft + (parseFloat(style.paddingLeft) || 0),
    y: box.top + this.clientTop + (parseFloat(style.paddingTop) || 0),
  };
}";

/// One of the browser's tabs, and the watcher's own `DevTools` session on
/// it, kept for as long as the tab lives: through it the watcher hears of
/// input reaching the tab, and screencasts it while it is shown.
struct Tab {
  target: String,
  session: Option<String>,
  url: String,
  title: String,
  /// The browser context it is in.
  context: String,
}

/// Milliseconds since the epoch, on the clock a page's `Date.now()` reads:
/// the browser runs on this machine, in a sandbox too.
fn now_ms() -> f64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

/// The browser's tabs: in the order they opened, as viewers list them, and
/// by the last time each was in use, which the live view follows.
#[derive(Default)]
struct Tabs {
  open: Vec<Tab>,
  /// Least recently used first.
  recent: Vec<String>,
  /// The context of the session's own pages, which emulate its device. A
  /// client's own contexts bring their own emulation.
  own: Option<String>,
  /// When a viewer last chose a tab, in milliseconds since the epoch. Input
  /// a page saw before then is older than the choice: reported late, as a
  /// busy browser does, it must not take the view back to that page.
  chosen_at: f64,
}

impl Tabs {
  fn add(&mut self, target: &str, info: &Value) {
    if self.open.iter().any(|tab| tab.target == target) {
      return;
    }
    // The browser names an untitled tab by its URL, which the list shows
    // anyway; the page itself tells its title.
    let url = info["url"].as_str().unwrap_or_default();
    let title = info["title"]
      .as_str()
      .filter(|title| !url.contains(title))
      .unwrap_or_default();
    self.open.push(Tab {
      target: target.to_owned(),
      session: None,
      url: url.to_owned(),
      title: title.chars().take(MAX_TITLE).collect(),
      context: info["browserContextId"].as_str().unwrap_or_default().to_owned(),
    });
    self.recent.push(target.to_owned());
  }

  fn remove(&mut self, target: &str) {
    self.open.retain(|tab| tab.target != target);
    self.recent.retain(|recent| recent != target);
  }

  fn get(&self, target: &str) -> Option<&Tab> {
    self.open.iter().find(|tab| tab.target == target)
  }

  fn get_mut(&mut self, target: &str) -> Option<&mut Tab> {
    self.open.iter_mut().find(|tab| tab.target == target)
  }

  fn by_session(&self, session: &str) -> Option<&str> {
    self
      .open
      .iter()
      .find(|tab| tab.session.as_deref() == Some(session))
      .map(|tab| tab.target.as_str())
  }

  /// `target` is in use now; whether it is a tab at all.
  fn used(&mut self, target: &str) -> bool {
    if self.get(target).is_none() {
      return false;
    }
    self.recent.retain(|recent| recent != target);
    self.recent.push(target.to_owned());
    true
  }

  fn latest(&self) -> Option<String> {
    self.recent.last().cloned()
  }

  /// A viewer chose `target` now; whether it is a tab at all.
  fn choose(&mut self, target: &str) -> bool {
    self.chosen_at = now_ms();
    self.used(target)
  }

  /// Whether input a page saw at `at` came after the last choice of a tab.
  fn after_choice(&self, at: f64) -> bool {
    at >= self.chosen_at
  }

  /// Whether `target` is one of the session's own pages.
  fn own(&self, target: &str) -> bool {
    self
      .get(target)
      .is_some_and(|tab| self.own.as_deref() == Some(tab.context.as_str()))
  }

  fn list(&self, watched: Option<&str>) -> PageList {
    PageList {
      pages: self
        .open
        .iter()
        .map(|tab| PageTab {
          id: tab.target.clone(),
          title: tab.title.clone(),
          url: tab.url.clone(),
        })
        .collect(),
      watched: watched.map(str::to_owned),
    }
  }
}

/// Attaches the watcher to `target` for as long as it lives, listening for
/// input there. A tab it cannot attach to is still listed, and watched
/// once something attaches.
async fn attach(cdp: &Cdp, target: &str, own: bool, context: Option<&str>) -> Option<String> {
  let attached = cdp
    .call(
      "Target.attachToTarget",
      json!({ "targetId": target, "flatten": true }),
      None,
    )
    .await;
  let session = match attached {
    Ok(result) => result["sessionId"].as_str()?.to_owned(),
    Err(error) => {
      tracing::debug!(error = %format!("{error:#}"), "could not attach to a page");
      return None;
    },
  };
  // Both domains on: the script reruns on each new document only with the
  // page's, and a binding reports only with the runtime's.
  let listened = async {
    cdp.call("Runtime.enable", json!({}), Some(&session)).await?;
    cdp.call("Page.enable", json!({}), Some(&session)).await?;
    cdp
      .call(
        "Runtime.addBinding",
        json!({ "name": ACTIVITY_BINDING, "executionContextName": ACTIVITY_WORLD }),
        Some(&session),
      )
      .await?;
    cdp
      .call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": ACTIVITY_SCRIPT, "worldName": ACTIVITY_WORLD, "runImmediately": true }),
        Some(&session),
      )
      .await
  };
  if let Err(error) = listened.await {
    tracing::debug!(error = %format!("{error:#}"), "could not listen for input on a page");
  }
  apply_extra_headers(cdp, &session).await;
  if own {
    let emulation = cdp.emulation.lock().clone();
    if emulation.has_any() {
      apply_emulation_full(cdp, &session, &emulation, context).await;
    }
  }
  Some(session)
}

/// Applies the session's configured extra HTTP headers (e.g. authorized WAF/firewall
/// allowlist headers) to `session` via `Network.enable` + `Network.setExtraHTTPHeaders`.
async fn apply_extra_headers(cdp: &Cdp, session: &str) {
  if cdp.extra_headers.is_empty() {
    return;
  }
  let headers: serde_json::Map<String, Value> = cdp
    .extra_headers
    .iter()
    .map(|(name, value)| (name.clone(), Value::String(value.clone())))
    .collect();
  if let Err(error) = cdp.call("Network.enable", json!({}), Some(session)).await {
    tracing::debug!(error = %format!("{error:#}"), "could not enable Network domain for extra headers");
    return;
  }
  if let Err(error) = cdp
    .call(
      "Network.setExtraHTTPHeaders",
      json!({ "headers": Value::Object(headers) }),
      Some(session),
    )
    .await
  {
    tracing::debug!(error = %format!("{error:#}"), "could not set extra HTTP headers");
  }
}

/// Applies every active override in `emulation` to `session` (best-effort per
/// domain, so one unsupported override never prevents the rest on a new tab).
async fn apply_emulation_full(cdp: &Cdp, session: &str, emulation: &AppliedEmulation, context: Option<&str>) {
  if let Some(viewport) = emulation.viewport {
    let (scale_factor, mobile) = emulation.screen.map_or((1.0, false), |s| (s.scale_factor, s.mobile));
    if let Err(error) = cdp
      .call(
        "Emulation.setDeviceMetricsOverride",
        json!({
          "width": viewport.width,
          "height": viewport.height,
          "deviceScaleFactor": scale_factor,
          "mobile": mobile,
        }),
        Some(session),
      )
      .await
    {
      tracing::debug!(error = %format!("{error:#}"), "could not set device metrics override");
    }
  }
  if let Some(screen) = emulation.screen {
    let params = if screen.touch {
      json!({ "enabled": true, "maxTouchPoints": 5 })
    } else {
      json!({ "enabled": false })
    };
    if let Err(error) = cdp
      .call("Emulation.setTouchEmulationEnabled", params, Some(session))
      .await
    {
      tracing::debug!(error = %format!("{error:#}"), "could not set touch emulation");
    }
  }
  if let Some(user_agent) = &emulation.user_agent {
    let mut params = json!({ "userAgent": user_agent });
    if let Some(locale) = &emulation.locale {
      params["acceptLanguage"] = json!(locale);
    }
    if let Err(error) = cdp.call("Emulation.setUserAgentOverride", params, Some(session)).await {
      tracing::debug!(error = %format!("{error:#}"), "could not set user agent override");
    }
  }
  if let Some(scheme) = emulation.color_scheme
    && let Err(error) = cdp
      .call(
        "Emulation.setEmulatedMedia",
        json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme.as_str() }] }),
        Some(session),
      )
      .await
  {
    tracing::debug!(error = %format!("{error:#}"), "could not set color scheme override");
  }
  if let Some(geo) = emulation.geolocation {
    let mut grant = json!({ "permissions": ["geolocation"] });
    if let Some(context) = context.filter(|ctx| !ctx.is_empty()) {
      grant["browserContextId"] = json!(context);
    }
    let _ = cdp.call("Browser.grantPermissions", grant, None).await;
    if let Err(error) = cdp
      .call(
        "Emulation.setGeolocationOverride",
        json!({
          "latitude": geo.latitude,
          "longitude": geo.longitude,
          "accuracy": geo.accuracy.unwrap_or(100.0),
        }),
        Some(session),
      )
      .await
    {
      tracing::debug!(error = %format!("{error:#}"), "could not set geolocation override");
    }
  }
  if let Some(locale) = &emulation.locale
    && let Err(error) = cdp
      .call(
        "Emulation.setLocaleOverride",
        json!({ "locale": locale }),
        Some(session),
      )
      .await
  {
    tracing::debug!(error = %format!("{error:#}"), "could not set locale override");
  }
  if let Some(timezone) = &emulation.timezone
    && let Err(error) = cdp
      .call(
        "Emulation.setTimezoneOverride",
        json!({ "timezoneId": timezone }),
        Some(session),
      )
      .await
  {
    tracing::debug!(error = %format!("{error:#}"), "could not set timezone override");
  }
}
/// A page that has loaded nothing yet.
fn is_blank(url: &str) -> bool {
  url.is_empty() || url == "about:blank"
}

/// The browser's tabs after opening `url` (or a blank page when there is
/// none to watch) in `viewport`, and the one to watch first: the page
/// opened, or else one that has loaded something. The browser lists its
/// pages in no promised order, and whoever drives the session (a recorder,
/// a client) may already have a page of its own beside a blank one.
async fn open_pages(
  cdp: &Cdp,
  url: Option<&str>,
  viewport: Option<Viewport>,
) -> anyhow::Result<(Tabs, Option<String>)> {
  cdp
    .call("Target.setDiscoverTargets", json!({ "discover": true }), None)
    .await?;
  let targets = cdp.call("Target.getTargets", json!({}), None).await?;
  let (blank, loaded): (Vec<&Value>, Vec<&Value>) = targets["targetInfos"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|info| info["type"] == "page")
    .partition(|info| is_blank(info["url"].as_str().unwrap_or_default()));
  // The browser's own first tab, when it has loaded nothing: the session's
  // page opens there, so a client attaching later (ferridriver's MCP server,
  // Playwright's `connectOverCDP`, whose first page is the first listed)
  // finds that page and no blank one beside it.
  let reusable = blank
    .first()
    .and_then(|info| info["targetId"].as_str())
    .map(str::to_owned);
  let reusable = reusable.filter(|_| url.is_some());
  let mut tabs = Tabs::default();
  for info in blank.into_iter().chain(loaded) {
    if let Some(target) = info["targetId"].as_str()
      && reusable.as_deref() != Some(target)
    {
      tabs.add(target, info);
    }
  }
  if url.is_some() || tabs.open.is_empty() {
    // Opened blank and then navigated: a page created on its URL starts
    // loading it before the runner's replay has attached to it, and the
    // replay would miss that first load.
    let target = match reusable {
      Some(target) => Some(target),
      None => cdp
        .call("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await?["targetId"]
        .as_str()
        .map(str::to_owned),
    };
    if let Some(target) = target.as_deref() {
      prepare(cdp, target, url, viewport).await?;
      let info = cdp
        .call("Target.getTargetInfo", json!({ "targetId": target }), None)
        .await?;
      let context = info["targetInfo"]["browserContextId"].clone();
      tabs.add(
        target,
        &json!({ "url": url.unwrap_or("about:blank"), "browserContextId": context }),
      );
      tabs.used(target);
    }
  }
  tabs.own = tabs
    .latest()
    .and_then(|first| tabs.get(&first).map(|tab| tab.context.clone()));
  let own_context = tabs.own.clone();
  let own: Vec<bool> = tabs.open.iter().map(|tab| tabs.own(&tab.target)).collect();
  for (tab, own) in tabs.open.iter_mut().zip(own) {
    tab.session = attach(cdp, &tab.target, own, own_context.as_deref()).await;
  }
  let first = tabs.latest();
  Ok((tabs, first))
}

/// How the live view watches a browser.
pub(crate) struct Watching<'a> {
  /// The page to open, or none to watch what is there.
  pub url: Option<&'a str>,
  pub viewport: Option<Viewport>,
  /// Where every frame of the watched page also goes: the replay.
  pub tap: Option<super::evidence::FrameTap>,
  /// The tabs, for viewers.
  pub pages: watch::Sender<PageList>,
  /// Initial emulation overrides applied to the session's own pages.
  pub emulation: AppliedEmulation,
  /// Rendered extra HTTP headers applied to every attached tab.
  pub extra_headers: Arc<Vec<(String, String)>>,
  /// Adaptive screencast Ack pacer shared with the uplink uploader.
  pub pacer: Arc<FramePacer>,
  /// Asynchronous runner events (zero-RTT `<select>` pickers, discrete input notices).
  pub emit: EventSink,
  /// True while the recorder is in an element-assertion mode (`Asserting*`),
  /// suppressing the `<select>` picker overlay so clicks reach the recorder.
  pub asserting: Arc<AtomicBool>,
  /// The browser runs on macOS.
  pub mac: bool,
}

/// Spawns the batch-flushing CDP WebSocket writer with strict `biased;`
/// priority for `Page.screencastFrameAck` above normal CDP commands and input
/// bursts, draining up to 16 immediately ready messages per flush.
fn spawn_writer(
  mut sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>, Message>,
) -> (mpsc::Sender<Message>, mpsc::Sender<Message>) {
  const MAX_BATCH: usize = 16;
  let (acks, mut ack_rx) = mpsc::channel::<Message>(64);
  let (writer, mut cmd_rx) = mpsc::channel::<Message>(256);
  tokio::spawn(async move {
    let mut acks_open = true;
    let mut cmds_open = true;
    while acks_open || cmds_open {
      let first = tokio::select! {
        biased;
        ack = ack_rx.recv(), if acks_open => if let Some(message) = ack {
          message
        } else {
          acks_open = false;
          continue;
        },
        cmd = cmd_rx.recv(), if cmds_open => if let Some(message) = cmd {
          message
        } else {
          cmds_open = false;
          continue;
        },
      };
      if sink.feed(first).await.is_err() {
        break;
      }
      for _ in 1..MAX_BATCH {
        let next = if acks_open {
          match ack_rx.try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::error::TryRecvError::Empty) => cmds_open.then(|| cmd_rx.try_recv().ok()).flatten(),
            Err(mpsc::error::TryRecvError::Disconnected) => {
              acks_open = false;
              cmds_open.then(|| cmd_rx.try_recv().ok()).flatten()
            },
          }
        } else if cmds_open {
          cmd_rx.try_recv().ok()
        } else {
          None
        };
        let Some(next) = next else {
          break;
        };
        if sink.feed(next).await.is_err() {
          return;
        }
      }
      if sink.flush().await.is_err() {
        break;
      }
    }
  });
  (acks, writer)
}

/// Connects to the browser at `endpoint`, opens the page it is to watch (a
/// blank one when there is nothing to watch) and starts watching. `done` is
/// told when the browser goes.
pub(crate) async fn watch(
  endpoint: &str,
  local: &reqwest::Client,
  frames: watch::Sender<Option<Bytes>>,
  watching: Watching<'_>,
  done: oneshot::Sender<anyhow::Result<()>>,
) -> anyhow::Result<Input> {
  let Watching {
    url,
    viewport,
    tap,
    pages,
    emulation,
    extra_headers,
    pacer,
    emit,
    asserting,
    mac,
  } = watching;
  let replay = tap.clone();
  let http = endpoint.replacen("ws://", "http://", 1);
  let socket = ferricheck_core::recording::websocket(local.get(http)).await?;
  let (sink, stream) = socket.split();
  let (acks, writer) = spawn_writer(sink);
  let frames = Arc::new(frames);
  let cdp = Cdp {
    writer: writer.clone(),
    pending: Pending::default(),
    next: Arc::new(AtomicU64::new(1)),
    frames: frames.clone(),
    screen: Arc::new(Mutex::new(Screen {
      view: DEFAULT_SCREEN_VIEW,
      replay: tap.is_some(),
    })),
    emulation: Arc::new(Mutex::new(emulation)),
    extra_headers,
  };
  let watched = Arc::new(Mutex::new(Watched::default()));
  let touching = Arc::new(AtomicBool::new(false));
  let fast = Arc::new(FastInput {
    writer,
    next_discrete: AtomicU64::new(0),
    next_continuous: AtomicU64::new(0),
    watched: watched.clone(),
    keyboard: Mutex::new(Keyboard::new()),
    touching: touching.clone(),
    mac,
  });
  let (events_tx, events) = mpsc::channel::<Value>(EVENT_QUEUE);
  let reader = tokio::spawn(read(
    stream,
    cdp.clone(),
    watched.clone(),
    acks,
    pacer,
    emit.clone(),
    tap,
    events_tx,
  ));
  let (mut tabs, first) = open_pages(&cdp, url, viewport).await?;
  if let Some(first) = first {
    follow(&cdp, &watched, &touching, &mut tabs, &first).await;
  }
  report(&pages, &tabs, &watched);
  let (requests, commands) = mpsc::channel::<Request>(64);
  tokio::spawn(run_watcher(
    cdp,
    watched,
    touching,
    tabs,
    pages,
    replay,
    fast.clone(),
    emit,
    asserting,
    events,
    commands,
    reader,
    done,
  ));
  Ok(Input {
    requests,
    fast: Some(fast),
  })
}

#[allow(clippy::too_many_arguments)]
async fn run_watcher(
  cdp: Cdp,
  watched: Arc<Mutex<Watched>>,
  touching: Arc<AtomicBool>,
  mut tabs: Tabs,
  pages: watch::Sender<PageList>,
  replay: Option<super::evidence::FrameTap>,
  fast: Arc<FastInput>,
  emit: EventSink,
  asserting: Arc<AtomicBool>,
  mut events: mpsc::Receiver<Value>,
  mut commands: mpsc::Receiver<Request>,
  mut reader: tokio::task::JoinHandle<()>,
  done: oneshot::Sender<anyhow::Result<()>>,
) {
  let mut picking: Option<Picking> = None;
  let mut contexts: FxHashMap<(String, i64), String> = FxHashMap::default();
  let mut pending_view: Option<(u32, u32)> = None;
  let mut resize_deadline: Option<tokio::time::Instant> = None;
  let ended = loop {
    tokio::select! {
      event = events.recv() => match event {
        Some(event) => {
          on_event(&cdp, &watched, &touching, &mut tabs, &mut picking, &mut contexts, &emit, &asserting, &event).await;
          report(&pages, &tabs, &watched);
        },
        None => break anyhow::anyhow!("the browser closed"),
      },
      command = commands.recv() => match command {
        Some(Request::View(width, height)) => {
          let was_watched = cdp.screen.lock().watched();
          let now_watched = width > 0 && height > 0;
          if was_watched == now_watched {
            pending_view = Some((width, height));
            resize_deadline = Some(tokio::time::Instant::now() + RESIZE_DEBOUNCE);
          } else {
            pending_view = None;
            resize_deadline = None;
            resize(&cdp, &watched, (width, height)).await;
          }
        },
        Some(request) => handle_request(
          request, &cdp, &watched, &touching, &mut tabs, &pages, replay.as_ref(), &mut picking, &fast,
        ).await,
        None => return,
      },
      () = async {
        match resize_deadline {
          Some(deadline) => tokio::time::sleep_until(deadline).await,
          None => std::future::pending().await,
        }
      }, if resize_deadline.is_some() => {
        resize_deadline = None;
        if let Some(view) = pending_view.take() {
          resize(&cdp, &watched, view).await;
        }
      },
      _ = &mut reader => break anyhow::anyhow!("the browser closed"),
    }
  };
  let _ = done.send(Err(ended));
}

#[allow(clippy::too_many_arguments)]
async fn handle_request(
  request: Request,
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  touching: &AtomicBool,
  tabs: &mut Tabs,
  pages: &watch::Sender<PageList>,
  replay: Option<&super::evidence::FrameTap>,
  picking: &mut Option<Picking>,
  fast: &FastInput,
) {
  match request {
    Request::Dispatch(command, answer) => {
      let _ = answer.send(fast.dispatch(&command).await);
    },
    Request::LastFrame(answer) => {
      let shown = watched.lock().shown;
      if let Some(tap) = replay
        && !shown
      {
        capture(cdp, watched, tap).await;
      }
      let _ = answer.send(());
    },
    Request::View(width, height) => resize(cdp, watched, (width, height)).await,
    Request::Select(page, done) => {
      if tabs.choose(&page) {
        follow(cdp, watched, touching, tabs, &page).await;
        report(pages, tabs, watched);
      }
      let _ = done.send(());
    },
    Request::ClosePage(page, answer) => {
      let result = close_page(cdp, watched, touching, tabs, &page).await;
      report(pages, tabs, watched);
      let _ = answer.send(result);
    },
    // Chromium uses zero-RTT `<select>` detection inside `ACTIVITY_SCRIPT`.
    Request::PickerAt(_, _, answer) => {
      let _ = answer.send(None);
    },
    Request::Pick(index, done) => {
      if let Some(offered) = picking.take() {
        choose(cdp, &offered, index).await;
      }
      let _ = done.send(());
    },
    Request::Navigate(url, answer) => {
      let _ = answer.send(navigate(cdp, watched, &url).await);
    },
    Request::GoBack(answer) => {
      let _ = answer.send(history_step(cdp, watched, -1).await);
    },
    Request::GoForward(answer) => {
      let _ = answer.send(history_step(cdp, watched, 1).await);
    },
    Request::Reload(answer) => {
      let _ = answer.send(reload(cdp, watched).await);
    },
    Request::NewTab(url, answer) => {
      let result = new_tab(cdp, watched, touching, tabs, url.as_deref()).await;
      report(pages, tabs, watched);
      let _ = answer.send(result);
    },
    Request::SetEmulation(patch, answer) => {
      let _ = answer.send(set_emulation(cdp, watched, tabs, &patch).await);
    },
  }
}

/// Fast-path borrowed representation of `Page.screencastFrame` so 300KB base64
/// payloads never allocate a `serde_json::Value` DOM tree or intermediate `String`.
#[derive(Deserialize)]
struct ScreencastFrameEvent<'a> {
  #[serde(borrow)]
  method: Cow<'a, str>,
  #[serde(rename = "sessionId", borrow, default)]
  session_id: Option<Cow<'a, str>>,
  params: ScreencastFrameParams<'a>,
}

#[derive(Deserialize)]
struct ScreencastFrameParams<'a> {
  #[serde(borrow)]
  data: Cow<'a, str>,
  #[serde(rename = "sessionId")]
  session_id: i64,
  #[serde(default)]
  metadata: ScreencastMetadata,
}

#[derive(Deserialize, Default)]
struct ScreencastMetadata {
  #[serde(rename = "deviceWidth", default)]
  device_width: f64,
  #[serde(rename = "deviceHeight", default)]
  device_height: f64,
}

/// Reads the browser's connection: answers to the watcher's calls, the
/// watched page's frames (via fast-path borrowed JSON parsing), and the events
/// the watcher follows tabs by.
#[allow(clippy::too_many_arguments)]
async fn read(
  mut stream: futures::stream::SplitStream<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>>,
  cdp: Cdp,
  watched: Arc<Mutex<Watched>>,
  acks: mpsc::Sender<Message>,
  pacer: Arc<FramePacer>,
  emit: EventSink,
  tap: Option<super::evidence::FrameTap>,
  events: mpsc::Sender<Value>,
) {
  while let Some(Ok(message)) = stream.next().await {
    let Message::Text(text) = message else {
      continue;
    };
    if text.contains("\"Page.screencastFrame\"")
      && let Ok(event) = serde_json::from_str::<ScreencastFrameEvent<'_>>(&text)
      && event.method == "Page.screencastFrame"
    {
      let screen = *cdp.screen.lock();
      frame_fast(&event, &watched, &cdp.frames, &acks, &pacer, tap.as_ref(), screen);
      continue;
    }
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
      continue;
    };
    if let Some(id) = value["id"].as_u64() {
      if id >= PIPELINED_DISCRETE_START {
        if id < PIPELINED_CONTINUOUS_START
          && let Some(error) = value.get("error")
        {
          let msg = error["message"].as_str().unwrap_or("input failed");
          emit(RunnerEvent::Notice {
            message: format!("input error: {msg}"),
          });
        }
        continue;
      }
      if let Some(answer) = cdp.pending.lock().remove(&id) {
        let result = match value.get("error") {
          Some(error) => Err(error["message"].as_str().unwrap_or("failed").to_owned()),
          None => Ok(value["result"].clone()),
        };
        let _ = answer.send(result);
      }
      continue;
    }
    let method = value["method"].as_str().unwrap_or_default();
    // Forward only the low-volume lifecycle, binding, and isolated-world
    // context events needed by the watcher.
    let forward = method.starts_with("Target.")
      || method == "Runtime.bindingCalled"
      || method == "Page.documentOpened"
      || (method == "Runtime.executionContextCreated" && value["params"]["context"]["name"] == ACTIVITY_WORLD)
      || method == "Runtime.executionContextDestroyed"
      || method == "Runtime.executionContextsCleared";
    if forward {
      let _ = events.try_send(value);
    }
  }
}

async fn listen_again(cdp: &Cdp, session: &str, frame: &str) {
  let listened = async {
    let world = cdp
      .call(
        "Page.createIsolatedWorld",
        json!({ "frameId": frame, "worldName": ACTIVITY_WORLD }),
        Some(session),
      )
      .await?;
    cdp
      .call(
        "Runtime.evaluate",
        json!({ "expression": ACTIVITY_SCRIPT, "contextId": world["executionContextId"] }),
        Some(session),
      )
      .await
  };
  if let Err(error) = listened.await {
    tracing::debug!(error = %format!("{error:#}"), "could not listen for input on a rewritten page");
  }
}

/// The dropdown last clicked in `ACTIVITY_SCRIPT`: the CDP session and the
/// isolated-world execution context holding `globalThis.__livePickEl`.
struct Picking {
  session: String,
  context_id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PickerPayload {
  options: Vec<PickerOption>,
  x: f64,
  y: f64,
  width: f64,
  height: f64,
  #[serde(default)]
  cross_origin_frame: bool,
}

/// Evaluates against `globalThis.__livePickEl` in the stored session/context,
/// selecting `index` and dispatching `input` and `change` events cleanly.
async fn choose(cdp: &Cdp, picking: &Picking, index: u32) {
  let expression = format!(
    "(() => {{\
       const el = globalThis.__livePickEl;\
       if (!(el instanceof HTMLSelectElement)) return false;\
       const option = el.options[{index}];\
       if (!option || option.disabled || el.disabled) return false;\
       el.selectedIndex = {index};\
       el.dispatchEvent(new Event('input', {{ bubbles: true, composed: true }}));\
       el.dispatchEvent(new Event('change', {{ bubbles: true }}));\
       return true;\
     }})()"
  );
  let chosen = cdp
    .call(
      "Runtime.evaluate",
      json!({ "expression": expression, "contextId": picking.context_id, "returnByValue": true }),
      Some(&picking.session),
    )
    .await;
  if let Err(error) = chosen {
    tracing::debug!(error = %format!("{error:#}"), "could not choose an option");
  }
}

/// Computes the cumulative viewport offset of a frame within `session` when a
/// `<select>` was clicked inside a cross-origin iframe. Only runs on that rare
/// `<select>` click, never on regular clicks.
async fn iframe_offset(cdp: &Cdp, session: &str, frame_id: &str) -> (f64, f64) {
  let Ok(tree) = cdp.call("Page.getFrameTree", json!({}), Some(session)).await else {
    return (0.0, 0.0);
  };
  let mut chain = Vec::new();
  if !find_frame_chain(&tree["frameTree"], frame_id, &mut chain) || chain.len() <= 1 {
    return (0.0, 0.0);
  }
  let (mut ox, mut oy) = (0.0, 0.0);
  // Skip root frame (`chain[0]`); sum each nested iframe owner's content offset.
  for child_frame in chain.into_iter().skip(1) {
    let Ok(owner) = cdp
      .call("DOM.getFrameOwner", json!({ "frameId": child_frame }), Some(session))
      .await
    else {
      break;
    };
    let Some(backend_node_id) = owner["backendNodeId"].as_i64() else {
      break;
    };
    let Ok(resolved) = cdp
      .call(
        "DOM.resolveNode",
        json!({ "backendNodeId": backend_node_id }),
        Some(session),
      )
      .await
    else {
      break;
    };
    let Some(object_id) = resolved["object"]["objectId"].as_str() else {
      break;
    };
    if let Ok(offset) = cdp
      .call(
        "Runtime.callFunctionOn",
        json!({ "objectId": object_id, "functionDeclaration": FRAME_OFFSET_FN, "returnByValue": true }),
        Some(session),
      )
      .await
    {
      ox += offset["result"]["value"]["x"].as_f64().unwrap_or(0.0);
      oy += offset["result"]["value"]["y"].as_f64().unwrap_or(0.0);
    }
  }
  (ox, oy)
}

fn find_frame_chain(node: &Value, target_frame: &str, path: &mut Vec<String>) -> bool {
  let Some(id) = node["frame"]["id"].as_str() else {
    return false;
  };
  path.push(id.to_owned());
  if id == target_frame {
    return true;
  }
  for child in node["childFrames"].as_array().into_iter().flatten() {
    if find_frame_chain(child, target_frame, path) {
      return true;
    }
  }
  path.pop();
  false
}

/// Tells viewers the tabs, when they or the one shown changed.
fn report(pages: &watch::Sender<PageList>, tabs: &Tabs, watched: &Mutex<Watched>) {
  let list = tabs.list(watched.lock().target.as_deref());
  pages.send_if_modified(|current| {
    let changed = *current != list;
    if changed {
      *current = list;
    }
    changed
  });
}
/// Gives the session's own page its viewport and emulation, on a `DevTools`
/// session kept for as long as the page lives: an override ends with the
/// session that set it, and the watching one moves from page to page.
/// Sizes the new page to `viewport` and sends it to `url`.
async fn prepare(cdp: &Cdp, target: &str, url: Option<&str>, viewport: Option<Viewport>) -> anyhow::Result<()> {
  let emulation = cdp.emulation.lock().clone();
  if url.is_none() && viewport.is_none() && !emulation.has_any() && cdp.extra_headers.is_empty() {
    return Ok(());
  }
  let attached = cdp
    .call(
      "Target.attachToTarget",
      json!({ "targetId": target, "flatten": true }),
      None,
    )
    .await?;
  let session = attached["sessionId"]
    .as_str()
    .ok_or_else(|| anyhow::anyhow!("the browser did not attach to the page"))?;
  apply_extra_headers(cdp, session).await;
  if emulation.has_any() {
    apply_emulation_full(cdp, session, &emulation, None).await;
  } else if let Some(viewport) = viewport {
    cdp
      .call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": viewport.width, "height": viewport.height, "deviceScaleFactor": 1, "mobile": false }),
        Some(session),
      )
      .await?;
  }
  if let Some(url) = url {
    // A page that does not load is the person's to see, not a failure of
    // the session.
    let navigated = cdp.call("Page.navigate", json!({ "url": url }), Some(session)).await?;
    if let Some(error) = navigated["errorText"].as_str() {
      tracing::debug!(%url, %error, "the session's first page did not load");
    }
  }
  Ok(())
}

async fn navigate(cdp: &Cdp, watched: &Mutex<Watched>, url: &str) -> anyhow::Result<()> {
  let session = watched
    .lock()
    .session
    .clone()
    .ok_or_else(|| anyhow::anyhow!("there is no page to navigate yet"))?;
  let result = cdp.call("Page.navigate", json!({ "url": url }), Some(&session)).await?;
  if let Some(error) = result["errorText"].as_str().filter(|text| !text.is_empty()) {
    anyhow::bail!("could not navigate to {url}: {error}");
  }
  Ok(())
}

async fn history_step(cdp: &Cdp, watched: &Mutex<Watched>, delta: isize) -> anyhow::Result<()> {
  let session = watched
    .lock()
    .session
    .clone()
    .ok_or_else(|| anyhow::anyhow!("there is no page to navigate yet"))?;
  let history = cdp.call("Page.getNavigationHistory", json!({}), Some(&session)).await?;
  let current = history["currentIndex"]
    .as_i64()
    .and_then(|value| isize::try_from(value).ok())
    .unwrap_or(0);
  let Some(entries) = history["entries"].as_array() else {
    return Ok(());
  };
  let Some(target) = current.checked_add(delta).and_then(|index| usize::try_from(index).ok()) else {
    return Ok(());
  };
  let Some(entry_id) = entries.get(target).and_then(|entry| entry["id"].as_i64()) else {
    return Ok(());
  };
  cdp
    .call(
      "Page.navigateToHistoryEntry",
      json!({ "entryId": entry_id }),
      Some(&session),
    )
    .await?;
  Ok(())
}

async fn reload(cdp: &Cdp, watched: &Mutex<Watched>) -> anyhow::Result<()> {
  let session = watched
    .lock()
    .session
    .clone()
    .ok_or_else(|| anyhow::anyhow!("there is no page to reload yet"))?;
  cdp.call("Page.reload", json!({}), Some(&session)).await?;
  Ok(())
}

async fn new_tab(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  touching: &AtomicBool,
  tabs: &mut Tabs,
  url: Option<&str>,
) -> anyhow::Result<()> {
  let mut params = json!({ "url": "about:blank" });
  if let Some(ctx) = tabs.own.as_deref().filter(|ctx| !ctx.is_empty()) {
    params["browserContextId"] = json!(ctx);
  }
  let created = cdp.call("Target.createTarget", params, None).await?;
  let target = created["targetId"]
    .as_str()
    .ok_or_else(|| anyhow::anyhow!("the browser did not create a new tab"))?
    .to_owned();
  let context = tabs.own.clone().unwrap_or_default();
  tabs.add(
    &target,
    &json!({ "url": url.unwrap_or("about:blank"), "browserContextId": context }),
  );
  let own = tabs.own(&target);
  let session = attach(cdp, &target, own, tabs.own.as_deref()).await;
  if let Some(tab) = tabs.get_mut(&target) {
    tab.session.clone_from(&session);
  }
  tabs.choose(&target);
  follow(cdp, watched, touching, tabs, &target).await;
  if let (Some(url), Some(session)) = (url, session.as_deref()) {
    let navigated = cdp.call("Page.navigate", json!({ "url": url }), Some(session)).await?;
    if let Some(error) = navigated["errorText"].as_str().filter(|text| !text.is_empty()) {
      anyhow::bail!("could not navigate new tab to {url}: {error}");
    }
  }
  Ok(())
}

async fn close_page(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  touching: &AtomicBool,
  tabs: &mut Tabs,
  page: &str,
) -> anyhow::Result<()> {
  if tabs.open.len() <= 1 {
    anyhow::bail!("Cannot close the last remaining tab");
  }
  let Some(index) = tabs.open.iter().position(|tab| tab.target == page) else {
    anyhow::bail!("no open tab matches {page}");
  };
  let next_target = if index > 0 {
    tabs.open[index - 1].target.clone()
  } else {
    tabs.open[index + 1].target.clone()
  };
  let closed = cdp
    .call("Target.closeTarget", json!({ "targetId": page }), None)
    .await?;
  if closed["success"].as_bool() == Some(false) {
    anyhow::bail!("could not close tab");
  }
  tabs.remove(page);
  let was_watched = watched.lock().target.as_deref() == Some(page);
  if was_watched {
    *watched.lock() = Watched::default();
    tabs.choose(&next_target);
    follow(cdp, watched, touching, tabs, &next_target).await;
  }
  Ok(())
}

async fn call_emulation(
  cdp: &Cdp,
  session: &str,
  method: &str,
  params: Value,
  label: &str,
  warnings: &mut Vec<String>,
) {
  if let Err(error) = cdp.call(method, params, Some(session)).await {
    warnings.push(format!("{label}: {error}"));
  }
}

async fn apply_patch_to_session(
  cdp: &Cdp,
  session: &str,
  patch: &SetEmulation,
  next: &AppliedEmulation,
  warnings: &mut Vec<String>,
) {
  apply_device_patch(cdp, session, patch, next, warnings).await;
  apply_env_patch(cdp, session, patch, warnings).await;
}

async fn apply_device_patch(
  cdp: &Cdp,
  session: &str,
  patch: &SetEmulation,
  next: &AppliedEmulation,
  warnings: &mut Vec<String>,
) {
  if (patch.viewport.is_some() || patch.screen.is_some())
    && let Some(viewport) = next.viewport
  {
    let (scale_factor, mobile) = next.screen.map_or((1.0, false), |s| (s.scale_factor, s.mobile));
    let params = json!({
      "width": viewport.width,
      "height": viewport.height,
      "deviceScaleFactor": scale_factor,
      "mobile": mobile,
    });
    call_emulation(
      cdp,
      session,
      "Emulation.setDeviceMetricsOverride",
      params,
      "viewport",
      warnings,
    )
    .await;
  }
  if let Some(screen) = patch.screen {
    let params = if screen.touch {
      json!({ "enabled": true, "maxTouchPoints": 5 })
    } else {
      json!({ "enabled": false })
    };
    call_emulation(
      cdp,
      session,
      "Emulation.setTouchEmulationEnabled",
      params,
      "touch",
      warnings,
    )
    .await;
  }
  if patch.user_agent.is_some() {
    let mut params = json!({ "userAgent": next.user_agent.as_deref().unwrap_or("") });
    if let Some(locale) = &next.locale {
      params["acceptLanguage"] = json!(locale);
    }
    call_emulation(
      cdp,
      session,
      "Emulation.setUserAgentOverride",
      params,
      "user agent",
      warnings,
    )
    .await;
  }
}

async fn apply_env_patch(cdp: &Cdp, session: &str, patch: &SetEmulation, warnings: &mut Vec<String>) {
  if let Some(scheme) = patch.color_scheme {
    let params = json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme.as_str() }] });
    call_emulation(
      cdp,
      session,
      "Emulation.setEmulatedMedia",
      params,
      "color scheme",
      warnings,
    )
    .await;
  }
  if patch.clear_geolocation {
    call_emulation(
      cdp,
      session,
      "Emulation.clearGeolocationOverride",
      json!({}),
      "geolocation",
      warnings,
    )
    .await;
  } else if let Some(geo) = patch.geolocation {
    let params = json!({
      "latitude": geo.latitude,
      "longitude": geo.longitude,
      "accuracy": geo.accuracy.unwrap_or(100.0),
    });
    call_emulation(
      cdp,
      session,
      "Emulation.setGeolocationOverride",
      params,
      "geolocation",
      warnings,
    )
    .await;
  }
  if let Some(locale) = &patch.locale {
    call_emulation(
      cdp,
      session,
      "Emulation.setLocaleOverride",
      json!({ "locale": locale }),
      "locale",
      warnings,
    )
    .await;
  }
  if let Some(timezone) = &patch.timezone {
    let params = json!({ "timezoneId": timezone });
    call_emulation(
      cdp,
      session,
      "Emulation.setTimezoneOverride",
      params,
      "timezone",
      warnings,
    )
    .await;
  }
}

async fn set_emulation(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  tabs: &Tabs,
  patch: &SetEmulation,
) -> anyhow::Result<(EmulationState, Option<String>)> {
  let watched_session = watched.lock().session.clone();
  let mut next = cdp.emulation.lock().clone();
  next.apply_patch(patch);
  if patch.screen.is_some()
    && next.viewport.is_none()
    && let Some(session) = watched_session.as_deref()
  {
    next.viewport = layout_viewport(cdp, session).await;
  }
  // Collect all attached sessions to update: own tabs plus the watched tab if different.
  let mut sessions: Vec<String> = tabs
    .open
    .iter()
    .filter(|tab| tabs.own(&tab.target))
    .filter_map(|tab| tab.session.clone())
    .collect();
  if let Some(session) = &watched_session
    && !sessions.contains(session)
  {
    sessions.push(session.clone());
  }
  let mut warnings = Vec::new();
  if patch.geolocation.is_some() {
    let mut grant = json!({ "permissions": ["geolocation"] });
    if let Some(ctx) = tabs.own.as_deref().filter(|ctx| !ctx.is_empty()) {
      grant["browserContextId"] = json!(ctx);
    }
    if let Err(error) = cdp.call("Browser.grantPermissions", grant, None).await {
      tracing::debug!(error = %format!("{error:#}"), "could not grant geolocation permission");
    }
  }
  for session in &sessions {
    apply_patch_to_session(cdp, session, patch, &next, &mut warnings).await;
  }
  *cdp.emulation.lock() = next.clone();
  if let Some(session) = watched_session {
    let metrics_changed = patch.viewport.is_some() || patch.screen.is_some();
    let new_viewport = if metrics_changed {
      next.viewport.or(layout_viewport(cdp, &session).await)
    } else {
      None
    };
    {
      let mut state = watched.lock();
      if state.session.as_deref() == Some(session.as_str()) {
        if let Some(vp) = new_viewport {
          state.viewport = Some(vp);
        }
        if let Some(screen) = next.screen {
          state.touch = screen.touch;
        }
      }
    }
    if metrics_changed && cdp.screen.lock().casts() {
      let _ = cdp.call("Page.stopScreencast", json!({}), Some(&session)).await;
      let page = watched.lock().viewport;
      start_screencast(cdp, &session, page).await;
    }
  }
  let notice = (!warnings.is_empty()).then(|| format!("emulation warning: {}", warnings.join("; ")));
  Ok((next.to_state(), notice))
}

/// The page's layout viewport, in CSS pixels.
async fn layout_viewport(cdp: &Cdp, session: &str) -> Option<Viewport> {
  let metrics = cdp.call("Page.getLayoutMetrics", json!({}), Some(session)).await.ok()?;
  let layout = &metrics["cssLayoutViewport"];
  let size = |name: &str| layout[name].as_u64().and_then(|value| u32::try_from(value).ok());
  Some(Viewport {
    width: size("clientWidth")?,
    height: size("clientHeight")?,
  })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_px(value: f64) -> u32 {
  if value.is_finite() && value >= 0.0 {
    value.round().min(f64::from(u32::MAX)) as u32
  } else {
    0
  }
}

/// Sends a `Page.screencastFrameAck` over the high-priority Ack channel
/// without ever dropping it.
fn send_ack_now(acks: &mpsc::Sender<Message>, msg: Message) {
  if let Err(mpsc::error::TrySendError::Full(msg)) = acks.try_send(msg) {
    let acks = acks.clone();
    tokio::spawn(async move {
      let _ = acks.send(msg).await;
    });
  }
}

/// Decodes a screencast frame via borrowed JSON directly into a single
/// `BytesMut` with the 9-byte tagged frame header reserved, passes a zero-copy
/// `.slice(9..)` to `tap`, updates `frames`, and paces `Page.screencastFrameAck`
/// so Chromium never burns CPU encoding frames faster than the uplink drains.
fn frame_fast(
  event: &ScreencastFrameEvent<'_>,
  watched: &Mutex<Watched>,
  frames: &watch::Sender<Option<Bytes>>,
  acks: &mpsc::Sender<Message>,
  pacer: &Arc<FramePacer>,
  tap: Option<&super::evidence::FrameTap>,
  screen: Screen,
) {
  #[derive(Serialize)]
  struct AckParams {
    #[serde(rename = "sessionId")]
    session_id: i64,
  }
  #[derive(Serialize)]
  struct Ack<'a> {
    id: u64,
    method: &'static str,
    params: AckParams,
    #[serde(rename = "sessionId")]
    session_id: &'a str,
  }
  let Some(session) = event.session_id.as_deref() else {
    return;
  };
  let ack_msg = serde_json::to_string(&Ack {
    id: 0,
    method: "Page.screencastFrameAck",
    params: AckParams {
      session_id: event.params.session_id,
    },
    session_id: session,
  })
  .ok()
  .map(|text| Message::Text(text.into()));

  let watched_viewport = {
    let mut guard = watched.lock();
    if guard.session.as_deref() != Some(session) {
      if let Some(msg) = ack_msg {
        send_ack_now(acks, msg);
      }
      return;
    }
    guard.shown = true;
    guard.viewport
  };

  // Nobody watching and replay disabled: skip base64 decoding completely.
  if !screen.watched() && tap.is_none() {
    if let Some(msg) = ack_msg {
      send_ack_now(acks, msg);
    }
    return;
  }

  let viewport = watched_viewport.unwrap_or(Viewport {
    width: whole_px(event.params.metadata.device_width),
    height: whole_px(event.params.metadata.device_height),
  });

  let header_len = 1 + FRAME_HEADER;
  let data = event.params.data.as_bytes();
  let est = base64::decoded_len_estimate(data.len());
  let mut buf = BytesMut::with_capacity(header_len + est);
  buf.put_u8(FRAME_TAG);
  buf.put_u32(viewport.width);
  buf.put_u32(viewport.height);
  buf.resize(header_len + est, 0);
  let Ok(written) = base64::engine::general_purpose::STANDARD.decode_slice(data, &mut buf[header_len..]) else {
    if let Some(msg) = ack_msg {
      send_ack_now(acks, msg);
    }
    return;
  };
  buf.truncate(header_len + written);
  let tagged = buf.freeze();

  if let Some(tap) = tap {
    tap(viewport, tagged.slice(header_len..));
  }

  if screen.watched() {
    let in_flight = pacer.on_produced();
    frames.send_replace(Some(tagged));
    if let Some(msg) = ack_msg {
      if in_flight <= 1 {
        send_ack_now(acks, msg);
      } else {
        // Uplink is backpressured: defer the Ack until `upload()` drains a
        // frame or the 50 ms safety bound expires so screencast never stalls.
        let acks = acks.clone();
        let pacer = pacer.clone();
        tokio::spawn(async move {
          let deadline = tokio::time::Instant::now() + ACK_PACING_TIMEOUT;
          loop {
            let notified = pacer.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if pacer.in_flight() <= 1 {
              break;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
              break;
            }
          }
          let _ = acks.send(msg).await;
        });
      }
    }
  } else if let Some(msg) = ack_msg {
    send_ack_now(acks, msg);
  }
}

/// Screenshots the watched page into the replay and the live view, as its
/// next screencast frame would have been.
async fn capture(cdp: &Cdp, watched: &Mutex<Watched>, tap: &super::evidence::FrameTap) {
  let (session, viewport) = {
    let watched = watched.lock();
    (watched.session.clone(), watched.viewport)
  };
  let Some(session) = session else {
    return;
  };
  let shot = cdp
    .call(
      "Page.captureScreenshot",
      json!({ "format": "jpeg", "quality": SCREENCAST_QUALITY }),
      Some(&session),
    )
    .await;
  let jpeg = match shot {
    Ok(shot) => shot["data"]
      .as_str()
      .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok()),
    Err(error) => {
      tracing::debug!(error = %format!("{error:#}"), "could not capture the watched page");
      None
    },
  };
  let viewport = match viewport {
    Some(viewport) => Some(viewport),
    None => layout_viewport(cdp, &session).await,
  };
  if let (Some(jpeg), Some(viewport)) = (jpeg, viewport) {
    let jpeg_bytes = Bytes::from(jpeg);
    tap(viewport, jpeg_bytes.clone());
    if cdp.screen.lock().watched() {
      cdp
        .frames
        .send_replace(Some(Bytes::from(encode_tagged_frame(viewport, &jpeg_bytes))));
    }
  }
}

/// Moves the screencast to `target`, on the watcher's own session there.
async fn follow(cdp: &Cdp, watched: &Mutex<Watched>, touching: &AtomicBool, tabs: &mut Tabs, target: &str) {
  let previous = {
    let watched = watched.lock();
    if watched.target.as_deref() == Some(target) {
      return;
    }
    watched.session.clone()
  };
  // A viewer joining now waits for the new page rather than seeing the old.
  cdp.frames.send_replace(None);
  touching.store(false, Ordering::Relaxed);
  let casting = cdp.screen.lock().casts();
  if let Some(session) = previous
    && casting
  {
    let _ = cdp.call("Page.stopScreencast", json!({}), Some(&session)).await;
  }
  let own = tabs.own(target);
  let mut session = tabs.get(target).and_then(|tab| tab.session.clone());
  if session.is_none() {
    session = attach(cdp, target, own, tabs.own.as_deref()).await;
    if let Some(tab) = tabs.get_mut(target) {
      tab.session.clone_from(&session);
    }
  }
  let viewport = match &session {
    Some(session) => layout_viewport(cdp, session).await,
    None => None,
  };
  let touch = own && cdp.emulation.lock().screen.is_some_and(|screen| screen.touch);
  *watched.lock() = Watched {
    target: session.as_ref().map(|_| target.to_owned()),
    session: session.clone(),
    viewport,
    shown: false,
    touch,
  };
  if let Some(session) = session {
    start_screencast(cdp, &session, viewport).await;
  }
}
async fn start_screencast(cdp: &Cdp, session: &str, page: Option<Viewport>) {
  let Some(params) = cdp.screen.lock().screencast(page) else {
    return;
  };
  if let Err(error) = cdp.call("Page.startScreencast", params, Some(session)).await {
    tracing::debug!(error = %format!("{error:#}"), "could not screencast a page");
  }
}

/// Restarts the screencast at the viewers' new size. One that starts being
/// watched restarts too, since the browser sends a frame as a screencast
/// starts and an unchanged page sends none after.
async fn resize(cdp: &Cdp, watched: &Mutex<Watched>, view: (u32, u32)) {
  let (before, after) = {
    let mut screen = cdp.screen.lock();
    let before = *screen;
    screen.view = view;
    (before, *screen)
  };
  let started = after.watched() && !before.watched();
  let (session, page) = {
    let watched = watched.lock();
    (watched.session.clone(), watched.viewport)
  };
  if before.screencast(page) == after.screencast(page) && !started {
    return;
  }
  if !after.watched() {
    cdp.frames.send_replace(None);
  }
  let Some(session) = session else {
    return;
  };
  if before.casts() {
    let _ = cdp.call("Page.stopScreencast", json!({}), Some(&session)).await;
  }
  start_screencast(cdp, &session, page).await;
}

#[allow(clippy::too_many_arguments)]
async fn on_binding_called(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  touching: &AtomicBool,
  tabs: &mut Tabs,
  picking: &mut Option<Picking>,
  contexts: &FxHashMap<(String, i64), String>,
  emit: &EventSink,
  asserting: &AtomicBool,
  event: &Value,
) {
  let params = &event["params"];
  let Some(session) = event["sessionId"].as_str() else {
    return;
  };
  let Some(target) = tabs.by_session(session).map(str::to_owned) else {
    return;
  };
  let payload = params["payload"].as_str().unwrap_or_default();
  if let Some(title) = payload.strip_prefix("title:") {
    if let Some(tab) = tabs.get_mut(&target) {
      tab.title = title.chars().take(MAX_TITLE).collect();
    }
  } else if let Some(raw_picker) = payload.strip_prefix("picker:") {
    if asserting.load(Ordering::Relaxed) {
      return;
    }
    if watched.lock().session.as_deref() != Some(session) {
      return;
    }
    let (Ok(mut parsed), Some(context_id)) = (
      serde_json::from_str::<PickerPayload>(raw_picker),
      params["executionContextId"].as_i64(),
    ) else {
      return;
    };
    if parsed.cross_origin_frame
      && let Some(frame_id) = contexts.get(&(session.to_owned(), context_id)).cloned()
    {
      let (ox, oy) = iframe_offset(cdp, session, &frame_id).await;
      parsed.x += ox;
      parsed.y += oy;
    }
    *picking = Some(Picking {
      session: session.to_owned(),
      context_id,
    });
    emit(RunnerEvent::Picker(Picker {
      options: parsed.options,
      x: parsed.x,
      y: parsed.y,
      width: parsed.width,
      height: parsed.height,
    }));
  } else if let Some(at) = payload.strip_prefix("input:").and_then(|at| at.parse::<f64>().ok())
    && tabs.after_choice(at)
    && tabs.used(&target)
  {
    follow(cdp, watched, touching, tabs, &target).await;
  }
}

/// Follows the tab in use as tabs come, go and are used: the one opened,
/// navigated or given input last, by anyone. Headless Chromium tells
/// nobody when a client brings a tab to the front, so use is what shows.
#[allow(clippy::too_many_arguments)]
async fn on_event(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  touching: &AtomicBool,
  tabs: &mut Tabs,
  picking: &mut Option<Picking>,
  contexts: &mut FxHashMap<(String, i64), String>,
  emit: &EventSink,
  asserting: &AtomicBool,
  event: &Value,
) {
  let params = &event["params"];
  let info = &params["targetInfo"];
  match event["method"].as_str() {
    Some("Runtime.executionContextCreated") => {
      if let (Some(session), Some(context_id), Some(frame_id)) = (
        event["sessionId"].as_str(),
        params["context"]["id"].as_i64(),
        params["context"]["auxData"]["frameId"].as_str(),
      ) {
        contexts.insert((session.to_owned(), context_id), frame_id.to_owned());
      }
    },
    Some("Runtime.executionContextDestroyed") => {
      if let (Some(session), Some(context_id)) = (event["sessionId"].as_str(), params["executionContextId"].as_i64()) {
        contexts.remove(&(session.to_owned(), context_id));
      }
    },
    Some("Runtime.executionContextsCleared") => {
      if let Some(session) = event["sessionId"].as_str() {
        contexts.retain(|(s, _), _| s != session);
      }
    },
    Some("Runtime.bindingCalled") if params["name"] == ACTIVITY_BINDING => {
      on_binding_called(cdp, watched, touching, tabs, picking, contexts, emit, asserting, event).await;
    },
    // A document written over the one there (`document.open`, a client's
    // `setContent`) erases the window's listeners and makes no new world
    // for the script to run in again, so it is run again here.
    Some("Page.documentOpened") if params["frame"]["parentId"].is_null() => {
      if let (Some(session), Some(frame)) = (event["sessionId"].as_str(), params["frame"]["id"].as_str()) {
        listen_again(cdp, session, frame).await;
      }
    },
    Some("Target.targetCreated") if info["type"] == "page" => {
      // Discovery announces the pages there already were, which are known.
      let Some(target) = info["targetId"].as_str() else {
        return;
      };
      if tabs.get(target).is_some() {
        return;
      }
      tabs.add(target, info);
      let own = tabs.own(target);
      let session = attach(cdp, target, own, tabs.own.as_deref()).await;
      if let Some(tab) = tabs.get_mut(target) {
        tab.session = session;
      }
      follow(cdp, watched, touching, tabs, target).await;
    },
    Some("Target.targetInfoChanged") if info["type"] == "page" => {
      let (Some(target), Some(url)) = (info["targetId"].as_str(), info["url"].as_str()) else {
        return;
      };
      let Some(tab) = tabs.get_mut(target) else {
        return;
      };
      let navigated = tab.url != url && !is_blank(url);
      url.clone_into(&mut tab.url);
      if navigated && tabs.used(target) {
        follow(cdp, watched, touching, tabs, target).await;
      }
    },
    Some("Target.targetDestroyed") => {
      let gone = params["targetId"].as_str().unwrap_or_default();
      tabs.remove(gone);
      // Watching nothing too: the page may have gone while being followed.
      let lost = watched.lock().target.as_deref().is_none_or(|watching| watching == gone);
      if lost {
        *watched.lock() = Watched::default();
        if let Some(latest) = tabs.latest() {
          follow(cdp, watched, touching, tabs, &latest).await;
        }
      }
    },
    Some("Target.detachedFromTarget") => {
      let Some(session) = params["sessionId"].as_str() else {
        return;
      };
      contexts.retain(|(s, _), _| s != session);
      if picking.as_ref().is_some_and(|p| p.session == session) {
        *picking = None;
      }
      if let Some(target) = tabs.by_session(session).map(str::to_owned)
        && let Some(tab) = tabs.get_mut(&target)
      {
        tab.session = None;
      }
      let watching = watched.lock().session.as_deref() == Some(session);
      if watching {
        *watched.lock() = Watched::default();
        if let Some(latest) = tabs.latest() {
          follow(cdp, watched, touching, tabs, &latest).await;
        }
      }
    },
    _ => {},
  }
}

const fn button(button: MouseButton) -> &'static str {
  match button {
    MouseButton::Left => "left",
    MouseButton::Right => "right",
    MouseButton::Middle => "middle",
  }
}

/// A viewer on a non-US layout sends single printable characters (e.g. `é`)
/// that the US physical key table does not carry; match `ferridriver-session`
/// by inserting them as text on `KeyDown` and ignoring their `KeyUp`.
fn typed_without_a_key(key: &str) -> bool {
  key.chars().count() == 1 && ferridriver_types::keyboard::describe(key, false).is_none()
}

/// A key's `Input.dispatchKeyEvent`, as the keyboard's state makes it: the
/// held modifiers, the key's code and location, its text unless a modifier
/// other than Shift is held, and on macOS the editing command a shortcut
/// stands for, which the browser does not carry out from the keys alone.
fn key_event(stroke: &KeyStroke, up: bool, mac: bool) -> Value {
  let key = &stroke.description;
  let kind = match (up, key.text.is_empty()) {
    (true, _) => "keyUp",
    (false, false) => "keyDown",
    (false, true) => "rawKeyDown",
  };
  let mut params = json!({ "type": kind, "modifiers": stroke.modifiers, "key": key.key, "code": key.code,
                           "windowsVirtualKeyCode": key.key_code_without_location, "location": key.location,
                           "isKeypad": key.is_keypad() });
  if !up {
    params["autoRepeat"] = json!(stroke.auto_repeat);
    if !key.text.is_empty() {
      params["text"] = json!(key.text);
      params["unmodifiedText"] = json!(key.text);
    }
    if mac {
      params["commands"] = json!(mac_editing_commands(key.code, stroke.modifiers));
    }
  }
  params
}

/// Builds the CDP `(method, params)` for one pointer or keyboard command,
/// returning `Ok(None)` when the command is a no-op (e.g. hover on a touch
/// screen or `KeyUp` for a `typed_without_a_key` character).
fn build_input_call(
  command: &RecorderCommand,
  touch: bool,
  keyboard: &mut Keyboard,
  touching: &AtomicBool,
  mac: bool,
) -> anyhow::Result<Option<(&'static str, Value)>> {
  if touch {
    match command {
      RecorderCommand::MouseDown {
        x,
        y,
        button: MouseButton::Left,
        ..
      } => {
        touching.store(true, Ordering::Relaxed);
        return Ok(Some((
          "Input.dispatchTouchEvent",
          json!({ "type": "touchStart", "touchPoints": [{ "x": x, "y": y }], "modifiers": keyboard.modifiers() }),
        )));
      },
      RecorderCommand::MouseMove { x, y } if touching.load(Ordering::Relaxed) => {
        return Ok(Some((
          "Input.dispatchTouchEvent",
          json!({ "type": "touchMove", "touchPoints": [{ "x": x, "y": y }], "modifiers": keyboard.modifiers() }),
        )));
      },
      RecorderCommand::MouseMove { .. } => return Ok(None),
      RecorderCommand::MouseUp {
        button: MouseButton::Left,
        ..
      } => {
        touching.store(false, Ordering::Relaxed);
        return Ok(Some((
          "Input.dispatchTouchEvent",
          json!({ "type": "touchEnd", "touchPoints": [], "modifiers": keyboard.modifiers() }),
        )));
      },
      _ => {},
    }
  }
  let modifiers = keyboard.modifiers();
  let call = match command {
    RecorderCommand::MouseMove { x, y } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none", "modifiers": modifiers }),
    ),
    RecorderCommand::MouseDown {
      x,
      y,
      button: pressed,
      click_count,
    } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mousePressed", "x": x, "y": y, "button": button(*pressed), "clickCount": click_count,
              "modifiers": modifiers }),
    ),
    RecorderCommand::MouseUp {
      x,
      y,
      button: released,
      click_count,
    } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseReleased", "x": x, "y": y, "button": button(*released), "clickCount": click_count,
              "modifiers": modifiers }),
    ),
    RecorderCommand::MouseWheel { x, y, delta_x, delta_y } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": delta_x, "deltaY": delta_y, "modifiers": modifiers }),
    ),
    RecorderCommand::KeyDown { key } if typed_without_a_key(key) => ("Input.insertText", json!({ "text": key })),
    RecorderCommand::KeyUp { key } if typed_without_a_key(key) => return Ok(None),
    RecorderCommand::KeyDown { key } => (
      "Input.dispatchKeyEvent",
      key_event(&keyboard.down(key, mac)?, false, mac),
    ),
    RecorderCommand::KeyUp { key } => ("Input.dispatchKeyEvent", key_event(&keyboard.up(key, mac)?, true, mac)),
    RecorderCommand::InsertText { text } => ("Input.insertText", json!({ "text": text })),
    RecorderCommand::Mode { .. }
    | RecorderCommand::Assert { .. }
    | RecorderCommand::Stop
    | RecorderCommand::Cancel
    | RecorderCommand::Extend { .. }
    | RecorderCommand::SaveState { .. }
    | RecorderCommand::FillSecret { .. }
    | RecorderCommand::View { .. }
    | RecorderCommand::SelectPage { .. }
    | RecorderCommand::ClosePage { .. }
    | RecorderCommand::Pick { .. }
    | RecorderCommand::TreatAsSecret { .. }
    | RecorderCommand::Navigate { .. }
    | RecorderCommand::GoBack
    | RecorderCommand::GoForward
    | RecorderCommand::Reload
    | RecorderCommand::NewTab { .. }
    | RecorderCommand::SetEmulation(_)
    | RecorderCommand::SetTunnel { .. }
    | RecorderCommand::Ping { .. } => return Ok(None),
  };
  Ok(Some(call))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn input_from_before_a_tab_was_chosen_does_not_take_the_view_back() {
    let mut tabs = Tabs::default();
    for target in ["shop", "help"] {
      tabs.add(target, &json!({ "url": format!("http://shop.test/{target}") }));
    }
    let help_clicked = now_ms();
    std::thread::sleep(Duration::from_millis(5));
    assert!(tabs.choose("shop"));
    assert!(
      !tabs.after_choice(help_clicked),
      "a click on help reported after shop was chosen"
    );
    assert_eq!(tabs.latest().as_deref(), Some("shop"));
    assert!(tabs.after_choice(now_ms()), "input after the choice");
  }

  #[test]
  fn the_screencast_fits_the_largest_viewer_and_stops_when_nothing_needs_it() {
    let phone = Some(Viewport {
      width: 393,
      height: 659,
    });
    let screen = |view, replay| Screen { view, replay }.screencast(phone);
    let fitted = screen((794, 446), false).unwrap();
    assert_eq!(
      (
        fitted["maxWidth"].as_u64(),
        fitted["maxHeight"].as_u64(),
        fitted["quality"].as_u64()
      ),
      (Some(794), Some(446), Some(u64::from(SCREENCAST_QUALITY)))
    );
    // Retina / oversized viewports are capped to 1920x1080.
    let retina = screen((3840, 2160), false).unwrap();
    assert_eq!(
      (retina["maxWidth"].as_u64(), retina["maxHeight"].as_u64()),
      (Some(1920), Some(1080))
    );
    let replay_only = screen((0, 0), true).unwrap();
    assert_eq!(
      (replay_only["maxWidth"].as_u64(), replay_only["maxHeight"].as_u64()),
      (Some(393), Some(659)),
      "the replay alone keeps the page at its CSS size, not its device pixels"
    );
    assert_eq!(screen((0, 0), false), None, "no viewer and no replay needs no frames");
  }

  #[test]
  fn frames_of_the_watched_page_are_kept_and_acknowledged() {
    let (frames, mut seen) = watch::channel(None);
    let (acks, mut sent) = mpsc::channel(8);
    let pacer = Arc::new(FramePacer::default());
    let watched = Mutex::new(Watched {
      target: Some("page-1".into()),
      session: Some("session-1".into()),
      viewport: None,
      shown: false,
      touch: false,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8jpeg");
    let event_json = |session: &str| {
      json!({ "method": "Page.screencastFrame", "sessionId": session,
              "params": { "data": jpeg, "sessionId": 7, "metadata": { "deviceWidth": 800.0, "deviceHeight": 600.0 } } })
      .to_string()
    };
    let watching = Screen {
      view: (800, 600),
      replay: false,
    };
    let raw2 = event_json("session-2");
    let ev2: ScreencastFrameEvent<'_> = serde_json::from_str(&raw2).unwrap();
    frame_fast(&ev2, &watched, &frames, &acks, &pacer, None, watching);
    assert!(!seen.has_changed().unwrap(), "another page's frame is not shown");
    let ack: Value = match sent.try_recv().unwrap() {
      Message::Text(text) => serde_json::from_str(&text).unwrap(),
      other => panic!("{other:?}"),
    };
    assert_eq!(ack["method"], "Page.screencastFrameAck");
    assert_eq!(
      ack["params"]["sessionId"], 7,
      "every frame is acknowledged, shown or not"
    );
    let raw1 = event_json("session-1");
    let ev1: ScreencastFrameEvent<'_> = serde_json::from_str(&raw1).unwrap();
    frame_fast(
      &ev1,
      &watched,
      &frames,
      &acks,
      &pacer,
      None,
      Screen {
        view: (0, 0),
        replay: true,
      },
    );
    assert!(!seen.has_changed().unwrap(), "nobody watching, so nothing goes up");
    let _ = sent.try_recv().unwrap();
    frame_fast(&ev1, &watched, &frames, &acks, &pacer, None, watching);
    let tagged = seen.borrow_and_update().clone().unwrap();
    let Some(ferricheck_core::session::Binary::Frame(untagged)) = ferricheck_core::session::decode_binary(&tagged)
    else {
      panic!("a frame");
    };
    let (viewport, jpeg) = ferricheck_core::recording::decode_frame(untagged).unwrap();
    assert_eq!((viewport.width, viewport.height), (800, 600));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
    // First frame (`in_flight == 1`) is acked immediately.
    assert!(sent.try_recv().is_ok());
  }

  #[test]
  fn non_us_characters_fall_back_to_insert_text() {
    let mut keyboard = Keyboard::new();
    let touching = AtomicBool::new(false);
    let (method, params) = build_input_call(
      &RecorderCommand::KeyDown { key: "é".into() },
      false,
      &mut keyboard,
      &touching,
      false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(method, "Input.insertText");
    assert_eq!(params["text"], "é");
    assert!(
      build_input_call(
        &RecorderCommand::KeyUp { key: "é".into() },
        false,
        &mut keyboard,
        &touching,
        false,
      )
      .unwrap()
      .is_none()
    );
    let (method, _) = build_input_call(
      &RecorderCommand::KeyDown { key: "a".into() },
      false,
      &mut keyboard,
      &touching,
      false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(method, "Input.dispatchKeyEvent");
  }

  #[test]
  fn frame_pacer_tracks_in_flight_and_resets_cleanly() {
    let pacer = FramePacer::default();
    assert_eq!(pacer.on_produced(), 1);
    assert_eq!(pacer.on_produced(), 2);
    assert_eq!(pacer.in_flight(), 2);
    pacer.mark_sent(1);
    assert_eq!(pacer.in_flight(), 1);
    pacer.mark_sent(2);
    assert_eq!(pacer.in_flight(), 0);
    assert_eq!(pacer.on_produced(), 1);
    pacer.reset();
    assert_eq!(pacer.in_flight(), 0);
  }

  #[tokio::test]
  async fn clearing_user_agent_dispatches_empty_override() {
    let (writer, mut sent) = mpsc::channel(8);
    let pending: Pending = Arc::new(Mutex::new(FxHashMap::default()));
    let (frames, _) = watch::channel(None);
    let cdp = Cdp {
      writer,
      pending: pending.clone(),
      next: Arc::new(AtomicU64::new(1)),
      frames: Arc::new(frames),
      screen: Arc::new(Mutex::new(Screen {
        view: (800, 600),
        replay: false,
      })),
      emulation: Arc::new(Mutex::new(AppliedEmulation {
        user_agent: Some("CustomAgent/1.0".to_owned()),
        ..AppliedEmulation::default()
      })),
      extra_headers: Arc::new(Vec::new()),
    };
    let responder = tokio::spawn(async move {
      let mut calls = Vec::new();
      while let Some(Message::Text(text)) = sent.recv().await {
        let msg: Value = serde_json::from_str(&text).unwrap();
        let id = msg["id"].as_u64().unwrap();
        calls.push(msg);
        if let Some(tx) = pending.lock().remove(&id) {
          let _ = tx.send(Ok(json!({})));
        }
      }
      calls
    });

    let patch = SetEmulation {
      user_agent: Some(String::new()),
      ..SetEmulation::default()
    };
    let mut next = cdp.emulation.lock().clone();
    next.apply_patch(&patch);
    assert_eq!(next.user_agent, None);
    let mut warnings = Vec::new();
    apply_device_patch(&cdp, "s1", &patch, &next, &mut warnings).await;
    drop(cdp);

    let calls = responder.await.unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["method"], "Emulation.setUserAgentOverride");
    assert_eq!(calls[0]["params"]["userAgent"], "");
    assert!(warnings.is_empty(), "{warnings:?}");
  }

  #[tokio::test]
  async fn close_page_refuses_last_tab_and_switches_when_watched_tab_closes() {
    let (writer, mut sent) = mpsc::channel(16);
    let pending: Pending = Arc::new(Mutex::new(FxHashMap::default()));
    let (frames, _) = watch::channel(None);
    let cdp = Cdp {
      writer,
      pending: pending.clone(),
      next: Arc::new(AtomicU64::new(1)),
      frames: Arc::new(frames),
      screen: Arc::new(Mutex::new(Screen {
        view: (800, 600),
        replay: false,
      })),
      emulation: Arc::new(Mutex::new(AppliedEmulation::default())),
      extra_headers: Arc::new(Vec::new()),
    };
    let responder = tokio::spawn(async move {
      let mut calls = Vec::new();
      while let Some(Message::Text(text)) = sent.recv().await {
        let msg: Value = serde_json::from_str(&text).unwrap();
        let id = msg["id"].as_u64().unwrap();
        let method = msg["method"].as_str().unwrap_or_default().to_owned();
        calls.push(msg);
        let reply = match method.as_str() {
          "Target.closeTarget" => json!({ "success": true }),
          "Page.getLayoutMetrics" => json!({ "cssLayoutViewport": { "clientWidth": 800, "clientHeight": 600 } }),
          _ => json!({}),
        };
        if let Some(tx) = pending.lock().remove(&id) {
          let _ = tx.send(Ok(reply));
        }
      }
      calls
    });

    let mut tabs = Tabs::default();
    tabs.add("t1", &json!({ "url": "https://example.com/1", "title": "One" }));
    if let Some(tab) = tabs.get_mut("t1") {
      tab.session = Some("s1".into());
    }
    let watched = Mutex::new(Watched {
      target: Some("t1".into()),
      session: Some("s1".into()),
      viewport: None,
      shown: true,
      touch: false,
    });
    let touching = AtomicBool::new(false);

    // Refuses closing the last remaining tab.
    let err = close_page(&cdp, &watched, &touching, &mut tabs, "t1")
      .await
      .unwrap_err();
    assert_eq!(err.to_string(), "Cannot close the last remaining tab");
    assert_eq!(tabs.open.len(), 1);

    // Add a second tab, make it watched, then close it: switches back to t1.
    tabs.add("t2", &json!({ "url": "https://example.com/2", "title": "Two" }));
    if let Some(tab) = tabs.get_mut("t2") {
      tab.session = Some("s2".into());
    }
    *watched.lock() = Watched {
      target: Some("t2".into()),
      session: Some("s2".into()),
      viewport: None,
      shown: true,
      touch: false,
    };
    let (pages_tx, pages_rx) = watch::channel(PageList::default());
    close_page(&cdp, &watched, &touching, &mut tabs, "t2").await.unwrap();
    report(&pages_tx, &tabs, &watched);

    assert_eq!(tabs.open.len(), 1);
    assert_eq!(watched.lock().target.as_deref(), Some("t1"));
    let listed = pages_rx.borrow().clone();
    assert_eq!(listed.pages.len(), 1);
    assert_eq!(listed.pages[0].id, "t1");
    assert_eq!(listed.watched.as_deref(), Some("t1"));

    drop(cdp);
    let calls = responder.await.unwrap();
    assert!(
      calls
        .iter()
        .any(|c| c["method"] == "Target.closeTarget" && c["params"]["targetId"] == "t2"),
      "{calls:?}"
    );
  }

  #[tokio::test]
  async fn apply_extra_headers_enables_network_and_sets_headers() {
    let (writer, mut sent) = mpsc::channel(8);
    let pending: Pending = Arc::new(Mutex::new(FxHashMap::default()));
    let (frames, _) = watch::channel(None);
    let cdp = Cdp {
      writer,
      pending: pending.clone(),
      next: Arc::new(AtomicU64::new(1)),
      frames: Arc::new(frames),
      screen: Arc::new(Mutex::new(Screen {
        view: (800, 600),
        replay: false,
      })),
      emulation: Arc::new(Mutex::new(AppliedEmulation::default())),
      extra_headers: Arc::new(vec![
        ("X-WAF-Bypass".into(), "secret-token".into()),
        ("CF-Access-Client-Id".into(), "client-123".into()),
      ]),
    };
    let responder = tokio::spawn(async move {
      let mut calls = Vec::new();
      while let Some(Message::Text(text)) = sent.recv().await {
        let msg: Value = serde_json::from_str(&text).unwrap();
        let id = msg["id"].as_u64().unwrap();
        calls.push(msg);
        if let Some(tx) = pending.lock().remove(&id) {
          let _ = tx.send(Ok(json!({})));
        }
      }
      calls
    });

    apply_extra_headers(&cdp, "sess-1").await;
    drop(cdp);

    let calls = responder.await.unwrap();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0]["method"], "Network.enable");
    assert_eq!(calls[0]["sessionId"], "sess-1");
    assert_eq!(calls[1]["method"], "Network.setExtraHTTPHeaders");
    assert_eq!(calls[1]["sessionId"], "sess-1");
    assert_eq!(calls[1]["params"]["headers"]["X-WAF-Bypass"], "secret-token");
    assert_eq!(calls[1]["params"]["headers"]["CF-Access-Client-Id"], "client-123");
  }

  #[tokio::test]
  async fn picker_binding_is_suppressed_while_asserting() {
    let (writer, _sent) = mpsc::channel(8);
    let (frames, _) = watch::channel(None);
    let cdp = Cdp {
      writer,
      pending: Pending::default(),
      next: Arc::new(AtomicU64::new(1)),
      frames: Arc::new(frames),
      screen: Arc::new(Mutex::new(Screen {
        view: (800, 600),
        replay: false,
      })),
      emulation: Arc::new(Mutex::new(AppliedEmulation::default())),
      extra_headers: Arc::new(Vec::new()),
    };
    let mut tabs = Tabs::default();
    tabs.add("t1", &json!({ "url": "https://example.com/" }));
    if let Some(tab) = tabs.get_mut("t1") {
      tab.session = Some("s1".into());
    }
    let watched = Mutex::new(Watched {
      target: Some("t1".into()),
      session: Some("s1".into()),
      viewport: None,
      shown: true,
      touch: false,
    });
    let touching = AtomicBool::new(false);
    let contexts = FxHashMap::default();
    let emitted = Arc::new(Mutex::new(Vec::<RunnerEvent>::new()));
    let emit: EventSink = {
      let emitted = emitted.clone();
      Arc::new(move |event| emitted.lock().push(event))
    };
    let event = json!({
      "method": "Runtime.bindingCalled",
      "sessionId": "s1",
      "params": {
        "name": ACTIVITY_BINDING,
        "executionContextId": 42,
        "payload": "picker:{\"options\":[{\"label\":\"One\",\"selected\":true,\"disabled\":false}],\"x\":10,\"y\":20,\"width\":100,\"height\":30,\"crossOriginFrame\":false}"
      }
    });

    // While asserting is true, picker overlay must not open and picking stays None.
    let mut picking = None;
    let asserting = AtomicBool::new(true);
    on_binding_called(
      &cdp,
      &watched,
      &touching,
      &mut tabs,
      &mut picking,
      &contexts,
      &emit,
      &asserting,
      &event,
    )
    .await;
    assert!(picking.is_none());
    assert!(emitted.lock().is_empty());

    // Once asserting returns to false, picker overlay opens normally.
    asserting.store(false, Ordering::Relaxed);
    on_binding_called(
      &cdp,
      &watched,
      &touching,
      &mut tabs,
      &mut picking,
      &contexts,
      &emit,
      &asserting,
      &event,
    )
    .await;
    assert!(picking.is_some());
    assert_eq!(emitted.lock().len(), 1);
    assert!(matches!(emitted.lock()[0], RunnerEvent::Picker(_)));
  }

  #[tokio::test]
  async fn input_select_and_pick_await_watcher_completion() {
    let (tx, mut rx) = mpsc::channel(4);
    let input = Input::from_sender(tx);

    let select_task = {
      let input = input.clone();
      tokio::spawn(async move { input.select("tab-2".into()).await })
    };
    let req = rx.recv().await.unwrap();
    let Request::Select(page, done) = req else {
      panic!("expected Request::Select");
    };
    assert_eq!(page, "tab-2");
    tokio::task::yield_now().await;
    assert!(
      !select_task.is_finished(),
      "select() must wait until watcher signals completion"
    );
    let _ = done.send(());
    tokio::time::timeout(Duration::from_secs(1), select_task)
      .await
      .unwrap()
      .unwrap();

    let pick_task = {
      let input = input.clone();
      tokio::spawn(async move { input.pick(2).await })
    };
    let req = rx.recv().await.unwrap();
    let Request::Pick(index, done) = req else {
      panic!("expected Request::Pick");
    };
    assert_eq!(index, 2);
    tokio::task::yield_now().await;
    assert!(
      !pick_task.is_finished(),
      "pick() must wait until watcher signals completion"
    );
    let _ = done.send(());
    tokio::time::timeout(Duration::from_secs(1), pick_task)
      .await
      .unwrap()
      .unwrap();
  }
}
