//! Streaming LLM / AI endpoint synthetic checks: send prompts to `OpenAI` Chat,
//! Anthropic Messages, or custom JSON/SSE endpoints, measure exact time to
//! first token (TTFT), detect mid-stream stalls, compute tokens/sec, validate
//! optional JSON Schema output contracts, and enforce substring assertions.

use serde::{Deserialize, Serialize};

use crate::check::{ConfigError, Header, http_url, is_token};
pub use crate::protocol::LlmCheckSummary;
use crate::tls::TlsOptions;

/// Default stream stall timeout in milliseconds when no token arrives.
pub const DEFAULT_STREAM_STALL_MS: u32 = 15_000;
/// Minimum allowed stream stall timeout in milliseconds.
pub const MIN_STREAM_STALL_MS: u32 = 50;
/// Maximum allowed stream stall timeout in milliseconds.
pub const MAX_STREAM_STALL_MS: u32 = 300_000;
/// Maximum HTTP headers allowed on an LLM check.
pub const MAX_HEADERS: usize = 50;
/// Maximum byte size of `prompt` or `system`.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;
/// Maximum number of turns in [`LlmCheckConfig::messages`].
pub const MAX_MESSAGES: usize = 50;
/// Maximum combined byte size of all message contents in [`LlmCheckConfig::messages`].
pub const MAX_TOTAL_MESSAGES_BYTES: usize = 256 * 1024;
/// Maximum number of `must_contain` or `must_not_contain` entries.
pub const MAX_SUBSTRING_RULES: usize = 50;
/// Maximum preview bytes kept in [`LlmCheckSummary::response_preview`].
pub const MAX_RESPONSE_PREVIEW_BYTES: usize = 16 * 1024;
/// Maximum serialized byte size of [`LlmCheckConfig::json_schema`].
pub const MAX_JSON_SCHEMA_BYTES: usize = 64 * 1024;

const fn yes() -> bool {
  true
}

const fn default_stream_stall_ms() -> u32 {
  DEFAULT_STREAM_STALL_MS
}

/// Wire format spoken by the target LLM endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LlmProviderFormat {
  #[default]
  OpenaiChat,
  AnthropicMessages,
  CustomJson,
}

impl LlmProviderFormat {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::OpenaiChat => "openai_chat",
      Self::AnthropicMessages => "anthropic_messages",
      Self::CustomJson => "custom_json",
    }
  }
}

/// One turn in a multi-turn LLM check conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmMessage {
  /// Message role (`system`, `user`, or `assistant`).
  pub role: String,
  /// Message text content; supports `{{NAME}}`.
  pub content: String,
}

/// Synthetic check for streaming or non-streaming LLM/AI endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmCheckConfig {
  /// Target inference endpoint URL (supports `{{NAME}}`).
  pub url: String,
  /// Provider wire format (`openai_chat`, `anthropic_messages`, or `custom_json`).
  #[serde(default)]
  pub provider_format: LlmProviderFormat,
  /// Model identifier sent in the request payload.
  #[serde(default)]
  pub model: String,
  /// User prompt (or raw JSON payload for `custom_json`); supports `{{NAME}}`.
  /// Optional when `messages` is non-empty.
  #[serde(default)]
  pub prompt: String,
  /// Optional multi-turn conversation messages; takes precedence over `prompt` when non-empty.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub messages: Vec<LlmMessage>,
  /// Optional system prompt; supports `{{NAME}}`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub system: Option<String>,
  /// Optional HTTP headers (e.g. `Authorization: Bearer {{OPENAI_API_KEY}}`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub headers: Vec<Header>,
  /// Whether to request and parse SSE streaming chunks (default `true`).
  #[serde(default = "yes")]
  pub stream: bool,
  /// Optional max output tokens hint sent to the provider.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_tokens: Option<u32>,
  /// Optional maximum acceptable output tokens asserted on the response.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_output_tokens: Option<u32>,
  /// Optional maximum acceptable input/prompt tokens asserted on the response.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_input_tokens: Option<u32>,
  /// Optional sampling temperature (`0.0..=2.0`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub temperature: Option<f32>,
  /// Maximum acceptable time to first token in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_ttft_ms: Option<u32>,
  /// Minimum acceptable generation throughput in tokens per second.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_tokens_per_sec: Option<f64>,
  /// Maximum idle gap between stream chunks before aborting as stalled (default `15000` ms).
  #[serde(default = "default_stream_stall_ms")]
  pub stream_stall_ms: u32,
  /// Maximum acceptable total request duration in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_total_ms: Option<u32>,
  /// Optional JSON Schema validating the assembled assistant output.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub json_schema: Option<serde_json::Value>,
  /// Substrings that must appear in the assembled assistant output.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub must_contain: Vec<String>,
  /// Substrings that must not appear in the assembled assistant output.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub must_not_contain: Vec<String>,
  /// Optional private CA / client certificate TLS settings.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

