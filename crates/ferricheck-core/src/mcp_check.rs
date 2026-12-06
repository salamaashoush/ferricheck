//! Streamable-HTTP MCP server synthetic checks: optionally verify RFC 9728
//! OAuth protected-resource discovery, run the JSON-RPC `initialize` ->
//! `notifications/initialized` -> `tools/list` handshake over Streamable-HTTP,
//! compute a canonical SHA-256 fingerprint of the tool catalog to detect
//! schema drift, and invoke optional `tools/call` assertions.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::assertion::{Assertion, Source};
use crate::check::{ConfigError, Header, check_assertions, http_url, is_token};
pub use crate::protocol::{McpCheckSummary, McpToolCallResult};
use crate::tls::TlsOptions;

/// Maximum number of HTTP headers allowed on an MCP check.
pub const MAX_HEADERS: usize = 50;
/// Maximum number of expected tool names in [`McpCheckConfig::expected_tools`].
pub const MAX_EXPECTED_TOOLS: usize = 200;
/// Maximum number of `tools/call` invocations per MCP check.
pub const MAX_TOOL_CALLS: usize = 10;
/// Maximum length of a tool name.
pub const MAX_TOOL_NAME_CHARS: usize = 200;
/// Maximum length of an error string kept in [`McpToolCallResult`].
pub const MAX_ERROR_CHARS: usize = 500;
/// Maximum preview bytes kept per tool call output.
pub const MAX_OUTPUT_PREVIEW_BYTES: usize = 4096;
/// Maximum unexpected tool names retained in [`McpCheckSummary`].
pub const MAX_REPORTED_UNEXPECTED_TOOLS: usize = 100;

/// Assertion sources supported for MCP tool call results.
pub(crate) const MCP_CALL_SOURCES: &[Source] = &[Source::Body, Source::JsonBody, Source::ResponseTime];

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if passes a reference
const fn is_false(value: &bool) -> bool {
  !*value
}

fn default_arguments() -> serde_json::Value {
  serde_json::Value::Object(serde_json::Map::new())
}

/// One `tools/call` invocation and its assertions on an MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpToolCallCheck {
  /// MCP tool name to invoke.
  pub name: String,
  /// JSON object passed as `params.arguments` (supports `{{NAME}}` in string values).
  #[serde(default = "default_arguments")]
  pub arguments: serde_json::Value,
  /// Whether `isError: true` (or a JSON-RPC error) is the expected outcome.
  #[serde(default, skip_serializing_if = "is_false")]
  pub expect_error: bool,
  /// Deterministic assertions against the tool call result (`body`, `json_body`, `response_time`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<Assertion>,
}

/// Streamable-HTTP MCP server health, schema drift, and tool call check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpCheckConfig {
  /// Streamable-HTTP MCP endpoint URL (supports `{{NAME}}`).
  pub url: String,
  /// Optional HTTP headers (e.g. `Authorization: Bearer {{MCP_TOKEN}}`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub headers: Vec<Header>,
  /// Verify RFC 9728 `/.well-known/oauth-protected-resource` discovery metadata.
  #[serde(default, skip_serializing_if = "is_false")]
  pub oauth_discovery: bool,
  /// Tool names that must be advertised by `tools/list`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub expected_tools: Vec<String>,
  /// Optional expected canonical SHA-256 hex digest of sorted `tools/list` descriptors.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expected_schema_sha256: Option<String>,
  /// Ordered `tools/call` assertions to execute after `initialize` + `tools/list`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tool_calls: Vec<McpToolCallCheck>,
  /// Optional end-to-end latency budget in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_latency_ms: Option<u32>,
  /// Optional private CA / client certificate TLS settings.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

/// Serializes any JSON value into a deterministic, key-sorted canonical JSON string.
#[must_use]
pub fn canonical_json_string(value: &serde_json::Value) -> String {
  let mut out = String::new();
  write_canonical_json(value, &mut out);
  out
}

fn write_canonical_json(value: &serde_json::Value, out: &mut String) {
  match value {
    serde_json::Value::Null => out.push_str("null"),
    serde_json::Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
    serde_json::Value::Number(n) => out.push_str(&n.to_string()),
    serde_json::Value::String(s) => {
      if let Ok(encoded) = serde_json::to_string(s) {
        out.push_str(&encoded);
      }
    },
    serde_json::Value::Array(items) => {
      out.push('[');
      for (i, item) in items.iter().enumerate() {
        if i > 0 {
          out.push(',');
        }
        write_canonical_json(item, out);
      }
      out.push(']');
    },
    serde_json::Value::Object(map) => {
      let mut entries: Vec<(&str, &serde_json::Value)> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
      entries.sort_unstable_by_key(|(a, _)| *a);
      out.push('{');
      for (i, (key, val)) in entries.into_iter().enumerate() {
        if i > 0 {
          out.push(',');
        }
        if let Ok(encoded_key) = serde_json::to_string(key) {
          out.push_str(&encoded_key);
        }
        out.push(':');
        write_canonical_json(val, out);
      }
      out.push('}');
    },
  }
}

