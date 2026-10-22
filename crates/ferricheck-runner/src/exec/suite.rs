//! Suite units: a group of a CI suite's tests, run as `ferridriver test`
//! (or `bdd`) in the suite's own files, every event forwarded to the
//! control plane as ferridriver writes it.
//!
//! Files come from a content-addressed cache. A blob is downloaded once per
//! worker whichever runs need it, and a manifest's tree is put together
//! once by hard-linking from the cache, so the units of a run, and any
//! later run of the same code, share it. Each unit writes its output and
//! its event stream in a directory of its own.
//!
//! ferridriver writes the stream to a file the worker follows rather than
//! to an inherited descriptor: passing one to the child needs code between
//! fork and exec, which this workspace does not allow, and the file is the
//! same lines with nothing lost if the worker reads late.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ferricheck_core::protocol::Job;
use ferricheck_core::suite::{
  AttachedArtifact, EventBatch, ForwardedEvent, Hasher, Manifest, ManifestFile, PackDecoder, PackEvent, SuiteTask,
  TestKey, UnitOutcome, exit,
};
use ferricheck_core::{ErrorCause, SuiteMode};
use ferridriver_trace::redact::{RewriteOptions, rewrite_zip};
use futures::StreamExt as _;
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::{ControlPlane, ForwardError};
use crate::exec::Context;
use crate::exec::browser::{Finished, command, first_lines, job_dir, run_child};
use crate::secrets::Secrets;

/// Blobs asked for in one request, and the bytes they may add up to.
const BLOBS_PER_REQUEST: usize = 2000;
const BYTES_PER_REQUEST: u64 = 128 * 1024 * 1024;
/// Events sent in one batch, and how long one waits for company.
const BATCH: usize = 200;
const BATCH_WAIT: Duration = Duration::from_millis(250);
const FOLLOW_EVERY: Duration = Duration::from_millis(100);
/// A tree no unit used for this long is removed; the cache keeps its blobs.
const TREE_IDLE: Duration = Duration::from_hours(24);
/// A cached blob no tree links to and nothing used for this long is removed.
const BLOB_IDLE: Duration = Duration::from_hours(24 * 7);
const MAX_LOG: usize = 64 * 1024;

