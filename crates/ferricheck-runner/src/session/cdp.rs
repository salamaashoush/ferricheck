//! The live view of a served browser, over a `DevTools` connection of the
//! runner's own: it follows the page opened last (an agent's or a test's
//! context included), screencasts it, and dispatches the person's input
//! there. Its own connection, so the clients' connections are untouched.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use ferricheck_core::Viewport;
use ferricheck_core::recording::{MouseButton, RecorderCommand};
use ferricheck_core::session::encode_tagged_frame;
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

/// The longest one `DevTools` call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const SCREENCAST_QUALITY: u8 = 70;
/// Events waiting for the watcher; screencast frames never queue here.
const EVENT_QUEUE: usize = 64;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A `DevTools` connection: calls answered by id, events passed on.
#[derive(Clone)]
struct Cdp {
  writer: mpsc::Sender<Message>,
  pending: Pending,
  next: Arc<AtomicU64>,
  /// The newest frame of the watched page.
  frames: Arc<watch::Sender<Option<Vec<u8>>>>,
}

impl Cdp {
  async fn call(&self, method: &str, params: Value, session: Option<&str>) -> anyhow::Result<Value> {
    let id = self.next.fetch_add(1, Ordering::Relaxed);
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
      message["sessionId"] = Value::String(session.to_owned());
    }
    let (answer, answered) = oneshot::channel();
    self.pending.lock().insert(id, answer);
    if self
      .writer
      .send(Message::Text(message.to_string().into()))
      .await
      .is_err()
    {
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
enum Request {
  Dispatch(RecorderCommand, oneshot::Sender<anyhow::Result<()>>),
  /// A frame for the replay when the screencast has sent none of the page.
  LastFrame(oneshot::Sender<()>),
}

/// Where the person's input goes: the watcher, which knows the page.
pub(crate) struct Input(mpsc::Sender<Request>);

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
  /// It has shown nothing but a blank page yet.
  blank: bool,
}

/// A page that has loaded nothing yet.
fn is_blank(url: &str) -> bool {
  url.is_empty() || url == "about:blank"
}

/// The browser's pages after opening `url` (or a blank page when there is
/// none to watch) in `viewport`, the one to watch last: the page opened, or
/// else one that has loaded something. The browser lists its pages in no
/// promised order, and whoever drives the session (a recorder, a client)
/// may already have a page of its own beside a blank one.
/// Also answers whether that page has loaded anything yet.
async fn open_pages(cdp: &Cdp, url: Option<&str>, viewport: Option<Viewport>) -> anyhow::Result<(Vec<String>, bool)> {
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
  let mut loaded_last = !loaded.is_empty();
  let mut pages: Vec<String> = blank
    .into_iter()
    .chain(loaded)
    .filter_map(|info| info["targetId"].as_str().map(str::to_owned))
    .collect();
  if url.is_some() || pages.is_empty() {
    // Opened blank and then navigated: a page created on its URL starts
    // loading it before the runner's replay has attached to it, and the
    // replay would miss that first load.
    let created = cdp
      .call("Target.createTarget", json!({ "url": "about:blank" }), None)
      .await?;
    if let Some(target) = created["targetId"].as_str() {
      prepare(cdp, target, url, viewport).await?;
      pages.retain(|page| page != target);
      pages.push(target.to_owned());
      loaded_last = url.is_some();
    }
  }
  Ok((pages, loaded_last))
}

/// How the live view watches a browser.
pub(crate) struct Watching<'a> {
  /// The page to open, or none to watch what is there.
  pub url: Option<&'a str>,
  pub viewport: Option<Viewport>,
  /// Where every frame of the watched page also goes: the replay.
  pub tap: Option<super::evidence::FrameTap>,
}

