//! Streaming LLM / AI endpoint synthetic check executor.
//!
//! Sends prompts to `OpenAI` Chat, Anthropic Messages, or custom JSON/SSE
//! endpoints through the runner's egress policy, parses streaming SSE chunks
//! incrementally to measure exact TTFT on the first non-empty content delta,
//! aborts on mid-stream stalls, calculates tokens/sec, validates optional
//! JSON Schema output via `jsonschema`, enforces substring rules, and redacts
//! all secrets.

use std::time::{Duration, Instant};

use ferricheck_core::detail::{FailureKind, Verdict};
use ferricheck_core::llm_check::{LlmCheckConfig, LlmCheckSummary, LlmProviderFormat, MAX_RESPONSE_PREVIEW_BYTES};
use ferricheck_core::protocol::RunDetail;
use ferricheck_core::text::clip;
use serde_json::{Value, json};

use crate::exec::http::elapsed_ms;
use crate::exec::mcp::{build_client, build_headers, check_target};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 1024;
const ANTHROPIC_VERSION: &str = "2023-06-01";

pub async fn run(config: &LlmCheckConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let started = Instant::now();
  let url = secrets.render(&config.url);
  if let Err(error) = check_target(&url, ctx).await {
    return failed_verdict(0, FailureKind::Dns, &error, LlmCheckSummary::default(), secrets);
  }

  let client = match build_client(&config.tls, secrets, ctx, timeout) {
    Ok(client) => client,
    Err(error) => return Outcome::error(elapsed_ms(started), secrets.redact(&error)),
  };
  let mut headers = match build_headers(&config.headers, secrets) {
    Ok(headers) => headers,
    Err(error) => return Outcome::error(elapsed_ms(started), secrets.redact(&error)),
  };

  if config.provider_format == LlmProviderFormat::AnthropicMessages && !headers.contains_key("anthropic-version") {
    headers.insert(
      http::HeaderName::from_static("anthropic-version"),
      http::HeaderValue::from_static(ANTHROPIC_VERSION),
    );
  }

  let body = build_request_body(config, secrets);
  let must_contain: Vec<String> = config.must_contain.iter().map(|s| secrets.render(s)).collect();
  let must_not_contain: Vec<String> = config.must_not_contain.iter().map(|s| secrets.render(s)).collect();

  let run_result = tokio::time::timeout(
    timeout,
    execute_request(config, &url, &client, &headers, &body, started),
  )
  .await;

  let total_ms = elapsed_ms(started);
  match run_result {
    Err(_) => {
      let summary = LlmCheckSummary {
        total_ms,
        ..LlmCheckSummary::default()
      };
      failed_verdict(
        total_ms,
        FailureKind::Timeout,
        &format!("LLM check timed out after {} ms", timeout.as_millis()),
        summary,
        secrets,
      )
    },
    Ok(Err((kind, message, mut summary))) => {
      summary.total_ms = total_ms;
      summary.response_preview = secrets.redact_prefix(&summary.response_preview, MAX_RESPONSE_PREVIEW_BYTES);
      failed_verdict(total_ms, kind, &message, summary, secrets)
    },
    Ok(Ok(collected)) => {
      let mut summary = collected.summary;
      summary.total_ms = total_ms;
      summary.response_preview = secrets.redact_prefix(&collected.text, MAX_RESPONSE_PREVIEW_BYTES);

      let mut schema_error: Option<String> = None;
      if let Some(schema) = &config.json_schema {
        if summary.stalled {
          summary.schema_valid = Some(false);
          schema_error = Some("stream stalled before completing JSON output".to_owned());
        } else {
          match validate_json_schema(&collected.text, schema) {
            Ok(()) => summary.schema_valid = Some(true),
            Err(err) => {
              summary.schema_valid = Some(false);
              schema_error = Some(err);
            },
          }
        }
      }

      match config.judge(
        &summary,
        &collected.text,
        &must_contain,
        &must_not_contain,
        schema_error.as_deref(),
      ) {
        Ok(()) => Outcome::passed(
          total_ms,
          RunDetail {
            llm: Some(summary),
            ..RunDetail::default()
          },
        ),
        Err(reason) => {
          let kind = if summary.stalled {
            FailureKind::Timeout
          } else if !(200..300).contains(&summary.status) {
            FailureKind::HttpStatus
          } else {
            FailureKind::Assertion
          };
          failed_verdict(total_ms, kind, &reason, summary, secrets)
        },
      }
    },
  }
}