/// The worker's content-addressed files and the trees made from them.
pub struct Cache {
  root: PathBuf,
  /// One lock per manifest, so two units of a run build its tree once.
  building: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Cache {
  #[must_use]
  pub fn new(work_dir: &Path) -> Self {
    Self {
      root: work_dir.join("suites"),
      building: Mutex::new(HashMap::new()),
    }
  }

  fn blob(&self, digest: &str) -> PathBuf {
    self.root.join("blobs").join(&digest[..2]).join(digest)
  }

  fn tree_dir(&self, digest: &str) -> PathBuf {
    self.root.join("trees").join(digest)
  }

  /// Written once a tree is whole, and touched each time a unit uses it.
  fn tree_marker(&self, digest: &str) -> PathBuf {
    self.root.join("trees").join(format!("{digest}.ok"))
  }

  /// Removes trees nobody used for a day and blobs no tree links to that
  /// are older than a week. Called as the runner starts.
  pub async fn sweep(&self) {
    let (root, now) = (self.root.clone(), std::time::SystemTime::now());
    let swept = tokio::task::spawn_blocking(move || sweep_dir(&root, now)).await;
    if let Ok(Err(error)) = swept {
      tracing::warn!(%error, "sweeping the suite cache failed");
    }
  }

  /// The tree of `digest`, built from the cache when it is not already.
  async fn tree(&self, plane: &ControlPlane, job: Uuid, digest: &str) -> anyhow::Result<PathBuf> {
    let dir = self.tree_dir(digest);
    let marker = self.tree_marker(digest);
    let lock = self.building.lock().entry(digest.to_owned()).or_default().clone();
    let _held = lock.lock().await;
    if tokio::fs::metadata(&marker).await.is_ok() {
      tokio::fs::write(&marker, digest).await?;
      return Ok(dir);
    }
    let bytes = plane.manifest(job).await.context("fetching the manifest")?;
    let mut hasher = Hasher::new();
    hasher.update(&bytes);
    if hasher.finish() != digest {
      anyhow::bail!("the manifest does not match its digest");
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).context("reading the manifest")?;
    manifest.validate().map_err(anyhow::Error::msg)?;
    self.fetch(plane, job, &manifest).await?;
    let partial = self
      .root
      .join("trees")
      .join(format!("{digest}.partial-{}", Uuid::now_v7()));
    let (files, blobs) = (
      manifest.files.clone(),
      manifest
        .files
        .iter()
        .map(|file| self.blob(&file.digest))
        .collect::<Vec<_>>(),
    );
    let target = partial.clone();
    tokio::task::spawn_blocking(move || materialize(&target, &files, &blobs))
      .await
      .context("materializing the tree")??;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::rename(&partial, &dir).await?;
    tokio::fs::write(&marker, digest).await?;
    Ok(dir)
  }

  /// Downloads the blobs of `manifest` the cache lacks.
  async fn fetch(&self, plane: &ControlPlane, job: Uuid, manifest: &Manifest) -> anyhow::Result<()> {
    let mut wanted: Vec<&ManifestFile> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for file in &manifest.files {
      if seen.insert(file.digest.as_str()) && tokio::fs::metadata(self.blob(&file.digest)).await.is_err() {
        wanted.push(file);
      }
    }
    if wanted.is_empty() {
      return Ok(());
    }
    tracing::info!(%job, blobs = wanted.len(), "downloading suite files");
    tokio::fs::create_dir_all(self.root.join("tmp")).await?;
    let mut batch: Vec<String> = Vec::new();
    let mut bytes = 0u64;
    for (at, file) in wanted.iter().enumerate() {
      batch.push(file.digest.clone());
      bytes += file.size;
      if batch.len() >= BLOBS_PER_REQUEST || bytes >= BYTES_PER_REQUEST || at + 1 == wanted.len() {
        self.download(plane, job, &batch).await?;
        batch.clear();
        bytes = 0;
      }
    }
    Ok(())
  }

  async fn download(&self, plane: &ControlPlane, job: Uuid, digests: &[String]) -> anyhow::Result<()> {
    let response = plane.blobs(job, digests).await?;
    let mut stream = response.bytes_stream();
    let mut decoder = PackDecoder::new();
    let mut current: Option<(String, PathBuf, tokio::fs::File, Hasher)> = None;
    while let Some(chunk) = stream.next().await {
      for event in decoder.push(chunk?)? {
        match event {
          PackEvent::Start { digest, .. } => {
            let temp = self.root.join("tmp").join(Uuid::now_v7().to_string());
            let file = tokio::fs::File::create(&temp).await?;
            current = Some((digest, temp, file, Hasher::new()));
          },
          PackEvent::Data(bytes) => {
            let (_, _, file, hasher) = current.as_mut().context("data outside a blob")?;
            hasher.update(&bytes);
            file.write_all(&bytes).await?;
          },
          PackEvent::End => {
            let (digest, temp, mut file, hasher) = current.take().context("a blob ended twice")?;
            file.flush().await?;
            drop(file);
            if hasher.finish() != digest {
              let _ = tokio::fs::remove_file(&temp).await;
              anyhow::bail!("blob {digest} arrived with other bytes");
            }
            read_only(&temp).await?;
            let target = self.blob(&digest);
            if let Some(parent) = target.parent() {
              tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::rename(&temp, &target).await?;
          },
        }
      }
    }
    decoder.finish()?;
    Ok(())
  }
}

/// A cached blob is shared by every tree linking to it, so nothing a test
/// does may change it.
async fn read_only(path: &Path) -> std::io::Result<()> {
  let mut permissions = tokio::fs::metadata(path).await?.permissions();
  permissions.set_readonly(true);
  tokio::fs::set_permissions(path, permissions).await
}

/// Puts the tree together under `target`: a hard link to each cached blob,
/// or a copy where linking is not possible or the file must be executable
/// (a link shares the blob's mode).
fn materialize(target: &Path, files: &[ManifestFile], blobs: &[PathBuf]) -> std::io::Result<()> {
  std::fs::create_dir_all(target)?;
  for (file, blob) in files.iter().zip(blobs) {
    let path = target.join(&file.path);
    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent)?;
    }
    if file.executable || std::fs::hard_link(blob, &path).is_err() {
      std::fs::copy(blob, &path)?;
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if file.executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
      }
    }
  }
  Ok(())
}

