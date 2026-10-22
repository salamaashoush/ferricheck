//! Recording a browser check by hand. A person drives a headless browser on
//! a runner from the web app; the runner's recorder turns what they do into
//! a spec. Three parties speak these messages:
//!
//! - the web app and the control plane, over the recording's socket:
//!   [`RecorderCommand`] up, [`RecorderUpdate`] and binary frames down;
//! - the control plane and the runner, over the runner's socket:
//!   [`RecorderCommand`] down, [`RunnerEvent`] and binary frames up;
//! - the runner and the control plane at the end, as a [`RecordingOutcome`].
//!
//! A binary message is one screencast frame: [`FRAME_HEADER`] bytes holding
//! the CSS-pixel viewport it depicts (two big-endian `u32`s, width then
//! height), then the JPEG. Input coordinates are in that viewport.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::check::Viewport;

/// Bytes before the JPEG in a frame message.
pub const FRAME_HEADER: usize = 8;

/// Joins a frame's viewport and image into one binary message.
#[must_use]
pub fn encode_frame(viewport: Viewport, jpeg: &[u8]) -> Vec<u8> {
  let mut message = Vec::with_capacity(FRAME_HEADER + jpeg.len());
  message.extend_from_slice(&viewport.width.to_be_bytes());
  message.extend_from_slice(&viewport.height.to_be_bytes());
  message.extend_from_slice(jpeg);
  message
}

/// The viewport and image of a frame message, or `None` for one too short
/// to hold a header.
#[must_use]
pub fn decode_frame(message: &[u8]) -> Option<(Viewport, &[u8])> {
  let (header, jpeg) = message.split_at_checked(FRAME_HEADER)?;
  let (width, height) = header.split_at(4);
  Some((
    Viewport {
      width: u32::from_be_bytes(width.try_into().ok()?),
      height: u32::from_be_bytes(height.try_into().ok()?),
    },
    jpeg,
  ))
}

/// What the runner needs to open a recording.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordTask {
  pub recording_id: Uuid,
  pub url: String,
  /// The test's title in the spec.
  pub title: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// The emulated device's user agent, when a device was chosen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  /// The longest the recording may run.
  pub max_seconds: u32,
  /// How long it may go without input from the person recording.
  pub idle_seconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
  #[default]
  Left,
  Right,
  Middle,
}

impl MouseButton {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Left => "left",
      Self::Right => "right",
      Self::Middle => "middle",
    }
  }
}

/// What the next click on the recorded page means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RecorderMode {
  /// Clicks and typing are recorded as actions.
  #[default]
  Recording,
  /// Paused: input reaches the page and nothing is recorded.
  None,
  AssertingVisibility,
  AssertingText,
  AssertingValue,
}

impl RecorderMode {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Recording => "recording",
      Self::None => "none",
      Self::AssertingVisibility => "assertingVisibility",
      Self::AssertingText => "assertingText",
      Self::AssertingValue => "assertingValue",
    }
  }
}

/// An assertion about the page itself rather than an element on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PageAssertion {
  Url,
  Title,
}

/// One message from the person recording, relayed to the runner. Mouse
/// coordinates are CSS pixels in the viewport of the frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderCommand {
  MouseMove {
    x: f64,
    y: f64,
  },
  /// `clickCount` is the press's place in a run of clicks: 2 for the
  /// second press of a double click.
  MouseDown {
    x: f64,
    y: f64,
    #[serde(default)]
    button: MouseButton,
    #[serde(default = "first_click", rename = "clickCount")]
    click_count: u32,
  },
  MouseUp {
    x: f64,
    y: f64,
    #[serde(default)]
    button: MouseButton,
    #[serde(default = "first_click", rename = "clickCount")]
    click_count: u32,
  },
  MouseWheel {
    x: f64,
    y: f64,
    #[serde(default, rename = "deltaX")]
    delta_x: f64,
    #[serde(default, rename = "deltaY")]
    delta_y: f64,
  },
  /// A key by its DOM `key` name (`Enter`, `Tab`, `ArrowDown`, `a`).
  KeyDown {
    key: String,
  },
  KeyUp {
    key: String,
  },
  /// Text entered at once, as an input method would, with no key events.
  InsertText {
    text: String,
  },
  Mode {
    mode: RecorderMode,
  },
  Assert {
    kind: PageAssertion,
  },
  /// End the recording and keep its spec.
  Stop,
  /// End the recording and keep nothing. Only the control plane sends it.
  Cancel,
}

const fn first_click() -> u32 {
  1
}

/// The largest coordinate or scroll delta accepted, far beyond any viewport.
const MAX_COORDINATE: f64 = 100_000.0;
const MAX_KEY: usize = 32;
/// Characters in one `insert_text`, generous for a paste.
pub const MAX_INSERT_TEXT: usize = 10_000;

