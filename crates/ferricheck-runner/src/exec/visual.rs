//! Screenshot comparisons on the worker: the job's baselines put in place
//! before ferridriver runs, and afterwards each `toHaveScreenshot` it
//! recorded turned into a [`VisualRecord`] whose images are already in the
//! organization's blob store.
//!
//! Baselines ferricheck keeps go under the job's own directory, and
//! ferridriver's screenshot path template points there for the run:
//! `<job>/baselines/{testFilePath}/{arg}{-projectName}{ext}`. A baseline's
//! place under that directory is what ferricheck stores with it, so the
//! next run puts it back exactly where ferridriver looks.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use ferricheck_core::protocol::Job;
use ferricheck_core::suite::{MAX_BLOB, pack_header, sha256_hex, valid_path};
use ferricheck_core::visual::{SnapshotUpdate, VisualRecord, VisualStatus};
use serde_json::Value;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::exec::Context;
use crate::exec::suite::Cache;

const BASELINES: &str = "baselines";
/// The most bytes one upload of images carries.
const PACK_BYTES: u64 = 48 * 1024 * 1024;

/// Where the browser renders, which a baseline is only valid for: the
/// operating system ferridriver runs on (Linux inside a sandbox, whatever
/// the host) and the machine's architecture, in Node's spelling.
#[must_use]
pub fn platform(ctx: &Context) -> String {
  platform_of(ctx.sandbox.is_some())
}

/// [`platform`] for a job whose sandbox, if it has one, is not started yet.
#[must_use]
pub fn platform_of(sandboxed: bool) -> String {
  let os = if sandboxed {
    "linux"
  } else {
    match std::env::consts::OS {
      "macos" => "darwin",
      "windows" => "win32",
      other => other,
    }
  };
  let arch = match std::env::consts::ARCH {
    "x86_64" => "x64",
    "aarch64" => "arm64",
    other => other,
  };
  format!("{os}-{arch}")
}

/// How a job's screenshots are compared on this worker.
#[derive(Debug, Clone)]
pub struct Prepared {
  /// Where managed baselines are put, absolute.
  pub base: PathBuf,
  pub platform: String,
  pub managed: bool,
  pub update: Option<SnapshotUpdate>,
}

impl Prepared {
  /// ferridriver's `expect.toHaveScreenshot.pathTemplate` for the run, when
  /// baselines are ferricheck's.
  #[must_use]
  pub fn template(&self) -> Option<String> {
    self.managed.then(|| {
      format!(
        "{}/{{testFilePath}}/{{arg}}{{-projectName}}{{ext}}",
        self.base.display()
      )
    })
  }

  /// Where ferridriver wrote a baseline, relative to [`Self::base`]. Either
  /// side may have come back with symbolic links resolved (`/var` is
  /// `/private/var` on macOS), so both spellings are tried.
  fn place(&self, snapshot_path: &str) -> Option<String> {
    let given = Path::new(snapshot_path);
    let resolved = std::fs::canonicalize(given).ok();
    let base = std::fs::canonicalize(&self.base).ok();
    let relative = [Some(given), resolved.as_deref()]
      .into_iter()
      .flatten()
      .find_map(|path| {
        [Some(self.base.as_path()), base.as_deref()]
          .into_iter()
          .flatten()
          .find_map(|base| path.strip_prefix(base).ok())
      })?;
    let joined = relative
      .components()
      .map(|part| part.as_os_str().to_string_lossy().into_owned())
      .collect::<Vec<_>>()
      .join("/");
    valid_path(&joined).then_some(joined)
  }
}

