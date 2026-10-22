//! Watching a browser test as it runs. The step events in ferridriver's
//! stream, which the runner follows for the result anyway, become a list
//! of steps someone in the editor can follow before the result exists.

use std::collections::HashMap;

use ferricheck_core::protocol::{LiveStatus, LiveStep, MAX_LIVE_STEPS};
use serde_json::Value;

use crate::secrets::Secrets;

/// Categories a person watching cares about, by the stream's names and
/// Playwright's; hooks and fixtures are the runner's own plumbing.
const SHOWN: &[(&str, &str)] = &[("test-step", "test.step"), ("pw-api", "pw:api"), ("expect", "expect")];

/// The steps so far, built from stream events in order.
#[derive(Default)]
pub struct Steps {
  shown: Vec<LiveStep>,
  /// For each started step: its index in `shown` when it is shown, and how
  /// many shown steps it and its ancestors make.
  started: HashMap<String, (Option<usize>, u8)>,
}

impl Steps {
  #[must_use]
  pub fn shown(&self) -> &[LiveStep] {
    &self.shown
  }

  /// Takes one event; whether the steps changed.
  pub fn apply(&mut self, event: &Value, secrets: &Secrets) -> bool {
    let id = event["step_id"].as_str().unwrap_or_default();
    match event["kind"].as_str() {
      Some("step-started") => {
        let depth = event["parent_step_id"]
          .as_str()
          .and_then(|parent| self.started.get(parent))
          .map_or(0, |(_, shown)| *shown);
        let category = event["category"].as_str().unwrap_or_default();
        let shown = SHOWN
          .iter()
          .find(|(stream, _)| *stream == category)
          .filter(|_| self.shown.len() < MAX_LIVE_STEPS);
        let index = shown.map(|(_, name)| {
          let title = event["title"].as_str().unwrap_or_default();
          let title = match event["subtitle"].as_str() {
            Some(subtitle) => format!("{title} {subtitle}"),
            None => title.to_owned(),
          };
          self.shown.push(LiveStep {
            title: secrets.redact(&title),
            category: (*name).to_owned(),
            depth,
            status: LiveStatus::Running,
            duration_ms: None,
            error: None,
          });
          self.shown.len() - 1
        });
        self
          .started
          .insert(id.to_owned(), (index, depth + u8::from(index.is_some())));
        index.is_some()
      },
      Some("step-finished") => {
        let Some(step) = self
          .started
          .get(id)
          .and_then(|(index, _)| *index)
          .and_then(|index| self.shown.get_mut(index))
        else {
          return false;
        };
        let error = event["error"].as_str();
        step.status = if error.is_some() {
          LiveStatus::Failed
        } else {
          LiveStatus::Passed
        };
        step.duration_ms = event["duration_ms"].as_u64().and_then(|ms| u32::try_from(ms).ok());
        step.error = error.map(|e| secrets.redact(e));
        true
      },
      _ => false,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn steps_nest_under_shown_parents_and_close_with_their_outcome() {
    let secrets = Secrets::default();
    let mut steps = Steps::default();
    for event in [
      serde_json::json!({ "kind": "step-started", "step_id": "hook@0", "parent_step_id": null, "title": "Before Hooks", "category": "hook" }),
      serde_json::json!({ "kind": "step-started", "step_id": "fixture@1", "parent_step_id": "hook@0", "title": "fixture: page", "category": "fixture" }),
      serde_json::json!({ "kind": "step-finished", "step_id": "fixture@1", "title": "fixture: page", "category": "fixture", "duration_ms": 40, "error": null }),
      serde_json::json!({ "kind": "step-finished", "step_id": "hook@0", "title": "Before Hooks", "category": "hook", "duration_ms": 41, "error": null }),
      serde_json::json!({ "kind": "step-started", "step_id": "test.step@2", "parent_step_id": null, "title": "sign in", "category": "test-step" }),
      serde_json::json!({ "kind": "step-started", "step_id": "pw:api@3", "parent_step_id": "test.step@2", "title": "Navigate to \"/login\"", "category": "pw-api" }),
      serde_json::json!({ "kind": "step-finished", "step_id": "pw:api@3", "title": "Navigate to \"/login\"", "category": "pw-api", "duration_ms": 120, "error": null }),
      serde_json::json!({ "kind": "step-started", "step_id": "expect@4", "parent_step_id": "test.step@2", "title": "Expect \"toHaveTitle\"", "category": "expect" }),
      serde_json::json!({ "kind": "step-finished", "step_id": "expect@4", "title": "Expect \"toHaveTitle\"", "category": "expect", "duration_ms": 5, "error": "Received \"Home\"" }),
    ] {
      steps.apply(&event, &secrets);
    }
    let shown: Vec<(&str, &str, u8, LiveStatus)> = steps
      .shown()
      .iter()
      .map(|s| (s.title.as_str(), s.category.as_str(), s.depth, s.status))
      .collect();
    assert_eq!(
      shown,
      [
        ("sign in", "test.step", 0, LiveStatus::Running),
        ("Navigate to \"/login\"", "pw:api", 1, LiveStatus::Passed),
        ("Expect \"toHaveTitle\"", "expect", 1, LiveStatus::Failed),
      ]
    );
    assert_eq!(steps.shown()[1].duration_ms, Some(120));
  }
}
