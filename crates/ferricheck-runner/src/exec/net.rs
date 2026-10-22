//! Opening a connection to a check's target: directly, under the runner's
//! reachability policy, or through the proxy `HTTPS_PROXY`, `HTTP_PROXY`
//! and `NO_PROXY` name, which is how a runner inside a corporate network
//! reaches the internet.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::time::Instant;

use base64::Engine as _;
use ferricheck_core::detail::FailureKind;
use http::HeaderValue;
use hyper_util::client::proxy::matcher::Matcher;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::exec::Context;
use crate::exec::http::elapsed_ms;

/// The most a proxy's answer to `CONNECT` may take up.
const MAX_CONNECT_RESPONSE: usize = 8 * 1024;

/// What a connection attempt reached, as it reaches it, so a timeout still
/// reports how far it got.
#[derive(Debug, Clone, Copy)]
pub enum Event {
  /// Milliseconds the name lookup took.
  Resolved(u32),
  /// The address connected to: the target's, or the proxy's.
  Remote(SocketAddr),
  /// Milliseconds the connection took, a proxy's tunnel included.
  Connected(u32),
}

pub struct Dialed {
  pub stream: TcpStream,
  pub via: Via,
}

/// How a connection reaches the target.
pub enum Via {
  /// Straight to it, or through a proxy's tunnel, which looks the same.
  Direct,
  /// Plain HTTP to a proxy: the request names its whole target, and
  /// carries this `Proxy-Authorization` when the proxy URL has credentials.
  Forward { auth: Option<HeaderValue> },
}

/// The proxy settings the runner started with, read once.
pub struct Proxies(Matcher);

impl Proxies {
  #[must_use]
  pub fn from_env() -> Self {
    Self(Matcher::from_env())
  }

  #[cfg(test)]
  #[must_use]
  pub fn none() -> Self {
    Self(Matcher::builder().build())
  }

  /// Every connection through `proxy`, whatever the environment says.
  #[must_use]
  pub fn all(proxy: &str) -> Self {
    Self(Matcher::builder().all(proxy.to_owned()).build())
  }

  /// Whether a connection to `host:port` goes through one of these.
  #[must_use]
  pub fn intercepts(&self, https: bool, host: &str, port: u16) -> bool {
    self.intercept(https, host, port).is_some()
  }

  fn intercept(&self, https: bool, host: &str, port: u16) -> Option<hyper_util::client::proxy::matcher::Intercept> {
    let host = if host.contains(':') {
      format!("[{host}]")
    } else {
      host.to_owned()
    };
    let scheme = if https { "https" } else { "http" };
    let uri: http::Uri = format!("{scheme}://{host}:{port}/").parse().ok()?;
    self.0.intercept(&uri)
  }
}

impl std::fmt::Debug for Proxies {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    self.0.fmt(f)
  }
}

pub type Failure = (FailureKind, String);

