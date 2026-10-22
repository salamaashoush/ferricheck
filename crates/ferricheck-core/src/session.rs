//! Sessions: a browser kept alive on a runner for someone elsewhere to
//! drive, through the endpoint its [`SessionKind`] names.
//!
//! The runner holds one WebSocket open to the control plane per session
//! (`/runner/v1/sessions/{job}/socket`). Beside the live view of
//! `crate::recording` it carries byte streams, one for each client
//! connected to the session's endpoint: a CDP WebSocket's messages as they
//! are, or one MCP request and its answer. Text messages are JSON: a
//! [`Control`], or else a recorder message. A binary message starts with a
//! tag byte: [`FRAME_TAG`] before a screencast frame, [`DATA_TAG`] before a
//! stream's data (its id as a big-endian `u32`, a [`DataKind`] byte, the
//! payload).
//!
//! Each stream is flow controlled on its own, so a slow client slows only
//! its own stream and nothing queues without bound: a side sends data on a
//! stream only while fewer than [`WINDOW_MESSAGES`] messages and
//! [`WINDOW_BYTES`] bytes it sent there are unconsumed, and the receiver
//! hands that allowance back with [`Control::StreamCredit`] as its client
//! takes the data.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::check::Viewport;
use crate::model::SessionKind;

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

/// The first byte of a binary message holding a screencast frame.
pub const FRAME_TAG: u8 = 0;
/// The first byte of a binary message holding a stream's data.
pub const DATA_TAG: u8 = 1;
const DATA_HEADER: usize = 6;

/// Messages a side may send on a stream before the other consumed them.
pub const WINDOW_MESSAGES: u32 = 64;
/// Bytes a side may send on a stream before the other consumed them; one
/// message may take it past this.
pub const WINDOW_BYTES: u64 = 1024 * 1024;
/// Credit is handed back once this much was consumed. Below the window, so
/// a sender waiting for credit always gets some: what holds it back is
/// either queued at the receiver or past these.
const CREDIT_MESSAGES: u32 = WINDOW_MESSAGES / 4;
const CREDIT_BYTES: u64 = WINDOW_BYTES / 4;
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

/// What a stream's message is, as a WebSocket would say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataKind {
  Text,
  Binary,
}

/// An HTTP request a client sent the session's MCP endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequestHead {
  pub method: String,
  #[serde(default)]
  pub headers: Vec<(String, String)>,
}

/// Messages about the session and its streams, beside the recorder's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
  /// To the runner: someone asked to keep the session alive.
  Touch,
  /// To the runner: a client connected to the session's endpoint. An MCP
  /// stream carries one request, whose body follows as data.
  StreamOpen {
    stream: u32,
    endpoint: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<HttpRequestHead>,
  },
  /// To the control plane: the MCP server's answer, whose body follows.
  StreamResponse {
    stream: u32,
    status: u16,
    #[serde(default)]
    headers: Vec<(String, String)>,
  },
  /// The sender sends no more data on the stream.
  StreamFin { stream: u32 },
  /// The stream is over both ways, with why if it failed.
  StreamEnd {
    stream: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The receiver consumed this much of the stream's data.
  StreamCredit { stream: u32, messages: u32, bytes: u64 },
}

impl Control {
  /// Reads a text message that is one, or `None` for anything else (a
  /// recorder message).
  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let kind = value.get("type")?.as_str()?;
    if kind == "touch" || kind.starts_with("stream_") {
      serde_json::from_value(value).ok()
    } else {
      None
    }
  }
}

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

