//! An MCP tool as the docs and `ferricheck skills` describe it. The control
//! plane makes these from its tools (`ferricheck-server reference mcp`),
//! and the CLI, which does not link the control plane, reads the copy the
//! docs are rendered from.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDoc {
  pub name: String,
  pub description: Option<String>,
  pub read_only: bool,
  pub destructive: bool,
  pub idempotent: bool,
  pub input_schema: Value,
  pub output_schema: Option<Value>,
  /// The API operation the tool calls, as `METHOD /path`.
  pub route: Option<String>,
  /// The scope an API key or agent needs for it; none when any may call it.
  pub scope: Option<String>,
}
