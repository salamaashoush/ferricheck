//! The live view of a Firefox or `WebKit` session, through the session's own
//! ferridriver MCP server: neither browser serves the `DevTools` Protocol
//! the Chromium live view watches with, and the server is what launched
//! the browser. It screenshots the page the agent's default session shows
//! while someone watches or a replay is kept, and plays the person's input
//! there with `run_script`, the input bound as arguments rather than
//! written into the script.

use std::time::Duration;

use base64::Engine as _;
use ferricheck_core::Viewport;
use ferricheck_core::recording::{PageList, RecorderCommand};
use ferricheck_core::session::encode_tagged_frame;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::cdp::{Input, Request};
use super::evidence::FrameTap;

/// How often the page is screenshot while it is watched.
const FRAME_INTERVAL: Duration = Duration::from_millis(400);
/// How long one call to the server may take; a screenshot or a script that
/// takes longer is given up and the next tried.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// Calls failing in a row, the server unreachable, before the browser is
/// taken to be gone.
const GONE_AFTER: u32 = 10;
const QUALITY: u8 = 60;

/// The person's input as a script plays it: the kind and its arguments.
const INPUT_SCRIPT: &str = "const [kind, a] = args;
if (kind === 'down' || kind === 'up' || kind === 'move' || kind === 'wheel') await page.mouse.move(a.x, a.y);
if (kind === 'down') await page.mouse.down({ button: a.button, clickCount: a.clickCount });
if (kind === 'up') await page.mouse.up({ button: a.button, clickCount: a.clickCount });
if (kind === 'wheel') await page.mouse.wheel(a.dx, a.dy);
if (kind === 'keydown') await page.keyboard.down(a.key);
if (kind === 'keyup') await page.keyboard.up(a.key);
if (kind === 'text') await page.keyboard.insertText(a.text);";

/// An MCP client of the session's server over its streamable HTTP
/// transport.
struct Client {
  http: reqwest::Client,
  url: String,
  token: String,
  session: Option<String>,
  next: u64,
}

impl Client {
  async fn post(&mut self, body: &Value) -> anyhow::Result<Option<Value>> {
    let mut request = self
      .http
      .post(&self.url)
      .bearer_auth(&self.token)
      .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
      .json(body);
    if let Some(session) = &self.session {
      request = request.header("mcp-session-id", session);
    }
    let response = tokio::time::timeout(CALL_TIMEOUT, request.send())
      .await
      .map_err(|_| anyhow::anyhow!("the MCP server did not answer in time"))??;
    if let Some(session) = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
      self.session = Some(session.to_owned());
    }
    let status = response.status();
    let text = tokio::time::timeout(CALL_TIMEOUT, response.text())
      .await
      .map_err(|_| anyhow::anyhow!("the MCP server did not finish its answer in time"))??;
    if !status.is_success() {
      anyhow::bail!(
        "the MCP server answered {status}: {}",
        text.chars().take(200).collect::<String>()
      );
    }
    Ok(answer(&text))
  }

  async fn initialize(&mut self) -> anyhow::Result<()> {
    self
      .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "ferricheck-live-view", "version": env!("CARGO_PKG_VERSION") } } }))
      .await?;
    self
      .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
      .await?;
    Ok(())
  }

  async fn call(&mut self, tool: &str, arguments: Value) -> anyhow::Result<Value> {
    if self.session.is_none() {
      self.initialize().await?;
    }
    self.next += 1;
    let id = self.next;
    let answer = self
      .post(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                     "params": { "name": tool, "arguments": arguments } }))
      .await?
      .ok_or_else(|| anyhow::anyhow!("the MCP server sent no answer to {tool}"))?;
    if let Some(error) = answer.get("error") {
      // A server that restarted forgot the session; the next call starts one.
      self.session = None;
      anyhow::bail!("{tool}: {}", error["message"].as_str().unwrap_or("failed"));
    }
    let result = answer["result"].clone();
    if result["isError"].as_bool() == Some(true) {
      anyhow::bail!("{tool}: {}", result["content"][0]["text"].as_str().unwrap_or("failed"));
    }
    Ok(result)
  }

  /// The page as a JPEG.
  async fn screenshot(&mut self) -> anyhow::Result<Vec<u8>> {
    let result = self
      .call("screenshot", json!({ "format": "jpeg", "quality": QUALITY }))
      .await?;
    let data = result["content"]
      .as_array()
      .and_then(|content| content.iter().find(|block| block["type"] == "image"))
      .and_then(|block| block["data"].as_str())
      .ok_or_else(|| anyhow::anyhow!("the screenshot came back without an image"))?;
    Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
  }
}

