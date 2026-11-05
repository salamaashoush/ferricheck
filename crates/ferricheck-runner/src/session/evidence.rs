//! A session's replay, recorded on the runner: frames of the page the live
//! view watches, at most one per interval unless input came between, and
//! from a `DevTools` connection of its own the pages every target opened,
//! their console and their network, without bodies. Everything it keeps is
//! redacted: the storage state's values and credential headers. At the end
//! the frames are one stored zip and the rest one gzipped JSON document,
//! uploaded through the job's artifact routes.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ferricheck_core::Viewport;
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, Frame, NetworkEntry, RequestPhases};
use ferricheck_core::session::{
  EVIDENCE_LOG, EvidenceLog, PageEvent, PageEventKind, REPLAY_CONTENT_TYPE, REPLAY_FRAMES, ReplayLimits,
  SessionEvidence, frame_entry,
};
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::secrets::Secrets;

const MAX_REQUESTS: usize = 5000;
const MAX_CONSOLE: usize = 2000;
const MAX_PAGES: usize = 1000;
const MAX_TEXT: usize = 4000;
/// The longest the end of a recording waits for its pages to answer.
const SETTLE_TIME: Duration = Duration::from_secs(5);

/// What the recorder has kept so far.
#[derive(Default)]
struct Kept {
  frames: Vec<Frame>,
  frame_bytes: u64,
  last_frame: Option<Instant>,
  input_since: bool,
  /// The newest frame not kept yet, kept once the interval passes, so the
  /// replay ends on what the page settled on rather than mid-change.
  pending: Option<(Viewport, Vec<u8>, u32)>,
  truncated: bool,
  pages: Vec<PageEvent>,
  /// Each page target, numbered in the order the session opened them.
  targets: HashMap<String, u32>,
  /// `DevTools` sessions of this connection on pages still open, by the
  /// target they attach.
  sessions: HashMap<String, String>,
  console: Vec<ConsoleEntry>,
  network: Vec<NetworkEntry>,
  /// Requests under way: their place in `network` and when they began on
  /// the browser's clock.
  requests: HashMap<String, (usize, f64)>,
}

/// One frame to write into the zip.
struct Written {
  entry: String,
  jpeg: Vec<u8>,
}

pub(crate) struct Recorder {
  kept: Arc<Mutex<Kept>>,
  limits: ReplayLimits,
  started: Instant,
  started_at: chrono::DateTime<chrono::Utc>,
  secrets: Arc<Secrets>,
  /// Where kept frames go to be written; taken at the end, which closes
  /// the writer's channel though the live view still holds the tap.
  frames: Arc<Mutex<Option<std::sync::mpsc::Sender<Written>>>>,
  writer: std::thread::JoinHandle<std::io::Result<()>>,
  dir: PathBuf,
  /// Asks the watcher to read every open page once more before the end.
  settle: oneshot::Sender<oneshot::Sender<()>>,
  watcher: tokio::task::JoinHandle<()>,
  flusher: tokio::task::JoinHandle<()>,
}

/// Where the live view's frames reach the recorder.
pub(crate) type FrameTap = Arc<dyn Fn(Viewport, &[u8]) + Send + Sync>;
/// What tells the recorder input reached the page.
pub(crate) type InputMark = Arc<dyn Fn() + Send + Sync>;

fn ms_since(started: Instant) -> u32 {
  u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)
}

fn cut(text: &str) -> String {
  if text.len() <= MAX_TEXT {
    return text.to_owned();
  }
  let mut end = MAX_TEXT;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  format!("{}…", &text[..end])
}

