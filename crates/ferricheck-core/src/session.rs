//! Sessions: a browser kept alive on a runner for someone elsewhere to
//! drive, through the endpoint its [`SessionKind`] names.
//!
//! The runner holds one WebSocket open to the control plane per session
//! (`/runner/v1/sessions/{job}/socket`). Beside the live view of
//! `crate::recording` it carries byte streams through `crate::mux`, one
//! for each client connected to the session's endpoint: a CDP WebSocket's
//! messages as they are, or one MCP request and its answer. Text messages
//! are JSON: a [`crate::mux::Control`], or else a recorder message. A
//! binary message starts with a tag byte: [`FRAME_TAG`] before a screencast
//! frame, [`crate::mux::DATA_TAG`] before a stream's data.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::check::Viewport;
use crate::model::SessionKind;
#[cfg(test)]
use crate::mux::encode_data;
use crate::mux::{DataKind, decode_data};

/// What the runner needs to open a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionTask {
  pub session_id: Uuid,
  pub kind: SessionKind,
  /// The page the browser opens on.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  /// Run ferridriver's recorder on the page and report its spec; only a
  /// `ferridriver` session records.
  #[serde(default)]
  pub recorder: bool,
  /// The test's title in a recorded spec.
  #[serde(default)]
  pub title: String,
  /// How a recorded spec is written: the steps alone, or a test file. A
  /// control plane from before plain scripts asks for a test file.
  #[serde(default)]
  pub style: crate::ScriptStyle,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// The emulated device's user agent, when a device was chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  /// The longest the session may run.
  pub max_seconds: u32,
  /// How long it may go with no client connected and nothing sent to it.
  pub idle_seconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SessionEnd {
  /// Someone ended it: the person recording stopped, or a client released
  /// it.
  Stopped,
  /// It reached its maximum length.
  TimeLimit,
  /// Nobody used it for its idle timeout.
  Idle,
  /// The browser could not be started or the page not opened.
  Error,
  Cancelled,
  /// The runner stopped calling in.
  RunnerLost,
  /// No runner at the location took it in time.
  NoRunner,
}

impl SessionEnd {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Stopped => "stopped",
      Self::TimeLimit => "time_limit",
      Self::Idle => "idle",
      Self::Error => "error",
      Self::Cancelled => "cancelled",
      Self::RunnerLost => "runner_lost",
      Self::NoRunner => "no_runner",
    }
  }

  /// Whether a recording kept its spec: it ran and ended on its own terms.
  #[must_use]
  pub const fn keeps_spec(self) -> bool {
    matches!(self, Self::Stopped | Self::TimeLimit | Self::Idle)
  }
}

/// How a session ended, as the runner reports it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOutcome {
  pub end: SessionEnd,
  /// The recorded test, for a session that recorded.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub spec: Option<String>,
  /// ferridriver's recorded actions, in order.
  #[serde(default)]
  pub actions: Vec<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// The first byte of a binary message holding a screencast frame; a
/// stream's data carries [`crate::mux::DATA_TAG`].
pub const FRAME_TAG: u8 = 0;

/// Streams one session carries at once.
pub const MAX_STREAMS: usize = 64;
/// The largest message a stream carries: a CDP screenshot of a long page
/// is the largest thing a client asks for.
pub const MAX_STREAM_MESSAGE: usize = 32 * 1024 * 1024;

/// The headers an MCP request carries to the session's MCP server, and its
/// answer back; anything else, credentials above all, stays on its side.
pub const MCP_REQUEST_HEADERS: &[&str] = &[
  "content-type",
  "accept",
  "mcp-session-id",
  "mcp-protocol-version",
  "last-event-id",
];
pub const MCP_RESPONSE_HEADERS: &[&str] = &["content-type", "mcp-session-id", "cache-control"];

/// A screencast frame (`crate::recording::encode_frame`'s message) as the
/// runner's socket carries it.
#[must_use]
pub fn encode_tagged_frame(viewport: Viewport, jpeg: &[u8]) -> Vec<u8> {
  let mut message = Vec::with_capacity(1 + crate::recording::FRAME_HEADER + jpeg.len());
  message.push(FRAME_TAG);
  message.extend_from_slice(&viewport.width.to_be_bytes());
  message.extend_from_slice(&viewport.height.to_be_bytes());
  message.extend_from_slice(jpeg);
  message
}

/// What a binary message on the runner's socket holds.
#[derive(Debug, PartialEq, Eq)]
pub enum Binary<'a> {
  /// A frame without its tag: what a viewer is sent.
  Frame(&'a [u8]),
  Data {
    stream: u32,
    kind: DataKind,
    payload: &'a [u8],
  },
}

/// Reads a binary message, or `None` for one with an unknown tag or too
/// short for its header.
#[must_use]
pub fn decode_binary(message: &[u8]) -> Option<Binary<'_>> {
  if let Some(rest) = message.strip_prefix(&[FRAME_TAG]) {
    return Some(Binary::Frame(rest));
  }
  let (stream, kind, payload) = decode_data(message)?;
  Some(Binary::Data { stream, kind, payload })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn binary_messages_carry_their_tag() {
    let frame = encode_tagged_frame(
      Viewport {
        width: 800,
        height: 600,
      },
      b"\xff\xd8jpeg",
    );
    let Some(Binary::Frame(untagged)) = decode_binary(&frame) else {
      panic!("a frame");
    };
    let (viewport, jpeg) = crate::recording::decode_frame(untagged).unwrap();
    assert_eq!((viewport.width, viewport.height), (800, 600));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
    let data = encode_data(7, DataKind::Text, br#"{"id":1}"#);
    assert_eq!(
      decode_binary(&data),
      Some(Binary::Data {
        stream: 7,
        kind: DataKind::Text,
        payload: br#"{"id":1}"#
      })
    );
    assert_eq!(
      decode_binary(&[crate::mux::DATA_TAG, 0, 0]),
      None,
      "too short for its header"
    );
    assert_eq!(decode_binary(&[9, 1, 2]), None, "an unknown tag");
  }
}
