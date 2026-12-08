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
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use ferricheck_core::protocol::Job;
use ferricheck_core::suite::{MAX_BLOB, pack_header, sha256_hex, valid_path};
use ferricheck_core::visual::{IgnoreRegion, SnapshotUpdate, VisualRecord, VisualStatus};
use flate2::read::ZlibDecoder;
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
  /// Saved pixel ignore regions keyed by baseline relative path.
  pub masks: BTreeMap<String, Vec<IgnoreRegion>>,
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
  let mut prepared = Prepared {
    base,
    platform,
    managed: visual.managed,
    update: visual.update,
    masks: BTreeMap::new(),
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
    if !baseline.masks.is_empty() {
      prepared.masks.insert(baseline.path.clone(), baseline.masks.clone());
    }
  }
  if !prepared.masks.is_empty()
    && let Ok(encoded) = serde_json::to_vec_pretty(&prepared.masks)
  {
    let sidecar = prepared.base.join("visual-masks.json");
    if let Err(error) = tokio::fs::write(&sidecar, encoded).await {
      tracing::warn!(job = %job.id, %error, "could not write visual-masks.json sidecar");
    }
  }
  tracing::info!(
    job = %job.id,
    baselines = set.baselines.len(),
    masked = prepared.masks.len(),
    platform = prepared.platform,
    "baselines in place"
  );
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
    let (actual, expected, mut diff) = (
      image_at(actual, private).await,
      image_at(expected, private).await,
      image_at(diff, private).await,
    );
    let Some(status) = VisualStatus::of_ferridriver(status, actual.is_some()) else {
      continue;
    };
    let rel_path = if prepared.managed {
      prepared.place(snapshot_path)
    } else {
      None
    };
    let u64_of = |field: &str| snapshot[field].as_u64();
    let u32_of = |field: &str| snapshot[field].as_u64().and_then(|n| u32::try_from(n).ok());
    let mut record = VisualRecord {
      name: snapshot["name"].as_str().unwrap_or("screenshot.png").to_owned(),
      status,
      path: rel_path,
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
      actual: None,
      expected: None,
      diff: None,
    };
    if reevaluate_masked(prepared, &mut record, actual.as_ref(), expected.as_ref()).await {
      diff = None;
    }
    for image in [&actual, &expected, &diff].into_iter().flatten() {
      images.insert(image.digest.clone(), (image.path.clone(), image.size));
    }
    record.actual = actual.map(|image| image.digest);
    record.expected = expected.map(|image| image.digest);
    record.diff = diff.map(|image| image.digest);
    records.push(record);
  }
  let images = images
    .into_iter()
    .map(|(digest, (path, size))| (digest, path, size))
    .collect();
  (records, images, consumed)
}

/// Maximum pixel count decoded in memory for masked visual re-evaluation
/// (64 megapixels = 256 MiB RGBA).
const MAX_DECODED_PIXELS: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MaskedDiff {
  pub diff_pixels: u64,
  pub diff_ratio: f64,
}

struct DecodedPng {
  width: u32,
  height: u32,
  rgba: Vec<u8>,
}

fn within_thresholds(
  diff_pixels: u64,
  diff_ratio: f64,
  max_diff_pixels: Option<u64>,
  max_diff_pixel_ratio: Option<f64>,
) -> bool {
  if diff_pixels == 0 {
    return true;
  }
  match (max_diff_pixels, max_diff_pixel_ratio) {
    (Some(max_px), Some(max_ratio)) => diff_pixels <= max_px && diff_ratio <= max_ratio,
    (Some(max_px), None) => diff_pixels <= max_px,
    (None, Some(max_ratio)) => diff_ratio <= max_ratio,
    (None, None) => false,
  }
}

fn pixel_masked(x: u32, y: u32, masks: &[IgnoreRegion]) -> bool {
  masks.iter().any(|region| {
    x >= region.x
      && x < region.x.saturating_add(region.width)
      && y >= region.y
      && y < region.y.saturating_add(region.height)
  })
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
  let a_i = i32::from(a);
  let b_i = i32::from(b);
  let c_i = i32::from(c);
  let p = a_i + b_i - c_i;
  let pa = (p - a_i).abs();
  let pb = (p - b_i).abs();
  let pc = (p - c_i).abs();
  if pa <= pb && pa <= pc {
    a
  } else if pb <= pc {
    b
  } else {
    c
  }
}

