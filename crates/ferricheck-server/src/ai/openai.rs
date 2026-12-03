//! Bidirectional translation between [`super::messages`] (Anthropic Messages
//! shape) and the `OpenAI` Chat Completions API (`/chat/completions`), which
//! `OpenAI`, Ollama, vLLM, `OpenRouter`, `LiteLLM` and other compatible servers
//! implement.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::messages::{
  Block, Content, Error, ErrorKind, Format, ImageSource, Message, Raw, Request, Role, StatusError, StopDetails,
  StopReason, Usage,
};

/// Builds the `/chat/completions` endpoint URL from an operator-configured
/// base URL such as `https://api.openai.com/v1` or `http://127.0.0.1:11434/v1`.
#[must_use]
pub fn endpoint(base: &url::Url) -> String {
  let trimmed = base.as_str().trim_end_matches('/');
  if trimmed.ends_with("/chat/completions") {
    trimmed.to_owned()
  } else {
    format!("{trimmed}/chat/completions")
  }
}

/// Whether an `OpenAI` model expects `max_completion_tokens` instead of the
/// legacy `max_tokens` parameter (`o1`, `o3`, `o4`, `gpt-5` families).
fn uses_max_completion_tokens(model: &str) -> bool {
  let lower = model.trim().to_ascii_lowercase();
  let base = lower.rsplit('/').next().unwrap_or(lower.as_str());
  ["o1", "o3", "o4", "gpt-5"].iter().any(|prefix| {
    base == *prefix
      || base
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('.'))
  })
}

fn max_tokens_key(model: &str) -> &'static str {
  if uses_max_completion_tokens(model) {
    "max_completion_tokens"
  } else {
    "max_tokens"
  }
}

/// Translates a typed [`Request`] (system prompt, turns with text/image/tool
/// blocks, optional JSON-schema output format) into an `OpenAI`
/// `/chat/completions` request body.
#[must_use]
pub fn translate_request(request: &Request<'_>) -> Value {
  let mut messages = Vec::new();
  let system_text = join_system_contents(&request.system);
  if !system_text.is_empty() {
    messages.push(json!({ "role": "system", "content": system_text }));
  }
  for turn in &request.messages {
    translate_turn(turn.role, &turn.content, &mut messages);
  }

  let mut body = Map::new();
  body.insert("model".to_owned(), Value::String(request.model.to_owned()));
  body.insert(max_tokens_key(request.model).to_owned(), json!(request.max_tokens));
  body.insert("messages".to_owned(), Value::Array(messages));
  if let Some(Format::JsonSchema { schema }) = &request.output_config.format {
    body.insert("response_format".to_owned(), json_schema_format(schema));
  }
  Value::Object(body)
}

/// Translates an Anthropic-shaped raw JSON request (as the built-in agent
/// sends: `model`, `max_tokens`, `system`, `tools`, `messages` with `text`,
/// `image`, `thinking`, `tool_use`, `tool_result`, and optional
/// `output_config.format`) into an `OpenAI` `/chat/completions` request body.
#[must_use]
pub fn translate_raw_request(raw: &Value) -> Value {
  let mut messages = Vec::new();
  if let Some(system) = raw.get("system") {
    let text = extract_system_value(system);
    if !text.is_empty() {
      messages.push(json!({ "role": "system", "content": text }));
    }
  }
  if let Some(raw_messages) = raw.get("messages").and_then(Value::as_array) {
    for message in raw_messages {
      translate_raw_message(message, &mut messages);
    }
  }

  let mut body = Map::new();
  let model_name = raw.get("model").and_then(Value::as_str).unwrap_or_default();
  if let Some(model) = raw.get("model") {
    body.insert("model".to_owned(), model.clone());
  }
  if let Some(max_tokens) = raw.get("max_tokens") {
    body.insert(max_tokens_key(model_name).to_owned(), max_tokens.clone());
  }
  body.insert("messages".to_owned(), Value::Array(messages));

  if let Some(tools) = raw.get("tools").and_then(Value::as_array) {
    let translated = translate_raw_tools(tools);
    if !translated.is_empty() {
      body.insert("tools".to_owned(), Value::Array(translated));
    }
  }

  if let Some(format) = raw.get("output_config").and_then(|cfg| cfg.get("format"))
    && format.get("type").and_then(Value::as_str) == Some("json_schema")
    && let Some(schema) = format.get("schema")
  {
    body.insert("response_format".to_owned(), json_schema_format(schema));
  }

  Value::Object(body)
}

