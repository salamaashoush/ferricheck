//! A client's stream, bridged to the session's endpoint on this machine:
//! a CDP WebSocket message for message, or one MCP request and its answer.
//! Each direction runs on its own, so neither waits on the other.

use bytes::Bytes;
use ferricheck_core::mux::{DataKind, HttpRequestHead, Incoming, StreamKind, StreamReceiver, StreamSender};
use ferricheck_core::session::{MCP_REQUEST_HEADERS, MCP_RESPONSE_HEADERS};
use futures::{SinkExt as _, StreamExt as _};
use std::sync::Arc;

use tokio_tungstenite::tungstenite::Message;

use crate::secrets::Secrets;

/// Where a session's clients are served on this machine.
#[derive(Clone)]
pub(crate) enum Endpoint {
  /// The browser's `DevTools` WebSocket, token included.
  Cdp { url: String },
  /// The MCP server, and the bearer token it wants.
  Mcp { url: String, token: String },
  /// The session's `wlandr` headless Wayland compositor WebSocket (`/ws`).
  Wland { url: String },
}

impl Endpoint {
  pub(crate) const fn kind(&self) -> StreamKind {
    match self {
      Self::Cdp { .. } => StreamKind::Cdp,
      Self::Mcp { .. } => StreamKind::Mcp,
      Self::Wland { .. } => StreamKind::Wland,
    }
  }
}

/// Callback invoked whenever inbound client->backend data crosses a WebSocket
/// bridge (used for `Wland` so active Wayland input keeps the session's idle
/// deadline alive).
pub(crate) type ActivityCallback = Arc<dyn Fn() + Send + Sync>;

/// `hidden` holds the values the session may type into a page, which an
/// MCP answer never carries out of the machine.
pub(crate) async fn run(
  endpoint: Endpoint,
  local: reqwest::Client,
  request: Option<HttpRequestHead>,
  (sender, receiver): (StreamSender, StreamReceiver),
  hidden: Option<Arc<Secrets>>,
  on_activity: Option<ActivityCallback>,
) {
  match endpoint {
    Endpoint::Cdp { url } => ws_bridge(&url, "the session's browser", &local, sender, receiver, None).await,
    Endpoint::Wland { url } => {
      ws_bridge(
        &url,
        "the session's Wayland display",
        &local,
        sender,
        receiver,
        on_activity,
      )
      .await;
    },
    Endpoint::Mcp { url, token } => mcp(&url, &token, &local, request, (sender, receiver), hidden).await,
  }
}

/// The largest piece of an answer held back to be redacted whole; an event
/// stream is redacted an event at a time.
const MAX_HELD: usize = 16 * 1024 * 1024;

/// What of `held` can go on now, redacted: every whole event of an event
/// stream (they end in a blank line), or all of it once the answer ended
/// or grew too large to hold.
fn release(held: &mut Vec<u8>, ended: bool, secrets: &Secrets) -> Option<Vec<u8>> {
  let cut = if ended || held.len() > MAX_HELD {
    held.len()
  } else {
    held.windows(2).rposition(|pair| pair == b"\n\n").map(|at| at + 2)?
  };
  if cut == 0 {
    return None;
  }
  let rest = held.split_off(cut);
  let piece = std::mem::replace(held, rest);
  Some(secrets.redact(&String::from_utf8_lossy(&piece)).into_bytes())
}

