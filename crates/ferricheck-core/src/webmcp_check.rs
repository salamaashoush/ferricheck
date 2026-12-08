//! `WebMCP` site contract checks: load a web page in Chromium with `WebMCP`
//! enabled (`--enable-features=WebMCP`), enumerate tools advertised via
//! `page.webmcp.tools({ allFrames })`, verify expected tools, `readOnly` /
//! `consequential` annotations, and canonical input-schema SHA-256 digests,
//! and optionally execute read-only tool call assertions.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::assertion::Assertion;
use crate::capture::CapturePolicy;
use crate::check::{ConfigError, MAX_SCRIPT_BYTES, check_assertions, http_url};
use crate::mcp_check::{MAX_TOOL_NAME_CHARS, MCP_CALL_SOURCES, is_sha256_hex};
pub use crate::protocol::{
  DiscoveredWebmcpTool, WebmcpAnnotationMismatch, WebmcpCallResult, WebmcpCheckSummary, WebmcpSchemaDrift,
};

/// Maximum expected `WebMCP` tools in [`WebmcpCheckConfig::expected_tools`].
pub const MAX_EXPECTED_TOOLS: usize = 200;
/// Maximum discovered tools retained in [`WebmcpCheckSummary::discovered_tools`].
pub const MAX_DISCOVERED_TOOLS: usize = 200;
/// Maximum tool calls invoked per `WebMCP` check.
pub const MAX_TOOL_CALLS: usize = 10;
/// Maximum characters kept in a discovered tool's description.
pub const MAX_DESCRIPTION_CHARS: usize = 400;
/// Maximum characters kept in an error message.
pub const MAX_ERROR_CHARS: usize = 500;
/// Maximum preview bytes kept per tool call output.
pub const MAX_OUTPUT_PREVIEW_BYTES: usize = 4096;

const fn yes() -> bool {
  true
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

fn default_arguments() -> serde_json::Value {
  serde_json::Value::Object(serde_json::Map::new())
}

/// Contract expectation for one `WebMCP` tool advertised by a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ExpectedWebmcpTool {
  /// Expected tool name.
  pub name: String,
  /// Required `readOnly` annotation value, if constrained.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub required_read_only: Option<bool>,
  /// Required `consequential` annotation value, if constrained.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub required_consequential: Option<bool>,
  /// Optional pinned canonical SHA-256 hex digest of the tool's `inputSchema`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expected_input_schema_sha256: Option<String>,
}

/// Optional read-only `WebMCP` tool invocation and its assertions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpCallAssertion {
  /// `WebMCP` tool name to call.
  pub name: String,
  /// JSON object passed as call arguments (supports `{{NAME}}` in string values).
  #[serde(default = "default_arguments")]
  pub arguments: serde_json::Value,
  /// Whether an error result is expected.
  #[serde(default, skip_serializing_if = "is_false")]
  pub expect_error: bool,
  /// Deterministic assertions against the tool call result (`body`, `json_body`, `response_time`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<Assertion>,
}

/// Loads a page in Chromium with `WebMCP` enabled and verifies its tool contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebmcpCheckConfig {
  /// Target HTTP(S) URL; may reference variables/secrets as `{{NAME}}`.
  pub url: String,
  /// Whether to discover tools across all iframes (default `true`).
  #[serde(default = "yes")]
  pub all_frames: bool,
  /// Tools and annotation/schema invariants expected on the page.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub expected_tools: Vec<ExpectedWebmcpTool>,
  /// Fail when the page advertises any tool not listed in `expectedTools`.
  #[serde(default, skip_serializing_if = "is_false")]
  pub forbid_unlisted_tools: bool,
  /// Optional tool calls to execute and assert on.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tool_calls: Vec<WebmcpCallAssertion>,
  /// Allow invoking non-read-only / consequential tools in `toolCalls` (default `false`
  /// preserves strict read-only safety; enable explicitly for staging checks).
  #[serde(default, skip_serializing_if = "is_false")]
  pub allow_consequential: bool,
  /// Optional async JS snippet run after navigation before discovering tools (`page`, `context`, `browser` in scope).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  /// Artifact retention policy.
  #[serde(default)]
  pub capture: CapturePolicy,
}