/// The JSON-RPC answer in a response: the body itself, or the last `data:`
/// line of an event stream that holds one.
fn answer(text: &str) -> Option<Value> {
  let trimmed = text.trim();
  if trimmed.starts_with('{') {
    return serde_json::from_str(trimmed).ok();
  }
  trimmed
    .lines()
    .filter_map(|line| line.strip_prefix("data:"))
    .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    .rfind(|value| value.get("result").is_some() || value.get("error").is_some())
}

/// A JPEG's size in pixels, from its start-of-frame segment.
fn jpeg_size(jpeg: &[u8]) -> Option<Viewport> {
  let mut at = 2;
  while at + 9 < jpeg.len() {
    if jpeg[at] != 0xFF {
      return None;
    }
    let marker = jpeg[at + 1];
    let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
    if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
      let height = u32::from(u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]));
      let width = u32::from(u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]));
      return Some(Viewport { width, height });
    }
    at += 2 + length;
  }
  None
}

/// What one input command becomes, or none for one the page takes no part
/// in. A pointer moving with no button held is not sent: every move would
/// be a script, and only a drag needs them.
fn input_of(command: &RecorderCommand, held: &mut bool) -> Option<Value> {
  let (kind, details) = match command {
    RecorderCommand::MouseMove { x, y } if *held => ("move", json!({ "x": x, "y": y })),
    RecorderCommand::MouseDown {
      x,
      y,
      button,
      click_count,
    } => {
      *held = true;
      (
        "down",
        json!({ "x": x, "y": y, "button": button.as_str(), "clickCount": click_count }),
      )
    },
    RecorderCommand::MouseUp {
      x,
      y,
      button,
      click_count,
    } => {
      *held = false;
      (
        "up",
        json!({ "x": x, "y": y, "button": button.as_str(), "clickCount": click_count }),
      )
    },
    RecorderCommand::MouseWheel { x, y, delta_x, delta_y } => {
      ("wheel", json!({ "x": x, "y": y, "dx": delta_x, "dy": delta_y }))
    },
    RecorderCommand::KeyDown { key } => ("keydown", json!({ "key": key })),
    RecorderCommand::KeyUp { key } => ("keyup", json!({ "key": key })),
    RecorderCommand::InsertText { text } => ("text", json!({ "text": text })),
    _ => return None,
  };
  Some(json!([kind, details]))
}

/// Starts watching the browser behind the MCP server at `url`, opening
/// `start` first when given. `done` is told when the server is gone. The
/// tab list stays empty: the view shows the agent's default page.
pub(crate) async fn watch(
  (url, token): (&str, &str),
  local: &reqwest::Client,
  (frames, pages): (watch::Sender<Option<Vec<u8>>>, watch::Sender<PageList>),
  (start, tap): (Option<&str>, Option<FrameTap>),
  done: oneshot::Sender<anyhow::Result<()>>,
) -> anyhow::Result<Input> {
  let mut client = Client {
    http: local.clone(),
    url: url.to_owned(),
    token: token.to_owned(),
    session: None,
    next: 0,
  };
  client.initialize().await?;
  if let Some(start) = start {
    client.call("navigate", json!({ "url": start })).await?;
  }
  let (requests, received) = mpsc::channel(64);
  tokio::spawn(async move {
    run(client, frames, tap, received, done).await;
    drop(pages);
  });
  Ok(Input(requests))
}