fn sweep_dir(root: &Path, now: std::time::SystemTime) -> std::io::Result<()> {
  let idle = |path: &Path, limit: Duration| {
    std::fs::metadata(path)
      .and_then(|meta| meta.modified())
      .is_ok_and(|at| now.duration_since(at).unwrap_or_default() > limit)
  };
  let trees = root.join("trees");
  if let Ok(entries) = std::fs::read_dir(&trees) {
    for entry in entries.flatten() {
      let path = entry.path();
      let name = entry.file_name().to_string_lossy().into_owned();
      let marker = trees.join(format!("{name}.ok"));
      let is_tree = entry.file_type().is_ok_and(|kind| kind.is_dir());
      if name.contains(".partial-") {
        let _ = std::fs::remove_dir_all(&path);
      } else if is_tree && (idle(&marker, TREE_IDLE) || std::fs::metadata(&marker).is_err()) {
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_dir_all(&path);
      }
    }
  }
  let _ = std::fs::remove_dir_all(root.join("tmp"));
  #[cfg(unix)]
  if let Ok(shards) = std::fs::read_dir(root.join("blobs")) {
    use std::os::unix::fs::MetadataExt as _;
    for shard in shards.flatten() {
      for blob in std::fs::read_dir(shard.path())?.flatten() {
        let path = blob.path();
        if std::fs::metadata(&path).is_ok_and(|meta| meta.nlink() == 1) && idle(&path, BLOB_IDLE) {
          let _ = std::fs::remove_file(&path);
        }
      }
    }
  }
  Ok(())
}

/// What a unit needs from the job running it.
pub struct Unit<'a> {
  pub ctx: &'a Context,
  pub cache: &'a Cache,
  pub plane: &'a ControlPlane,
  pub job: &'a Job,
  pub task: &'a SuiteTask,
  pub secrets: &'a Secrets,
  /// ferridriver workers: as many as the run asked for that the runner has
  /// browser slots for.
  pub workers: u16,
  /// Cancelled when the control plane takes the job away.
  pub stop: &'a CancellationToken,
}

fn platform(started: Instant, error: String, seq: u64) -> UnitOutcome {
  UnitOutcome {
    exit_code: None,
    cause: Some(ErrorCause::Platform),
    error: Some(error),
    seq,
    duration_ms: elapsed(started),
  }
}

