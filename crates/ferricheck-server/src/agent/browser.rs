//! The run's browser: an ordinary `mcp` session, so its live view,
//! takeover, recording and replay work as for any session, driven through
//! the session's ferridriver MCP endpoint in-process.

use http::Method;
use serde_json::{Value, json};
use uuid::Uuid;

use super::inproc::{Inproc, ToolResult};

/// A client of one session's ferridriver MCP server. Its MCP session is
/// kept in memory: one lost with a replica is started again.
pub struct Browser {
  path: String,
  mcp_session: Option<String>,
  next: u64,
}

impl Browser {
  #[must_use]
  pub fn new(org: &str, project: &str, session: Uuid) -> Self {
    Self {
      path: format!("/api/v1/orgs/{org}/projects/{project}/sessions/{session}/mcp"),
      mcp_session: None,
      next: 0,
    }
  }

  async fn post(&mut self, inproc: &Inproc, body: &Value) -> anyhow::Result<super::inproc::Answer> {
    let mut headers = vec![("accept", "application/json, text/event-stream")];
    let session = self.mcp_session.clone();
    if let Some(session) = &session {
      headers.push(("mcp-session-id", session.as_str()));
    }
    let answer = inproc.call(Method::POST, &self.path, Some(body), &headers).await?;
    if let Some(session) = answer.headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
      self.mcp_session = Some(session.to_owned());
    }
    Ok(answer)
  }

  async fn initialize(&mut self, inproc: &Inproc) -> anyhow::Result<()> {
    self.mcp_session = None;
    let answer = self
      .post(
        inproc,
        &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
          "protocolVersion": "2025-06-18", "capabilities": {},
          "clientInfo": { "name": "ferricheck-agent", "version": env!("CARGO_PKG_VERSION") } } }),
      )
      .await?;
    if !answer.status.is_success() {
      anyhow::bail!("the browser did not answer: {}", answer.error());
    }
    self
      .post(
        inproc,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
      )
      .await?;
    Ok(())
  }

  /// Calls one of ferridriver's tools on the session's browser.
  pub async fn tool(&mut self, inproc: &Inproc, name: &str, arguments: Value) -> anyhow::Result<ToolResult> {
    for attempt in 0..2 {
      if self.mcp_session.is_none() {
        self.initialize(inproc).await?;
      }
      self.next += 1;
      let answer = self
        .post(
          inproc,
          &json!({ "jsonrpc": "2.0", "id": self.next, "method": "tools/call",
                   "params": { "name": name, "arguments": arguments } }),
        )
        .await?;
      // A server that restarted forgot the session; one more try starts one.
      let forgotten = answer.status == http::StatusCode::NOT_FOUND
        || answer.body["error"]["message"]
          .as_str()
          .is_some_and(|message| message.to_ascii_lowercase().contains("session"));
      if forgotten && attempt == 0 && answer.status != http::StatusCode::GONE {
        self.mcp_session = None;
        continue;
      }
      return ToolResult::of(&answer);
    }
    Ok(ToolResult::error("the browser did not answer"))
  }
}