impl Recorder {
  /// Starts recording into `dir`, watching every page of the browser at
  /// `endpoint` over a connection of its own. `secrets` are the values it
  /// redacts.
  pub(crate) async fn start(
    endpoint: &str,
    local: &reqwest::Client,
    dir: &Path,
    limits: ReplayLimits,
    secrets: Secrets,
  ) -> anyhow::Result<Self> {
    tokio::fs::create_dir_all(dir).await?;
    let file = std::fs::File::create(dir.join(REPLAY_FRAMES))?;
    let (frames, written) = std::sync::mpsc::channel::<Written>();
    let writer = std::thread::spawn(move || {
      let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
      let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
      for frame in written {
        zip.start_file(frame.entry, options).map_err(std::io::Error::other)?;
        zip.write_all(&frame.jpeg)?;
      }
      zip.finish().map_err(std::io::Error::other)?.flush()
    });
    let kept = Arc::new(Mutex::new(Kept::default()));
    let started = Instant::now();
    let secrets = Arc::new(secrets);
    let socket = ferricheck_core::recording::websocket(local.get(endpoint.replacen("ws://", "http://", 1))).await?;
    let (settle, asked) = oneshot::channel();
    let watcher = tokio::spawn(watch(socket, kept.clone(), started, secrets.clone(), asked));
    let frames = Arc::new(Mutex::new(Some(frames)));
    let flusher = {
      let (kept, frames) = (kept.clone(), frames.clone());
      tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(u64::from(limits.frame_interval_ms)));
        loop {
          tick.tick().await;
          let mut kept = kept.lock();
          let due = kept
            .last_frame
            .is_some_and(|last| last.elapsed() >= Duration::from_millis(u64::from(limits.frame_interval_ms)));
          if due && let Some((viewport, jpeg, at_ms)) = kept.pending.take() {
            keep(&mut kept, &frames, limits, viewport, jpeg, at_ms);
          }
        }
      })
    };
    Ok(Self {
      kept,
      limits,
      started,
      started_at: chrono::Utc::now(),
      secrets,
      frames,
      writer,
      dir: dir.to_path_buf(),
      settle,
      watcher,
      flusher,
    })
  }

  /// Where the live view hands the recorder its frames: kept when the
  /// interval passed or input came since the last one, until the frames
  /// reach the size limit.
  pub(crate) fn tap(&self) -> FrameTap {
    let (kept, frames, limits, started) = (self.kept.clone(), self.frames.clone(), self.limits, self.started);
    Arc::new(move |viewport: Viewport, jpeg: &[u8]| {
      let mut kept = kept.lock();
      let due = kept.last_frame.is_none_or(|last| {
        kept.input_since || last.elapsed() >= Duration::from_millis(u64::from(limits.frame_interval_ms))
      });
      let at_ms = ms_since(started);
      if due {
        kept.pending = None;
        keep(&mut kept, &frames, limits, viewport, jpeg.to_vec(), at_ms);
      } else {
        kept.pending = Some((viewport, jpeg.to_vec(), at_ms));
      }
    })
  }

  /// What to call when a person's input reached the page: the next frame
  /// is kept whatever the interval, so the replay shows what it did.
  pub(crate) fn marker(&self) -> InputMark {
    let kept = self.kept.clone();
    Arc::new(move || kept.lock().input_since = true)
  }

  /// Ends the recording and uploads it as the job's artifacts; `None` when
  /// nothing could be kept.
  pub(crate) async fn finish(self, plane: &ControlPlane, job: Uuid) -> Option<SessionEvidence> {
    let (settled, answered) = oneshot::channel();
    if self.settle.send(settled).is_ok() {
      let _ = tokio::time::timeout(SETTLE_TIME, answered).await;
    }
    self.watcher.abort();
    self.flusher.abort();
    {
      let mut kept = self.kept.lock();
      if let Some((viewport, jpeg, at_ms)) = kept.pending.take() {
        keep(&mut kept, &self.frames, self.limits, viewport, jpeg, at_ms);
      }
    }
    self.frames.lock().take();
    let written = tokio::task::spawn_blocking(move || self.writer.join()).await;
    let frames_ok = matches!(written, Ok(Ok(Ok(()))));
    let kept = std::mem::take(&mut *self.kept.lock());
    let duration_ms = u64::from(ms_since(self.started));
    let mut log = EvidenceLog {
      started_at: self.started_at,
      frames: if frames_ok { kept.frames } else { Vec::new() },
      truncated: kept.truncated,
      pages: kept.pages,
      console: kept.console,
      network: kept.network,
    };
    for entry in &mut log.network {
      entry.url = self.secrets.redact(&entry.url);
    }
    let mut artifacts = Vec::new();
    if !log.frames.is_empty() {
      match plane
        .upload(job, REPLAY_FRAMES, REPLAY_CONTENT_TYPE, &self.dir.join(REPLAY_FRAMES))
        .await
      {
        Ok(artifact) => artifacts.push(artifact),
        Err(error) => {
          tracing::warn!(%job, error = %error, "could not upload a session's frames");
          log.frames.clear();
        },
      }
    }
    let path = self.dir.join(EVIDENCE_LOG);
    let packed = serde_json::to_vec(&log).ok().and_then(|json| {
      let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
      gz.write_all(&json).ok()?;
      gz.finish().ok()
    })?;
    tokio::fs::write(&path, packed).await.ok()?;
    match plane.upload(job, EVIDENCE_LOG, "application/gzip", &path).await {
      Ok(artifact) => artifacts.push(artifact),
      Err(error) => {
        tracing::warn!(%job, error = %error, "could not upload a session's replay");
        return None;
      },
    }
    Some(SessionEvidence {
      artifacts,
      frames: u32::try_from(log.frames.len()).unwrap_or(u32::MAX),
      truncated: log.truncated,
      pages: u32::try_from(log.pages.len()).unwrap_or(u32::MAX),
      console: u32::try_from(log.console.len()).unwrap_or(u32::MAX),
      requests: u32::try_from(log.network.len()).unwrap_or(u32::MAX),
      duration_ms,
    })
  }
}