fn json_schema_format(schema: &Value) -> Value {
  json!({
    "type": "json_schema",
    "json_schema": {
      "name": "response",
      "strict": true,
      "schema": schema,
    }
  })
}

fn join_system_contents(system: &[Content<'_>]) -> String {
  system
    .iter()
    .filter_map(|content| match content {
      Content::Text { text, .. } if !text.is_empty() => Some(text.as_ref()),
      _ => None,
    })
    .collect::<Vec<_>>()
    .join("\n\n")
}

fn extract_system_value(system: &Value) -> String {
  match system {
    Value::String(text) => text.clone(),
    Value::Array(blocks) => blocks
      .iter()
      .filter_map(|block| match block {
        Value::String(text) if !text.is_empty() => Some(text.as_str()),
        Value::Object(obj) => obj.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()),
        _ => None,
      })
      .collect::<Vec<_>>()
      .join("\n\n"),
    _ => String::new(),
  }
}

fn translate_turn(role: Role, content: &[Content<'_>], out: &mut Vec<Value>) {
  match role {
    Role::Assistant => {
      let mut texts = Vec::new();
      let mut tool_calls = Vec::new();
      for block in content {
        match block {
          Content::Text { text, .. } => texts.push(text.as_ref()),
          Content::ToolUse { id, name, input } => {
            let arguments = serde_json::to_string(input).unwrap_or_else(|_| "{}".to_owned());
            tool_calls.push(json!({
              "id": id,
              "type": "function",
              "function": {
                "name": name,
                "arguments": arguments,
              }
            }));
          },
          Content::Image { .. } | Content::ToolResult { .. } => {},
        }
      }
      let mut msg = Map::new();
      msg.insert("role".to_owned(), Value::String("assistant".to_owned()));
      if texts.is_empty() {
        msg.insert(
          "content".to_owned(),
          if tool_calls.is_empty() {
            Value::String(String::new())
          } else {
            Value::Null
          },
        );
      } else {
        msg.insert("content".to_owned(), Value::String(texts.join("\n")));
      }
      if !tool_calls.is_empty() {
        msg.insert("tool_calls".to_owned(), Value::Array(tool_calls));
      }
      out.push(Value::Object(msg));
    },
    Role::User => {
      let mut parts = Vec::new();
      for block in content {
        match block {
          Content::ToolResult {
            tool_use_id,
            content,
            is_error,
          } => {
            out.push(json!({
              "role": "tool",
              "tool_call_id": tool_use_id,
              "content": format_tool_result_text(content.as_ref().to_owned(), *is_error),
            }));
          },
          Content::Text { text, .. } => {
            parts.push(json!({ "type": "text", "text": text }));
          },
          Content::Image {
            source: ImageSource::Base64 { media_type, data },
          } => {
            parts.push(json!({
              "type": "image_url",
              "image_url": { "url": format!("data:{media_type};base64,{data}") }
            }));
          },
          Content::ToolUse { .. } => {},
        }
      }
      if !parts.is_empty() {
        out.push(user_message_from_parts(parts));
      }
    },
  }
}

fn translate_raw_tools(tools: &[Value]) -> Vec<Value> {
  tools
    .iter()
    .filter_map(|tool| {
      let name = tool.get("name").and_then(Value::as_str)?;
      let mut function = Map::new();
      function.insert("name".to_owned(), Value::String(name.to_owned()));
      if let Some(description) = tool.get("description").and_then(Value::as_str) {
        function.insert("description".to_owned(), Value::String(description.to_owned()));
      }
      let parameters = tool
        .get("input_schema")
        .or_else(|| tool.get("parameters"))
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
      function.insert("parameters".to_owned(), parameters);
      Some(json!({
        "type": "function",
        "function": Value::Object(function),
      }))
    })
    .collect()
}

fn translate_raw_message(message: &Value, out: &mut Vec<Value>) {
  let role = message.get("role").and_then(Value::as_str).unwrap_or("user");
  let Some(content) = message.get("content") else {
    return;
  };
  match (role, content) {
    ("assistant", Value::String(text)) => {
      out.push(json!({ "role": "assistant", "content": text }));
    },
    ("assistant", Value::Array(blocks)) => {
      let mut texts = Vec::new();
      let mut tool_calls = Vec::new();
      for block in blocks {
        match block.get("type").and_then(Value::as_str) {
          Some("text") => {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
              texts.push(text);
            }
          },
          Some("tool_use") => {
            let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
            let name = block.get("name").and_then(Value::as_str).unwrap_or_default();
            let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
            let arguments = serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_owned());
            tool_calls.push(json!({
              "id": id,
              "type": "function",
              "function": {
                "name": name,
                "arguments": arguments,
              }
            }));
          },
          // Thinking blocks and other Anthropic-specific blocks are omitted.
          _ => {},
        }
      }
      let mut msg = Map::new();
      msg.insert("role".to_owned(), Value::String("assistant".to_owned()));
      if texts.is_empty() {
        msg.insert(
          "content".to_owned(),
          if tool_calls.is_empty() {
            Value::String(String::new())
          } else {
            Value::Null
          },
        );
      } else {
        msg.insert("content".to_owned(), Value::String(texts.join("\n")));
      }
      if !tool_calls.is_empty() {
        msg.insert("tool_calls".to_owned(), Value::Array(tool_calls));
      }
      out.push(Value::Object(msg));
    },
    (_, Value::String(text)) => {
      out.push(json!({ "role": role, "content": text }));
    },
    (_, Value::Array(blocks)) => {
      let mut parts = Vec::new();
      for block in blocks {
        match block.get("type").and_then(Value::as_str) {
          Some("tool_result") => {
            let id = block.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
            let is_error = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
            let (result_text, result_images) = extract_tool_result_parts(block.get("content"));
            let content = format_tool_result_text(result_text, is_error);
            out.push(json!({
              "role": "tool",
              "tool_call_id": id,
              "content": content,
            }));
            parts.extend(result_images);
          },
          Some("text") => {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
              parts.push(json!({ "type": "text", "text": text }));
            }
          },
          Some("image") => {
            if let Some(part) = translate_raw_image(block) {
              parts.push(part);
            }
          },
          _ => {},
        }
      }
      if !parts.is_empty() {
        out.push(user_message_from_parts(parts));
      }
    },
    _ => {},
  }
}

