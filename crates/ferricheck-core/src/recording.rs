//! Watching and driving a session's browser, and recording a browser check
//! by hand on it. A person drives a headless browser on a runner from the
//! web app; with the recorder on, ferridriver turns what they do into a
//! spec. Two pairs of parties speak these messages:
//!
//! - the web app and the control plane, over the session's socket:
//!   [`RecorderCommand`] up, [`RecorderUpdate`] and binary frames down;
//! - the control plane and the runner, over the runner's socket:
//!   [`RecorderCommand`] down, [`RunnerEvent`] and frames up, beside the
//!   byte streams of `crate::session`.
//!
//! A frame is one screencast image: [`FRAME_HEADER`] bytes holding the
//! CSS-pixel viewport it depicts (two big-endian `u32`s, width then
//! height), then the JPEG. Input coordinates are in that viewport.

use serde::{Deserialize, Serialize};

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
  /// The session's hard limit moved. Only the control plane sends it.
  Extend {
    #[serde(rename = "maxSeconds")]
    max_seconds: u32,
  },
  /// Read the browser's storage state for `request`. Only the control
  /// plane sends it.
  SaveState {
    request: uuid::Uuid,
  },
  /// Type the job's value `name` into the focused element of the page the
  /// live view shows, for `request`, if that page is on `host`. Only the
  /// control plane sends it; the value never leaves the runner.
  FillSecret {
    request: uuid::Uuid,
    name: String,
    host: String,
  },
  /// How large the live view is shown, in device pixels: from a viewer, the
  /// screen it draws frames on (0 by 0 when it shows none); to the runner,
  /// the largest any viewer shows, 0 by 0 when nobody watches.
  View {
    width: u32,
    height: u32,
  },
  /// Show this tab (`PageTab::id`) in the live view, and drive it.
  SelectPage {
    page: String,
  },
  /// Choose the option at `index` of the select the live view last offered
  /// (`RecorderUpdate::Picker`).
  Pick {
    index: u32,
  },
  /// Keep the value typed in the recorded step at `step` out of the spec,
  /// read from `process.env.<name>` instead, as every later step typing
  /// the same value: for a secret field the recorder did not recognize.
  TreatAsSecret {
    step: u32,
    name: String,
  },
}

/// A dropdown the person pressed on in the live view. The browser draws its
/// list apart from the page, where no screencast sees it, so the viewer
/// offers the options instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Picker {
  pub options: Vec<PickerOption>,
  /// Where the select is on the page, in the frames' CSS pixels.
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PickerOption {
  pub label: String,
  pub selected: bool,
  pub disabled: bool,
}

/// One of the browser's tabs, as the live view lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageTab {
  /// The browser's id for the tab.
  pub id: String,
  pub title: String,
  pub url: String,
}

/// The browser's tabs in the order they opened, and the one the live view
/// shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageList {
  pub pages: Vec<PageTab>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub watched: Option<String>,
}

/// The largest live view a viewer may report, beyond any screen.
pub const MAX_VIEW: u32 = 16_384;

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
      Self::Mode { .. } | Self::Assert { .. } | Self::Stop | Self::Pick { .. } => true,
      Self::View { width, height } => *width <= MAX_VIEW && *height <= MAX_VIEW,
      Self::SelectPage { page } => !page.is_empty() && page.len() <= MAX_KEY * 4,
      Self::TreatAsSecret { name, .. } => is_secret_name(name),
      Self::Cancel => return Err("a recording is cancelled through the API, not the socket".to_owned()),
      Self::Extend { .. } | Self::SaveState { .. } | Self::FillSecret { .. } => {
        return Err(format!("{} is asked for through the API, not the socket", self.name()));
      },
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
      Self::Extend { .. } => "extend",
      Self::SaveState { .. } => "save_state",
      Self::FillSecret { .. } => "fill_secret",
      Self::View { .. } => "view",
      Self::SelectPage { .. } => "select_page",
      Self::Pick { .. } => "pick",
      Self::TreatAsSecret { .. } => "treat_as_secret",
    }
  }
}