impl RecorderCommand {
  /// Moves the pointer and nothing else, so dropping one when the relay is
  /// busy loses no input: the next move or press puts the pointer anywhere.
  #[must_use]
  pub const fn is_pointer_move(&self) -> bool {
    matches!(self, Self::MouseMove { .. })
  }

  /// Refuses what a person in the web app cannot send: coordinates that are
  /// not numbers or are absurdly large, empty or long key names, oversized
  /// text, and [`RecorderCommand::Cancel`], which is the control plane's.
  pub fn validate(&self) -> Result<(), String> {
    let coordinate = |value: f64| value.is_finite() && value.abs() <= MAX_COORDINATE;
    let ok = match self {
      Self::MouseMove { x, y } => coordinate(*x) && coordinate(*y),
      Self::MouseDown { x, y, click_count, .. } | Self::MouseUp { x, y, click_count, .. } => {
        coordinate(*x) && coordinate(*y) && (1..=3).contains(click_count)
      },
      Self::MouseWheel { x, y, delta_x, delta_y } => {
        coordinate(*x) && coordinate(*y) && coordinate(*delta_x) && coordinate(*delta_y)
      },
      Self::KeyDown { key } | Self::KeyUp { key } => !key.is_empty() && key.chars().count() <= MAX_KEY,
      Self::InsertText { text } => !text.is_empty() && text.chars().count() <= MAX_INSERT_TEXT,
      Self::Mode { .. } | Self::Assert { .. } | Self::Stop => true,
      Self::Cancel => return Err("a recording is cancelled through the API, not the socket".to_owned()),
    };
    if ok {
      Ok(())
    } else {
      Err(format!("refused a malformed {} message", self.name()))
    }
  }

  const fn name(&self) -> &'static str {
    match self {
      Self::MouseMove { .. } => "mouse_move",
      Self::MouseDown { .. } => "mouse_down",
      Self::MouseUp { .. } => "mouse_up",
      Self::MouseWheel { .. } => "mouse_wheel",
      Self::KeyDown { .. } => "key_down",
      Self::KeyUp { .. } => "key_up",
      Self::InsertText { .. } => "insert_text",
      Self::Mode { .. } => "mode",
      Self::Assert { .. } => "assert",
      Self::Stop => "stop",
      Self::Cancel => "cancel",
    }
  }
}

/// One action the recorder turned into code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordedStep {
  /// ferridriver's description of the action: `type` (`navigate`, `click`,
  /// `fill`, `press`, `assertText`, ...) and its fields.
  #[cfg_attr(feature = "openapi", schema(value_type = Object))]
  pub action: serde_json::Value,
  /// The statement that reproduces it.
  pub code: String,
}

impl RecordedStep {
  /// Appends `step` to `steps`, in place of the last one when it supersedes
  /// it (a click that turned into a double click).
  pub fn push(steps: &mut Vec<Self>, step: Self, replaces_previous: bool) {
    if replaces_previous {
      steps.pop();
    }
    steps.push(step);
  }
}

/// What the runner sends up its socket, beside frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerEvent {
  /// Every step so far: the first message on each connection, so a relay
  /// that is new to the recording (the runner reconnected elsewhere) starts
  /// with the whole list.
  Steps {
    steps: Vec<RecordedStep>,
    mode: RecorderMode,
  },
  Recorded {
    step: RecordedStep,
    #[serde(default, rename = "replacesPrevious")]
    replaces_previous: bool,
  },
  Mode {
    mode: RecorderMode,
  },
  /// A command the browser could not carry out.
  Notice {
    message: String,
  },
}

/// What the person recording receives, beside frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderUpdate {
  /// No runner is connected yet, or its connection dropped and it has not
  /// come back.
  Waiting,
  /// Every step so far, replacing what the client holds.
  Steps {
    steps: Vec<RecordedStep>,
    mode: RecorderMode,
  },
  Recorded {
    step: RecordedStep,
    #[serde(default, rename = "replacesPrevious")]
    replaces_previous: bool,
  },
  Mode {
    mode: RecorderMode,
  },
  Notice {
    message: String,
  },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum RecordingEnd {
  /// The person stopped it.
  Stopped,
  /// It reached its maximum length.
  TimeLimit,
  /// Nobody sent input for its idle timeout.
  Idle,
  /// The browser could not be started or the page not opened.
  Error,
  Cancelled,
  /// The runner stopped calling in.
  RunnerLost,
  /// No runner at the location took it.
  NoRunner,
}

impl RecordingEnd {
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

  /// Whether the recording kept a spec: it ran and ended on its own terms.
  #[must_use]
  pub const fn keeps_spec(self) -> bool {
    matches!(self, Self::Stopped | Self::TimeLimit | Self::Idle)
  }
}