fn translate_raw_image(block: &Value) -> Option<Value> {
  let source = block.get("source")?;
  match source.get("type").and_then(Value::as_str) {
    Some("base64") => {
      let media_type = source.get("media_type").and_then(Value::as_str).unwrap_or("image/jpeg");
      let data = source.get("data").and_then(Value::as_str)?;
      Some(json!({
        "type": "image_url",
        "image_url": { "url": format!("data:{media_type};base64,{data}") }
      }))
    },
    Some("url") => {
      let url = source.get("url").and_then(Value::as_str)?;
      Some(json!({
        "type": "image_url",
        "image_url": { "url": url }
      }))
    },
    _ => None,
  }
}

fn format_tool_result_text(text: String, is_error: bool) -> String {
  if !is_error {
    return text;
  }
  if text.trim_start().starts_with("Error") {
    text
  } else if text.is_empty() {
    "Error".to_owned()
  } else {
    format!("Error: {text}")
  }
}

fn extract_tool_result_parts(content: Option<&Value>) -> (String, Vec<Value>) {
  match content {
    Some(Value::String(text)) => (text.clone(), Vec::new()),
    Some(Value::Array(items)) => {
      let mut texts = Vec::new();
      let mut images = Vec::new();
      for item in items {
        match item {
          Value::String(text) => texts.push(text.as_str()),
          Value::Object(obj) if obj.get("type").and_then(Value::as_str) == Some("image") => {
            if let Some(part) = translate_raw_image(item) {
              images.push(part);
            }
          },
          Value::Object(obj) => {
            if let Some(text) = obj.get("text").and_then(Value::as_str) {
              texts.push(text);
            }
          },
          _ => {},
        }
      }
      (texts.join("\n"), images)
    },
    Some(other) if !other.is_null() => (other.to_string(), Vec::new()),
    _ => (String::new(), Vec::new()),
  }
}

fn user_message_from_parts(parts: Vec<Value>) -> Value {
  if parts.len() == 1
    && parts[0].get("type").and_then(Value::as_str) == Some("text")
    && let Some(text) = parts[0].get("text").and_then(Value::as_str)
  {
    return json!({ "role": "user", "content": text });
  }
  let mut msg = Map::new();
  msg.insert("role".to_owned(), Value::String("user".to_owned()));
  msg.insert("content".to_owned(), Value::Array(parts));
  Value::Object(msg)
}

