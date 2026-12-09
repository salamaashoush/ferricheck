//! The live view of a Firefox or `WebKit` session. Neither browser serves
//! the `DevTools` Protocol the Chromium live view watches with, so the view
//! drives the browser with scripts, through whatever launched it: the
//! session's ferridriver MCP server, which every client of an MCP session
//! reaches as well, or the ferridriver session host of a live view session.
//! It screenshots the tab shown while someone watches or a replay is kept,
//! lists the tabs, plays the person's input on the tab shown, offers a
//! dropdown's options, and reads what the pages logged and requested for
//! the replay. Every value a script needs is bound as an argument rather
//! than written into it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use ferricheck_core::Viewport;
use ferricheck_core::recording::{EmulationState, PageList, PageTab, Picker, RecorderCommand, SetEmulation};
use ferricheck_core::session::encode_tagged_frame;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::cdp::{AppliedEmulation, Input, Request};
use super::evidence::{FrameTap, Observer, Tab};

/// Adaptive screenshot interval when falling back to scripted/MCP screenshots:
/// 80 ms while input is active, backing off to 300 ms when idle.
const FRAME_INTERVAL_ACTIVE: Duration = Duration::from_millis(80);
const FRAME_INTERVAL_IDLE: Duration = Duration::from_millis(300);
const ACTIVE_WINDOW: Duration = Duration::from_secs(2);
/// How often the tabs, and for a replay what their pages logged, are read.
const TABS_INTERVAL: Duration = Duration::from_secs(1);
/// How long one call to the MCP server may take; a screenshot or a script
/// that takes longer is given up and the next tried.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// Calls failing in a row, the browser unreachable, before it is taken to
/// be gone.
const GONE_AFTER: u32 = 10;
const QUALITY: u8 = 60;

/// Loads a storage state into the default context, before any page opens.
pub(crate) const SET_STATE: &str = "await context.setStorageState(args[0]);
return true;";
/// The default context's storage state: cookies and local storage.
pub(crate) const GET_STATE: &str = "return await context.storageState();";

const OPEN: &str = "await page.goto(args[0], { waitUntil: 'commit' });
return true;";

const SET_EXTRA_HEADERS: &str = "const [headers] = args;
if (typeof context.setExtraHTTPHeaders === 'function') {
  await context.setExtraHTTPHeaders(headers);
  return true;
}
if (typeof page.setExtraHTTPHeaders === 'function') {
  await page.setExtraHTTPHeaders(headers);
  return true;
}
return false;";

/// Browser chrome navigation on the watched tab or opening a new tab.
const CHROME: &str = "const [action, url, index] = args;
const tab = context.pages()[index] ?? page;
if (action === 'navigate') {
  await tab.goto(url, { waitUntil: 'commit' });
  return { ok: true };
}
if (action === 'back') {
  if (typeof tab.goBack === 'function') {
    await tab.goBack({ waitUntil: 'commit' }).catch(() => null);
  } else {
    await tab.evaluate(() => history.back()).catch(() => null);
  }
  return { ok: true };
}
if (action === 'forward') {
  if (typeof tab.goForward === 'function') {
    await tab.goForward({ waitUntil: 'commit' }).catch(() => null);
  } else {
    await tab.evaluate(() => history.forward()).catch(() => null);
  }
  return { ok: true };
}
if (action === 'reload') {
  if (typeof tab.reload === 'function') {
    await tab.reload({ waitUntil: 'commit' });
  } else {
    await tab.evaluate(() => location.reload());
  }
  return { ok: true };
}
if (action === 'new_tab') {
  if (typeof context.newPage !== 'function') {
    return { ok: false, notice: 'opening a new tab is not supported on this browser' };
  }
  const created = await context.newPage();
  if (url) {
    await created.goto(url, { waitUntil: 'commit' });
  }
  return { ok: true };
}
if (action === 'close_page') {
  const pages = context.pages();
  if (pages.length <= 1) {
    return { ok: false, notice: 'Cannot close the last remaining tab' };
  }
  const target = pages[index];
  if (!target) {
    return { ok: false, notice: 'no open tab matches that id' };
  }
  await target.close();
  return { ok: true };
}
return { ok: false, notice: 'unsupported navigation action' };";

/// Mid-session emulation overrides for non-Chromium engines, reporting any
/// unsupported capabilities without failing the session.
const EMULATE: &str = "const [patch, index] = args;
const tab = context.pages()[index] ?? page;
const applied = {};
const unsupported = [];
if (patch.viewport) {
  try {
    if (typeof tab.setViewportSize === 'function') {
      await tab.setViewportSize({ width: patch.viewport.width, height: patch.viewport.height });
      applied.viewport = true;
    } else {
      unsupported.push('viewport');
    }
  } catch (e) {
    unsupported.push('viewport');
  }
}
if (patch.colorScheme) {
  try {
    if (typeof tab.emulateMedia === 'function') {
      await tab.emulateMedia({ colorScheme: patch.colorScheme });
      applied.colorScheme = true;
    } else {
      unsupported.push('colorScheme');
    }
  } catch (e) {
    unsupported.push('colorScheme');
  }
}
if (patch.clearGeolocation) {
  try {
    if (typeof context.setGeolocation === 'function') {
      await context.setGeolocation(null);
      applied.clearGeolocation = true;
    } else {
      unsupported.push('geolocation');
    }
  } catch (e) {
    unsupported.push('geolocation');
  }
} else if (patch.geolocation) {
  try {
    if (typeof context.grantPermissions === 'function') {
      await context.grantPermissions(['geolocation']).catch(() => null);
    }
    if (typeof context.setGeolocation === 'function') {
      await context.setGeolocation({
        latitude: patch.geolocation.latitude,
        longitude: patch.geolocation.longitude,
        accuracy: patch.geolocation.accuracy ?? 100,
      });
      applied.geolocation = true;
    } else {
      unsupported.push('geolocation');
    }
  } catch (e) {
    unsupported.push('geolocation');
  }
}
if (patch.screen) unsupported.push('device screen');
if (patch.userAgent) unsupported.push('user agent');
if (patch.locale) unsupported.push('locale');
if (patch.timezone) unsupported.push('timezone');
return { applied, unsupported };";

