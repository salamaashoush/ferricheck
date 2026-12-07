//! V8 heap memory-leak regression checks: load a page in Chromium, run an
//! optional setup script, capture a baseline heap snapshot after GC, repeat an
//! interaction loop `iterations` times, capture a final heap snapshot after GC,
//! compute the diff, detached DOM, duplicate strings, and retaining paths, and
//! judge against [`HeapBudgets`].

use serde::{Deserialize, Serialize};

use crate::capture::CapturePolicy;
use crate::check::{ConfigError, MAX_SCRIPT_BYTES, Viewport, http_url};
pub use crate::protocol::{GrowingClassSummary, HeapSummary};

/// Default number of action iterations between baseline and final snapshots.
pub const DEFAULT_ITERATIONS: u32 = 5;
/// Minimum allowed action iterations.
pub const MIN_ITERATIONS: u32 = 1;
/// Maximum allowed action iterations.
pub const MAX_ITERATIONS: u32 = 50;
/// Maximum number of growing classes kept in [`HeapSummary::top_growing_classes`].
pub const MAX_GROWING_CLASSES: usize = 15;
/// Maximum number of dominator entries kept per growing class.
pub const MAX_DOMINATORS: usize = 12;
/// Maximum number of forbidden growing class names in [`HeapBudgets`].
pub const MAX_FORBIDDEN_CLASSES: usize = 50;
/// Maximum length of a class name stored in a config or summary.
pub const MAX_CLASS_NAME_CHARS: usize = 200;
/// Maximum length of a retaining-path string stored in [`GrowingClassSummary`].
pub const MAX_PATH_CHARS: usize = 512;

const fn default_iterations() -> u32 {
  DEFAULT_ITERATIONS
}

/// Thresholds that fail a V8 heap regression check when breached.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeapBudgets {
  /// Maximum acceptable net heap growth (`final_bytes - baseline_bytes`) in bytes.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_retained_growth_bytes: Option<u64>,
  /// Maximum acceptable number of detached DOM nodes in the final snapshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_detached_dom_nodes: Option<u32>,
  /// Maximum acceptable total bytes held by duplicate strings in the final snapshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_duplicate_string_bytes: Option<u64>,
  /// Class names that must not show net positive growth across iterations.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub forbidden_growing_classes: Vec<String>,
}

/// Loads a page in Chromium and checks for V8 heap leaks across repeated actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeapConfig {
  /// Target HTTP(S) URL loaded before setup and baseline snapshot.
  pub url: String,
  /// Optional one-time async JavaScript snippet run before the baseline snapshot
  /// (`page`, `context`, and `browser` are in scope).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  /// Async JavaScript snippet repeated `iterations` times between baseline and
  /// final snapshots (`page`, `context`, `browser`, and `iteration` are in scope).
  pub action_script: String,
  /// Number of action iterations between baseline and final snapshots (`1..=50`, default `5`).
  #[serde(default = "default_iterations")]
  pub iterations: u32,
  /// Leak thresholds that fail the check when breached.
  #[serde(default)]
  pub budgets: HeapBudgets,
  /// Optional viewport override.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// Optional device name from Playwright's device registry.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  /// Artifact retention policy.
  #[serde(default)]
  pub capture: CapturePolicy,
}

