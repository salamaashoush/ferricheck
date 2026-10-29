//! The `check` global browser checks script against: its runtime, which the
//! runner loads into ferridriver as an extension, its declarations for the
//! editor, and what it records on a run.

use serde::{Deserialize, Serialize};

/// The extension's source. It reads a `ferricheckRun` constant the runner
/// writes before it.
pub const RUNTIME: &str = include_str!("check_api/runtime.js");

/// The declarations the check editor completes and checks against.
pub const DECLARATIONS: &str = include_str!("check_api/check.d.ts");

/// The annotation types the runtime records under.
pub const METRIC_ANNOTATION: &str = "ferricheck.metric";
pub const NOTE_ANNOTATION: &str = "ferricheck.note";

/// A number a script recorded with `check.metric`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ScriptMetric {
  pub name: String,
  pub value: f64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub unit: Option<String>,
  /// The test that recorded it, when the run has more than one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test: Option<String>,
}

/// A text a script recorded with `check.note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ScriptNote {
  pub name: String,
  pub value: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test: Option<String>,
}

#[derive(Deserialize)]
struct Recorded {
  name: String,
  #[serde(default)]
  value: serde_json::Value,
  #[serde(default)]
  unit: Option<String>,
}

/// What one test's annotations recorded, each name once with the last
/// value given to it, in the order names first appeared. An annotation is
/// ferridriver's `{ "info": { "type_name", "description" } }`.
#[must_use]
pub fn recorded(annotations: &[serde_json::Value], test: Option<&str>) -> (Vec<ScriptMetric>, Vec<ScriptNote>) {
  let mut metrics: Vec<ScriptMetric> = Vec::new();
  let mut notes: Vec<ScriptNote> = Vec::new();
  for annotation in annotations {
    let info = &annotation["info"];
    let (Some(kind), Some(description)) = (info["type_name"].as_str(), info["description"].as_str()) else {
      continue;
    };
    let Ok(entry) = serde_json::from_str::<Recorded>(description) else {
      continue;
    };
    let test = test.map(str::to_owned);
    match kind {
      METRIC_ANNOTATION => {
        let Some(value) = entry.value.as_f64() else { continue };
        let metric = ScriptMetric {
          name: entry.name,
          value,
          unit: entry.unit,
          test,
        };
        match metrics
          .iter_mut()
          .find(|m| m.name == metric.name && m.test == metric.test)
        {
          Some(existing) => *existing = metric,
          None => metrics.push(metric),
        }
      },
      NOTE_ANNOTATION => {
        let Some(value) = entry.value.as_str() else { continue };
        let note = ScriptNote {
          name: entry.name,
          value: value.to_owned(),
          test,
        };
        match notes.iter_mut().find(|n| n.name == note.name && n.test == note.test) {
          Some(existing) => *existing = note,
          None => notes.push(note),
        }
      },
      _ => {},
    }
  }
  (metrics, notes)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn info(kind: &str, description: &serde_json::Value) -> serde_json::Value {
    json!({ "info": { "type_name": kind, "description": description.to_string() } })
  }

  #[test]
  fn the_last_value_of_a_name_wins_in_first_seen_order() {
    let annotations = [
      info(METRIC_ANNOTATION, &json!({ "name": "results", "value": 3 })),
      info(NOTE_ANNOTATION, &json!({ "name": "build", "value": "a1" })),
      info(
        METRIC_ANNOTATION,
        &json!({ "name": "checkout", "value": 812.5, "unit": "ms" }),
      ),
      info(METRIC_ANNOTATION, &json!({ "name": "results", "value": 4 })),
      json!({ "tag": "@smoke" }),
      info("issue", &json!("JIRA-1")),
    ];
    let (metrics, notes) = recorded(&annotations, None);
    assert_eq!(
      metrics
        .iter()
        .map(|m| (m.name.as_str(), m.value, m.unit.as_deref()))
        .collect::<Vec<_>>(),
      [("results", 4.0, None), ("checkout", 812.5, Some("ms"))]
    );
    assert_eq!(notes.len(), 1);
    assert_eq!((notes[0].name.as_str(), notes[0].value.as_str()), ("build", "a1"));
  }

  #[test]
  fn malformed_records_are_left_out() {
    let annotations = [
      json!({ "info": { "type_name": METRIC_ANNOTATION, "description": "not json" } }),
      info(METRIC_ANNOTATION, &json!({ "name": "n", "value": "three" })),
      info(NOTE_ANNOTATION, &json!({ "name": "n", "value": 3 })),
    ];
    let (metrics, notes) = recorded(&annotations, Some("[firefox] check"));
    assert_eq!(metrics, []);
    assert_eq!(notes, []);
  }
}
