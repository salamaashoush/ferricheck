//! ferridriver's `stream` reporter as a worker reads it, for suite units and
//! browser checks alike: the file followed line by line as ferridriver
//! writes it, each event redacted and matched to the test it is about, and
//! a finished test's attachments found on disk.
//!
//! ferridriver writes the stream to a file the worker follows rather than
//! to an inherited descriptor: passing one to the child needs code between
//! fork and exec, which this workspace does not allow, and the file is the
//! same lines with nothing lost if the worker reads late.

use std::path::{Path, PathBuf};

use ferricheck_core::suite::{ForwardedEvent, TestKey, UnitTest};
use ferridriver_trace::redact::{RewriteOptions, rewrite_zip};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use crate::secrets::Secrets;

/// A file of the job's read from where the last read stopped.
pub struct Tail {
  path: PathBuf,
  files: crate::exec::files::JobFiles,
  offset: u64,
  partial: Vec<u8>,
}

impl Tail {
  #[must_use]
  pub const fn new(path: PathBuf, files: crate::exec::files::JobFiles) -> Self {
    Self {
      path,
      files,
      offset: 0,
      partial: Vec::new(),
    }
  }

  /// The complete lines written since the last read; a line still being
  /// written waits for the next, unless the writer is `done`.
  pub async fn lines(&mut self, done: bool) -> Vec<Vec<u8>> {
    let mut lines = read_lines(&self.files, &self.path, &mut self.offset, &mut self.partial).await;
    if done && !self.partial.iter().all(u8::is_ascii_whitespace) {
      lines.push(std::mem::take(&mut self.partial));
    }
    lines
  }
}

/// The complete lines written to `path` since `offset`; a line still being
/// written waits in `partial` for the next read.
async fn read_lines(
  files: &crate::exec::files::JobFiles,
  path: &Path,
  offset: &mut u64,
  partial: &mut Vec<u8>,
) -> Vec<Vec<u8>> {
  let Ok(file) = files.open(path) else {
    return Vec::new();
  };
  let mut file = tokio::fs::File::from_std(file);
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
  let mut start = 0;
  while let Some(rel) = partial[start..].iter().position(|b| *b == b'\n') {
    let line = &partial[start..start + rel];
    if !line.iter().all(u8::is_ascii_whitespace) {
      lines.push(line.to_vec());
    }
    start += rel + 1;
  }
  if start > 0 {
    partial.drain(..start);
  }
  lines
}

/// Turns stream lines into events to forward: numbered from 1, the job's
/// secrets redacted from every string, and each matched to the listed test
/// it is about, since ferridriver names a test by file and titles rather
/// than by stable id.
pub struct Events {
  secrets: Secrets,
  redact: bool,
  tests: FxHashMap<TestKey, String>,
  /// The same, ignoring ferridriver's project, for events that do not say.
  loose: FxHashMap<(String, Vec<String>, u32), String>,
  /// The project each ferridriver worker last started a test in.
  started: FxHashMap<u64, String>,
  seq: u64,
}

impl Events {
  #[must_use]
  pub fn new(tests: &[UnitTest], secrets: Secrets) -> Self {
    let redact = secrets.hides_anything();
    let mut events = Self {
      secrets,
      redact,
      tests: FxHashMap::with_capacity_and_hasher(tests.len(), FxBuildHasher),
      loose: FxHashMap::with_capacity_and_hasher(tests.len(), FxBuildHasher),
      started: FxHashMap::default(),
      seq: 0,
    };
    events.load_tests(tests);
    events
  }

  /// Registers listed tests for stable-id matching. Used when the listing
  /// arrives on the stream itself (`run-started` preamble) rather than from
  /// a separate `--list` pass.
  pub fn load_tests(&mut self, tests: &[UnitTest]) {
    self.tests.reserve(tests.len());
    self.loose.reserve(tests.len());
    for test in tests {
      let key = test.key();
      self
        .loose
        .entry((key.file.clone(), key.titles.clone(), key.repeat))
        .or_insert_with(|| test.stable_id.clone());
      self.tests.insert(key, test.stable_id.clone());
    }
  }

  /// One line of the stream as an event without artifacts; `None` for a
  /// line that is not JSON.
  pub fn take(&mut self, line: &[u8]) -> Option<ForwardedEvent> {
    let Ok(mut event) = serde_json::from_slice::<Value>(line) else {
      tracing::debug!("skipping a stream line that is not JSON");
      return None;
    };
    if self.redact {
      redact(&mut event, &self.secrets);
    }
    self.seq += 1;
    let stable_id = match kind(&event) {
      "test-started" => {
        let project = event["project"].as_str().unwrap_or_default().to_owned();
        if let Some(worker) = event["worker_id"].as_u64() {
          self.started.insert(worker, project.clone());
        }
        self.stable_id(&event["test_id"], &project)
      },
      "test-finished" => {
        let project = event["outcome"]["worker_index"]
          .as_u64()
          .and_then(|worker| self.started.get(&worker).cloned())
          .unwrap_or_default();
        self.stable_id(&event["outcome"]["test_id"], &project)
      },
      _ if event.get("test_id").is_some() => {
        let project = event["project"].as_str().unwrap_or_default().to_owned();
        self.stable_id(&event["test_id"], &project)
      },
      _ => None,
    };
    Some(ForwardedEvent {
      seq: self.seq,
      stable_id,
      event,
      artifacts: Vec::new(),
      visual: Vec::new(),
    })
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
}

/// The event's `kind`: `test-finished`, `step-started` and the rest.
#[must_use]
pub fn kind(event: &Value) -> &str {
  event["kind"].as_str().unwrap_or_default()
}

/// Every string in `value` with the job's secrets redacted.
pub fn redact(value: &mut Value, secrets: &Secrets) {
  match value {
    Value::String(text) => secrets.redact_in_place(text),
    Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secrets)),
    Value::Object(map) => map.values_mut().for_each(|item| redact(item, secrets)),
    _ => {},
  }
}

