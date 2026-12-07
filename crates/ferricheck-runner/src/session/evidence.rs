//! A session's replay, recorded on the runner: frames of the page the live
//! view watches, at most one per interval unless input came between, and
//! the pages every target opened, their console and their network, without
//! bodies: from a `DevTools` connection of its own on Chromium, and on
//! Firefox and `WebKit` from what the live view's scripts read. Everything it keeps is
//! redacted: the storage state's values and credential headers. The frames
//! are stored zips, numbered segments that go up through the job's artifact
//! routes as they fill, and the rest one gzipped JSON document, which goes
//! up at every checkpoint naming the frames already up: a runner that dies
//! takes only what came since the last one with it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ferricheck_core::Viewport;
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, Frame, NetworkEntry, RequestPhases};
use ferricheck_core::protocol::Artifact;
use ferricheck_core::recording::{MAX_LIVE_HEADERS, MAX_LIVE_TEXT, MAX_LIVE_URL, RunnerEvent};
use ferricheck_core::session::{
  EVIDENCE_LOG, EvidenceLog, PageEvent, PageEventKind, REPLAY_CONTENT_TYPE, ReplayLimits, SessionEvidence, frame_entry,
  replay_segment,
};
use ferricheck_core::text::clip_bytes;
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::{Mutex, RwLock};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::secrets::Secrets;

const MAX_REQUESTS: usize = 5000;
const MAX_CONSOLE: usize = 2000;
const MAX_PAGES: usize = 1000;
/// Maximum transient in-flight requests retained for live `DevTools`
/// correlation when not persisting to `kept.network` (live-only mode or
/// beyond `MAX_REQUESTS` in replay mode).
const MAX_IN_FLIGHT_REQUESTS: usize = 512;
const MAX_TEXT: usize = 4000;
/// Maximum byte length of a single header value streamed in live `DevTools` events.
const MAX_LIVE_HEADER_VALUE: usize = 256;
/// The longest the end of a recording waits for its pages to answer.
const SETTLE_TIME: Duration = Duration::from_secs(5);
/// How often what the replay kept goes up while the session runs.
const CHECKPOINT: Duration = Duration::from_secs(30);
/// The frames one segment holds before it goes up without waiting for the
/// next checkpoint.
const SEGMENT_BYTES: u64 = 8 * 1024 * 1024;
/// The longest an upload waits for the writer to close a segment.
const CLOSE_TIME: Duration = Duration::from_secs(10);

/// Where an in-flight request's entry lives: persisted in `Kept::network` for
/// replay upload, or held transiently for live `DevTools` correlation only.
enum InFlightTarget {
  Kept(usize),
  Live(Box<NetworkEntry>),
}

impl InFlightTarget {
  fn entry_mut<'a>(&'a mut self, network: &'a mut [NetworkEntry]) -> Option<&'a mut NetworkEntry> {
    match self {
      Self::Kept(index) => network.get_mut(*index),
      Self::Live(entry) => Some(entry),
    }
  }

  const fn is_live(&self) -> bool {
    matches!(self, Self::Live(_))
  }
}

struct InFlightRequest {
  target: InFlightTarget,
  began: f64,
  seq: u64,
}

struct FetchedRequest {
  target: InFlightTarget,
  seq: u64,
}

fn evict_oldest_live<V>(map: &mut FxHashMap<String, V>, live_seq: impl Fn(&V) -> Option<u64>) {
  if map.len() < MAX_IN_FLIGHT_REQUESTS {
    return;
  }
  let mut live_count = 0usize;
  let mut oldest: Option<(u64, String)> = None;
  for (key, value) in map.iter() {
    if let Some(seq) = live_seq(value) {
      live_count += 1;
      if oldest.as_ref().is_none_or(|(min_seq, _)| seq < *min_seq) {
        oldest = Some((seq, key.clone()));
      }
    }
  }
  if live_count >= MAX_IN_FLIGHT_REQUESTS
    && let Some((_, key)) = oldest
  {
    map.remove(&key);
  }
}

/// What the recorder has kept so far.
#[derive(Default)]
struct Kept {
  /// Live-only mode (`replay.is_none()`): stream live `DevTools` events
  /// without retaining completed console, network, or page history in RAM.
  live_only: bool,
  /// Monotonic counter for `NetworkEntry::id` across kept and live-only entries.
  next_request_id: u64,
  frames: Vec<Frame>,
  frame_bytes: u64,
  last_frame: Option<Instant>,
  /// The newest frame not kept yet, kept once the interval passes, so the
  /// replay ends on what the page settled on rather than mid-change.
  pending: Option<(Viewport, Bytes, u32)>,
  truncated: bool,
  /// The segment frames are written into now.
  segment: u32,
  segment_bytes: u64,
  /// The first frame of each segment begun.
  segments: Vec<u32>,
  pages: Vec<PageEvent>,
  /// Each page target, numbered in the order the session opened them.
  targets: FxHashMap<String, u32>,
  /// `DevTools` sessions of this connection on pages still open, by the
  /// target they attach.
  sessions: FxHashMap<String, String>,
  console: Vec<ConsoleEntry>,
  network: Vec<NetworkEntry>,
  /// Requests under way: where their entry lives and when they began on
  /// the browser's clock.
  requests: FxHashMap<String, InFlightRequest>,
  /// The tabs a script last read, in order: each one's page number and
  /// the URL it showed.
  tabs: Vec<(u32, String)>,
  /// Pages numbered from the tabs scripts read.
  tabs_opened: u32,
  /// In-flight requests scripts read, by the key the script names each by.
  fetched: FxHashMap<String, FetchedRequest>,
}

impl Kept {
  fn next_req_id(&mut self) -> (u64, String) {
    let seq = self.next_request_id;
    self.next_request_id = self.next_request_id.saturating_add(1);
    (seq, format!("req-{seq}"))
  }
}

/// What the zip writer is asked to do.
enum Write {
  /// Write a frame into segment `segment`, closing the one before.
  Frame { segment: u32, entry: String, jpeg: Bytes },
  /// Close the segment being written.
  Close,
}

/// Where kept frames go to be written, and what tells the uploads a
/// segment filled.
struct Sink {
  /// Taken at the end, which closes the writer's channel though the live
  /// view still holds the tap.
  frames: Mutex<Option<std::sync::mpsc::Sender<Write>>>,
  filled: Notify,
}

/// Replay persistence configuration; omit to run [`Recorder`] in live-only mode
/// (streaming redacted console & network events without writing zips or uploading).
pub(crate) struct ReplayTarget {
  pub dir: PathBuf,
  pub limits: ReplayLimits,
  pub plane: ControlPlane,
  pub job: Uuid,
}

pub(crate) struct Recorder {
  kept: Arc<Mutex<Kept>>,
  input_since: Arc<AtomicBool>,
  limits: Option<ReplayLimits>,
  started: Instant,
  started_at: chrono::DateTime<chrono::Utc>,
  /// What it redacts, which grows as secrets are typed while recording.
  secrets: Arc<RwLock<Secrets>>,
  live: Option<LiveSink>,
  sink: Option<Arc<Sink>>,
  writer: Option<std::thread::JoinHandle<std::io::Result<()>>>,
  /// Asks the watcher to read every open page once more before the end.
  settle: oneshot::Sender<oneshot::Sender<()>>,
  watcher: tokio::task::JoinHandle<()>,
  flusher: Option<tokio::task::JoinHandle<()>>,
  /// Uploads what was kept at every checkpoint, until told to stop, and
  /// hands back what went up.
  checkpoints: Option<tokio::task::JoinHandle<Uploads>>,
  stop: CancellationToken,
  /// Ends the tasks of a recorder dropped without finishing, as a
  /// discarded recording's is: nothing more of it goes up.
  _tasks: Vec<Abort>,
}

struct Abort(tokio::task::AbortHandle);

impl Drop for Abort {
  fn drop(&mut self) {
    self.0.abort();
  }
}

