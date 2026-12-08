//! Suite units: a group of a CI suite's tests, run as `ferridriver test`
//! (or `bdd`) in the suite's own files, every event forwarded to the
//! control plane as ferridriver writes it.
//!
//! Files come from a content-addressed cache. A blob is downloaded once per
//! worker whichever runs need it, and a manifest's tree is put together
//! once by hard-linking from the cache, so the units of a run, and any
//! later run of the same code, share it. Each unit writes its output and
//! its event stream in a directory of its own.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ferricheck_core::ErrorCause;
use ferricheck_core::protocol::Job;
use ferricheck_core::suite::{
  AttachedArtifact, EventBatch, ForwardedEvent, Hasher, Listing, ListingOutcome, ListingTask, Manifest, ManifestFile,
  PackDecoder, PackEvent, SuiteTask, UnitOutcome, exit, pack_header, sha256_hex,
};
use futures::StreamExt as _;
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::{ControlPlane, ForwardError};
use crate::exec::Context;
use crate::exec::browser::{Ferridriver, Finished, command, first_lines, job_dir, run_child};
use crate::exec::files::JobFiles;
use crate::exec::stream::{self, Events, Tail};
use crate::sandbox::Mount;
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

  /// Where the cache keeps `digest`, once [`Self::ensure`] has it.
  #[must_use]
  pub fn blob_path(&self, digest: &str) -> PathBuf {
    self.blob(digest)
  }

  /// Downloads whichever of `wanted` (digest and size) the cache lacks.
  pub async fn ensure(&self, plane: &ControlPlane, job: Uuid, wanted: &[(String, u64)]) -> anyhow::Result<()> {
    self.fetch_files(plane, job, wanted).await
  }

  fn tree_dir(&self, digest: &str) -> PathBuf {
    self.root.join("trees").join(digest)
  }

  /// Written once a tree is whole, listing its files, and touched each
  /// time a unit uses it.
  fn tree_marker(&self, digest: &str) -> PathBuf {
    self.root.join("trees").join(format!("{digest}.ok"))
  }

  /// The tree of `digest` when it is built and every file it lists is still
  /// there at its size. The work directory defaults to the system's
  /// temporary one, which the system clears behind the runner's back, so a
  /// marker alone does not prove the tree.
  async fn cached(&self, digest: &str) -> Option<PathBuf> {
    let (dir, marker) = (self.tree_dir(digest), self.tree_marker(digest));
    let listed = tokio::fs::read(&marker).await.ok()?;
    let Ok(files) = serde_json::from_slice::<Vec<(String, u64)>>(&listed) else {
      let _ = tokio::fs::remove_file(&marker).await;
      return None;
    };
    for (path, size) in &files {
      if !tokio::fs::metadata(dir.join(path))
        .await
        .is_ok_and(|meta| meta.len() == *size)
      {
        tracing::warn!(digest, path, "a cached suite tree lost a file; building it again");
        let _ = tokio::fs::remove_file(&marker).await;
        return None;
      }
    }
    tokio::fs::write(&marker, &listed).await.ok()?;
    Some(dir)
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
    if let Some(dir) = self.cached(digest).await {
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
    tokio::fs::write(&marker, listing(&manifest.files)).await?;
    Ok(dir)
  }

  /// Downloads the blobs of `manifest` the cache lacks.
  async fn fetch(&self, plane: &ControlPlane, job: Uuid, manifest: &Manifest) -> anyhow::Result<()> {
    let files: Vec<(String, u64)> = manifest
      .files
      .iter()
      .map(|file| (file.digest.clone(), file.size))
      .collect();
    self.fetch_files(plane, job, &files).await
  }

  async fn fetch_files(&self, plane: &ControlPlane, job: Uuid, files: &[(String, u64)]) -> anyhow::Result<()> {
    let mut wanted: Vec<&(String, u64)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for file in files {
      if ferricheck_core::suite::valid_digest(&file.0)
        && seen.insert(file.0.as_str())
        && tokio::fs::metadata(self.blob(&file.0)).await.is_err()
      {
        wanted.push(file);
      }
    }
    if wanted.is_empty() {
      return Ok(());
    }
    tracing::info!(%job, blobs = wanted.len(), "downloading files");
    tokio::fs::create_dir_all(self.root.join("tmp")).await?;
    let mut batch: Vec<String> = Vec::new();
    let mut bytes = 0u64;
    for (at, (digest, size)) in wanted.iter().map(|file| (&file.0, file.1)).enumerate() {
      batch.push(digest.clone());
      bytes += size;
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

/// What a tree's marker holds: each file's path and size.
fn listing(files: &[ManifestFile]) -> Vec<u8> {
  let listed: Vec<(&str, u64)> = files.iter().map(|file| (file.path.as_str(), file.size)).collect();
  serde_json::to_vec(&listed).unwrap_or_default()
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

/// The longest a suite takes to list; loading its specs is all it does.
pub const LISTING_LIMIT: Duration = Duration::from_mins(2);
/// The largest listing read.
const MAX_LISTING: usize = 32 * 1024 * 1024;

fn unlisted(cause: ErrorCause, error: String) -> ListingOutcome {
  ListingOutcome {
    cause: Some(cause),
    error: Some(error),
    ..ListingOutcome::default()
  }
}

/// Lists a suite from its shipped files, as `ferricheck run` does on the
/// developer's machine: `ferridriver test --list` (or `bdd`) in the
/// suite's tree, in a sandbox when the runner has one, since loading the
/// specs runs their code. The listing goes up as a blob, which the suite
/// run then names. A suite whose files do not load is the suite's fault;
/// anything else is the worker's.
pub async fn list(
  ctx: &Context,
  cache: &Cache,
  plane: &ControlPlane,
  job: &Job,
  task: &ListingTask,
  sandbox: Option<&crate::sandbox::Plan>,
) -> ListingOutcome {
  let tree = match cache.tree(plane, job.id, &task.manifest).await {
    Ok(tree) => tree,
    Err(error) => {
      return unlisted(
        ErrorCause::Platform,
        format!("Could not fetch the suite's files: {error:#}"),
      );
    },
  };
  let cwd = if task.workdir.is_empty() {
    tree.clone()
  } else {
    tree.join(&task.workdir)
  };
  let dir = job_dir(ctx, job.id);
  if let Err(error) = tokio::fs::create_dir_all(&dir).await {
    return unlisted(ErrorCause::Platform, format!("Could not prepare the listing: {error}"));
  }
  let (ctx, container) = match sandbox {
    Some(plan) => match plan
      .start(&[
        Mount {
          path: dir.clone(),
          writable: true,
        },
        Mount {
          path: tree,
          writable: false,
        },
      ])
      .await
    {
      Ok(container) => (ctx.in_sandbox(container.clone()), Some(container)),
      Err(error) => {
        return unlisted(
          ErrorCause::Platform,
          format!("Could not start the listing's sandbox: {error:#}"),
        );
      },
    },
    None => (ctx.clone(), None),
  };
  let secrets = Secrets::new(Vec::new());
  let mut child = command(&ctx, &cwd, &secrets);
  child.arg(task.mode.as_str());
  if let Some(config) = &task.config {
    child.args(["-c", config]);
  }
  child.args(["--list", "--format", "json", "--no-inherit"]);
  child.env("FERRIDRIVER_TEST__OUTPUT_DIR", dir.join("out"));
  let ended = run_child(child, LISTING_LIMIT, MAX_LISTING).await;
  if let Some(container) = container {
    container.destroy().await;
  }
  let finished = match ended {
    Ok(finished) => finished,
    Err((_, error)) => return unlisted(ErrorCause::Platform, error),
  };
  let Ok(listing) = serde_json::from_str::<Listing>(&finished.stdout) else {
    let log = first_lines(&format!("{}{}", finished.stderr, finished.stdout), 30);
    let cause = if matches!(finished.code, Some(exit::FAILED | exit::USAGE)) {
      ErrorCause::Check
    } else {
      ErrorCause::Platform
    };
    return unlisted(cause, format!("ferridriver could not list the suite\n{log}"));
  };
  let bytes = finished.stdout.into_bytes();
  let digest = sha256_hex(&bytes);
  let uploaded = async {
    if !plane
      .missing_blobs(job.id, std::slice::from_ref(&digest))
      .await?
      .is_empty()
    {
      let mut pack = pack_header(&digest, bytes.len() as u64).into_bytes();
      pack.extend_from_slice(&bytes);
      plane.upload_blobs(job.id, pack).await?;
    }
    anyhow::Ok(())
  };
  if let Err(error) = uploaded.await {
    return unlisted(ErrorCause::Platform, format!("Could not upload the listing: {error:#}"));
  }
  ListingOutcome {
    listing: Some(digest),
    tests: u32::try_from(listing.tests.len()).unwrap_or(u32::MAX),
    problems: listing.problems(),
    cause: None,
    error: None,
  }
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
  /// The unit's sandbox, started once its files are in place, since the
  /// suite's tree is shared into it.
  pub sandbox: Option<&'a crate::sandbox::Plan>,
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
        format!("Could not fetch the suite's files: {error:#}"),
        0,
      ));
    },
  };
  let cwd = if unit.task.workdir.is_empty() {
    tree.clone()
  } else {
    tree.join(&unit.task.workdir)
  };
  let dir = job_dir(unit.ctx, unit.job.id);
  let files = match JobFiles::new(&unit.ctx.work_dir, unit.job.id, &dir).await {
    Ok(files) => files,
    Err(error) => return Some(platform(started, format!("Could not prepare the unit: {error}"), 0)),
  };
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
    return Some(platform(started, format!("Could not prepare the unit: {error}"), 0));
  }
  let platform_name = crate::exec::visual::platform_of(unit.sandbox.is_some());
  let visual = match crate::exec::visual::prepare(unit.job, unit.plane, unit.cache, &dir, platform_name).await {
    Ok(visual) => visual,
    Err(error) => {
      return Some(platform(
        started,
        format!("Could not put the unit's baselines in place: {error:#}"),
        0,
      ));
    },
  };
  let (ctx, sandbox) = match unit.sandbox {
    // The tree is read-only inside: its files are links into the cache
    // every later run of the same code shares.
    Some(plan) => match plan
      .start(&[
        Mount {
          path: dir.clone(),
          writable: true,
        },
        Mount {
          path: tree,
          writable: false,
        },
      ])
      .await
    {
      Ok(container) => (unit.ctx.in_sandbox(container.clone()), Some(container)),
      Err(error) => {
        return Some(platform(
          started,
          format!("Could not start the unit's sandbox: {error:#}"),
          0,
        ));
      },
    },
    None => (unit.ctx.clone(), None),
  };
  let child = ferridriver(&unit, &ctx, &cwd, &paths, visual.as_ref());
  let (done, finished) = tokio::sync::watch::channel(false);
  let forwarder = Forwarder::new(
    unit.plane.clone(),
    unit.job.id,
    paths.stream.clone(),
    files,
    unit.secrets.clone(),
    unit.task,
  )
  .with_visual(visual);
  let follow = tokio::spawn(forwarder.follow(finished, unit.stop.clone()));
  let limit = Duration::from_millis(unit.task.timeout_ms.max(60_000));
  let ended = run_child(child, limit, MAX_LOG).await;
  let _ = done.send(true);
  let progress = follow.await.unwrap_or(Forwarded { seq: 0, lost: true });
  if let Some(sandbox) = sandbox {
    sandbox.destroy().await;
  }
  if unit.stop.is_cancelled() || progress.lost {
    return None;
  }
  Some(outcome_of(ended, limit, progress.seq, started, unit.secrets))
}

