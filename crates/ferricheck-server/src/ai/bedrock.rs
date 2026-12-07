//! Native Amazon Bedrock Converse API client helpers:
//! AWS4-HMAC-SHA256 `SigV4` signing (with double-encoding of `:` in model IDs),
//! Bearer API key auth, bidirectional translation between [`super::messages`]
//! (Anthropic Messages shape) and Bedrock Converse (`/model/{modelId}/converse`),
//! and Bedrock error envelope parsing.

use std::fmt::Write as _;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::messages::{
  Block, Content, Error, ErrorKind, Format, ImageSource, Message, Raw, Request, Role, StatusError, StopDetails,
  StopReason, Usage,
};

/// AWS `SigV4` signing service name for Amazon Bedrock Runtime.
pub const SERVICE: &str = "bedrock";

/// Synthetic forced tool name used to guarantee schema-valid JSON responses
/// across all Bedrock model families (Claude, Nova, Llama, `DeepSeek`, Mistral)
/// when [`Format::JsonSchema`] is requested on a typed [`Request`].
pub(crate) const STRUCTURED_OUTPUT_TOOL: &str = "structured_output";

/// Authentication credentials for Amazon Bedrock.
#[derive(Clone, PartialEq, Eq)]
pub enum BedrockAuth {
  /// Bedrock API key (`AWS_BEARER_TOKEN_BEDROCK` or `FERRICHECK_AI_API_KEY`).
  Bearer(String),
  /// Standard IAM credentials signed with AWS4-HMAC-SHA256 (`SigV4`).
  SigV4 {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
  },
}

impl std::fmt::Debug for BedrockAuth {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Bearer(_) => f.debug_tuple("Bearer").field(&"[redacted]").finish(),
      Self::SigV4 {
        access_key_id,
        session_token,
        ..
      } => f
        .debug_struct("SigV4")
        .field("access_key_id", access_key_id)
        .field("secret_access_key", &"[redacted]")
        .field("has_session_token", &session_token.is_some())
        .finish(),
    }
  }
}

/// Bedrock runtime region and authentication settings attached to a [`super::messages::Client`].
#[derive(Clone, Debug)]
pub struct BedrockConfig {
  pub region: String,
  pub auth: BedrockAuth,
}

/// RFC 3986 percent-encoding for AWS URIs.
///
/// Unreserved characters (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`) pass through
/// unchanged; `/` passes through only when `encode_slash` is `false`.
fn uri_encode(input: &str, encode_slash: bool) -> String {
  let mut out = String::with_capacity(input.len());
  for byte in input.bytes() {
    let unreserved =
      byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') || (!encode_slash && byte == b'/');
    if unreserved {
      out.push(char::from(byte));
    } else {
      let _ = write!(out, "%{byte:02X}");
    }
  }
  out
}

/// Builds the Amazon Bedrock Converse endpoint URL for `model_id`:
/// `{base}/model/{url_encoded_model_id}/converse`.
///
/// Model IDs containing `:` (such as `us.anthropic.claude-sonnet-4-5-20250929-v1:0`)
/// or `/` (inference profile ARNs) are percent-encoded in the path segment.
#[must_use]
pub fn converse_url(base: &str, model_id: &str) -> String {
  let trimmed = base.trim_end_matches('/');
  let encoded_model = uri_encode(model_id, true);
  format!("{trimmed}/model/{encoded_model}/converse")
}

/// Computes the AWS `SigV4` canonical URI for non-S3 services (including Bedrock).
///
/// Non-S3 AWS services require path segments to be URI-encoded twice: given an
/// already-encoded HTTP request path such as
/// `/model/us.anthropic.claude-sonnet-4-5-20250929-v1%3A0/converse`, this encodes
/// `%` to `%25`, producing
/// `/model/us.anthropic.claude-sonnet-4-5-20250929-v1%253A0/converse`.
#[must_use]
pub fn canonical_uri(raw_path: &str) -> String {
  if raw_path.is_empty() {
    return "/".to_owned();
  }
  uri_encode(raw_path, false)
}

fn canonical_query(url: &url::Url) -> String {
  let mut pairs: Vec<(String, String)> = url
    .query_pairs()
    .map(|(k, v)| (uri_encode(&k, true), uri_encode(&v, true)))
    .collect();
  pairs.sort();
  pairs
    .into_iter()
    .map(|(k, v)| format!("{k}={v}"))
    .collect::<Vec<_>>()
    .join("&")
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, Error> {
  let mut mac =
    Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Connection("invalid SigV4 HMAC key".to_owned()))?;
  mac.update(data);
  Ok(mac.finalize().into_bytes().to_vec())
}

/// Signs a Bedrock `POST` request using AWS4-HMAC-SHA256 at the current UTC time.
///
/// # Errors
/// [`Error::Connection`] if HMAC key initialization fails.
pub fn sign_request(
  url: &url::Url,
  region: &str,
  access_key_id: &str,
  secret_access_key: &str,
  session_token: Option<&str>,
  body: &[u8],
) -> Result<Vec<(&'static str, String)>, Error> {
  sign_request_at(
    url,
    region,
    access_key_id,
    secret_access_key,
    session_token,
    body,
    Utc::now(),
  )
}