/// Re-evaluates a changed visual record against saved ignore masks. Returns
/// `true` when the comparison now passes (so the caller should drop any stale
/// diff image).
async fn reevaluate_masked(
  prepared: &Prepared,
  record: &mut VisualRecord,
  actual: Option<&Image>,
  expected: Option<&Image>,
) -> bool {
  if record.status != VisualStatus::Changed {
    return false;
  }
  let Some(masks) = record.path.as_deref().and_then(|path| prepared.masks.get(path)) else {
    return false;
  };
  if masks.is_empty() {
    return false;
  }
  let (Some(actual_img), Some(expected_img)) = (actual, expected) else {
    return false;
  };
  let (Ok(actual_bytes), Ok(expected_bytes)) = (
    tokio::fs::read(&actual_img.path).await,
    tokio::fs::read(&expected_img.path).await,
  ) else {
    return false;
  };
  let Some(masked) = compare_png_masked(&actual_bytes, &expected_bytes, masks, record.threshold.unwrap_or(0.2)) else {
    return false;
  };
  record.diff_pixels = Some(masked.diff_pixels);
  record.diff_ratio = Some(masked.diff_ratio);
  if within_thresholds(
    masked.diff_pixels,
    masked.diff_ratio,
    record.max_diff_pixels,
    record.max_diff_pixel_ratio,
  ) {
    record.status = VisualStatus::Passed;
    record.failed = false;
    record.message = None;
    return true;
  }
  false
}

struct ParsedPngChunks {
  width: u32,
  height: u32,
  color_type: u8,
  palette: Vec<[u8; 3]>,
  trns: Vec<u8>,
  idat: Vec<u8>,
}

fn parse_png_chunks(bytes: &[u8]) -> Option<ParsedPngChunks> {
  if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
    return None;
  }
  let mut pos = 8usize;
  let mut width = 0u32;
  let mut height = 0u32;
  let mut color_type = 0u8;
  let mut saw_ihdr = false;
  let mut palette: Vec<[u8; 3]> = Vec::new();
  let mut trns: Vec<u8> = Vec::new();
  let mut idat = Vec::new();

  while pos + 12 <= bytes.len() {
    let len = usize::try_from(u32::from_be_bytes([
      bytes[pos],
      bytes[pos + 1],
      bytes[pos + 2],
      bytes[pos + 3],
    ]))
    .ok()?;
    let chunk_type = &bytes[pos + 4..pos + 8];
    let data_start = pos + 8;
    let data_end = data_start.checked_add(len)?;
    let next_pos = data_end.checked_add(4)?;
    if next_pos > bytes.len() {
      return None;
    }
    let data = &bytes[data_start..data_end];
    match chunk_type {
      b"IHDR" => {
        if data.len() != 13 {
          return None;
        }
        width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        color_type = data[9];
        if width == 0 || height == 0 || data[8] != 8 || data[10] != 0 || data[11] != 0 || data[12] != 0 {
          return None;
        }
        saw_ihdr = true;
      },
      b"PLTE" => {
        let (chunks, rem) = data.as_chunks::<3>();
        if !rem.is_empty() {
          return None;
        }
        palette = chunks.to_vec();
      },
      b"tRNS" => trns = data.to_vec(),
      b"IDAT" => {
        if idat.len().saturating_add(data.len()) > usize::try_from(MAX_BLOB).unwrap_or(usize::MAX) {
          return None;
        }
        idat.extend_from_slice(data);
      },
      b"IEND" => break,
      _ => {},
    }
    pos = next_pos;
  }
  (saw_ihdr && !idat.is_empty()).then_some(ParsedPngChunks {
    width,
    height,
    color_type,
    palette,
    trns,
    idat,
  })
}

