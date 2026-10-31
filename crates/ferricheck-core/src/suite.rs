//! Suites on the grid: what ferridriver lists, the content-addressed file
//! tree a run ships, the framing blobs travel in, and what a worker sends
//! back while a unit runs.
//!
//! A run ships its files as blobs named by their SHA-256 and a manifest
//! mapping paths to them; the manifest is a blob of its own kind, named by
//! the digest of its canonical JSON. Blobs travel in a pack: for each one a
//! header line `"<digest> <size>\n"` followed by exactly `size` bytes. The
//! receiver checks each digest as the bytes arrive.

use bytes::{Buf as _, Bytes};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::check::BrowserName;
use crate::model::{ErrorCause, SuiteMode};
use crate::protocol::Artifact;

/// The largest single file a run ships.
pub const MAX_BLOB: u64 = 32 * 1024 * 1024;
/// The most files one manifest names.
pub const MAX_MANIFEST_FILES: usize = 100_000;
const MAX_PATH: usize = 1024;
const MAX_HEADER: usize = 100;

/// What `ferridriver test` and `ferridriver bdd` exit with.
pub mod exit {
  pub const PASSED: i32 = 0;
  /// Some test failed: a result like any other.
  pub const FAILED: i32 = 1;
  /// A usage or config error: the suite's own fault.
  pub const USAGE: i32 = 2;
  /// Stopped by a signal.
  pub const INTERRUPTED: i32 = 3;
  /// A browser that did not launch, a crashed worker: the machine's fault.
  pub const INFRASTRUCTURE: i32 = 4;
}

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
  hex::encode(Sha256::digest(bytes))
}

/// SHA-256 over bytes that arrive in pieces.
#[derive(Debug, Clone, Default)]
pub struct Hasher(Sha256);

impl Hasher {
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  pub fn update(&mut self, bytes: &[u8]) {
    self.0.update(bytes);
  }

  /// Lowercase hex, as [`sha256_hex`] gives.
  #[must_use]
  pub fn finish(self) -> String {
    hex::encode(self.0.finalize())
  }
}

/// A blob or manifest name: 64 lowercase hex characters.
#[must_use]
pub fn valid_digest(digest: &str) -> bool {
  digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// ferridriver's `--list --format json` document (schema 1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Listing {
  pub schema: u32,
  #[serde(default)]
  pub tests: Vec<ListedTest>,
  /// Problems that keep the suite from running as listed: undefined or
  /// ambiguous steps, files that did not load.
  #[serde(default)]
  #[cfg_attr(feature = "openapi", schema(value_type = Vec<Object>))]
  pub errors: Vec<serde_json::Value>,
}

impl Listing {
  /// Each listing error as one line for a person.
  #[must_use]
  pub fn problems(&self) -> Vec<String> {
    self
      .errors
      .iter()
      .map(|error| match error {
        serde_json::Value::String(text) => text.clone(),
        other => {
          let message = other["message"].as_str().unwrap_or_default();
          match (other["file"].as_str(), other["line"].as_u64()) {
            (Some(file), Some(line)) => format!("{file}:{line}: {message}"),
            (Some(file), None) => format!("{file}: {message}"),
            _ if message.is_empty() => other.to_string(),
            _ => message.to_owned(),
          }
        },
      })
      .collect()
  }
}

/// One test as ferridriver lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedTest {
  /// The file's hash and the hash of the project and title path, with the
  /// file taken relative to the config's directory.
  pub stable_id: String,
  /// ferridriver's project (a browser configuration); empty without any.
  #[serde(default)]
  pub project: String,
  /// Relative to the config's directory.
  pub file: String,
  #[serde(default)]
  pub line: Option<u32>,
  #[serde(default)]
  pub column: Option<u32>,
  /// The file, each enclosing `describe` (feature, rule, outline), the test.
  pub title_path: Vec<String>,
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  #[cfg_attr(feature = "openapi", schema(value_type = Vec<Object>))]
  pub annotations: Vec<serde_json::Value>,
  #[serde(default)]
  pub retries: u32,
  /// Milliseconds.
  #[serde(default)]
  pub timeout: u64,
  /// The serial group that must run in one worker, whole.
  #[serde(default)]
  pub group_key: Option<String>,
  #[serde(default)]
  pub repeat_each_index: u32,
}

