//! Watching a browser test as it runs. A reporter module written into the
//! job's directory appends each step's start and end to a file as
//! ferridriver dispatches them; the runner tails that file into a list of
//! steps someone in the editor can follow before the result exists.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ferricheck_core::protocol::{LiveStatus, LiveStep, MAX_LIVE_STEPS};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::secrets::Secrets;

pub const REPORTER: &str = "progress.reporter.mjs";
const LOG: &str = "out/progress.jsonl";
const POLL: Duration = Duration::from_millis(250);

/// Playwright's reporter interface; only the step hooks matter here.
const REPORTER_SOURCE: &str = r"import { appendFileSync, mkdirSync } from 'node:fs';
const write = (event) => {
  mkdirSync('out', { recursive: true });
  appendFileSync('out/progress.jsonl', JSON.stringify(event) + '\n');
};
export default class Progress {
  onStepBegin(test, result, step) {
    write({ begin: true, title: step.subtitle ? `${step.title} ${step.subtitle}` : step.title, category: step.category });
  }
  onStepEnd(test, result, step) {
    write({ begin: false, title: step.title, category: step.category, ms: step.duration, error: step.error?.message });
  }
}
";

/// Categories a person watching cares about; hooks and fixtures are the
/// runner's own plumbing.
const SHOWN: &[&str] = &["test.step", "pw:api", "expect"];

pub async fn write_reporter(dir: &Path) -> std::io::Result<()> {
  tokio::fs::write(dir.join(REPORTER), REPORTER_SOURCE).await
}

#[derive(Deserialize)]
struct Event {
  begin: bool,
  title: String,
  category: String,
  /// Whole milliseconds, as Playwright reports a step's duration.
  #[serde(default)]
  ms: Option<u64>,
  #[serde(default)]
  error: Option<String>,
}

/// The steps so far, built from reporter events in order.
#[derive(Default)]
struct Steps {
  shown: Vec<LiveStep>,
  /// For each open step, its index in `shown` when it is shown.
  open: Vec<Option<usize>>,
}

impl Steps {
  fn apply(&mut self, event: Event, secrets: &Secrets) {
    if event.begin {
      let visible = SHOWN.contains(&event.category.as_str()) && self.shown.len() < MAX_LIVE_STEPS;
      let index = visible.then(|| {
        let depth = self.open.iter().flatten().count();
        self.shown.push(LiveStep {
          title: secrets.redact(&event.title),
          category: event.category,
          depth: u8::try_from(depth).unwrap_or(u8::MAX),
          status: LiveStatus::Running,
          duration_ms: None,
          error: None,
        });
        self.shown.len() - 1
      });
      self.open.push(index);
    } else if let Some(Some(index)) = self.open.pop()
      && let Some(step) = self.shown.get_mut(index)
    {
      step.status = if event.error.is_some() {
        LiveStatus::Failed
      } else {
        LiveStatus::Passed
      };
      step.duration_ms = event.ms.and_then(|ms| u32::try_from(ms).ok());
      step.error = event.error.map(|e| secrets.redact(&e));
    }
  }
}

/// Follows the reporter's log in `dir` until `stop`, publishing the steps
/// whenever they change.
pub async fn follow(dir: PathBuf, secrets: Secrets, sender: watch::Sender<Vec<LiveStep>>, stop: CancellationToken) {
  let path = dir.join(LOG);
  let mut offset = 0_u64;
  let mut pending = String::new();
  let mut steps = Steps::default();
  loop {
    tokio::select! {
      () = stop.cancelled() => return,
      () = tokio::time::sleep(POLL) => {},
    }
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
      continue;
    };
    if file.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
      continue;
    }
    let mut chunk = String::new();
    let Ok(read) = file.read_to_string(&mut chunk).await else {
      continue;
    };
    if read == 0 {
      continue;
    }
    offset += read as u64;
    pending.push_str(&chunk);
    let Some(end) = pending.rfind('\n') else {
      continue;
    };
    let complete: String = pending.drain(..=end).collect();
    for line in complete.lines() {
      if let Ok(event) = serde_json::from_str::<Event>(line) {
        steps.apply(event, &secrets);
      }
    }
    sender.send_replace(steps.shown.clone());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn event(text: &str) -> Event {
    serde_json::from_str(text).unwrap()
  }

  #[test]
  fn steps_nest_under_shown_parents_and_close_with_their_outcome() {
    let secrets = Secrets::default();
    let mut steps = Steps::default();
    for line in [
      r#"{"begin":true,"title":"Before Hooks","category":"hook"}"#,
      r#"{"begin":true,"title":"fixture: page","category":"fixture"}"#,
      r#"{"begin":false,"title":"fixture: page","category":"fixture","ms":40}"#,
      r#"{"begin":false,"title":"Before Hooks","category":"hook","ms":41}"#,
      r#"{"begin":true,"title":"sign in","category":"test.step"}"#,
      r#"{"begin":true,"title":"Navigate to \"/login\"","category":"pw:api"}"#,
      r#"{"begin":false,"title":"Navigate to \"/login\"","category":"pw:api","ms":120}"#,
      r#"{"begin":true,"title":"Expect \"toHaveTitle\"","category":"expect"}"#,
      r#"{"begin":false,"title":"Expect \"toHaveTitle\"","category":"expect","ms":5,"error":"Received \"Home\""}"#,
    ] {
      steps.apply(event(line), &secrets);
    }
    let shown: Vec<(&str, u8, LiveStatus)> = steps
      .shown
      .iter()
      .map(|s| (s.title.as_str(), s.depth, s.status))
      .collect();
    assert_eq!(
      shown,
      [
        ("sign in", 0, LiveStatus::Running),
        ("Navigate to \"/login\"", 1, LiveStatus::Passed),
        ("Expect \"toHaveTitle\"", 1, LiveStatus::Failed),
      ]
    );
    assert_eq!(steps.shown[1].duration_ms, Some(120));
  }
}