fn append_rgba_row(rgba: &mut Vec<u8>, curr: &[u8], color_type: u8, palette: &[[u8; 3]], trns: &[u8]) -> Option<()> {
  match color_type {
    0 => {
      for &g in curr {
        rgba.extend_from_slice(&[g, g, g, 255]);
      }
    },
    2 => {
      for px in curr.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
      }
    },
    3 => {
      for &idx in curr {
        let rgb = *palette.get(usize::from(idx))?;
        let alpha = trns.get(usize::from(idx)).copied().unwrap_or(255);
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
      }
    },
    4 => {
      for px in curr.as_chunks::<2>().0 {
        rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
      }
    },
    6 => rgba.extend_from_slice(curr),
    _ => return None,
  }
  Some(())
}

/// Decodes a standard non-interlaced 8-bit PNG into RGBA pixels. Returns `None`
/// for non-PNG inputs, interlaced/unsupported bit depths, or malformed data.
fn decode_png_rgba(bytes: &[u8]) -> Option<DecodedPng> {
  let parsed = parse_png_chunks(bytes)?;
  let bpp: usize = match parsed.color_type {
    0 | 3 => 1,
    2 => 3,
    4 => 2,
    6 => 4,
    _ => return None,
  };
  let w = usize::try_from(parsed.width).ok()?;
  let h = usize::try_from(parsed.height).ok()?;
  let pixels = w.checked_mul(h)?;
  if pixels > MAX_DECODED_PIXELS {
    return None;
  }
  let stride = w.checked_mul(bpp)?;
  let expected_raw = h.checked_mul(stride.checked_add(1)?)?;

  let mut decoder = ZlibDecoder::new(parsed.idat.as_slice()).take(u64::try_from(expected_raw).ok()?.saturating_add(1));
  let mut raw = Vec::with_capacity(expected_raw);
  decoder.read_to_end(&mut raw).ok()?;
  if raw.len() != expected_raw {
    return None;
  }

  let mut prev = vec![0u8; stride];
  let mut curr = vec![0u8; stride];
  let mut rgba = Vec::with_capacity(pixels.checked_mul(4)?);

  for row in 0..h {
    let start = row * (stride + 1);
    let filter_type = raw[start];
    let scan = &raw[start + 1..start + 1 + stride];
    for x in 0..stride {
      let left = if x >= bpp { curr[x - bpp] } else { 0 };
      let up = prev[x];
      let up_left = if x >= bpp { prev[x - bpp] } else { 0 };
      curr[x] = match filter_type {
        0 => scan[x],
        1 => scan[x].wrapping_add(left),
        2 => scan[x].wrapping_add(up),
        3 => scan[x].wrapping_add(u8::midpoint(left, up)),
        4 => scan[x].wrapping_add(paeth_predictor(left, up, up_left)),
        _ => return None,
      };
    }
    append_rgba_row(&mut rgba, &curr, parsed.color_type, &parsed.palette, &parsed.trns)?;
    std::mem::swap(&mut prev, &mut curr);
  }

  Some(DecodedPng {
    width: parsed.width,
    height: parsed.height,
    rgba,
  })
}

fn yiq_delta_squared(p1: &[u8], p2: &[u8]) -> f64 {
  if p1 == p2 {
    return 0.0;
  }
  let blend = |c: u8, alpha: u8| -> f64 {
    if alpha == 255 {
      f64::from(c)
    } else {
      255.0 + (f64::from(c) - 255.0) * (f64::from(alpha) / 255.0)
    }
  };
  let dr = blend(p1[0], p1[3]) - blend(p2[0], p2[3]);
  let dg = blend(p1[1], p1[3]) - blend(p2[1], p2[3]);
  let db = blend(p1[2], p1[3]) - blend(p2[2], p2[3]);
  let y = dr * 0.298_895_31 + dg * 0.586_622_47 + db * 0.114_482_23;
  let i = dr * 0.595_977_99 - dg * 0.274_176_10 - db * 0.321_801_89;
  let q = dr * 0.211_470_17 - dg * 0.522_617_11 + db * 0.311_146_94;
  0.5053 * y * y + 0.299 * i * i + 0.1957 * q * q
}