/// Maximum compiled regex size (in bytes) inside JSON Schema `pattern` / `patternProperties`.
const MAX_SCHEMA_REGEX_SIZE: usize = 256 * 1024;

/// Compiles a JSON Schema with linear-time regex bounds so untrusted `pattern`
/// or `patternProperties` cannot cause `ReDoS`, enforcing `max_bytes`.
pub fn compile_bounded_json_schema(
  schema: &serde_json::Value,
  max_bytes: usize,
) -> Result<jsonschema::Validator, String> {
  if !schema.is_object() && !schema.is_boolean() {
    return Err("schema must be a JSON Schema object or boolean".to_owned());
  }
  let encoded = serde_json::to_string(schema).map_err(|e| format!("invalid schema JSON: {e}"))?;
  if encoded.len() > max_bytes {
    return Err(format!("schema exceeds maximum size of {max_bytes} bytes"));
  }
  jsonschema::options()
    .with_pattern_options(
      jsonschema::PatternOptions::regex()
        .size_limit(MAX_SCHEMA_REGEX_SIZE)
        .dfa_size_limit(MAX_SCHEMA_REGEX_SIZE),
    )
    .build(schema)
    .map_err(|e| format!("invalid JSON schema: {e}"))
}

/// Validates `data` against `schema` using linear-time `jsonschema`, returning
/// up to 10 concise path-qualified validation errors on mismatch.
pub fn validate_bounded_json_schema(
  schema: &serde_json::Value,
  data: &serde_json::Value,
  max_bytes: usize,
) -> Result<(), String> {
  let validator = compile_bounded_json_schema(schema, max_bytes)?;
  let errors: Vec<String> = validator
    .iter_errors(data)
    .take(10)
    .map(|err| {
      let path = err.instance_path().to_string();
      if path.is_empty() {
        err.to_string()
      } else {
        format!("{path}: {err}")
      }
    })
    .collect();
  if errors.is_empty() {
    Ok(())
  } else {
    Err(errors.join("; "))
  }
}

fn validate_messages(messages: &mut [LlmMessage]) -> Result<(), ConfigError> {
  let invalid = |field: &str, message: String| ConfigError::Invalid {
    field: format!("config.{field}"),
    message,
  };
  if messages.len() > MAX_MESSAGES {
    return Err(invalid("messages", format!("at most {MAX_MESSAGES} messages")));
  }
  let mut total_bytes: usize = 0;
  for (index, message) in messages.iter_mut().enumerate() {
    message.role = message.role.trim().to_ascii_lowercase();
    if !matches!(message.role.as_str(), "system" | "user" | "assistant") {
      return Err(invalid(
        &format!("messages.{index}.role"),
        "message role must be 'system', 'user', or 'assistant'".to_owned(),
      ));
    }
    if message.content.trim().is_empty() {
      return Err(invalid(
        &format!("messages.{index}.content"),
        "message content must not be empty".to_owned(),
      ));
    }
    if message.content.len() > MAX_PROMPT_BYTES {
      return Err(invalid(
        &format!("messages.{index}.content"),
        format!("message content is larger than {MAX_PROMPT_BYTES} bytes"),
      ));
    }
    total_bytes = total_bytes.saturating_add(message.content.len());
  }
  if total_bytes > MAX_TOTAL_MESSAGES_BYTES {
    return Err(invalid(
      "messages",
      format!("messages total size exceeds {MAX_TOTAL_MESSAGES_BYTES} bytes"),
    ));
  }
  Ok(())
}