/// Deterministic AWS4-HMAC-SHA256 request signing at a caller-supplied timestamp.
///
/// Signs `host`, `x-amz-content-sha256`, `x-amz-date`, and (when present)
/// `x-amz-security-token` under service [`SERVICE`] (`"bedrock"`).
///
/// # Errors
/// [`Error::Connection`] if HMAC key initialization fails.
pub(crate) fn sign_request_at(
  url: &url::Url,
  region: &str,
  access_key_id: &str,
  secret_access_key: &str,
  session_token: Option<&str>,
  body: &[u8],
  now: DateTime<Utc>,
) -> Result<Vec<(&'static str, String)>, Error> {
  let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
  let date_stamp = now.format("%Y%m%d").to_string();
  let host = match url.port() {
    Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
    None => url.host_str().unwrap_or_default().to_owned(),
  };
  let payload_hash = hex::encode(Sha256::digest(body));
  let uri = canonical_uri(url.path());
  let query = canonical_query(url);

  let (canonical_headers, signed_headers) = match session_token {
    Some(token) => (
      format!(
        "host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\nx-amz-security-token:{token}\n"
      ),
      "host;x-amz-content-sha256;x-amz-date;x-amz-security-token",
    ),
    None => (
      format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"),
      "host;x-amz-content-sha256;x-amz-date",
    ),
  };

  let canonical_request = format!("POST\n{uri}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
  let scope = format!("{date_stamp}/{region}/{SERVICE}/aws4_request");
  let string_to_sign = format!(
    "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
    hex::encode(Sha256::digest(canonical_request.as_bytes()))
  );

  let k_date = hmac_sha256(format!("AWS4{secret_access_key}").as_bytes(), date_stamp.as_bytes())?;
  let k_region = hmac_sha256(&k_date, region.as_bytes())?;
  let k_service = hmac_sha256(&k_region, SERVICE.as_bytes())?;
  let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
  let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

  let mut headers = Vec::with_capacity(4);
  headers.push(("x-amz-date", amz_date));
  headers.push(("x-amz-content-sha256", payload_hash));
  if let Some(token) = session_token {
    headers.push(("x-amz-security-token", token.to_owned()));
  }
  headers.push((
    "authorization",
    format!(
      "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    ),
  ));
  Ok(headers)
}

// Request translation ---------------------------------------------------------

fn image_format(media_type: &str) -> &'static str {
  match media_type.trim().to_ascii_lowercase().as_str() {
    "image/png" | "png" => "png",
    "image/webp" | "webp" => "webp",
    "image/gif" | "gif" => "gif",
    _ => "jpeg",
  }
}

fn ensure_json_object(value: &Value) -> Value {
  match value {
    Value::Object(_) => value.clone(),
    Value::Null => json!({}),
    other => json!({ "value": other }),
  }
}

fn structured_output_tool_config(schema: &Value) -> Value {
  json!({
    "tools": [
      {
        "toolSpec": {
          "name": STRUCTURED_OUTPUT_TOOL,
          "description": "Return the final structured JSON response matching the required schema.",
          "inputSchema": {
            "json": schema,
          }
        }
      }
    ],
    "toolChoice": {
      "tool": {
        "name": STRUCTURED_OUTPUT_TOOL,
      }
    }
  })
}

/// Translates a typed [`Request`] into an Amazon Bedrock Converse request body.
#[must_use]
pub fn translate_request(request: &Request<'_>) -> Value {
  let mut body = Map::new();

  let system: Vec<Value> = request
    .system
    .iter()
    .filter_map(|block| match block {
      Content::Text { text, .. } if !text.is_empty() => Some(json!({ "text": text })),
      _ => None,
    })
    .collect();
  if !system.is_empty() {
    body.insert("system".to_owned(), Value::Array(system));
  }

  let messages: Vec<Value> = request
    .messages
    .iter()
    .map(|turn| {
      let role = match turn.role {
        Role::User => "user",
        Role::Assistant => "assistant",
      };
      let mut content = Vec::new();
      for block in &turn.content {
        match block {
          Content::Text { text, .. } => {
            if !text.is_empty() {
              content.push(json!({ "text": text }));
            }
          },
          Content::Image {
            source: ImageSource::Base64 { media_type, data },
          } => {
            content.push(json!({
              "image": {
                "format": image_format(media_type),
                "source": { "bytes": data }
              }
            }));
          },
          Content::ToolUse { id, name, input } => {
            content.push(json!({
              "toolUse": {
                "toolUseId": id,
                "name": name,
                "input": ensure_json_object(input),
              }
            }));
          },
          Content::ToolResult {
            tool_use_id,
            content: result,
            is_error,
          } => {
            let text = if result.is_empty() { "(empty)" } else { result.as_ref() };
            content.push(json!({
              "toolResult": {
                "toolUseId": tool_use_id,
                "status": if *is_error { "error" } else { "success" },
                "content": [{ "text": text }],
              }
            }));
          },
        }
      }
      if content.is_empty() {
        content.push(json!({ "text": "(empty)" }));
      }
      json!({ "role": role, "content": content })
    })
    .collect();
  body.insert("messages".to_owned(), Value::Array(messages));
  body.insert("inferenceConfig".to_owned(), json!({ "maxTokens": request.max_tokens }));

  if let Some(Format::JsonSchema { schema }) = &request.output_config.format {
    body.insert("toolConfig".to_owned(), structured_output_tool_config(schema));
  }

  Value::Object(body)
}

/// Translates an Anthropic-shaped raw JSON agent request into an Amazon Bedrock
/// Converse request body.
#[must_use]
pub fn translate_raw_request(raw: &Value) -> Value {
  let mut body = Map::new();

  if let Some(system) = raw.get("system") {
    let translated = translate_raw_system(system);
    if !translated.is_empty() {
      body.insert("system".to_owned(), Value::Array(translated));
    }
  }

  let mut messages = Vec::new();
  if let Some(raw_messages) = raw.get("messages").and_then(Value::as_array) {
    for message in raw_messages {
      if let Some(translated) = translate_raw_message(message) {
        messages.push(translated);
      }
    }
  }
  body.insert("messages".to_owned(), Value::Array(messages));

  if let Some(max_tokens) = raw.get("max_tokens").and_then(Value::as_u64) {
    body.insert("inferenceConfig".to_owned(), json!({ "maxTokens": max_tokens }));
  }

  let translated_tools = raw
    .get("tools")
    .and_then(Value::as_array)
    .map_or_default(|tools| translate_raw_tools(tools));

  if !translated_tools.is_empty() {
    body.insert("toolConfig".to_owned(), json!({ "tools": translated_tools }));
  } else if let Some(format) = raw.get("output_config").and_then(|cfg| cfg.get("format"))
    && format.get("type").and_then(Value::as_str) == Some("json_schema")
    && let Some(schema) = format.get("schema")
  {
    body.insert("toolConfig".to_owned(), structured_output_tool_config(schema));
  }

  Value::Object(body)
}

fn translate_raw_system(system: &Value) -> Vec<Value> {
  match system {
    Value::String(text) if !text.is_empty() => vec![json!({ "text": text })],
    Value::Array(blocks) => blocks
      .iter()
      .filter_map(|block| match block {
        Value::String(text) if !text.is_empty() => Some(json!({ "text": text })),
        Value::Object(obj) => obj
          .get("text")
          .and_then(Value::as_str)
          .filter(|text| !text.is_empty())
          .map(|text| json!({ "text": text })),
        _ => None,
      })
      .collect(),
    _ => Vec::new(),
  }
}

fn translate_raw_image(block: &Value) -> Option<Value> {
  let source = block.get("source")?;
  if source.get("type").and_then(Value::as_str) != Some("base64") {
    return None;
  }
  let media_type = source.get("media_type").and_then(Value::as_str).unwrap_or("image/jpeg");
  let data = source.get("data").and_then(Value::as_str)?;
  Some(json!({
    "image": {
      "format": image_format(media_type),
      "source": { "bytes": data },
    }
  }))
}

fn translate_raw_tool_result_content(content: Option<&Value>) -> Vec<Value> {
  let mut parts = Vec::new();
  match content {
    Some(Value::String(text)) => {
      if !text.is_empty() {
        parts.push(json!({ "text": text }));
      }
    },
    Some(Value::Array(items)) => {
      for item in items {
        match item {
          Value::String(text) if !text.is_empty() => parts.push(json!({ "text": text })),
          Value::Object(obj) if obj.get("type").and_then(Value::as_str) == Some("image") => {
            if let Some(image) = translate_raw_image(item) {
              parts.push(image);
            }
          },
          Value::Object(obj) => {
            if let Some(text) = obj.get("text").and_then(Value::as_str)
              && !text.is_empty()
            {
              parts.push(json!({ "text": text }));
            }
          },
          _ => {},
        }
      }
    },
    Some(other) if !other.is_null() => {
      let text = other.to_string();
      if !text.is_empty() {
        parts.push(json!({ "text": text }));
      }
    },
    _ => {},
  }
  if parts.is_empty() {
    parts.push(json!({ "text": "(empty)" }));
  }
  parts
}

fn translate_raw_message(message: &Value) -> Option<Value> {
  let role = match message.get("role").and_then(Value::as_str) {
    Some("assistant") => "assistant",
    Some("user") | None => "user",
    Some(other) => other,
  };
  let content = message.get("content")?;
  let mut blocks = Vec::new();
  match content {
    Value::String(text) => {
      if !text.is_empty() {
        blocks.push(json!({ "text": text }));
      }
    },
    Value::Array(items) => {
      for item in items {
        match item.get("type").and_then(Value::as_str) {
          Some("text") => {
            if let Some(text) = item.get("text").and_then(Value::as_str)
              && !text.is_empty()
            {
              blocks.push(json!({ "text": text }));
            }
          },
          Some("image") => {
            if let Some(image) = translate_raw_image(item) {
              blocks.push(image);
            }
          },
          Some("tool_use") => {
            let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            let input = item.get("input").map_or_else(|| json!({}), ensure_json_object);
            blocks.push(json!({
              "toolUse": {
                "toolUseId": id,
                "name": name,
                "input": input,
              }
            }));
          },
          Some("tool_result") => {
            let id = item.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
            let is_error = item.get("is_error").and_then(Value::as_bool).unwrap_or(false);
            let result_content = translate_raw_tool_result_content(item.get("content"));
            blocks.push(json!({
              "toolResult": {
                "toolUseId": id,
                "status": if is_error { "error" } else { "success" },
                "content": result_content,
              }
            }));
          },
          // Anthropic-specific thinking blocks and unknown blocks are omitted.
          _ => {},
        }
      }
    },
    _ => {},
  }
  if blocks.is_empty() {
    blocks.push(json!({ "text": "(empty)" }));
  }
  Some(json!({ "role": role, "content": blocks }))
}

fn translate_raw_tools(tools: &[Value]) -> Vec<Value> {
  tools
    .iter()
    .filter_map(|tool| {
      let name = tool.get("name").and_then(Value::as_str)?;
      let mut spec = Map::new();
      spec.insert("name".to_owned(), Value::String(name.to_owned()));
      if let Some(description) = tool.get("description").and_then(Value::as_str)
        && !description.is_empty()
      {
        spec.insert("description".to_owned(), Value::String(description.to_owned()));
      }
      let schema = tool
        .get("input_schema")
        .or_else(|| tool.get("parameters"))
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
      spec.insert("inputSchema".to_owned(), json!({ "json": schema }));
      Some(json!({ "toolSpec": Value::Object(spec) }))
    })
    .collect()
}

// Response parsing ------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConverseResponse {
  #[serde(default)]
  output: Option<ConverseOutput>,
  #[serde(default)]
  stop_reason: Option<String>,
  #[serde(default)]
  usage: Option<BedrockUsage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConverseOutput {
  #[serde(default)]
  message: Option<BedrockMessage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BedrockMessage {
  #[serde(default)]
  content: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct BedrockUsage {
  #[serde(default, rename = "inputTokens")]
  input: u64,
  #[serde(default, rename = "outputTokens")]
  output: u64,
  #[serde(default, rename = "cacheReadInputTokens")]
  cache_read: Option<u64>,
  #[serde(default, rename = "cacheWriteInputTokens")]
  cache_write: Option<u64>,
}

fn map_usage(usage: Option<BedrockUsage>) -> Usage {
  let Some(usage) = usage else {
    return Usage::default();
  };
  Usage {
    input_tokens: usage.input,
    output_tokens: usage.output,
    cache_creation_input_tokens: usage.cache_write.filter(|&n| n > 0),
    cache_read_input_tokens: usage.cache_read.filter(|&n| n > 0),
    iterations: None,
  }
}

fn map_stop(stop_reason: Option<&str>, has_tool_use: bool) -> (Option<StopReason>, Option<StopDetails>) {
  match stop_reason {
    Some("end_turn") => (Some(StopReason::EndTurn), None),
    Some("tool_use") => (Some(StopReason::Other("tool_use".to_owned())), None),
    Some("max_tokens") => (Some(StopReason::MaxTokens), None),
    Some("stop_sequence") => (Some(StopReason::Other("stop_sequence".to_owned())), None),
    Some(reason @ ("guardrail_intervened" | "content_filtered")) => (
      Some(StopReason::Refusal),
      Some(StopDetails {
        category: Some(reason.to_owned()),
        explanation: None,
      }),
    ),
    Some(other) => (Some(StopReason::Other(other.to_owned())), None),
    None if has_tool_use => (Some(StopReason::Other("tool_use".to_owned())), None),
    None => (Some(StopReason::EndTurn), None),
  }
}

fn synthetic_tool_use_id(id: Option<&str>) -> String {
  id.map(str::trim)
    .filter(|value| !value.is_empty())
    .map_or_else(|| format!("tooluse_{}", uuid::Uuid::now_v7()), str::to_owned)
}

/// Parses an Amazon Bedrock Converse JSON response into a typed [`Message`].
///
/// When the response contains a forced [`STRUCTURED_OUTPUT_TOOL`] `toolUse`
/// block (requested via [`Format::JsonSchema`]), its `input` object is serialized
/// as JSON text in a [`Block::Text`] and `tool_use` stop reason is normalized to
/// [`StopReason::EndTurn`] so [`Message::text`] returns the structured JSON.
///
/// # Errors
/// [`Error::Decode`] when the response JSON cannot be read or contains no message.
pub fn parse_message(body: &[u8], requested_model: &str, request_id: Option<String>) -> Result<Message, Error> {
  let response: ConverseResponse = serde_json::from_slice(body).map_err(|error| Error::Decode {
    message: error.to_string(),
    request_id: request_id.clone(),
  })?;
  let Some(message) = response.output.and_then(|out| out.message) else {
    return Err(Error::Decode {
      message: "Bedrock Converse response contained no output.message".to_owned(),
      request_id,
    });
  };

  let mut content = Vec::new();
  let mut used_structured_output = false;
  let mut has_other_tool_use = false;

  for block in message.content {
    if let Some(text) = block.get("text").and_then(Value::as_str) {
      if !text.is_empty() {
        content.push(Block::Text { text: text.to_owned() });
      }
    } else if let Some(tool_use) = block.get("toolUse").and_then(Value::as_object) {
      let id = synthetic_tool_use_id(tool_use.get("toolUseId").and_then(Value::as_str));
      let name = tool_use
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
      let input = tool_use.get("input").cloned().unwrap_or_else(|| json!({}));
      if name == STRUCTURED_OUTPUT_TOOL {
        let serialized = serde_json::to_string(&input).map_err(|error| Error::Decode {
          message: format!("failed to serialize structured_output tool input: {error}"),
          request_id: request_id.clone(),
        })?;
        content.push(Block::Text { text: serialized });
        used_structured_output = true;
      } else {
        has_other_tool_use = true;
        content.push(Block::ToolUse { id, name, input });
      }
    } else if let Some(reasoning) = block.get("reasoningContent").and_then(Value::as_object) {
      let thinking = reasoning
        .get("reasoningText")
        .and_then(|rt| rt.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
      content.push(Block::Thinking { thinking });
    }
  }

  let (stop_reason, stop_details) =
    if used_structured_output && !has_other_tool_use && response.stop_reason.as_deref() == Some("tool_use") {
      (Some(StopReason::EndTurn), None)
    } else {
      map_stop(response.stop_reason.as_deref(), has_other_tool_use)
    };

  Ok(Message {
    id: request_id.clone().unwrap_or_default(),
    model: requested_model.to_owned(),
    content,
    stop_reason,
    stop_details,
    usage: map_usage(response.usage),
    request_id,
  })
}

/// Parses an Amazon Bedrock Converse JSON response into a [`Raw`] reply with
/// Anthropic-shaped content blocks (`text`, `tool_use`) for the built-in agent
/// loop.
///
/// # Errors
/// [`Error::Decode`] when the response JSON cannot be read or contains no message.
pub fn parse_raw(body: &[u8], requested_model: &str, request_id: Option<String>) -> Result<Raw, Error> {
  let response: ConverseResponse = serde_json::from_slice(body).map_err(|error| Error::Decode {
    message: error.to_string(),
    request_id: request_id.clone(),
  })?;
  let Some(message) = response.output.and_then(|out| out.message) else {
    return Err(Error::Decode {
      message: "Bedrock Converse response contained no output.message".to_owned(),
      request_id,
    });
  };

  let mut content = Vec::new();
  let mut has_tool_use = false;

  for block in message.content {
    if let Some(text) = block.get("text").and_then(Value::as_str) {
      if !text.is_empty() {
        content.push(json!({ "type": "text", "text": text }));
      }
    } else if let Some(tool_use) = block.get("toolUse").and_then(Value::as_object) {
      let id = synthetic_tool_use_id(tool_use.get("toolUseId").and_then(Value::as_str));
      let name = tool_use.get("name").and_then(Value::as_str).unwrap_or_default();
      let input = tool_use.get("input").cloned().unwrap_or_else(|| json!({}));
      has_tool_use = true;
      content.push(json!({
        "type": "tool_use",
        "id": id,
        "name": name,
        "input": input,
      }));
    }
    // `reasoningContent` and unknown Bedrock blocks are omitted from raw history.
  }

  let (stop_reason, stop_details) = map_stop(response.stop_reason.as_deref(), has_tool_use);

  Ok(Raw {
    model: requested_model.to_owned(),
    content,
    stop_reason,
    stop_details,
    usage: map_usage(response.usage),
    request_id,
  })
}

/// Parses an Amazon Bedrock HTTP error response (`{ "message": "..." }` or
/// `{ "Message": "..." }`, plus optional `x-amzn-errortype` header) into a
/// [`StatusError`].
#[must_use]
pub fn parse_error(
  status: u16,
  headers: &reqwest::header::HeaderMap,
  body: &[u8],
  request_id: Option<String>,
  retry_after: Option<Duration>,
  should_retry: Option<bool>,
) -> StatusError {
  let parsed = serde_json::from_slice::<Value>(body).ok();
  let message = parsed
    .as_ref()
    .and_then(|value| {
      value
        .get("message")
        .or_else(|| value.get("Message"))
        .and_then(Value::as_str)
    })
    .map_or_else(|| format!("no error body (HTTP {status})"), str::to_owned);

  let error_type = headers
    .get("x-amzn-errortype")
    .and_then(|v| v.to_str().ok())
    .map(|raw| raw.split(':').next().unwrap_or(raw).trim());

  let kind = match error_type {
    Some("ThrottlingException" | "TooManyRequestsException") => ErrorKind::RateLimit,
    Some("ServiceQuotaExceededException") => {
      if status == 429 {
        ErrorKind::RateLimit
      } else {
        ErrorKind::Billing
      }
    },
    Some("AccessDeniedException") => ErrorKind::Permission,
    Some(
      "UnrecognizedClientException" | "InvalidSignatureException" | "ExpiredTokenException" | "UnauthorizedException",
    ) => ErrorKind::Authentication,
    Some("ResourceNotFoundException") => ErrorKind::NotFound,
    Some("ValidationException") => ErrorKind::InvalidRequest,
    Some("ModelNotReadyException" | "ServiceUnavailableException") => ErrorKind::Overloaded,
    Some("InternalServerException" | "ModelErrorException" | "ModelTimeoutException") => ErrorKind::Api,
    _ => ErrorKind::of(status, None),
  };

  StatusError {
    status,
    kind,
    message,
    request_id,
    retry_after,
    should_retry,
  }
}

#[cfg(test)]
mod tests {
  use chrono::TimeZone as _;
  use serde_json::json;

  use super::*;
  use crate::ai::messages::{Effort, OutputConfig, Turn};

  #[test]
  fn converse_url_encodes_colons_and_canonical_uri_double_encodes() {
    let model = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";
    let full = converse_url("https://bedrock-runtime.us-east-1.amazonaws.com/", model);
    assert_eq!(
      full,
      "https://bedrock-runtime.us-east-1.amazonaws.com/model/us.anthropic.claude-sonnet-4-5-20250929-v1%3A0/converse"
    );
    let parsed: url::Url = full.parse().unwrap();
    assert_eq!(
      parsed.path(),
      "/model/us.anthropic.claude-sonnet-4-5-20250929-v1%3A0/converse"
    );
    assert_eq!(
      canonical_uri(parsed.path()),
      "/model/us.anthropic.claude-sonnet-4-5-20250929-v1%253A0/converse"
    );
  }

  #[test]
  fn sigv4_signs_bedrock_request_with_double_encoded_model_id_and_optional_session_token() {
    let model = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";
    let url: url::Url = converse_url("https://bedrock-runtime.us-east-1.amazonaws.com", model)
      .parse()
      .unwrap();
    let body = br#"{"messages":[{"role":"user","content":[{"text":"hi"}]}]}"#;
    let now = Utc.with_ymd_and_hms(2026, 3, 15, 12, 30, 45).unwrap();

    // Independently compute expected AWS4-HMAC-SHA256 signature with double-encoded `%253A`.
    let payload_hash = hex::encode(Sha256::digest(body));
    let expected_canonical = format!(
      "POST\n/model/us.anthropic.claude-sonnet-4-5-20250929-v1%253A0/converse\n\n\
       host:bedrock-runtime.us-east-1.amazonaws.com\n\
       x-amz-content-sha256:{payload_hash}\n\
       x-amz-date:20260315T123045Z\n\n\
       host;x-amz-content-sha256;x-amz-date\n\
       {payload_hash}"
    );
    let expected_sts = format!(
      "AWS4-HMAC-SHA256\n20260315T123045Z\n20260315/us-east-1/bedrock/aws4_request\n{}",
      hex::encode(Sha256::digest(expected_canonical.as_bytes()))
    );
    let k_date = hmac_sha256(b"AWS4wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", b"20260315").unwrap();
    let k_region = hmac_sha256(&k_date, b"us-east-1").unwrap();
    let k_service = hmac_sha256(&k_region, b"bedrock").unwrap();
    let k_signing = hmac_sha256(&k_service, b"aws4_request").unwrap();
    let expected_sig = hex::encode(hmac_sha256(&k_signing, expected_sts.as_bytes()).unwrap());

    let headers = sign_request_at(
      &url,
      "us-east-1",
      "AKIAIOSFODNN7EXAMPLE",
      "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
      None,
      body,
      now,
    )
    .unwrap();

    assert_eq!(headers.len(), 3);
    assert!(headers.iter().all(|(k, _)| *k != "x-amz-security-token"));
    let auth = headers.iter().find(|(k, _)| *k == "authorization").unwrap().1.as_str();
    assert_eq!(
      auth,
      format!(
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20260315/us-east-1/bedrock/aws4_request, \
         SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={expected_sig}"
      )
    );

    // With STS session token, `x-amz-security-token` is both sent and signed.
    let sts_headers = sign_request_at(
      &url,
      "us-east-1",
      "ASIAIOSFODNN7EXAMPLE",
      "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
      Some("FwoGZXIvYXdzEBYaDTestToken"),
      body,
      now,
    )
    .unwrap();
    assert_eq!(sts_headers.len(), 4);
    assert_eq!(
      sts_headers
        .iter()
        .find(|(k, _)| *k == "x-amz-security-token")
        .map(|(_, v)| v.as_str()),
      Some("FwoGZXIvYXdzEBYaDTestToken")
    );
    let sts_auth = sts_headers
      .iter()
      .find(|(k, _)| *k == "authorization")
      .unwrap()
      .1
      .as_str();
    assert!(sts_auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token"));
  }

  #[test]
  fn translates_typed_request_with_system_image_and_forced_structured_output() {
    let request = Request {
      model: "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
      max_tokens: 4096,
      system: vec![Content::cached("You triage failures.")],
      messages: vec![Turn {
        role: Role::User,
        content: vec![Content::text("Look at this page:"), Content::jpeg(b"\xff\xd8")],
      }],
      output_config: OutputConfig {
        effort: Effort::Low,
        format: Some(Format::JsonSchema {
          schema: json!({
            "type": "object",
            "properties": { "category": { "type": "string" } },
            "required": ["category"],
            "additionalProperties": false
          }),
        }),
      },
      cache_control: None,
      fallbacks: None,
    };
    let body = translate_request(&request);
    assert_eq!(body["system"], json!([{ "text": "You triage failures." }]));
    assert_eq!(body["inferenceConfig"]["maxTokens"], 4096);
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(
      body["messages"][0]["content"][0],
      json!({ "text": "Look at this page:" })
    );
    assert_eq!(body["messages"][0]["content"][1]["image"]["format"], "jpeg");
    assert_eq!(body["messages"][0]["content"][1]["image"]["source"]["bytes"], "/9g=");
    assert_eq!(
      body["toolConfig"]["tools"][0]["toolSpec"]["name"],
      STRUCTURED_OUTPUT_TOOL
    );
    assert_eq!(
      body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"]["type"],
      "object"
    );
    assert_eq!(
      body["toolConfig"]["toolChoice"],
      json!({ "tool": { "name": STRUCTURED_OUTPUT_TOOL } })
    );
  }

  #[test]
  fn parses_forced_structured_output_tool_use_as_end_turn_json_text() {
    let reply = json!({
      "output": {
        "message": {
          "role": "assistant",
          "content": [
            { "reasoningContent": { "reasoningText": { "text": "analyzing screenshot" } } },
            {
              "toolUse": {
                "toolUseId": "tooluse_abc",
                "name": "structured_output",
                "input": {
                  "category": "check_drift",
                  "summary": "The button label changed.",
                  "confidence": 0.92,
                  "repairedScript": null
                }
              }
            }
          ]
        }
      },
      "stopReason": "tool_use",
      "usage": {
        "inputTokens": 200,
        "outputTokens": 50,
        "cacheReadInputTokens": 120,
        "cacheWriteInputTokens": 30
      }
    });
    let msg = parse_message(
      &serde_json::to_vec(&reply).unwrap(),
      "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
      Some("req_bedrock_1".to_owned()),
    )
    .unwrap();
    assert_eq!(msg.stop_reason, Some(StopReason::EndTurn));
    let text = msg.text(4096).unwrap();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["category"], "check_drift");
    assert_eq!(parsed["summary"], "The button label changed.");
    assert_eq!(msg.usage.input_tokens, 200);
    assert_eq!(msg.usage.output_tokens, 50);
    assert_eq!(msg.usage.cache_read_input_tokens, Some(120));
    assert_eq!(msg.usage.cache_creation_input_tokens, Some(30));
  }

  #[test]
  fn translates_raw_agent_request_with_tools_error_and_multimodal_tool_result() {
    let raw = json!({
      "model": "amazon.nova-pro-v1:0",
      "max_tokens": 8000,
      "system": [{ "type": "text", "text": "Agent instructions", "cache_control": { "type": "ephemeral" } }],
      "tools": [{
        "name": "screenshot_page",
        "description": "Captures a screenshot",
        "input_schema": {
          "type": "object",
          "properties": { "url": { "type": "string" } },
          "required": ["url"]
        }
      }],
      "messages": [
        { "role": "user", "content": [{ "type": "text", "text": "Inspect the page" }] },
        {
          "role": "assistant",
          "content": [
            { "type": "thinking", "thinking": "hidden", "signature": "sig" },
            { "type": "text", "text": "Capturing screenshot." },
            { "type": "tool_use", "id": "call_1", "name": "screenshot_page", "input": { "url": "https://example.com" } },
            { "type": "tool_use", "id": "call_2", "name": "screenshot_page", "input": { "url": "https://broken.example" } }
          ]
        },
        {
          "role": "user",
          "content": [
            {
              "type": "tool_result",
              "tool_use_id": "call_1",
              "content": [
                { "type": "text", "text": "Captured." },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0=" } }
              ]
            },
            {
              "type": "tool_result",
              "tool_use_id": "call_2",
              "is_error": true,
              "content": ""
            }
          ]
        }
      ]
    });

    let body = translate_raw_request(&raw);
    assert_eq!(body["system"], json!([{ "text": "Agent instructions" }]));
    assert_eq!(body["inferenceConfig"]["maxTokens"], 8000);
    assert_eq!(body["toolConfig"]["tools"][0]["toolSpec"]["name"], "screenshot_page");
    assert_eq!(
      body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"]["required"],
      json!(["url"])
    );

    // Assistant turn strips thinking and maps text + toolUse.
    let assistant = &body["messages"][1];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"][0], json!({ "text": "Capturing screenshot." }));
    assert_eq!(assistant["content"][1]["toolUse"]["toolUseId"], "call_1");
    assert_eq!(assistant["content"][1]["toolUse"]["name"], "screenshot_page");

    // User turn maps multimodal toolResult (text + image) and empty error toolResult -> "(empty)".
    let tool_turn = &body["messages"][2];
    assert_eq!(tool_turn["role"], "user");
    let res1 = &tool_turn["content"][0]["toolResult"];
    assert_eq!(res1["toolUseId"], "call_1");
    assert_eq!(res1["status"], "success");
    assert_eq!(res1["content"][0], json!({ "text": "Captured." }));
    assert_eq!(
      res1["content"][1],
      json!({ "image": { "format": "png", "source": { "bytes": "iVBORw0=" } } })
    );

    let res2 = &tool_turn["content"][1]["toolResult"];
    assert_eq!(res2["toolUseId"], "call_2");
    assert_eq!(res2["status"], "error");
    assert_eq!(res2["content"], json!([{ "text": "(empty)" }]));
  }

  #[test]
  fn parses_raw_response_and_bedrock_error_envelopes() {
    let reply = json!({
      "output": {
        "message": {
          "role": "assistant",
          "content": [
            { "reasoningContent": { "reasoningText": { "text": "secret thoughts" } } },
            { "text": "Checking now." },
            { "toolUse": { "toolUseId": "tu_1", "name": "list_checks", "input": { "limit": 5 } } }
          ]
        }
      },
      "stopReason": "tool_use",
      "usage": { "inputTokens": 40, "outputTokens": 12 }
    });
    let raw = parse_raw(
      &serde_json::to_vec(&reply).unwrap(),
      "amazon.nova-pro-v1:0",
      Some("req_raw".to_owned()),
    )
    .unwrap();
    assert_eq!(raw.stop_reason, Some(StopReason::Other("tool_use".to_owned())));
    assert_eq!(raw.content.len(), 2);
    assert_eq!(raw.content[0], json!({ "type": "text", "text": "Checking now." }));
    assert_eq!(
      raw.content[1],
      json!({ "type": "tool_use", "id": "tu_1", "name": "list_checks", "input": { "limit": 5 } })
    );

    // Lowercase "message" + ThrottlingException (429 retryable)
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
      "x-amzn-errortype",
      "ThrottlingException:http://internal.amazon.com/coral/".parse().unwrap(),
    );
    let throttled = parse_error(
      429,
      &headers,
      br#"{"message":"Too many requests, please wait before trying again."}"#,
      Some("req_429".to_owned()),
      None,
      None,
    );
    assert_eq!(throttled.kind, ErrorKind::RateLimit);
    assert!(Error::Status(throttled).retryable());

    // Capitalized "Message" + AccessDeniedException (403 non-retryable)
    let mut denied_headers = reqwest::header::HeaderMap::new();
    denied_headers.insert("x-amzn-errortype", "AccessDeniedException".parse().unwrap());
    let denied = parse_error(
      403,
      &denied_headers,
      br#"{"Message":"User is not authorized to perform bedrock:InvokeModel"}"#,
      None,
      None,
      None,
    );
    assert_eq!(denied.kind, ErrorKind::Permission);
    assert_eq!(denied.message, "User is not authorized to perform bedrock:InvokeModel");
    assert!(!Error::Status(denied).retryable());

    // 503 ServiceUnavailableException (retryable)
    let mut unavail_headers = reqwest::header::HeaderMap::new();
    unavail_headers.insert("x-amzn-errortype", "ServiceUnavailableException".parse().unwrap());
    let unavail = parse_error(
      503,
      &unavail_headers,
      br#"{"message":"Service temporarily unavailable"}"#,
      None,
      None,
      None,
    );
    assert_eq!(unavail.kind, ErrorKind::Overloaded);
    assert!(Error::Status(unavail).retryable());

    // 400 ValidationException (non-retryable)
    let mut bad_headers = reqwest::header::HeaderMap::new();
    bad_headers.insert("x-amzn-errortype", "ValidationException".parse().unwrap());
    let bad = parse_error(
      400,
      &bad_headers,
      br#"{"message":"Malformed input request"}"#,
      None,
      None,
      None,
    );
    assert_eq!(bad.kind, ErrorKind::InvalidRequest);
    assert!(!Error::Status(bad).retryable());
  }
}