async fn run(
  mut client: Client,
  frames: watch::Sender<Option<Vec<u8>>>,
  tap: Option<FrameTap>,
  mut requests: mpsc::Receiver<Request>,
  done: oneshot::Sender<anyhow::Result<()>>,
) {
  let mut viewers = false;
  let mut held = false;
  let mut failures = 0_u32;
  let mut tick = tokio::time::interval(FRAME_INTERVAL);
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  let capture = async |client: &mut Client, failures: &mut u32| match client.screenshot().await {
    Ok(jpeg) => {
      *failures = 0;
      if let Some(viewport) = jpeg_size(&jpeg) {
        if let Some(tap) = &tap {
          tap(viewport, &jpeg);
        }
        frames.send_replace(Some(encode_tagged_frame(viewport, &jpeg)));
      }
    },
    Err(error) => {
      *failures += 1;
      tracing::debug!(error = %format!("{error:#}"), "could not screenshot the watched page");
    },
  };
  loop {
    if failures >= GONE_AFTER {
      let _ = done.send(Err(anyhow::anyhow!("the session's browser stopped answering")));
      return;
    }
    tokio::select! {
      request = requests.recv() => match request {
        None => return,
        Some(Request::Dispatch(command, answer)) => {
          let result = match input_of(&command, &mut held) {
            Some(input) => client
              .call("run_script", json!({ "source": INPUT_SCRIPT, "args": input }))
              .await
              .map(|_| ()),
            None => Ok(()),
          };
          let _ = answer.send(result);
        },
        Some(Request::View(width, height)) => viewers = width > 0 && height > 0,
        Some(Request::LastFrame(answer)) => {
          capture(&mut client, &mut failures).await;
          let _ = answer.send(());
        },
        Some(Request::PickerAt(_, _, answer)) => {
          // The browser draws a dropdown's list into the screenshot itself.
          let _ = answer.send(None);
        },
        Some(Request::Select(_) | Request::Pick(_)) => {},
      },
      _ = tick.tick(), if viewers || tap.is_some() => capture(&mut client, &mut failures).await,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_an_answer_from_either_transport() {
    let json = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
    assert_eq!(answer(json).unwrap()["result"]["ok"], true);
    let stream = "data: \nid: 0/0\nretry: 3000\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"n\":2}}\n\n";
    assert_eq!(answer(stream).unwrap()["result"]["n"], 2);
    assert!(answer("").is_none());
  }

  #[test]
  fn a_jpegs_size_is_its_start_of_frame() {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
    jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03]);
    jpeg.extend_from_slice(&[0; 8]);
    assert_eq!(
      jpeg_size(&jpeg),
      Some(Viewport {
        width: 800,
        height: 600
      })
    );
    assert_eq!(jpeg_size(&[0xFF, 0xD8, 0x00]), None);
  }

  #[test]
  fn only_a_drag_moves_the_pointer() {
    let mut held = false;
    assert!(input_of(&RecorderCommand::MouseMove { x: 1.0, y: 1.0 }, &mut held).is_none());
    let down = RecorderCommand::MouseDown {
      x: 1.0,
      y: 2.0,
      button: ferricheck_core::recording::MouseButton::Left,
      click_count: 1,
    };
    assert_eq!(
      input_of(&down, &mut held),
      Some(json!(["down", { "x": 1.0, "y": 2.0, "button": "left", "clickCount": 1 }]))
    );
    assert!(input_of(&RecorderCommand::MouseMove { x: 3.0, y: 3.0 }, &mut held).is_some());
    assert_eq!(
      input_of(&RecorderCommand::InsertText { text: "hi".to_owned() }, &mut held),
      Some(json!(["text", { "text": "hi" }]))
    );
  }
}
