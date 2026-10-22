//! A client's stream, bridged to the session's endpoint on this machine:
//! a CDP WebSocket message for message, or one MCP request and its answer.
//! Each direction runs on its own, so neither waits on the other.

use bytes::Bytes;
use ferricheck_core::SessionKind;
use ferricheck_core::mux::{DataKind, HttpRequestHead, Incoming, StreamReceiver, StreamSender};
use ferricheck_core::session::{MCP_REQUEST_HEADERS, MCP_RESPONSE_HEADERS};
use futures::{SinkExt as _, StreamExt as _};
use tokio_tungstenite::tungstenite::Message;

/// Where a session's clients are served on this machine.
#[derive(Clone)]
pub(crate) enum Endpoint {
  /// The browser's `DevTools` WebSocket, token included.
  Cdp { url: String },
  /// The MCP server, and the bearer token it wants.
  Mcp { url: String, token: String },
}

impl Endpoint {
  pub(crate) const fn kind(&self) -> SessionKind {
    match self {
      Self::Cdp { .. } => SessionKind::Cdp,
      Self::Mcp { .. } => SessionKind::Mcp,
    }
  }
}

pub(crate) async fn run(
  endpoint: Endpoint,
  local: reqwest::Client,
  request: Option<HttpRequestHead>,
  sender: StreamSender,
  receiver: StreamReceiver,
) {
  match endpoint {
    Endpoint::Cdp { url } => cdp(&url, &local, sender, receiver).await,
    Endpoint::Mcp { url, token } => mcp(&url, &token, &local, request, sender, receiver).await,
  }
}

async fn cdp(url: &str, local: &reqwest::Client, sender: StreamSender, mut receiver: StreamReceiver) {
  let http = url.replacen("ws://", "http://", 1);
  let socket = match ferricheck_core::recording::websocket(local.get(http)).await {
    Ok(socket) => socket,
    Err(error) => {
      tracing::warn!(error = %format!("{error:#}"), "could not reach the session's browser");
      sender
        .abort(&format!("could not reach the session's browser: {error:#}"))
        .await;
      return;
    },
  };
  let (mut sink, mut stream) = socket.split();
  let down = async move {
    while let Some(incoming) = receiver.recv().await {
      let message = match incoming {
        Incoming::Data(chunk) => match chunk.kind {
          DataKind::Text => match String::from_utf8(chunk.payload.to_vec()) {
            Ok(text) => Message::Text(text.into()),
            Err(_) => break,
          },
          DataKind::Binary | DataKind::Bytes => Message::Binary(chunk.payload),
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
  sender: StreamSender,
  receiver: StreamReceiver,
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
  while let Some(chunk) = answer.next().await {
    let Ok(chunk) = chunk else {
      return;
    };
    if sender.send(DataKind::Binary, &chunk).await.is_err() {
      return;
    }
  }
  let _ = sender.finish().await;
}