/// Puts the job's baselines in place under `dir` when ferricheck keeps
/// them. `None` for a job that compares no screenshots.
pub async fn prepare(
  job: &Job,
  plane: &ControlPlane,
  cache: &Cache,
  dir: &Path,
  platform: String,
) -> anyhow::Result<Option<Prepared>> {
  let Some(visual) = &job.visual else {
    return Ok(None);
  };
  let base = std::path::absolute(dir.join(BASELINES))?;
  let prepared = Prepared {
    base,
    platform,
    managed: visual.managed,
    update: visual.update,
  };
  tokio::fs::create_dir_all(&prepared.base).await?;
  if !visual.managed {
    return Ok(Some(prepared));
  }
  let set = plane
    .baselines(job.id, &prepared.platform)
    .await
    .context("asking for the job's baselines")?;
  let wanted: Vec<(String, u64)> = set
    .baselines
    .iter()
    .filter(|baseline| valid_path(&baseline.path))
    .map(|baseline| (baseline.digest.clone(), baseline.size))
    .collect();
  cache
    .ensure(plane, job.id, &wanted)
    .await
    .context("downloading the job's baselines")?;
  for baseline in set.baselines.iter().filter(|baseline| valid_path(&baseline.path)) {
    let target = prepared.base.join(&baseline.path);
    if let Some(parent) = target.parent() {
      tokio::fs::create_dir_all(parent).await?;
    }
    // A copy, writable: ferridriver rewrites a baseline when told to record
    // changes, and the cached blob is shared.
    tokio::fs::copy(cache.blob_path(&baseline.digest), &target).await?;
    let mut permissions = tokio::fs::metadata(&target).await?.permissions();
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      permissions.set_mode(0o644);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(false);
    tokio::fs::set_permissions(&target, permissions).await?;
  }
  tracing::info!(job = %job.id, baselines = set.baselines.len(), platform = prepared.platform, "baselines in place");
  Ok(Some(prepared))
}

