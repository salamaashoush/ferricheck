//! The live view of a served browser, over a `DevTools` connection of the
//! runner's own: it follows the page opened last (an agent's or a test's
//! context included), screencasts it, and dispatches the person's input
//! there. Its own connection, so the clients' connections are untouched.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use ferricheck_core::recording::{
  EmulationState, MAX_VIEW, MouseButton, PageList, PageTab, Picker, RecorderCommand, SetEmulation,
};
use ferricheck_core::session::{DeviceScreen, SessionTask, encode_tagged_frame};
use ferricheck_core::{ColorScheme, Geolocation, Viewport};
use ferridriver_types::keyboard::{KeyStroke, Keyboard, mac_editing_commands};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

/// The longest one `DevTools` call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const SCREENCAST_QUALITY: u8 = 70;
/// Events waiting for the watcher; screencast frames never queue here.
const EVENT_QUEUE: usize = 64;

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
  /// The browser runs on macOS, whose shortcuts are editing commands.
  mac: bool,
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
  /// largest of them; the replay alone takes the page at its CSS size,
  /// which a device's screen draws at several device pixels to each.
  fn screencast(self, page: Option<Viewport>) -> Option<Value> {
    let mut params = json!({ "format": "jpeg", "quality": SCREENCAST_QUALITY, "everyNthFrame": 1 });
    if self.watched() {
      params["maxWidth"] = json!(self.view.0);
      params["maxHeight"] = json!(self.view.1);
    } else if !self.replay {
      return None;
    } else if let Some(page) = page {
      params["maxWidth"] = json!(page.width);
      params["maxHeight"] = json!(page.height);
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
  Select(String),
  /// The dropdown at this point of the watched page, if there is one.
  PickerAt(f64, f64, oneshot::Sender<Option<Picker>>),
  /// Choose this option of the dropdown last offered.
  Pick(u32),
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

/// Where the person's input goes: the watcher, which knows the page.
pub(crate) struct Input(pub(super) mpsc::Sender<Request>);

impl Input {
  pub(crate) async fn dispatch(&self, command: RecorderCommand) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::Dispatch(command, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Sizes the screencast to the largest viewer, or stops sending frames
  /// while nobody watches.
  pub(crate) async fn view(&self, width: u32, height: u32) {
    let _ = self.0.send(Request::View(width, height)).await;
  }

  /// Shows the tab `page` in the live view.
  pub(crate) async fn select(&self, page: String) {
    let _ = self.0.send(Request::Select(page)).await;
  }

  /// The dropdown a press at `x`, `y` would open, focused, for the viewer
  /// to offer its options: the browser draws its list where no screencast
  /// sees it.
  pub(crate) async fn picker_at(&self, x: f64, y: f64) -> Option<Picker> {
    let (found, answer) = oneshot::channel();
    self.0.send(Request::PickerAt(x, y, found)).await.ok()?;
    answer.await.ok().flatten()
  }

  /// Chooses the option at `index` of the dropdown last offered.
  pub(crate) async fn pick(&self, index: u32) {
    let _ = self.0.send(Request::Pick(index)).await;
  }

  /// Navigates the watched tab to `url`.
  pub(crate) async fn navigate(&self, url: String) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::Navigate(url, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Navigates the watched tab back in its history.
  pub(crate) async fn go_back(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::GoBack(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Navigates the watched tab forward in its history.
  pub(crate) async fn go_forward(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::GoForward(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Reloads the watched tab.
  pub(crate) async fn reload(&self) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::Reload(done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Opens a new tab, optionally navigating to `url`.
  pub(crate) async fn new_tab(&self, url: Option<String>) -> anyhow::Result<()> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::NewTab(url, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Applies emulation overrides mid-session.
  pub(crate) async fn set_emulation(&self, patch: SetEmulation) -> anyhow::Result<(EmulationState, Option<String>)> {
    let (done, answer) = oneshot::channel();
    self
      .0
      .send(Request::SetEmulation(patch, done))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answer.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }

  /// Gives the replay a frame of the watched page when the screencast sent
  /// it none: a session can end before the page's first frame arrives.
  pub(crate) async fn last_frame(&self) {
    let (done, answer) = oneshot::channel();
    if self.0.send(Request::LastFrame(done)).await.is_ok() {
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
/// at most every 250 ms, and the top
/// document's title as `title:<title>` whenever it changes: the browser reports a tab's new URL
/// to every connection, but not its new title. Input dispatched over
/// `DevTools` is trusted, as a person's is; a page's own synthetic events
/// are not.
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

/// Finds a dropdown at a point of a frame, in a world of the watcher's own
/// so the page's scripts cannot change what it sees, or else the frame
/// shown at the point, to look in next. A list box (`multiple`, or `size`
/// over 1) is drawn on the page and needs no help.
const PICK_TARGET: &str = r"(x, y) => {
  let element = document.elementFromPoint(x, y);
  if (element instanceof HTMLIFrameElement || element instanceof HTMLFrameElement) return element;
  if (element instanceof HTMLOptionElement || element instanceof HTMLOptGroupElement) element = element.closest('select');
  return element instanceof HTMLSelectElement && !element.disabled && !element.multiple && element.size <= 1 ? element : null;
}";
/// The deepest frames inside frames a press looks through.
const MAX_FRAME_DEPTH: usize = 8;
/// The dropdown's options and place, focusing it as a press would; for a
/// frame, where its document's top left corner is, inside its border and
/// padding.
const PICK_DESCRIBE: &str = r"function () {
  const box = this.getBoundingClientRect();
  if (!(this instanceof HTMLSelectElement)) {
    const style = getComputedStyle(this);
    return {
      frame: true,
      x: box.left + this.clientLeft + parseFloat(style.paddingLeft),
      y: box.top + this.clientTop + parseFloat(style.paddingTop),
    };
  }
  this.focus();
  const options = [...this.options].map((option) => ({
    label: option.label || option.text,
    selected: option.selected,
    disabled: option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled),
  }));
  return { options, x: box.left, y: box.top, width: box.width, height: box.height };
}";
/// Chooses an option as choosing it in the browser's list would.
const PICK_CHOOSE: &str = r"function (index) {
  const option = this.options[index];
  if (!option || option.disabled || this.disabled) return false;
  this.selectedIndex = index;
  this.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
  return true;
}";
const PICK_WORLD: &str = "live-view-pick";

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
  if own {
    let emulation = cdp.emulation.lock().clone();
    if emulation.has_any() {
      apply_emulation_full(cdp, &session, &emulation, context).await;
    }
  }
  Some(session)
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
  /// The browser runs on macOS.
  pub mac: bool,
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
    mac,
  } = watching;
  let replay = tap.clone();
  let http = endpoint.replacen("ws://", "http://", 1);
  let socket = ferricheck_core::recording::websocket(local.get(http)).await?;
  let (mut sink, stream) = socket.split();
  let (writer, mut outgoing) = mpsc::channel::<Message>(64);
  tokio::spawn(async move {
    while let Some(message) = outgoing.recv().await {
      if sink.send(message).await.is_err() {
        break;
      }
    }
  });
  let frames = Arc::new(frames);
  let cdp = Cdp {
    writer: writer.clone(),
    pending: Pending::default(),
    next: Arc::new(AtomicU64::new(1)),
    frames: frames.clone(),
    screen: Arc::new(Mutex::new(Screen {
      view: (MAX_VIEW, MAX_VIEW),
      replay: tap.is_some(),
    })),
    emulation: Arc::new(Mutex::new(emulation)),
    mac,
  };
  let watched = Arc::new(Mutex::new(Watched::default()));
  let (events_tx, mut events) = mpsc::channel::<Value>(EVENT_QUEUE);
  let reader = tokio::spawn(read(stream, cdp.clone(), watched.clone(), writer, tap, events_tx));
  let (mut tabs, first) = open_pages(&cdp, url, viewport).await?;
  if let Some(first) = first {
    follow(&cdp, &watched, &mut tabs, &first).await;
  }
  report(&pages, &tabs, &watched);
  let (input, mut commands) = mpsc::channel::<Request>(64);
  tokio::spawn(async move {
    let mut reader = reader;
    // The dropdown last offered.
    let mut picking: Option<Picking> = None;
    // A finger is down on a touch screen.
    let mut touching = false;
    let mut keyboard = Keyboard::new();
    let ended = loop {
      tokio::select! {
        event = events.recv() => match event {
          Some(event) => {
            on_event(&cdp, &watched, &mut tabs, &event).await;
            report(&pages, &tabs, &watched);
          },
          None => break anyhow::anyhow!("the browser closed"),
        },
        command = commands.recv() => match command {
          Some(request) => handle_request(
            request,
            &cdp,
            &watched,
            &mut tabs,
            &pages,
            replay.as_ref(),
            (&mut picking, &mut keyboard, &mut touching),
          ).await,
          // The session is over; nothing listens for the browser now.
          None => return,
        },
        _ = &mut reader => break anyhow::anyhow!("the browser closed"),
      }
    };
    let _ = done.send(Err(ended));
  });
  Ok(Input(input))
}

async fn handle_request(
  request: Request,
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  tabs: &mut Tabs,
  pages: &watch::Sender<PageList>,
  replay: Option<&super::evidence::FrameTap>,
  (picking, keyboard, touching): (&mut Option<Picking>, &mut Keyboard, &mut bool),
) {
  match request {
    Request::Dispatch(command, answer) => {
      let _ = answer.send(drive(cdp, watched, &command, (keyboard, touching)).await);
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
    Request::Select(page) => {
      if tabs.choose(&page) {
        follow(cdp, watched, tabs, &page).await;
        report(pages, tabs, watched);
      }
    },
    Request::PickerAt(x, y, answer) => {
      if let Some(offered) = picking.take() {
        forget(cdp, offered).await;
      }
      let (found, picker) = picker_at(cdp, watched, x, y).await.unzip();
      *picking = found;
      let _ = answer.send(picker);
    },
    Request::Pick(index) => {
      if let Some(offered) = picking.take() {
        choose(cdp, offered, index).await;
      }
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
      let result = new_tab(cdp, watched, tabs, url.as_deref()).await;
      report(pages, tabs, watched);
      let _ = answer.send(result);
    },
    Request::SetEmulation(patch, answer) => {
      let _ = answer.send(set_emulation(cdp, watched, tabs, &patch).await);
    },
  }
}

/// Reads the browser's connection: answers to the watcher's calls, the
/// watched page's frames, and the events the watcher follows tabs by.
async fn read(
  mut stream: futures::stream::SplitStream<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>>,
  cdp: Cdp,
  watched: Arc<Mutex<Watched>>,
  writer: mpsc::Sender<Message>,
  tap: Option<super::evidence::FrameTap>,
  events: mpsc::Sender<Value>,
) {
  while let Some(Ok(message)) = stream.next().await {
    let Message::Text(text) = message else {
      continue;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
      continue;
    };
    if let Some(id) = value["id"].as_u64() {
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
    if method == "Page.screencastFrame" {
      let screen = *cdp.screen.lock();
      frame(&value, &watched, &cdp.frames, &writer, tap.as_ref(), screen);
      continue;
    }
    // The pages' own events (their console, their loads) are not the
    // watcher's; a target event lost to a full queue only delays following
    // a page.
    if method.starts_with("Target.") || method == "Runtime.bindingCalled" || method == "Page.documentOpened" {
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

/// The dropdown a press would open: the session of the frame it is in,
/// the element in the watcher's world there, and the `DevTools` session
/// the watcher attached to reach a frame in another process, if it did.
struct Picking {
  session: String,
  object: String,
  attached: Option<String>,
}

/// The dropdown at `x`, `y` on the watched page, looking into the frame
/// at the point as the browser's hit test would: `None` when there is
/// none, or when the page cannot be asked. A frame in the page's own
/// process is reached on the page's session; one in another process
/// (another site's, under site isolation) is a target of its own.
async fn picker_at(cdp: &Cdp, watched: &Mutex<Watched>, x: f64, y: f64) -> Option<(Picking, Picker)> {
  let (mut session, target) = {
    let watched = watched.lock();
    (watched.session.clone()?, watched.target.clone()?)
  };
  // A page's top frame has the page's own id.
  let mut frame = target;
  let mut point = (x, y);
  let mut origin = (0.0, 0.0);
  let mut attached: Option<String> = None;
  // The frame last reached as a target of its own.
  let mut reached: Option<String> = None;
  let mut found = None;
  for _ in 0..MAX_FRAME_DEPTH {
    let object = match world(cdp, &session, &frame).await {
      Some(context) => pick_target(cdp, &session, context, point).await,
      // A frame in a process of its own is a target of its own; once
      // attached, it is that session's frame.
      None if reached.as_ref() != Some(&frame) => match reach(cdp, &frame).await {
        Some(on) => {
          if let Some(previous) = attached.replace(on.clone()) {
            detach(cdp, &previous).await;
          }
          session = on;
          reached = Some(frame.clone());
          continue;
        },
        None => None,
      },
      None => None,
    };
    let Some(object) = object else {
      break;
    };
    let Some(value) = cdp
      .call(
        "Runtime.callFunctionOn",
        json!({ "objectId": object, "functionDeclaration": PICK_DESCRIBE, "returnByValue": true }),
        Some(&session),
      )
      .await
      .ok()
      .map(|described| described["result"]["value"].clone())
    else {
      break;
    };
    if value["frame"] != true {
      found = serde_json::from_value::<Picker>(value).ok().map(|mut picker| {
        picker.x += origin.0;
        picker.y += origin.1;
        (object, picker)
      });
      break;
    }
    let inner = cdp
      .call("DOM.describeNode", json!({ "objectId": object }), Some(&session))
      .await
      .ok()
      .and_then(|node| node["node"]["frameId"].as_str().map(str::to_owned));
    let (Some(inner), Some(left), Some(top)) = (inner, value["x"].as_f64(), value["y"].as_f64()) else {
      break;
    };
    point = (point.0 - left, point.1 - top);
    origin = (origin.0 + left, origin.1 + top);
    frame = inner;
  }
  if let Some((object, picker)) = found {
    return Some((
      Picking {
        session,
        object,
        attached,
      },
      picker,
    ));
  }
  if let Some(attached) = attached {
    detach(cdp, &attached).await;
  }
  None
}

/// The watcher's own world in `frame`, on `session`; `None` when the frame
/// is not that session's.
async fn world(cdp: &Cdp, session: &str, frame: &str) -> Option<Value> {
  let world = cdp
    .call(
      "Page.createIsolatedWorld",
      json!({ "frameId": frame, "worldName": PICK_WORLD }),
      Some(session),
    )
    .await
    .ok()?;
  Some(world["executionContextId"].clone())
}

/// A session on the frame `frame`, a target of its own.
async fn reach(cdp: &Cdp, frame: &str) -> Option<String> {
  let attached = cdp
    .call(
      "Target.attachToTarget",
      json!({ "targetId": frame, "flatten": true }),
      None,
    )
    .await
    .ok()?;
  attached["sessionId"].as_str().map(str::to_owned)
}

/// The dropdown or frame at `x`, `y` of the frame whose watcher's world
/// is `context`, as an object of that world.
async fn pick_target(cdp: &Cdp, session: &str, context: Value, (x, y): (f64, f64)) -> Option<String> {
  let found = cdp
    .call(
      "Runtime.evaluate",
      json!({ "expression": format!("({PICK_TARGET})({x}, {y})"), "contextId": context }),
      Some(session),
    )
    .await
    .ok()?;
  found["result"]["objectId"].as_str().map(str::to_owned)
}

async fn detach(cdp: &Cdp, session: &str) {
  let _ = cdp
    .call("Target.detachFromTarget", json!({ "sessionId": session }), None)
    .await;
}

async fn choose(cdp: &Cdp, picking: Picking, index: u32) {
  let chosen = cdp
    .call(
      "Runtime.callFunctionOn",
      json!({ "objectId": picking.object, "functionDeclaration": PICK_CHOOSE, "arguments": [{ "value": index }] }),
      Some(&picking.session),
    )
    .await;
  if let Err(error) = chosen {
    tracing::debug!(error = %format!("{error:#}"), "could not choose an option");
  }
  forget(cdp, picking).await;
}

/// Lets go of a dropdown offered and not chosen from.
async fn forget(cdp: &Cdp, picking: Picking) {
  if let Some(attached) = picking.attached {
    detach(cdp, &attached).await;
  }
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
  if url.is_none() && viewport.is_none() && !emulation.has_any() {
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

async fn new_tab(cdp: &Cdp, watched: &Mutex<Watched>, tabs: &mut Tabs, url: Option<&str>) -> anyhow::Result<()> {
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
  follow(cdp, watched, tabs, &target).await;
  if let (Some(url), Some(session)) = (url, session.as_deref()) {
    let navigated = cdp.call("Page.navigate", json!({ "url": url }), Some(session)).await?;
    if let Some(error) = navigated["errorText"].as_str().filter(|text| !text.is_empty()) {
      anyhow::bail!("could not navigate new tab to {url}: {error}");
    }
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

/// Keeps the newest frame of the watched page, and acknowledges it so the
/// browser sends the next.
fn frame(
  value: &Value,
  watched: &Mutex<Watched>,
  frames: &watch::Sender<Option<Bytes>>,
  writer: &mpsc::Sender<Message>,
  tap: Option<&super::evidence::FrameTap>,
  screen: Screen,
) {
  #[derive(Serialize)]
  struct AckParams<'a> {
    #[serde(rename = "sessionId")]
    session_id: &'a Value,
  }
  #[derive(Serialize)]
  struct Ack<'a> {
    id: u64,
    method: &'static str,
    params: AckParams<'a>,
    #[serde(rename = "sessionId")]
    session_id: &'a str,
  }
  let Some(session) = value["sessionId"].as_str() else {
    return;
  };
  let params = &value["params"];
  if let Ok(ack) = serde_json::to_string(&Ack {
    id: 0,
    method: "Page.screencastFrameAck",
    params: AckParams {
      session_id: &params["sessionId"],
    },
    session_id: session,
  }) {
    let _ = writer.try_send(Message::Text(ack.into()));
  }
  {
    let mut watched = watched.lock();
    if watched.session.as_deref() != Some(session) {
      return;
    }
    watched.shown = true;
  }
  let Some(data) = params["data"].as_str() else {
    return;
  };
  let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(data) else {
    return;
  };
  // Device-independent pixels, sent as a JSON number that may be a float.
  let dimension = |name: &str| -> u32 {
    let value = &params["metadata"][name];
    value
      .as_u64()
      .and_then(|value| u32::try_from(value).ok())
      .or_else(|| value.as_f64().and_then(|value| format!("{value:.0}").parse().ok()))
      .unwrap_or(0)
  };
  let viewport = watched.lock().viewport.unwrap_or(Viewport {
    width: dimension("deviceWidth"),
    height: dimension("deviceHeight"),
  });
  if let Some(tap) = tap {
    tap(viewport, &jpeg);
  }
  // Nobody watching: the replay has it, and nothing goes up the uplink.
  if screen.watched() {
    frames.send_replace(Some(Bytes::from(encode_tagged_frame(viewport, &jpeg))));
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
    tap(viewport, &jpeg);
    if cdp.screen.lock().watched() {
      cdp
        .frames
        .send_replace(Some(Bytes::from(encode_tagged_frame(viewport, &jpeg))));
    }
  }
}

/// Moves the screencast to `target`, on the watcher's own session there.
async fn follow(cdp: &Cdp, watched: &Mutex<Watched>, tabs: &mut Tabs, target: &str) {
  let previous = {
    let watched = watched.lock();
    if watched.target.as_deref() == Some(target) {
      return;
    }
    watched.session.clone()
  };
  // A viewer joining now waits for the new page rather than seeing the old.
  cdp.frames.send_replace(None);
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

/// Follows the tab in use as tabs come, go and are used: the one opened,
/// navigated or given input last, by anyone. Headless Chromium tells
/// nobody when a client brings a tab to the front, so use is what shows.
async fn on_event(cdp: &Cdp, watched: &Mutex<Watched>, tabs: &mut Tabs, event: &Value) {
  let params = &event["params"];
  let info = &params["targetInfo"];
  match event["method"].as_str() {
    Some("Runtime.bindingCalled") if params["name"] == ACTIVITY_BINDING => {
      let Some(target) = event["sessionId"]
        .as_str()
        .and_then(|session| tabs.by_session(session))
        .map(str::to_owned)
      else {
        return;
      };
      let payload = params["payload"].as_str().unwrap_or_default();
      if let Some(title) = payload.strip_prefix("title:") {
        if let Some(tab) = tabs.get_mut(&target) {
          tab.title = title.chars().take(MAX_TITLE).collect();
        }
      } else if let Some(at) = payload.strip_prefix("input:").and_then(|at| at.parse::<f64>().ok())
        && tabs.after_choice(at)
        && tabs.used(&target)
      {
        follow(cdp, watched, tabs, &target).await;
      }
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
      follow(cdp, watched, tabs, target).await;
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
        follow(cdp, watched, tabs, target).await;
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
          follow(cdp, watched, tabs, &latest).await;
        }
      }
    },
    Some("Target.detachedFromTarget") => {
      let Some(session) = params["sessionId"].as_str() else {
        return;
      };
      if let Some(target) = tabs.by_session(session).map(str::to_owned)
        && let Some(tab) = tabs.get_mut(&target)
      {
        tab.session = None;
      }
      let watching = watched.lock().session.as_deref() == Some(session);
      if watching {
        *watched.lock() = Watched::default();
        if let Some(latest) = tabs.latest() {
          follow(cdp, watched, tabs, &latest).await;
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

/// Carries out a person's command on the watched page, whatever its screen.
async fn drive(
  cdp: &Cdp,
  watched: &Mutex<Watched>,
  command: &RecorderCommand,
  (keyboard, touching): (&mut Keyboard, &mut bool),
) -> anyhow::Result<()> {
  let (session, touch) = {
    let watched = watched.lock();
    (watched.session.clone(), watched.touch)
  };
  match session {
    Some(session) if touch => touch_dispatch(cdp, &session, command, (keyboard, touching)).await,
    Some(session) => dispatch(cdp, &session, command, keyboard).await,
    None => Err(anyhow::anyhow!("there is no page to drive yet")),
  }
}

/// Carries out a person's command on a page with a touch screen: the left
/// button is a finger, a pointer moving with no button down touches
/// nothing, and the rest is as on any page.
async fn touch_dispatch(
  cdp: &Cdp,
  session: &str,
  command: &RecorderCommand,
  (keyboard, touching): (&mut Keyboard, &mut bool),
) -> anyhow::Result<()> {
  let (kind, point) = match command {
    RecorderCommand::MouseDown {
      x,
      y,
      button: MouseButton::Left,
      ..
    } => ("touchStart", Some((*x, *y))),
    RecorderCommand::MouseMove { x, y } if *touching => ("touchMove", Some((*x, *y))),
    RecorderCommand::MouseMove { .. } => return Ok(()),
    RecorderCommand::MouseUp {
      button: MouseButton::Left,
      ..
    } => ("touchEnd", None),
    _ => return dispatch(cdp, session, command, keyboard).await,
  };
  *touching = kind != "touchEnd";
  let points: Vec<Value> = point.map(|(x, y)| json!({ "x": x, "y": y })).into_iter().collect();
  cdp
    .call(
      "Input.dispatchTouchEvent",
      json!({ "type": kind, "touchPoints": points, "modifiers": keyboard.modifiers() }),
      Some(session),
    )
    .await
    .map(|_| ())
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

/// Carries out a person's command on the watched page. Keys pressed stay
/// held until released, so a modifier held reaches every key and pointer
/// event after it, as on a real keyboard; `ControlOrMeta` is the browser
/// platform's shortcut modifier, whatever the person's own is.
async fn dispatch(cdp: &Cdp, session: &str, command: &RecorderCommand, keyboard: &mut Keyboard) -> anyhow::Result<()> {
  let mac = cdp.mac;
  let modifiers = keyboard.modifiers();
  let (method, params) = match command {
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
    | RecorderCommand::Pick { .. }
    | RecorderCommand::TreatAsSecret { .. }
    | RecorderCommand::Navigate { .. }
    | RecorderCommand::GoBack
    | RecorderCommand::GoForward
    | RecorderCommand::Reload
    | RecorderCommand::NewTab { .. }
    | RecorderCommand::SetEmulation(_) => {
      return Ok(());
    },
  };
  cdp.call(method, params, Some(session)).await.map(|_| ())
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
      (fitted["maxWidth"].as_u64(), fitted["maxHeight"].as_u64()),
      (Some(794), Some(446))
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
    let (writer, mut sent) = mpsc::channel(8);
    let watched = Mutex::new(Watched {
      target: Some("page-1".into()),
      session: Some("session-1".into()),
      viewport: None,
      shown: false,
      touch: false,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8jpeg");
    let event = |session: &str| {
      json!({ "method": "Page.screencastFrame", "sessionId": session,
              "params": { "data": jpeg, "sessionId": 7, "metadata": { "deviceWidth": 800.0, "deviceHeight": 600.0 } } })
    };
    let watching = Screen {
      view: (800, 600),
      replay: false,
    };
    frame(&event("session-2"), &watched, &frames, &writer, None, watching);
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
    frame(
      &event("session-1"),
      &watched,
      &frames,
      &writer,
      None,
      Screen {
        view: (0, 0),
        replay: true,
      },
    );
    assert!(!seen.has_changed().unwrap(), "nobody watching, so nothing goes up");
    frame(&event("session-1"), &watched, &frames, &writer, None, watching);
    let tagged = seen.borrow_and_update().clone().unwrap();
    let Some(ferricheck_core::session::Binary::Frame(untagged)) = ferricheck_core::session::decode_binary(&tagged)
    else {
      panic!("a frame");
    };
    let (viewport, jpeg) = ferricheck_core::recording::decode_frame(untagged).unwrap();
    assert_eq!((viewport.width, viewport.height), (800, 600));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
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
      mac: false,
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
}