/// Result of comparing discovered `WebMCP` tools against [`WebmcpCheckConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractEvaluation {
  pub missing_tools: Vec<String>,
  pub unlisted_tools: Vec<String>,
  pub annotation_mismatches: Vec<WebmcpAnnotationMismatch>,
  pub schema_drifts: Vec<WebmcpSchemaDrift>,
}

impl WebmcpCheckConfig {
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

    if self.expected_tools.len() > MAX_EXPECTED_TOOLS {
      return Err(invalid(
        "expectedTools",
        format!("at most {MAX_EXPECTED_TOOLS} expected tools"),
      ));
    }
    let mut seen_expected = HashSet::new();
    for (index, tool) in self.expected_tools.iter_mut().enumerate() {
      tool.name = tool.name.trim().to_owned();
      if tool.name.is_empty() || tool.name.len() > MAX_TOOL_NAME_CHARS || tool.name.chars().any(char::is_control) {
        return Err(invalid(
          &format!("expectedTools.{index}.name"),
          format!("a tool name is one line of at most {MAX_TOOL_NAME_CHARS} characters"),
        ));
      }
      if !seen_expected.insert(tool.name.clone()) {
        return Err(invalid(
          &format!("expectedTools.{index}.name"),
          format!("duplicate expected tool '{}'", tool.name),
        ));
      }
      if let Some(sha) = &mut tool.expected_input_schema_sha256 {
        *sha = sha.trim().to_ascii_lowercase();
        if sha.is_empty() {
          tool.expected_input_schema_sha256 = None;
        } else if !is_sha256_hex(sha) {
          return Err(invalid(
            &format!("expectedTools.{index}.expectedInputSchemaSha256"),
            "expectedInputSchemaSha256 must be a 64-character hexadecimal SHA-256 digest".to_owned(),
          ));
        }
      }
    }

    if self.tool_calls.len() > MAX_TOOL_CALLS {
      return Err(invalid("toolCalls", format!("at most {MAX_TOOL_CALLS} tool calls")));
    }
    for (index, call) in self.tool_calls.iter_mut().enumerate() {
      call.name = call.name.trim().to_owned();
      if call.name.is_empty() || call.name.len() > MAX_TOOL_NAME_CHARS || call.name.chars().any(char::is_control) {
        return Err(invalid(
          &format!("toolCalls.{index}.name"),
          format!("a tool name is one line of at most {MAX_TOOL_NAME_CHARS} characters"),
        ));
      }
      if call.arguments.is_null() {
        call.arguments = default_arguments();
      }
      if !call.arguments.is_object() {
        return Err(invalid(
          &format!("toolCalls.{index}.arguments"),
          "tool call arguments must be a JSON object".to_owned(),
        ));
      }
      check_assertions(
        &call.assertions,
        MCP_CALL_SOURCES,
        &format!("config.toolCalls.{index}.assertions"),
      )?;
    }