/// Connects to `host:port` for an HTTP (`https` false) or TLS connection.
pub async fn dial(
  ctx: &Context,
  https: bool,
  host: &str,
  port: u16,
  note: &mut (dyn FnMut(Event) + Send),
) -> Result<Dialed, Failure> {
  let started = Instant::now();
  let Some(proxy) = ctx.proxies.intercept(https, host, port) else {
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
      .await
      .map_err(|e| (FailureKind::Dns, format!("DNS lookup failed for {host}: {e}")))?
      .collect();
    note(Event::Resolved(elapsed_ms(started)));
    let address = addresses
      .into_iter()
      .find(|addr| ctx.policy.allows(addr.ip()))
      .ok_or_else(|| {
        (
          FailureKind::Dns,
          format!("{host} resolves only to addresses this runner may not reach"),
        )
      })?;
    note(Event::Remote(address));
    let connect_start = Instant::now();
    let stream = TcpStream::connect(address)
      .await
      .map_err(|e| (FailureKind::Connect, format!("could not connect to {address}: {e}")))?;
    note(Event::Connected(elapsed_ms(connect_start)));
    return Ok(Dialed {
      stream,
      via: Via::Direct,
    });
  };

  if !ctx.policy.allow_private {
    // The proxy resolves the name itself, so the runner checks every
    // address the name has rather than the one it would have picked.
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
      .await
      .map_err(|e| {
        (
          FailureKind::Dns,
          format!("DNS lookup failed for {host}, which this runner checks before using its proxy: {e}"),
        )
      })?
      .collect();
    if addresses.iter().any(|addr| !ctx.policy.allows(addr.ip())) {
      return Err((
        FailureKind::Dns,
        format!("{host} resolves to an address this runner may not reach"),
      ));
    }
  }

  let uri = proxy.uri();
  if uri.scheme_str() != Some("http") {
    return Err((
      FailureKind::Runner,
      format!("the proxy {uri} is not an http:// proxy, the only kind checks can use"),
    ));
  }
  let proxy_host = uri
    .host()
    .ok_or_else(|| (FailureKind::Runner, "the proxy URL has no host".to_owned()))?
    .trim_matches(['[', ']']);
  let proxy_port = uri.port_u16().unwrap_or(80);
  let proxy_address = tokio::net::lookup_host((proxy_host, proxy_port))
    .await
    .map_err(|e| {
      (
        FailureKind::Dns,
        format!("DNS lookup failed for the proxy {proxy_host}: {e}"),
      )
    })?
    .next()
    .ok_or_else(|| (FailureKind::Dns, format!("the proxy {proxy_host} has no address")))?;
  note(Event::Resolved(elapsed_ms(started)));
  note(Event::Remote(proxy_address));
  let connect_start = Instant::now();
  let mut stream = TcpStream::connect(proxy_address).await.map_err(|e| {
    (
      FailureKind::Connect,
      format!("could not connect to the proxy {proxy_address}: {e}"),
    )
  })?;
  let auth = proxy.basic_auth().cloned().or_else(|| {
    proxy.raw_auth().and_then(|(user, password)| {
      let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
      HeaderValue::from_str(&format!("Basic {token}")).ok()
    })
  });
  if !https {
    note(Event::Connected(elapsed_ms(connect_start)));
    return Ok(Dialed {
      stream,
      via: Via::Forward { auth },
    });
  }
  tunnel(&mut stream, host, port, auth.as_ref()).await?;
  note(Event::Connected(elapsed_ms(connect_start)));
  Ok(Dialed {
    stream,
    via: Via::Direct,
  })
}

/// Asks the proxy for a tunnel to `host:port` with `CONNECT`.
async fn tunnel(stream: &mut TcpStream, host: &str, port: u16, auth: Option<&HeaderValue>) -> Result<(), Failure> {
  let authority = if host.contains(':') {
    format!("[{host}]:{port}")
  } else {
    format!("{host}:{port}")
  };
  let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
  if let Some(auth) = auth.and_then(|value| value.to_str().ok()) {
    let _ = write!(request, "Proxy-Authorization: {auth}\r\n");
  }
  request.push_str("\r\n");
  let failed = |e: std::io::Error| (FailureKind::Connect, format!("the proxy dropped the tunnel: {e}"));
  stream.write_all(request.as_bytes()).await.map_err(failed)?;
  let mut response = Vec::new();
  let mut buf = [0_u8; 1024];
  while !response.windows(4).any(|w| w == b"\r\n\r\n") {
    if response.len() > MAX_CONNECT_RESPONSE {
      return Err((
        FailureKind::Connect,
        "the proxy's answer to CONNECT never ended".to_owned(),
      ));
    }
    let n = stream.read(&mut buf).await.map_err(failed)?;
    if n == 0 {
      return Err((
        FailureKind::Connect,
        "the proxy closed the connection instead of opening a tunnel".to_owned(),
      ));
    }
    response.extend_from_slice(&buf[..n]);
  }
  let head = String::from_utf8_lossy(&response);
  let status_line = head.lines().next().unwrap_or_default();
  let status = status_line.split_whitespace().nth(1).unwrap_or_default();
  if status == "200" {
    Ok(())
  } else {
    Err((
      FailureKind::Connect,
      format!("the proxy refused a tunnel to {authority}: {}", status_line.trim()),
    ))
  }
}