/// Re-compares two PNG images using pixelmatch's YIQ color distance while
/// ignoring all pixels inside any rectangle in `masks`. Returns `None` if the
/// images cannot be decoded or have mismatched dimensions.
#[must_use]
pub(crate) fn compare_png_masked(
  actual_bytes: &[u8],
  expected_bytes: &[u8],
  masks: &[IgnoreRegion],
  threshold: f64,
) -> Option<MaskedDiff> {
  let actual = decode_png_rgba(actual_bytes)?;
  let expected = decode_png_rgba(expected_bytes)?;
  if actual.width != expected.width || actual.height != expected.height {
    return None;
  }
  let clamped = if threshold.is_finite() {
    threshold.clamp(0.0, 1.0)
  } else {
    0.2
  };
  let max_delta = 35_215.0 * clamped * clamped;
  let mut diff_pixels = 0u64;
  for y in 0..actual.height {
    for x in 0..actual.width {
      if pixel_masked(x, y, masks) {
        continue;
      }
      let offset = (usize::try_from(y).ok()? * usize::try_from(actual.width).ok()? + usize::try_from(x).ok()?) * 4;
      let p1 = &actual.rgba[offset..offset + 4];
      let p2 = &expected.rgba[offset..offset + 4];
      if yiq_delta_squared(p1, p2) > max_delta {
        diff_pixels += 1;
      }
    }
  }
  let total_pixels = u64::from(actual.width) * u64::from(actual.height);
  #[expect(
    clippy::cast_precision_loss,
    reason = "pixel counts fit well within f64's 53-bit significand for visual diff ratios"
  )]
  let diff_ratio = if total_pixels == 0 {
    0.0
  } else {
    diff_pixels as f64 / total_pixels as f64
  };
  Some(MaskedDiff {
    diff_pixels,
    diff_ratio,
  })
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
      masks: BTreeMap::new(),
    }
  }

  fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write as _;

    fn chunk(kind: [u8; 4], data: &[u8], out: &mut Vec<u8>) {
      out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
      out.extend_from_slice(&kind);
      out.extend_from_slice(data);
      // Dummy CRC (decoder does not require CRC validation; kept 4 bytes).
      out.extend_from_slice(&0u32.to_be_bytes());
    }

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(*b"IHDR", &ihdr, &mut out);

    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((height as usize) * (stride + 1));
    for row in 0..(height as usize) {
      raw.push(0);
      raw.extend_from_slice(&rgba[row * stride..(row + 1) * stride]);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).unwrap();
    let compressed = enc.finish().unwrap();
    chunk(*b"IDAT", &compressed, &mut out);
    chunk(*b"IEND", &[], &mut out);
    out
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
    let (found, images, consumed) = records(&prepared(&base, true), files.private(), &outcome).await;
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
    let (passing, _, _) = records(&prepared(&base, true), files.private(), &passed).await;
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
    let (found, images, _) = records(&prepared(&base, true), files.private(), &outcome).await;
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
    let (direct_found, direct_images, _) = records(&prepared(&base, true), files.private(), &direct).await;
    assert_eq!(direct_images.len(), 0);
    assert!(direct_found[0].expected.is_none());

    std::fs::remove_dir_all(work).unwrap();
  }

  #[tokio::test]
  async fn masked_regions_pass_when_diff_is_strictly_inside_mask_and_fail_outside() {
    let work = std::env::temp_dir().join(format!("ferricheck-visual-masks-{}", Uuid::now_v7()));
    let dir = work.join("job");
    let files = JobFiles::new(&work, Uuid::nil(), &dir).await.unwrap();
    let base = dir.join("baselines");
    std::fs::create_dir_all(base.join("a.spec.ts")).unwrap();
    std::fs::create_dir_all(dir.join("out")).unwrap();

    // 10x10 solid blue baseline PNG.
    let expected_pixels: Vec<u8> = [0u8, 0, 255, 255].repeat(100);
    let expected_png = encode_rgba_png(10, 10, &expected_pixels);

    // Actual #1 differs ONLY inside rectangle (2..6, 3..7).
    let mut actual_inside_pixels = expected_pixels.clone();
    for y in 3..7 {
      for x in 2..6 {
        let off = (y * 10 + x) * 4;
        actual_inside_pixels[off..off + 4].copy_from_slice(&[255, 0, 0, 255]);
      }
    }
    let actual_inside_png = encode_rgba_png(10, 10, &actual_inside_pixels);

    // Actual #2 also differs at (0, 0) outside the mask.
    let mut actual_outside_pixels = actual_inside_pixels.clone();
    actual_outside_pixels[0..4].copy_from_slice(&[255, 255, 0, 255]);
    let actual_outside_png = encode_rgba_png(10, 10, &actual_outside_pixels);

    std::fs::write(base.join("a.spec.ts/hero.png"), &expected_png).unwrap();
    std::fs::write(dir.join("out/hero-expected.png"), &expected_png).unwrap();
    std::fs::write(dir.join("out/hero-actual-inside.png"), &actual_inside_png).unwrap();
    std::fs::write(dir.join("out/hero-actual-outside.png"), &actual_outside_png).unwrap();
    std::fs::write(dir.join("out/hero-diff.png"), PNG_DIFF).unwrap();

    let mut prep = prepared(&base, true);
    prep.masks.insert(
      "a.spec.ts/hero.png".to_owned(),
      vec![IgnoreRegion {
        x: 2,
        y: 3,
        width: 4,
        height: 4,
        reason: Some("live clock".into()),
      }],
    );

    let mut outcome_inside = serde_json::json!({
      "attachments": [
        { "name": "hero-expected.png", "content_type": "image/png", "path": dir.join("out/hero-expected.png") },
        { "name": "hero-actual.png", "content_type": "image/png", "path": dir.join("out/hero-actual-inside.png") },
        { "name": "hero-diff.png", "content_type": "image/png", "path": dir.join("out/hero-diff.png") },
      ],
      "snapshots": [
        { "name": "hero.png", "kind": "screenshot", "status": "changed", "failed": true,
          "message": "16 pixels differed",
          "snapshot_path": base.join("a.spec.ts/hero.png"), "expected": "hero-expected.png",
          "actual": "hero-actual.png", "diff": "hero-diff.png", "diff_pixels": 16, "diff_ratio": 0.16,
          "width": 10, "height": 10, "threshold": 0.2 },
      ],
    });
    files.take_attachments("inside", &mut outcome_inside, &[]).await;
    let (records_inside, images_inside, _) = records(&prep, files.private(), &outcome_inside).await;
    assert_eq!(records_inside.len(), 1);
    assert_eq!(records_inside[0].status, VisualStatus::Passed);
    assert!(!records_inside[0].failed);
    assert_eq!(records_inside[0].diff_pixels, Some(0));
    assert_eq!(records_inside[0].diff_ratio, Some(0.0));
    assert!(records_inside[0].diff.is_none(), "stale diff image should be omitted");
    assert!(records_inside[0].message.is_none());
    assert_eq!(images_inside.len(), 2, "only actual and expected uploaded");

    let mut outcome_outside = serde_json::json!({
      "attachments": [
        { "name": "hero-expected.png", "content_type": "image/png", "path": dir.join("out/hero-expected.png") },
        { "name": "hero-actual.png", "content_type": "image/png", "path": dir.join("out/hero-actual-outside.png") },
        { "name": "hero-diff.png", "content_type": "image/png", "path": dir.join("out/hero-diff.png") },
      ],
      "snapshots": [
        { "name": "hero.png", "kind": "screenshot", "status": "changed", "failed": true,
          "snapshot_path": base.join("a.spec.ts/hero.png"), "expected": "hero-expected.png",
          "actual": "hero-actual.png", "diff": "hero-diff.png", "diff_pixels": 17, "diff_ratio": 0.17,
          "width": 10, "height": 10, "threshold": 0.2 },
      ],
    });
    files.take_attachments("outside", &mut outcome_outside, &[]).await;
    let (records_outside, _, _) = records(&prep, files.private(), &outcome_outside).await;
    assert_eq!(records_outside.len(), 1);
    assert_eq!(records_outside[0].status, VisualStatus::Changed);
    assert!(records_outside[0].failed);
    assert_eq!(records_outside[0].diff_pixels, Some(1));
    assert!(records_outside[0].diff.is_some());

    std::fs::remove_dir_all(work).unwrap();
  }
}