/// Where the live view's frames reach the recorder.
pub(crate) type FrameTap = Arc<dyn Fn(Viewport, Bytes) + Send + Sync>;
/// What tells the recorder input reached the page.
pub(crate) type InputMark = Arc<dyn Fn() + Send + Sync>;
/// What gives the recorder a value to redact as a name from now on, and
/// from everything it kept when it next writes it.
pub(crate) type Redact = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Where redacted, clipped live `DevTools` events (console & network) are streamed.
pub(crate) type LiveSink = Arc<dyn Fn(RunnerEvent) + Send + Sync>;

fn clip_live_console(entry: &ConsoleEntry) -> ConsoleEntry {
  ConsoleEntry {
    at_ms: entry.at_ms,
    source: entry.source,
    level: entry.level.clone(),
    text: clip_bytes(&entry.text, MAX_LIVE_TEXT),
    location: entry.location.as_deref().map(|loc| clip_bytes(loc, MAX_LIVE_URL)),
  }
}

fn clip_live_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
  headers
    .iter()
    .take(MAX_LIVE_HEADERS)
    .map(|(name, value)| (name.clone(), clip_bytes(value, MAX_LIVE_HEADER_VALUE)))
    .collect()
}

fn clip_live_network(entry: &NetworkEntry) -> NetworkEntry {
  NetworkEntry {
    id: entry.id.clone(),
    method: entry.method.clone(),
    url: clip_bytes(&entry.url, MAX_LIVE_URL),
    status: entry.status,
    failure: entry
      .failure
      .as_deref()
      .map(|failure| clip_bytes(failure, MAX_LIVE_TEXT)),
    mime_type: entry.mime_type.clone(),
    size_bytes: entry.size_bytes,
    start_ms: entry.start_ms,
    duration_ms: entry.duration_ms,
    phases: entry.phases,
    protocol: entry.protocol.clone(),
    server_ip: entry.server_ip.clone(),
    step_id: entry.step_id.clone(),
    request_headers: clip_live_headers(&entry.request_headers),
    response_headers: clip_live_headers(&entry.response_headers),
  }
}

fn ms_since(started: Instant) -> u32 {
  u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// Writes frames into the segments they name, each one a stored zip in
/// `dir`, and says how many segments are closed and whole.
fn write_segments(
  dir: &Path,
  written: &std::sync::mpsc::Receiver<Write>,
  closed: &watch::Sender<u32>,
) -> std::io::Result<()> {
  let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
  let mut open: Option<(u32, zip::ZipWriter<std::io::BufWriter<std::fs::File>>)> = None;
  let close = |open: &mut Option<(u32, zip::ZipWriter<std::io::BufWriter<std::fs::File>>)>| -> std::io::Result<()> {
    if let Some((segment, zip)) = open.take() {
      zip.finish().map_err(std::io::Error::other)?.flush()?;
      closed.send_replace(segment + 1);
    }
    Ok(())
  };
  for write in written {
    match write {
      Write::Frame { segment, entry, jpeg } => {
        if open.as_ref().is_some_and(|(writing, _)| *writing != segment) {
          close(&mut open)?;
        }
        if open.is_none() {
          let file = std::fs::File::create(dir.join(replay_segment(segment)))?;
          open = Some((segment, zip::ZipWriter::new(std::io::BufWriter::new(file))));
        }
        let Some((_, zip)) = &mut open else {
          continue;
        };
        zip.start_file(entry, options).map_err(std::io::Error::other)?;
        zip.write_all(&jpeg)?;
      },
      Write::Close => close(&mut open)?,
    }
  }
  close(&mut open)
}

/// What went up so far, and what is needed to send the rest.
struct Uploads {
  plane: ControlPlane,
  job: Uuid,
  dir: PathBuf,
  /// How many segments the writer closed.
  closed: watch::Receiver<u32>,
  /// The segments up, in order.
  artifacts: Vec<Artifact>,
}

impl Uploads {
  /// Uploads the segments before `through` not yet up, in order, as the
  /// writer closes them; stops at the first that will not go.
  async fn segments(&mut self, through: u32) {
    let _ = tokio::time::timeout(CLOSE_TIME, self.closed.wait_for(|closed| *closed >= through)).await;
    let closed = (*self.closed.borrow()).min(through);
    while let Ok(up) = u32::try_from(self.artifacts.len())
      && up < closed
    {
      let name = replay_segment(up);
      let path = self.dir.join(&name);
      match self.plane.upload(self.job, &name, REPLAY_CONTENT_TYPE, &path).await {
        Ok(artifact) => {
          self.artifacts.push(artifact);
          let _ = tokio::fs::remove_file(&path).await;
        },
        Err(error) => {
          tracing::warn!(job = %self.job, error = %error, segment = up, "could not upload a session's frames");
          return;
        },
      }
    }
  }

  /// Redacts, serializes, gzips (off the Tokio worker pool), and uploads `log`,
  /// holding only the frames of segments up.
  async fn log(&self, mut log: EvidenceLog, segments: &[u32], secrets: Secrets) -> Option<(Artifact, EvidenceLog)> {
    if let Some(first) = segments.get(self.artifacts.len()) {
      log.frames.truncate(usize::try_from(*first).unwrap_or(usize::MAX));
    }
    let path = self.dir.join(EVIDENCE_LOG);
    let (packed, log) = tokio::task::spawn_blocking(move || {
      redact_log(&mut log, &secrets);
      let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
      serde_json::to_writer(&mut gz, &log).ok()?;
      let packed = gz.finish().ok()?;
      Some((packed, log))
    })
    .await
    .ok()??;
    tokio::fs::write(&path, packed).await.ok()?;
    match self
      .plane
      .upload(self.job, EVIDENCE_LOG, "application/gzip", &path)
      .await
    {
      Ok(artifact) => Some((artifact, log)),
      Err(error) => {
        tracing::warn!(job = %self.job, error = %error, "could not upload a session's replay");
        None
      },
    }
  }
}

/// Clones the replay's current state without running redaction so callers can
/// drop `kept`'s lock before redacting and gzipping on a blocking thread.
fn snapshot_of(kept: &Kept, started_at: chrono::DateTime<chrono::Utc>, duration_ms: u64) -> EvidenceLog {
  EvidenceLog {
    started_at,
    duration_ms,
    frames: kept.frames.clone(),
    truncated: kept.truncated,
    pages: kept.pages.clone(),
    console: kept.console.clone(),
    network: kept.network.clone(),
  }
}

/// Redacts all secrets in-place across `log`. Text kept before a value became
/// one to redact (a secret typed while recording) is redacted here too.
fn redact_log(log: &mut EvidenceLog, secrets: &Secrets) {
  if !secrets.hides_anything() {
    return;
  }
  for page in &mut log.pages {
    secrets.redact_in_place(&mut page.url);
    if let Some(title) = &mut page.title {
      secrets.redact_in_place(title);
    }
  }
  for entry in &mut log.console {
    secrets.redact_in_place(&mut entry.text);
    if let Some(location) = &mut entry.location {
      secrets.redact_in_place(location);
    }
  }
  for entry in &mut log.network {
    secrets.redact_in_place(&mut entry.url);
    if let Some(failure) = &mut entry.failure {
      secrets.redact_in_place(failure);
    }
    for (_, value) in entry
      .request_headers
      .iter_mut()
      .chain(entry.response_headers.iter_mut())
    {
      secrets.redact_in_place(value);
    }
  }
}

/// What the replay holds now, redacted, written `duration_ms` into the
/// session. Text kept before a value became one to redact (a secret typed
/// while recording) is redacted here too.
#[cfg(test)]
fn log_of(kept: &Kept, started_at: chrono::DateTime<chrono::Utc>, duration_ms: u64, secrets: &Secrets) -> EvidenceLog {
  let mut log = snapshot_of(kept, started_at, duration_ms);
  redact_log(&mut log, secrets);
  log
}

/// Closes the segment being written, if it holds a frame, so it can go up.
fn rotate(kept: &mut Kept, sink: &Sink) {
  let begun = kept.segments.len() > usize::try_from(kept.segment).unwrap_or(usize::MAX);
  if !begun {
    return;
  }
  if let Some(frames) = sink.frames.lock().as_ref() {
    let _ = frames.send(Write::Close);
  }
  kept.segment += 1;
  kept.segment_bytes = 0;
}

type ReplayWorkers = (
  ReplayLimits,
  Arc<Sink>,
  std::thread::JoinHandle<std::io::Result<()>>,
  tokio::task::JoinHandle<()>,
  tokio::task::JoinHandle<Uploads>,
);

async fn start_replay(
  ReplayTarget {
    dir,
    limits,
    plane,
    job,
  }: ReplayTarget,
  kept: Arc<Mutex<Kept>>,
  input_since: Arc<AtomicBool>,
  started: Instant,
  started_at: chrono::DateTime<chrono::Utc>,
  secrets: Arc<RwLock<Secrets>>,
  stop: CancellationToken,
) -> anyhow::Result<ReplayWorkers> {
  tokio::fs::create_dir_all(&dir).await?;
  let (frames, written) = std::sync::mpsc::channel::<Write>();
  let (closed_tx, closed) = watch::channel(0);
  let writer = {
    let dir = dir.clone();
    std::thread::spawn(move || write_segments(&dir, &written, &closed_tx))
  };
  let sink = Arc::new(Sink {
    frames: Mutex::new(Some(frames)),
    filled: Notify::new(),
  });
  let flusher = {
    let (kept, sink, input_since) = (kept.clone(), sink.clone(), input_since.clone());
    tokio::spawn(async move {
      let mut tick = tokio::time::interval(Duration::from_millis(u64::from(limits.frame_interval_ms)));
      loop {
        tick.tick().await;
        let mut kept = kept.lock();
        let due = kept
          .last_frame
          .is_some_and(|last| last.elapsed() >= Duration::from_millis(u64::from(limits.frame_interval_ms)));
        if due && let Some((viewport, jpeg, at_ms)) = kept.pending.take() {
          keep(&mut kept, &input_since, &sink, limits, viewport, jpeg, at_ms);
        }
      }
    })
  };
  let uploads = Uploads {
    plane,
    job,
    dir,
    closed,
    artifacts: Vec::new(),
  };
  let checkpoints = {
    let sink = sink.clone();
    tokio::spawn(async move {
      let mut uploads = uploads;
      let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + CHECKPOINT, CHECKPOINT);
      loop {
        tokio::select! {
          () = stop.cancelled() => return uploads,
          _ = tick.tick() => {},
          () = sink.filled.notified() => {},
        }
        let (log, segments, through) = {
          let mut kept = kept.lock();
          rotate(&mut kept, &sink);
          let log = snapshot_of(&kept, started_at, u64::from(ms_since(started)));
          (log, kept.segments.clone(), kept.segment)
        };
        let secrets_snapshot = secrets.read().clone();
        uploads.segments(through).await;
        uploads.log(log, &segments, secrets_snapshot).await;
      }
    })
  };
  Ok((limits, sink, writer, flusher, checkpoints))
}

