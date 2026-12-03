//! Byte streams multiplexed over one long-lived WebSocket, flow controlled
//! each on its own. Every socket that carries more than one conversation
//! uses it: a session's runner socket (one stream per client of the
//! session's endpoint), a tunnel agent's connections, a job's tunnel socket
//! and the links between replicas (one stream per TCP connection).
//!
//! Text messages are JSON: a [`Control`], or something the socket's own
//! protocol defines. A binary message starting with [`DATA_TAG`] is a
//! stream's data: its id as a big-endian `u32`, a [`DataKind`] byte, the
//! payload. Other tags belong to the socket's protocol (a session's
//! screencast frames).
//!
//! A side sends data on a stream only while fewer than [`WINDOW_MESSAGES`]
//! messages and [`WINDOW_BYTES`] bytes it sent there are unconsumed, and the
//! receiver hands that allowance back with [`Control::StreamCredit`] as its
//! client takes the data. A slow reader so holds back its own stream alone,
//! and nothing queues beyond a window per stream. A peer sending past its
//! window loses the stream.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::SessionKind;

/// The first byte of a binary message holding a stream's data.
pub const DATA_TAG: u8 = 1;
const DATA_HEADER: usize = 6;

/// Messages a side may send on a stream before the other consumed them.
pub const WINDOW_MESSAGES: u32 = 64;
/// Bytes a side may send on a stream before the other consumed them; one
/// message may take it past this.
pub const WINDOW_BYTES: u64 = 1024 * 1024;
/// Byte window for high-bandwidth Wayland (`wland`) display streams so
/// full-resolution frames do not stall waiting for flow-control credit.
pub const WLAND_WINDOW_BYTES: u64 = 8 * 1024 * 1024;
/// Credit is handed back once this much was consumed. Below the window, so
/// a sender waiting for credit always gets some: what holds it back is
/// either queued at the receiver or past these.
#[cfg(all(test, feature = "streams"))]
const CREDIT_MESSAGES: u32 = WINDOW_MESSAGES / 4;

/// Which endpoint on a session a multiplexed stream connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
  Ferridriver,
  Cdp,
  Mcp,
  Wland,
}

impl StreamKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Ferridriver => "ferridriver",
      Self::Cdp => "cdp",
      Self::Mcp => "mcp",
      Self::Wland => "wland",
    }
  }
}

impl std::fmt::Display for StreamKind {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl From<SessionKind> for StreamKind {
  fn from(kind: SessionKind) -> Self {
    match kind {
      SessionKind::Ferridriver => Self::Ferridriver,
      SessionKind::Cdp => Self::Cdp,
      SessionKind::Mcp => Self::Mcp,
    }
  }
}

/// What a stream's message is: a WebSocket's text or binary message, kept
/// whole, or a slice of a TCP connection's bytes, whose boundaries mean
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataKind {
  Text,
  Binary,
  Bytes,
}

impl DataKind {
  const fn tag(self) -> u8 {
    match self {
      Self::Text => 0,
      Self::Binary => 1,
      Self::Bytes => 2,
    }
  }

  const fn from_tag(tag: u8) -> Option<Self> {
    match tag {
      0 => Some(Self::Text),
      1 => Some(Self::Binary),
      2 => Some(Self::Bytes),
      _ => None,
    }
  }
}

/// An HTTP request a stream carries to a session's MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequestHead {
  pub method: String,
  #[serde(default)]
  pub headers: Vec<(String, String)>,
}

/// Messages about the streams, and the session's keepalive, which shares
/// the vocabulary because the runner's socket predates the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
  /// To a session's runner: someone asked to keep the session alive.
  Touch,
  /// To a session's runner: a client connected to the session's endpoint.
  /// An MCP stream carries one request, whose body follows as data.
  StreamOpen {
    stream: u32,
    endpoint: StreamKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<HttpRequestHead>,
  },
  /// Towards a tunnel agent: open a TCP connection to `host:port` on the
  /// far side, names resolved there. The answer is a
  /// [`Control::StreamResponse`] whose status says whether it opened (see
  /// `crate::tunnel::Opened`), and then the connection's bytes.
  StreamConnect {
    stream: u32,
    host: String,
    port: u16,
    /// Which tunnel, between replicas; an agent's connection is one
    /// tunnel's already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tunnel: Option<Uuid>,
    /// The job the connection is for, for the agent's own log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<Uuid>,
  },
  /// The answer to an open: an MCP server's response head before its body,
  /// or whether a tunnel's connection opened.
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
  /// message of the socket's own protocol).
  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    // Reject non-mux messages (CDP events, live-view commands) before JSON
    // parsing so large protocol frames never allocate a temporary DOM.
    if !text.contains("\"stream_") && !text.contains("\"touch\"") {
      return None;
    }
    serde_json::from_str(text).ok()
  }
}