const TABS: &str = "return await Promise.all(context.pages().map(async (tab) => ({
  url: tab.url(),
  title: await tab.title().catch(() => ''),
})));";

const FRAME: &str = "const tab = context.pages()[args[0]] ?? page;
return Buffer.from(await tab.screenshot({ type: 'jpeg', quality: args[1] })).toString('base64');";

/// The person's input as a script plays it on the tab shown: the kind, its
/// arguments and the tab.
const INPUT: &str = "const [kind, a, index] = args;
const tab = context.pages()[index] ?? page;
if (kind === 'down' || kind === 'up' || kind === 'move' || kind === 'wheel') await tab.mouse.move(a.x, a.y);
if (kind === 'down') await tab.mouse.down({ button: a.button, clickCount: a.clickCount });
if (kind === 'up') await tab.mouse.up({ button: a.button, clickCount: a.clickCount });
if (kind === 'wheel') await tab.mouse.wheel(a.dx, a.dy);
if (kind === 'keydown') await tab.keyboard.down(a.key);
if (kind === 'keyup') await tab.keyboard.up(a.key);
if (kind === 'text') await tab.keyboard.insertText(a.text);
return true;";

/// The dropdown at a point of the tab shown, looking into the frame at the
/// point as the browser's hit test would, and with an option's index,
/// chooses that option as choosing it in the browser's list would. A frame
/// is found among its parent's by where its element is.
const PICK: &str = "const [index, x, y, choice] = args;
const tab = context.pages()[index] ?? page;
let frame = tab.mainFrame();
let point = [x, y];
let origin = [0, 0];
for (let depth = 0; depth < 8; depth++) {
  const hit = await frame.evaluate(([x, y, choice]) => {
    let element = document.elementFromPoint(x, y);
    if (element instanceof HTMLIFrameElement || element instanceof HTMLFrameElement) {
      const box = element.getBoundingClientRect();
      const style = getComputedStyle(element);
      return {
        frame: true,
        left: box.left,
        top: box.top,
        x: box.left + element.clientLeft + parseFloat(style.paddingLeft),
        y: box.top + element.clientTop + parseFloat(style.paddingTop),
      };
    }
    if (element instanceof HTMLOptionElement || element instanceof HTMLOptGroupElement) element = element.closest('select');
    if (!(element instanceof HTMLSelectElement) || element.disabled || element.multiple || element.size > 1) return null;
    if (choice !== null) {
      const option = element.options[choice];
      if (!option || option.disabled) return { chosen: false };
      element.selectedIndex = choice;
      element.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
      element.dispatchEvent(new Event('change', { bubbles: true }));
      return { chosen: true };
    }
    element.focus();
    const box = element.getBoundingClientRect();
    const options = [...element.options].map((option) => ({
      label: option.label || option.text,
      selected: option.selected,
      disabled: option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled),
    }));
    return { options, x: box.left, y: box.top, width: box.width, height: box.height };
  }, [point[0], point[1], choice]);
  if (!hit || !hit.frame) {
    if (hit && hit.options) {
      hit.x += origin[0];
      hit.y += origin[1];
    }
    return hit;
  }
  let inner = null;
  for (const child of frame.childFrames()) {
    const element = await child.frameElement();
    const box = element && (await element.boundingBox());
    if (box && Math.abs(box.x - (origin[0] + hit.left)) < 1 && Math.abs(box.y - (origin[1] + hit.top)) < 1) {
      inner = child;
      break;
    }
  }
  if (!inner) return null;
  point = [point[0] - hit.x, point[1] - hit.y];
  origin = [origin[0] + hit.x, origin[1] + hit.y];
  frame = inner;
}
return null;";

/// What every tab logged and requested since the last read. Each list a
/// page keeps (its console, its uncaught errors, its requests) is read from
/// after the last item seen, which the cursor names by its place and its
/// key; a request not finished at a read is read again at the next.
const LOGS: &str = "const before = args[0] ?? { pages: [], pending: [] };
const tick = () => new Promise((done) => setTimeout(done, 0));
const after = (list, seen, key) => {
  if (!seen) return list;
  if (seen.n > 0 && seen.n <= list.length && key(list[seen.n - 1]) === seen.key) return list.slice(seen.n);
  for (let i = list.length - 1; i >= 0; i--) if (key(list[i]) === seen.key) return list.slice(i + 1);
  return list;
};
const mark = (list, key) => (list.length ? { n: list.length, key: key(list[list.length - 1]) } : null);
const said = (m) => JSON.stringify([m.type(), m.text(), m.location(), m.timestamp()]);
const threw = (e) => String((e && e.stack) || e);
const asked = (r) => JSON.stringify([r.method(), r.url(), r.timing().start_time]);
const read = async (r, index) => {
  const response = await Promise.race([r.response().catch(() => null), tick().then(() => undefined)]);
  const failure = r.failure();
  const headers = response ? response.headers() : {};
  return {
    page: index,
    key: asked(r),
    method: r.method(),
    url: r.url(),
    start: r.timing().start_time,
    status: response ? response.status() : null,
    failure: failure ? failure.errorText : null,
    mime: headers['content-type'] ?? null,
    requestHeaders: r.headers(),
    responseHeaders: headers,
    done: response !== undefined || failure !== null,
  };
};
const tabs = context.pages();
const out = { console: [], requests: [], cursor: { pages: [], pending: [] } };
const toRead = [];
for (let index = 0; index < tabs.length; index++) {
  const tab = tabs[index];
  const seen = before.pages[index] ?? {};
  const messages = tab.consoleMessages({ filter: 'all' });
  for (const m of after(messages, seen.console, said)) {
    const at = m.location() ?? {};
    out.console.push({ page: index, level: m.type(), text: m.text(), url: at.url ?? '', line: at.lineNumber ?? 0, at: m.timestamp() });
  }
  const errors = tab.pageErrors({ filter: 'all' });
  for (const e of after(errors, seen.errors, threw)) {
    out.console.push({ page: index, level: 'error', text: threw(e), url: '', line: 0, at: 0 });
  }
  const requests = tab.requests();
  for (const r of after(requests, seen.requests, asked)) toRead.push(read(r, index));
  out.cursor.pages.push({ console: mark(messages, said), errors: mark(errors, threw), requests: mark(requests, asked) });
}
for (const pending of before.pending) {
  const r = tabs[pending.page]?.requests().find((r) => asked(r) === pending.key);
  if (r) toRead.push(read(r, pending.page));
}
out.requests = await Promise.all(toRead);
out.cursor.pending = out.requests.filter((r) => !r.done).map((r) => ({ page: r.page, key: r.key }));
return out;";