fn elapsed(started: Instant) -> u64 {
  u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Where a unit keeps its files, beside the shared tree.
struct Paths {
  list: PathBuf,
  stream: PathBuf,
  out: PathBuf,
}

/// Runs the unit to the end. `None` when the job was taken away, which
/// leaves nothing to report.
pub async fn run(unit: Unit<'_>) -> Option<UnitOutcome> {
  let started = Instant::now();
  let tree = match unit.cache.tree(unit.plane, unit.job.id, &unit.task.manifest).await {
    Ok(tree) => tree,
    Err(error) => {
      return Some(platform(
        started,
        format!("could not fetch the suite's files: {error:#}"),
        0,
      ));
    },
  };
  let cwd = if unit.task.workdir.is_empty() {
    tree
  } else {
    tree.join(&unit.task.workdir)
  };
  let dir = job_dir(unit.ctx, unit.job.id);
  let paths = Paths {
    list: dir.join("tests.txt"),
    stream: dir.join("stream.jsonl"),
    out: dir.join("out"),
  };
  let ids: Vec<&str> = unit.task.tests.iter().map(|test| test.stable_id.as_str()).collect();
  let prepared = async {
    tokio::fs::create_dir_all(&paths.out).await?;
    tokio::fs::write(&paths.list, format!("{}\n", ids.join("\n"))).await
  };
  if let Err(error) = prepared.await {
    return Some(platform(started, format!("could not prepare the unit: {error}"), 0));
  }
  let child = ferridriver(&unit, &cwd, &paths);
  let (done, finished) = tokio::sync::watch::channel(false);
  let forwarder = Forwarder::new(
    unit.plane.clone(),
    unit.job.id,
    paths.stream.clone(),
    paths.out.clone(),
    unit.secrets.clone(),
    unit.task,
  );
  let follow = tokio::spawn(forwarder.follow(finished, unit.stop.clone()));
  let limit = Duration::from_millis(unit.task.timeout_ms.max(60_000));
  let ended = run_child(child, limit, MAX_LOG).await;
  let _ = done.send(true);
  let progress = follow.await.unwrap_or(Forwarded { seq: 0, lost: true });
  if unit.stop.is_cancelled() || progress.lost {
    return None;
  }
  Some(outcome_of(ended, limit, progress.seq, started, unit.secrets))
}

/// `ferridriver test` (or `bdd`) for the unit's tests in the suite's own
/// config, its output kept out of the shared tree, the job's values
/// readable from `process.env` and redacted by ferridriver too.
fn ferridriver(unit: &Unit<'_>, cwd: &Path, paths: &Paths) -> tokio::process::Command {
  let task = unit.task;
  let mut child = command(unit.ctx, cwd, unit.secrets);
  child.arg(task.mode.as_str());
  if let Some(config) = &task.config {
    child.args(["-c", config]);
  }
  child.args([
    "--test-list".as_ref(),
    paths.list.as_os_str(),
    "--reporter".as_ref(),
    format!("stream={}", paths.stream.display()).as_ref(),
    "--headless".as_ref(),
    "--workers".as_ref(),
    unit.workers.to_string().as_ref(),
  ]);
  if let Some(retries) = task.retries {
    match task.mode {
      SuiteMode::Test => {
        child.args(["--retries", &retries.to_string()]);
      },
      // `bdd` takes retries from the environment only.
      SuiteMode::Bdd => {
        child.env("FERRIDRIVER_RETRIES", retries.to_string());
      },
    }
  }
  child.env("FERRIDRIVER_TEST__OUTPUT_DIR", &paths.out);
  let vars = unit.secrets.vars();
  let names: Vec<&str> = vars.iter().map(|var| var.name.as_str()).collect();
  let hidden: Vec<&str> = vars
    .iter()
    .filter(|var| var.secret)
    .map(|var| var.name.as_str())
    .collect();
  if !names.is_empty() {
    child.env("FERRIDRIVER_SCRIPTING__ALLOW_ENV", serde_json::json!(names).to_string());
  }
  if !hidden.is_empty() {
    child.env("FERRIDRIVER_SECRETS__ENV", serde_json::json!(hidden).to_string());
  }
  child
}

/// How the unit ended, from ferridriver's exit: tests failing is a result
/// like any other; a usage or config error is the suite's fault; anything
/// else (interrupted, infrastructure, killed, out of time) is the worker's,
/// and sends the unfinished tests out again.
fn outcome_of(
  ended: Result<Finished, (ErrorCause, String)>,
  limit: Duration,
  seq: u64,
  started: Instant,
  secrets: &Secrets,
) -> UnitOutcome {
  let finished = match ended {
    Ok(finished) => finished,
    Err((ErrorCause::Check, _)) => {
      return platform(
        started,
        format!("ferridriver did not finish the unit within {} s", limit.as_secs()),
        seq,
      );
    },
    Err((ErrorCause::Platform, error)) => return platform(started, error, seq),
  };
  let log = secrets.redact(&first_lines(&format!("{}{}", finished.stderr, finished.stdout), 30));
  let (cause, error) = match finished.code {
    Some(exit::PASSED | exit::FAILED) => (None, None),
    Some(exit::USAGE) => (Some(ErrorCause::Check), Some(log)),
    Some(code) => (
      Some(ErrorCause::Platform),
      Some(format!("ferridriver exited with {code}: {log}")),
    ),
    None => return platform(started, "ferridriver was ended by a signal".to_owned(), seq),
  };
  UnitOutcome {
    exit_code: finished.code,
    cause,
    error,
    seq,
    duration_ms: elapsed(started),
  }
}

/// How far a unit's events got.
#[derive(Debug, Clone, Copy)]
struct Forwarded {
  /// The last event the control plane recorded.
  seq: u64,
  /// The control plane took the job away.
  lost: bool,
}

/// Follows a unit's stream file and forwards its events in order, each
/// finished test's attachments uploaded first so its result names them.
struct Forwarder {
  plane: ControlPlane,
  job: Uuid,
  path: PathBuf,
  out: PathBuf,
  secrets: Secrets,
  redact: bool,
  tests: HashMap<TestKey, String>,
  /// The same, ignoring ferridriver's project, for events that do not say.
  loose: HashMap<(String, Vec<String>, u32), String>,
  /// The project each ferridriver worker last started a test in.
  started: HashMap<u64, String>,
  seq: u64,
  pending: VecDeque<ForwardedEvent>,
}

impl Forwarder {
  fn new(plane: ControlPlane, job: Uuid, path: PathBuf, out: PathBuf, secrets: Secrets, task: &SuiteTask) -> Self {
    let mut tests = HashMap::new();
    let mut loose = HashMap::new();
    for test in &task.tests {
      let key = test.key();
      loose
        .entry((key.file.clone(), key.titles.clone(), key.repeat))
        .or_insert_with(|| test.stable_id.clone());
      tests.insert(key, test.stable_id.clone());
    }
    let redact = secrets.vars().iter().any(|var| var.secret);
    Self {
      plane,
      job,
      path,
      out,
      secrets,
      redact,
      tests,
      loose,
      started: HashMap::new(),
      seq: 0,
      pending: VecDeque::new(),
    }
  }

  async fn follow(mut self, mut finished: tokio::sync::watch::Receiver<bool>, stop: CancellationToken) -> Forwarded {
    let mut offset = 0u64;
    let mut partial = Vec::new();
    let mut acked = 0u64;
    let mut last_sent = Instant::now();
    let mut failures = 0u32;
    loop {
      // Read after noting whether the child is done, so the last read
      // after it exits takes everything it wrote.
      let done = *finished.borrow();
      for line in read_lines(&self.path, &mut offset, &mut partial).await {
        self.take(&line).await;
      }
      if done && !partial.is_empty() {
        let rest = std::mem::take(&mut partial);
        self.take(&rest).await;
      }
      let due = self.pending.len() >= BATCH || last_sent.elapsed() >= BATCH_WAIT || done;
      if due && !self.pending.is_empty() {
        match self.send().await {
          Ok(seq) => {
            acked = seq;
            failures = 0;
            last_sent = Instant::now();
          },
          Err(ForwardError::Lost) => {
            stop.cancel();
            return Forwarded { seq: acked, lost: true };
          },
          Err(ForwardError::Failed(error)) => {
            failures += 1;
            tracing::warn!(job = %self.job, error = %format!("{error:#}"), "forwarding events failed");
            if done && failures >= 8 {
              return Forwarded {
                seq: acked,
                lost: false,
              };
            }
            tokio::time::sleep(Duration::from_millis(250) * failures.min(20)).await;
            continue;
          },
        }
      }
      if done && self.pending.is_empty() {
        return Forwarded {
          seq: acked,
          lost: false,
        };
      }
      tokio::select! {
        () = tokio::time::sleep(FOLLOW_EVERY) => {},
        _ = finished.changed() => {},
      }
    }
  }

  /// Sends what is pending, oldest first; returns how far it is recorded.
  async fn send(&mut self) -> Result<u64, ForwardError> {
    let events: Vec<ForwardedEvent> = self.pending.iter().take(BATCH).cloned().collect();
    let ack = self.plane.events(self.job, &EventBatch { events }).await?;
    while self.pending.front().is_some_and(|event| event.seq <= ack.seq) {
      self.pending.pop_front();
    }
    Ok(ack.seq)
  }

  /// One line of the stream, ready to forward.
  async fn take(&mut self, line: &[u8]) {
    let Ok(mut event) = serde_json::from_slice::<Value>(line) else {
      tracing::debug!(job = %self.job, "skipping a stream line that is not JSON");
      return;
    };
    if self.redact {
      redact(&mut event, &self.secrets);
    }
    self.seq += 1;
    let seq = self.seq;
    let kind = event["kind"].as_str().unwrap_or_default().to_owned();
    let (stable_id, artifacts) = match kind.as_str() {
      "test-started" => {
        let project = event["project"].as_str().unwrap_or_default().to_owned();
        if let Some(worker) = event["worker_id"].as_u64() {
          self.started.insert(worker, project.clone());
        }
        (self.stable_id(&event["test_id"], &project), Vec::new())
      },
      "test-finished" => {
        let project = event["outcome"]["worker_index"]
          .as_u64()
          .and_then(|worker| self.started.get(&worker).cloned())
          .unwrap_or_default();
        let id = self.stable_id(&event["outcome"]["test_id"], &project);
        let artifacts = self.upload(seq, &event["outcome"]["attachments"]).await;
        (id, artifacts)
      },
      _ if event.get("test_id").is_some() => {
        let project = event["project"].as_str().unwrap_or_default().to_owned();
        (self.stable_id(&event["test_id"], &project), Vec::new())
      },
      _ => (None, Vec::new()),
    };
    self.pending.push_back(ForwardedEvent {
      seq,
      stable_id,
      event,
      artifacts,
    });
  }

  fn stable_id(&self, test_id: &Value, project: &str) -> Option<String> {
    let key = TestKey::of_event(test_id, project)?;
    self.tests.get(&key).cloned().or_else(|| {
      self
        .loose
        .get(&(key.file.clone(), key.titles.clone(), key.repeat))
        .cloned()
    })
  }

  /// Uploads a finished test's attachments; a trace is rewritten first, its
  /// secrets redacted again and its media bodies left out, as a browser
  /// check's is.
  async fn upload(&self, seq: u64, attachments: &Value) -> Vec<AttachedArtifact> {
    let mut artifacts = Vec::new();
    for (index, attachment) in attachments.as_array().into_iter().flatten().enumerate() {
      let Some(path) = attachment["path"].as_str().map(PathBuf::from) else {
        continue;
      };
      let name = attachment["name"].as_str().unwrap_or("attachment");
      let content_type = attachment["content_type"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_owned();
      let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("bin").to_owned();
      let artifact_name = format!("{seq}-{index}-{}.{}", flat(name), flat(&extension));
      let mut source = path.clone();
      if content_type == "application/zip" {
        let target = self.out.join(format!("redacted-{artifact_name}"));
        let (from, to, redactor) = (path.clone(), target.clone(), self.secrets.redactor().clone());
        let rewritten = tokio::task::spawn_blocking(move || {
          let options = RewriteOptions {
            drop_media_bodies: true,
            drop_image_attachments: true,
          };
          rewrite_zip(&from, &to, &redactor, options)
        })
        .await;
        if let Ok(Ok(_)) = rewritten {
          source = target;
        } else {
          tracing::warn!(job = %self.job, file = %path.display(), "could not rewrite a trace; not keeping it");
          continue;
        }
      }
      match self
        .plane
        .upload(self.job, &artifact_name, &content_type, &source)
        .await
      {
        Ok(artifact) => artifacts.push(AttachedArtifact {
          attachment: index,
          artifact,
        }),
        Err(error) => tracing::warn!(job = %self.job, file = artifact_name, %error, "attachment not uploaded"),
      }
    }
    artifacts
  }
}

/// An artifact name segment: letters, digits, `-` and `_` only, short.
fn flat(text: &str) -> String {
  text
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
        c
      } else {
        '-'
      }
    })
    .take(48)
    .collect()
}