// Response parsing ------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ChatCompletion {
  #[serde(default)]
  id: Option<String>,
  #[serde(default)]
  model: Option<String>,
  #[serde(default)]
  choices: Vec<Choice>,
  #[serde(default)]
  usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct Choice {
  message: AssistantMessage,
  #[serde(default)]
  finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AssistantMessage {
  #[serde(default)]
  content: Option<String>,
  #[serde(default)]
  refusal: Option<String>,
  #[serde(default)]
  tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Deserialize)]
struct ToolCall {
  #[serde(default)]
  id: Option<String>,
  function: ToolCallFunction,
}

#[derive(Debug, Deserialize)]
struct ToolCallFunction {
  name: String,
  /// `OpenAI` sends a JSON string; some local compatible servers send an object.
  #[serde(default)]
  arguments: Value,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsage {
  #[serde(default)]
  prompt_tokens: u64,
  #[serde(default)]
  completion_tokens: u64,
  #[serde(default)]
  prompt_tokens_details: Option<PromptTokensDetails>,
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
  #[serde(default)]
  cached_tokens: Option<u64>,
}

fn synthetic_tool_call_id(id: Option<String>) -> String {
  id.filter(|value| !value.trim().is_empty())
    .unwrap_or_else(|| format!("call_{}", uuid::Uuid::now_v7()))
}

fn parse_tool_arguments(tool_name: &str, arguments: &Value) -> Value {
  match arguments {
    Value::String(text) => {
      let trimmed = text.trim();
      if trimmed.is_empty() {
        json!({})
      } else {
        match serde_json::from_str(trimmed) {
          Ok(parsed) => parsed,
          Err(error) => {
            tracing::warn!(
              tool = tool_name,
              %error,
              "model emitted malformed JSON in tool call arguments; passing raw payload for tool validation"
            );
            json!({ "_malformed_arguments": trimmed })
          },
        }
      }
    },
    Value::Object(_) => arguments.clone(),
    Value::Null => json!({}),
    other => other.clone(),
  }
}

fn map_usage(usage: Option<OpenAiUsage>) -> Usage {
  let Some(usage) = usage else {
    return Usage::default();
  };
  let cached = usage
    .prompt_tokens_details
    .and_then(|details| details.cached_tokens)
    .unwrap_or(0);
  Usage {
    input_tokens: usage.prompt_tokens.saturating_sub(cached),
    output_tokens: usage.completion_tokens,
    cache_creation_input_tokens: None,
    cache_read_input_tokens: (cached > 0).then_some(cached),
    iterations: None,
  }
}

fn map_stop(
  finish_reason: Option<&str>,
  refusal: Option<&str>,
  has_tool_calls: bool,
) -> (Option<StopReason>, Option<StopDetails>) {
  if let Some(explanation) = refusal.map(str::trim).filter(|text| !text.is_empty()) {
    return (
      Some(StopReason::Refusal),
      Some(StopDetails {
        category: None,
        explanation: Some(explanation.to_owned()),
      }),
    );
  }
  match finish_reason {
    Some("stop") | None if has_tool_calls => (Some(StopReason::Other("tool_use".to_owned())), None),
    Some("stop") | None => (Some(StopReason::EndTurn), None),
    Some("length") => (Some(StopReason::MaxTokens), None),
    Some("tool_calls" | "function_call") => (Some(StopReason::Other("tool_use".to_owned())), None),
    Some("content_filter") => (
      Some(StopReason::Refusal),
      Some(StopDetails {
        category: Some("content_filter".to_owned()),
        explanation: None,
      }),
    ),
    Some(other) => (Some(StopReason::Other(other.to_owned())), None),
  }
}

/// Parses an `OpenAI` `/chat/completions` JSON response into a typed [`Message`].
///
/// # Errors
/// [`Error::Decode`] when the response cannot be read or carries no choices.
pub fn parse_message(body: &[u8], requested_model: &str, request_id: Option<String>) -> Result<Message, Error> {
  let completion: ChatCompletion = serde_json::from_slice(body).map_err(|error| Error::Decode {
    message: error.to_string(),
    request_id: request_id.clone(),
  })?;
  let Some(choice) = completion.choices.into_iter().next() else {
    return Err(Error::Decode {
      message: "OpenAI response contained no choices".to_owned(),
      request_id,
    });
  };
  let tool_calls = choice.message.tool_calls.unwrap_or_default();
  let has_tool_calls = !tool_calls.is_empty();
  let (stop_reason, stop_details) = map_stop(
    choice.finish_reason.as_deref(),
    choice.message.refusal.as_deref(),
    has_tool_calls,
  );
  let mut content = Vec::new();
  if let Some(text) = choice.message.content
    && !text.is_empty()
  {
    content.push(Block::Text { text });
  }
  for call in tool_calls {
    let id = synthetic_tool_call_id(call.id);
    let input = parse_tool_arguments(&call.function.name, &call.function.arguments);
    content.push(Block::ToolUse {
      id,
      name: call.function.name,
      input,
    });
  }
  Ok(Message {
    id: completion.id.unwrap_or_default(),
    model: completion.model.unwrap_or_else(|| requested_model.to_owned()),
    content,
    stop_reason,
    stop_details,
    usage: map_usage(completion.usage),
    request_id,
  })
}

/// Parses an `OpenAI` `/chat/completions` JSON response into a [`Raw`] reply
/// with Anthropic-shaped content blocks (`text`, `tool_use`) for the built-in
/// agent loop.
///
/// # Errors
/// [`Error::Decode`] when the response cannot be read or carries no choices.
pub fn parse_raw(body: &[u8], requested_model: &str, request_id: Option<String>) -> Result<Raw, Error> {
  let completion: ChatCompletion = serde_json::from_slice(body).map_err(|error| Error::Decode {
    message: error.to_string(),
    request_id: request_id.clone(),
  })?;
  let Some(choice) = completion.choices.into_iter().next() else {
    return Err(Error::Decode {
      message: "OpenAI response contained no choices".to_owned(),
      request_id,
    });
  };
  let tool_calls = choice.message.tool_calls.unwrap_or_default();
  let has_tool_calls = !tool_calls.is_empty();
  let (stop_reason, stop_details) = map_stop(
    choice.finish_reason.as_deref(),
    choice.message.refusal.as_deref(),
    has_tool_calls,
  );
  let mut content = Vec::new();
  if let Some(text) = choice.message.content
    && !text.is_empty()
  {
    content.push(json!({ "type": "text", "text": text }));
  }
  for call in tool_calls {
    let id = synthetic_tool_call_id(call.id);
    let input = parse_tool_arguments(&call.function.name, &call.function.arguments);
    content.push(json!({
      "type": "tool_use",
      "id": id,
      "name": call.function.name,
      "input": input,
    }));
  }
  Ok(Raw {
    model: completion.model.unwrap_or_else(|| requested_model.to_owned()),
    content,
    stop_reason,
    stop_details,
    usage: map_usage(completion.usage),
    request_id,
  })
}

/// Parses an OpenAI-compatible HTTP error response into a [`StatusError`].
#[must_use]
pub fn parse_error(
  status: u16,
  body: &[u8],
  request_id: Option<String>,
  retry_after: Option<Duration>,
  should_retry: Option<bool>,
) -> StatusError {
  let parsed = serde_json::from_slice::<Value>(body).ok();
  let (kind_str, code_str, message) = match parsed.as_ref().and_then(|value| value.get("error")) {
    Some(Value::Object(obj)) => (
      obj.get("type").and_then(Value::as_str),
      obj.get("code").and_then(Value::as_str),
      obj
        .get("message")
        .and_then(Value::as_str)
        .map_or_else(|| format!("no error body (HTTP {status})"), str::to_owned),
    ),
    Some(Value::String(text)) => (None, None, text.clone()),
    _ => (None, None, format!("no error body (HTTP {status})")),
  };
  let kind = match code_str.or(kind_str) {
    Some("invalid_api_key") => ErrorKind::Authentication,
    Some("insufficient_quota" | "billing_hard_limit_reached") => ErrorKind::Billing,
    Some("model_not_found") => ErrorKind::NotFound,
    Some("context_length_exceeded") => ErrorKind::RequestTooLarge,
    Some("rate_limit_exceeded") => ErrorKind::RateLimit,
    Some("server_error") => ErrorKind::Api,
    Some("engine_overloaded_error") => ErrorKind::Overloaded,
    other => ErrorKind::of(status, other),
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
  use serde_json::json;

  use super::*;
  use crate::ai::messages::{Effort, OutputConfig, Turn};

  #[test]
  fn endpoint_appends_chat_completions_once() {
    let openai: url::Url = "https://api.openai.com/v1".parse().unwrap();
    assert_eq!(endpoint(&openai), "https://api.openai.com/v1/chat/completions");
    let ollama: url::Url = "http://127.0.0.1:11434/v1/".parse().unwrap();
    assert_eq!(endpoint(&ollama), "http://127.0.0.1:11434/v1/chat/completions");
    let full: url::Url = "http://localhost:8000/v1/chat/completions".parse().unwrap();
    assert_eq!(endpoint(&full), "http://localhost:8000/v1/chat/completions");
  }

  #[test]
  fn translates_typed_request_with_system_image_and_schema() {
    let request = Request {
      model: "gpt-4o-mini",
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
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(
      body["messages"][0],
      json!({ "role": "system", "content": "You triage failures." })
    );
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(
      body["messages"][1]["content"][0],
      json!({ "type": "text", "text": "Look at this page:" })
    );
    assert_eq!(body["messages"][1]["content"][1]["type"], "image_url");
    assert!(
      body["messages"][1]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/jpeg;base64,")
    );
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
    assert_eq!(body["response_format"]["json_schema"]["schema"]["type"], "object");
  }

  #[test]
  fn translates_raw_agent_request_with_tools_tool_use_tool_result_and_images() {
    let raw = json!({
      "model": "gpt-4o-mini",
      "max_tokens": 16000,
      "system": [{ "type": "text", "text": "Agent instructions", "cache_control": { "type": "ephemeral" } }],
      "tools": [{
        "name": "get_check",
        "description": "Reads a check",
        "input_schema": {
          "type": "object",
          "properties": { "id": { "type": "string" } },
          "required": ["id"]
        }
      }],
      "messages": [
        { "role": "user", "content": [{ "type": "text", "text": "Investigate failure" }] },
        {
          "role": "assistant",
          "content": [
            { "type": "thinking", "thinking": "hidden", "signature": "sig" },
            { "type": "text", "text": "Checking the definition." },
            { "type": "tool_use", "id": "call_1", "name": "get_check", "input": { "id": "chk_1" } }
          ]
        },
        {
          "role": "user",
          "content": [
            { "type": "tool_result", "tool_use_id": "call_1", "content": "{\"ok\":true}", "is_error": false },
            { "type": "text", "text": "Note from ferricheck: user resumed" },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
          ]
        }
      ],
      "cache_control": { "type": "ephemeral" },
      "output_config": { "effort": "medium" }
    });

    let translated = translate_raw_request(&raw);
    assert_eq!(translated["model"], "gpt-4o-mini");
    assert_eq!(translated["max_tokens"], 16000);
    assert_eq!(translated["tools"].as_array().unwrap().len(), 1);
    assert_eq!(translated["tools"][0]["type"], "function");
    assert_eq!(translated["tools"][0]["function"]["name"], "get_check");
    assert_eq!(translated["tools"][0]["function"]["description"], "Reads a check");
    assert_eq!(
      translated["tools"][0]["function"]["parameters"]["required"],
      json!(["id"])
    );

    let messages = translated["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(
      messages[0],
      json!({ "role": "system", "content": "Agent instructions" })
    );
    assert_eq!(messages[1], json!({ "role": "user", "content": "Investigate failure" }));
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["content"], "Checking the definition.");
    assert_eq!(messages[2]["tool_calls"][0]["id"], "call_1");
    assert_eq!(messages[2]["tool_calls"][0]["type"], "function");
    assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], "get_check");
    assert_eq!(
      serde_json::from_str::<Value>(messages[2]["tool_calls"][0]["function"]["arguments"].as_str().unwrap()).unwrap(),
      json!({ "id": "chk_1" })
    );
    assert_eq!(
      messages[3],
      json!({ "role": "tool", "tool_call_id": "call_1", "content": "{\"ok\":true}" })
    );
    assert_eq!(messages[4]["role"], "user");
    assert_eq!(
      messages[4]["content"][0],
      json!({ "type": "text", "text": "Note from ferricheck: user resumed" })
    );
    assert_eq!(
      messages[4]["content"][1],
      json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } })
    );
  }

  #[test]
  fn parses_text_and_usage_response() {
    let payload = json!({
      "id": "chatcmpl-1",
      "model": "gpt-4o-mini-2024-07-18",
      "choices": [{
        "index": 0,
        "message": { "role": "assistant", "content": "{\"ok\":true}" },
        "finish_reason": "stop"
      }],
      "usage": {
        "prompt_tokens": 120,
        "completion_tokens": 30,
        "prompt_tokens_details": { "cached_tokens": 40 }
      }
    });
    let bytes = serde_json::to_vec(&payload).unwrap();
    let msg = parse_message(&bytes, "gpt-4o-mini", Some("req_1".to_owned())).unwrap();
    assert_eq!(msg.id, "chatcmpl-1");
    assert_eq!(msg.model, "gpt-4o-mini-2024-07-18");
    assert_eq!(msg.stop_reason, Some(StopReason::EndTurn));
    assert_eq!(msg.text(1000).unwrap(), "{\"ok\":true}");
    assert_eq!(msg.request_id.as_deref(), Some("req_1"));
    assert_eq!(msg.usage.input_tokens, 80);
    assert_eq!(msg.usage.output_tokens, 30);
    assert_eq!(msg.usage.cache_read_input_tokens, Some(40));
  }

  #[test]
  fn parses_tool_calls_response_for_agent_loop() {
    let payload = json!({
      "id": "chatcmpl-2",
      "model": "llama3.1",
      "choices": [{
        "index": 0,
        "message": {
          "role": "assistant",
          "content": "Let me inspect the check.",
          "tool_calls": [{
            "id": "call_abc",
            "type": "function",
            "function": {
              "name": "get_check",
              "arguments": "{\"id\":\"chk_42\"}"
            }
          }]
        },
        "finish_reason": "tool_calls"
      }],
      "usage": { "prompt_tokens": 50, "completion_tokens": 20 }
    });
    let bytes = serde_json::to_vec(&payload).unwrap();
    let raw = parse_raw(&bytes, "llama3.1", Some("req_2".to_owned())).unwrap();
    assert_eq!(raw.model, "llama3.1");
    assert_eq!(raw.stop_reason, Some(StopReason::Other("tool_use".to_owned())));
    assert_eq!(raw.content.len(), 2);
    assert_eq!(
      raw.content[0],
      json!({ "type": "text", "text": "Let me inspect the check." })
    );
    assert_eq!(
      raw.content[1],
      json!({
        "type": "tool_use",
        "id": "call_abc",
        "name": "get_check",
        "input": { "id": "chk_42" }
      })
    );
    assert_eq!(raw.tokens().input, 50);
    assert_eq!(raw.tokens().output, 20);

    // Also verify typed Message preserves ToolUse blocks.
    let msg = parse_message(&bytes, "llama3.1", None).unwrap();
    assert!(matches!(
      &msg.content[1],
      Block::ToolUse { id, name, input } if id == "call_abc" && name == "get_check" && input["id"] == "chk_42"
    ));
  }

  #[test]
  fn maps_length_and_refusal_finish_reasons() {
    let truncated = serde_json::to_vec(&json!({
      "choices": [{ "message": { "role": "assistant", "content": "cut" }, "finish_reason": "length" }]
    }))
    .unwrap();
    let msg = parse_message(&truncated, "gpt-4o-mini", None).unwrap();
    assert_eq!(msg.stop_reason, Some(StopReason::MaxTokens));

    let refused = serde_json::to_vec(&json!({
      "choices": [{
        "message": { "role": "assistant", "content": null, "refusal": "cannot comply" },
        "finish_reason": "stop"
      }]
    }))
    .unwrap();
    let msg = parse_message(&refused, "gpt-4o-mini", None).unwrap();
    assert_eq!(msg.stop_reason, Some(StopReason::Refusal));
    assert_eq!(
      msg.stop_details.as_ref().and_then(|d| d.explanation.as_deref()),
      Some("cannot comply")
    );
  }

  #[test]
  fn handles_null_tool_calls_null_id_unique_synthetic_ids_and_malformed_args() {
    // Explicit `"tool_calls": null` from vLLM / LiteLLM / OpenRouter / Groq must not crash.
    let null_calls = serde_json::to_vec(&json!({
      "id": "chatcmpl-null",
      "model": "qwen2.5",
      "choices": [{
        "message": { "role": "assistant", "content": "All good", "tool_calls": null },
        "finish_reason": "stop"
      }]
    }))
    .unwrap();
    let msg = parse_message(&null_calls, "qwen2.5", None).unwrap();
    assert_eq!(msg.stop_reason, Some(StopReason::EndTurn));
    assert_eq!(msg.text(1000).unwrap(), "All good");
    let raw = parse_raw(&null_calls, "qwen2.5", None).unwrap();
    assert_eq!(raw.stop_reason, Some(StopReason::EndTurn));

    // Missing / null / empty `id` produces unique UUIDv7 synthetic IDs across calls and turns,
    // and malformed JSON arguments degrade gracefully instead of aborting with Decode error.
    let missing_ids = serde_json::to_vec(&json!({
      "choices": [{
        "message": {
          "role": "assistant",
          "content": null,
          "tool_calls": [
            { "id": null, "type": "function", "function": { "name": "get_check", "arguments": "{\"id\":\"1\"}" } },
            { "id": "", "type": "function", "function": { "name": "test_check", "arguments": "{bad json" } }
          ]
        },
        "finish_reason": "tool_calls"
      }]
    }))
    .unwrap();
    let first_turn = parse_raw(&missing_ids, "llama3.1", None).unwrap();
    let second_turn = parse_raw(&missing_ids, "llama3.1", None).unwrap();
    let id1 = first_turn.content[0]["id"].as_str().unwrap();
    let id2 = first_turn.content[1]["id"].as_str().unwrap();
    let id3 = second_turn.content[0]["id"].as_str().unwrap();
    assert!(id1.starts_with("call_"));
    assert!(id2.starts_with("call_"));
    assert_ne!(id1, id2, "tool call IDs within a turn must be unique");
    assert_ne!(id1, id3, "synthetic tool call IDs across turns must never collide");
    assert_eq!(first_turn.content[1]["input"]["_malformed_arguments"], "{bad json");
  }

  #[test]
  fn emits_max_completion_tokens_for_reasoning_and_gpt5_models() {
    for model in [
      "o1",
      "o1-mini",
      "o3",
      "o3-mini",
      "o4-mini-2025-04-16",
      "gpt-5",
      "gpt-5-mini",
    ] {
      let typed = Request {
        model,
        max_tokens: 4096,
        system: vec![],
        messages: vec![Turn {
          role: Role::User,
          content: vec![Content::text("hi")],
        }],
        output_config: OutputConfig {
          effort: Effort::Low,
          format: None,
        },
        cache_control: None,
        fallbacks: None,
      };
      let body = translate_request(&typed);
      assert_eq!(body["max_completion_tokens"], 4096, "{model}");
      assert!(body.get("max_tokens").is_none(), "{model}");

      let raw = translate_raw_request(&json!({
        "model": model,
        "max_tokens": 8192,
        "messages": [{ "role": "user", "content": "hi" }]
      }));
      assert_eq!(raw["max_completion_tokens"], 8192, "{model}");
      assert!(raw.get("max_tokens").is_none(), "{model}");
    }

    let legacy = translate_raw_request(&json!({
      "model": "gpt-4o-mini",
      "max_tokens": 4096,
      "messages": [{ "role": "user", "content": "hi" }]
    }));
    assert_eq!(legacy["max_tokens"], 4096);
    assert!(legacy.get("max_completion_tokens").is_none());
  }

  #[test]
  fn preserves_tool_result_errors_and_multimodal_images() {
    // Typed request with is_error: true
    let typed = Request {
      model: "gpt-4o-mini",
      max_tokens: 1024,
      system: vec![],
      messages: vec![Turn {
        role: Role::User,
        content: vec![
          Content::ToolResult {
            tool_use_id: "call_err".into(),
            content: "selector not found".into(),
            is_error: true,
          },
          Content::ToolResult {
            tool_use_id: "call_prefixed".into(),
            content: "Error: already prefixed".into(),
            is_error: true,
          },
        ],
      }],
      output_config: OutputConfig {
        effort: Effort::Low,
        format: None,
      },
      cache_control: None,
      fallbacks: None,
    };
    let typed_body = translate_request(&typed);
    assert_eq!(typed_body["messages"][0]["content"], "Error: selector not found");
    assert_eq!(typed_body["messages"][1]["content"], "Error: already prefixed");

    // Raw agent request with multimodal screenshot tool_result and an error tool_result
    let raw = json!({
      "model": "gpt-4o-mini",
      "max_tokens": 4096,
      "messages": [{
        "role": "user",
        "content": [
          {
            "type": "tool_result",
            "tool_use_id": "call_shot",
            "is_error": false,
            "content": [
              { "type": "text", "text": "Captured viewport" },
              { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw==" } }
            ]
          },
          {
            "type": "tool_result",
            "tool_use_id": "call_fail",
            "is_error": true,
            "content": "permission denied"
          }
        ]
      }]
    });
    let translated = translate_raw_request(&raw);
    let msgs = translated["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(
      msgs[0],
      json!({ "role": "tool", "tool_call_id": "call_shot", "content": "Captured viewport" })
    );
    assert_eq!(
      msgs[1],
      json!({ "role": "tool", "tool_call_id": "call_fail", "content": "Error: permission denied" })
    );
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(
      msgs[2]["content"][0],
      json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw==" } })
    );
  }
}