/// A script's value from its result, `{status, value, error}`.
pub(crate) fn script_value(result: &Value) -> anyhow::Result<Value> {
  match result["status"].as_str() {
    Some("ok") => Ok(result["value"].clone()),
    _ => anyhow::bail!("{}", result["error"]["message"].as_str().unwrap_or("the script failed")),
  }
}

/// An MCP client of the session's server over its streamable HTTP
/// transport.
pub(crate) struct Mcp {
  http: reqwest::Client,
  url: String,
  token: String,
  session: Option<String>,
  next: u64,
}

impl Mcp {
  async fn post(&mut self, body: &Value) -> anyhow::Result<Option<Value>> {
    let mut request = self
      .http
      .post(&self.url)
      .bearer_auth(&self.token)
      .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
      .json(body);
    if let Some(session) = &self.session {
      request = request.header("mcp-session-id", session);
    }
    let response = tokio::time::timeout(CALL_TIMEOUT, request.send())
      .await
      .map_err(|_| anyhow::anyhow!("the MCP server did not answer in time"))??;
    if let Some(session) = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
      self.session = Some(session.to_owned());
    }
    let status = response.status();
    let text = tokio::time::timeout(CALL_TIMEOUT, response.text())
      .await
      .map_err(|_| anyhow::anyhow!("the MCP server did not finish its answer in time"))??;
    if !status.is_success() {
      anyhow::bail!(
        "the MCP server answered {status}: {}",
        text.chars().take(200).collect::<String>()
      );
    }
    Ok(answer(&text))
  }

  async fn initialize(&mut self) -> anyhow::Result<()> {
    self
      .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "ferricheck-live-view", "version": env!("CARGO_PKG_VERSION") } } }))
      .await?;
    self
      .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
      .await?;
    Ok(())
  }

  async fn call(&mut self, tool: &str, arguments: Value) -> anyhow::Result<Value> {
    if self.session.is_none() {
      self.initialize().await?;
    }
    self.next += 1;
    let id = self.next;
    let answer = self
      .post(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                     "params": { "name": tool, "arguments": arguments } }))
      .await?
      .ok_or_else(|| anyhow::anyhow!("the MCP server sent no answer to {tool}"))?;
    if let Some(error) = answer.get("error") {
      // A server that restarted forgot the session; the next call starts one.
      self.session = None;
      anyhow::bail!("{tool}: {}", error["message"].as_str().unwrap_or("failed"));
    }
    let result = answer["result"].clone();
    if result["isError"].as_bool() == Some(true) {
      anyhow::bail!("{tool}: {}", result["content"][0]["text"].as_str().unwrap_or("failed"));
    }
    Ok(result)
  }
}

/// Where the live view's scripts run: the MCP server every client of the
/// session reaches, or the session host of a live view session.
pub(crate) enum Link {
  Mcp(Mcp),
  Host(super::ferridriver::Connection),
}

impl Link {
  /// The MCP server at `url`, which wants `token`.
  pub(crate) async fn mcp(url: &str, token: &str, local: &reqwest::Client) -> anyhow::Result<Self> {
    let mut client = Mcp {
      http: local.clone(),
      url: url.to_owned(),
      token: token.to_owned(),
      session: None,
      next: 0,
    };
    client.initialize().await?;
    Ok(Self::Mcp(client))
  }

  /// Runs `source` with `args` against the default context and answers its
  /// value.
  pub(crate) async fn run(&mut self, source: &str, args: Value) -> anyhow::Result<Value> {
    match self {
      Self::Mcp(client) => {
        let result = client
          .call("run_script", json!({ "source": source, "args": args }))
          .await?;
        script_value(&result["structuredContent"])
      },
      Self::Host(connection) => connection.run(source, args).await,
    }
  }

  /// The tabs in the order they opened, and the one scripts and the MCP
  /// server's tools act on: the agent's choice on an MCP server, the tab
  /// opened last on a session host.
  async fn tabs(&mut self) -> anyhow::Result<(Vec<(String, String)>, usize)> {
    if let Self::Mcp(client) = self {
      let listed = client.call("page", json!({ "action": "list" })).await?;
      if let Some(tabs) = listed["content"][0]["text"].as_str().and_then(listed_tabs) {
        return Ok(tabs);
      }
    }
    let value = self.run(TABS, json!([])).await?;
    let tabs: Vec<(String, String)> = value
      .as_array()
      .into_iter()
      .flatten()
      .map(|tab| {
        (
          tab["url"].as_str().unwrap_or_default().to_owned(),
          tab["title"].as_str().unwrap_or_default().to_owned(),
        )
      })
      .collect();
    let active = tabs.len().saturating_sub(1);
    Ok((tabs, active))
  }