/// A stream's data as a binary message.
#[must_use]
pub fn encode_data(stream: u32, kind: DataKind, payload: &[u8]) -> Vec<u8> {
  let mut message = Vec::with_capacity(DATA_HEADER + payload.len());
  message.push(DATA_TAG);
  message.extend_from_slice(&stream.to_be_bytes());
  message.push(kind.tag());
  message.extend_from_slice(payload);
  message
}

/// A stream's data: the stream, the kind and the payload. `None` for a
/// message with another tag, too short for its header, or of a kind this
/// side does not know.
#[must_use]
pub fn decode_data(message: &[u8]) -> Option<(u32, DataKind, &[u8])> {
  let (tag, rest) = message.split_first()?;
  if *tag != DATA_TAG {
    return None;
  }
  let (header, payload) = rest.split_at_checked(DATA_HEADER - 1)?;
  let stream = u32::from_be_bytes(header[..4].try_into().ok()?);
  Some((stream, DataKind::from_tag(header[4])?, payload))
}

#[cfg(feature = "websocket")]
pub use streams::Tungstenite;
#[cfg(feature = "streams")]
pub use streams::{
  Chunk, Closed, Frame, Handlers, Incoming, Outgoing, Pipe, PipeCodec, Piped, Pumped, StreamReceiver, StreamSender,
  Streams, Wire, drive, piped, pump, splice,
};

#[cfg(feature = "streams")]
mod streams {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

  use bytes::Bytes;
  use parking_lot::Mutex;
  use rustc_hash::FxHashMap;
  use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
  use tokio::sync::{Notify, mpsc};

  use super::{Control, DataKind, WINDOW_BYTES, WINDOW_MESSAGES, encode_data};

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
    /// The answer to an open, before any data.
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

  #[derive(Default)]
  struct Window {
    messages: u32,
    bytes: u64,
    closed: bool,
  }

  /// What this side may still send on a stream.
  struct Credit {
    max_messages: u32,
    max_bytes: u64,
    window: Mutex<Window>,
    changed: Notify,
  }

  impl Credit {
    fn new(max_messages: u32, max_bytes: u64) -> Self {
      Self {
        max_messages,
        max_bytes,
        window: Mutex::new(Window::default()),
        changed: Notify::new(),
      }
    }