/// Computes the lowercase hex SHA-256 digest of a JSON value in canonical key-sorted form.
#[must_use]
pub fn canonical_sha256(value: &serde_json::Value) -> String {
  let canonical = canonical_json_string(value);
  let digest = Sha256::digest(canonical.as_bytes());
  hex::encode(digest)
}

/// Computes the canonical SHA-256 hex digest of an MCP `tools/list` catalog,
/// sorting tools by `name` (with canonical JSON tie-break) and recursively
/// sorting every object's keys so cosmetic ordering changes never cause false drift.
#[must_use]
pub fn tools_schema_sha256(tools: &[serde_json::Value]) -> String {
  let mut canonical_items: Vec<(String, String)> = tools
    .iter()
    .map(|tool| {
      let name = tool
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
      (name, canonical_json_string(tool))
    })
    .collect();
  canonical_items.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

  let mut payload = String::from("[");
  for (i, (_, item_json)) in canonical_items.into_iter().enumerate() {
    if i > 0 {
      payload.push(',');
    }
    payload.push_str(&item_json);
  }
  payload.push(']');

  hex::encode(Sha256::digest(payload.as_bytes()))
}

pub(crate) fn is_sha256_hex(value: &str) -> bool {
  value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl McpCheckConfig {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };

    http_url(&self.url).map_err(ConfigError::Url)?;

    self.headers.retain(|h| !h.name.trim().is_empty());
    if self.headers.len() > MAX_HEADERS {
      return Err(invalid("headers", format!("at most {MAX_HEADERS} headers")));
    }
    for header in &mut self.headers {
      header.name = header.name.trim().to_owned();
      if !is_token(&header.name) {
        return Err(invalid(
          "headers",
          format!("{} is not a valid header name", header.name),
        ));
      }
    }

    let mut seen_tools = HashSet::new();
    for tool in &mut self.expected_tools {
      *tool = tool.trim().to_owned();
    }
    self
      .expected_tools
      .retain(|tool| !tool.is_empty() && seen_tools.insert(tool.clone()));
    if self.expected_tools.len() > MAX_EXPECTED_TOOLS {
      return Err(invalid(
        "expectedTools",
        format!("at most {MAX_EXPECTED_TOOLS} expected tools"),
      ));
    }
    if self
      .expected_tools
      .iter()
      .any(|tool| tool.len() > MAX_TOOL_NAME_CHARS || tool.chars().any(char::is_control))
    {
      return Err(invalid(
        "expectedTools",
        format!("a tool name is one line of at most {MAX_TOOL_NAME_CHARS} characters"),
      ));
    }

    if let Some(sha) = &mut self.expected_schema_sha256 {
      *sha = sha.trim().to_ascii_lowercase();
      if sha.is_empty() {
        self.expected_schema_sha256 = None;
      } else if !is_sha256_hex(sha) {
        return Err(invalid(
          "expectedSchemaSha256",
          "expectedSchemaSha256 must be a 64-character hexadecimal SHA-256 digest".to_owned(),
        ));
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

    if self.max_latency_ms == Some(0) {
      return Err(invalid(
        "maxLatencyMs",
        "maxLatencyMs must be greater than zero".to_owned(),
      ));
    }

    self.tls.validate("config.tls")?;
    Ok(())
  }

  /// Deterministically judges `summary` against this MCP check configuration.
  pub fn judge(&self, summary: &McpCheckSummary, elapsed_ms: u32) -> Result<(), String> {
    let mut violations = Vec::new();

    if self.oauth_discovery && summary.oauth_discovered != Some(true) {
      violations.push("RFC 9728 OAuth protected-resource discovery failed".to_owned());
    }

    if !summary.missing_tools.is_empty() {
      violations.push(format!("missing expected tools: {}", summary.missing_tools.join(", ")));
    }

    if summary.schema_drifted {
      if let Some(expected) = &self.expected_schema_sha256 {
        violations.push(format!(
          "MCP tool schema drifted (expected {expected}, got {})",
          summary.schema_sha256
        ));
      } else {
        violations.push(format!("MCP tool schema drifted ({})", summary.schema_sha256));
      }
    }

    for call in &summary.call_results {
      if !call.passed {
        if let Some(err) = &call.error {
          violations.push(format!("tool call '{}' failed: {err}", call.name));
        } else {
          violations.push(format!("tool call '{}' failed", call.name));
        }
      }
    }

    if let Some(max) = self.max_latency_ms
      && elapsed_ms > max
    {
      violations.push(format!("MCP check took {elapsed_ms} ms, over limit {max} ms"));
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
    let mut cfg: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "mcp", "config": value })).unwrap();
    cfg.validate().map(|()| cfg)
  }

  #[test]
  fn defaults_round_trip_and_references() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://mcp.example.com/mcp",
      "headers": [{ "name": " Authorization ", "value": "Bearer {{MCP_TOKEN}}" }],
      "oauthDiscovery": true,
      "expectedTools": [" search ", "ping", "search"],
      "expectedSchemaSha256": " AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA ",
      "toolCalls": [{
        "name": "ping",
        "arguments": { "token": "{{CALL_ARG}}" },
        "assertions": [{ "source": "json_body", "property": "$.ok", "comparison": "equals", "target": "true" }]
      }],
      "maxLatencyMs": 2000
    }))
    .unwrap();
    let CheckConfig::Mcp(cfg) = &checked else {
      panic!("expected mcp config");
    };
    assert!(cfg.oauth_discovery);
    assert_eq!(cfg.headers[0].name, "Authorization");
    assert_eq!(cfg.expected_tools, vec!["search", "ping"]);
    assert_eq!(
      cfg.expected_schema_sha256.as_deref(),
      Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["CALL_ARG", "MCP_TOKEN"]
    );
    let round = CheckConfig::from_parts(crate::CheckKind::Mcp, checked.body()).unwrap();
    assert_eq!(round, checked);
  }

  #[test]
  fn validates_inputs() {
    let bad = [
      (serde_json::json!({ "url": "ftp://mcp.example.com/" }), "config.url"),
      (
        serde_json::json!({ "url": "https://mcp.example.com/", "headers": [{ "name": "bad header", "value": "1" }] }),
        "config.headers",
      ),
      (
        serde_json::json!({ "url": "https://mcp.example.com/", "expectedSchemaSha256": "not-a-sha" }),
        "config.expectedSchemaSha256",
      ),
      (
        serde_json::json!({ "url": "https://mcp.example.com/", "toolCalls": [{ "name": "x", "arguments": [1, 2] }] }),
        "config.toolCalls.0.arguments",
      ),
      (
        serde_json::json!({ "url": "https://mcp.example.com/", "maxLatencyMs": 0 }),
        "config.maxLatencyMs",
      ),
    ];
    for (input, field) in bad {
      let err = parse_config(&input).unwrap_err();
      assert_eq!(err.field().as_deref(), Some(field), "{input}: {err}");
    }
  }

  #[test]
  fn canonical_schema_hash_ignores_key_and_tool_order() {
    let tools_a = vec![
      serde_json::json!({
        "name": "b_tool",
        "description": "B",
        "inputSchema": { "type": "object", "properties": { "z": { "type": "string" }, "a": { "type": "number" } } }
      }),
      serde_json::json!({
        "name": "a_tool",
        "inputSchema": { "properties": {}, "type": "object" },
        "description": "A"
      }),
    ];
    let tools_b = vec![
      serde_json::json!({
        "description": "A",
        "name": "a_tool",
        "inputSchema": { "type": "object", "properties": {} }
      }),
      serde_json::json!({
        "inputSchema": { "properties": { "a": { "type": "number" }, "z": { "type": "string" } }, "type": "object" },
        "description": "B",
        "name": "b_tool"
      }),
    ];
    let hash_a = tools_schema_sha256(&tools_a);
    let hash_b = tools_schema_sha256(&tools_b);
    assert_eq!(hash_a, hash_b);
    assert_eq!(hash_a.len(), 64);

    let mut mutated = tools_b;
    mutated[0]["description"] = serde_json::json!("A changed");
    assert_ne!(hash_a, tools_schema_sha256(&mutated));
  }

  #[test]
  fn judge_reports_all_violations() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://mcp.example.com/mcp",
      "oauthDiscovery": true,
      "expectedTools": ["search"],
      "expectedSchemaSha256": "0000000000000000000000000000000000000000000000000000000000000000",
      "maxLatencyMs": 500
    }))
    .unwrap();
    let CheckConfig::Mcp(cfg) = checked else {
      panic!("expected mcp config");
    };

    let summary = McpCheckSummary {
      server_name: Some("demo".into()),
      server_version: Some("1.0".into()),
      protocol_version: Some("2025-03-26".into()),
      tool_count: 0,
      schema_sha256: "1111111111111111111111111111111111111111111111111111111111111111".into(),
      schema_drifted: true,
      missing_tools: vec!["search".into()],
      unexpected_tools: vec![],
      call_results: vec![McpToolCallResult {
        name: "ping".into(),
        duration_ms: 40,
        is_error: true,
        passed: false,
        error: Some("boom".into()),
        output_preview: None,
        assertions: vec![],
      }],
      oauth_discovered: Some(false),
    };
    let err = cfg.judge(&summary, 800).unwrap_err();
    assert!(err.contains("OAuth"));
    assert!(err.contains("missing expected tools: search"));
    assert!(err.contains("schema drifted"));
    assert!(err.contains("tool call 'ping' failed: boom"));
    assert!(err.contains("over limit 500 ms"));
  }
}
