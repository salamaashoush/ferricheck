//! The agent calls the product as a client of it would, in this process:
//! the API's routes, the MCP server's tools at `/mcp/{org}/{project}`, and
//! the session's ferridriver MCP server through its endpoint, each request
//! carrying the run's key as an extension the network cannot set.

use axum::body::Body;
use http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::auth::AgentKey;

/// The MCP revision the in-process calls name. The endpoint keeps no
/// session, so a tool call needs no handshake before it.
const PROTOCOL: &str = "2025-06-18";
/// Maximum inline images retained from a single tool result (e.g. `browser_screenshot`).
const MAX_TOOL_IMAGES: usize = 2;
/// Maximum decoded size per inline image (4 MiB); base64 expands ~4/3x.
const MAX_IMAGE_DECODED_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMAGE_BASE64_BYTES: usize = MAX_IMAGE_DECODED_BYTES * 4 / 3 + 4;

#[derive(Clone)]
pub struct Inproc {
  app: axum::Router,
  key: Uuid,
}

/// An answer from a route.
#[derive(Debug, Clone)]
pub struct Answer {
  pub status: StatusCode,
  pub body: Value,
  pub headers: http::HeaderMap,
}

impl Answer {
  /// The API's own words for a refusal.
  #[must_use]
  pub fn error(&self) -> String {
    match (&self.body["error"]["message"], &self.body) {
      (serde_json::Value::String(message), _) => message.clone(),
      (_, serde_json::Value::String(text)) if !text.trim().is_empty() => {
        format!(
          "the API answered {}: {}",
          self.status,
          ferricheck_core::text::clip(text, 500)
        )
      },
      _ => format!("the API answered {}", self.status),
    }
  }
}

impl Inproc {
  #[must_use]
  pub const fn new(app: axum::Router, key: Uuid) -> Self {
    Self { app, key }
  }

  /// One request to the API as the run's key.
  pub async fn call(
    &self,
    method: Method,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
  ) -> anyhow::Result<Answer> {
    let mut request = Request::builder()
      .method(method)
      .uri(path)
      .header(
        header::USER_AGENT,
        concat!("ferricheck-agent/", env!("CARGO_PKG_VERSION")),
      )
      // The MCP transport wants one; the API never reads it.
      .header(header::HOST, "localhost")
      .extension(AgentKey(self.key));
    for (name, value) in headers {
      request = request.header(*name, *value);
    }
    let body = match body {
      Some(body) => {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
      },
      None => Body::empty(),
    };
    let response = self.app.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
      Value::Null
    } else if headers
      .get(header::CONTENT_TYPE)
      .and_then(|value| value.to_str().ok())
      .is_some_and(|kind| kind.starts_with("text/event-stream"))
    {
      event_stream_answer(&String::from_utf8_lossy(&bytes)).unwrap_or(Value::Null)
    } else {
      serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok(Answer { status, body, headers })
  }

  /// Calls one of ferricheck's MCP tools in the project's endpoint, as the
  /// MCP server serves it to any client.
  pub async fn tool(&self, org: &str, project: &str, name: &str, arguments: &Value) -> anyhow::Result<ToolResult> {
    let answer = self
      .call(
        Method::POST,
        &format!("/mcp/{org}/{project}"),
        Some(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": { "name": name, "arguments": arguments } })),
        &[
          ("accept", "application/json, text/event-stream"),
          ("mcp-protocol-version", PROTOCOL),
        ],
      )
      .await?;
    ToolResult::of(&answer)
  }
}

/// What a tool answered: its text (and any inline images) for the model,
/// and whether it failed.
#[derive(Debug, Clone, Default)]
pub struct ToolResult {
  pub text: String,
  /// Inline base64-encoded images as `(media_type, base64_data)`.
  pub images: Vec<(String, String)>,
  pub structured: Option<Value>,
  pub is_error: bool,
}

impl ToolResult {
  #[must_use]
  pub fn error(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
      images: Vec::new(),
      structured: None,
      is_error: true,
    }
  }