/// A file tree by content: every path a run needs and the blob it holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Manifest {
  pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ManifestFile {
  /// Relative, `/`-separated, without `.` or `..` segments.
  pub path: String,
  /// The blob holding its bytes.
  pub digest: String,
  pub size: u64,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub executable: bool,
}

/// Whether `path` stays inside the tree it is materialized into.
#[must_use]
pub fn valid_path(path: &str) -> bool {
  !path.is_empty()
    && path.len() <= MAX_PATH
    && !path.contains(['\\', '\0'])
    && !path.starts_with('/')
    && path.split('/').all(|segment| !matches!(segment, "" | "." | ".."))
}

impl Manifest {
  /// The tree of `files`, in the one order its digest is taken over.
  #[must_use]
  pub fn new(mut files: Vec<ManifestFile>) -> Self {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Self { files }
  }

  /// The canonical bytes: compact JSON, files sorted by path.
  #[must_use]
  pub fn to_bytes(&self) -> Vec<u8> {
    serde_json::to_vec(self).unwrap_or_default()
  }

  #[must_use]
  pub fn digest(&self) -> String {
    sha256_hex(&self.to_bytes())
  }

  #[must_use]
  pub fn size(&self) -> u64 {
    self.files.iter().map(|file| file.size).sum()
  }

  /// Every path stays inside the tree and appears once, in order, and
  /// every blob is a digest of an allowed size.
  pub fn validate(&self) -> Result<(), String> {
    if self.files.len() > MAX_MANIFEST_FILES {
      return Err(format!("a manifest names at most {MAX_MANIFEST_FILES} files"));
    }
    for (at, file) in self.files.iter().enumerate() {
      if !valid_path(&file.path) {
        return Err(format!("{} is not a relative path inside the tree", file.path));
      }
      if !valid_digest(&file.digest) {
        return Err(format!("{} names an invalid digest", file.path));
      }
      if file.size > MAX_BLOB {
        return Err(format!(
          "{} is over the {} MiB file limit",
          file.path,
          MAX_BLOB / (1024 * 1024)
        ));
      }
      if at > 0 && self.files[at - 1].path >= file.path {
        return Err(format!("{} is out of order or listed twice", file.path));
      }
      // A file that is also a directory of another would make
      // materializing the tree fail halfway.
      if self
        .files
        .get(at + 1)
        .is_some_and(|next| next.path.starts_with(&format!("{}/", file.path)))
      {
        return Err(format!("{} is both a file and a directory", file.path));
      }
    }
    Ok(())
  }
}

/// The header line that starts a blob in a pack.
#[must_use]
pub fn pack_header(digest: &str, size: u64) -> String {
  format!("{digest} {size}\n")
}

/// What a pack yields as its bytes arrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackEvent {
  Start {
    digest: String,
    size: u64,
  },
  Data(Bytes),
  /// The blob's bytes all arrived; their digest is the receiver's to check.
  End,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PackError {
  #[error("a blob header is malformed")]
  Header,
  #[error("a blob is over the {} MiB file limit", MAX_BLOB / (1024 * 1024))]
  TooLarge,
  #[error("the pack ended in the middle of a blob")]
  Truncated,
}

/// Reads a pack incrementally: feed it chunks as they arrive.
#[derive(Debug, Default)]
pub struct PackDecoder {
  header: Vec<u8>,
  /// Bytes still owed to the blob being read.
  remaining: Option<u64>,
}

impl PackDecoder {
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  pub fn push(&mut self, mut chunk: Bytes) -> Result<Vec<PackEvent>, PackError> {
    let mut events = Vec::new();
    while !chunk.is_empty() {
      if let Some(remaining) = self.remaining {
        let take = usize::try_from(remaining).unwrap_or(usize::MAX).min(chunk.len());
        if take > 0 {
          events.push(PackEvent::Data(chunk.split_to(take)));
        }
        let left = remaining - take as u64;
        if left == 0 {
          events.push(PackEvent::End);
          self.remaining = None;
        } else {
          self.remaining = Some(left);
        }
        continue;
      }
      if let Some(end) = chunk.iter().position(|b| *b == b'\n') {
        self.header.extend_from_slice(&chunk[..end]);
        chunk.advance(end + 1);
        let (digest, size) = self.parse()?;
        self.header.clear();
        events.push(PackEvent::Start { digest, size });
        if size == 0 {
          events.push(PackEvent::End);
        } else {
          self.remaining = Some(size);
        }
      } else {
        self.header.extend_from_slice(&chunk);
        chunk.clear();
      }
      if self.header.len() > MAX_HEADER {
        return Err(PackError::Header);
      }
    }
    Ok(events)
  }