    async fn reserve(&self, bytes: usize) -> Result<(), Closed> {
      loop {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        {
          let mut window = self.window.lock();
          if window.closed {
            return Err(Closed);
          }
          if window.messages < self.max_messages && window.bytes < self.max_bytes {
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
        let mut window = self.window.lock();
        window.messages = window.messages.saturating_sub(messages);
        window.bytes = window.bytes.saturating_sub(bytes);
      }
      self.changed.notify_waiters();
    }

    fn close(&self) {
      self.window.lock().closed = true;
      self.changed.notify_waiters();
    }
  }

  struct Slot {
    incoming: Option<mpsc::Sender<Incoming>>,
    credit: Arc<Credit>,
  }

  /// The streams of one socket, on one side of it.
  pub struct Streams {
    slots: Mutex<FxHashMap<u32, Slot>>,
    out: mpsc::Sender<Outgoing>,
    next: AtomicU32,
    max: usize,
  }

  impl Streams {
    /// Streams whose messages go out through `out`, which the side's
    /// socket writer drains, at most `max` open at once.
    #[must_use]
    pub fn new(out: mpsc::Sender<Outgoing>, max: usize) -> Arc<Self> {
      Self::numbered_from(out, max, 1)
    }

    /// Streams whose own ids count up from `first`, for a socket both of
    /// whose sides open streams: each counts in a range of its own, so an
    /// id never names two streams at once.
    #[must_use]
    pub fn numbered_from(out: mpsc::Sender<Outgoing>, max: usize, first: u32) -> Arc<Self> {
      Arc::new(Self {
        slots: Mutex::default(),
        out,
        next: AtomicU32::new(first),
        max,
      })
    }

    /// Where this side's stream messages go, for control messages about
    /// the socket itself.
    #[must_use]
    pub fn sender(&self) -> &mpsc::Sender<Outgoing> {
      &self.out
    }

    /// How many streams are open.
    #[must_use]
    pub fn len(&self) -> usize {
      self.slots.lock().len()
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

    /// Takes on stream `id`, opened by either side, with the default
    /// flow-control window ([`WINDOW_MESSAGES`], [`WINDOW_BYTES`]); `None`
    /// when it is already open or the socket carries all the streams it may.
    #[must_use]
    pub fn open(self: &Arc<Self>, id: u32) -> Option<(StreamSender, StreamReceiver)> {
      self.open_with_window(id, WINDOW_MESSAGES, WINDOW_BYTES)
    }

    /// Takes on stream `id`, opened by either side, with a custom
    /// flow-control window (`max_messages`, `max_bytes`); `None` when it is
    /// already open or the socket carries all the streams it may.
    #[must_use]
    pub fn open_with_window(
      self: &Arc<Self>,
      id: u32,
      max_messages: u32,
      max_bytes: u64,
    ) -> Option<(StreamSender, StreamReceiver)> {
      let max_messages = max_messages.max(1);
      let max_bytes = max_bytes.max(1);
      let (sender, receiver) = mpsc::channel(max_messages as usize + 4);
      let credit = Arc::new(Credit::new(max_messages, max_bytes));
      {
        let mut slots = self.slots.lock();
        if slots.len() >= self.max || slots.contains_key(&id) {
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
          credit_messages: (max_messages / 4).max(1),
          credit_bytes: (max_bytes / 4).max(1),
        },
      ))
    }

    /// Takes in a stream's data from the socket. A peer sending past its
    /// window has broken the protocol, and the stream is ended.
    pub fn deliver(&self, stream: u32, chunk: Chunk) {
      let overran = {
        let slots = self.slots.lock();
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
          let slots = self.slots.lock();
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
          if let Some(slot) = self.slots.lock().get(stream) {
            slot.credit.release(*messages, *bytes);
          }
        },
        Control::StreamOpen { .. } | Control::StreamConnect { .. } | Control::Touch => return false,
      }
      true
    }

    fn push(&self, stream: u32, incoming: Incoming) {
      let overran = {
        let slots = self.slots.lock();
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
      if let Some(slot) = self.slots.lock().get_mut(&stream) {
        slot.credit.close();
        slot.incoming = None;
      }
      let _ = self.out.try_send(Outgoing::Control(Control::StreamEnd {
        stream,
        error: Some(error.to_owned()),
      }));
    }

    /// Refuses a stream the peer opened without taking it on.
    pub fn refuse(&self, stream: u32, error: &str) {
      let _ = self.out.try_send(Outgoing::Control(Control::StreamEnd {
        stream,
        error: Some(error.to_owned()),
      }));
    }

    /// The socket went: every stream ends, without telling the peer.
    pub fn close_all(&self) {
      let mut slots = self.slots.lock();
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
      self.streams.slots.lock().remove(&self.id);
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

    /// Answers the peer's open, before any data.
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
    credit_messages: u32,
    credit_bytes: u64,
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
          if self.messages >= self.credit_messages || self.bytes >= self.credit_bytes {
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

  /// The largest slice of a connection's bytes one message carries.
  const PUMP_CHUNK: usize = 64 * 1024;

  /// What crossed a stream while it was joined to something else.
  #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
  pub struct Pumped {
    /// Bytes from this side's end out onto the stream.
    pub sent: u64,
    /// Bytes from the stream into this side's end.
    pub received: u64,
    /// Whether both directions finished cleanly.
    pub clean: bool,
  }

  /// Joins a connection to a stream until both directions are done: what
  /// the connection reads goes out as [`DataKind::Bytes`], what arrives is
  /// written to it. A read reaching the end finishes the stream, and the
  /// peer finishing shuts the connection's writing half, so a half-closed
  /// connection behaves as it would end to end.
  pub async fn pump<S>(io: S, sender: StreamSender, mut incoming: StreamReceiver) -> Pumped
  where
    S: AsyncRead + AsyncWrite + Send + Unpin,
  {
    let (mut reader, mut writer) = tokio::io::split(io);
    let up = async move {
      let mut buffer = vec![0u8; PUMP_CHUNK];
      let mut outbound = 0u64;
      loop {
        match reader.read(&mut buffer).await {
          Ok(0) => return (outbound, sender.finish().await.is_ok()),
          Ok(n) => {
            if sender.send(DataKind::Bytes, &buffer[..n]).await.is_err() {
              return (outbound, false);
            }
            outbound += n as u64;
          },
          Err(error) => {
            sender.abort(&format!("reading the connection failed: {error}")).await;
            return (outbound, false);
          },
        }
      }
    };
    let down = async move {
      let mut inbound = 0u64;
      loop {
        match incoming.recv().await {
          Some(Incoming::Data(chunk)) => {
            if writer.write_all(&chunk.payload).await.is_err() {
              return (inbound, false);
            }
            inbound += chunk.payload.len() as u64;
          },
          Some(Incoming::Response { .. }) => {},
          Some(Incoming::End(None)) => return (inbound, writer.shutdown().await.is_ok()),
          Some(Incoming::End(Some(_))) | None => return (inbound, false),
        }
      }
    };
    tokio::pin!(up, down);
    // Either side failing ends both: a connection whose peer is gone has
    // nothing more to say.
    let (outbound, inbound, clean) = tokio::select! {
      (outbound, up_clean) = &mut up => {
        if up_clean {
          let (inbound, down_clean) = down.await;
          (outbound, inbound, down_clean)
        } else {
          (outbound, 0, false)
        }
      },
      (inbound, down_clean) = &mut down => {
        if down_clean {
          let (outbound, up_clean) = up.await;
          (outbound, inbound, up_clean)
        } else {
          (0, inbound, false)
        }
      },
    };
    Pumped {
      sent: outbound,
      received: inbound,
      clean,
    }
  }

  /// Joins two streams end to end until both directions are done, data
  /// from each forwarded to the other as it arrives. Each direction waits
  /// for the other stream's credit, so back-pressure crosses the join.
  /// Returns the bytes `a` received and sent on `b`'s behalf: (from `a` to
  /// `b`, from `b` to `a`).
  pub async fn splice(a: (StreamSender, StreamReceiver), b: (StreamSender, StreamReceiver)) -> Pumped {
    let ((a_out, a_in), (b_out, b_in)) = (a, b);
    let (forward, back) = tokio::join!(relay(a_in, b_out), relay(b_in, a_out));
    Pumped {
      sent: forward.0,
      received: back.0,
      clean: forward.1 && back.1,
    }
  }

  /// A WebSocket message, as [`drive`] reads and writes it, whichever
  /// WebSocket implementation carries it.
  pub enum Frame {
    Text(String),
    Binary(Bytes),
    Close,
    /// Pings, pongs and raw frames: the implementation answers them.
    Other,
  }

  /// How a WebSocket implementation's messages are made and read.
  pub trait Wire {
    type Message: Send;
    fn text(text: String) -> Self::Message;
    fn binary(data: Vec<u8>) -> Self::Message;
    fn ping() -> Self::Message;
    fn frame(message: Self::Message) -> Frame;
  }

  /// tokio-tungstenite's messages, as a client's socket carries them.
  #[cfg(feature = "websocket")]
  pub struct Tungstenite;

  #[cfg(feature = "websocket")]
  impl Wire for Tungstenite {
    type Message = tokio_tungstenite::tungstenite::Message;

    fn text(text: String) -> Self::Message {
      Self::Message::Text(text.into())
    }

    fn binary(data: Vec<u8>) -> Self::Message {
      Self::Message::Binary(data.into())
    }

    fn ping() -> Self::Message {
      Self::Message::Ping(Bytes::new())
    }

    fn frame(message: Self::Message) -> Frame {
      use tokio_tungstenite::tungstenite::Message;
      match message {
        Message::Text(text) => Frame::Text(text.as_str().to_owned()),
        Message::Binary(data) => Frame::Binary(data),
        Message::Close(_) => Frame::Close,
        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Frame::Other,
      }
    }
  }

  /// A message on a pipe, such as a sandbox's standard input and output,
  /// which unlike a WebSocket has no framing of its own (see [`PipeCodec`]).
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Piped {
    Text(String),
    Binary(Bytes),
    /// Sent where a WebSocket would ping: a pipe has no idle timeout to keep
    /// open, so the reader passes over it.
    Keepalive,
  }

  /// Messages framed for a pipe.
  pub struct Pipe;

  impl Wire for Pipe {
    type Message = Piped;

    fn text(text: String) -> Self::Message {
      Piped::Text(text)
    }

    fn binary(data: Vec<u8>) -> Self::Message {
      Piped::Binary(data.into())
    }

    fn ping() -> Self::Message {
      Piped::Keepalive
    }

    fn frame(message: Self::Message) -> Frame {
      match message {
        Piped::Text(text) => Frame::Text(text),
        Piped::Binary(data) => Frame::Binary(data),
        Piped::Keepalive => Frame::Other,
      }
    }
  }

  /// The largest message a pipe carries; a stream's data travels in slices
  /// far below it.
  const MAX_PIPED: usize = 4 * 1024 * 1024;
  const PIPED_HEADER: usize = 5;

  /// Each message as its payload's length (a big-endian `u32`), a tag (0
  /// text, 1 binary, 2 keepalive) and the payload.
  #[derive(Debug, Clone, Copy, Default)]
  pub struct PipeCodec;

  fn invalid(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned())
  }

  impl tokio_util::codec::Decoder for PipeCodec {
    type Item = Piped;
    type Error = std::io::Error;

    fn decode(&mut self, source: &mut bytes::BytesMut) -> Result<Option<Piped>, Self::Error> {
      use bytes::Buf as _;
      let Some(header) = source.get(..PIPED_HEADER) else {
        return Ok(None);
      };
      let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
      let tag = header[4];
      if length > MAX_PIPED {
        return Err(invalid("a piped message is larger than any the other side sends"));
      }
      if source.len() < PIPED_HEADER + length {
        source.reserve(PIPED_HEADER + length - source.len());
        return Ok(None);
      }
      source.advance(PIPED_HEADER);
      let payload = source.split_to(length);
      match tag {
        0 => std::str::from_utf8(&payload)
          .map(|text| Some(Piped::Text(text.to_owned())))
          .map_err(|_| invalid("a piped text message is not UTF-8")),
        1 => Ok(Some(Piped::Binary(payload.freeze()))),
        2 => Ok(Some(Piped::Keepalive)),
        _ => Err(invalid("a piped message has an unknown tag")),
      }
    }
  }

  impl tokio_util::codec::Encoder<Piped> for PipeCodec {
    type Error = std::io::Error;

    fn encode(&mut self, message: Piped, target: &mut bytes::BytesMut) -> Result<(), Self::Error> {
      use bytes::BufMut as _;
      let (tag, payload): (u8, &[u8]) = match &message {
        Piped::Text(text) => (0, text.as_bytes()),
        Piped::Binary(data) => (1, data),
        Piped::Keepalive => (2, &[]),
      };
      let length = u32::try_from(payload.len())
        .ok()
        .filter(|length| *length as usize <= MAX_PIPED)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "a message too large for the pipe"))?;
      target.reserve(PIPED_HEADER + payload.len());
      target.put_u32(length);
      target.put_u8(tag);
      target.put_slice(payload);
      Ok(())
    }
  }

  /// A pipe's two ends as one carrier of [`Piped`] messages, for [`drive`].
  pub fn piped<R, W>(reader: R, writer: W) -> tokio_util::codec::Framed<tokio::io::Join<R, W>, PipeCodec>
  where
    R: AsyncRead,
    W: AsyncWrite,
  {
    tokio_util::codec::Framed::new(tokio::io::join(reader, writer), PipeCodec)
  }

  /// What a socket that is only streams does with what is not stream data.
  pub struct Handlers<O, T> {
    /// A control message the streams do not handle: a peer opening one.
    pub open: O,
    /// A text message that is not a control message.
    pub text: T,
  }

  /// How often an idle socket is pinged, inside the idle limits of the load
  /// balancers between its ends.
  const PING: std::time::Duration = std::time::Duration::from_secs(20);

  /// Runs `socket` as a carrier of `streams` until either end closes it or
  /// `stop` is cancelled: data goes to its stream, controls to the streams
  /// or, for an open, to `handlers.open`; what the streams and `texts` queue
  /// goes out. Every stream ends with the socket.
  pub async fn drive<W, S, E, O, T>(
    _wire: W,
    socket: S,
    streams: Arc<Streams>,
    mut outgoing: mpsc::Receiver<Outgoing>,
    mut texts: mpsc::Receiver<String>,
    mut handlers: Handlers<O, T>,
    stop: tokio_util::sync::CancellationToken,
  ) where
    W: Wire,
    S: futures::Stream<Item = Result<W::Message, E>> + futures::Sink<W::Message> + Send + Unpin,
    O: FnMut(Control) + Send,
    T: FnMut(String) + Send,
  {
    use futures::{SinkExt as _, StreamExt as _};
    let (mut sink, mut source) = socket.split();
    let writer = async {
      let mut ping = tokio::time::interval(PING);
      ping.tick().await;
      loop {
        let message = tokio::select! {
          out = outgoing.recv() => match out {
            Some(Outgoing::Control(control)) => W::text(serde_json::to_string(&control).unwrap_or_default()),
            Some(Outgoing::Data(data)) => W::binary(data),
            None => break,
          },
          text = texts.recv() => match text {
            Some(text) => W::text(text),
            None => break,
          },
          _ = ping.tick() => W::ping(),
        };
        if sink.send(message).await.is_err() {
          break;
        }
      }
      let _ = sink.close().await;
    };
    let reader = async {
      while let Some(Ok(message)) = source.next().await {
        match W::frame(message) {
          Frame::Binary(message) => {
            if let Some((stream, kind, payload)) = super::decode_data(&message) {
              let payload = message.slice(message.len() - payload.len()..);
              streams.deliver(stream, Chunk { kind, payload });
            }
          },
          Frame::Text(text) => match Control::parse(&text) {
            Some(control) => {
              if !streams.control(&control) {
                (handlers.open)(control);
              }
            },
            None => (handlers.text)(text),
          },
          Frame::Close => break,
          Frame::Other => {},
        }
      }
    };
    tokio::select! {
      () = writer => {},
      () = reader => {},
      () = stop.cancelled() => {},
    }
    streams.close_all();
  }

  /// One direction of a splice: what arrives on `from` goes out on `to`.
  async fn relay(mut from: StreamReceiver, to: StreamSender) -> (u64, bool) {
    let mut bytes = 0u64;
    loop {
      match from.recv().await {
        Some(Incoming::Data(chunk)) => {
          if to.send(chunk.kind, &chunk.payload).await.is_err() {
            return (bytes, false);
          }
          bytes += chunk.payload.len() as u64;
        },
        Some(Incoming::Response { .. }) => {},
        Some(Incoming::End(None)) => return (bytes, to.finish().await.is_ok()),
        Some(Incoming::End(Some(error))) => {
          to.abort(&error).await;
          return (bytes, false);
        },
        None => {
          to.abort("the connection carrying the stream dropped").await;
          return (bytes, false);
        },
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn data_carries_its_stream_and_kind() {
    for kind in [DataKind::Text, DataKind::Binary, DataKind::Bytes] {
      let data = encode_data(7, kind, br#"{"id":1}"#);
      assert_eq!(decode_data(&data), Some((7, kind, br#"{"id":1}"#.as_slice())));
    }
    assert_eq!(decode_data(&[DATA_TAG, 0, 0]), None, "too short for its header");
    assert_eq!(decode_data(&[DATA_TAG, 0, 0, 0, 1, 9]), None, "an unknown kind");
    assert_eq!(decode_data(&[0, 1, 2]), None, "another tag");
  }

  #[test]
  fn control_messages_are_told_apart_from_the_socket_s_own() {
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
      endpoint: StreamKind::Mcp,
      request: Some(HttpRequestHead {
        method: "POST".into(),
        headers: vec![("content-type".into(), "application/json".into())],
      }),
    };
    let text = serde_json::to_string(&open).unwrap();
    assert!(text.contains(r#""type":"stream_open""#), "{text}");
    assert_eq!(Control::parse(&text), Some(open));
  }

  /// What a session's runner already deployed sends and expects, byte for
  /// byte: the tunnel's additions must not change it.
  #[test]
  fn the_session_wire_format_is_unchanged() {
    let open = Control::StreamOpen {
      stream: 2,
      endpoint: StreamKind::Cdp,
      request: None,
    };
    assert_eq!(
      serde_json::to_string(&open).unwrap(),
      r#"{"type":"stream_open","stream":2,"endpoint":"cdp"}"#
    );
    let wland = Control::StreamOpen {
      stream: 4,
      endpoint: StreamKind::Wland,
      request: None,
    };
    assert_eq!(
      serde_json::to_string(&wland).unwrap(),
      r#"{"type":"stream_open","stream":4,"endpoint":"wland"}"#
    );
    assert_eq!(Control::parse(&serde_json::to_string(&wland).unwrap()), Some(wland));
    assert_eq!(StreamKind::from(SessionKind::Ferridriver), StreamKind::Ferridriver);
    assert_eq!(StreamKind::from(SessionKind::Cdp), StreamKind::Cdp);
    assert_eq!(StreamKind::from(SessionKind::Mcp), StreamKind::Mcp);
    assert_eq!(StreamKind::Wland.to_string(), "wland");
    assert_eq!(
      serde_json::to_string(&Control::StreamEnd { stream: 2, error: None }).unwrap(),
      r#"{"type":"stream_end","stream":2}"#
    );
    assert_eq!(encode_data(2, DataKind::Text, b"x"), [DATA_TAG, 0, 0, 0, 2, 0, b'x']);
    assert_eq!(encode_data(2, DataKind::Binary, b"x"), [DATA_TAG, 0, 0, 0, 2, 1, b'x']);
    let connect = Control::StreamConnect {
      stream: 3,
      host: "db.internal".into(),
      port: 5432,
      tunnel: None,
      job: None,
    };
    assert_eq!(
      serde_json::to_string(&connect).unwrap(),
      r#"{"type":"stream_connect","stream":3,"host":"db.internal","port":5432}"#
    );
    assert_eq!(Control::parse(&serde_json::to_string(&connect).unwrap()), Some(connect));
  }
}

#[cfg(test)]
#[cfg(feature = "streams")]
mod stream_tests {
  use std::sync::Arc;
  use std::time::Duration;

  use bytes::Bytes;
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  use tokio::sync::mpsc;

  use super::*;

  /// Two sides joined by channels standing in for the socket: each side's
  /// outgoing messages are read by the other as its socket reader would.
  fn pair(max: usize) -> (Arc<Streams>, Arc<Streams>) {
    let (a_out, a_rx) = mpsc::channel(256);
    let (b_out, b_rx) = mpsc::channel(256);
    let a = Streams::new(a_out, max);
    let b = Streams::new(b_out, max);
    tokio::spawn(pump_socket(a_rx, b.clone()));
    tokio::spawn(pump_socket(b_rx, a.clone()));
    (a, b)
  }

  /// Delivers what one side sent to the other, opening streams as the
  /// other's socket reader does: each becomes an echo server.
  async fn pump_socket(mut rx: mpsc::Receiver<Outgoing>, to: Arc<Streams>) {
    while let Some(message) = rx.recv().await {
      match message {
        Outgoing::Data(bytes) => {
          if let Some((stream, kind, payload)) = decode_data(&bytes) {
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
            && let Control::StreamOpen { stream, .. } | Control::StreamConnect { stream, .. } = control
          {
            let (sender, mut receiver) = to.open(stream).unwrap();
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
        endpoint: StreamKind::Cdp,
        request: None,
      })
      .await
      .unwrap();
    (sender, receiver)
  }

  #[tokio::test]
  async fn messages_cross_in_order_and_come_back() {
    let (plane, _worker) = pair(64);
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
    let (plane, worker) = pair(64);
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
    let streams = Streams::new(out, 64);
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
    let streams = Streams::new(out, 64);
    let (sender, mut receiver) = streams.open(1).unwrap();
    assert!(streams.open(1).is_none(), "an id is used once at a time");
    streams.close_all();
    assert_eq!(receiver.recv().await, None);
    assert_eq!(sender.send(DataKind::Text, b"x").await, Err(Closed));
    drop((sender, receiver));
    assert!(streams.is_empty());
  }

  #[tokio::test]
  async fn a_socket_carries_a_bounded_number_of_streams() {
    let (out, _rx) = mpsc::channel(1024);
    let streams = Streams::new(out, 8);
    let held: Vec<_> = (0..8).map(|n| streams.open(n).unwrap()).collect();
    assert!(streams.open(9999).is_none());
    drop(held);
    assert!(streams.open(9999).is_some());
  }

  /// A connection pumped into a stream, through an echo on the far side,
  /// comes back byte for byte, and a half-close travels as one.
  #[tokio::test]
  async fn a_pumped_connection_half_closes_end_to_end() {
    let (plane, _worker) = pair(64);
    let id = plane.next_id();
    let (sender, receiver) = plane.open(id).unwrap();
    sender
      .announce(Control::StreamConnect {
        stream: id,
        host: "example.com".into(),
        port: 80,
        tunnel: None,
        job: None,
      })
      .await
      .unwrap();
    let (near, far) = tokio::io::duplex(1024);
    let pumped = tokio::spawn(pump(far, sender, receiver));
    let payload: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let (mut read, mut write) = tokio::io::split(near);
    let sent = {
      let payload = payload.clone();
      tokio::spawn(async move {
        write.write_all(&payload).await.unwrap();
        write.shutdown().await.unwrap();
        write
      })
    };
    let mut back = Vec::new();
    read.read_to_end(&mut back).await.unwrap();
    let write = sent.await.unwrap();
    assert_eq!(back, payload, "the echo came back whole, then the end");
    let pumped = pumped.await.unwrap();
    assert_eq!((pumped.sent, pumped.received), (300_000, 300_000));
    assert!(pumped.clean);
    drop(read.unsplit(write));
  }

  /// Two streams spliced pass data and ends through, and a reader that
  /// stops on one side holds back the writer on the other.
  #[tokio::test]
  async fn a_splice_carries_back_pressure_across() {
    let (out_a, mut wire_a) = mpsc::channel(256);
    let (out_b, mut wire_b) = mpsc::channel(256);
    let near = Streams::new(out_a, 8);
    let far = Streams::new(out_b, 8);
    let a = near.open(1).unwrap();
    let b = far.open(1).unwrap();
    let spliced = tokio::spawn(splice(a, b));
    let window = |streams: &Arc<Streams>| {
      for _ in 0..WINDOW_MESSAGES {
        streams.deliver(
          1,
          Chunk {
            kind: DataKind::Bytes,
            payload: Bytes::from_static(&[7; 100]),
          },
        );
      }
    };
    let drain = |wire: &mut mpsc::Receiver<Outgoing>| {
      let (mut data, mut credit) = (0, 0);
      while let Ok(message) = wire.try_recv() {
        match message {
          Outgoing::Data(_) => data += 1,
          Outgoing::Control(Control::StreamCredit { messages, .. }) => credit += messages,
          Outgoing::Control(_) => {},
        }
      }
      (data, credit)
    };
    // A window's worth goes through and earns the near peer its credit.
    window(&near);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(drain(&mut wire_b).0, WINDOW_MESSAGES);
    assert_eq!(drain(&mut wire_a).1, WINDOW_MESSAGES);
    // The far side grants nothing, so the next window stops at the join
    // and the near peer is given no more credit to send a third.
    window(&near);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(drain(&mut wire_b).0, 0, "nothing more goes on without credit");
    assert!(drain(&mut wire_a).1 <= CREDIT_MESSAGES, "the near peer is held back");
    // Credit on the far side lets the rest through.
    far.control(&Control::StreamCredit {
      stream: 1,
      messages: WINDOW_MESSAGES,
      bytes: WINDOW_BYTES,
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(drain(&mut wire_b).0, WINDOW_MESSAGES);
    near.control(&Control::StreamFin { stream: 1 });
    far.control(&Control::StreamFin { stream: 1 });
    let pumped = tokio::time::timeout(Duration::from_secs(5), spliced)
      .await
      .unwrap()
      .unwrap();
    assert_eq!(pumped.sent, u64::from(WINDOW_MESSAGES * 2) * 100);
    assert!(pumped.clean);
  }

  #[tokio::test]
  async fn a_pipe_frames_messages_whole_and_refuses_garbage() {
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_util::codec::Decoder as _;
    let (near, far) = tokio::io::duplex(1024);
    let (read, write) = tokio::io::split(near);
    let mut sending = piped(read, write);
    let (read, write) = tokio::io::split(far);
    let mut receiving = piped(read, write);
    let large = Bytes::from(vec![9u8; 200_000]);
    let messages = [
      Piped::Text(r#"{"type":"stream_fin","stream":1}"#.to_owned()),
      Piped::Keepalive,
      Piped::Binary(large),
      Piped::Binary(Bytes::new()),
    ];
    let sent = messages.clone();
    tokio::spawn(async move {
      for message in sent {
        sending.send(message).await.unwrap();
      }
    });
    for message in messages {
      assert_eq!(receiving.next().await.unwrap().unwrap(), message);
    }
    let mut garbage = bytes::BytesMut::from(&[0, 0, 0, 1, 7, 0][..]);
    assert!(PipeCodec.decode(&mut garbage).is_err(), "an unknown tag");
    let mut oversized = bytes::BytesMut::from(&[0xff, 0xff, 0xff, 0xff, 1][..]);
    assert!(PipeCodec.decode(&mut oversized).is_err(), "past the largest message");
    let mut partial = bytes::BytesMut::from(&[0, 0, 0, 3, 1, 1][..]);
    assert_eq!(PipeCodec.decode(&mut partial).unwrap(), None, "waits for the rest");
  }

  #[tokio::test]
  async fn open_with_window_allows_wland_byte_budget() {
    let (out, mut wire) = mpsc::channel(256);
    let streams = Streams::new(out, 8);
    let (sender, mut receiver) = streams
      .open_with_window(1, WINDOW_MESSAGES, WLAND_WINDOW_BYTES)
      .unwrap();
    // Send 4 MiB (well past default 1 MiB WINDOW_BYTES, inside 8 MiB WLAND_WINDOW_BYTES)
    // without any credit returned yet.
    let chunk = vec![0xABu8; 512 * 1024];
    for _ in 0..8 {
      tokio::time::timeout(Duration::from_millis(200), sender.send(DataKind::Binary, &chunk))
        .await
        .expect("send within WLAND_WINDOW_BYTES should not stall")
        .unwrap();
    }
    // Sending past the 8 MiB budget (16 * 512 KiB = 8 MiB) must wait for credit.
    for _ in 0..8 {
      tokio::time::timeout(Duration::from_millis(200), sender.send(DataKind::Binary, &chunk))
        .await
        .expect("send up to 8 MiB budget")
        .unwrap();
    }
    assert!(
      tokio::time::timeout(Duration::from_millis(50), sender.send(DataKind::Binary, &chunk))
        .await
        .is_err(),
      "sending past WLAND_WINDOW_BYTES must wait for credit"
    );

    // Drain outbound wire messages and verify receiver emits credit once 1/4 of
    // WLAND_WINDOW_BYTES (2 MiB) is consumed.
    while wire.try_recv().is_ok() {}
    for _ in 0..4 {
      streams.deliver(
        1,
        Chunk {
          kind: DataKind::Binary,
          payload: Bytes::from(chunk.clone()),
        },
      );
    }
    for _ in 0..4 {
      assert!(matches!(receiver.recv().await, Some(Incoming::Data(_))));
    }
    let Outgoing::Control(credit) = wire.try_recv().unwrap() else {
      panic!("expected a stream credit message");
    };
    assert_eq!(
      credit,
      Control::StreamCredit {
        stream: 1,
        messages: 4,
        bytes: 2 * 1024 * 1024,
      }
    );
  }
}