/// `ferridriver test` (or `bdd`) for the unit's tests in the suite's own
/// config, its output kept out of the shared tree, the job's values
/// readable from `process.env` and redacted by ferridriver too.
fn ferridriver(
  unit: &Unit<'_>,
  ctx: &Context,
  cwd: &Path,
  paths: &Paths,
  visual: Option<&crate::exec::visual::Prepared>,
) -> Ferridriver {
  let task = unit.task;
  let mut child = command(ctx, cwd, unit.secrets);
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
    // Both `ferridriver test` and `ferridriver bdd` accept `--retries` natively;
    // `FERRIDRIVER_RETRIES` is kept as well for older ferridriver builds.
    let value = retries.to_string();
    child.args(["--retries", &value]);
    child.env("FERRIDRIVER_RETRIES", value);
  }
  child.env("FERRIDRIVER_TEST__OUTPUT_DIR", &paths.out);
  if let Some(egress) = &ctx.egress {
    child.env(
      "FERRIDRIVER_TEST__BROWSER__USE__PROXY",
      egress.context_proxy().to_string(),
    );
  }
  if task.skip_web_server {
    child.env("FERRIDRIVER_TEST__WEB_SERVER", "[]");
  }
  if let Some(visual) = visual {
    if let Some(template) = visual.template() {
      child.env("FERRIDRIVER_TEST__EXPECT__TO_HAVE_SCREENSHOT__PATH_TEMPLATE", template);
    }
    if let Some(update) = visual.update {
      child.env("FERRIDRIVER_TEST__UPDATE_SNAPSHOTS", update.as_str());
    }
  }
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
    Err((ErrorCause::Platform | ErrorCause::TunnelOffline | ErrorCause::Configuration, error)) => {
      return platform(started, error, seq);
    },
  };
  let log = first_lines(&secrets.redact(&format!("{}{}", finished.stderr, finished.stdout)), 30);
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
  tail: Tail,
  files: JobFiles,
  secrets: Secrets,
  events: Events,
  pending: VecDeque<ForwardedEvent>,
  visual: Option<crate::exec::visual::Prepared>,
}