/// A stream's data as the runner's socket carries it.
#[must_use]
pub fn encode_data(stream: u32, kind: DataKind, payload: &[u8]) -> Vec<u8> {
  let mut message = Vec::with_capacity(DATA_HEADER + payload.len());
  message.push(DATA_TAG);
  message.extend_from_slice(&stream.to_be_bytes());
  message.push(match kind {
    DataKind::Text => 0,
    DataKind::Binary => 1,
  });
  message.extend_from_slice(payload);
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
  let (tag, rest) = message.split_first()?;
  match *tag {
    FRAME_TAG => Some(Binary::Frame(rest)),
    DATA_TAG => {
      let (header, payload) = rest.split_at_checked(DATA_HEADER - 1)?;
      let stream = u32::from_be_bytes(header[..4].try_into().ok()?);
      let kind = match header[4] {
        0 => DataKind::Text,
        1 => DataKind::Binary,
        _ => return None,
      };
      Some(Binary::Data { stream, kind, payload })
    },
    _ => None,
  }
}

#[cfg(feature = "websocket")]
pub use streams::{Chunk, Closed, Incoming, Outgoing, StreamReceiver, StreamSender, Streams};

#[cfg(feature = "websocket")]
mod streams {
  use std::collections::HashMap;
  use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
  use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

  use bytes::Bytes;
  use tokio::sync::{Notify, mpsc};

  use super::{
    CREDIT_BYTES, CREDIT_MESSAGES, Control, DataKind, MAX_STREAMS, WINDOW_BYTES, WINDOW_MESSAGES, encode_data,
  };

  /// What a side's socket writer sends for the streams.
  #[derive(Debug)]
  pub enum Outgoing {
    Control(Control),
    /// A binary message, tagged already.
    Data(Vec<u8>),
  }