/// Connects to the browser at `endpoint`, opens the page it is to watch (a
/// blank one when there is nothing to watch) and starts watching. `done` is
/// told when the browser goes.
pub(crate) async fn watch(
  endpoint: &str,
  local: &reqwest::Client,
  frames: watch::Sender<Option<Vec<u8>>>,
  watching: Watching<'_>,
  done: oneshot::Sender<anyhow::Result<()>>,
) -> anyhow::Result<Input> {
  let Watching { url, viewport, tap } = watching;
  let replay = tap.clone();
  let http = endpoint.replacen("ws://", "http://", 1);
  let socket = ferricheck_core::recording::websocket(local.get(http)).await?;
  let (mut sink, mut stream) = socket.split();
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
  };
  let watched = Arc::new(Mutex::new(Watched::default()));
  let (events_tx, mut events) = mpsc::channel::<Value>(EVENT_QUEUE);
  let reader = {
    let (pending, watched) = (cdp.pending.clone(), watched.clone());
    tokio::spawn(async move {
      while let Some(Ok(message)) = stream.next().await {
        let Message::Text(text) = message else {
          continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
          continue;
        };
        if let Some(id) = value["id"].as_u64() {
          if let Some(answer) = pending.lock().remove(&id) {
            let result = match value.get("error") {
              Some(error) => Err(error["message"].as_str().unwrap_or("failed").to_owned()),
              None => Ok(value["result"].clone()),
            };
            let _ = answer.send(result);
          }
          continue;
        }
        if value["method"] == "Page.screencastFrame" {
          frame(&value, &watched, &frames, &writer, tap.as_ref());
          continue;
        }
        // A target event lost to a full queue only delays following a page.
        let _ = events_tx.try_send(value);
      }
    })
  };
  let (mut pages, loaded) = open_pages(&cdp, url, viewport).await?;
  if let Some(last) = pages.last().cloned() {
    follow(&cdp, &watched, &last, !loaded).await;
  }
  let (input, mut commands) = mpsc::channel::<Request>(64);
  tokio::spawn(async move {
    let mut reader = reader;
    let ended = loop {
      tokio::select! {
        event = events.recv() => match event {
          Some(event) => on_event(&cdp, &watched, &mut pages, &event).await,
          None => break anyhow::anyhow!("the browser closed"),
        },
        command = commands.recv() => match command {
          Some(Request::Dispatch(command, answer)) => {
            let session = watched.lock().session.clone();
            let result = match session {
              Some(session) => dispatch(&cdp, &session, &command).await,
              None => Err(anyhow::anyhow!("there is no page to drive yet")),
            };
            let _ = answer.send(result);
          },
          Some(Request::LastFrame(answer)) => {
            if let Some(tap) = &replay
              && cdp.frames.borrow().is_none()
            {
              capture(&cdp, &watched, tap).await;
            }
            let _ = answer.send(());
          },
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

/// Gives the session's own page its viewport, on a `DevTools` session kept
/// for as long as the page lives: an override ends with the session that
/// set it, and the watching one moves from page to page.
/// Sizes the new page to `viewport` and sends it to `url`.
async fn prepare(cdp: &Cdp, target: &str, url: Option<&str>, viewport: Option<Viewport>) -> anyhow::Result<()> {
  if url.is_none() && viewport.is_none() {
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
  if let Some(viewport) = viewport {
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
  frames: &watch::Sender<Option<Vec<u8>>>,
  writer: &mpsc::Sender<Message>,
  tap: Option<&super::evidence::FrameTap>,
) {
  let Some(session) = value["sessionId"].as_str() else {
    return;
  };
  let params = &value["params"];
  let ack = json!({ "id": 0, "method": "Page.screencastFrameAck", "params": { "sessionId": params["sessionId"] },
                    "sessionId": session });
  let _ = writer.try_send(Message::Text(ack.to_string().into()));
  if watched.lock().session.as_deref() != Some(session) {
    return;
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
  frames.send_replace(Some(encode_tagged_frame(viewport, &jpeg)));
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
    cdp.frames.send_replace(Some(encode_tagged_frame(viewport, &jpeg)));
  }
}

/// Moves the screencast to `target`.
async fn follow(cdp: &Cdp, watched: &Mutex<Watched>, target: &str, blank: bool) {
  let previous = {
    let watched = watched.lock();
    if watched.target.as_deref() == Some(target) {
      return;
    }
    watched.session.clone()
  };
  // A viewer joining now waits for the new page rather than seeing the old.
  cdp.frames.send_replace(None);
  if let Some(session) = previous {
    let _ = cdp.call("Page.stopScreencast", json!({}), Some(&session)).await;
    let _ = cdp
      .call("Target.detachFromTarget", json!({ "sessionId": session }), None)
      .await;
  }
  let attached = cdp
    .call(
      "Target.attachToTarget",
      json!({ "targetId": target, "flatten": true }),
      None,
    )
    .await;
  let session = match attached {
    Ok(result) => result["sessionId"].as_str().map(str::to_owned),
    Err(error) => {
      tracing::debug!(error = %format!("{error:#}"), "could not watch a page");
      None
    },
  };
  let viewport = match &session {
    Some(session) => layout_viewport(cdp, session).await,
    None => None,
  };
  *watched.lock() = Watched {
    target: session.as_ref().map(|_| target.to_owned()),
    session: session.clone(),
    viewport,
    blank,
  };
  if let Some(session) = session {
    let started = cdp
      .call(
        "Page.startScreencast",
        json!({ "format": "jpeg", "quality": SCREENCAST_QUALITY, "everyNthFrame": 1 }),
        Some(&session),
      )
      .await;
    if let Err(error) = started {
      tracing::debug!(error = %format!("{error:#}"), "could not screencast a page");
    }
  }
}

/// Follows the page opened last as pages come and go.
async fn on_event(cdp: &Cdp, watched: &Mutex<Watched>, pages: &mut Vec<String>, event: &Value) {
  let info = &event["params"]["targetInfo"];
  match event["method"].as_str() {
    Some("Target.targetCreated") if info["type"] == "page" => {
      // Discovery announces the pages there already were, which are known.
      if let Some(target) = info["targetId"].as_str()
        && !pages.iter().any(|page| page == target)
      {
        pages.push(target.to_owned());
        follow(cdp, watched, target, is_blank(info["url"].as_str().unwrap_or_default())).await;
      }
    },
    // A page that loads something while the one watched has shown nothing
    // is the page in use: a recorder or a client drives a page of its own.
    Some("Target.targetInfoChanged") if info["type"] == "page" => {
      let (Some(target), Some(url)) = (info["targetId"].as_str(), info["url"].as_str()) else {
        return;
      };
      if is_blank(url) {
        return;
      }
      let watching_blank = {
        let mut current = watched.lock();
        if current.target.as_deref() == Some(target) {
          current.blank = false;
          false
        } else {
          current.blank
        }
      };
      if watching_blank && pages.iter().any(|page| page == target) {
        pages.retain(|page| page != target);
        pages.push(target.to_owned());
        follow(cdp, watched, target, false).await;
      }
    },
    Some("Target.targetDestroyed") => {
      let gone = event["params"]["targetId"].as_str().unwrap_or_default();
      pages.retain(|page| page != gone);
      // Watching nothing too: the page may have gone while being followed.
      let lost = watched.lock().target.as_deref().is_none_or(|watching| watching == gone);
      if lost {
        *watched.lock() = Watched::default();
        if let Some(last) = pages.last().cloned() {
          follow(cdp, watched, &last, true).await;
        }
      }
    },
    Some("Target.detachedFromTarget") => {
      let session = event["params"]["sessionId"].as_str();
      let watching = session.is_some() && watched.lock().session.as_deref() == session;
      if watching {
        *watched.lock() = Watched::default();
        if let Some(last) = pages.last().cloned() {
          follow(cdp, watched, &last, true).await;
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

/// What a DOM `key` is to `Input.dispatchKeyEvent`: its Windows virtual key
/// code and, for a key that types, its text.
fn key_info(key: &str) -> (u32, Option<String>) {
  let named = match key {
    "Enter" => Some((13, Some("\r"))),
    "Tab" => Some((9, None)),
    "Backspace" => Some((8, None)),
    "Escape" => Some((27, None)),
    "Delete" => Some((46, None)),
    "ArrowLeft" => Some((37, None)),
    "ArrowUp" => Some((38, None)),
    "ArrowRight" => Some((39, None)),
    "ArrowDown" => Some((40, None)),
    "Home" => Some((36, None)),
    "End" => Some((35, None)),
    "PageUp" => Some((33, None)),
    "PageDown" => Some((34, None)),
    "Shift" => Some((16, None)),
    "Control" => Some((17, None)),
    "Alt" => Some((18, None)),
    "Meta" => Some((91, None)),
    " " => Some((32, Some(" "))),
    _ => None,
  };
  if let Some((code, text)) = named {
    return (code, text.map(str::to_owned));
  }
  let mut chars = key.chars();
  match (chars.next(), chars.next()) {
    (Some(c), None) => {
      let upper = c.to_ascii_uppercase();
      let code = if upper.is_ascii_alphanumeric() {
        u32::from(upper)
      } else {
        0
      };
      (code, Some(c.to_string()))
    },
    _ => (0, None),
  }
}

/// Carries out a person's command on the watched page.
async fn dispatch(cdp: &Cdp, session: &str, command: &RecorderCommand) -> anyhow::Result<()> {
  let (method, params) = match command {
    RecorderCommand::MouseMove { x, y } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none" }),
    ),
    RecorderCommand::MouseDown {
      x,
      y,
      button: pressed,
      click_count,
    } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mousePressed", "x": x, "y": y, "button": button(*pressed), "clickCount": click_count }),
    ),
    RecorderCommand::MouseUp {
      x,
      y,
      button: released,
      click_count,
    } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseReleased", "x": x, "y": y, "button": button(*released), "clickCount": click_count }),
    ),
    RecorderCommand::MouseWheel { x, y, delta_x, delta_y } => (
      "Input.dispatchMouseEvent",
      json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": delta_x, "deltaY": delta_y }),
    ),
    RecorderCommand::KeyDown { key } => {
      let (code, text) = key_info(key);
      let params = match text {
        Some(text) => json!({ "type": "keyDown", "key": key, "text": text, "unmodifiedText": text,
                               "windowsVirtualKeyCode": code }),
        None => json!({ "type": "rawKeyDown", "key": key, "windowsVirtualKeyCode": code }),
      };
      ("Input.dispatchKeyEvent", params)
    },
    RecorderCommand::KeyUp { key } => {
      let (code, _) = key_info(key);
      (
        "Input.dispatchKeyEvent",
        json!({ "type": "keyUp", "key": key, "windowsVirtualKeyCode": code }),
      )
    },
    RecorderCommand::InsertText { text } => ("Input.insertText", json!({ "text": text })),
    RecorderCommand::Mode { .. }
    | RecorderCommand::Assert { .. }
    | RecorderCommand::Stop
    | RecorderCommand::Cancel
    | RecorderCommand::Extend { .. }
    | RecorderCommand::SaveState { .. } => {
      return Ok(());
    },
  };
  cdp.call(method, params, Some(session)).await.map(|_| ())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keys_type_what_they_type() {
    assert_eq!(key_info("Enter"), (13, Some("\r".to_owned())));
    assert_eq!(key_info("a"), (65, Some("a".to_owned())));
    assert_eq!(key_info("7"), (55, Some("7".to_owned())));
    assert_eq!(key_info("@"), (0, Some("@".to_owned())));
    assert_eq!(key_info("ArrowDown"), (40, None));
    assert_eq!(key_info("F13"), (0, None));
  }

  #[test]
  fn frames_of_the_watched_page_are_kept_and_acknowledged() {
    let (frames, mut seen) = watch::channel(None);
    let (writer, mut sent) = mpsc::channel(8);
    let watched = Mutex::new(Watched {
      target: Some("page-1".into()),
      session: Some("session-1".into()),
      viewport: None,
      blank: false,
    });
    let jpeg = base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8jpeg");
    let event = |session: &str| {
      json!({ "method": "Page.screencastFrame", "sessionId": session,
              "params": { "data": jpeg, "sessionId": 7, "metadata": { "deviceWidth": 800.0, "deviceHeight": 600.0 } } })
    };
    frame(&event("session-2"), &watched, &frames, &writer, None);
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
    frame(&event("session-1"), &watched, &frames, &writer, None);
    let tagged = seen.borrow_and_update().clone().unwrap();
    let Some(ferricheck_core::session::Binary::Frame(untagged)) = ferricheck_core::session::decode_binary(&tagged)
    else {
      panic!("a frame");
    };
    let (viewport, jpeg) = ferricheck_core::recording::decode_frame(untagged).unwrap();
    assert_eq!((viewport.width, viewport.height), (800, 600));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
  }
}