/// Whether `bytes` begins with a PNG, JPEG, or WebP magic header.
fn is_image(bytes: &[u8]) -> bool {
  bytes.starts_with(b"\x89PNG\r\n\x1a\n")
    || bytes.starts_with(b"\xff\xd8\xff")
    || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// Resolves `path` only if it lies inside the runner's `private` staging
/// directory, never reading arbitrary host files.
async fn in_private(path: &Path, private: &Path) -> Option<PathBuf> {
  let private = tokio::fs::canonicalize(private).await.ok()?;
  let resolved = tokio::fs::canonicalize(path).await.ok()?;
  resolved.starts_with(&private).then_some(resolved)
}

/// An image of a comparison, read from the runner's private staging copy.
struct Image {
  digest: String,
  path: PathBuf,
  size: u64,
}

async fn image(path: &Path, private: &Path) -> Option<Image> {
  let resolved = in_private(path, private).await?;
  let meta = tokio::fs::metadata(&resolved).await.ok()?;
  if !meta.is_file() {
    return None;
  }
  let size = meta.len();
  if size == 0 || size > MAX_BLOB {
    return None;
  }
  let bytes = tokio::fs::read(&resolved).await.ok()?;
  if !is_image(&bytes) {
    tracing::warn!(path = %resolved.display(), "rejecting non-image visual blob");
    return None;
  }
  Some(Image {
    digest: sha256_hex(&bytes),
    path: resolved,
    size,
  })
}

async fn image_at(path: Option<PathBuf>, private: &Path) -> Option<Image> {
  match path {
    Some(path) => image(&path, private).await,
    None => None,
  }
}

/// The screenshots a finished test compared, as records naming their
/// images by digest, and the indexes of the attachments they came from, so
/// those are not also kept as artifacts.
pub async fn records(
  prepared: &Prepared,
  private: &Path,
  outcome: &Value,
) -> (Vec<VisualRecord>, Vec<(String, PathBuf, u64)>, HashSet<usize>) {
  let attachments: Vec<(usize, &str, &str)> = outcome["attachments"]
    .as_array()
    .into_iter()
    .flatten()
    .enumerate()
    .filter_map(|(index, a)| Some((index, a["name"].as_str()?, a["path"].as_str()?)))
    .collect();
  let mut consumed = HashSet::new();
  let mut images: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
  let mut records = Vec::new();
  for snapshot in outcome["snapshots"].as_array().into_iter().flatten() {
    if snapshot["kind"] != "screenshot" {
      continue;
    }
    let mut attached = |field: &str| -> Option<PathBuf> {
      let name = snapshot[field].as_str()?;
      let (index, _, path) = attachments.iter().find(|(_, n, _)| *n == name)?;
      consumed.insert(*index);
      Some(PathBuf::from(path))
    };
    let actual = attached("actual");
    let expected = attached("expected");
    let diff = attached("diff");
    let _ = attached("previous");
    let snapshot_path = snapshot["snapshot_path"].as_str().unwrap_or_default();
    let snapshot_file = snapshot["snapshot_file"].as_str().filter(|path| !path.is_empty());
    let status = snapshot["status"].as_str().unwrap_or_default();
    // A baseline written by this very run is the screenshot itself, not
    // something it was compared with. Read only from the runner's staged
    // `snapshot_file` copy, never directly from untrusted `snapshot_path`.
    let expected = match (status, expected) {
      ("written" | "missing", _) => None,
      (_, Some(path)) => Some(path),
      ("passed", None) => snapshot_file.map(PathBuf::from),
      _ => None,
    };
    let (actual, expected, diff) = (
      image_at(actual, private).await,
      image_at(expected, private).await,
      image_at(diff, private).await,
    );
    let Some(status) = VisualStatus::of_ferridriver(status, actual.is_some()) else {
      continue;
    };
    for image in [&actual, &expected, &diff].into_iter().flatten() {
      images.insert(image.digest.clone(), (image.path.clone(), image.size));
    }
    let u64_of = |field: &str| snapshot[field].as_u64();
    let u32_of = |field: &str| snapshot[field].as_u64().and_then(|n| u32::try_from(n).ok());
    records.push(VisualRecord {
      name: snapshot["name"].as_str().unwrap_or("screenshot.png").to_owned(),
      status,
      path: if prepared.managed {
        prepared.place(snapshot_path)
      } else {
        None
      },
      platform: prepared.platform.clone(),
      failed: snapshot["failed"].as_bool().unwrap_or(false),
      message: snapshot["message"].as_str().map(str::to_owned),
      diff_pixels: u64_of("diff_pixels"),
      diff_ratio: snapshot["diff_ratio"].as_f64(),
      width: u32_of("width"),
      height: u32_of("height"),
      threshold: snapshot["threshold"].as_f64(),
      max_diff_pixels: u64_of("max_diff_pixels"),
      max_diff_pixel_ratio: snapshot["max_diff_pixel_ratio"].as_f64(),
      actual: actual.map(|image| image.digest),
      expected: expected.map(|image| image.digest),
      diff: diff.map(|image| image.digest),
    });
  }
  let images = images
    .into_iter()
    .map(|(digest, (path, size))| (digest, path, size))
    .collect();
  (records, images, consumed)
}

/// Uploads the images the organization lacks, a pack at a time. Returns
/// the digests that could not be kept, which their records then leave out.
pub async fn upload(
  plane: &ControlPlane,
  job: Uuid,
  private: &Path,
  images: &[(String, PathBuf, u64)],
) -> HashSet<String> {
  let mut failed = HashSet::new();
  if images.is_empty() {
    return failed;
  }
  let digests: Vec<String> = images.iter().map(|(digest, _, _)| digest.clone()).collect();
  let missing: HashSet<String> = match plane.missing_blobs(job, &digests).await {
    Ok(missing) => missing.into_iter().collect(),
    Err(error) => {
      tracing::warn!(%job, error = %format!("{error:#}"), "could not ask which screenshots to keep");
      return digests.into_iter().collect();
    },
  };
  let mut pack = Vec::new();
  let mut packed: Vec<String> = Vec::new();
  for (digest, path, size) in images.iter().filter(|(digest, _, _)| missing.contains(digest)) {
    if !pack.is_empty() && pack.len() as u64 + size > PACK_BYTES {
      send(
        plane,
        job,
        std::mem::take(&mut pack),
        std::mem::take(&mut packed),
        &mut failed,
      )
      .await;
    }
    let Some(resolved) = in_private(path, private).await else {
      failed.insert(digest.clone());
      continue;
    };
    match tokio::fs::read(&resolved).await {
      Ok(bytes) if is_image(&bytes) && sha256_hex(&bytes) == *digest => {
        pack.extend_from_slice(pack_header(digest, bytes.len() as u64).as_bytes());
        pack.extend_from_slice(&bytes);
        packed.push(digest.clone());
      },
      _ => {
        failed.insert(digest.clone());
      },
    }
  }
  if !pack.is_empty() {
    send(plane, job, pack, packed, &mut failed).await;
  }
  failed
}

async fn send(plane: &ControlPlane, job: Uuid, pack: Vec<u8>, digests: Vec<String>, failed: &mut HashSet<String>) {
  if let Err(error) = plane.upload_blobs(job, pack).await {
    tracing::warn!(%job, error = %format!("{error:#}"), images = digests.len(), "screenshots not kept");
    failed.extend(digests);
  }
}

/// The records of a finished test with their images kept, and the
/// attachments they consumed.
pub async fn forward(
  plane: &ControlPlane,
  job: Uuid,
  prepared: &Prepared,
  private: &Path,
  outcome: &Value,
) -> (Vec<VisualRecord>, HashSet<usize>) {
  let (mut records, images, consumed) = records(prepared, private, outcome).await;
  let failed = upload(plane, job, private, &images).await;
  if !failed.is_empty() {
    let keep = |digest: &mut Option<String>| {
      if digest.as_ref().is_some_and(|d| failed.contains(d)) {
        *digest = None;
      }
    };
    for record in &mut records {
      keep(&mut record.actual);
      keep(&mut record.expected);
      keep(&mut record.diff);
    }
  }
  (records, consumed)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::exec::files::JobFiles;

  const PNG_EXPECTED: &[u8] = b"\x89PNG\r\n\x1a\nexpected";
  const PNG_ACTUAL: &[u8] = b"\x89PNG\r\n\x1a\nactual";
  const PNG_DIFF: &[u8] = b"\x89PNG\r\n\x1a\ndiff";

  fn prepared(base: &Path, managed: bool) -> Prepared {
    Prepared {
      base: base.to_path_buf(),
      platform: "linux-x64".to_owned(),
      managed,
      update: Some(SnapshotUpdate::Missing),
    }
  }

  #[test]
  fn the_template_points_into_the_job_directory_only_when_baselines_are_managed() {
    let base = Path::new("/work/job/baselines");
    assert_eq!(
      prepared(base, true).template().unwrap(),
      "/work/job/baselines/{testFilePath}/{arg}{-projectName}{ext}"
    );
    assert!(prepared(base, false).template().is_none());
    assert_eq!(
      prepared(base, true)
        .place("/work/job/baselines/tests/home.spec.ts/hero.png")
        .as_deref(),
      Some("tests/home.spec.ts/hero.png")
    );
    assert_eq!(prepared(base, true).place("/elsewhere/hero.png"), None);
  }

  #[tokio::test]
  async fn snapshot_records_name_their_images_by_digest() {
    let work = std::env::temp_dir().join(format!("ferricheck-visual-{}", Uuid::now_v7()));
    let dir = work.join("job");
    let files = JobFiles::new(&work, Uuid::nil(), &dir).await.unwrap();
    let base = dir.join("baselines");
    std::fs::create_dir_all(base.join("a.spec.ts")).unwrap();
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(base.join("a.spec.ts/hero.png"), PNG_EXPECTED).unwrap();
    std::fs::write(dir.join("out/hero-actual.png"), PNG_ACTUAL).unwrap();
    std::fs::write(dir.join("out/hero-diff.png"), PNG_DIFF).unwrap();
    std::fs::write(dir.join("out/hero-expected.png"), PNG_EXPECTED).unwrap();
    std::fs::write(dir.join("out/t.zip"), b"PK\x03\x04").unwrap();
    let mut outcome = serde_json::json!({
      "attachments": [
        { "name": "trace", "content_type": "application/zip", "path": dir.join("out/t.zip") },
        { "name": "hero-expected.png", "content_type": "image/png", "path": dir.join("out/hero-expected.png") },
        { "name": "hero-actual.png", "content_type": "image/png", "path": dir.join("out/hero-actual.png") },
        { "name": "hero-diff.png", "content_type": "image/png", "path": dir.join("out/hero-diff.png") },
      ],
      "snapshots": [
        { "name": "hero.png", "kind": "screenshot", "status": "changed", "failed": true,
          "snapshot_path": base.join("a.spec.ts/hero.png"), "expected": "hero-expected.png",
          "actual": "hero-actual.png", "diff": "hero-diff.png", "diff_pixels": 12, "diff_ratio": 0.012,
          "width": 100, "height": 10, "max_diff_pixel_ratio": 0.01 },
        { "name": "value.txt", "kind": "snapshot", "status": "passed", "snapshot_path": "/x/value.txt" },
      ],
    });
    files.take_attachments("0", &mut outcome, &[]).await;
    let (found, images, consumed) = super::records(&prepared(&base, true), files.private(), &outcome).await;
    assert_eq!(found.len(), 1, "text snapshots are not visual comparisons");
    let record = &found[0];
    assert_eq!(record.status, VisualStatus::Changed);
    assert_eq!(record.path.as_deref(), Some("a.spec.ts/hero.png"));
    assert_eq!(record.actual.as_deref(), Some(sha256_hex(PNG_ACTUAL).as_str()));
    assert_eq!(record.expected.as_deref(), Some(sha256_hex(PNG_EXPECTED).as_str()));
    assert_eq!(record.diff_pixels, Some(12));
    assert_eq!(images.len(), 3);
    assert_eq!(consumed, HashSet::from([1, 2, 3]), "the trace stays an artifact");
    let mut passed = serde_json::json!({ "attachments": [], "snapshots": [
      { "name": "hero.png", "kind": "screenshot", "status": "passed", "snapshot_path": base.join("a.spec.ts/hero.png") },
    ] });
    files.take_attachments("1", &mut passed, &[]).await;
    let (passing, _, _) = super::records(&prepared(&base, true), files.private(), &passed).await;
    assert_eq!(passing[0].status, VisualStatus::Passed);
    assert_eq!(
      passing[0].expected.as_deref(),
      Some(sha256_hex(PNG_EXPECTED).as_str()),
      "a pass names its baseline"
    );
    std::fs::remove_dir_all(work).unwrap();
  }

  #[tokio::test]
  async fn malicious_snapshot_paths_outside_job_root_symlinks_and_non_images_are_rejected() {
    let work = std::env::temp_dir().join(format!("ferricheck-visual-escape-{}", Uuid::now_v7()));
    let dir = work.join("job");
    let files = JobFiles::new(&work, Uuid::nil(), &dir).await.unwrap();
    let base = dir.join("baselines");
    std::fs::create_dir_all(base.join("a.spec.ts")).unwrap();

    // A host file outside JobFiles::root, even one wearing a PNG magic header.
    let outside_png = work.join("secret.png");
    std::fs::write(&outside_png, PNG_EXPECTED).unwrap();
    // A symlink inside JobFiles::root pointing outside.
    let symlink_png = base.join("a.spec.ts/link.png");
    std::os::unix::fs::symlink(&outside_png, &symlink_png).unwrap();
    // A regular non-image file inside JobFiles::root.
    let fake_image = base.join("a.spec.ts/passwd.png");
    std::fs::write(&fake_image, b"root:x:0:0:root:/root:/bin/sh\n").unwrap();

    let mut outcome = serde_json::json!({
      "attachments": [],
      "snapshots": [
        { "name": "etc.png", "kind": "screenshot", "status": "passed", "snapshot_path": "/etc/passwd" },
        { "name": "out.png", "kind": "screenshot", "status": "passed", "snapshot_path": outside_png },
        { "name": "sym.png", "kind": "screenshot", "status": "passed", "snapshot_path": symlink_png },
        { "name": "forged.png", "kind": "screenshot", "status": "passed", "snapshot_file": outside_png },
        { "name": "text.png", "kind": "screenshot", "status": "passed", "snapshot_path": fake_image },
      ],
    });
    files.take_attachments("0", &mut outcome, &[]).await;
    let (found, images, _) = super::records(&prepared(&base, true), files.private(), &outcome).await;
    assert!(images.is_empty(), "no host or non-image file may be read: {images:?}");
    for record in &found {
      assert!(record.expected.is_none(), "record {} leaked expected", record.name);
      assert!(record.actual.is_none(), "record {} leaked actual", record.name);
      assert!(record.diff.is_none(), "record {} leaked diff", record.name);
    }

    // Even if visual::records is invoked directly without take_attachments,
    // files outside `private` are still refused.
    let direct = serde_json::json!({
      "attachments": [],
      "snapshots": [
        { "name": "direct.png", "kind": "screenshot", "status": "passed", "snapshot_file": outside_png },
      ],
    });
    let (direct_found, direct_images, _) = super::records(&prepared(&base, true), files.private(), &direct).await;
    assert_eq!(direct_images.len(), 0);
    assert!(direct_found[0].expected.is_none());

    std::fs::remove_dir_all(work).unwrap();
  }
}