  /// The pack is over; anything half read is an error.
  pub fn finish(&self) -> Result<(), PackError> {
    if self.remaining.is_some() || !self.header.is_empty() {
      Err(PackError::Truncated)
    } else {
      Ok(())
    }
  }

  fn parse(&self) -> Result<(String, u64), PackError> {
    let line = std::str::from_utf8(&self.header).map_err(|_| PackError::Header)?;
    let (digest, size) = line.split_once(' ').ok_or(PackError::Header)?;
    let size: u64 = size.parse().map_err(|_| PackError::Header)?;
    if !valid_digest(digest) {
      return Err(PackError::Header);
    }
    if size > MAX_BLOB {
      return Err(PackError::TooLarge);
    }
    Ok((digest.to_owned(), size))
  }
}

/// A unit of a suite run, as the worker that leased it runs it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SuiteTask {
  pub run_id: Uuid,
  pub unit_id: Uuid,
  /// How often these tests have been handed out, this time included.
  pub delivery: u16,
  pub mode: SuiteMode,
  /// The manifest's digest.
  pub manifest: String,
  /// The config's directory inside the tree; empty for its root.
  pub workdir: String,
  /// The config file in `workdir`, when ferridriver is not to find it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub config: Option<String>,
  pub tests: Vec<UnitTest>,
  /// ferridriver workers for this unit, each with a browser.
  pub workers: u16,
  /// Overrides the config's retries when set.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub retries: Option<u32>,
  pub browser: BrowserName,
  /// How long ferridriver may run before the unit is stopped.
  pub timeout_ms: u64,
  /// The suite's web servers run where the run was started, reached
  /// through its tunnel, so the worker starts none of its own.
  #[serde(default)]
  pub skip_web_server: bool,
}

/// A test of a unit: its stable id and what ferridriver's events name it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UnitTest {
  pub stable_id: String,
  #[serde(default)]
  pub project: String,
  pub file: String,
  pub title_path: Vec<String>,
  #[serde(default)]
  pub repeat_each_index: u32,
}

/// How a test is recognised in ferridriver's event stream, which names it
/// by file and titles rather than by stable id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TestKey {
  pub project: String,
  pub file: String,
  pub titles: Vec<String>,
  pub repeat: u32,
}

impl UnitTest {
  #[must_use]
  pub fn key(&self) -> TestKey {
    TestKey {
      project: self.project.clone(),
      file: self.file.clone(),
      titles: self.title_path.iter().skip(1).cloned().collect(),
      repeat: self.repeat_each_index,
    }
  }
}

impl TestKey {
  /// The key of a stream event's `test_id` in `project`: the file relative
  /// to the config's directory, then the enclosing suites (a suite id is
  /// `file::outer::inner`, or the file alone at the top) and the name.
  #[must_use]
  pub fn of_event(test_id: &serde_json::Value, project: &str) -> Option<Self> {
    let file = test_id["file"].as_str()?;
    let anchored = test_id["root_path"].as_str().unwrap_or(file);
    let mut titles = Vec::new();
    if let Some(suite) = test_id["suite"]
      .as_str()
      .filter(|suite| *suite != file && !suite.is_empty())
    {
      let path = suite.strip_prefix(&format!("{file}::")).unwrap_or(suite);
      titles.extend(path.split("::").map(str::to_owned));
    }
    titles.push(test_id["name"].as_str()?.to_owned());
    Some(Self {
      project: project.to_owned(),
      file: anchored.to_owned(),
      titles,
      repeat: test_id["repeat_each_index"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0),
    })
  }
}