/// Encoded pictures and video: what they show is pixels, which no text
/// search can redact. Anything else a test attaches (logs, JSON, HTML, an
/// SVG) may carry a secret's text.
fn pixels(content_type: &str) -> bool {
  content_type.starts_with("video/") || matches!(content_type, "image/png" | "image/jpeg" | "image/webp" | "image/gif")
}

/// Maximum size of a non-media attachment read into memory for secret redaction.
const MAX_REDACT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// `source` with the job's secrets replaced wherever their bytes appear,
/// written to `target`; false when it cannot be or exceeds `MAX_REDACT_FILE_BYTES`.
async fn redact_file(source: &Path, target: &Path, secrets: &Secrets) -> bool {
  redact_file_limited(source, target, secrets, MAX_REDACT_FILE_BYTES).await
}

async fn redact_file_limited(source: &Path, target: &Path, secrets: &Secrets, max_bytes: u64) -> bool {
  let Ok(meta) = tokio::fs::metadata(source).await else {
    return false;
  };
  if meta.len() > max_bytes {
    tracing::warn!(
      path = %source.display(),
      bytes = meta.len(),
      limit = max_bytes,
      "attachment exceeds redaction size limit; not keeping it"
    );
    return false;
  }
  if !secrets.hides_anything() {
    return tokio::fs::copy(source, target).await.is_ok();
  }
  let (from, to, secrets) = (source.to_path_buf(), target.to_path_buf(), secrets.clone());
  tokio::task::spawn_blocking(move || {
    use std::io::Read as _;
    let file = std::fs::File::open(&from).ok()?;
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
      return None;
    }
    let redacted = secrets.redactor().redact_bytes(&bytes);
    std::fs::write(&to, redacted.as_ref()).ok()?;
    Some(())
  })
  .await
  .ok()
  .flatten()
  .is_some()
}