/// Every string in `value` with the job's secrets redacted.
fn redact(value: &mut Value, secrets: &Secrets) {
  match value {
    Value::String(text) => {
      let clean = secrets.redact(text);
      if clean != *text {
        *text = clean;
      }
    },
    Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secrets)),
    Value::Object(map) => map.values_mut().for_each(|item| redact(item, secrets)),
    _ => {},
  }
}

/// The complete lines written to `path` since `offset`; a line still being
/// written waits in `partial` for the next read.
async fn read_lines(path: &Path, offset: &mut u64, partial: &mut Vec<u8>) -> Vec<Vec<u8>> {
  let Ok(mut file) = tokio::fs::File::open(path).await else {
    return Vec::new();
  };
  if file.seek(std::io::SeekFrom::Start(*offset)).await.is_err() {
    return Vec::new();
  }
  let mut fresh = Vec::new();
  let Ok(read) = file.read_to_end(&mut fresh).await else {
    return Vec::new();
  };
  *offset += read as u64;
  partial.extend_from_slice(&fresh);
  let mut lines = Vec::new();
  while let Some(end) = partial.iter().position(|b| *b == b'\n') {
    let line: Vec<u8> = partial.drain(..=end).collect();
    let line = &line[..line.len() - 1];
    if !line.iter().all(u8::is_ascii_whitespace) {
      lines.push(line.to_vec());
    }
  }
  lines
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn the_stream_is_read_line_by_line_as_it_grows() {
    let dir = std::env::temp_dir().join(format!("ferricheck-stream-{}", Uuid::now_v7()));
    tokio::fs::create_dir_all(&dir).await.unwrap();
    let path = dir.join("stream.jsonl");
    let (mut offset, mut partial) = (0, Vec::new());
    assert_eq!(
      read_lines(&path, &mut offset, &mut partial).await,
      Vec::<Vec<u8>>::new()
    );
    tokio::fs::write(&path, b"{\"a\":1}\n{\"b\":").await.unwrap();
    assert_eq!(
      read_lines(&path, &mut offset, &mut partial).await,
      vec![b"{\"a\":1}".to_vec()]
    );
    let mut file = tokio::fs::OpenOptions::new().append(true).open(&path).await.unwrap();
    file.write_all(b"2}\n").await.unwrap();
    assert_eq!(
      read_lines(&path, &mut offset, &mut partial).await,
      vec![b"{\"b\":2}".to_vec()]
    );
    assert_eq!(partial, Vec::<u8>::new());
    tokio::fs::remove_dir_all(dir).await.unwrap();
  }

  #[test]
  fn secrets_are_redacted_in_every_string() {
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "TOKEN".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }]);
    let mut event = serde_json::json!({ "outcome": { "error": { "message": "got s3cr3t-value" }, "n": 1 } });
    redact(&mut event, &secrets);
    assert!(!event.to_string().contains("s3cr3t-value"), "{event}");
  }

  #[test]
  fn materializing_links_and_copies_executables() {
    let dir = std::env::temp_dir().join(format!("ferricheck-tree-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let blob = dir.join("blob");
    std::fs::write(&blob, b"x").unwrap();
    let file = |path: &str, executable| ManifestFile {
      path: path.into(),
      digest: "0".repeat(64),
      size: 1,
      executable,
    };
    let target = dir.join("tree");
    materialize(
      &target,
      &[file("a/b.ts", false), file("bin/run", true)],
      &[blob.clone(), blob],
    )
    .unwrap();
    assert_eq!(std::fs::read(target.join("a/b.ts")).unwrap(), b"x");
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(target.join("bin/run")).unwrap().permissions().mode();
      assert_eq!(mode & 0o777, 0o755);
    }
    std::fs::remove_dir_all(dir).unwrap();
  }
}