  /// One message of a stream's data.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Chunk {
    pub kind: DataKind,
    pub payload: Bytes,
  }

  /// What arrives on a stream.
  #[derive(Debug, PartialEq, Eq)]
  pub enum Incoming {
    Data(Chunk),
    /// The MCP server's answer, before its body.
    Response {
      status: u16,
      headers: Vec<(String, String)>,
    },
    /// No more is coming: the peer finished (`None`) or the stream failed.
    End(Option<String>),
  }

  /// The stream ended, or the socket under it did.
  #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
  #[error("the stream is closed")]
  pub struct Closed;

  fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
  }

  #[derive(Default)]
  struct Window {
    messages: u32,
    bytes: u64,
    closed: bool,
  }

  /// What this side may still send on a stream.
  #[derive(Default)]
  struct Credit {
    window: Mutex<Window>,
    changed: Notify,
  }

  impl Credit {
    async fn reserve(&self, bytes: usize) -> Result<(), Closed> {
      loop {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        {
          let mut window = lock(&self.window);
          if window.closed {
            return Err(Closed);
          }
          if window.messages < WINDOW_MESSAGES && window.bytes < WINDOW_BYTES {
            window.messages += 1;
            window.bytes += bytes as u64;
            return Ok(());
          }
        }
        changed.await;
      }
    }

    fn release(&self, messages: u32, bytes: u64) {
      {
        let mut window = lock(&self.window);
        window.messages = window.messages.saturating_sub(messages);
        window.bytes = window.bytes.saturating_sub(bytes);
      }
      self.changed.notify_waiters();
    }

    fn close(&self) {
      lock(&self.window).closed = true;
      self.changed.notify_waiters();
    }
  }

  struct Slot {
    incoming: Option<mpsc::Sender<Incoming>>,
    credit: Arc<Credit>,
  }

  /// The streams of one session's socket, on one side of it.
  pub struct Streams {
    slots: Mutex<HashMap<u32, Slot>>,
    out: mpsc::Sender<Outgoing>,
    next: AtomicU32,
  }

  impl Streams {
    /// Streams whose messages go out through `out`, which the side's
    /// socket writer drains.
    #[must_use]
    pub fn new(out: mpsc::Sender<Outgoing>) -> Arc<Self> {
      Arc::new(Self {
        slots: Mutex::default(),
        out,
        next: AtomicU32::new(1),
      })
    }

    /// Where this side's stream messages go, for control messages about
    /// the session itself.
    #[must_use]
    pub fn sender(&self) -> &mpsc::Sender<Outgoing> {
      &self.out
    }

    /// How many streams are open.
    #[must_use]
    pub fn len(&self) -> usize {
      lock(&self.slots).len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
      self.len() == 0
    }

    /// A fresh stream id, for the side that opens streams.
    #[must_use]
    pub fn next_id(&self) -> u32 {
      self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Takes on stream `id`, opened by either side; `None` when it is
    /// already open or the session carries all the streams it may.
    #[must_use]
    pub fn open(self: &Arc<Self>, id: u32) -> Option<(StreamSender, StreamReceiver)> {
      let (sender, receiver) = mpsc::channel(WINDOW_MESSAGES as usize + 4);
      let credit = Arc::new(Credit::default());
      {
        let mut slots = lock(&self.slots);
        if slots.len() >= MAX_STREAMS || slots.contains_key(&id) {
          return None;
        }
        slots.insert(
          id,
          Slot {
            incoming: Some(sender),
            credit: credit.clone(),
          },
        );
      }
      let shared = Arc::new(Shared {
        id,
        streams: self.clone(),
        sent_end: AtomicBool::new(false),
        got_end: AtomicBool::new(false),
      });
      Some((
        StreamSender {
          shared: shared.clone(),
          credit,
        },
        StreamReceiver {
          shared,
          incoming: receiver,
          messages: 0,
          bytes: 0,
        },
      ))
    }

    /// Takes in a stream's data from the socket. A peer sending past its
    /// window has broken the protocol, and the stream is ended.
    pub fn deliver(&self, stream: u32, chunk: Chunk) {
      let overran = {
        let slots = lock(&self.slots);
        let Some(incoming) = slots.get(&stream).and_then(|slot| slot.incoming.as_ref()) else {
          return;
        };
        matches!(
          incoming.try_send(Incoming::Data(chunk)),
          Err(mpsc::error::TrySendError::Full(_))
        )
      };
      if overran {
        self.fail(stream, "the peer sent past its flow-control window");
      }
    }

    /// Takes in a control message about a stream; `false` for one about
    /// nothing this side has (a stream opening, or `touch`), which the
    /// caller handles.
    pub fn control(&self, control: &Control) -> bool {
      match control {
        Control::StreamResponse {
          stream,
          status,
          headers,
        } => self.push(
          *stream,
          Incoming::Response {
            status: *status,
            headers: headers.clone(),
          },
        ),
        Control::StreamFin { stream } => self.push(*stream, Incoming::End(None)),
        Control::StreamEnd { stream, error } => {
          let slots = lock(&self.slots);
          if let Some(slot) = slots.get(stream) {
            slot.credit.close();
            if let Some(incoming) = &slot.incoming {
              let _ = incoming.try_send(Incoming::End(Some(
                error.clone().unwrap_or_else(|| "the stream was closed".to_owned()),
              )));
            }
          }
        },
        Control::StreamCredit {
          stream,
          messages,
          bytes,
        } => {
          if let Some(slot) = lock(&self.slots).get(stream) {
            slot.credit.release(*messages, *bytes);
          }
        },
        Control::StreamOpen { .. } | Control::Touch => return false,
      }
      true
    }

    fn push(&self, stream: u32, incoming: Incoming) {
      let overran = {
        let slots = lock(&self.slots);
        let Some(sender) = slots.get(&stream).and_then(|slot| slot.incoming.as_ref()) else {
          return;
        };
        sender.try_send(incoming).is_err()
      };
      if overran {
        self.fail(stream, "the peer sent past its flow-control window");
      }
    }

    /// Ends `stream` here and tells the peer why.
    fn fail(&self, stream: u32, error: &str) {
      if let Some(slot) = lock(&self.slots).get_mut(&stream) {
        slot.credit.close();
        slot.incoming = None;
      }
      let _ = self.out.try_send(Outgoing::Control(Control::StreamEnd {
        stream,
        error: Some(error.to_owned()),
      }));
    }

    /// The socket went: every stream ends, without telling the peer.
    pub fn close_all(&self) {
      let mut slots = lock(&self.slots);
      for slot in slots.values_mut() {
        slot.credit.close();
        slot.incoming = None;
      }
    }
  }

  /// Held by both halves of a stream; the last to go forgets it, telling
  /// the peer unless both sides already said they were done.
  struct Shared {
    id: u32,
    streams: Arc<Streams>,
    sent_end: AtomicBool,
    got_end: AtomicBool,
  }

  impl Drop for Shared {
    fn drop(&mut self) {
      lock(&self.streams.slots).remove(&self.id);
      if !(self.sent_end.load(Ordering::Relaxed) && self.got_end.load(Ordering::Relaxed)) {
        let _ = self.streams.out.try_send(Outgoing::Control(Control::StreamEnd {
          stream: self.id,
          error: None,
        }));
      }
    }
  }

  /// The half of a stream that sends.
  pub struct StreamSender {
    shared: Arc<Shared>,
    credit: Arc<Credit>,
  }

  impl StreamSender {
    #[must_use]
    pub fn id(&self) -> u32 {
      self.shared.id
    }

    /// Sends one message, waiting while the peer has not consumed a
    /// window's worth.
    pub async fn send(&self, kind: DataKind, payload: &[u8]) -> Result<(), Closed> {
      self.credit.reserve(payload.len()).await?;
      self
        .shared
        .streams
        .out
        .send(Outgoing::Data(encode_data(self.shared.id, kind, payload)))
        .await
        .map_err(|_| Closed)
    }

    async fn control(&self, control: Control) -> Result<(), Closed> {
      self
        .shared
        .streams
        .out
        .send(Outgoing::Control(control))
        .await
        .map_err(|_| Closed)
    }

    /// Opens the stream on the peer's side: the opener's first message.
    pub async fn announce(&self, control: Control) -> Result<(), Closed> {
      self.control(control).await
    }

    /// Answers an MCP request, before its body.
    pub async fn respond(&self, status: u16, headers: Vec<(String, String)>) -> Result<(), Closed> {
      self
        .control(Control::StreamResponse {
          stream: self.shared.id,
          status,
          headers,
        })
        .await
    }

    /// Ends the stream both ways, telling the peer why.
    pub async fn abort(self, error: &str) {
      self.shared.sent_end.store(true, Ordering::Relaxed);
      self.shared.got_end.store(true, Ordering::Relaxed);
      let _ = self
        .control(Control::StreamEnd {
          stream: self.shared.id,
          error: Some(error.to_owned()),
        })
        .await;
    }

    /// Sends no more data; the peer reads the end after what was sent.
    pub async fn finish(self) -> Result<(), Closed> {
      self.shared.sent_end.store(true, Ordering::Relaxed);
      self.control(Control::StreamFin { stream: self.shared.id }).await
    }
  }

  /// The half of a stream that receives.
  pub struct StreamReceiver {
    shared: Arc<Shared>,
    incoming: mpsc::Receiver<Incoming>,
    messages: u32,
    bytes: u64,
  }

  impl StreamReceiver {
    /// The next message, or `None` once the stream or its socket is gone.
    /// Consuming data earns the peer credit to send more.
    pub async fn recv(&mut self) -> Option<Incoming> {
      let incoming = self.incoming.recv().await?;
      match &incoming {
        Incoming::Data(chunk) => {
          self.messages += 1;
          self.bytes += chunk.payload.len() as u64;
          if self.messages >= CREDIT_MESSAGES || self.bytes >= CREDIT_BYTES {
            let credit = Control::StreamCredit {
              stream: self.shared.id,
              messages: std::mem::take(&mut self.messages),
              bytes: std::mem::take(&mut self.bytes),
            };
            // A socket gone takes the stream with it; the next read says so.
            let _ = self.shared.streams.out.send(Outgoing::Control(credit)).await;
          }
        },
        Incoming::End(_) => self.shared.got_end.store(true, Ordering::Relaxed),
        Incoming::Response { .. } => {},
      }
      Some(incoming)
    }
  }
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
    assert_eq!(decode_binary(&[DATA_TAG, 0, 0]), None, "too short for its header");
    assert_eq!(decode_binary(&[9, 1, 2]), None, "an unknown tag");
  }

  #[test]
  fn control_messages_are_told_apart_from_the_recorder_s() {
    assert_eq!(Control::parse(r#"{"type":"touch"}"#), Some(Control::Touch));
    assert_eq!(
      Control::parse(r#"{"type":"stream_credit","stream":3,"messages":16,"bytes":4096}"#),
      Some(Control::StreamCredit {
        stream: 3,
        messages: 16,
        bytes: 4096
      })
    );
    assert_eq!(Control::parse(r#"{"type":"mouse_move","x":1,"y":2}"#), None);
    assert_eq!(
      Control::parse(r#"{"type":"steps","steps":[],"mode":"recording"}"#),
      None
    );
    assert_eq!(Control::parse("not json"), None);
    let open = Control::StreamOpen {
      stream: 1,
      endpoint: SessionKind::Mcp,
      request: Some(HttpRequestHead {
        method: "POST".into(),
        headers: vec![("content-type".into(), "application/json".into())],
      }),
    };
    let text = serde_json::to_string(&open).unwrap();
    assert!(text.contains(r#""type":"stream_open""#), "{text}");
    assert_eq!(Control::parse(&text), Some(open));
  }
}

#[cfg(test)]
#[cfg(feature = "websocket")]
mod stream_tests {
  use std::sync::Arc;
  use std::time::Duration;

  use bytes::Bytes;
  use tokio::sync::mpsc;

  use super::*;

  /// Two sides joined by channels standing in for the socket: each side's
  /// outgoing messages are read by the other as its socket reader would.
  fn pair() -> (Arc<Streams>, Arc<Streams>) {
    let (a_out, a_rx) = mpsc::channel(256);
    let (b_out, b_rx) = mpsc::channel(256);
    let a = Streams::new(a_out);
    let b = Streams::new(b_out);
    tokio::spawn(pump(a_rx, b.clone()));
    tokio::spawn(pump(b_rx, a.clone()));
    (a, b)
  }

  /// Delivers what one side sent to the other, opening streams as the
  /// other's socket reader does.
  async fn pump(mut rx: mpsc::Receiver<Outgoing>, to: Arc<Streams>) {
    while let Some(message) = rx.recv().await {
      match message {
        Outgoing::Data(bytes) => {
          if let Some(Binary::Data { stream, kind, payload }) = decode_binary(&bytes) {
            to.deliver(
              stream,
              Chunk {
                kind,
                payload: Bytes::copy_from_slice(payload),
              },
            );
          }
        },
        Outgoing::Control(control) => {
          if !to.control(&control)
            && let Control::StreamOpen { stream, .. } = control
          {
            let (sender, mut receiver) = to.open(stream).unwrap();
            // An echo server: what arrives goes back.
            tokio::spawn(async move {
              while let Some(Incoming::Data(chunk)) = receiver.recv().await {
                if sender.send(chunk.kind, &chunk.payload).await.is_err() {
                  break;
                }
              }
              let _ = sender.finish().await;
            });
          }
        },
      }
    }
  }

  async fn opened(streams: &Arc<Streams>) -> (StreamSender, StreamReceiver) {
    let id = streams.next_id();
    let (sender, receiver) = streams.open(id).unwrap();
    sender
      .announce(Control::StreamOpen {
        stream: id,
        endpoint: SessionKind::Cdp,
        request: None,
      })
      .await
      .unwrap();
    (sender, receiver)
  }

  #[tokio::test]
  async fn messages_cross_in_order_and_come_back() {
    let (plane, _worker) = pair();
    let (sender, mut receiver) = opened(&plane).await;
    for n in 0..500 {
      sender
        .send(DataKind::Text, format!("message {n}").as_bytes())
        .await
        .unwrap();
      let Some(Incoming::Data(chunk)) = receiver.recv().await else {
        panic!("an echo");
      };
      assert_eq!(chunk.payload, format!("message {n}").into_bytes());
      assert_eq!(chunk.kind, DataKind::Text);
    }
    sender.finish().await.unwrap();
    assert_eq!(receiver.recv().await, Some(Incoming::End(None)));
  }

  #[tokio::test]
  async fn a_reader_that_stops_holds_back_only_its_own_stream() {
    let (plane, worker) = pair();
    let (stalled, _unread) = opened(&plane).await;
    // Nobody reads the echoes: the echo server's sends wait for credit, so
    // its reads stop, and so do this side's sends once the window is full.
    let mut sent = 0u32;
    while tokio::time::timeout(Duration::from_millis(200), stalled.send(DataKind::Binary, &[0; 1024]))
      .await
      .is_ok()
    {
      sent += 1;
      assert!(sent <= 4 * WINDOW_MESSAGES, "sends never stopped: nothing pushed back");
    }
    assert!(
      sent >= WINDOW_MESSAGES,
      "a window's worth goes before anything waits: {sent}"
    );
    // Another stream on the same socket is untouched.
    let (sender, mut receiver) = opened(&plane).await;
    sender.send(DataKind::Text, b"still here").await.unwrap();
    assert!(matches!(
      tokio::time::timeout(Duration::from_secs(5), receiver.recv()).await,
      Ok(Some(Incoming::Data(_)))
    ));
    assert_eq!(worker.len(), 2);
  }

  #[tokio::test]
  async fn a_peer_past_its_window_loses_the_stream() {
    let (out, mut rx) = mpsc::channel(256);
    let streams = Streams::new(out);
    let (_sender, mut receiver) = streams.open(5).unwrap();
    for _ in 0..(WINDOW_MESSAGES + 10) {
      streams.deliver(
        5,
        Chunk {
          kind: DataKind::Binary,
          payload: Bytes::from_static(b"x"),
        },
      );
    }
    let mut ended = false;
    while let Ok(message) = rx.try_recv() {
      ended |= matches!(
        message,
        Outgoing::Control(Control::StreamEnd {
          stream: 5,
          error: Some(_)
        })
      );
    }
    assert!(ended, "the peer is told why");
    let mut read = 0;
    while let Some(Incoming::Data(_)) = receiver.recv().await {
      read += 1;
    }
    assert!(read <= WINDOW_MESSAGES as usize + 4, "nothing past the queue was kept");
  }

  #[tokio::test]
  async fn a_closed_socket_ends_every_stream() {
    let (out, _rx) = mpsc::channel(256);
    let streams = Streams::new(out);
    let (sender, mut receiver) = streams.open(1).unwrap();
    assert!(streams.open(1).is_none(), "an id is used once at a time");
    streams.close_all();
    assert_eq!(receiver.recv().await, None);
    assert_eq!(sender.send(DataKind::Text, b"x").await, Err(Closed));
    drop((sender, receiver));
    assert!(streams.is_empty());
  }

  #[tokio::test]
  async fn a_session_carries_a_bounded_number_of_streams() {
    let (out, _rx) = mpsc::channel(1024);
    let streams = Streams::new(out);
    let held: Vec<_> = (0..MAX_STREAMS)
      .map(|n| streams.open(u32::try_from(n).unwrap()).unwrap())
      .collect();
    assert!(streams.open(9999).is_none());
    drop(held);
    assert!(streams.open(9999).is_some());
  }
}