/// How a recording ended, as the runner reports it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingOutcome {
  pub end: RecordingEnd,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub spec: Option<String>,
  /// ferridriver's actions, in order.
  #[serde(default)]
  pub actions: Vec<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[cfg(feature = "websocket")]
/// Opens a WebSocket with `request`, which carries the URL and any
/// credentials; the handshake headers are added here.
pub async fn websocket(
  request: reqwest::RequestBuilder,
) -> anyhow::Result<tokio_tungstenite::WebSocketStream<reqwest::Upgraded>> {
  use reqwest::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE};
  use tokio_tungstenite::tungstenite::handshake::{client::generate_key, derive_accept_key};
  let key = generate_key();
  let response = request
    .header(CONNECTION, "Upgrade")
    .header(UPGRADE, "websocket")
    .header(SEC_WEBSOCKET_VERSION, "13")
    .header(SEC_WEBSOCKET_KEY, &key)
    .send()
    .await?;
  if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    anyhow::bail!(
      "expected a WebSocket, got {status}: {}",
      body.chars().take(300).collect::<String>()
    );
  }
  let accepted = response
    .headers()
    .get(SEC_WEBSOCKET_ACCEPT)
    .is_some_and(|accept| accept.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes());
  if !accepted {
    anyhow::bail!("the WebSocket handshake answered with the wrong accept key");
  }
  let upgraded = response.upgrade().await?;
  Ok(
    tokio_tungstenite::WebSocketStream::from_raw_socket(
      upgraded,
      tokio_tungstenite::tungstenite::protocol::Role::Client,
      None,
    )
    .await,
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn frames_carry_their_viewport() {
    let message = encode_frame(
      Viewport {
        width: 1280,
        height: 720,
      },
      b"\xff\xd8jpeg",
    );
    let (viewport, jpeg) = decode_frame(&message).unwrap();
    assert_eq!((viewport.width, viewport.height), (1280, 720));
    assert_eq!(jpeg, b"\xff\xd8jpeg");
    assert!(decode_frame(&message[..5]).is_none());
  }

  #[test]
  fn commands_use_the_wire_shape_the_web_app_sends() {
    let down: RecorderCommand = serde_json::from_value(serde_json::json!({
      "type": "mouse_down", "x": 10.5, "y": 20,
    }))
    .unwrap();
    assert_eq!(
      down,
      RecorderCommand::MouseDown {
        x: 10.5,
        y: 20.0,
        button: MouseButton::Left,
        click_count: 1
      }
    );
    let mode: RecorderCommand =
      serde_json::from_value(serde_json::json!({ "type": "mode", "mode": "assertingText" })).unwrap();
    assert_eq!(
      mode,
      RecorderCommand::Mode {
        mode: RecorderMode::AssertingText
      }
    );
    let stop: RecorderCommand = serde_json::from_value(serde_json::json!({ "type": "stop" })).unwrap();
    assert_eq!(stop, RecorderCommand::Stop);
    assert!(serde_json::from_value::<RecorderCommand>(serde_json::json!({ "type": "eval", "code": "1" })).is_err());
  }

  #[test]
  fn validation_refuses_what_a_person_cannot_send() {
    let ok = |command: RecorderCommand| command.validate().is_ok();
    assert!(ok(RecorderCommand::MouseMove { x: 1.0, y: 2.0 }));
    assert!(!ok(RecorderCommand::MouseMove { x: f64::NAN, y: 2.0 }));
    assert!(!ok(RecorderCommand::MouseMove { x: 1e9, y: 2.0 }));
    assert!(!ok(RecorderCommand::MouseDown {
      x: 1.0,
      y: 1.0,
      button: MouseButton::Left,
      click_count: 0
    }));
    assert!(ok(RecorderCommand::KeyDown { key: "Enter".into() }));
    assert!(!ok(RecorderCommand::KeyDown { key: String::new() }));
    assert!(!ok(RecorderCommand::KeyDown { key: "x".repeat(40) }));
    assert!(!ok(RecorderCommand::InsertText {
      text: "x".repeat(MAX_INSERT_TEXT + 1)
    }));
    assert!(!ok(RecorderCommand::Cancel));
  }

  #[test]
  fn a_superseding_step_replaces_the_last() {
    let step = |code: &str| RecordedStep {
      action: serde_json::json!({ "type": "click" }),
      code: code.to_owned(),
    };
    let mut steps = vec![step("goto")];
    RecordedStep::push(&mut steps, step("click"), false);
    RecordedStep::push(&mut steps, step("dblclick"), true);
    let codes: Vec<&str> = steps.iter().map(|s| s.code.as_str()).collect();
    assert_eq!(codes, ["goto", "dblclick"]);
  }
}