impl HeapConfig {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };

    http_url(&self.url).map_err(ConfigError::Url)?;

    if self.setup_script.as_deref().is_some_and(|s| s.trim().is_empty()) {
      self.setup_script = None;
    }
    if let Some(setup) = &self.setup_script
      && setup.len() > MAX_SCRIPT_BYTES
    {
      return Err(invalid(
        "setupScript",
        format!("the setup script is larger than {MAX_SCRIPT_BYTES} bytes"),
      ));
    }

    if self.action_script.trim().is_empty() {
      return Err(invalid(
        "actionScript",
        "the action script must not be empty".to_owned(),
      ));
    }
    if self.action_script.len() > MAX_SCRIPT_BYTES {
      return Err(invalid(
        "actionScript",
        format!("the action script is larger than {MAX_SCRIPT_BYTES} bytes"),
      ));
    }

    if !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&self.iterations) {
      return Err(invalid(
        "iterations",
        format!("iterations must be between {MIN_ITERATIONS} and {MAX_ITERATIONS}"),
      ));
    }

    if self.device.as_deref().is_some_and(|d| d.trim().is_empty()) {
      self.device = None;
    }
    if let Some(device) = &mut self.device {
      *device = device.trim().to_owned();
    }

    if self
      .viewport
      .is_some_and(|v| !(200..=4096).contains(&v.width) || !(200..=4096).contains(&v.height))
    {
      return Err(invalid(
        "viewport",
        "the viewport is between 200 and 4096 pixels each way".to_owned(),
      ));
    }

    let mut seen = std::collections::HashSet::new();
    for name in &mut self.budgets.forbidden_growing_classes {
      *name = name.trim().to_owned();
    }
    self
      .budgets
      .forbidden_growing_classes
      .retain(|name| !name.is_empty() && seen.insert(name.clone()));
    if self.budgets.forbidden_growing_classes.len() > MAX_FORBIDDEN_CLASSES {
      return Err(invalid(
        "budgets.forbiddenGrowingClasses",
        format!("at most {MAX_FORBIDDEN_CLASSES} forbidden classes"),
      ));
    }
    if self
      .budgets
      .forbidden_growing_classes
      .iter()
      .any(|name| name.len() > MAX_CLASS_NAME_CHARS || name.chars().any(char::is_control))
    {
      return Err(invalid(
        "budgets.forbiddenGrowingClasses",
        format!("a class name is one line of at most {MAX_CLASS_NAME_CHARS} characters"),
      ));
    }

    Ok(())
  }

  /// Deterministically judges `summary` against [`HeapConfig::budgets`].
  ///
  /// Returns `Ok(())` when every configured threshold passes, or `Err(reason)`
  /// describing every breached budget in a stable order.
  pub fn judge(&self, summary: &HeapSummary) -> Result<(), String> {
    let mut violations = Vec::new();

    if let Some(max_growth) = self.budgets.max_retained_growth_bytes
      && summary.growth_bytes > 0
      && u64::try_from(summary.growth_bytes).is_ok_and(|growth| growth > max_growth)
    {
      violations.push(format!(
        "retained heap grew by {} bytes, over budget of {max_growth} bytes",
        summary.growth_bytes
      ));
    }

    if let Some(max_detached) = self.budgets.max_detached_dom_nodes
      && summary.detached_dom_count > max_detached
    {
      let noun = if summary.detached_dom_count == 1 {
        "node"
      } else {
        "nodes"
      };
      violations.push(format!(
        "{} detached DOM {noun}, over budget of {max_detached}",
        summary.detached_dom_count
      ));
    }

    if let Some(max_dup) = self.budgets.max_duplicate_string_bytes
      && summary.duplicate_string_bytes > max_dup
    {
      violations.push(format!(
        "duplicate strings retained {} bytes, over budget of {max_dup} bytes",
        summary.duplicate_string_bytes
      ));
    }

    for forbidden in &self.budgets.forbidden_growing_classes {
      if let Some(growing) = summary
        .top_growing_classes
        .iter()
        .find(|cls| cls.name == *forbidden && (cls.size_delta_bytes > 0 || cls.count_delta > 0))
      {
        let mut msg = format!(
          "forbidden class {} grew by +{} objects (+{} bytes)",
          growing.name, growing.count_delta, growing.size_delta_bytes
        );
        if let Some(path) = growing.sample_retaining_path.as_deref().filter(|p| !p.is_empty()) {
          msg.push_str(" via ");
          msg.push_str(path);
        }
        violations.push(msg);
      }
    }

    if violations.is_empty() {
      Ok(())
    } else {
      Err(violations.join("; "))
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::check::CheckConfig;

  fn parse_config(value: &serde_json::Value) -> Result<CheckConfig, ConfigError> {
    let mut cfg: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "heap", "config": value })).unwrap();
    cfg.validate().map(|()| cfg)
  }

  fn heap_cfg(cfg: &CheckConfig) -> &HeapConfig {
    let CheckConfig::Heap(cfg) = cfg else {
      panic!("expected heap config");
    };
    cfg
  }

  #[test]
  fn defaults_and_round_trip() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://example.com/",
      "actionScript": "await page.click('#open'); await page.click('#close');"
    }))
    .unwrap();
    let cfg = heap_cfg(&checked);
    assert_eq!(cfg.iterations, 5);
    assert_eq!(cfg.setup_script, None);
    let round = CheckConfig::from_parts(crate::CheckKind::Heap, checked.body()).unwrap();
    assert_eq!(round, checked);
  }

  #[test]
  fn collects_url_placeholders_and_script_env_references() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://{{HOST}}/app",
      "setupScript": "await page.fill('#pw', process.env.APP_PASSWORD); const x = { a: { b: 1 } };",
      "actionScript": "const { API_TOKEN } = process.env; await page.click('#go');"
    }))
    .unwrap();
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["API_TOKEN", "APP_PASSWORD", "HOST"]
    );
  }

  #[test]
  fn validates_bounds_and_scripts() {
    let bad = [
      (
        serde_json::json!({ "url": "ftp://example.com/", "actionScript": "await page.reload();" }),
        "config.url",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "actionScript": "   " }),
        "config.actionScript",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "actionScript": "x", "iterations": 0 }),
        "config.iterations",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "actionScript": "x", "iterations": 51 }),
        "config.iterations",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "actionScript": "x", "viewport": { "width": 100, "height": 600 } }),
        "config.viewport",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "actionScript": "x", "budgets": { "forbiddenGrowingClasses": ["Bad\nName"] } }),
        "config.budgets.forbiddenGrowingClasses",
      ),
    ];
    for (input, expected_field) in bad {
      let err = parse_config(&input).unwrap_err();
      assert_eq!(err.field().as_deref(), Some(expected_field), "{input}: {err}");
    }
  }

  #[test]
  fn judge_enforces_growth_detached_dom_dup_strings_and_forbidden_classes() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://example.com/",
      "actionScript": "await page.click('#leak');",
      "iterations": 3,
      "budgets": {
        "maxRetainedGrowthBytes": 1_000_000,
        "maxDetachedDomNodes": 0,
        "maxDuplicateStringBytes": 65_536,
        "forbiddenGrowingClasses": ["Detached HTMLDivElement", "ModalCache"]
      }
    }))
    .unwrap();
    let cfg = heap_cfg(&checked);

    let passing = HeapSummary {
      url: "https://example.com/".into(),
      iterations: 3,
      baseline_bytes: 10_000_000,
      final_bytes: 9_900_000,
      growth_bytes: -100_000,
      detached_dom_count: 0,
      detached_dom_bytes: 0,
      duplicate_string_bytes: 12_000,
      top_growing_classes: vec![],
    };
    assert_eq!(cfg.judge(&passing), Ok(()));

    let leaking = HeapSummary {
      url: "https://example.com/".into(),
      iterations: 3,
      baseline_bytes: 10_000_000,
      final_bytes: 12_500_000,
      growth_bytes: 2_500_000,
      detached_dom_count: 4,
      detached_dom_bytes: 40_000,
      duplicate_string_bytes: 128_000,
      top_growing_classes: vec![GrowingClassSummary {
        name: "ModalCache".into(),
        count_delta: 3,
        size_delta_bytes: 150_000,
        added_count: 3,
        sample_retaining_path: Some("Window -> __leaks -> [0] -> ModalCache".into()),
        dominators: vec!["Window @1 (12.5 MB)".into()],
      }],
    };
    let err = cfg.judge(&leaking).unwrap_err();
    assert_eq!(
      err,
      "retained heap grew by 2500000 bytes, over budget of 1000000 bytes; 4 detached DOM nodes, over budget of 0; duplicate strings retained 128000 bytes, over budget of 65536 bytes; forbidden class ModalCache grew by +3 objects (+150000 bytes) via Window -> __leaks -> [0] -> ModalCache"
    );
  }
}