/// Keeps a frame: written into the zip and named in the index, until the
/// frames reach the size limit.
fn keep(
  kept: &mut Kept,
  frames: &Mutex<Option<std::sync::mpsc::Sender<Written>>>,
  limits: ReplayLimits,
  viewport: Viewport,
  jpeg: Vec<u8>,
  at_ms: u32,
) {
  if kept.truncated {
    return;
  }
  if kept.frame_bytes + jpeg.len() as u64 > limits.max_bytes {
    kept.truncated = true;
    return;
  }
  let n = u32::try_from(kept.frames.len()).unwrap_or(u32::MAX);
  let entry = frame_entry(n);
  let size = jpeg.len() as u64;
  let sent = frames.lock().as_ref().is_some_and(|frames| {
    frames
      .send(Written {
        entry: entry.clone(),
        jpeg,
      })
      .is_ok()
  });
  if !sent {
    return;
  }
  kept.frame_bytes += size;
  kept.last_frame = Some(Instant::now());
  kept.input_since = false;
  kept.frames.push(Frame {
    trace: REPLAY_FRAMES.to_owned(),
    entry,
    at_ms,
    width: viewport.width,
    height: viewport.height,
  });
}

/// Reads the browser's targets and their pages' events into `kept` until
/// the connection closes or the recording ends. Asked to `settle`, it reads
/// every open page's frame tree and answers once all have: a page answers
/// after the events it sent before, so the end loses none of them.
async fn watch(
  socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  kept: Arc<Mutex<Kept>>,
  started: Instant,
  secrets: Arc<Secrets>,
  settle: oneshot::Receiver<oneshot::Sender<()>>,
) {
  let (mut sink, mut stream) = socket.split();
  let next = AtomicU64::new(1);
  let call = |method: &str, params: Value, session: Option<&str>| {
    let id = next.fetch_add(1, Ordering::Relaxed);
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
      message["sessionId"] = json!(session);
    }
    (id, Message::Text(message.to_string().into()))
  };
  let message = |method: &str, params: Value, session: Option<&str>| call(method, params, session).1;
  let setup = [
    message("Target.setDiscoverTargets", json!({ "discover": true }), None),
    message(
      "Target.setAutoAttach",
      json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
      None,
    ),
    message("Target.getTargets", json!({}), None),
  ];
  for message in setup {
    if sink.send(message).await.is_err() {
      return;
    }
  }
  let mut settle = Some(settle);
  let mut settling: Option<(oneshot::Sender<()>, HashSet<u64>)> = None;
  loop {
    let frame = tokio::select! {
      frame = stream.next() => frame,
      asked = async {
        match settle.as_mut() {
          Some(asked) => asked.await,
          None => std::future::pending().await,
        }
      }, if settle.is_some() => {
        settle = None;
        let Ok(settled) = asked else {
          continue;
        };
        let sessions: Vec<String> = kept.lock().sessions.keys().cloned().collect();
        let mut waiting = HashSet::new();
        for session in sessions {
          let (id, read) = call("Page.getFrameTree", json!({}), Some(&session));
          if sink.send(read).await.is_err() {
            return;
          }
          waiting.insert(id);
        }
        if waiting.is_empty() {
          let _ = settled.send(());
          return;
        }
        settling = Some((settled, waiting));
        continue;
      },
    };
    let Some(Ok(frame)) = frame else {
      return;
    };
    let Message::Text(text) = frame else {
      continue;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
      continue;
    };
    for (method, params, session) in take(&value, &kept, started, &secrets) {
      if sink.send(message(method, params, session.as_deref())).await.is_err() {
        return;
      }
    }
    if let (Some(id), Some((_, waiting))) = (value["id"].as_u64(), settling.as_mut())
      && waiting.remove(&id)
      && waiting.is_empty()
    {
      if let Some((settled, _)) = settling.take() {
        let _ = settled.send(());
      }
      return;
    }
  }
}