impl Recorder {
  /// Starts recording (when `replay` is `Some`) and/or live `DevTools`
  /// streaming (when `live` is `Some`), watching every page of the browser at
  /// `endpoint` over a connection of its own. `secrets` are the values it
  /// redacts. Without a `DevTools` endpoint (Firefox and `WebKit`) the
  /// pages, console and network come from the live view, through
  /// [`Recorder::observer`].
  pub(crate) async fn start(
    endpoint: Option<&str>,
    local: &reqwest::Client,
    replay: Option<ReplayTarget>,
    secrets: Secrets,
    live: Option<LiveSink>,
  ) -> anyhow::Result<Self> {
    let kept = Arc::new(Mutex::new(Kept {
      live_only: replay.is_none(),
      ..Kept::default()
    }));
    let input_since = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let started_at = chrono::Utc::now();
    let secrets = Arc::new(RwLock::new(secrets));
    let (settle, asked) = oneshot::channel::<oneshot::Sender<()>>();
    let watcher = match endpoint {
      Some(endpoint) => {
        let socket = ferricheck_core::recording::websocket(local.get(endpoint.replacen("ws://", "http://", 1))).await?;
        tokio::spawn(watch(
          socket,
          kept.clone(),
          started,
          secrets.clone(),
          live.clone(),
          asked,
        ))
      },
      None => tokio::spawn(async move {
        if let Ok(settled) = asked.await {
          let _ = settled.send(());
        }
      }),
    };
    let stop = CancellationToken::new();
    let mut tasks = vec![Abort(watcher.abort_handle())];
    let (limits, sink, writer, flusher, checkpoints) = match replay {
      Some(target) => {
        let (limits, sink, writer, flusher, checkpoints) = start_replay(
          target,
          kept.clone(),
          input_since.clone(),
          started,
          started_at,
          secrets.clone(),
          stop.clone(),
        )
        .await?;
        tasks.push(Abort(flusher.abort_handle()));
        tasks.push(Abort(checkpoints.abort_handle()));
        (Some(limits), Some(sink), Some(writer), Some(flusher), Some(checkpoints))
      },
      None => (None, None, None, None, None),
    };
    Ok(Self {
      kept,
      input_since,
      limits,
      started,
      started_at,
      secrets,
      live,
      sink,
      writer,
      settle,
      watcher,
      flusher,
      checkpoints,
      stop,
      _tasks: tasks,
    })
  }

  /// Where the live view hands the recorder its frames: kept when the
  /// interval passed or input came since the last one, until the frames
  /// reach the size limit. `None` in live-only mode (no replay limits).
  pub(crate) fn tap(&self) -> Option<FrameTap> {
    let (sink, limits) = (self.sink.as_ref()?.clone(), self.limits?);
    let (kept, input_since, started) = (self.kept.clone(), self.input_since.clone(), self.started);
    Some(Arc::new(move |viewport: Viewport, jpeg: Bytes| {
      let mut kept = kept.lock();
      let due = kept.last_frame.is_none_or(|last| {
        input_since.load(Ordering::Relaxed)
          || last.elapsed() >= Duration::from_millis(u64::from(limits.frame_interval_ms))
      });
      let at_ms = ms_since(started);
      if due {
        kept.pending = None;
        keep(&mut kept, &input_since, &sink, limits, viewport, jpeg, at_ms);
      } else {
        kept.pending = Some((viewport, jpeg, at_ms));
      }
    }))
  }

  /// What to call with a secret typed while recording, by its name.
  pub(crate) fn redactor(&self) -> Redact {
    let secrets = self.secrets.clone();
    Arc::new(move |name: &str, value: &str| {
      let mut secrets = secrets.write();
      *secrets = std::mem::take(&mut *secrets).redacting(name, vec![value.to_owned()]);
    })
  }

  /// Where a Firefox or `WebKit` live view hands the recorder the tabs and
  /// what their pages logged and requested.
  pub(crate) fn observer(&self) -> Observer {
    Observer {
      kept: self.kept.clone(),
      started: self.started,
      epoch_ms: std::time::SystemTime::from(self.started_at)
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0),
      secrets: self.secrets.clone(),
      live: self.live.clone(),
    }
  }

  /// What to call when a person's input reached the page: the next frame
  /// is kept whatever the interval, so the replay shows what it did.
  /// `None` in live-only mode (no replay limits).
  pub(crate) fn marker(&self) -> Option<InputMark> {
    self.limits?;
    let input_since = self.input_since.clone();
    Some(Arc::new(move || input_since.store(true, Ordering::Relaxed)))
  }

  /// Ends the recording and uploads what is not up yet; `None` when
  /// running in live-only mode or nothing could be kept.
  pub(crate) async fn finish(self) -> Option<SessionEvidence> {
    let (Some(limits), Some(sink), Some(writer), Some(flusher), Some(checkpoints)) =
      (self.limits, self.sink, self.writer, self.flusher, self.checkpoints)
    else {
      self.watcher.abort();
      self.stop.cancel();
      return None;
    };
    let (settled, answered) = oneshot::channel();
    if self.settle.send(settled).is_ok() {
      let _ = tokio::time::timeout(SETTLE_TIME, answered).await;
    }
    self.watcher.abort();
    flusher.abort();
    self.stop.cancel();
    let mut uploads = checkpoints.await.ok()?;
    {
      let mut kept = self.kept.lock();
      if let Some((viewport, jpeg, at_ms)) = kept.pending.take() {
        keep(&mut kept, &self.input_since, &sink, limits, viewport, jpeg, at_ms);
      }
      rotate(&mut kept, &sink);
    }
    sink.frames.lock().take();
    if !matches!(tokio::task::spawn_blocking(move || writer.join()).await, Ok(Ok(Ok(())))) {
      tracing::warn!(job = %uploads.job, "could not write a session's frames");
    }
    let kept = std::mem::take(&mut *self.kept.lock());
    let duration_ms = u64::from(ms_since(self.started));
    uploads.segments(kept.segment).await;
    let log = snapshot_of(&kept, self.started_at, duration_ms);
    let secrets_snapshot = self.secrets.read().clone();
    let (evidence, log) = uploads.log(log, &kept.segments, secrets_snapshot).await?;
    let up = uploads.artifacts.len();
    let mut artifacts = uploads.artifacts;
    artifacts.push(evidence);
    Some(SessionEvidence {
      artifacts,
      frames: u32::try_from(log.frames.len()).unwrap_or(u32::MAX),
      truncated: log.truncated,
      pages: u32::try_from(log.pages.len()).unwrap_or(u32::MAX),
      console: u32::try_from(log.console.len()).unwrap_or(u32::MAX),
      requests: u32::try_from(log.network.len()).unwrap_or(u32::MAX),
      duration_ms,
      segments: kept.segments.into_iter().take(up).collect(),
    })
  }
}