/// The longest name a secret typed into a recording may take.
pub const MAX_SECRET_NAME: usize = 64;

/// Whether `name` can name a secret a recording kept out of its spec, as
/// `process.env.<name>`: upper-case ASCII letters, digits and underscores,
/// not starting with a digit.
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
  name.len() <= MAX_SECRET_NAME
    && name
      .bytes()
      .next()
      .is_some_and(|first| first.is_ascii_uppercase() || first == b'_')
    && name
      .bytes()
      .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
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
  /// it (a click that turned into a double click), or of the one at
  /// `replaces_index` when the recorder rewrote an earlier step (a value
  /// made a secret, a popup announced late).
  pub fn push(steps: &mut Vec<Self>, step: Self, replaces_previous: bool, replaces_index: Option<u32>) {
    if let Some(earlier) = replaces_index.and_then(|index| steps.get_mut(usize::try_from(index).ok()?)) {
      *earlier = step;
      return;
    }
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
    #[serde(default, rename = "replacesIndex", skip_serializing_if = "Option::is_none")]
    replaces_index: Option<u32>,
  },
  Mode {
    mode: RecorderMode,
  },
  /// A command the browser could not carry out.
  Notice {
    message: String,
  },
  /// The tabs, whenever they or the one shown change, and first on every
  /// connection.
  Pages(PageList),
  /// The person pressed on a dropdown, whose options the viewer offers.
  Picker(Picker),
  /// When the session ends by itself unless something happens: idle in
  /// `idle_ms` (none while a client keeps it busy), at its limit in
  /// `limit_ms`. Sent when it starts and whenever either moves.
  Deadlines {
    #[serde(default, rename = "idleMs", skip_serializing_if = "Option::is_none")]
    idle_ms: Option<u64>,
    #[serde(rename = "limitMs")]
    limit_ms: u64,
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
    #[serde(default, rename = "replacesIndex", skip_serializing_if = "Option::is_none")]
    replaces_index: Option<u32>,
  },
  Mode {
    mode: RecorderMode,
  },
  Notice {
    message: String,
  },
  /// The browser's tabs and the one shown, first and whenever they change.
  Pages(PageList),
  /// The person in control pressed on a dropdown: offer its options.
  Picker(Picker),
}

/// The server answered a WebSocket handshake with something else.
#[cfg(feature = "websocket")]
#[derive(Debug, thiserror::Error)]
#[error("expected a WebSocket, got {status}: {body}")]
pub struct Refused {
  pub status: u16,
  pub body: String,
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
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    return Err(
      Refused {
        status,
        body: body.chars().take(300).collect(),
      }
      .into(),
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
    RecordedStep::push(&mut steps, step("click"), false, None);
    RecordedStep::push(&mut steps, step("dblclick"), true, None);
    let codes: Vec<&str> = steps.iter().map(|s| s.code.as_str()).collect();
    assert_eq!(codes, ["goto", "dblclick"]);
    RecordedStep::push(&mut steps, step("fill(process.env.PASSWORD)"), false, Some(0));
    RecordedStep::push(&mut steps, step("press"), false, Some(9));
    let codes: Vec<&str> = steps.iter().map(|s| s.code.as_str()).collect();
    assert_eq!(
      codes,
      ["fill(process.env.PASSWORD)", "dblclick", "press"],
      "a rewritten step takes its place; one past the end is appended"
    );
  }

  #[test]
  fn a_secret_s_name_is_one_process_env_reads() {
    for name in ["PASSWORD", "_2FA_CODE", "CARD_NUMBER_2"] {
      assert!(is_secret_name(name), "{name}");
    }
    for name in [
      "",
      "password",
      "2FA",
      "CARD-NUMBER",
      "PASS WORD",
      &"A".repeat(MAX_SECRET_NAME + 1),
    ] {
      assert!(!is_secret_name(name), "{name}");
    }
    let treat = |name: &str| {
      RecorderCommand::TreatAsSecret {
        step: 1,
        name: name.to_owned(),
      }
      .validate()
    };
    assert!(treat("PASSWORD").is_ok());
    assert!(treat("process.env.X").is_err());
  }
}
