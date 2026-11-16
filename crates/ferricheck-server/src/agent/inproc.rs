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

/// What a tool answered: its text for the model, and whether it failed.
#[derive(Debug, Clone, Default)]
pub struct ToolResult {
  pub text: String,
  pub structured: Option<Value>,
  pub is_error: bool,
}

impl ToolResult {
  #[must_use]
  pub fn error(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
      structured: None,
      is_error: true,
    }
  }

  #[must_use]
  pub fn ok(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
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
    let text = result["content"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|block| match block["type"].as_str() {
        Some("text") => block["text"].as_str().map(str::to_owned),
        Some("resource_link") => block["uri"].as_str().map(|uri| format!("[link] {uri}")),
        _ => None,
      })
      .collect::<Vec<_>>()
      .join("\n");
    Ok(Self {
      text,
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
    assert_eq!(result.structured, Some(json!({ "id": "x" })));
    let refused = Answer {
      status: StatusCode::FORBIDDEN,
      body: json!({ "error": { "code": "forbidden", "message": "no" } }),
      headers: http::HeaderMap::new(),
    };
    let result = ToolResult::of(&refused).unwrap();
    assert!(result.is_error);
    assert_eq!(result.text, "no");
  }
}