  /// The tab at `index` as a JPEG: through the MCP server's own screenshot
  /// tool when it is the tab the server acts on, which no script waits
  /// behind.
  async fn frame(&mut self, index: usize, active: bool) -> anyhow::Result<Vec<u8>> {
    let data = match self {
      Self::Mcp(client) if active => {
        let result = client
          .call("screenshot", json!({ "format": "jpeg", "quality": QUALITY }))
          .await?;
        result["content"]
          .as_array()
          .and_then(|content| content.iter().find(|block| block["type"] == "image"))
          .and_then(|block| block["data"].as_str())
          .map(str::to_owned)
          .ok_or_else(|| anyhow::anyhow!("the screenshot came back without an image"))?
      },
      _ => self
        .run(FRAME, json!([index, QUALITY]))
        .await?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("the screenshot came back without an image"))?,
    };
    Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
  }
}

/// The default context's tabs from the MCP `page` tool's list, and the one
/// marked active: lines `  Page 0 (active): <url> - <title>` under the
/// context's `**default**` heading.
fn listed_tabs(text: &str) -> Option<(Vec<(String, String)>, usize)> {
  let mut tabs = Vec::new();
  let mut active = None;
  let mut inside = false;
  for line in text.lines() {
    if let Some(name) = line.strip_prefix("**").and_then(|rest| rest.strip_suffix("**")) {
      inside = name == "default" || name == "default:default";
      continue;
    }
    let Some(rest) = line.trim_start().strip_prefix("Page ").filter(|_| inside) else {
      continue;
    };
    let (head, shown) = rest.split_once(": ")?;
    if head.ends_with("(active)") {
      active = Some(tabs.len());
    }
    let (url, title) = shown.split_once(" - ").unwrap_or((shown, ""));
    tabs.push((url.to_owned(), title.to_owned()));
  }
  let active = active.unwrap_or(tabs.len().saturating_sub(1));
  Some((tabs, active))
}

/// The JSON-RPC answer in a response: the body itself, or the last `data:`
/// line of an event stream that holds one.
fn answer(text: &str) -> Option<Value> {
  let trimmed = text.trim();
  if trimmed.starts_with('{') {
    return serde_json::from_str(trimmed).ok();
  }
  trimmed
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .rfind(|value| value.get("result").is_some() || value.get("error").is_some())
}

/// A JPEG's size in pixels, from its start-of-frame segment.
fn jpeg_size(jpeg: &[u8]) -> Option<Viewport> {
  let mut at = 2;
  while at + 9 < jpeg.len() {
    if jpeg[at] != 0xFF {
      return None;
    }
    let marker = jpeg[at + 1];
    let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
    if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
      let height = u32::from(u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]));
      let width = u32::from(u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]));
      return Some(Viewport { width, height });
    }
    at += 2 + length;
  }
  None
}

/// What one input command becomes, or none for one the page takes no part
/// in. A pointer moving with no button held is not sent: every move would
/// be a script, and only a drag needs them.
fn input_of(command: &RecorderCommand, held: &mut bool) -> Option<Value> {
  let (kind, details) = match command {
    RecorderCommand::MouseMove { x, y } if *held => ("move", json!({ "x": x, "y": y })),
    RecorderCommand::MouseDown {
      x,
      y,
      button,
      click_count,
    } => {
      *held = true;
      (
        "down",
        json!({ "x": x, "y": y, "button": button.as_str(), "clickCount": click_count }),
      )
    },
    RecorderCommand::MouseUp {
      x,
      y,
      button,
      click_count,
    } => {
      *held = false;
      (
        "up",
        json!({ "x": x, "y": y, "button": button.as_str(), "clickCount": click_count }),
      )
    },
    RecorderCommand::MouseWheel { x, y, delta_x, delta_y } => {
      ("wheel", json!({ "x": x, "y": y, "dx": delta_x, "dy": delta_y }))
    },
    RecorderCommand::KeyDown { key } => ("keydown", json!({ "key": key })),
    RecorderCommand::KeyUp { key } => ("keyup", json!({ "key": key })),
    RecorderCommand::InsertText { text } => ("text", json!({ "text": text })),
    _ => return None,
  };
  Some(json!([kind, details]))
}

/// A script to run on the live view's link, from elsewhere in the session.
type Call = (&'static str, Value, oneshot::Sender<anyhow::Result<Value>>);

/// Where the session runs scripts against the browser the live view
/// watches, in turn with the view's own.
#[derive(Clone)]
pub(crate) struct Scripts(mpsc::Sender<Call>);

impl Scripts {
  pub(crate) async fn run(&self, source: &'static str, args: Value) -> anyhow::Result<Value> {
    let (answer, answered) = oneshot::channel();
    self
      .0
      .send((source, args, answer))
      .await
      .map_err(|_| anyhow::anyhow!("the browser is gone"))?;
    answered.await.map_err(|_| anyhow::anyhow!("the browser is gone"))?
  }
}

/// How the live view watches the browser.
pub(crate) struct Watching<'a> {
  /// The page to open first, or none to watch what is there.
  pub url: Option<&'a str>,
  /// Where every frame of the tab shown also goes: the replay.
  pub tap: Option<FrameTap>,
  /// Where the tabs and what their pages logged go: the replay.
  pub observer: Option<Observer>,
  /// The session host that launched the browser, when present: unlocks native
  /// `screencast` frame/tab streaming and zero-QuickJS `input`/`page.select`.
  pub host: Option<&'a super::ferridriver::Session>,
  /// Initial emulation overrides configured on the session.
  pub emulation: AppliedEmulation,
  /// Apply `emulation.viewport` after opening the page (needed for headed
  /// `WebKit` on Wayland, where `host_config` starts with `viewport: null`).
  pub apply_initial_viewport: bool,
  /// Rendered extra HTTP headers configured on the session.
  pub extra_headers: Arc<Vec<(String, String)>>,
}