/// A finished test's attachment that lives on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
  /// Its index in the outcome's `attachments`.
  pub index: usize,
  /// ferridriver's name for it: `trace`, `video`, `error-context`.
  pub name: String,
  pub content_type: String,
  pub path: PathBuf,
}

/// The attachments of a `test-finished` event's outcome that have a path.
#[must_use]
pub fn attachments(outcome: &Value) -> Vec<Attachment> {
  outcome["attachments"]
    .as_array()
    .into_iter()
    .flatten()
    .enumerate()
    .filter_map(|(index, attachment)| {
      Some(Attachment {
        index,
        name: attachment["name"].as_str().unwrap_or("attachment").to_owned(),
        content_type: attachment["content_type"]
          .as_str()
          .unwrap_or("application/octet-stream")
          .to_owned(),
        path: PathBuf::from(attachment["path"].as_str()?),
      })
    })
    .collect()
}

/// Rewrites a trace for upload: secrets redacted a second time (the
/// runner's own pass, whatever ferridriver did), password inputs blanked,
/// and media bodies and the duplicate failure screenshot left out. Blocks.
pub fn rewrite_trace(source: &Path, target: &Path, secrets: &Secrets) -> bool {
  let options = RewriteOptions {
    drop_media_bodies: true,
    drop_image_attachments: true,
    blank_credentials: true,
  };
  match rewrite_zip(source, target, secrets.redactor(), options) {
    Ok(_) => true,
    Err(error) => {
      tracing::warn!(error, file = %source.display(), "could not rewrite a trace; not keeping it");
      false
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::AsyncWriteExt as _;

  #[tokio::test]
  async fn the_stream_is_read_line_by_line_as_it_grows() {
    let dir = std::env::temp_dir().join(format!("ferricheck-stream-{}", uuid::Uuid::now_v7()));
    let files = crate::exec::files::JobFiles::new(&dir, uuid::Uuid::nil(), &dir.join("job"))
      .await
      .unwrap();
    let path = dir.join("job/stream.jsonl");
    let mut tail = Tail::new(path.clone(), files);
    assert_eq!(tail.lines(false).await, Vec::<Vec<u8>>::new());
    tokio::fs::write(&path, b"{\"a\":1}\n{\"b\":").await.unwrap();
    assert_eq!(tail.lines(false).await, vec![b"{\"a\":1}".to_vec()]);
    let mut file = tokio::fs::OpenOptions::new().append(true).open(&path).await.unwrap();
    file.write_all(b"2}\n{\"c\":3}").await.unwrap();
    assert_eq!(tail.lines(false).await, vec![b"{\"b\":2}".to_vec()]);
    assert_eq!(tail.lines(true).await, vec![b"{\"c\":3}".to_vec()]);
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
  fn events_are_numbered_and_matched_to_listed_tests() {
    let listed = UnitTest {
      stable_id: "abc-123".into(),
      project: String::new(),
      file: "check.test.ts".into(),
      title_path: vec!["check.test.ts".into(), "group".into(), "two".into()],
      repeat_each_index: 0,
    };
    let mut events = Events::new(&[listed], Secrets::default());
    let test_id = serde_json::json!({ "file": "check.test.ts", "suite": "check.test.ts::group", "name": "two",
      "root_path": "check.test.ts", "repeat_each_index": 0 });
    let started = serde_json::json!({ "kind": "test-started", "test_id": test_id, "project": "", "worker_id": 0 });
    let finished = serde_json::json!({ "kind": "test-finished", "outcome": { "test_id": test_id, "worker_index": 0,
      "attachments": [{ "name": "trace", "content_type": "application/zip", "path": "/out/a.zip" },
                      { "name": "inline", "content_type": "text/plain" }] } });
    assert!(events.take(b"not json").is_none());
    let first = events.take(started.to_string().as_bytes()).unwrap();
    let last = events.take(finished.to_string().as_bytes()).unwrap();
    assert_eq!((first.seq, last.seq), (1, 2));
    assert_eq!(last.stable_id.as_deref(), Some("abc-123"));
    assert_eq!(
      attachments(&last.event["outcome"]),
      [Attachment {
        index: 0,
        name: "trace".into(),
        content_type: "application/zip".into(),
        path: "/out/a.zip".into(),
      }]
    );
  }
}