/// Stream events a worker forwards, numbered from 1 within the unit so a
/// resend after a lost answer is recognised and skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct EventBatch {
  pub events: Vec<ForwardedEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ForwardedEvent {
  pub seq: u64,
  /// The test the event is about, matched by the worker against its unit.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub stable_id: Option<String>,
  /// ferridriver's event line as written (blob schema), secrets redacted.
  #[cfg_attr(feature = "openapi", schema(value_type = Object))]
  pub event: serde_json::Value,
  /// For a finished test: the attachments already uploaded as artifacts.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub artifacts: Vec<AttachedArtifact>,
  /// For a finished test: each screenshot it compared, its images already
  /// in the organization's blob store.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub visual: Vec<crate::visual::VisualRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AttachedArtifact {
  /// Its index in the outcome's `attachments`; absent for a file the worker
  /// made itself, such as a browser check's last screenshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub attachment: Option<usize>,
  pub artifact: Artifact,
}

/// A browser check's tests as its run went: ferridriver's listing of the
/// script, and every finished attempt's event as a suite unit forwards it,
/// with the artifacts kept for it. A check reports these with its result
/// rather than as they happen, so the run, its verdict and its tests are
/// recorded together.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UnitResults {
  pub tests: Vec<ListedTest>,
  /// `test-finished` events, in the order the tests finished.
  pub finished: Vec<ForwardedEvent>,
}

impl From<&ListedTest> for UnitTest {
  fn from(test: &ListedTest) -> Self {
    Self {
      stable_id: test.stable_id.clone(),
      project: test.project.clone(),
      file: test.file.clone(),
      title_path: test.title_path.clone(),
      repeat_each_index: test.repeat_each_index,
    }
  }
}

/// How far the control plane has taken a unit's events.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct EventAck {
  /// Every event up to this one is recorded.
  pub seq: u64,
  /// The run stopped handing out work (it failed fast or was cancelled).
  #[serde(default)]
  pub stopped: bool,
}

/// How a unit ended, once its events are all forwarded.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UnitOutcome {
  /// ferridriver's exit status; absent when it never ran or was killed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exit_code: Option<i32>,
  /// Set when the unit could not be judged: the suite's own fault, or the
  /// worker's.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cause: Option<ErrorCause>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// The last event forwarded.
  pub seq: u64,
  pub duration_ms: u64,
}

/// Listing a suite on a worker: what `ferricheck run` does with ferridriver
/// on the developer's machine, for a client with none, such as an agent
/// that only speaks MCP. Listing loads the specs, so it runs where a unit
/// would, sandboxed alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListingTask {
  pub mode: SuiteMode,
  /// The manifest's digest.
  pub manifest: String,
  /// The config's directory inside the tree; empty for its root.
  pub workdir: String,
  /// The config file in `workdir`, when ferridriver is not to find it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub config: Option<String>,
}

/// How a listing ended: the listing's blob, or why there is none.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListingOutcome {
  /// The digest of ferridriver's listing, uploaded as a blob.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub listing: Option<String>,
  /// Tests listed.
  #[serde(default)]
  pub tests: u32,
  /// Problems that keep the suite from running as listed, one line each:
  /// undefined steps, files that did not load.
  #[serde(default)]
  pub problems: Vec<String>,
  /// Set when no listing could be made: the suite's fault (`check`) or the
  /// worker's (`platform`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cause: Option<ErrorCause>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// Blobs a worker asks for, answered as a pack.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BlobRequest {
  pub digests: Vec<String>,
}

#[cfg(test)]
mod tests {
  use super::*;

  fn file(path: &str) -> ManifestFile {
    ManifestFile {
      path: path.to_owned(),
      digest: sha256_hex(path.as_bytes()),
      size: 3,
      executable: false,
    }
  }

  #[test]
  fn paths_stay_inside_the_tree() {
    for path in ["a.ts", "tests/a.spec.ts", "node_modules/@x/y/index.js", ".env.example"] {
      assert!(valid_path(path), "{path}");
    }
    for path in ["", "/etc/passwd", "../x", "a/../b", "a//b", "./a", "a\\b", "a/"] {
      assert!(!valid_path(path), "{path}");
    }
  }