/// Opens a dedicated second `Link::Host` connection for `LOGS` polling so 1 s
/// log reads never stall user input on the primary connection.
async fn spawn_logs_poller(
  link: &Link,
  host: Option<&super::ferridriver::Session>,
  observer: Option<Observer>,
) -> Option<mpsc::Sender<oneshot::Sender<()>>> {
  if !matches!(link, Link::Host(_)) {
    return None;
  }
  let (host, observer) = (host?, observer?);
  let mut conn = match host.connect().await {
    Ok(conn) => conn,
    Err(error) => {
      tracing::debug!(error = %format!("{error:#}"), "could not open dedicated logs connection; sharing primary");
      return None;
    },
  };
  let (flush_tx, mut flush_rx) = mpsc::channel::<oneshot::Sender<()>>(4);
  tokio::spawn(async move {
    let mut cursor = Value::Null;
    let mut tick = tokio::time::interval(TABS_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      let reply = tokio::select! {
        _ = tick.tick() => None,
        asked = flush_rx.recv() => match asked {
          Some(reply) => Some(reply),
          None => return,
        },
      };
      match conn.run(LOGS, json!([cursor])).await {
        Ok(mut read) => {
          observer.logs(&read);
          cursor = read["cursor"].take();
        },
        Err(error) => tracing::debug!(error = %format!("{error:#}"), "could not read what the pages logged"),
      }
      if let Some(reply) = reply {
        let _ = reply.send(());
      }
    }
  });
  Some(flush_tx)
}

/// Starts watching the browser behind `link`, opening the page to watch
/// first when there is one. `done` is told when the browser is gone. The
/// view runs as long as either handle it answers is held.
pub(crate) async fn watch(
  mut link: Link,
  (frames, pages): (watch::Sender<Option<Bytes>>, watch::Sender<PageList>),
  watching: Watching<'_>,
  done: oneshot::Sender<anyhow::Result<()>>,
) -> anyhow::Result<(Input, Scripts)> {
  let initial_viewport = watching
    .apply_initial_viewport
    .then_some(watching.emulation.viewport)
    .flatten();
  if initial_viewport.is_some() || watching.emulation.color_scheme.is_some() || watching.emulation.geolocation.is_some()
  {
    let initial = SetEmulation {
      viewport: initial_viewport,
      color_scheme: watching.emulation.color_scheme,
      geolocation: watching.emulation.geolocation,
      ..SetEmulation::default()
    };
    if let Err(error) = link.run(EMULATE, json!([initial, 0])).await {
      tracing::debug!(error = %format!("{error:#}"), "could not apply initial engine emulation");
    }
  }
  if !watching.extra_headers.is_empty() {
    let headers: serde_json::Map<String, Value> = watching
      .extra_headers
      .iter()
      .map(|(name, value)| (name.clone(), Value::String(value.clone())))
      .collect();
    if let Err(error) = link.run(SET_EXTRA_HEADERS, json!([Value::Object(headers)])).await {
      tracing::debug!(error = %format!("{error:#}"), "could not apply initial engine extra HTTP headers");
    }
  }
  if let Some(url) = watching.url {
    link
      .run(OPEN, json!([url]))
      .await
      .map_err(|error| anyhow::anyhow!("could not open {url}: {error:#}"))?;
  }
  let watched_flag = Arc::new(AtomicBool::new(false));
  let native_cast = match watching.host {
    Some(host) => match host
      .screencast(
        frames.clone(),
        pages.clone(),
        watching.tap.clone(),
        watching.observer.clone(),
        Arc::clone(&watched_flag),
      )
      .await
    {
      Ok(cast) => Some((cast, watched_flag)),
      Err(error) => {
        tracing::debug!(error = %format!("{error:#}"), "falling back to scripted screenshots");
        None
      },
    },
    None => None,
  };
  let logs_flush = spawn_logs_poller(&link, watching.host, watching.observer.clone()).await;
  let (requests, received) = mpsc::channel(64);
  let (scripts, calls) = mpsc::channel(16);
  let mut view = View {
    link,
    frames,
    pages,
    tap: watching.tap,
    observer: watching.observer,
    logs_flush,
    native_cast,
    emulation: watching.emulation,
    tabs: Vec::new(),
    active: 0,
    watched: None,
    viewers: false,
    held: false,
    picked: None,
    cursor: Value::Null,
    failures: 0,
    last_activity: Instant::now(),
  };
  if view.native_cast.is_none() {
    view.refresh().await;
  }
  tokio::spawn(view.run(received, calls, done));
  Ok((Input::from_sender(requests), Scripts(scripts)))
}

struct View {
  link: Link,
  frames: watch::Sender<Option<Bytes>>,
  pages: watch::Sender<PageList>,
  tap: Option<FrameTap>,
  observer: Option<Observer>,
  /// Flush channel for the dedicated `Link::Host` logs-polling connection;
  /// when `Some`, `View::run` never runs `LOGS` on `self.link`.
  logs_flush: Option<mpsc::Sender<oneshot::Sender<()>>>,
  /// Native session-host screencast stream + viewer-active flag; when `Some`,
  /// frames and tab updates arrive via push instead of scripted polling.
  native_cast: Option<(super::ferridriver::Screencast, Arc<AtomicBool>)>,
  /// Mutable emulation state for the session.
  emulation: AppliedEmulation,
  /// Each tab's URL and title, in the order they opened.
  tabs: Vec<(String, String)>,
  /// The tab scripts and the MCP server's tools act on.
  active: usize,
  /// The tab the live view shows, which follows the one opened last until
  /// a viewer picks another.
  watched: Option<usize>,
  viewers: bool,
  /// A mouse button is down.
  held: bool,
  /// Where the dropdown last offered is: its tab and the point pressed.
  picked: Option<(usize, f64, f64)>,
  /// Where the last read of the pages' logs ended.
  cursor: Value,
  failures: u32,
  /// When user input last arrived, driving adaptive `Link::Mcp` frame cadence.
  last_activity: Instant,
}

impl View {
  fn shown(&self) -> usize {
    if self.native_cast.is_some() {
      let current = self.pages.borrow();
      return current
        .watched
        .as_deref()
        .and_then(|id| current.pages.iter().position(|tab| tab.id == id))
        .unwrap_or(0);
    }
    self.watched.unwrap_or(self.active)
  }