impl LlmCheckConfig {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };

    http_url(&self.url).map_err(ConfigError::Url)?;

    self.model = self.model.trim().to_owned();
    if self.provider_format != LlmProviderFormat::CustomJson && self.model.is_empty() {
      return Err(invalid("model", "model must not be empty".to_owned()));
    }

    if self.messages.is_empty() && self.prompt.trim().is_empty() {
      return Err(invalid("prompt", "prompt or messages must not be empty".to_owned()));
    }
    if self.prompt.len() > MAX_PROMPT_BYTES {
      return Err(invalid(
        "prompt",
        format!("prompt is larger than {MAX_PROMPT_BYTES} bytes"),
      ));
    }
    validate_messages(&mut self.messages)?;

    if self.system.as_deref().is_some_and(|s| s.trim().is_empty()) {
      self.system = None;
    }
    if let Some(system) = &self.system
      && system.len() > MAX_PROMPT_BYTES
    {
      return Err(invalid(
        "system",
        format!("system prompt is larger than {MAX_PROMPT_BYTES} bytes"),
      ));
    }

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

    self.validate_budgets()?;

    if let Some(schema) = &self.json_schema {
      compile_bounded_json_schema(schema, MAX_JSON_SCHEMA_BYTES).map_err(|message| invalid("jsonSchema", message))?;
    }

    self.must_contain.retain(|s| !s.is_empty());
    if self.must_contain.len() > MAX_SUBSTRING_RULES {
      return Err(invalid(
        "mustContain",
        format!("at most {MAX_SUBSTRING_RULES} mustContain rules"),
      ));
    }
    self.must_not_contain.retain(|s| !s.is_empty());
    if self.must_not_contain.len() > MAX_SUBSTRING_RULES {
      return Err(invalid(
        "mustNotContain",
        format!("at most {MAX_SUBSTRING_RULES} mustNotContain rules"),
      ));
    }

    self.tls.validate("config.tls")?;
    Ok(())
  }

  fn validate_budgets(&self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };
    if let Some(temp) = self.temperature
      && (!temp.is_finite() || !(0.0..=2.0).contains(&temp))
    {
      return Err(invalid(
        "temperature",
        "temperature must be between 0.0 and 2.0".to_owned(),
      ));
    }
    if self.max_output_tokens == Some(0) {
      return Err(invalid(
        "maxOutputTokens",
        "maxOutputTokens must be greater than zero".to_owned(),
      ));
    }
    if self.max_input_tokens == Some(0) {
      return Err(invalid(
        "maxInputTokens",
        "maxInputTokens must be greater than zero".to_owned(),
      ));
    }
    if self.max_ttft_ms == Some(0) {
      return Err(invalid("maxTtftMs", "maxTtftMs must be greater than zero".to_owned()));
    }
    if let Some(tps) = self.min_tokens_per_sec
      && (!tps.is_finite() || tps <= 0.0)
    {
      return Err(invalid(
        "minTokensPerSec",
        "minTokensPerSec must be a positive finite number".to_owned(),
      ));
    }
    if !(MIN_STREAM_STALL_MS..=MAX_STREAM_STALL_MS).contains(&self.stream_stall_ms) {
      return Err(invalid(
        "streamStallMs",
        format!("streamStallMs must be between {MIN_STREAM_STALL_MS} and {MAX_STREAM_STALL_MS}"),
      ));
    }
    if self.max_total_ms == Some(0) {
      return Err(invalid("maxTotalMs", "maxTotalMs must be greater than zero".to_owned()));
    }
    Ok(())
  }

  /// Deterministically judges `summary` and the assembled assistant response text
  /// against latency, throughput, stall, JSON Schema, and substring rules.
  pub fn judge(
    &self,
    summary: &LlmCheckSummary,
    response_text: &str,
    must_contain: &[String],
    must_not_contain: &[String],
    schema_error: Option<&str>,
  ) -> Result<(), String> {
    let mut violations = Vec::new();

    if !(200..300).contains(&summary.status) {
      violations.push(format!("LLM endpoint returned HTTP {}", summary.status));
    }

    if summary.stalled {
      violations.push(format!(
        "LLM stream stalled after {} tokens (timeout {} ms)",
        summary.output_tokens, self.stream_stall_ms
      ));
    }

    if let Some(max_ttft) = self.max_ttft_ms {
      match summary.ttft_ms {
        Some(actual) if actual > max_ttft => {
          violations.push(format!("TTFT {actual} ms over budget {max_ttft} ms"));
        },
        None => {
          violations.push(format!("no output token received within TTFT budget {max_ttft} ms"));
        },
        Some(_) => {},
      }
    }

    if let Some(min_tps) = self.min_tokens_per_sec {
      match summary.tokens_per_sec {
        Some(actual) if actual < min_tps => {
          violations.push(format!("throughput {actual:.1} tok/s under minimum {min_tps:.1} tok/s"));
        },
        None => {
          violations.push(format!("throughput unavailable (minimum {min_tps:.1} tok/s)"));
        },
        Some(_) => {},
      }
    }

    if let Some(max_total) = self.max_total_ms
      && summary.total_ms > max_total
    {
      violations.push(format!(
        "total duration {} ms over budget {max_total} ms",
        summary.total_ms
      ));
    }

    if let Some(max_out) = self.max_output_tokens
      && summary.output_tokens > max_out
    {
      violations.push(format!("output tokens {} over budget {max_out}", summary.output_tokens));
    }

    if let Some(max_in) = self.max_input_tokens
      && let Some(actual_in) = summary.input_tokens
      && actual_in > u64::from(max_in)
    {
      violations.push(format!("input tokens {actual_in} over budget {max_in}"));
    }

    if self.json_schema.is_some() && summary.schema_valid != Some(true) {
      if let Some(err) = schema_error {
        violations.push(format!("JSON schema validation failed: {err}"));
      } else {
        violations.push("response failed JSON schema validation".to_owned());
      }
    }

    for needle in must_contain {
      if !response_text.contains(needle.as_str()) {
        violations.push(format!("response missing required substring '{needle}'"));
      }
    }

    for needle in must_not_contain {
      if response_text.contains(needle.as_str()) {
        violations.push(format!("response contained forbidden substring '{needle}'"));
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
    let mut cfg: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "llm", "config": value })).unwrap();
    cfg.validate().map(|()| cfg)
  }

  #[test]
  fn defaults_round_trip_and_references() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://api.openai.com/v1/chat/completions",
      "model": "gpt-4o-mini",
      "prompt": "Return JSON for {{TENANT}}",
      "headers": [{ "name": "Authorization", "value": "Bearer {{OPENAI_API_KEY}}" }],
      "maxTtftMs": 1500,
      "minTokensPerSec": 10.0,
      "jsonSchema": { "type": "object", "required": ["ok"] },
      "mustContain": ["ok"],
      "mustNotContain": ["error"]
    }))
    .unwrap();
    let CheckConfig::Llm(cfg) = &checked else {
      panic!("expected llm config");
    };
    assert_eq!(cfg.provider_format, LlmProviderFormat::OpenaiChat);
    assert!(cfg.stream);
    assert_eq!(cfg.stream_stall_ms, DEFAULT_STREAM_STALL_MS);
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["OPENAI_API_KEY", "TENANT"]
    );
    let round = CheckConfig::from_parts(crate::CheckKind::Llm, checked.body()).unwrap();
    assert_eq!(round, checked);
  }

  #[test]
  fn validates_inputs() {
    let bad = [
      (
        serde_json::json!({ "url": "ftp://x", "model": "m", "prompt": "hi" }),
        "config.url",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": " ", "prompt": "hi" }),
        "config.model",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "  " }),
        "config.prompt",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "hi", "streamStallMs": 10 }),
        "config.streamStallMs",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "hi", "minTokensPerSec": -1.0 }),
        "config.minTokensPerSec",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "hi", "jsonSchema": "invalid" }),
        "config.jsonSchema",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "hi", "jsonSchema": { "type": 123 } }),
        "config.jsonSchema",
      ),
      (
        serde_json::json!({ "url": "https://x", "model": "m", "prompt": "hi", "jsonSchema": { "description": "x".repeat(MAX_JSON_SCHEMA_BYTES + 128) } }),
        "config.jsonSchema",
      ),
    ];
    for (input, field) in bad {
      let err = parse_config(&input).unwrap_err();
      assert_eq!(err.field().as_deref(), Some(field), "{input}: {err}");
    }
  }

  #[test]
  fn judge_enforces_budgets_stall_schema_and_substrings() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://api.example.com/v1/chat/completions",
      "model": "gpt-4o-mini",
      "prompt": "hi",
      "maxTtftMs": 500,
      "minTokensPerSec": 20.0,
      "maxTotalMs": 2000,
      "jsonSchema": { "type": "object" },
      "mustContain": ["hello"],
      "mustNotContain": ["forbidden"]
    }))
    .unwrap();
    let CheckConfig::Llm(cfg) = checked else {
      panic!("expected llm config");
    };

    let passing = LlmCheckSummary {
      status: 200,
      ttft_ms: Some(120),
      total_ms: 800,
      output_tokens: 40,
      input_tokens: Some(100),
      cached_tokens: Some(25),
      resolved_model: Some("gpt-4o-mini-2024-07-18".into()),
      tokens_per_sec: Some(50.0),
      stalled: false,
      schema_valid: Some(true),
      finish_reason: Some("stop".into()),
      response_preview: r#"{"msg":"hello"}"#.into(),
    };
    assert_eq!(
      cfg.judge(
        &passing,
        r#"{"msg":"hello"}"#,
        &cfg.must_contain,
        &cfg.must_not_contain,
        None
      ),
      Ok(())
    );

    let failing = LlmCheckSummary {
      status: 200,
      ttft_ms: Some(900),
      total_ms: 2500,
      output_tokens: 5,
      input_tokens: None,
      cached_tokens: None,
      resolved_model: None,
      tokens_per_sec: Some(5.0),
      stalled: true,
      schema_valid: Some(false),
      finish_reason: None,
      response_preview: "forbidden text".into(),
    };
    let err = cfg
      .judge(
        &failing,
        "forbidden text",
        &cfg.must_contain,
        &cfg.must_not_contain,
        Some("expected JSON object"),
      )
      .unwrap_err();
    assert!(err.contains("stalled"));
    assert!(err.contains("TTFT 900 ms over budget 500 ms"));
    assert!(err.contains("5.0 tok/s under minimum 20.0 tok/s"));
    assert!(err.contains("total duration 2500 ms over budget 2000 ms"));
    assert!(err.contains("expected JSON object"));
    assert!(err.contains("missing required substring 'hello'"));
    assert!(err.contains("forbidden substring 'forbidden'"));
  }

  #[test]
  fn multi_turn_messages_and_token_budgets_validate_and_judge() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://api.openai.com/v1/chat/completions",
      "model": "gpt-4o-mini",
      "messages": [
        { "role": " User ", "content": "Hello {{USER_NAME}}" },
        { "role": "assistant", "content": "Hi there!" },
        { "role": "user", "content": "Summarize {{TOPIC}}" }
      ],
      "maxInputTokens": 200,
      "maxOutputTokens": 50
    }))
    .unwrap();
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["TOPIC", "USER_NAME"]
    );
    let CheckConfig::Llm(cfg) = checked else {
      panic!("expected llm config");
    };
    assert_eq!(cfg.messages.len(), 3);
    assert_eq!(cfg.messages[0].role, "user");

    let within = LlmCheckSummary {
      status: 200,
      total_ms: 300,
      output_tokens: 50,
      input_tokens: Some(200),
      ..LlmCheckSummary::default()
    };
    assert_eq!(cfg.judge(&within, "ok", &[], &[], None), Ok(()));

    let over = LlmCheckSummary {
      status: 200,
      total_ms: 300,
      output_tokens: 75,
      input_tokens: Some(350),
      ..LlmCheckSummary::default()
    };
    let err = cfg.judge(&over, "ok", &[], &[], None).unwrap_err();
    assert!(err.contains("output tokens 75 over budget 50"), "{err}");
    assert!(err.contains("input tokens 350 over budget 200"), "{err}");

    // Bad message role & zero token budgets fail validation.
    let bad_role = parse_config(&serde_json::json!({
      "url": "https://api.example.com/v1/chat/completions",
      "model": "m",
      "messages": [{ "role": "tool", "content": "hi" }]
    }))
    .unwrap_err();
    assert_eq!(bad_role.field().as_deref(), Some("config.messages.0.role"));

    let bad_out = parse_config(&serde_json::json!({
      "url": "https://api.example.com/v1/chat/completions",
      "model": "m",
      "prompt": "hi",
      "maxOutputTokens": 0
    }))
    .unwrap_err();
    assert_eq!(bad_out.field().as_deref(), Some("config.maxOutputTokens"));

    let bad_in = parse_config(&serde_json::json!({
      "url": "https://api.example.com/v1/chat/completions",
      "model": "m",
      "prompt": "hi",
      "maxInputTokens": 0
    }))
    .unwrap_err();
    assert_eq!(bad_in.field().as_deref(), Some("config.maxInputTokens"));
  }
}