  #[must_use]
  pub fn ok(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
      images: Vec::new(),
      structured: None,
      is_error: false,
    }
  }

  /// A JSON-RPC answer to `tools/call`.
  pub fn of(answer: &Answer) -> anyhow::Result<Self> {
    if !answer.status.is_success() {
      return Ok(Self::error(answer.error()));
    }
    if let Some(error) = answer.body.get("error") {
      return Ok(Self::error(
        error["message"].as_str().unwrap_or("the tool call failed").to_owned(),
      ));
    }
    let result = &answer.body["result"];
    if result.is_null() {
      anyhow::bail!("the MCP server sent no result");
    }
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
      match block["type"].as_str() {
        Some("text") => {
          if let Some(text) = block["text"].as_str() {
            texts.push(text.to_owned());
          }
        },
        Some("resource_link") => {
          if let Some(uri) = block["uri"].as_str() {
            texts.push(format!("[link] {uri}"));
          }
        },
        Some("image") => {
          let mime = block["mimeType"].as_str().unwrap_or("image/png");
          if let Some(data) = block["data"].as_str().filter(|d| !d.is_empty())
            && mime.to_ascii_lowercase().starts_with("image/")
          {
            if data.len() > MAX_IMAGE_BASE64_BYTES {
              texts.push("[image omitted: exceeds 4 MiB limit]".to_owned());
            } else if images.len() < MAX_TOOL_IMAGES {
              images.push((mime.to_owned(), data.to_owned()));
            }
          }
        },
        _ => {},
      }
    }
    Ok(Self {
      text: texts.join("\n"),
      images,
      structured: result.get("structuredContent").cloned(),
      is_error: result["isError"].as_bool().unwrap_or(false),
    })
  }
}

/// The JSON-RPC answer an event stream carried: the last `data:` that
/// parses as a response.
#[must_use]
pub fn event_stream_answer(text: &str) -> Option<Value> {
  text
    .split("\n\n")
    .filter_map(|event| {
      let data: String = event
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n");
      serde_json::from_str::<Value>(&data).ok()
    })
    .filter(|value| value.get("result").is_some() || value.get("error").is_some())
    .last()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_event_stream_answers_with_its_response() {
    let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
                  event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[]}}\n\n";
    let answer = event_stream_answer(stream).unwrap();
    assert_eq!(answer["id"], 1);
    assert!(event_stream_answer("data: nothing\n\n").is_none());
  }

  #[test]
  fn tool_results_keep_text_links_and_failure() {
    let answer = Answer {
      status: StatusCode::OK,
      body: json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [{ "type": "text", "text": "done" },
                    { "type": "resource_link", "uri": "https://example.com/trace.zip", "name": "trace.zip" },
                    { "type": "image", "data": "AAAA", "mimeType": "image/png" }],
        "structuredContent": { "id": "x" }, "isError": false } }),
      headers: http::HeaderMap::new(),
    };
    let result = ToolResult::of(&answer).unwrap();
    assert_eq!(result.text, "done\n[link] https://example.com/trace.zip");
    assert_eq!(result.images, vec![("image/png".to_owned(), "AAAA".to_owned())]);
    assert_eq!(result.structured, Some(json!({ "id": "x" })));
    let refused = Answer {
      status: StatusCode::FORBIDDEN,
      body: json!({ "error": { "code": "forbidden", "message": "no" } }),
      headers: http::HeaderMap::new(),
    };
    let result = ToolResult::of(&refused).unwrap();
    assert!(result.is_error);
    assert_eq!(result.text, "no");
    assert_eq!(result.images, Vec::new());
  }

  #[test]
  fn tool_results_cap_inline_image_count_and_size() {
    let oversized = "A".repeat(MAX_IMAGE_BASE64_BYTES + 16);
    let answer = Answer {
      status: StatusCode::OK,
      body: json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [
          { "type": "image", "data": "IMG1", "mimeType": "image/png" },
          { "type": "image", "data": "IMG2", "mimeType": "image/jpeg" },
          { "type": "image", "data": "IMG3", "mimeType": "image/webp" },
          { "type": "image", "data": oversized, "mimeType": "image/png" },
          { "type": "image", "data": "ZIP", "mimeType": "application/zip" }
        ],
        "isError": false
      }}),
      headers: http::HeaderMap::new(),
    };
    let result = ToolResult::of(&answer).unwrap();
    assert_eq!(
      result.images,
      vec![
        ("image/png".to_owned(), "IMG1".to_owned()),
        ("image/jpeg".to_owned(), "IMG2".to_owned()),
      ]
    );
    assert!(result.text.contains("exceeds 4 MiB limit"), "{}", result.text);
  }
}