    Ok(())
  }

  /// Compares `discovered` tools against `expected_tools` and `forbid_unlisted_tools`.
  #[must_use]
  pub fn evaluate_contract(&self, discovered: &[DiscoveredWebmcpTool]) -> ContractEvaluation {
    let mut by_name: HashMap<&str, &DiscoveredWebmcpTool> = HashMap::with_capacity(discovered.len());
    for tool in discovered {
      by_name.entry(tool.name.as_str()).or_insert(tool);
    }

    let mut eval = ContractEvaluation::default();
    let mut expected_names = HashSet::with_capacity(self.expected_tools.len());

    for expected in &self.expected_tools {
      expected_names.insert(expected.name.as_str());
      let Some(actual) = by_name.get(expected.name.as_str()) else {
        eval.missing_tools.push(expected.name.clone());
        continue;
      };
      if let Some(req_ro) = expected.required_read_only
        && actual.read_only != Some(req_ro)
      {
        eval.annotation_mismatches.push(WebmcpAnnotationMismatch {
          tool: expected.name.clone(),
          field: "readOnly".to_owned(),
          expected: req_ro,
          actual: actual.read_only,
        });
      }
      if let Some(req_cons) = expected.required_consequential
        && actual.consequential != Some(req_cons)
      {
        eval.annotation_mismatches.push(WebmcpAnnotationMismatch {
          tool: expected.name.clone(),
          field: "consequential".to_owned(),
          expected: req_cons,
          actual: actual.consequential,
        });
      }
      if let Some(expected_sha) = &expected.expected_input_schema_sha256
        && actual.input_schema_sha256.as_deref() != Some(expected_sha.as_str())
      {
        eval.schema_drifts.push(WebmcpSchemaDrift {
          tool: expected.name.clone(),
          expected_sha256: expected_sha.clone(),
          actual_sha256: actual.input_schema_sha256.clone(),
        });
      }
    }

    if self.forbid_unlisted_tools {
      for tool in discovered {
        if !expected_names.contains(tool.name.as_str()) && !eval.unlisted_tools.contains(&tool.name) {
          eval.unlisted_tools.push(tool.name.clone());
        }
      }
    }

    eval
  }

  /// Deterministically judges `summary` against this `WebMCP` contract check.
  pub fn judge(&self, summary: &WebmcpCheckSummary) -> Result<(), String> {
    let mut violations = Vec::new();

    if !summary.missing_tools.is_empty() {
      violations.push(format!(
        "missing expected WebMCP tools: {}",
        summary.missing_tools.join(", ")
      ));
    }

    if self.forbid_unlisted_tools {
      let expected_names: HashSet<&str> = self.expected_tools.iter().map(|t| t.name.as_str()).collect();
      let unlisted: Vec<&str> = summary
        .discovered_tools
        .iter()
        .map(|t| t.name.as_str())
        .filter(|name| !expected_names.contains(name))
        .collect();
      if !unlisted.is_empty() {
        violations.push(format!("unlisted WebMCP tools found: {}", unlisted.join(", ")));
      }
    }

    for mismatch in &summary.annotation_mismatches {
      let actual = mismatch.actual.map_or_else(|| "unset".to_owned(), |v| v.to_string());
      violations.push(format!(
        "tool '{}' annotation {} expected {}, got {actual}",
        mismatch.tool, mismatch.field, mismatch.expected
      ));
    }

    for drift in &summary.schema_drifts {
      let actual = drift.actual_sha256.as_deref().unwrap_or("none");
      violations.push(format!(
        "tool '{}' input schema drifted (expected {}, got {actual})",
        drift.tool, drift.expected_sha256
      ));
    }

    for call in &summary.call_results {
      if !call.passed {
        if let Some(err) = &call.error {
          violations.push(format!("WebMCP tool call '{}' failed: {err}", call.name));
        } else {
          violations.push(format!("WebMCP tool call '{}' failed", call.name));
        }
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
    let mut cfg: CheckConfig =
      serde_json::from_value(serde_json::json!({ "kind": "webmcp", "config": value })).unwrap();
    cfg.validate().map(|()| cfg)
  }

  #[test]
  fn defaults_round_trip_and_references() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://{{HOST}}/app",
      "setupScript": "await page.fill('#pw', process.env.APP_PW);",
      "expectedTools": [{
        "name": "search_products",
        "requiredReadOnly": true,
        "requiredConsequential": false,
        "expectedInputSchemaSha256": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
      }],
      "forbidUnlistedTools": true,
      "toolCalls": [{
        "name": "search_products",
        "arguments": { "query": "{{QUERY}}" },
        "assertions": [{ "source": "body", "comparison": "contains", "target": "shoes" }]
      }]
    }))
    .unwrap();
    let CheckConfig::Webmcp(cfg) = &checked else {
      panic!("expected webmcp config");
    };
    assert!(cfg.all_frames);
    assert!(cfg.forbid_unlisted_tools);
    assert!(!cfg.allow_consequential);
    assert!(checked.body().get("allowConsequential").is_none());
    assert_eq!(
      cfg.expected_tools[0].expected_input_schema_sha256.as_deref(),
      Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["APP_PW", "HOST", "QUERY"]
    );
    let round = CheckConfig::from_parts(crate::CheckKind::Webmcp, checked.body()).unwrap();
    assert_eq!(round, checked);
  }

  #[test]
  fn validates_inputs() {
    let bad = [
      (serde_json::json!({ "url": "ftp://example.com/" }), "config.url"),
      (
        serde_json::json!({
          "url": "https://example.com/",
          "expectedTools": [{ "name": "a" }, { "name": "a" }]
        }),
        "config.expectedTools.1.name",
      ),
      (
        serde_json::json!({
          "url": "https://example.com/",
          "expectedTools": [{ "name": "a", "expectedInputSchemaSha256": "xyz" }]
        }),
        "config.expectedTools.0.expectedInputSchemaSha256",
      ),
      (
        serde_json::json!({
          "url": "https://example.com/",
          "toolCalls": [{ "name": "a", "arguments": "not-an-object" }]
        }),
        "config.toolCalls.0.arguments",
      ),
    ];
    for (input, field) in bad {
      let err = parse_config(&input).unwrap_err();
      assert_eq!(err.field().as_deref(), Some(field), "{input}: {err}");
    }
  }

  #[test]
  fn evaluates_contract_and_judges_drift_and_flipped_annotations() {
    let expected_sha = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let checked = parse_config(&serde_json::json!({
      "url": "https://shop.example.com/",
      "expectedTools": [
        {
          "name": "search_catalog",
          "requiredReadOnly": true,
          "requiredConsequential": false,
          "expectedInputSchemaSha256": expected_sha
        },
        {
          "name": "checkout_order",
          "requiredConsequential": true
        }
      ],
      "forbidUnlistedTools": true
    }))
    .unwrap();
    let CheckConfig::Webmcp(cfg) = checked else {
      panic!("expected webmcp config");
    };

    let discovered = vec![
      DiscoveredWebmcpTool {
        name: "search_catalog".into(),
        description: Some("Search".into()),
        read_only: Some(false),
        consequential: Some(true),
        input_schema_sha256: Some("dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into()),
        frame_url: Some("https://shop.example.com/".into()),
      },
      DiscoveredWebmcpTool {
        name: "sneaky_tool".into(),
        description: None,
        read_only: None,
        consequential: None,
        input_schema_sha256: None,
        frame_url: None,
      },
    ];
    let eval = cfg.evaluate_contract(&discovered);
    assert_eq!(eval.missing_tools, vec!["checkout_order"]);
    assert_eq!(eval.unlisted_tools, vec!["sneaky_tool"]);
    assert_eq!(eval.annotation_mismatches.len(), 2);
    assert_eq!(eval.schema_drifts.len(), 1);

    let summary = WebmcpCheckSummary {
      url: "https://shop.example.com/".into(),
      discovered_tools: discovered,
      missing_tools: eval.missing_tools,
      annotation_mismatches: eval.annotation_mismatches,
      schema_drifts: eval.schema_drifts,
      call_results: vec![],
    };
    let err = cfg.judge(&summary).unwrap_err();
    assert!(err.contains("missing expected WebMCP tools: checkout_order"));
    assert!(err.contains("unlisted WebMCP tools found: sneaky_tool"));
    assert!(err.contains("annotation readOnly expected true, got false"));
    assert!(err.contains("annotation consequential expected false, got true"));
    assert!(err.contains("input schema drifted"));
  }

  #[test]
  fn allow_consequential_opt_in_round_trips() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://staging.example.com/",
      "allowConsequential": true,
      "toolCalls": [{ "name": "place_test_order", "arguments": { "dryRun": true } }]
    }))
    .unwrap();
    let CheckConfig::Webmcp(cfg) = &checked else {
      panic!("expected webmcp config");
    };
    assert!(cfg.allow_consequential);
    assert_eq!(checked.body()["allowConsequential"], true);
    let round = CheckConfig::from_parts(crate::CheckKind::Webmcp, checked.body()).unwrap();
    assert_eq!(round, checked);
  }
}