struct CollectedResponse {
  summary: LlmCheckSummary,
  text: String,
}

async fn execute_request(
  config: &LlmCheckConfig,
  url: &str,
  client: &reqwest::Client,
  headers: &http::HeaderMap,
  body: &Value,
  started: Instant,
) -> Result<CollectedResponse, (FailureKind, String, LlmCheckSummary)> {
  let mut req = client
    .post(url)
    .header("content-type", "application/json")
    .header(
      "accept",
      if config.stream {
        "text/event-stream, application/json"
      } else {
        "application/json"
      },
    )
    .json(body);
  for (k, v) in headers {
    req = req.header(k, v);
  }

  let resp = req.send().await.map_err(|e| {
    (
      FailureKind::Connect,
      format!("LLM HTTP request failed: {e}"),
      LlmCheckSummary::default(),
    )
  })?;

  let status = resp.status().as_u16();
  let content_type = resp
    .headers()
    .get("content-type")
    .and_then(|v| v.to_str().ok())
    .unwrap_or("")
    .to_ascii_lowercase();

  if !(200..300).contains(&status) {
    let raw = read_non_stream_body(resp).await.unwrap_or_default();
    let preview = clip(raw.trim(), 500);
    let summary = LlmCheckSummary {
      status,
      total_ms: elapsed_ms(started),
      response_preview: preview.clone(),
      ..LlmCheckSummary::default()
    };
    return Err((
      FailureKind::HttpStatus,
      format!("LLM endpoint returned HTTP {status}: {preview}"),
      summary,
    ));
  }

  if config.stream || content_type.contains("text/event-stream") {
    consume_sse_stream(config, resp, status, started).await
  } else {
    consume_json_response(config, resp, status, started).await
  }
}

struct SseAccumulator {
  format: LlmProviderFormat,
  status: u16,
  started: Instant,
  assembled: String,
  first_token_at: Option<Instant>,
  last_token_at: Option<Instant>,
  ttft_ms: Option<u32>,
  chunk_tokens: u32,
  usage_tokens: Option<u32>,
  finish_reason: Option<String>,
  done: bool,
}

impl SseAccumulator {
  fn new(format: LlmProviderFormat, status: u16, started: Instant) -> Self {
    Self {
      format,
      status,
      started,
      assembled: String::new(),
      first_token_at: None,
      last_token_at: None,
      ttft_ms: None,
      chunk_tokens: 0,
      usage_tokens: None,
      finish_reason: None,
      done: false,
    }
  }

  fn feed_line(&mut self, raw_line: &[u8]) {
    let line = String::from_utf8_lossy(raw_line);
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let Some(data) = trimmed.strip_prefix("data:") else {
      return;
    };
    let payload = data.strip_prefix(' ').unwrap_or(data).trim();
    if payload.is_empty() {
      return;
    }
    if payload == "[DONE]" {
      self.done = true;
      return;
    }
    let parsed = parse_sse_event(self.format, payload);
    if let Some(delta) = parsed.text
      && !delta.is_empty()
    {
      let now = Instant::now();
      if self.first_token_at.is_none() {
        self.first_token_at = Some(now);
        self.ttft_ms = Some(elapsed_ms(self.started));
      }
      self.last_token_at = Some(now);
      self.chunk_tokens = self.chunk_tokens.saturating_add(1);
      self.assembled.push_str(&delta);
    }
    if let Some(tokens) = parsed.output_tokens {
      self.usage_tokens = Some(tokens);
    }
    if let Some(reason) = parsed.finish_reason {
      self.finish_reason = Some(reason);
    }
    if parsed.done {
      self.done = true;
    }
  }

  fn summary(&self, stalled: bool, response_preview: String) -> LlmCheckSummary {
    let output_tokens = self.usage_tokens.unwrap_or(self.chunk_tokens);
    let tokens_per_sec = compute_tps(output_tokens, self.first_token_at, self.last_token_at, self.started);
    LlmCheckSummary {
      status: self.status,
      ttft_ms: self.ttft_ms,
      total_ms: elapsed_ms(self.started),
      output_tokens,
      tokens_per_sec,
      stalled,
      schema_valid: None,
      finish_reason: self.finish_reason.clone(),
      response_preview,
    }
  }
}

