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

/// Maximum bytes read from a stream file in a single poll tick.
const MAX_TICK_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes buffered for a single stream line before it is discarded.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Chunk size used when reading from the stream file.
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// A file of the job's read from where the last read stopped.
pub struct Tail {
  path: PathBuf,
  files: crate::exec::files::JobFiles,
  offset: u64,
  partial: Vec<u8>,
  discarding_long_line: bool,
  has_more: bool,
  max_tick_bytes: usize,
  max_line_bytes: usize,
}

impl Tail {
  #[must_use]
  pub const fn new(path: PathBuf, files: crate::exec::files::JobFiles) -> Self {
    Self {
      path,
      files,
      offset: 0,
      partial: Vec::new(),
      discarding_long_line: false,
      has_more: false,
      max_tick_bytes: MAX_TICK_BYTES,
      max_line_bytes: MAX_LINE_BYTES,
    }
  }

  #[cfg(test)]
  const fn with_limits(
    path: PathBuf,
    files: crate::exec::files::JobFiles,
    max_tick_bytes: usize,
    max_line_bytes: usize,
  ) -> Self {
    Self {
      path,
      files,
      offset: 0,
      partial: Vec::new(),
      discarding_long_line: false,
      has_more: false,
      max_tick_bytes,
      max_line_bytes,
    }
  }

  /// Whether the previous poll hit the per-tick byte cap, so more data may
  /// already be waiting in the file.
  #[must_use]
  pub const fn has_more(&self) -> bool {
    self.has_more
  }

  /// The complete lines written since the last read; a line still being
  /// written waits for the next, unless the writer is `done` and the file
  /// has been read to EOF.
  pub async fn lines(&mut self, done: bool) -> Vec<Vec<u8>> {
    let (mut lines, hit_cap) = read_lines(self).await;
    self.has_more = hit_cap;
    if done && !hit_cap && !self.discarding_long_line && !self.partial.iter().all(u8::is_ascii_whitespace) {
      lines.push(std::mem::take(&mut self.partial));
    }
    lines
  }
}

/// The complete lines written to `tail.path` since `tail.offset`, bounded to
/// `tail.max_tick_bytes` per call and `tail.max_line_bytes` per line. A line
/// exceeding `tail.max_line_bytes` is discarded until the next `\n`.
async fn read_lines(tail: &mut Tail) -> (Vec<Vec<u8>>, bool) {
  let Ok(file) = tail.files.open(&tail.path) else {
    return (Vec::new(), false);
  };
  let mut file = tokio::fs::File::from_std(file);
  if file.seek(std::io::SeekFrom::Start(tail.offset)).await.is_err() {
    return (Vec::new(), false);
  }
  let mut lines = Vec::new();
  let mut buf = vec![0u8; READ_CHUNK_BYTES.min(tail.max_tick_bytes.max(1))];
  let mut total_read = 0usize;

  while total_read < tail.max_tick_bytes {
    let want = (tail.max_tick_bytes - total_read).min(buf.len());
    let Ok(read) = file.read(&mut buf[..want]).await else {
      break;
    };
    if read == 0 {
      break;
    }
    total_read += read;
    tail.offset += read as u64;

    let mut chunk = &buf[..read];
    while !chunk.is_empty() {
      if tail.discarding_long_line {
        if let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
          tail.discarding_long_line = false;
          chunk = &chunk[pos + 1..];
        } else {
          break;
        }
        continue;
      }

      if let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
        let segment = &chunk[..pos];
        if tail.partial.len().saturating_add(segment.len()) > tail.max_line_bytes {
          tracing::warn!(limit = tail.max_line_bytes, "discarding oversized stream line");
          tail.partial.clear();
          tail.partial.shrink_to(0);
        } else if tail.partial.is_empty() {
          if !segment.iter().all(u8::is_ascii_whitespace) {
            lines.push(segment.to_vec());
          }
        } else {
          tail.partial.extend_from_slice(segment);
          if tail.partial.iter().all(u8::is_ascii_whitespace) {
            tail.partial.clear();
          } else {
            lines.push(std::mem::take(&mut tail.partial));
          }
        }
        chunk = &chunk[pos + 1..];
      } else {
        if tail.partial.len().saturating_add(chunk.len()) > tail.max_line_bytes {
          tracing::warn!(limit = tail.max_line_bytes, "discarding oversized stream line");
          tail.partial.clear();
          tail.partial.shrink_to(0);
          tail.discarding_long_line = true;
        } else {
          tail.partial.extend_from_slice(chunk);
        }
        break;
      }
    }
  }

  (lines, total_read >= tail.max_tick_bytes)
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

  #[tokio::test]
  async fn oversized_stream_lines_are_discarded_and_following_lines_still_parse() {
    let dir = std::env::temp_dir().join(format!("ferricheck-stream-cap-{}", uuid::Uuid::now_v7()));
    let files = crate::exec::files::JobFiles::new(&dir, uuid::Uuid::nil(), &dir.join("job"))
      .await
      .unwrap();
    let path = dir.join("job/stream.jsonl");
    let mut tail = Tail::with_limits(path.clone(), files, 64, 32);

    // First a valid line, then a 100-byte line spanning multiple ticks, then another valid line.
    let mut data = Vec::new();
    data.extend_from_slice(b"{\"a\":1}\n");
    data.extend_from_slice(&[b'x'; 100]);
    data.push(b'\n');
    data.extend_from_slice(b"{\"b\":2}\n");
    // And an unterminated oversized line at EOF.
    data.extend_from_slice(&[b'y'; 40]);
    tokio::fs::write(&path, &data).await.unwrap();

    let mut collected = Vec::new();
    loop {
      let lines = tail.lines(true).await;
      assert!(
        tail.partial.len() <= 32,
        "partial buffer must stay strictly bounded: {}",
        tail.partial.len()
      );
      collected.extend(lines);
      if !tail.has_more() {
        break;
      }
    }
    assert_eq!(collected, vec![b"{\"a\":1}".to_vec(), b"{\"b\":2}".to_vec()]);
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