  async fn set_view(&mut self, width: u32, height: u32) {
    let was_viewing = self.viewers;
    self.viewers = width > 0 && height > 0;
    let mut need_capture = false;
    if let Some((cast, watched)) = &self.native_cast {
      watched.store(self.viewers, Ordering::Relaxed);
      if !self.viewers {
        self.frames.send_replace(None);
      } else if !was_viewing && self.frames.borrow().is_none() {
        if let Some(frame) = cast.last_frame() {
          self.frames.send_replace(Some(frame));
        } else {
          need_capture = true;
        }
      }
    }
    if need_capture {
      self.capture().await;
    }
  }

  fn frame_interval(&self) -> Duration {
    if self.last_activity.elapsed() < ACTIVE_WINDOW {
      FRAME_INTERVAL_ACTIVE
    } else {
      FRAME_INTERVAL_IDLE
    }
  }

  async fn run(
    mut self,
    mut requests: mpsc::Receiver<Request>,
    mut calls: mpsc::Receiver<Call>,
    done: oneshot::Sender<anyhow::Result<()>>,
  ) {
    let mut stream_ended = self.native_cast.as_mut().and_then(|(cast, _)| cast.take_ended());
    let (mut viewing, mut scripting) = (true, true);
    let mut next_frame = Instant::now() + self.frame_interval();
    let mut tabs_tick = tokio::time::interval(TABS_INTERVAL);
    tabs_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut deferred: Option<Request> = None;
    while viewing || scripting {
      if self.failures >= GONE_AFTER {
        let _ = done.send(Err(anyhow::anyhow!("the session's browser stopped answering")));
        return;
      }
      if let Some(request) = deferred.take() {
        let (request, next) = coalesce_request(request, &mut requests);
        deferred = next;
        self.request(request).await;
        continue;
      }
      let poll_frames = self.native_cast.is_none() && viewing && (self.viewers || self.tap.is_some());
      let poll_tabs = viewing && (self.native_cast.is_none() || (self.observer.is_some() && self.logs_flush.is_none()));
      let watch_stream = viewing && stream_ended.is_some();
      let ended = async {
        match &mut stream_ended {
          Some(rx) => rx.await.unwrap_or(Ok(())),
          None => std::future::pending().await,
        }
      };
      tokio::select! {
        biased;
        result = ended, if watch_stream => {
          let unsupported = result.as_ref().is_err_and(|error| {
            let message = format!("{error:#}");
            message.contains("not supported") || message.contains("Unsupported")
          });
          if unsupported {
            tracing::debug!(error = ?result, "native screencast unsupported; falling back to scripted screenshots");
            self.native_cast = None;
            stream_ended = None;
            self.refresh().await;
          } else {
            let _ = done.send(result);
            return;
          }
        },
        request = requests.recv(), if viewing => match request {
          None => viewing = false,
          Some(request) => {
            let (request, next) = coalesce_request(request, &mut requests);
            deferred = next;
            self.request(request).await;
          },
        },
        call = calls.recv(), if scripting => match call {
          None => scripting = false,
          Some((source, args, answer)) => {
            let _ = answer.send(self.link.run(source, args).await);
          },
        },
        () = tokio::time::sleep_until(next_frame), if poll_frames => {
          self.capture().await;
          next_frame = Instant::now() + self.frame_interval();
        },
        _ = tabs_tick.tick(), if poll_tabs => {
          if self.native_cast.is_none() {
            self.refresh().await;
          }
          if self.logs_flush.is_none() {
            self.logs().await;
          }
        },
      }
    }
  }

  async fn request(&mut self, request: Request) {
    if !matches!(request, Request::View(_, _) | Request::LastFrame(_)) {
      self.last_activity = Instant::now();
    }
    match request {
      Request::Dispatch(command, answer) => {
        let result = match &mut self.link {
          Link::Host(connection) => connection.dispatch(&command, None).await,
          Link::Mcp(_) => match input_of(&command, &mut self.held) {
            Some(Value::Array(mut input)) => {
              input.push(json!(self.shown()));
              self.link.run(INPUT, Value::Array(input)).await.map(|_| ())
            },
            _ => Ok(()),
          },
        };
        let _ = answer.send(result);
      },
      Request::View(width, height) => self.set_view(width, height).await,
      Request::WlandActive(_) => {},
      Request::LastFrame(answer) => {
        if self.native_cast.is_none() {
          self.capture().await;
          self.refresh().await;
        }
        if let Some(flush) = &self.logs_flush {
          let (tx, rx) = oneshot::channel();
          if flush.send(tx).await.is_ok() {
            let _ = tokio::time::timeout(CALL_TIMEOUT, rx).await;
          }
        } else {
          self.logs().await;
        }
        let _ = answer.send(());
      },
      Request::Select(id, done) => {
        self.select_tab(&id).await;
        let _ = done.send(());
      },
      Request::ClosePage(page, answer) => {
        let _ = answer.send(self.close_page(&page).await);
      },
      Request::PickerAt(x, y, answer) => {
        let index = self.shown();
        let picker = match self.link.run(PICK, json!([index, x, y, null])).await {
          Ok(found) if !found.is_null() => serde_json::from_value::<Picker>(found).ok(),
          Ok(_) => None,
          Err(error) => {
            tracing::debug!(error = %format!("{error:#}"), "could not look for a dropdown");
            None
          },
        };
        self.picked = picker.as_ref().map(|_| (index, x, y));
        let _ = answer.send(picker);
      },
      Request::Pick(choice, done) => {
        if let Some((index, x, y)) = self.picked.take()
          && let Err(error) = self.link.run(PICK, json!([index, x, y, choice])).await
        {
          tracing::debug!(error = %format!("{error:#}"), "could not choose an option");
        }
        let _ = done.send(());
      },
      Request::Navigate(url, answer) => {
        let _ = answer.send(self.chrome("navigate", Some(&url)).await);
      },
      Request::GoBack(answer) => {
        let _ = answer.send(self.chrome("back", None).await);
      },
      Request::GoForward(answer) => {
        let _ = answer.send(self.chrome("forward", None).await);
      },
      Request::Reload(answer) => {
        let _ = answer.send(self.chrome("reload", None).await);
      },
      Request::NewTab(url, answer) => {
        let result = self.chrome("new_tab", url.as_deref()).await;
        let _ = answer.send(result);
      },
      Request::SetEmulation(patch, answer) => {
        let _ = answer.send(Ok(self.emulate(&patch).await));
      },
    }
  }