async fn consume_sse_stream(
  config: &LlmCheckConfig,
  mut resp: reqwest::Response,
  status: u16,
  started: Instant,
) -> Result<CollectedResponse, (FailureKind, String, LlmCheckSummary)> {
  let stall_timeout = Duration::from_millis(u64::from(config.stream_stall_ms));
  let mut line_buf = Vec::<u8>::new();
  let mut total_bytes: usize = 0;
  let mut acc = SseAccumulator::new(config.provider_format, status, started);
  let mut stalled = false;

  while !acc.done {
    let chunk = match tokio::time::timeout(stall_timeout, resp.chunk()).await {
      Err(_) => {
        stalled = true;
        break;
      },
      Ok(Err(e)) => {
        let preview = acc.assembled.clone();
        return Err((
          FailureKind::Connect,
          format!("LLM stream read error: {e}"),
          acc.summary(false, preview),
        ));
      },
      Ok(Ok(None)) => break,
      Ok(Ok(Some(bytes))) => bytes,
    };

    total_bytes = total_bytes.saturating_add(chunk.len());
    if total_bytes > MAX_RESPONSE_BYTES {
      let preview = acc.assembled.clone();
      return Err((
        FailureKind::Assertion,
        format!("LLM stream exceeded {MAX_RESPONSE_BYTES} bytes"),
        acc.summary(false, preview),
      ));
    }

    line_buf.extend_from_slice(&chunk);
    while !acc.done
      && let Some(newline_pos) = line_buf.iter().position(|&b| b == b'\n')
    {
      let raw_line: Vec<u8> = line_buf.drain(..=newline_pos).collect();
      acc.feed_line(&raw_line);
    }
  }

  if !stalled && !acc.done && !line_buf.is_empty() {
    acc.feed_line(&line_buf);
  }

  let summary = acc.summary(stalled, String::new());
  Ok(CollectedResponse {
    summary,
    text: acc.assembled,
  })
}

async fn consume_json_response(
  config: &LlmCheckConfig,
  resp: reqwest::Response,
  status: u16,
  started: Instant,
) -> Result<CollectedResponse, (FailureKind, String, LlmCheckSummary)> {
  let raw = read_non_stream_body(resp).await.map_err(|e| {
    (
      FailureKind::Connect,
      format!("Failed reading LLM response: {e}"),
      LlmCheckSummary {
        status,
        total_ms: elapsed_ms(started),
        ..LlmCheckSummary::default()
      },
    )
  })?;
  let total_ms = elapsed_ms(started);
  let doc: Value = serde_json::from_str(&raw).map_err(|e| {
    (
      FailureKind::Assertion,
      format!("LLM response was not valid JSON: {e}"),
      LlmCheckSummary {
        status,
        total_ms,
        response_preview: clip(&raw, 500),
        ..LlmCheckSummary::default()
      },
    )
  })?;

  let (text, output_tokens, finish_reason) = extract_non_stream(config.provider_format, &doc);
  let ttft_ms = (!text.is_empty()).then_some(total_ms);
  let tokens_per_sec = if output_tokens > 0 {
    let secs = (f64::from(total_ms.max(1))) / 1000.0;
    Some(f64::from(output_tokens) / secs)
  } else {
    None
  };

  Ok(CollectedResponse {
    summary: LlmCheckSummary {
      status,
      ttft_ms,
      total_ms,
      output_tokens,
      tokens_per_sec,
      stalled: false,
      schema_valid: None,
      finish_reason,
      response_preview: String::new(),
    },
    text,
  })
}

async fn read_non_stream_body(mut resp: reqwest::Response) -> Result<String, String> {
  let mut buf = Vec::new();
  while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
    if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
      return Err(format!("response exceeded {MAX_RESPONSE_BYTES} bytes"));
    }
    buf.extend_from_slice(&chunk);
  }
  Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn compute_tps(
  output_tokens: u32,
  first_token_at: Option<Instant>,
  last_token_at: Option<Instant>,
  started: Instant,
) -> Option<f64> {
  if output_tokens == 0 {
    return None;
  }
  let window = match (first_token_at, last_token_at) {
    (Some(first), Some(last)) if last > first => last.duration_since(first),
    _ => started.elapsed(),
  };
  let secs = window.as_secs_f64().max(0.001);
  Some(f64::from(output_tokens) / secs)
}