/// Keeps a frame: written into the segment being written and named in the
/// index, until the frames reach the size limit. A segment that filled
/// closes and goes up.
fn keep(
  kept: &mut Kept,
  input_since: &AtomicBool,
  sink: &Sink,
  limits: ReplayLimits,
  viewport: Viewport,
  jpeg: Bytes,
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
  let segment = kept.segment;
  let sent = sink.frames.lock().as_ref().is_some_and(|frames| {
    frames
      .send(Write::Frame {
        segment,
        entry: entry.clone(),
        jpeg,
      })
      .is_ok()
  });
  if !sent {
    return;
  }
  if kept.segments.len() <= usize::try_from(segment).unwrap_or(usize::MAX) {
    kept.segments.push(n);
  }
  kept.frame_bytes += size;
  kept.segment_bytes += size;
  kept.last_frame = Some(Instant::now());
  input_since.store(false, Ordering::Relaxed);
  kept.frames.push(Frame {
    trace: replay_segment(segment),
    entry,
    at_ms,
    width: viewport.width,
    height: viewport.height,
  });
  if kept.segment_bytes >= SEGMENT_BYTES {
    rotate(kept, sink);
    sink.filled.notify_one();
  }
}

/// Reads the browser's targets and their pages' events into `kept` until
/// the connection closes or the recording ends. Asked to `settle`, it reads
/// every open page's frame tree and answers once all have: a page answers
/// after the events it sent before, so the end loses none of them.
async fn watch(
  socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  kept: Arc<Mutex<Kept>>,
  started: Instant,
  secrets: Arc<RwLock<Secrets>>,
  live: Option<LiveSink>,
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
  let mut settling: Option<(oneshot::Sender<()>, FxHashSet<u64>)> = None;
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
        let mut waiting = FxHashSet::default();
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
    let (calls, emitted) = take(&value, &kept, started, &secrets.read());
    if let Some(live) = &live {
      for event in emitted {
        live(event);
      }
    }
    for (method, params, session) in calls {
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

/// What a Firefox or `WebKit` live view read with its scripts goes into
/// the replay through: the tabs as they stand, and the console messages,
/// uncaught errors and requests that came since the last read.
#[derive(Clone)]
pub(crate) struct Observer {
  kept: Arc<Mutex<Kept>>,
  started: Instant,
  /// When the recording started, in milliseconds since the epoch: the
  /// clock the pages' timestamps are on.
  epoch_ms: f64,
  secrets: Arc<RwLock<Secrets>>,
  live: Option<LiveSink>,
}

/// One tab as a script read it.
pub(crate) struct Tab<'a> {
  pub url: &'a str,
  pub title: &'a str,
}

impl Observer {
  /// The tabs, in the order they opened. A tab whose URL changed
  /// navigated; one gone from among them closed; one more at the end
  /// opened.
  pub(crate) fn tabs(&self, tabs: &[Tab<'_>]) {
    let at_ms = ms_since(self.started);
    let secrets = self.secrets.read();
    let mut kept = self.kept.lock();
    if kept.live_only {
      return;
    }
    let before = std::mem::take(&mut kept.tabs);
    let mut now: Vec<(u32, String)> = Vec::with_capacity(tabs.len());
    let mut was = 0;
    for (at, tab) in tabs.iter().enumerate() {
      let url = secrets.redact(tab.url);
      // More tabs stood from here on than stand now, and this one shows
      // something else: it closed.
      while was < before.len() && before.len() - was > tabs.len() - at && before[was].1 != url {
        let page = before[was].0;
        push_page(
          &mut kept,
          PageEvent {
            at_ms,
            kind: PageEventKind::Closed,
            page,
            url: String::new(),
            title: None,
          },
        );
        was += 1;
      }
      let page = if let Some((page, shown)) = before.get(was) {
        if *shown != url {
          navigated(&mut kept, *page, url.clone(), at_ms);
        }
        was += 1;
        *page
      } else {
        let page = kept.tabs_opened;
        kept.tabs_opened += 1;
        push_page(
          &mut kept,
          PageEvent {
            at_ms,
            kind: PageEventKind::Opened,
            page,
            url: url.clone(),
            title: None,
          },
        );
        page
      };
      if !tab.title.is_empty() && !tab.url.contains(tab.title) {
        titled(&mut kept, page, Some(tab.url), tab.title, &secrets);
      }
      now.push((page, url));
    }
    for (page, _) in before.iter().skip(was) {
      push_page(
        &mut kept,
        PageEvent {
          at_ms,
          kind: PageEventKind::Closed,
          page: *page,
          url: String::new(),
          title: None,
        },
      );
    }
    kept.tabs = now;
  }

  /// What a read of the pages' logs answered: `console` entries (`page`,
  /// `level`, `text`, `url`, `line`, `at`, the page's timestamp or 0 when
  /// the engine gives none) and `requests` (`key`, `method`, `url`,
  /// `start`, `status`, `failure`, `mime`, both sets of headers), a request
  /// read again under its key once it finished.
  pub(crate) fn logs(&self, read: &Value) {
    let at_ms = ms_since(self.started);
    let since = |at: Option<f64>| {
      at.filter(|at| *at > 0.0)
        .and_then(|at| Duration::try_from_secs_f64((at - self.epoch_ms).max(0.0) / 1000.0).ok())
        .map_or(at_ms, |since| u32::try_from(since.as_millis()).unwrap_or(u32::MAX))
    };
    let mut emitted = Vec::new();
    {
      let secrets = self.secrets.read();
      let mut kept = self.kept.lock();
      let kept = &mut *kept;
      for entry in read["console"].as_array().into_iter().flatten() {
        let level = match entry["level"].as_str() {
          Some("warning" | "warn") => "warning",
          Some("error" | "assert") => "error",
          Some("debug") => "debug",
          Some("info") => "info",
          _ => "log",
        };
        let location = entry["url"].as_str().filter(|url| !url.is_empty()).map(|url| {
          let line = entry["line"].as_u64().unwrap_or(0) + 1;
          secrets.redact(&format!("{url}:{line}"))
        });
        let console_entry = ConsoleEntry {
          at_ms: Some(since(entry["at"].as_f64())),
          source: ConsoleSource::Page,
          level: level.to_owned(),
          text: clip_bytes(&secrets.redact(entry["text"].as_str().unwrap_or_default()), MAX_TEXT),
          location,
        };
        if self.live.is_some() {
          emitted.push(RunnerEvent::Console {
            entry: clip_live_console(&console_entry),
          });
        }
        if !kept.live_only && kept.console.len() < MAX_CONSOLE {
          kept.console.push(console_entry);
        }
      }
      for entry in read["requests"].as_array().into_iter().flatten() {
        if let Some(event) = record_observer_request(
          kept,
          entry,
          since(entry["start"].as_f64()),
          &secrets,
          self.live.is_some(),
        ) {
          emitted.push(event);
        }
      }
    }
    if let Some(live) = &self.live {
      for event in emitted {
        live(event);
      }
    }
  }
}

fn apply_observer_response(network: &mut NetworkEntry, entry: &Value, secrets: &Secrets) -> (bool, bool) {
  let prev_status = network.status;
  let prev_failure = network.failure.clone();
  network.status = u16::try_from(entry["status"].as_u64().unwrap_or(0)).unwrap_or(0);
  network.failure = entry["failure"].as_str().map(|failure| secrets.redact(failure));
  entry["mime"]
    .as_str()
    .unwrap_or_default()
    .split(';')
    .next()
    .unwrap_or_default()
    .trim()
    .clone_into(&mut network.mime_type);
  network.response_headers = headers(&entry["responseHeaders"], secrets);
  let changed = network.status != prev_status || network.failure != prev_failure;
  let finished = entry["done"].as_bool() == Some(true) || network.status != 0 || network.failure.is_some();
  (changed, finished)
}

fn record_observer_request(
  kept: &mut Kept,
  entry: &Value,
  start_ms: u32,
  secrets: &Secrets,
  emit_live: bool,
) -> Option<RunnerEvent> {
  let key = entry["key"].as_str()?;
  if let Some(fetched) = kept.fetched.get_mut(key) {
    let Some(network) = fetched.target.entry_mut(&mut kept.network) else {
      kept.fetched.remove(key);
      return None;
    };
    let (changed, finished) = apply_observer_response(network, entry, secrets);
    let event = (emit_live && (changed || finished)).then(|| RunnerEvent::Network {
      entry: clip_live_network(network),
    });
    if finished {
      kept.fetched.remove(key);
    }
    return event;
  }
  let (seq, id) = kept.next_req_id();
  let mut network = NetworkEntry {
    id,
    method: entry["method"].as_str().unwrap_or("GET").to_owned(),
    url: secrets.redact(entry["url"].as_str().unwrap_or_default()),
    status: 0,
    failure: None,
    mime_type: String::new(),
    size_bytes: None,
    start_ms,
    duration_ms: 0.0,
    phases: RequestPhases::default(),
    protocol: None,
    server_ip: None,
    step_id: None,
    request_headers: headers(&entry["requestHeaders"], secrets),
    response_headers: Vec::new(),
  };
  let (_, finished) = apply_observer_response(&mut network, entry, secrets);
  let event = emit_live.then(|| RunnerEvent::Network {
    entry: clip_live_network(&network),
  });
  if !kept.live_only && kept.network.len() < MAX_REQUESTS {
    let index = kept.network.len();
    kept.network.push(network);
    if !finished {
      kept.fetched.insert(
        key.to_owned(),
        FetchedRequest {
          target: InFlightTarget::Kept(index),
          seq,
        },
      );
    }
  } else if !finished {
    evict_oldest_live(&mut kept.fetched, |req| req.target.is_live().then_some(req.seq));
    kept.fetched.insert(
      key.to_owned(),
      FetchedRequest {
        target: InFlightTarget::Live(Box::new(network)),
        seq,
      },
    );
  }
  event
}

fn push_page(kept: &mut Kept, event: PageEvent) {
  if !kept.live_only && kept.pages.len() < MAX_PAGES {
    kept.pages.push(event);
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

/// Takes one message into `kept`; answers the calls it leads to (attaching
/// pages already open, turning a newly attached page's events on) and any
/// live `DevTools` events to stream.
fn take(value: &Value, kept: &Mutex<Kept>, started: Instant, secrets: &Secrets) -> (Vec<Call>, Vec<RunnerEvent>) {
  if value.get("method").is_none() {
    return (answered(value, kept, started, secrets), Vec::new());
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
    return (Vec::new(), Vec::new());
  }
  if method.starts_with("Runtime.") {
    let emitted = console(&mut kept, method, params, at_ms, secrets);
    return (Vec::new(), emitted.into_iter().collect());
  }
  if method.starts_with("Network.") {
    let emitted = network(&mut kept, method, params, at_ms, secrets);
    return (Vec::new(), emitted);
  }
  match value["method"].as_str() {
    Some("Target.attachedToTarget") if params["targetInfo"]["type"] == "page" => {
      return (attached(&mut kept, params, at_ms, secrets), Vec::new());
    },
    Some("Target.targetDestroyed") => {
      if !kept.live_only
        && let Some(page) = params["targetId"]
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
      if kept.live_only {
        return (Vec::new(), Vec::new());
      }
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
      if !kept.live_only
        && page_of(&kept, value).is_some()
        && let Some(session) = value["sessionId"].as_str()
      {
        return (
          vec![(
            "Runtime.evaluate",
            json!({ "expression": TITLE_EXPRESSION, "returnByValue": true }),
            Some(session.to_owned()),
          )],
          Vec::new(),
        );
      }
    },
    Some("Page.frameNavigated") if params["frame"]["parentId"].is_null() => {
      if !kept.live_only
        && let Some(page) = page_of(&kept, value)
      {
        let url = secrets.redact(params["frame"]["url"].as_str().unwrap_or_default());
        navigated(&mut kept, page, url, at_ms);
      }
    },
    _ => {},
  }
  (Vec::new(), Vec::new())
}

/// What a page is asked for its title, answered in a shape no other call's
/// answer has.
const TITLE_EXPRESSION: &str = "({ replayTitle: document.title })";

/// Names the page `page` shows now `title`, if it still shows `url` (when
/// given): a title that arrives after the page moved on is the old page's.
fn titled(kept: &mut Kept, page: u32, url: Option<&str>, title: &str, secrets: &Secrets) {
  if kept.live_only {
    return;
  }
  if let Some(last) = kept
    .pages
    .iter_mut()
    .rev()
    .find(|event| event.page == page && event.kind != PageEventKind::Closed)
    && url.is_none_or(|url| secrets.redact(url) == last.url)
  {
    last.title = Some(clip_bytes(&secrets.redact(title), MAX_TEXT));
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
  if kept.live_only {
    return ["Network.enable", "Runtime.enable"]
      .into_iter()
      .map(|method| (method, json!({}), Some(session.to_owned())))
      .collect();
  }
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
  if kept.live_only || kept.pages.len() >= MAX_PAGES {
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
fn console(kept: &mut Kept, method: &str, params: &Value, at_ms: u32, secrets: &Secrets) -> Option<RunnerEvent> {
  let entry = match method {
    "Runtime.consoleAPICalled" => {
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
      ConsoleEntry {
        at_ms: Some(at_ms),
        source: ConsoleSource::Page,
        level: level.to_owned(),
        text: clip_bytes(&secrets.redact(&text), MAX_TEXT),
        location,
      }
    },
    "Runtime.exceptionThrown" => {
      let details = &params["exceptionDetails"];
      let text = details["exception"]["description"]
        .as_str()
        .or(details["text"].as_str())
        .unwrap_or("uncaught exception");
      ConsoleEntry {
        at_ms: Some(at_ms),
        source: ConsoleSource::Page,
        level: "error".to_owned(),
        text: clip_bytes(&secrets.redact(text), MAX_TEXT),
        location: details["url"].as_str().map(|url| secrets.redact(url)),
      }
    },
    _ => return None,
  };
  let live = RunnerEvent::Console {
    entry: clip_live_console(&entry),
  };
  if !kept.live_only && kept.console.len() < MAX_CONSOLE {
    kept.console.push(entry);
  }
  Some(live)
}

fn network_request_started(
  kept: &mut Kept,
  params: &Value,
  at_ms: u32,
  secrets: &Secrets,
  emitted: &mut Vec<RunnerEvent>,
) {
  let id = params["requestId"].as_str().unwrap_or_default().to_owned();
  let time = params["timestamp"].as_f64().unwrap_or(0.0);
  // A redirect answers the request before it with the hop's status.
  if let Some(redirect) = params.get("redirectResponse").filter(|redirect| redirect.is_object())
    && let Some(mut inflight) = kept.requests.remove(&id)
    && let Some(entry) = inflight.target.entry_mut(&mut kept.network)
  {
    entry.status = u16::try_from(redirect["status"].as_u64().unwrap_or(0)).unwrap_or(0);
    entry.duration_ms = ((time - inflight.began) * 1000.0).max(0.0);
    entry.response_headers = headers(&redirect["headers"], secrets);
    emitted.push(RunnerEvent::Network {
      entry: clip_live_network(entry),
    });
  }
  let request = &params["request"];
  let (seq, req_id) = kept.next_req_id();
  // Each hop of a redirect is an entry of its own under the browser's one
  // request id, so the entry is named by its monotonic counter instead.
  let entry = NetworkEntry {
    id: req_id,
    method: request["method"].as_str().unwrap_or("GET").to_owned(),
    url: secrets.redact(request["url"].as_str().unwrap_or_default()),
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
  };
  emitted.push(RunnerEvent::Network {
    entry: clip_live_network(&entry),
  });
  let target = if !kept.live_only && kept.network.len() < MAX_REQUESTS {
    let index = kept.network.len();
    kept.network.push(entry);
    InFlightTarget::Kept(index)
  } else {
    evict_oldest_live(&mut kept.requests, |req| req.target.is_live().then_some(req.seq));
    InFlightTarget::Live(Box::new(entry))
  };
  kept.requests.insert(
    id,
    InFlightRequest {
      target,
      began: time,
      seq,
    },
  );
}

/// A step of one of the pages' requests.
fn network(kept: &mut Kept, method: &str, params: &Value, at_ms: u32, secrets: &Secrets) -> Vec<RunnerEvent> {
  let mut emitted = Vec::new();
  match method {
    "Network.requestWillBeSent" => network_request_started(kept, params, at_ms, secrets, &mut emitted),
    "Network.responseReceived" => {
      let response = &params["response"];
      let Some(inflight) = params["requestId"].as_str().and_then(|id| kept.requests.get_mut(id)) else {
        return emitted;
      };
      let Some(entry) = inflight.target.entry_mut(&mut kept.network) else {
        return emitted;
      };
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
      if let Some(mut inflight) = params["requestId"].as_str().and_then(|id| kept.requests.remove(id))
        && let Some(entry) = inflight.target.entry_mut(&mut kept.network)
      {
        entry.size_bytes = params["encodedDataLength"].as_u64();
        entry.duration_ms =
          ((params["timestamp"].as_f64().unwrap_or(inflight.began) - inflight.began) * 1000.0).max(0.0);
        emitted.push(RunnerEvent::Network {
          entry: clip_live_network(entry),
        });
      }
    },
    "Network.loadingFailed" => {
      if let Some(mut inflight) = params["requestId"].as_str().and_then(|id| kept.requests.remove(id))
        && let Some(entry) = inflight.target.entry_mut(&mut kept.network)
      {
        entry.failure = params["errorText"].as_str().map(|text| secrets.redact(text));
        entry.status = 0;
        entry.duration_ms =
          ((params["timestamp"].as_f64().unwrap_or(inflight.began) - inflight.began) * 1000.0).max(0.0);
        emitted.push(RunnerEvent::Network {
          entry: clip_live_network(entry),
        });
      }
    },
    _ => {},
  }
  emitted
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

  /// A secret typed while recording becomes known after the page may have
  /// logged or requested it; what the replay writes is redacted all the
  /// same.
  #[test]
  fn a_secret_learned_later_is_redacted_from_what_was_kept_before() {
    let kept = kept();
    let started = Instant::now();
    let none = Secrets::default();
    attached(&kept, "s1", "t1");
    take(
      &event(
        "Runtime.consoleAPICalled",
        Some("s1"),
        &json!({ "type": "log", "args": [{ "type": "string", "value": "signing in with hunter2-typed" }] }),
      ),
      &kept,
      started,
      &none,
    );
    take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({ "requestId": "r1", "timestamp": 10.0,
                "request": { "method": "GET", "url": "https://shop.example.com/login?pw=hunter2-typed",
                             "headers": { "X-Debug": "hunter2-typed" } } }),
      ),
      &kept,
      started,
      &none,
    );
    let learned = Secrets::default().redacting("PASSWORD", vec!["hunter2-typed".into()]);
    let log = log_of(&kept.lock(), chrono::Utc::now(), 0, &learned);
    let written = serde_json::to_string(&log).unwrap();
    assert!(!written.contains("hunter2"), "{written}");
    assert!(written.contains("<secret>PASSWORD</secret>"), "{written}");
  }

  #[test]
  fn frames_go_up_in_segments_closed_as_they_fill_or_at_a_checkpoint() {
    let dir = std::env::temp_dir().join(format!("ferricheck-segments-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let (frames, written) = std::sync::mpsc::channel();
    let (closed_tx, closed) = watch::channel(0);
    let writer = {
      let dir = dir.clone();
      std::thread::spawn(move || write_segments(&dir, &written, &closed_tx))
    };
    let sink = Sink {
      frames: Mutex::new(Some(frames)),
      filled: Notify::new(),
    };
    let limits = ReplayLimits {
      max_bytes: 64 * 1024 * 1024,
      frame_interval_ms: 500,
    };
    let viewport = Viewport {
      width: 800,
      height: 600,
    };
    let mut kept = Kept::default();
    let input_since = AtomicBool::new(false);
    rotate(&mut kept, &sink);
    assert_eq!(kept.segment, 0, "a checkpoint with no frame since closes nothing");
    keep(
      &mut kept,
      &input_since,
      &sink,
      limits,
      viewport,
      Bytes::from_static(b"\xff\xd8first"),
      10,
    );
    rotate(&mut kept, &sink);
    let full = Bytes::from(vec![7u8; usize::try_from(SEGMENT_BYTES).unwrap()]);
    keep(&mut kept, &input_since, &sink, limits, viewport, full, 20);
    assert_eq!(kept.segment, 2, "a segment that filled closed without a checkpoint");
    keep(
      &mut kept,
      &input_since,
      &sink,
      limits,
      viewport,
      Bytes::from_static(b"\xff\xd8third"),
      30,
    );
    assert_eq!(kept.segments, [0, 1, 2]);
    let traces: Vec<&str> = kept.frames.iter().map(|frame| frame.trace.as_str()).collect();
    assert_eq!(traces, ["replay-0000.zip", "replay-0001.zip", "replay-0002.zip"]);
    sink.frames.lock().take();
    writer.join().unwrap().unwrap();
    assert_eq!(*closed.borrow(), 3);
    for (segment, n) in [(0, 0), (1, 1), (2, 2)] {
      let file = std::fs::File::open(dir.join(replay_segment(segment))).unwrap();
      let mut zip = zip::ZipArchive::new(file).unwrap();
      assert_eq!(zip.len(), 1);
      assert_eq!(zip.by_index(0).unwrap().name().unwrap(), frame_entry(n));
    }
    std::fs::remove_dir_all(&dir).ok();
  }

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
    .0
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
    let at = |method: &str, params: Value| take(&event(method, Some("s1"), &params), &kept, started, &secrets).0;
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
    let (enable, _) = take(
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
    let (calls, _) = take(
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
    let (calls, _) = take(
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

  fn observer() -> Observer {
    Observer {
      kept: Arc::new(kept()),
      started: Instant::now(),
      epoch_ms: 0.0,
      secrets: Arc::new(RwLock::new(Secrets::new(Vec::new()))),
      live: None,
    }
  }

  /// The tabs scripts read become the replay's pages: one more at the end
  /// opened, one whose URL changed navigated, one gone from among them
  /// closed, whichever it was.
  #[test]
  fn tabs_read_by_scripts_open_navigate_and_close_pages() {
    let observer = observer();
    let tab = |url| Tab { url, title: "" };
    observer.tabs(&[tab("https://shop.example.com/")]);
    observer.tabs(&[tab("https://shop.example.com/"), tab("https://help.example.com/")]);
    observer.tabs(&[
      Tab {
        url: "https://shop.example.com/cart",
        title: "Cart",
      },
      tab("https://help.example.com/"),
    ]);
    observer.tabs(&[tab("https://help.example.com/")]);
    observer.tabs(&[tab("https://help.example.com/")]);
    let kept = observer.kept.lock();
    let pages: Vec<(PageEventKind, u32, &str, Option<&str>)> = kept
      .pages
      .iter()
      .map(|event| (event.kind, event.page, event.url.as_str(), event.title.as_deref()))
      .collect();
    assert_eq!(
      pages,
      [
        (PageEventKind::Opened, 0, "https://shop.example.com/", None),
        (PageEventKind::Opened, 1, "https://help.example.com/", None),
        (
          PageEventKind::Navigated,
          0,
          "https://shop.example.com/cart",
          Some("Cart")
        ),
        (PageEventKind::Closed, 0, "", None),
      ]
    );
  }

  /// What the pages logged arrives once; a request read before it finished
  /// is the same entry when read again, its answer filled in.
  #[test]
  fn logs_read_by_scripts_keep_messages_and_finish_requests() {
    let observer = observer();
    let request = |status: Value, mime: Value| {
      json!({ "key": "GET https://shop.example.com/api 5", "method": "GET",
              "url": "https://shop.example.com/api", "start": 5.0, "status": status, "failure": null,
              "mime": mime, "requestHeaders": { "accept": "*/*" }, "responseHeaders": {} })
    };
    observer.logs(&json!({
      "console": [{ "level": "warning", "text": "cart loaded", "url": "https://shop.example.com/", "line": 0, "at": 0 }],
      "requests": [request(Value::Null, Value::Null)],
    }));
    observer.logs(&json!({
      "console": [],
      "requests": [request(json!(200), json!("application/json; charset=utf-8"))],
    }));
    let kept = observer.kept.lock();
    assert_eq!(kept.console.len(), 1);
    assert_eq!(kept.console[0].level, "warning");
    assert_eq!(kept.console[0].location.as_deref(), Some("https://shop.example.com/:1"));
    assert_eq!(kept.network.len(), 1);
    assert_eq!(kept.network[0].status, 200);
    assert_eq!(kept.network[0].mime_type, "application/json");
    assert_eq!(
      kept.network[0].request_headers,
      [("accept".to_owned(), "*/*".to_owned())]
    );
  }

  #[test]
  fn network_urls_and_failures_are_redacted_immediately_and_live_events_clipped() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new()).redacting("API_TOKEN", vec!["super-secret-999".into()]);
    attached(&kept, "s1", "t1");

    // Long console text should be clipped to MAX_LIVE_TEXT on live stream.
    let long_console = format!("secret super-secret-999 {}", "x".repeat(MAX_LIVE_TEXT + 500));
    let (_, console_events) = take(
      &event(
        "Runtime.consoleAPICalled",
        Some("s1"),
        &json!({ "type": "log", "args": [{ "type": "string", "value": long_console }] }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(console_events.len(), 1);
    let RunnerEvent::Console { entry: live_console } = &console_events[0] else {
      panic!("expected Console event");
    };
    assert!(!live_console.text.contains("super-secret-999"));
    assert!(live_console.text.contains("<secret>API_TOKEN</secret>"));
    assert!(live_console.text.len() <= MAX_LIVE_TEXT + 4);

    // Network request with secret in URL, > MAX_LIVE_HEADERS headers, oversized header value, and credential header.
    let mut raw_headers = serde_json::Map::new();
    raw_headers.insert("Authorization".into(), json!("Bearer raw-jwt"));
    for i in 0..(MAX_LIVE_HEADERS + 10) {
      raw_headers.insert(format!("X-H-{i:02}"), json!(format!("val-{}", "z".repeat(400))));
    }
    let long_url = format!(
      "https://api.example.com/auth?token=super-secret-999&pad={}",
      "a".repeat(MAX_LIVE_URL + 300)
    );
    let (_, start_events) = take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({
          "requestId": "r1",
          "timestamp": 1.0,
          "request": { "method": "GET", "url": long_url, "headers": Value::Object(raw_headers) }
        }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(start_events.len(), 1);
    let RunnerEvent::Network { entry: started_net } = &start_events[0] else {
      panic!("expected Network event on start");
    };
    assert!(!started_net.url.contains("super-secret-999"));
    assert!(started_net.url.contains("<secret>API_TOKEN</secret>"));
    assert!(started_net.url.len() <= MAX_LIVE_URL + 4);
    assert_eq!(started_net.request_headers.len(), MAX_LIVE_HEADERS);
    assert!(
      started_net
        .request_headers
        .contains(&("Authorization".to_owned(), "<secret>credentials</secret>".to_owned()))
    );
    assert!(
      started_net
        .request_headers
        .iter()
        .all(|(_, v)| v.len() <= MAX_LIVE_HEADER_VALUE + 4)
    );
    // Stored entry must ALSO be immediately redacted on insert.
    assert!(!kept.lock().network[0].url.contains("super-secret-999"));
  }

  #[test]
  fn network_failure_redirect_and_finish_stream_redacted_events() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::new(Vec::new()).redacting("API_TOKEN", vec!["super-secret-999".into()]);
    attached(&kept, "s1", "t1");

    take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({ "requestId": "r1", "timestamp": 1.0, "request": { "method": "GET", "url": "https://a.example/fail" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    // Network failure redacts secret in errorText immediately and emits Network event.
    let (_, fail_events) = take(
      &event(
        "Network.loadingFailed",
        Some("s1"),
        &json!({ "requestId": "r1", "timestamp": 1.2, "errorText": "ERR_FAILED super-secret-999" }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(fail_events.len(), 1);
    let RunnerEvent::Network { entry: failed_net } = &fail_events[0] else {
      panic!("expected Network event on failure");
    };
    let failure = failed_net.failure.as_deref().unwrap();
    assert!(!failure.contains("super-secret-999"));
    assert!(failure.contains("<secret>API_TOKEN</secret>"));
    assert_eq!(kept.lock().network[0].failure.as_deref(), Some(failure));

    // Redirect emits both the completed hop and the new hop.
    let (_, redir_start) = take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({ "requestId": "r2", "timestamp": 2.0, "request": { "method": "GET", "url": "https://a.example/old" } }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(redir_start.len(), 1);
    let (_, redir_hop) = take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({
          "requestId": "r2",
          "timestamp": 2.1,
          "redirectResponse": { "status": 302, "headers": {} },
          "request": { "method": "GET", "url": "https://a.example/new" }
        }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(redir_hop.len(), 2, "redirect emits completed previous hop and new hop");
    let (_, finish_events) = take(
      &event(
        "Network.loadingFinished",
        Some("s1"),
        &json!({ "requestId": "r2", "timestamp": 2.3, "encodedDataLength": 128 }),
      ),
      &kept,
      started,
      &secrets,
    );
    assert_eq!(finish_events.len(), 1);
  }

  #[tokio::test]
  async fn live_only_recorder_streams_without_writing_replay() {
    let streamed = Arc::new(Mutex::new(Vec::<RunnerEvent>::new()));
    let sink: LiveSink = {
      let streamed = streamed.clone();
      Arc::new(move |event| streamed.lock().push(event))
    };
    let secrets = Secrets::new(Vec::new()).redacting("TOK", vec!["tok-live-secret".into()]);
    let client = reqwest::Client::new();
    let recorder = Recorder::start(None, &client, None, secrets, Some(sink)).await.unwrap();
    assert!(recorder.tap().is_none(), "live-only mode has no frame tap");
    assert!(recorder.marker().is_none(), "live-only mode has no input marker");

    let observer = recorder.observer();
    observer.logs(&json!({
      "console": [{ "level": "info", "text": "hi tok-live-secret", "url": "", "line": 0, "at": 0 }],
      "requests": [{
        "key": "k1",
        "method": "GET",
        "url": "https://example.com/?t=tok-live-secret",
        "start": 1.0,
        "status": 0,
        "failure": "ERR tok-live-secret",
        "mime": "",
        "requestHeaders": { "Cookie": "sid=abc" },
        "responseHeaders": {},
        "done": true
      }]
    }));
    let events = streamed.lock().clone();
    assert_eq!(events.len(), 2);
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains("tok-live-secret"), "{serialized}");
    assert!(!serialized.contains("sid=abc"), "{serialized}");
    assert!(serialized.contains("<secret>TOK</secret>"), "{serialized}");

    assert!(recorder.finish().await.is_none(), "live-only mode uploads no replay");
  }

  #[test]
  fn live_only_cdp_streams_past_caps_and_keeps_history_empty() {
    let live_kept = Mutex::new(Kept {
      live_only: true,
      ..Kept::default()
    });
    let started = Instant::now();
    let secrets = Secrets::default();
    let calls = attached(&live_kept, "s1", "t1");
    let methods: Vec<&str> = calls.iter().map(|(m, _, _)| *m).collect();
    assert_eq!(methods, ["Network.enable", "Runtime.enable"]);

    let mut console_emitted = 0usize;
    for i in 0..(MAX_CONSOLE + 25) {
      let (_, events) = take(
        &event(
          "Runtime.consoleAPICalled",
          Some("s1"),
          &json!({ "type": "log", "args": [{ "type": "string", "value": format!("msg-{i}") }] }),
        ),
        &live_kept,
        started,
        &secrets,
      );
      console_emitted += events.len();
    }
    assert_eq!(console_emitted, MAX_CONSOLE + 25);

    // Request start -> response -> finish correlates under one id and leaves kept empty.
    let (_, start_ev) = take(
      &event(
        "Network.requestWillBeSent",
        Some("s1"),
        &json!({ "requestId": "req-live", "timestamp": 1.0, "request": { "method": "GET", "url": "https://a.example/ok" } }),
      ),
      &live_kept,
      started,
      &secrets,
    );
    take(
      &event(
        "Network.responseReceived",
        Some("s1"),
        &json!({ "requestId": "req-live", "response": { "status": 200, "mimeType": "text/plain", "headers": {} } }),
      ),
      &live_kept,
      started,
      &secrets,
    );
    let (_, finish_ev) = take(
      &event(
        "Network.loadingFinished",
        Some("s1"),
        &json!({ "requestId": "req-live", "timestamp": 1.2, "encodedDataLength": 99 }),
      ),
      &live_kept,
      started,
      &secrets,
    );
    let (RunnerEvent::Network { entry: started_req }, RunnerEvent::Network { entry: finished_req }) =
      (&start_ev[0], &finish_ev[0])
    else {
      panic!("expected Network events");
    };
    assert_eq!(started_req.id, finished_req.id);
    assert_eq!(finished_req.status, 200);
    assert_eq!(finished_req.size_bytes, Some(99));
    {
      let guard = live_kept.lock();
      assert_eq!(guard.console.len(), 0);
      assert_eq!(guard.network.len(), 0);
      assert_eq!(guard.pages.len(), 0);
      assert_eq!(guard.requests.len(), 0);
    }

    // Never-finishing requests stay bounded at MAX_IN_FLIGHT_REQUESTS.
    for i in 0..(MAX_IN_FLIGHT_REQUESTS + 30) {
      take(
        &event(
          "Network.requestWillBeSent",
          Some("s1"),
          &json!({ "requestId": format!("hang-{i}"), "timestamp": 2.0, "request": { "method": "GET", "url": "https://a.example/hang" } }),
        ),
        &live_kept,
        started,
        &secrets,
      );
    }
    {
      let guard = live_kept.lock();
      assert_eq!(guard.network.len(), 0);
      assert_eq!(guard.requests.len(), MAX_IN_FLIGHT_REQUESTS);
    }
  }

  #[tokio::test]
  async fn live_only_observer_streams_past_caps_and_keeps_history_empty() {
    let streamed = Arc::new(Mutex::new(Vec::<RunnerEvent>::new()));
    let sink: LiveSink = {
      let streamed = streamed.clone();
      Arc::new(move |ev| streamed.lock().push(ev))
    };
    let client = reqwest::Client::new();
    let recorder = Recorder::start(None, &client, None, Secrets::default(), Some(sink))
      .await
      .unwrap();
    let observer = recorder.observer();
    observer.tabs(&[Tab {
      url: "https://example.com/",
      title: "Example",
    }]);
    let console_batch: Vec<Value> = (0..(MAX_CONSOLE + 10))
      .map(|i| json!({ "level": "log", "text": format!("obs-{i}"), "url": "", "line": 0, "at": 0 }))
      .collect();
    observer.logs(&json!({
      "console": console_batch,
      "requests": [{
        "key": "k-pending",
        "method": "GET",
        "url": "https://example.com/data",
        "start": 1.0,
        "status": null,
        "failure": null,
        "mime": null,
        "requestHeaders": {},
        "responseHeaders": {},
        "done": false
      }]
    }));
    observer.logs(&json!({
      "console": [],
      "requests": [{
        "key": "k-pending",
        "method": "GET",
        "url": "https://example.com/data",
        "start": 1.0,
        "status": 201,
        "failure": null,
        "mime": "application/json",
        "requestHeaders": {},
        "responseHeaders": {},
        "done": true
      }]
    }));
    let events = streamed.lock().clone();
    assert_eq!(events.len(), MAX_CONSOLE + 10 + 2);
    let (RunnerEvent::Network { entry: obs_start }, RunnerEvent::Network { entry: obs_done }) =
      (&events[MAX_CONSOLE + 10], &events[MAX_CONSOLE + 11])
    else {
      panic!("expected two correlated Observer network events");
    };
    assert_eq!(obs_start.id, obs_done.id);
    assert_eq!(obs_done.status, 201);
    {
      let guard = recorder.kept.lock();
      assert_eq!(guard.console.len(), 0);
      assert_eq!(guard.network.len(), 0);
      assert_eq!(guard.pages.len(), 0);
      assert_eq!(guard.fetched.len(), 0);
    }
    assert!(recorder.finish().await.is_none());
  }

  #[test]
  fn replay_mode_keeps_artifact_caps_while_continuing_live_streaming() {
    let kept = kept();
    let started = Instant::now();
    let secrets = Secrets::default();
    attached(&kept, "s1", "t1");

    let mut console_streamed = 0usize;
    for i in 0..(MAX_CONSOLE + 5) {
      let (_, events) = take(
        &event(
          "Runtime.consoleAPICalled",
          Some("s1"),
          &json!({ "type": "log", "args": [{ "type": "string", "value": format!("c-{i}") }] }),
        ),
        &kept,
        started,
        &secrets,
      );
      console_streamed += events.len();
    }
    assert_eq!(console_streamed, MAX_CONSOLE + 5);
    assert_eq!(kept.lock().console.len(), MAX_CONSOLE);

    let mut finished_ids = Vec::new();
    for i in 0..(MAX_REQUESTS + 3) {
      let rid = format!("r-{i}");
      let (_, s_ev) = take(
        &event(
          "Network.requestWillBeSent",
          Some("s1"),
          &json!({ "requestId": rid, "timestamp": 1.0, "request": { "method": "GET", "url": "https://a.example/" } }),
        ),
        &kept,
        started,
        &secrets,
      );
      assert_eq!(s_ev.len(), 1);
      take(
        &event(
          "Network.responseReceived",
          Some("s1"),
          &json!({ "requestId": rid, "response": { "status": 200, "mimeType": "text/plain", "headers": {} } }),
        ),
        &kept,
        started,
        &secrets,
      );
      let (_, f_ev) = take(
        &event(
          "Network.loadingFinished",
          Some("s1"),
          &json!({ "requestId": rid, "timestamp": 1.1, "encodedDataLength": 10 }),
        ),
        &kept,
        started,
        &secrets,
      );
      assert_eq!(f_ev.len(), 1);
      if let RunnerEvent::Network { entry } = &f_ev[0] {
        assert_eq!(entry.status, 200);
        finished_ids.push(entry.id.clone());
      }
    }
    assert_eq!(kept.lock().network.len(), MAX_REQUESTS);
    assert!(kept.lock().requests.is_empty());
    assert_eq!(finished_ids.len(), MAX_REQUESTS + 3);
    assert_eq!(finished_ids[MAX_REQUESTS], format!("req-{MAX_REQUESTS}"));
    assert_eq!(finished_ids[MAX_REQUESTS + 2], format!("req-{}", MAX_REQUESTS + 2));
  }
}