/// A call to make in answer to a message: its method, its parameters and
/// the `DevTools` session it goes to, if not the browser's.
type Call = (&'static str, Value, Option<String>);

/// The page whose `DevTools` session sent `value`.
fn page_of(kept: &Kept, value: &Value) -> Option<u32> {
  value["sessionId"]
    .as_str()
    .and_then(|session| kept.sessions.get(session))
    .and_then(|target| kept.targets.get(target).copied())
}

/// Takes the answer to one of the recorder's own calls.
fn answered(value: &Value, kept: &Mutex<Kept>, started: Instant, secrets: &Secrets) -> Vec<Call> {
  // The answer to `Target.getTargets`: pages already open, attached now.
  if let Some(infos) = value["result"]["targetInfos"].as_array() {
    return infos
      .iter()
      .filter(|info| info["type"] == "page")
      .filter_map(|info| info["targetId"].as_str())
      .map(|target| {
        (
          "Target.attachToTarget",
          json!({ "targetId": target, "flatten": true }),
          None,
        )
      })
      .collect();
  }
  if let Some(title) = value["result"]["result"]["value"]["replayTitle"]
    .as_str()
    .filter(|title| !title.is_empty())
  {
    let mut kept = kept.lock();
    if let Some(page) = page_of(&kept, value) {
      titled(&mut kept, page, None, title, secrets);
    }
    return Vec::new();
  }
  // A page's answer to `Page.getFrameTree`: where it is now. A page that
  // navigated while its events were being turned on sent no
  // `Page.frameNavigated` for it.
  if let Some(frame) = value["result"]["frameTree"].get("frame") {
    let mut kept = kept.lock();
    if let Some(page) = page_of(&kept, value) {
      let url = secrets.redact(frame["url"].as_str().unwrap_or_default());
      navigated(&mut kept, page, url, ms_since(started));
    }
  }
  Vec::new()
}

/// Takes one message into `kept`; answers the calls it leads to: attaching
/// the pages already open, and turning a newly attached page's events on.
fn take(value: &Value, kept: &Mutex<Kept>, started: Instant, secrets: &Secrets) -> Vec<Call> {
  if value.get("method").is_none() {
    return answered(value, kept, started, secrets);
  }
  let params = &value["params"];
  let at_ms = ms_since(started);
  let mut kept = kept.lock();
  let method = value["method"].as_str().unwrap_or_default();
  // Only the one session kept on each page reports for it; another that
  // attached alongside is let go below, and what it sent before is not
  // the page's twice.
  if let Some(session) = value["sessionId"].as_str()
    && !method.starts_with("Target.")
    && !kept.sessions.contains_key(session)
  {
    return Vec::new();
  }
  if method.starts_with("Runtime.") {
    console(&mut kept, method, params, at_ms, secrets);
    return Vec::new();
  }
  if method.starts_with("Network.") {
    network(&mut kept, method, params, at_ms, secrets);
    return Vec::new();
  }
  match value["method"].as_str() {
    Some("Target.attachedToTarget") if params["targetInfo"]["type"] == "page" => {
      return attached(&mut kept, params, at_ms, secrets);
    },
    Some("Target.targetDestroyed") => {
      if let Some(page) = params["targetId"]
        .as_str()
        .and_then(|target| kept.targets.get(target).copied())
        && kept.pages.len() < MAX_PAGES
      {
        kept.pages.push(PageEvent {
          at_ms,
          kind: PageEventKind::Closed,
          page,
          url: String::new(),
          title: None,
        });
      }
    },
    Some("Target.detachedFromTarget") => {
      if let Some(session) = params["sessionId"].as_str() {
        kept.sessions.remove(session);
      }
    },
    Some("Target.targetInfoChanged") => {
      let info = &params["targetInfo"];
      let url = info["url"].as_str().unwrap_or_default();
      // The browser names an untitled page by its URL; that is no title.
      if let (Some(page), Some(title)) = (
        info["targetId"]
          .as_str()
          .and_then(|target| kept.targets.get(target).copied()),
        info["title"]
          .as_str()
          .filter(|title| !title.is_empty() && !url.contains(title)),
      ) {
        titled(&mut kept, page, Some(url), title, secrets);
      }
    },
    // The browser tells no connection when a page's title changes, so the
    // page is asked once its document is in.
    Some("Page.domContentEventFired" | "Page.loadEventFired") => {
      if page_of(&kept, value).is_some()
        && let Some(session) = value["sessionId"].as_str()
      {
        return vec![(
          "Runtime.evaluate",
          json!({ "expression": TITLE_EXPRESSION, "returnByValue": true }),
          Some(session.to_owned()),
        )];
      }
    },
    Some("Page.frameNavigated") if params["frame"]["parentId"].is_null() => {
      if let Some(page) = page_of(&kept, value) {
        let url = secrets.redact(params["frame"]["url"].as_str().unwrap_or_default());
        navigated(&mut kept, page, url, at_ms);
      }
    },
    _ => {},
  }
  Vec::new()
}

/// What a page is asked for its title, answered in a shape no other call's
/// answer has.
const TITLE_EXPRESSION: &str = "({ replayTitle: document.title })";

/// Names the page `page` shows now `title`, if it still shows `url` (when
/// given): a title that arrives after the page moved on is the old page's.
fn titled(kept: &mut Kept, page: u32, url: Option<&str>, title: &str, secrets: &Secrets) {
  if let Some(last) = kept
    .pages
    .iter_mut()
    .rev()
    .find(|event| event.page == page && event.kind != PageEventKind::Closed)
    && url.is_none_or(|url| secrets.redact(url) == last.url)
  {
    last.title = Some(cut(&secrets.redact(title)));
  }
}

/// A page attached: kept, and its events turned on and its place read.
fn attached(kept: &mut Kept, params: &Value, at_ms: u32, secrets: &Secrets) -> Vec<Call> {
  let (Some(session), Some(target)) = (params["sessionId"].as_str(), params["targetInfo"]["targetId"].as_str()) else {
    return Vec::new();
  };
  // A page open before the recorder started is attached twice: by the
  // browser's auto-attach and by the recorder's own look at the pages
  // already open. Two sessions would log each of its requests twice.
  if kept.sessions.values().any(|attached| attached == target) {
    return vec![("Target.detachFromTarget", json!({ "sessionId": session }), None)];
  }
  kept.sessions.insert(session.to_owned(), target.to_owned());
  if !kept.targets.contains_key(target) {
    let page = u32::try_from(kept.targets.len()).unwrap_or(u32::MAX);
    kept.targets.insert(target.to_owned(), page);
    if kept.pages.len() < MAX_PAGES {
      let url = secrets.redact(params["targetInfo"]["url"].as_str().unwrap_or_default());
      kept.pages.push(PageEvent {
        at_ms,
        kind: PageEventKind::Opened,
        page,
        url,
        title: None,
      });
    }
  }
  ["Page.enable", "Network.enable", "Runtime.enable", "Page.getFrameTree"]
    .into_iter()
    .map(|method| (method, json!({}), Some(session.to_owned())))
    .collect()
}

/// A tab's top frame loaded `url`. A tab opened on its URL reports loading
/// it once more, and so does a reload; neither is a new page on the
/// replay's ruler.
fn navigated(kept: &mut Kept, page: u32, url: String, at_ms: u32) {
  if kept.pages.len() >= MAX_PAGES {
    return;
  }
  let last = kept
    .pages
    .iter()
    .rev()
    .find(|event| event.page == page && event.kind != PageEventKind::Closed);
  if last.is_some_and(|last| last.url == url) {
    return;
  }
  kept.pages.push(PageEvent {
    at_ms,
    kind: PageEventKind::Navigated,
    page,
    url,
    title: None,
  });
}

/// A page's console message or uncaught error.
fn console(kept: &mut Kept, method: &str, params: &Value, at_ms: u32, secrets: &Secrets) {
  match method {
    "Runtime.consoleAPICalled" if kept.console.len() < MAX_CONSOLE => {
      let text = params["args"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|arg| match &arg["value"] {
          Value::String(text) => text.clone(),
          Value::Null => arg["description"].as_str().unwrap_or_default().to_owned(),
          other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ");
      let level = match params["type"].as_str() {
        Some("warning") => "warning",
        Some("error" | "assert") => "error",
        Some("debug") => "debug",
        Some("info") => "info",
        _ => "log",
      };
      let location = params["stackTrace"]["callFrames"][0]["url"]
        .as_str()
        .filter(|url| !url.is_empty())
        .map(|url| {
          let line = params["stackTrace"]["callFrames"][0]["lineNumber"]
            .as_u64()
            .unwrap_or(0)
            + 1;
          secrets.redact(&format!("{url}:{line}"))
        });
      kept.console.push(ConsoleEntry {
        at_ms: Some(at_ms),
        source: ConsoleSource::Page,
        level: level.to_owned(),
        text: cut(&secrets.redact(&text)),
        location,
      });
    },
    "Runtime.exceptionThrown" if kept.console.len() < MAX_CONSOLE => {
      let details = &params["exceptionDetails"];
      let text = details["exception"]["description"]
        .as_str()
        .or(details["text"].as_str())
        .unwrap_or("uncaught exception");
      kept.console.push(ConsoleEntry {
        at_ms: Some(at_ms),
        source: ConsoleSource::Page,
        level: "error".to_owned(),
        text: cut(&secrets.redact(text)),
        location: details["url"].as_str().map(|url| secrets.redact(url)),
      });
    },
    _ => {},
  }
}

/// A step of one of the pages' requests.
fn network(kept: &mut Kept, method: &str, params: &Value, at_ms: u32, secrets: &Secrets) {
  match method {
    "Network.requestWillBeSent" => {
      let id = params["requestId"].as_str().unwrap_or_default().to_owned();
      let time = params["timestamp"].as_f64().unwrap_or(0.0);
      // A redirect answers the request before it with the hop's status.
      if let Some(redirect) = params.get("redirectResponse").filter(|redirect| redirect.is_object())
        && let Some((index, began)) = kept.requests.remove(&id)
      {
        let entry = &mut kept.network[index];
        entry.status = u16::try_from(redirect["status"].as_u64().unwrap_or(0)).unwrap_or(0);
        entry.duration_ms = ((time - began) * 1000.0).max(0.0);
        entry.response_headers = headers(&redirect["headers"], secrets);
      }
      if kept.network.len() >= MAX_REQUESTS {
        return;
      }
      let request = &params["request"];
      let index = kept.network.len();
      // Each hop of a redirect is an entry of its own under the browser's one
      // request id, so the entry is named by its place in the log instead.
      kept.network.push(NetworkEntry {
        id: format!("req-{index}"),
        method: request["method"].as_str().unwrap_or("GET").to_owned(),
        url: request["url"].as_str().unwrap_or_default().to_owned(),
        status: 0,
        failure: None,
        mime_type: String::new(),
        size_bytes: None,
        start_ms: at_ms,
        duration_ms: 0.0,
        phases: RequestPhases::default(),
        protocol: None,
        server_ip: None,
        step_id: None,
        request_headers: headers(&request["headers"], secrets),
        response_headers: Vec::new(),
      });
      kept.requests.insert(id, (index, time));
    },
    "Network.responseReceived" => {
      let response = &params["response"];
      let Some(&(index, _)) = params["requestId"].as_str().and_then(|id| kept.requests.get(id)) else {
        return;
      };
      let entry = &mut kept.network[index];
      entry.status = u16::try_from(response["status"].as_u64().unwrap_or(0)).unwrap_or(0);
      response["mimeType"]
        .as_str()
        .unwrap_or_default()
        .clone_into(&mut entry.mime_type);
      entry.protocol = response["protocol"].as_str().map(str::to_owned);
      entry.server_ip = response["remoteIPAddress"].as_str().map(str::to_owned);
      entry.response_headers = headers(&response["headers"], secrets);
      entry.phases = phases(&response["timing"]);
    },
    "Network.loadingFinished" => {
      if let Some((index, began)) = params["requestId"].as_str().and_then(|id| kept.requests.remove(id)) {
        let entry = &mut kept.network[index];
        entry.size_bytes = params["encodedDataLength"].as_u64();
        entry.duration_ms = ((params["timestamp"].as_f64().unwrap_or(began) - began) * 1000.0).max(0.0);
      }
    },
    "Network.loadingFailed" => {
      if let Some((index, began)) = params["requestId"].as_str().and_then(|id| kept.requests.remove(id)) {
        let entry = &mut kept.network[index];
        entry.failure = params["errorText"].as_str().map(str::to_owned);
        entry.status = 0;
        entry.duration_ms = ((params["timestamp"].as_f64().unwrap_or(began) - began) * 1000.0).max(0.0);
      }
    },
    _ => {},
  }
}

/// A request's or response's headers, credentials and secrets redacted.
fn headers(headers: &Value, secrets: &Secrets) -> Vec<(String, String)> {
  let mut list: Vec<(String, String)> = headers
    .as_object()
    .into_iter()
    .flatten()
    .map(|(name, value)| {
      let value = value.as_str().unwrap_or_default();
      (name.clone(), crate::exec::evidence::redact_header(name, value, secrets))
    })
    .collect();
  list.sort();
  list
}

/// The phases of a request from the response's timing, in milliseconds.
fn phases(timing: &Value) -> RequestPhases {
  let span = |start: &str, end: &str| {
    let (start, end) = (timing[start].as_f64()?, timing[end].as_f64()?);
    (start >= 0.0 && end >= start).then_some(end - start)
  };
  RequestPhases {
    dns: span("dnsStart", "dnsEnd"),
    connect: span("connectStart", "connectEnd"),
    tls: span("sslStart", "sslEnd"),
    wait: span("sendEnd", "receiveHeadersStart").or_else(|| span("sendEnd", "receiveHeadersEnd")),
    receive: None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn kept() -> Mutex<Kept> {
    Mutex::new(Kept::default())
  }

  fn event(method: &str, session: Option<&str>, params: &Value) -> Value {
    json!({ "method": method, "sessionId": session, "params": params })
  }

  fn attached(kept: &Mutex<Kept>, session: &str, target: &str) -> Vec<Call> {
    take(
      &event(
        "Target.attachedToTarget",
        None,
        &json!({ "sessionId": session, "targetInfo": { "type": "page", "targetId": target, "url": "about:blank" } }),
      ),
      kept,
      Instant::now(),
      &Secrets::new(Vec::new()),
    )
  }

  #[test]
  fn a_page_attached_twice_logs_its_requests_once() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new());
    assert_eq!(attached(&kept, "s1", "t1").len(), 4);
    let second = attached(&kept, "s2", "t1");
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].0, "Target.detachFromTarget");
    assert_eq!(second[0].1["sessionId"], "s2");
    for session in ["s1", "s2"] {
      take(
        &event(
          "Network.requestWillBeSent",
          Some(session),
          &json!({ "requestId": "r1", "timestamp": 10.0, "request": { "method": "GET", "url": "https://shop.example.com/" } }),
        ),
        &kept,
        started,
        &secrets,
      );
      take(
        &event(
          "Network.responseReceived",
          Some(session),
          &json!({ "requestId": "r1", "response": { "status": 200, "headers": {} } }),
        ),
        &kept,
        started,
        &secrets,
      );
    }
    let kept = kept.lock();
    assert_eq!(kept.network.len(), 1, "{:?}", kept.network);
    assert_eq!(kept.network[0].status, 200);
  }

  #[test]
  fn a_page_is_named_by_its_title_and_never_its_address() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new());
    attached(&kept, "s1", "t1");
    let at = |method: &str, params: Value| take(&event(method, Some("s1"), &params), &kept, started, &secrets);
    at(
      "Page.frameNavigated",
      json!({ "frame": { "url": "http://localhost:2295/" } }),
    );
    // The browser's placeholder for an untitled page is its address.
    take(
      &event(
        "Target.targetInfoChanged",
        None,
        &json!({ "targetInfo": { "targetId": "t1", "type": "page", "url": "http://localhost:2295/", "title": "localhost:2295" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(kept.lock().pages.last().unwrap().title, None);
    let asked = at("Page.domContentEventFired", json!({ "timestamp": 1.0 }));
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].0, "Runtime.evaluate");
    assert_eq!(asked[0].2.as_deref(), Some("s1"));
    take(
      &json!({ "id": 9, "sessionId": "s1", "result": { "result": { "type": "object", "value": { "replayTitle": "Acme shop" } } } }),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(kept.lock().pages.last().unwrap().title.as_deref(), Some("Acme shop"));
  }

  #[test]
  fn each_hop_of_a_redirect_is_an_entry_of_its_own() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new());
    attached(&kept, "s1", "t1");
    // The browser keeps one request id for every hop of a redirect.
    for (method, params) in [
      (
        "Network.requestWillBeSent",
        json!({ "requestId": "r2", "timestamp": 11.0, "request": { "method": "GET", "url": "https://shop.example.com/old" } }),
      ),
      (
        "Network.requestWillBeSent",
        json!({ "requestId": "r2", "timestamp": 11.1, "redirectResponse": { "status": 301, "headers": {} },
                "request": { "method": "GET", "url": "https://shop.example.com/new" } }),
      ),
    ] {
      take(&event(method, Some("s1"), &params), &kept, started, &secrets);
    }
    let kept = kept.lock();
    assert_eq!(kept.network.len(), 2);
    assert_ne!(
      kept.network[0].id, kept.network[1].id,
      "every entry has an id of its own"
    );
    assert_eq!(kept.network[0].status, 301);
    assert_eq!(kept.network[1].url, "https://shop.example.com/new");
  }

  #[test]
  fn pages_console_and_requests_are_kept_redacted() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new()).redacting("STORAGE_STATE", vec!["cookie-value-123".into()]);
    let enable = take(
      &event(
        "Target.attachedToTarget",
        None,
        &json!({ "sessionId": "s1", "targetInfo": { "type": "page", "targetId": "t1", "url": "about:blank" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(enable.len(), 4, "the page's events are turned on and read");
    take(
      &event(
        "Page.frameNavigated",
        Some("s1"),
        &json!({ "frame": { "url": "https://shop.example.com/cart?sid=cookie-value-123" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Page.frameNavigated",
        Some("s1"),
        &json!({ "frame": { "url": "https://shop.example.com/cart?sid=cookie-value-123" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Runtime.consoleAPICalled",
        Some("s1"),
        &json!({ "type": "warning", "args": [{ "type": "string", "value": "token cookie-value-123" }, { "type": "number", "value": 3 }] }),
      ),
      &kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({ "requestId": "r1", "timestamp": 10.0,
                "request": { "method": "GET", "url": "https://shop.example.com/api",
                             "headers": { "Authorization": "Bearer abc", "Accept": "application/json" } } }),
      ),
      &kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Network.responseReceived",
        Some("s1"),
        &json!({ "requestId": "r1", "response": { "status": 200, "mimeType": "application/json",
                "headers": { "Set-Cookie": "sid=x" } } }),
      ),
      &kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Network.loadingFinished",
        Some("s1"),
        &json!({ "requestId": "r1", "timestamp": 10.25, "encodedDataLength": 512 }),
      ),
      &kept,
      started,
      &secrets,
    );
    let kept = kept.lock();
    assert_eq!(kept.pages.len(), 2);
    assert_eq!(kept.pages[1].kind, PageEventKind::Navigated);
    assert_eq!(
      kept.pages[1].url,
      "https://shop.example.com/cart?sid=<secret>STORAGE_STATE</secret>"
    );
    assert_eq!(kept.console[0].level, "warning");
    assert_eq!(kept.console[0].text, "token <secret>STORAGE_STATE</secret> 3");
    let request = &kept.network[0];
    assert_eq!(request.status, 200);
    assert_eq!(request.size_bytes, Some(512));
    assert!((request.duration_ms - 250.0).abs() < 0.01);
    assert!(
      request
        .request_headers
        .contains(&("Authorization".to_owned(), "<secret>credentials</secret>".to_owned()))
    );
    assert!(
      request
        .response_headers
        .contains(&("Set-Cookie".to_owned(), "<secret>credentials</secret>".to_owned()))
    );
  }

  #[test]
  fn open_pages_are_attached() {
    let kept = kept();
    let calls = take(
      &json!({ "id": 3, "result": { "targetInfos": [
        { "type": "page", "targetId": "t1" },
        { "type": "service_worker", "targetId": "w1" },
      ] } }),
      &kept,
      Instant::now(),
      &Secrets::default(),
    );
    assert_eq!(
      calls,
      [(
        "Target.attachToTarget",
        json!({ "targetId": "t1", "flatten": true }),
        None
      )]
    );
  }

  /// A page created blank and sent to a site at once can commit the site
  /// before its `Page.enable` takes effect, and then sends no
  /// `Page.frameNavigated` for it at all. Its frame tree, read after,
  /// says where it went.
  #[test]
  fn a_navigation_made_while_the_events_turned_on_is_kept() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::default();
    let calls = take(
      &event(
        "Target.attachedToTarget",
        None,
        &json!({ "sessionId": "s1", "targetInfo": { "type": "page", "targetId": "t1", "url": "" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    let methods: Vec<&str> = calls.iter().map(|(method, _, _)| *method).collect();
    assert_eq!(
      methods,
      ["Page.enable", "Network.enable", "Runtime.enable", "Page.getFrameTree"],
      "where the page is is read once its events are on"
    );
    assert!(calls.iter().all(|(_, _, session)| session.as_deref() == Some("s1")));
    for _ in 0..2 {
      take(
        &json!({ "id": 7, "sessionId": "s1",
                 "result": { "frameTree": { "frame": { "id": "t1", "url": "http://127.0.0.1:4000/" } } } }),
        &kept,
        started,
        &secrets,
      );
    }
    take(
      &event(
        "Page.frameNavigated",
        Some("s1"),
        &json!({ "frame": { "url": "http://127.0.0.1:4000/" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    {
      let kept = kept.lock();
      let pages: Vec<(PageEventKind, &str)> = kept
        .pages
        .iter()
        .map(|event| (event.kind, event.url.as_str()))
        .collect();
      assert_eq!(
        pages,
        [
          (PageEventKind::Opened, ""),
          (PageEventKind::Navigated, "http://127.0.0.1:4000/")
        ]
      );
    }
    take(
      &event("Target.detachedFromTarget", None, &json!({ "sessionId": "s1" })),
      &kept,
      started,
      &secrets,
    );
    assert!(kept.lock().sessions.is_empty(), "a closed page is not read at the end");
  }
}