pub(crate) fn build_request_body(config: &LlmCheckConfig, secrets: &Secrets) -> Value {
  let prompt = secrets.render(&config.prompt);
  let system = config.system.as_deref().map(|s| secrets.render(s));

  match config.provider_format {
    LlmProviderFormat::OpenaiChat => {
      let mut messages = Vec::new();
      if let Some(sys) = system {
        messages.push(json!({ "role": "system", "content": sys }));
      }
      messages.push(json!({ "role": "user", "content": prompt }));
      let mut obj = serde_json::Map::new();
      obj.insert("model".into(), Value::String(config.model.clone()));
      obj.insert("messages".into(), Value::Array(messages));
      obj.insert("stream".into(), Value::Bool(config.stream));
      if config.stream {
        obj.insert("stream_options".into(), json!({ "include_usage": true }));
      }
      if let Some(max_tokens) = config.max_tokens {
        obj.insert("max_tokens".into(), json!(max_tokens));
      }
      if let Some(temp) = config.temperature {
        obj.insert("temperature".into(), json!(temp));
      }
      Value::Object(obj)
    },
    LlmProviderFormat::AnthropicMessages => {
      let mut obj = serde_json::Map::new();
      obj.insert("model".into(), Value::String(config.model.clone()));
      obj.insert(
        "max_tokens".into(),
        json!(config.max_tokens.unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS)),
      );
      if let Some(sys) = system {
        obj.insert("system".into(), Value::String(sys));
      }
      obj.insert("messages".into(), json!([{ "role": "user", "content": prompt }]));
      obj.insert("stream".into(), Value::Bool(config.stream));
      if let Some(temp) = config.temperature {
        obj.insert("temperature".into(), json!(temp));
      }
      Value::Object(obj)
    },
    LlmProviderFormat::CustomJson => {
      if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&prompt) {
        if !config.model.is_empty() && !obj.contains_key("model") {
          obj.insert("model".into(), Value::String(config.model.clone()));
        }
        if !obj.contains_key("stream") {
          obj.insert("stream".into(), Value::Bool(config.stream));
        }
        Value::Object(obj)
      } else {
        let mut obj = serde_json::Map::new();
        if !config.model.is_empty() {
          obj.insert("model".into(), Value::String(config.model.clone()));
        }
        if let Some(sys) = system {
          obj.insert("system".into(), Value::String(sys));
        }
        obj.insert("prompt".into(), Value::String(prompt));
        obj.insert("stream".into(), Value::Bool(config.stream));
        if let Some(max_tokens) = config.max_tokens {
          obj.insert("max_tokens".into(), json!(max_tokens));
        }
        Value::Object(obj)
      }
    },
  }
}

#[derive(Default)]
struct SseEventDelta {
  text: Option<String>,
  output_tokens: Option<u32>,
  finish_reason: Option<String>,
  done: bool,
}

fn parse_sse_event(format: LlmProviderFormat, payload: &str) -> SseEventDelta {
  let Ok(doc) = serde_json::from_str::<Value>(payload) else {
    return if format == LlmProviderFormat::CustomJson {
      SseEventDelta {
        text: Some(payload.to_owned()),
        ..SseEventDelta::default()
      }
    } else {
      SseEventDelta::default()
    };
  };

  match format {
    LlmProviderFormat::OpenaiChat => parse_openai_sse(&doc),
    LlmProviderFormat::AnthropicMessages => parse_anthropic_sse(&doc),
    LlmProviderFormat::CustomJson => {
      let mut out = parse_openai_sse(&doc);
      if out.text.is_none() {
        let anthropic = parse_anthropic_sse(&doc);
        if anthropic.text.is_some() || anthropic.done || anthropic.output_tokens.is_some() {
          out = anthropic;
        }
      }
      if out.text.is_none() {
        out.text = doc
          .get("delta")
          .and_then(|d| d.get("text").or_else(|| d.get("content")).and_then(Value::as_str))
          .or_else(|| doc.get("token").and_then(Value::as_str))
          .or_else(|| doc.get("text").and_then(Value::as_str))
          .or_else(|| doc.get("content").and_then(Value::as_str))
          .or_else(|| doc.get("response").and_then(Value::as_str))
          .map(str::to_owned);
      }
      if out.finish_reason.is_none() {
        out.finish_reason = doc
          .get("finish_reason")
          .or_else(|| doc.get("stop_reason"))
          .and_then(Value::as_str)
          .map(str::to_owned);
      }
      if doc.get("done").and_then(Value::as_bool) == Some(true) {
        out.done = true;
      }
      out
    },
  }
}