  async fn chrome(&mut self, action: &str, url: Option<&str>) -> anyhow::Result<()> {
    let index = self.shown();
    let result = self.link.run(CHROME, json!([action, url, index])).await?;
    if result["ok"] == false {
      let notice = result["notice"]
        .as_str()
        .unwrap_or("this browser does not support that navigation action");
      anyhow::bail!("{notice}");
    }
    if action == "new_tab" {
      self.watched = None;
    }
    if self.native_cast.is_none() {
      self.refresh().await;
      if self.viewers {
        self.capture().await;
      }
    }
    Ok(())
  }

  async fn select_tab(&mut self, id: &str) {
    if self.native_cast.is_some()
      && let Link::Host(connection) = &mut self.link
    {
      if let Err(error) = connection.select_page(id).await {
        tracing::debug!(error = %format!("{error:#}"), "could not select tab");
      }
    } else if let Ok(index) = id.parse::<usize>()
      && index < self.tabs.len()
    {
      self.watched = Some(index);
      self.report();
      if self.viewers {
        self.capture().await;
      }
    }
  }

  async fn close_page(&mut self, page: &str) -> anyhow::Result<()> {
    if self.native_cast.is_some() {
      let current = self.pages.borrow().clone();
      if current.pages.len() <= 1 {
        anyhow::bail!("Cannot close the last remaining tab");
      }
      let Some(index) = current
        .pages
        .iter()
        .position(|tab| tab.id == page)
        .or_else(|| page.parse::<usize>().ok().filter(|&i| i < current.pages.len()))
      else {
        anyhow::bail!("no open tab matches {page}");
      };
      let was_watched = current.watched.as_deref() == Some(current.pages[index].id.as_str());
      let next_id = if index > 0 {
        current.pages[index - 1].id.clone()
      } else {
        current.pages[index + 1].id.clone()
      };
      let result = self.link.run(CHROME, json!(["close_page", null, index])).await?;
      if result["ok"] == false {
        let notice = result["notice"]
          .as_str()
          .unwrap_or("Cannot close the last remaining tab");
        anyhow::bail!("{notice}");
      }
      if was_watched && let Link::Host(connection) = &mut self.link {
        let _ = connection.select_page(&next_id).await;
      }
      return Ok(());
    }
    if self.tabs.len() <= 1 {
      anyhow::bail!("Cannot close the last remaining tab");
    }
    let Some(index) = page.parse::<usize>().ok().filter(|&i| i < self.tabs.len()) else {
      anyhow::bail!("no open tab matches {page}");
    };
    let prev_watched = self.shown();
    let result = self.link.run(CHROME, json!(["close_page", null, index])).await?;
    if result["ok"] == false {
      let notice = result["notice"]
        .as_str()
        .unwrap_or("Cannot close the last remaining tab");
      anyhow::bail!("{notice}");
    }
    if prev_watched == index {
      self.watched = Some(index.saturating_sub(1));
    } else if prev_watched > index {
      self.watched = Some(prev_watched - 1);
    }
    self.refresh().await;
    if self.viewers {
      self.capture().await;
    }
    Ok(())
  }