  #[test]
  fn a_manifest_has_one_digest_whatever_the_order_given() {
    let one = Manifest::new(vec![file("b"), file("a")]);
    let two = Manifest::new(vec![file("a"), file("b")]);
    assert_eq!(one.digest(), two.digest());
    assert!(one.validate().is_ok());
    let unsorted = Manifest {
      files: vec![file("b"), file("a")],
    };
    assert!(unsorted.validate().is_err());
    let twice = Manifest {
      files: vec![file("a"), file("a")],
    };
    assert!(twice.validate().is_err());
    let nested = Manifest::new(vec![file("a"), file("a/b")]);
    assert!(nested.validate().is_err());
    let back: Manifest = serde_json::from_slice(&one.to_bytes()).unwrap();
    assert_eq!(back, one);
  }

  #[test]
  fn packs_decode_across_any_chunking() {
    let blobs: [&[u8]; 3] = [b"hello", b"", b"world!"];
    let mut pack = Vec::new();
    for blob in blobs {
      pack.extend_from_slice(pack_header(&sha256_hex(blob), blob.len() as u64).as_bytes());
      pack.extend_from_slice(blob);
    }
    for size in [1, 2, 7, 64, pack.len()] {
      let mut decoder = PackDecoder::new();
      let mut got: Vec<(String, Vec<u8>)> = Vec::new();
      for chunk in pack.chunks(size) {
        for event in decoder.push(Bytes::copy_from_slice(chunk)).unwrap() {
          match event {
            PackEvent::Start { digest, .. } => got.push((digest, Vec::new())),
            PackEvent::Data(bytes) => got.last_mut().unwrap().1.extend_from_slice(&bytes),
            PackEvent::End => {},
          }
        }
      }
      decoder.finish().unwrap();
      let bodies: Vec<&[u8]> = got.iter().map(|(_, body)| body.as_slice()).collect();
      assert_eq!(bodies, blobs, "chunks of {size}");
      assert!(got.iter().all(|(digest, body)| *digest == sha256_hex(body)));
    }
  }

  #[test]
  fn packs_refuse_bad_headers_and_short_bodies() {
    let mut decoder = PackDecoder::new();
    assert_eq!(decoder.push(Bytes::from_static(b"nope 3\nabc")), Err(PackError::Header));
    let mut decoder = PackDecoder::new();
    let huge = pack_header(&sha256_hex(b""), MAX_BLOB + 1);
    assert_eq!(decoder.push(Bytes::from(huge)), Err(PackError::TooLarge));
    let mut decoder = PackDecoder::new();
    let header = pack_header(&sha256_hex(b"abc"), 3);
    decoder.push(Bytes::from(format!("{header}ab"))).unwrap();
    assert_eq!(decoder.finish(), Err(PackError::Truncated));
  }

  #[test]
  fn stream_events_match_listed_tests() {
    let listed = |path: &[&str]| UnitTest {
      stable_id: "id".to_owned(),
      project: String::new(),
      file: path[0].to_owned(),
      title_path: path.iter().map(|s| (*s).to_owned()).collect(),
      repeat_each_index: 0,
    };
    let spec = serde_json::json!({ "repeat_each_index": 0, "file": "tests/a.spec.ts", "suite": "tests/a.spec.ts",
      "name": "adds", "line": 3, "root_path": "tests/a.spec.ts" });
    assert_eq!(
      TestKey::of_event(&spec, ""),
      Some(listed(&["tests/a.spec.ts", "adds"]).key())
    );
    let serial = serde_json::json!({ "file": "tests/a.spec.ts", "suite": "tests/a.spec.ts::serial group",
      "name": "one", "root_path": "tests/a.spec.ts" });
    assert_eq!(
      TestKey::of_event(&serial, ""),
      Some(listed(&["tests/a.spec.ts", "serial group", "one"]).key())
    );
    let outline = serde_json::json!({ "file": "features/math.feature", "suite": "Math::doubling",
      "name": "Example #2", "root_path": "features/math.feature" });
    assert_eq!(
      TestKey::of_event(&outline, ""),
      Some(listed(&["features/math.feature", "Math", "doubling", "Example #2"]).key())
    );
  }

  #[test]
  fn listing_errors_read_as_lines() {
    let listing: Listing = serde_json::from_value(serde_json::json!({
      "schema": 1, "tests": [],
      "errors": [{ "message": "undefined step: I fly", "file": "features/a.feature", "line": 4 }, "plain"]
    }))
    .unwrap();
    assert_eq!(
      listing.problems(),
      ["features/a.feature:4: undefined step: I fly", "plain"]
    );
  }
}