fn parse_openai_sse(doc: &Value) -> SseEventDelta {
  let mut out = SseEventDelta::default();
  if let Some(choice) = doc.get("choices").and_then(Value::as_array).and_then(|c| c.first()) {
    if let Some(delta) = choice.get("delta") {
      out.text = delta
        .get("content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
          delta
            .get("reasoning_content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);
    }
    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
      out.finish_reason = Some(reason.to_owned());
    }
  }
  if let Some(tokens) = doc
    .get("usage")
    .and_then(|u| u.get("completion_tokens").or_else(|| u.get("output_tokens")))
    .and_then(Value::as_u64)
  {
    out.output_tokens = Some(u32::try_from(tokens).unwrap_or(u32::MAX));
  }
  out
}

fn parse_anthropic_sse(doc: &Value) -> SseEventDelta {
  let mut out = SseEventDelta::default();
  let event_type = doc.get("type").and_then(Value::as_str).unwrap_or("");
  match event_type {
    "content_block_delta" => {
      out.text = doc
        .get("delta")
        .and_then(|d| d.get("text"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    },
    "message_delta" => {
      out.finish_reason = doc
        .get("delta")
        .and_then(|d| d.get("stop_reason"))
        .and_then(Value::as_str)
        .map(str::to_owned);
      if let Some(tokens) = doc
        .get("usage")
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
      {
        out.output_tokens = Some(u32::try_from(tokens).unwrap_or(u32::MAX));
      }
    },
    "message_stop" => {
      out.done = true;
    },
    _ => {},
  }
  out
}

fn extract_non_stream(format: LlmProviderFormat, doc: &Value) -> (String, u32, Option<String>) {
  match format {
    LlmProviderFormat::OpenaiChat => {
      let choice = doc.get("choices").and_then(Value::as_array).and_then(|c| c.first());
      let text = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
      let reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .map(str::to_owned);
      let tokens = doc
        .get("usage")
        .and_then(|u| u.get("completion_tokens").or_else(|| u.get("output_tokens")))
        .and_then(Value::as_u64)
        .map_or_else(|| estimate_tokens(&text), |n| u32::try_from(n).unwrap_or(u32::MAX));
      (text, tokens, reason)
    },
    LlmProviderFormat::AnthropicMessages => {
      let text = doc.get("content").and_then(Value::as_array).map_or_default(|blocks| {
        blocks
          .iter()
          .filter_map(|b| b.get("text").and_then(Value::as_str))
          .collect::<Vec<_>>()
          .join("")
      });
      let reason = doc.get("stop_reason").and_then(Value::as_str).map(str::to_owned);
      let tokens = doc
        .get("usage")
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .map_or_else(|| estimate_tokens(&text), |n| u32::try_from(n).unwrap_or(u32::MAX));
      (text, tokens, reason)
    },
    LlmProviderFormat::CustomJson => {
      let text = doc
        .get("text")
        .or_else(|| doc.get("content"))
        .or_else(|| doc.get("response"))
        .and_then(Value::as_str)
        .map_or_else(|| doc.to_string(), str::to_owned);
      let reason = doc
        .get("finish_reason")
        .or_else(|| doc.get("stop_reason"))
        .and_then(Value::as_str)
        .map(str::to_owned);
      let tokens = doc
        .get("usage")
        .and_then(|u| u.get("output_tokens").or_else(|| u.get("completion_tokens")))
        .and_then(Value::as_u64)
        .map_or_else(|| estimate_tokens(&text), |n| u32::try_from(n).unwrap_or(u32::MAX));
      (text, tokens, reason)
    },
  }
}

fn estimate_tokens(text: &str) -> u32 {
  if text.is_empty() {
    0
  } else {
    u32::try_from(text.split_whitespace().count().max(1)).unwrap_or(u32::MAX)
  }
}

pub(crate) fn validate_json_schema(text: &str, schema: &Value) -> Result<(), String> {
  let instance: Value = serde_json::from_str(text.trim()).map_err(|e| format!("response is not valid JSON: {e}"))?;
  let validator = jsonschema::validator_for(schema).map_err(|e| format!("invalid JSON schema: {e}"))?;
  validator.validate(&instance).map_err(|e| e.to_string())
}

fn failed_verdict(
  duration_ms: u32,
  kind: FailureKind,
  message: &str,
  summary: LlmCheckSummary,
  secrets: &Secrets,
) -> Outcome {
  let redacted = secrets.redact(message);
  let detail = RunDetail {
    verdict: Some(Verdict {
      kind,
      summary: redacted.clone(),
      step_id: None,
      action_id: None,
      request_id: None,
      expected: None,
      received: None,
      line: None,
      observed: None,
    }),
    llm: Some(summary),
    ..RunDetail::default()
  };
  Outcome::failed(duration_ms, redacted, detail)
}

#[cfg(test)]
mod tests {
  use std::convert::Infallible;

  use axum::Router;
  use axum::body::Body;
  use axum::http::StatusCode;
  use axum::response::{IntoResponse, Response};
  use axum::routing::post;
  use ferricheck_core::check::Header;
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::{RunStatus, TlsOptions};
  use futures::stream;
  use tokio::net::TcpListener;
  use tokio::sync::mpsc;

  use super::*;
  use crate::exec::net::Proxies;
  use crate::exec::testing;

  fn rx_body(rx: mpsc::Receiver<Result<bytes::Bytes, Infallible>>) -> Body {
    Body::from_stream(stream::unfold(rx, |mut rx| async move {
      rx.recv().await.map(|item| (item, rx))
    }))
  }

  async fn openai_sse_handler() -> Response {
    let (tx, rx) = mpsc::channel::<Result<bytes::Bytes, Infallible>>(8);
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(60)).await;
      let chunks = [
        r#"data: {"choices":[{"delta":{"content":"{\"answer\":"}}]}"#,
        r#"data: {"choices":[{"delta":{"content":"\"secret-api-value-123\"}"}}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"completion_tokens":12}}"#,
        "data: [DONE]",
      ];
      for chunk in chunks {
        let _ = tx.send(Ok(bytes::Bytes::from(format!("{chunk}\n\n")))).await;
        tokio::time::sleep(Duration::from_millis(15)).await;
      }
    });
    (StatusCode::OK, [("content-type", "text/event-stream")], rx_body(rx)).into_response()
  }

  async fn anthropic_sse_handler() -> Response {
    let (tx, rx) = mpsc::channel::<Result<bytes::Bytes, Infallible>>(8);
    tokio::spawn(async move {
      let chunks = [
        r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"{\"ok\":true,"}}"#,
        r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"\"count\":42}"}}"#,
        r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":8}}"#,
        r#"data: {"type":"message_stop"}"#,
      ];
      for chunk in chunks {
        let _ = tx.send(Ok(bytes::Bytes::from(format!("{chunk}\n\n")))).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
      }
    });
    (StatusCode::OK, [("content-type", "text/event-stream")], rx_body(rx)).into_response()
  }

  async fn stalled_sse_handler() -> Response {
    let (tx, rx) = mpsc::channel::<Result<bytes::Bytes, Infallible>>(4);
    tokio::spawn(async move {
      let _ = tx
        .send(Ok(bytes::Bytes::from(
          "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
        )))
        .await;
      // Hold sender open without sending more tokens so the runner hits stream_stall_ms.
      tokio::time::sleep(Duration::from_secs(5)).await;
      drop(tx);
    });
    (StatusCode::OK, [("content-type", "text/event-stream")], rx_body(rx)).into_response()
  }

  async fn start_mock_llm() -> String {
    let app = Router::new()
      .route("/openai", post(openai_sse_handler))
      .route("/anthropic", post(anthropic_sse_handler))
      .route("/stall", post(stalled_sse_handler));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
  }

  #[tokio::test]
  async fn openai_stream_measures_ttft_validates_schema_and_redacts_secrets() {
    let base = start_mock_llm().await;
    let config = LlmCheckConfig {
      url: format!("{base}/openai"),
      provider_format: LlmProviderFormat::OpenaiChat,
      model: "gpt-4o-mini".into(),
      prompt: "Say hello".into(),
      system: Some("Return JSON".into()),
      headers: vec![Header {
        name: "Authorization".into(),
        value: "Bearer {{API_KEY}}".into(),
      }],
      stream: true,
      max_tokens: Some(64),
      temperature: Some(0.0),
      max_ttft_ms: Some(1000),
      min_tokens_per_sec: Some(5.0),
      stream_stall_ms: 2000,
      max_total_ms: Some(2000),
      json_schema: Some(json!({
        "type": "object",
        "required": ["answer"],
        "properties": { "answer": { "type": "string" } }
      })),
      must_contain: vec!["answer".into()],
      must_not_contain: vec!["ERROR".into()],
      tls: TlsOptions::default(),
    };
    let secrets = Secrets::new(vec![EnvVar {
      name: "API_KEY".into(),
      value: "secret-api-value-123".into(),
      secret: true,
    }]);
    let ctx = testing::ctx(true, Proxies::none());

    let outcome = run(&config, &secrets, Duration::from_secs(5), &ctx).await;
    assert_eq!(outcome.status, RunStatus::Passed, "error: {:?}", outcome.error);
    let summary = outcome.detail.llm.expect("llm summary");
    assert_eq!(summary.status, 200);
    assert!(
      summary.ttft_ms.is_some_and(|ttft| ttft >= 50),
      "ttft={:?}",
      summary.ttft_ms
    );
    assert_eq!(summary.output_tokens, 12);
    assert!(summary.tokens_per_sec.is_some_and(|tps| tps > 0.0));
    assert!(!summary.stalled);
    assert_eq!(summary.schema_valid, Some(true));
    assert_eq!(summary.finish_reason.as_deref(), Some("stop"));
    assert!(
      !summary.response_preview.contains("secret-api-value-123"),
      "secret leaked: {}",
      summary.response_preview
    );
    assert!(summary.response_preview.contains("<secret>API_KEY</secret>"));
  }

  #[tokio::test]
  async fn anthropic_stream_catches_json_schema_mismatch() {
    let base = start_mock_llm().await;
    let config = LlmCheckConfig {
      url: format!("{base}/anthropic"),
      provider_format: LlmProviderFormat::AnthropicMessages,
      model: "claude-sonnet-4-6".into(),
      prompt: "Return JSON".into(),
      system: None,
      headers: vec![],
      stream: true,
      max_tokens: Some(128),
      temperature: None,
      max_ttft_ms: None,
      min_tokens_per_sec: None,
      stream_stall_ms: 2000,
      max_total_ms: None,
      json_schema: Some(json!({
        "type": "object",
        "required": ["ok", "count"],
        "properties": {
          "ok": { "type": "boolean" },
          "count": { "type": "string" }
        }
      })),
      must_contain: vec![],
      must_not_contain: vec![],
      tls: TlsOptions::default(),
    };
    let ctx = testing::ctx(true, Proxies::none());
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx).await;
    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(
      outcome
        .error
        .as_deref()
        .unwrap_or("")
        .contains("JSON schema validation failed"),
      "{:?}",
      outcome.error
    );
    let summary = outcome.detail.llm.expect("llm summary");
    assert_eq!(summary.schema_valid, Some(false));
    assert_eq!(summary.output_tokens, 8);
    assert_eq!(summary.finish_reason.as_deref(), Some("end_turn"));
  }

  #[tokio::test]
  async fn detects_mid_stream_stall_and_aborts() {
    let base = start_mock_llm().await;
    let config = LlmCheckConfig {
      url: format!("{base}/stall"),
      provider_format: LlmProviderFormat::OpenaiChat,
      model: "gpt-4o-mini".into(),
      prompt: "Stream".into(),
      system: None,
      headers: vec![],
      stream: true,
      max_tokens: None,
      temperature: None,
      max_ttft_ms: None,
      min_tokens_per_sec: None,
      stream_stall_ms: 150,
      max_total_ms: None,
      json_schema: None,
      must_contain: vec![],
      must_not_contain: vec![],
      tls: TlsOptions::default(),
    };
    let ctx = testing::ctx(true, Proxies::none());
    let started = Instant::now();
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx).await;
    assert!(
      started.elapsed() < Duration::from_secs(2),
      "should abort promptly on stall"
    );
    assert_eq!(outcome.status, RunStatus::Failed);
    let summary = outcome.detail.llm.expect("llm summary");
    assert!(summary.stalled);
    assert_eq!(summary.output_tokens, 1);
    assert_eq!(
      outcome.detail.verdict.as_ref().map(|v| v.kind),
      Some(FailureKind::Timeout)
    );
  }
}