  async fn emulate(&mut self, patch: &SetEmulation) -> (EmulationState, Option<String>) {
    let index = self.shown();
    let outcome = match self.link.run(EMULATE, json!([patch, index])).await {
      Ok(value) => value,
      Err(error) => {
        return (
          self.emulation.to_state(),
          Some(format!("emulation change is not supported on this browser: {error:#}")),
        );
      },
    };
    let applied = &outcome["applied"];
    if applied["viewport"] == true
      && let Some(viewport) = patch.viewport
    {
      self.emulation.viewport = Some(viewport);
      if let Some(device) = &patch.device {
        self.emulation.device = (!device.is_empty()).then(|| device.clone());
      }
    }
    if applied["colorScheme"] == true
      && let Some(scheme) = patch.color_scheme
    {
      self.emulation.color_scheme = Some(scheme);
    }
    if applied["clearGeolocation"] == true {
      self.emulation.geolocation = None;
    } else if applied["geolocation"] == true
      && let Some(geo) = patch.geolocation
    {
      self.emulation.geolocation = Some(geo);
    }
    if applied["viewport"] == true && self.native_cast.is_none() && self.viewers {
      self.capture().await;
    }
    let unsupported: Vec<&str> = outcome["unsupported"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    let notice = (!unsupported.is_empty()).then(|| {
      format!(
        "some emulation settings are not supported mid-session on this browser: {}",
        unsupported.join(", ")
      )
    });
    (self.emulation.to_state(), notice)
  }

  async fn capture(&mut self) {
    let index = self.shown();
    match self.link.frame(index, index == self.active).await {
      Ok(jpeg) => {
        self.failures = 0;
        if let Some(viewport) = jpeg_size(&jpeg) {
          let jpeg_bytes = Bytes::from(jpeg);
          if let Some(tap) = &self.tap {
            tap(viewport, jpeg_bytes.clone());
          }
          self
            .frames
            .send_replace(Some(Bytes::from(encode_tagged_frame(viewport, &jpeg_bytes))));
        }
      },
      Err(error) => {
        self.failures += 1;
        tracing::debug!(error = %format!("{error:#}"), "could not screenshot the watched tab");
      },
    }
  }

  /// Reads the tabs. A tab opened since is shown, as the Chromium live view
  /// follows the page opened last; so is the active one when the tab shown
  /// closed.
  async fn refresh(&mut self) {
    match self.link.tabs().await {
      Ok((tabs, active)) => {
        self.failures = 0;
        let opened = tabs.len() > self.tabs.len() && !self.tabs.is_empty();
        if opened || self.watched.is_some_and(|watched| watched >= tabs.len()) {
          self.watched = None;
        }
        if let Some(observer) = &self.observer {
          let read: Vec<Tab<'_>> = tabs.iter().map(|(url, title)| Tab { url, title }).collect();
          observer.tabs(&read);
        }
        self.tabs = tabs;
        self.active = active;
        self.report();
      },
      Err(error) => {
        self.failures += 1;
        tracing::debug!(error = %format!("{error:#}"), "could not read the tabs");
      },
    }
  }

  async fn logs(&mut self) {
    let Some(observer) = &self.observer else {
      return;
    };
    match self.link.run(LOGS, json!([self.cursor])).await {
      Ok(mut read) => {
        observer.logs(&read);
        self.cursor = read["cursor"].take();
      },
      Err(error) => tracing::debug!(error = %format!("{error:#}"), "could not read what the pages logged"),
    }
  }

  /// Tells viewers the tabs, when they or the one shown changed.
  fn report(&self) {
    let list = PageList {
      pages: self
        .tabs
        .iter()
        .enumerate()
        .map(|(index, (url, title))| PageTab {
          id: index.to_string(),
          title: title.clone(),
          url: url.clone(),
        })
        .collect(),
      watched: (!self.tabs.is_empty()).then(|| self.shown().to_string()),
    };
    self.pages.send_if_modified(|current| {
      let changed = *current != list;
      if changed {
        *current = list;
      }
      changed
    });
  }
}

/// Coalesces any consecutive `MouseMove` or nearby `MouseWheel` requests
/// already queued in `requests` so `Link::Host` / `Link::Mcp` only executes
/// the merged gesture while preserving strict ordering before discrete events.
fn coalesce_request(first: Request, requests: &mut mpsc::Receiver<Request>) -> (Request, Option<Request>) {
  let Request::Dispatch(mut cmd, mut ans) = first else {
    return (first, None);
  };
  if !matches!(
    cmd,
    RecorderCommand::MouseMove { .. } | RecorderCommand::MouseWheel { .. }
  ) {
    return (Request::Dispatch(cmd, ans), None);
  }
  loop {
    let Ok(next) = requests.try_recv() else {
      return (Request::Dispatch(cmd, ans), None);
    };
    match (&mut cmd, next) {
      (
        RecorderCommand::MouseMove { x, y },
        Request::Dispatch(RecorderCommand::MouseMove { x: nx, y: ny }, next_ans),
      ) => {
        *x = nx;
        *y = ny;
        let _ = ans.send(Ok(()));
        ans = next_ans;
      },
      (
        RecorderCommand::MouseWheel { x, y, delta_x, delta_y },
        Request::Dispatch(
          RecorderCommand::MouseWheel {
            x: nx,
            y: ny,
            delta_x: ndx,
            delta_y: ndy,
          },
          next_ans,
        ),
      ) if (*x - nx).abs() <= 2.0 && (*y - ny).abs() <= 2.0 => {
        *x = nx;
        *y = ny;
        *delta_x += ndx;
        *delta_y += ndy;
        let _ = ans.send(Ok(()));
        ans = next_ans;
      },
      (_, other) => return (Request::Dispatch(cmd, ans), Some(other)),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_an_answer_from_either_transport() {
    let json = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
    assert_eq!(answer(json).unwrap()["result"]["ok"], true);
    let stream = "data: \nid: 0/0\nretry: 3000\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"n\":2}}\n\n";
    assert_eq!(answer(stream).unwrap()["result"]["n"], 2);
    assert!(answer("").is_none());
  }

  #[test]
  fn a_jpegs_size_is_its_start_of_frame() {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
    jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03]);
    jpeg.extend_from_slice(&[0; 8]);
    assert_eq!(
      jpeg_size(&jpeg),
      Some(Viewport {
        width: 800,
        height: 600
      })
    );
    assert_eq!(jpeg_size(&[0xFF, 0xD8, 0x00]), None);
  }

  #[test]
  fn only_a_drag_moves_the_pointer() {
    let mut held = false;
    assert!(input_of(&RecorderCommand::MouseMove { x: 1.0, y: 1.0 }, &mut held).is_none());
    let down = RecorderCommand::MouseDown {
      x: 1.0,
      y: 2.0,
      button: ferricheck_core::recording::MouseButton::Left,
      click_count: 1,
    };
    assert_eq!(
      input_of(&down, &mut held),
      Some(json!(["down", { "x": 1.0, "y": 2.0, "button": "left", "clickCount": 1 }]))
    );
    assert!(input_of(&RecorderCommand::MouseMove { x: 3.0, y: 3.0 }, &mut held).is_some());
    assert_eq!(
      input_of(&RecorderCommand::InsertText { text: "hi".to_owned() }, &mut held),
      Some(json!(["text", { "text": "hi" }]))
    );
  }

  #[test]
  fn the_mcp_servers_tab_list_names_the_default_contexts_tabs() {
    let text = "### Sessions\n**admin**\n  Page 0 (active): https://admin.example.com/ - Admin\n**default**\n  Page 0: https://shop.example.com/ - Shop - Home\n  Page 1 (active): about:blank - \n";
    let (tabs, active) = listed_tabs(text).unwrap();
    assert_eq!(
      tabs,
      vec![
        ("https://shop.example.com/".to_owned(), "Shop - Home".to_owned()),
        ("about:blank".to_owned(), String::new()),
      ]
    );
    assert_eq!(active, 1);
  }

  #[test]
  fn a_scripts_failure_is_its_error() {
    assert_eq!(
      script_value(&json!({ "status": "ok", "value": [1] })).unwrap(),
      json!([1])
    );
    let failed = script_value(&json!({ "status": "error", "error": { "message": "no such page" } }));
    assert_eq!(failed.unwrap_err().to_string(), "no such page");
  }
}