async fn ws_bridge(
  url: &str,
  label: &str,
  local: &reqwest::Client,
  sender: StreamSender,
  mut receiver: StreamReceiver,
  on_activity: Option<ActivityCallback>,
) {
  let http = url.replacen("ws://", "http://", 1);
  let socket = match ferricheck_core::recording::websocket(local.get(http)).await {
    Ok(socket) => socket,
    Err(error) => {
      tracing::warn!(error = %format!("{error:#}"), "could not reach {label}");
      sender.abort(&format!("could not reach {label}: {error:#}")).await;
      return;
    },
  };
  let (mut sink, mut stream) = socket.split();
  let down = async move {
    while let Some(incoming) = receiver.recv().await {
      let message = match incoming {
        Incoming::Data(chunk) => {
          if let Some(notify) = &on_activity {
            notify();
          }
          match chunk.kind {
            DataKind::Text => match String::from_utf8(chunk.payload.to_vec()) {
              Ok(text) => Message::Text(text.into()),
              Err(_) => break,
            },
            DataKind::Binary | DataKind::Bytes => Message::Binary(chunk.payload),
          }
        },
        Incoming::Response { .. } => continue,
        Incoming::End(_) => break,
      };
      if sink.send(message).await.is_err() {
        break;
      }
    }
    let _ = sink.close().await;
  };
  let up = async move {
    while let Some(Ok(message)) = stream.next().await {
      let sent = match &message {
        Message::Text(text) => sender.send(DataKind::Text, text.as_bytes()).await,
        Message::Binary(data) => sender.send(DataKind::Binary, data).await,
        Message::Close(_) => break,
        _ => Ok(()),
      };
      if sent.is_err() {
        return;
      }
    }
    let _ = sender.finish().await;
  };
  tokio::select! {
    () = down => {},
    () = up => {},
  }
}

/// The request body as it arrives on the stream.
fn body(receiver: StreamReceiver) -> impl futures::Stream<Item = std::io::Result<Bytes>> {
  futures::stream::unfold(receiver, |mut receiver| async move {
    loop {
      match receiver.recv().await? {
        Incoming::Data(chunk) => return Some((Ok(chunk.payload), receiver)),
        Incoming::Response { .. } => {},
        Incoming::End(None) => return None,
        Incoming::End(Some(error)) => return Some((Err(std::io::Error::other(error)), receiver)),
      }
    }
  })
}

async fn mcp(
  url: &str,
  token: &str,
  local: &reqwest::Client,
  request: Option<HttpRequestHead>,
  (sender, receiver): (StreamSender, StreamReceiver),
  hidden: Option<Arc<Secrets>>,
) {
  let Some(head) = request else {
    sender.abort("an MCP stream starts with its request").await;
    return;
  };
  let Ok(method) = reqwest::Method::from_bytes(head.method.as_bytes()) else {
    sender.abort("the request's method is not one HTTP has").await;
    return;
  };
  let mut forwarded = local
    .request(method, url)
    .bearer_auth(token)
    .body(reqwest::Body::wrap_stream(body(receiver)));
  for (name, value) in &head.headers {
    if MCP_REQUEST_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
      forwarded = forwarded.header(name, value);
    }
  }
  let response = match forwarded.send().await {
    Ok(response) => response,
    Err(error) => {
      tracing::warn!(%error, "the session's MCP server did not answer");
      sender
        .abort(&format!("the session's MCP server did not answer: {error}"))
        .await;
      return;
    },
  };
  let headers = response
    .headers()
    .iter()
    .filter(|(name, _)| MCP_RESPONSE_HEADERS.contains(&name.as_str()))
    .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned())))
    .collect();
  if sender.respond(response.status().as_u16(), headers).await.is_err() {
    return;
  }
  let mut answer = response.bytes_stream();
  let mut unsent = Vec::new();
  while let Some(chunk) = answer.next().await {
    let Ok(chunk) = chunk else {
      return;
    };
    let sent = match &hidden {
      None => sender.send(DataKind::Binary, &chunk).await,
      Some(secrets) => {
        unsent.extend_from_slice(&chunk);
        match release(&mut unsent, false, secrets) {
          Some(piece) => sender.send(DataKind::Binary, &piece).await,
          None => Ok(()),
        }
      },
    };
    if sent.is_err() {
      return;
    }
  }
  if let Some(secrets) = &hidden
    && let Some(piece) = release(&mut unsent, true, secrets)
    && sender.send(DataKind::Binary, &piece).await.is_err()
  {
    return;
  }
  let _ = sender.finish().await;
}