impl Forwarder {
  fn with_visual(mut self, visual: Option<crate::exec::visual::Prepared>) -> Self {
    self.visual = visual;
    self
  }

  fn new(plane: ControlPlane, job: Uuid, path: PathBuf, files: JobFiles, secrets: Secrets, task: &SuiteTask) -> Self {
    Self {
      plane,
      job,
      tail: Tail::new(path, files.clone()),
      files,
      events: Events::new(&task.tests, secrets.clone()),
      secrets,
      pending: VecDeque::new(),
      visual: None,
    }
  }

  async fn follow(mut self, mut finished: tokio::sync::watch::Receiver<bool>, stop: CancellationToken) -> Forwarded {
    let mut acked = 0u64;
    let mut last_sent = Instant::now();
    let mut failures = 0u32;
    loop {
      // Read after noting whether the child is done, so the last read
      // after it exits takes everything it wrote.
      let done = *finished.borrow();
      for line in self.tail.lines(done).await {
        self.take(&line).await;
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
      if done && !self.tail.has_more() && self.pending.is_empty() {
        return Forwarded {
          seq: acked,
          lost: false,
        };
      }
      if self.tail.has_more() {
        tokio::task::yield_now().await;
        continue;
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
    let Some(mut event) = self.events.take(line) else {
      return;
    };
    if stream::kind(&event.event) == "test-finished" {
      self
        .files
        .take_attachments(&event.seq.to_string(), &mut event.event["outcome"], &[])
        .await;
      let mut consumed = std::collections::HashSet::new();
      if let Some(visual) = &self.visual {
        let (records, used) = crate::exec::visual::forward(
          &self.plane,
          self.job,
          visual,
          self.files.private(),
          &event.event["outcome"],
        )
        .await;
        event.visual = records;
        consumed = used;
      }
      event.artifacts = self.upload(event.seq, &event.event["outcome"], &consumed).await;
    }
    self.pending.push_back(event);
  }

  /// Uploads a finished test's attachments but those in `skip` (screenshot
  /// comparisons' images, kept as blobs); a trace is rewritten first, its
  /// secrets redacted again and its media bodies left out, as a browser
  /// check's is.
  async fn upload(&self, seq: u64, outcome: &Value, skip: &std::collections::HashSet<usize>) -> Vec<AttachedArtifact> {
    let mut artifacts = Vec::new();
    for attachment in stream::attachments(outcome)
      .into_iter()
      .filter(|attachment| !skip.contains(&attachment.index))
    {
      let extension = attachment
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin")
        .to_owned();
      let artifact_name = format!(
        "{seq}-{}-{}.{}",
        attachment.index,
        flat(&attachment.name),
        flat(&extension)
      );
      let mut source = attachment.path.clone();
      if attachment.content_type == "application/zip" {
        let target = self.files.private().join(format!("redacted-{artifact_name}"));
        let (from, to, secrets) = (attachment.path.clone(), target.clone(), self.secrets.clone());
        let rewritten = tokio::task::spawn_blocking(move || stream::rewrite_trace(&from, &to, &secrets)).await;
        if !matches!(rewritten, Ok(true)) {
          continue;
        }
        source = target;
      } else if !pixels(&attachment.content_type) {
        let target = self.files.private().join(format!("redacted-{artifact_name}"));
        if !redact_file(&attachment.path, &target, &self.secrets).await {
          continue;
        }
        source = target;
      }
      match self
        .plane
        .upload(self.job, &artifact_name, &attachment.content_type, &source)
        .await
      {
        Ok(artifact) => artifacts.push(AttachedArtifact {
          attachment: Some(attachment.index),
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

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn an_attachment_s_text_loses_the_job_s_secrets() {
    let dir = std::env::temp_dir().join(format!("ferricheck-attach-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "API_TOKEN".into(),
      value: "tok-9f8e7d".into(),
      secret: true,
    }]);
    let source = dir.join("response.json");
    std::fs::write(&source, br#"{"echo":"tok-9f8e7d"}"#).unwrap();
    assert!(redact_file(&source, &dir.join("out.json"), &secrets).await);
    assert_eq!(
      std::fs::read_to_string(dir.join("out.json")).unwrap(),
      r#"{"echo":"<secret>API_TOKEN</secret>"}"#
    );
    assert!(pixels("image/png") && pixels("video/webm"));
    assert!(!pixels("image/svg+xml") && !pixels("text/plain") && !pixels("application/json"));
    let huge = dir.join("huge.txt");
    std::fs::write(&huge, vec![b'a'; 128]).unwrap();
    assert!(
      !redact_file_limited(&huge, &dir.join("huge-out.txt"), &secrets, 64).await,
      "oversized attachments are refused rather than spiking runner RAM"
    );
    assert!(!dir.join("huge-out.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[tokio::test]
  async fn a_cached_tree_that_lost_a_file_is_built_again() {
    let work = std::env::temp_dir().join(format!("ferricheck-cache-{}", Uuid::now_v7()));
    let cache = Cache::new(&work);
    let digest = "a".repeat(64);
    let blob = work.join("blob");
    std::fs::create_dir_all(cache.root.join("trees")).unwrap();
    std::fs::write(&blob, b"export {};").unwrap();
    let files = [ManifestFile {
      path: "tests/cart.spec.ts".into(),
      digest: "0".repeat(64),
      size: 10,
      executable: false,
    }];
    materialize(&cache.tree_dir(&digest), &files, &[blob]).unwrap();
    std::fs::write(cache.tree_marker(&digest), listing(&files)).unwrap();
    assert_eq!(cache.cached(&digest).await, Some(cache.tree_dir(&digest)));

    std::fs::remove_file(cache.tree_dir(&digest).join("tests/cart.spec.ts")).unwrap();
    assert_eq!(cache.cached(&digest).await, None);
    assert!(!cache.tree_marker(&digest).exists());

    // A marker from before markers listed their files proves nothing.
    std::fs::write(cache.tree_marker(&digest), &digest).unwrap();
    assert_eq!(cache.cached(&digest).await, None);
    std::fs::remove_dir_all(work).unwrap();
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

  #[test]
  fn bdd_passes_retries_flag_natively() {
    let work = std::env::temp_dir().join(format!("ferricheck-suite-bdd-{}", Uuid::now_v7()));
    let ctx = Context {
      policy: crate::exec::Policy { allow_private: true },
      tls: crate::exec::http::TlsConfigs::new(&[]).unwrap(),
      proxies: Arc::new(crate::exec::net::Proxies::none()),
      ferridriver: PathBuf::from("ferridriver"),
      wlandr: PathBuf::from("wlandr"),
      work_dir: work.clone(),
      egress: None,
      sandbox: None,
      session_switches: Arc::from([]),
      worker_pool: None,
      process_tracker: Some(Arc::new(crate::groups::GroupTracker)),
      file_opener: Arc::new(crate::exec::NixFileOpener),
      bot_auth: None,
    };
    let cache = Cache::new(&work);
    let plane = ControlPlane::new("http://127.0.0.1:8080".parse().unwrap(), "tok", &[]).unwrap();
    let task = SuiteTask {
      run_id: Uuid::now_v7(),
      unit_id: Uuid::now_v7(),
      delivery: 1,
      mode: ferricheck_core::SuiteMode::Bdd,
      manifest: "0".repeat(64),
      workdir: String::new(),
      config: None,
      tests: Vec::new(),
      workers: 1,
      retries: Some(2),
      browser: ferricheck_core::BrowserName::Chromium,
      timeout_ms: 60_000,
      skip_web_server: false,
    };
    let job = Job {
      id: Uuid::now_v7(),
      kind: ferricheck_core::JobKind::Suite,
      attempt: 0,
      delivery: 1,
      task: ferricheck_core::protocol::Task::Suite(Box::new(task.clone())),
      env: Vec::new(),
      lease_ms: 60_000,
      capture: ferricheck_core::capture::CaptureDirective::default(),
      trace: None,
      tunnel: None,
      visual: None,
      files: Vec::new(),
      bot_auth: None,
    };
    let secrets = Secrets::default();
    let stop = CancellationToken::new();
    let unit = Unit {
      ctx: &ctx,
      cache: &cache,
      plane: &plane,
      job: &job,
      task: &task,
      secrets: &secrets,
      workers: 1,
      stop: &stop,
      sandbox: None,
    };
    let paths = Paths {
      list: work.join("tests.txt"),
      stream: work.join("stream.jsonl"),
      out: work.join("out"),
    };
    let child = ferridriver(&unit, &ctx, &work, &paths, None);
    let cmd = child.command().unwrap();
    let args: Vec<String> = cmd
      .as_std()
      .get_args()
      .map(|a| a.to_string_lossy().into_owned())
      .collect();
    assert_eq!(args.first().map(String::as_str), Some("bdd"));
    assert!(
      args.windows(2).any(|pair| pair == ["--retries", "2"]),
      "expected --retries 2 in {args:?}"
    );
  }
}