#[cfg(test)]
mod tests {
  use super::*;

  /// An answer goes on an event at a time, each redacted whole, so a value
  /// split across chunks still never leaves the machine.
  #[test]
  fn answers_are_redacted_an_event_at_a_time() {
    let secrets = Secrets::new(Vec::new()).redacting("SHOP_PASSWORD", vec!["correct-horse-battery".to_owned()]);
    let mut held = b"event: message\ndata: {\"text\": \"textbox \\\"API token\\\": correct-ho".to_vec();
    assert_eq!(release(&mut held, false, &secrets), None, "half an event waits");
    held.extend_from_slice(b"rse-battery\"}\n\nevent: message\ndata: {\"te");
    let first = String::from_utf8(release(&mut held, false, &secrets).unwrap()).unwrap();
    assert!(!first.contains("correct-horse-battery"), "{first}");
    assert!(first.contains("<secret>SHOP_PASSWORD</secret>"), "{first}");
    assert!(first.ends_with("\n\n"));
    assert_eq!(held, b"event: message\ndata: {\"te");
    held.extend_from_slice(b"xt\": \"done\"}");
    let rest = String::from_utf8(release(&mut held, true, &secrets).unwrap()).unwrap();
    assert_eq!(rest, "event: message\ndata: {\"text\": \"done\"}");
    assert_eq!(held, b"");
    let mut plain = b"{\"jsonrpc\":\"2.0\",\"result\":\"correct-horse-battery\"}".to_vec();
    let whole = String::from_utf8(release(&mut plain, true, &secrets).unwrap()).unwrap();
    assert!(
      !whole.contains("correct-horse-battery"),
      "a JSON answer is redacted whole: {whole}"
    );
  }

  #[tokio::test]
  async fn wland_bridge_relays_binary_frames_and_reports_inbound_activity() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ferricheck_core::mux::{Outgoing, Streams, WLAND_WINDOW_BYTES, decode_data};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.unwrap();
      let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
      let msg = ws.next().await.unwrap().unwrap();
      let Message::Binary(data) = msg else {
        panic!("expected binary message, got {msg:?}");
      };
      assert_eq!(&data[..], b"\x01\x02\x03input");
      ws.send(Message::Binary(Bytes::from_static(b"\x09\x08frame")))
        .await
        .unwrap();
      let _ = ws.close(None).await;
    });

    let (out_tx, mut out_rx) = mpsc::channel(16);
    let streams = Streams::new(out_tx, 8);
    let (sender, receiver) = streams.open_with_window(1, 128, WLAND_WINDOW_BYTES).unwrap();
    let activity = Arc::new(AtomicUsize::new(0));
    let on_activity: ActivityCallback = {
      let activity = activity.clone();
      Arc::new(move || {
        activity.fetch_add(1, Ordering::Relaxed);
      })
    };
    let local = super::super::local_client().unwrap();
    let bridge = tokio::spawn(run(
      Endpoint::Wland {
        url: format!("ws://{addr}/ws"),
      },
      local,
      None,
      (sender, receiver),
      None,
      Some(on_activity),
    ));

    streams.deliver(
      1,
      ferricheck_core::mux::Chunk {
        kind: DataKind::Binary,
        payload: Bytes::from_static(b"\x01\x02\x03input"),
      },
    );

    let mut received_frame = None;
    while let Some(out) = tokio::time::timeout(std::time::Duration::from_secs(5), out_rx.recv())
      .await
      .unwrap()
    {
      if let Outgoing::Data(raw) = out
        && let Some((1, DataKind::Binary, payload)) = decode_data(&raw)
      {
        received_frame = Some(payload.to_vec());
        break;
      }
    }
    assert_eq!(received_frame.as_deref(), Some(&b"\x09\x08frame"[..]));
    assert_eq!(activity.load(Ordering::Relaxed), 1);
    bridge.await.unwrap();
    server.await.unwrap();
  }
}
