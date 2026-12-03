//! A job's egress proxy: a listener on loopback that every connection the
//! job makes leaves through, open only to whoever holds the job's own
//! credentials, so another process on the machine cannot borrow its way
//! out. It speaks HTTP (`CONNECT` for anything, the absolute form for plain
//! HTTP) and SOCKS5, names resolved on the far side, and hands each
//! connection to its upstream: the tunnel the job names, through the
//! control plane to one of the tunnel's agents, or straight out under the
//! runner's reachability policy. TLS passes through untouched.

use std::convert::Infallible;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use ferricheck_core::mux::{Control, Handlers, Streams, Tungstenite, drive, pump};
use ferricheck_core::tunnel::{
  Halves, JOB_STREAMS, OPEN_TIMEOUT, Opened, Refusal, connect, literal, normalize_host, refuse_open,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri, header};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt as _, Empty, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use parking_lot::{Mutex, RwLock};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::client::ControlPlane;
use crate::exec::Context;

/// How long a client has to say what it wants before it is dropped.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a direct connection may take to open.
const DIAL: Duration = Duration::from_secs(10);
/// How long a job waits for its tunnel's answer: the control plane's own
/// wait for the agent, and the hop to it.
const TUNNEL_PATIENCE: Duration = Duration::from_secs(OPEN_TIMEOUT.as_secs() + 5);
const SOCKS_VERSION: u8 = 5;

/// Where a job's connections go once the proxy has them.
pub enum Upstream {
  /// Through the tunnel the job names.
  Tunnel(Arc<TunnelSocket>),
  /// Straight out, refusing what the runner's policy refuses: private
  /// addresses, unless the runner may reach them.
  Direct(Box<Context>),
  /// Through the customer's own proxy, which the runner's policy holds as
  /// it would any host; the proxy resolves and reaches the target.
  Proxy(Box<Chained>),
}

/// The customer's proxy a session's connections leave through.
pub struct Chained {
  pub ctx: Context,
  pub proxy: ferricheck_core::session::SessionProxy,
  /// `user:password`, when the proxy asks for them.
  pub credentials: Option<String>,
}

impl Chained {
  async fn connect(&self, host: &str, port: u16) -> Result<TcpStream, Refusal> {
    let mut stream = direct(&self.ctx, &self.proxy.host, self.proxy.port)
      .await
      .map_err(|refusal| Refusal::new(refusal.opened, format!("the session's proxy: {}", refusal.reason)))?;
    let handshake = async {
      match self.proxy.scheme {
        ferricheck_core::session::ProxyScheme::Http => {
          http_connect(&mut stream, host, port, self.credentials.as_deref()).await
        },
        ferricheck_core::session::ProxyScheme::Socks5 => {
          socks_connect(&mut stream, host, port, self.credentials.as_deref()).await
        },
      }
    };
    match tokio::time::timeout(TUNNEL_PATIENCE, handshake).await {
      Ok(Ok(())) => Ok(stream),
      Ok(Err(refusal)) => Err(refusal),
      Err(_) => Err(Refusal::new(
        Opened::TimedOut,
        format!(
          "the session's proxy did not open {host}:{port} within {} s",
          TUNNEL_PATIENCE.as_secs()
        ),
      )),
    }
  }
}

/// The proxy's own trouble, as a refusal naming it.
fn proxy_refused(opened: Opened, what: &str) -> Refusal {
  Refusal::new(opened, format!("the session's proxy {what}"))
}

/// Number of bytes from `next` needed to complete `\r\n\r\n` when appended to
/// `head`, including boundaries straddling the end of `head` and start of `next`.
fn find_header_end(head: &[u8], next: &[u8]) -> Option<usize> {
  let overlap = head.len().min(3);
  let tail = &head[head.len() - overlap..];
  for i in 0..next.len() {
    let at = |offset: usize| {
      if offset < overlap {
        tail[offset]
      } else {
        next[offset - overlap]
      }
    };
    let end = overlap + i + 1;
    if end >= 4 && at(end - 4) == b'\r' && at(end - 3) == b'\n' && at(end - 2) == b'\r' && at(end - 1) == b'\n' {
      return Some(i + 1);
    }
  }
  None
}

/// Whether `host` is a valid IP literal or ASCII hostname with no CRLF,
/// control characters, whitespace, or URI/authority delimiters.
fn valid_host(host: &str) -> bool {
  if host.is_empty() || host.len() > 255 {
    return false;
  }
  if host.parse::<IpAddr>().is_ok() {
    return true;
  }
  !host.starts_with('.')
    && !host.contains("..")
    && host
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// `CONNECT host:port` to an HTTP proxy, read up to the end of its answer's
/// head and no further, so the target's first bytes stay on the stream.
async fn http_connect(stream: &mut TcpStream, host: &str, port: u16, credentials: Option<&str>) -> Result<(), Refusal> {
  if !valid_host(host) {
    return Err(proxy_refused(Opened::Refused, "refused an invalid host"));
  }
  let authority = if host.contains(':') {
    format!("[{host}]:{port}")
  } else {
    format!("{host}:{port}")
  };
  let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
  if let Some(credentials) = credentials {
    let basic = base64::engine::general_purpose::STANDARD.encode(credentials);
    let _ = write!(request, "Proxy-Authorization: Basic {basic}\r\n");
  }
  request.push_str("\r\n");
  let lost = |error: std::io::Error| proxy_refused(Opened::Unreachable, &format!("dropped the connection: {error}"));
  stream.write_all(request.as_bytes()).await.map_err(lost)?;
  let mut head = Vec::with_capacity(256);
  let mut buf = [0u8; 4096];
  while !head.ends_with(b"\r\n\r\n") {
    if head.len() > 16 * 1024 {
      return Err(proxy_refused(Opened::Unreachable, "answered with a head too long"));
    }
    // Peek ahead so we consume up to the exact end of the HTTP response head
    // in one or two reads without swallowing the target's initial bytes.
    let peeked = stream.peek(&mut buf).await.map_err(lost)?;
    if peeked == 0 {
      return Err(proxy_refused(Opened::Unreachable, "closed the connection"));
    }
    let slice = &buf[..peeked];
    let take = find_header_end(&head, slice).unwrap_or(peeked);
    if head.len() + take > 16 * 1024 + 4 {
      return Err(proxy_refused(Opened::Unreachable, "answered with a head too long"));
    }
    let start = head.len();
    head.resize(start + take, 0);
    stream.read_exact(&mut head[start..]).await.map_err(lost)?;
  }
  let line = String::from_utf8_lossy(&head);
  let status = line
    .split_whitespace()
    .nth(1)
    .and_then(|code| code.parse::<u16>().ok())
    .unwrap_or(0);
  match status {
    200..=299 => Ok(()),
    407 => Err(proxy_refused(Opened::Refused, "refused its credentials (407)")),
    403 => Err(proxy_refused(Opened::Refused, &format!("refused {authority} (403)"))),
    504 => Err(proxy_refused(
      Opened::TimedOut,
      &format!("timed out reaching {authority} (504)"),
    )),
    status => Err(proxy_refused(
      Opened::Unreachable,
      &format!("could not open {authority} ({status})"),
    )),
  }
}

/// A SOCKS5 `CONNECT` by name, so the proxy resolves it, with RFC 1929
/// credentials when there are some.
async fn socks_connect(
  stream: &mut TcpStream,
  host: &str,
  port: u16,
  credentials: Option<&str>,
) -> Result<(), Refusal> {
  let lost = |error: std::io::Error| proxy_refused(Opened::Unreachable, &format!("dropped the connection: {error}"));
  let method = if credentials.is_some() { 2 } else { 0 };
  stream.write_all(&[SOCKS_VERSION, 1, method]).await.map_err(lost)?;
  let mut chosen = [0u8; 2];
  stream.read_exact(&mut chosen).await.map_err(lost)?;
  if chosen[0] != SOCKS_VERSION || chosen[1] != method {
    return Err(proxy_refused(
      Opened::Refused,
      "would not take the session's way of signing in",
    ));
  }
  if let Some(credentials) = credentials {
    let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
    let (Ok(user_len), Ok(password_len)) = (u8::try_from(user.len()), u8::try_from(password.len())) else {
      return Err(proxy_refused(
        Opened::Refused,
        "credentials are longer than SOCKS5 allows",
      ));
    };
    let mut auth = vec![1, user_len];
    auth.extend(user.as_bytes());
    auth.push(password_len);
    auth.extend(password.as_bytes());
    stream.write_all(&auth).await.map_err(lost)?;
    let mut verdict = [0u8; 2];
    stream.read_exact(&mut verdict).await.map_err(lost)?;
    if verdict[1] != 0 {
      return Err(proxy_refused(Opened::Refused, "refused its credentials"));
    }
  }
  let Ok(name_len) = u8::try_from(host.len()) else {
    return Err(proxy_refused(Opened::Unreachable, "cannot be given a name that long"));
  };
  let mut request = vec![SOCKS_VERSION, 1, 0, 3, name_len];
  request.extend(host.as_bytes());
  request.extend(port.to_be_bytes());
  stream.write_all(&request).await.map_err(lost)?;
  let mut reply = [0u8; 4];
  stream.read_exact(&mut reply).await.map_err(lost)?;
  let bound = match reply[3] {
    1 => 4,
    4 => 16,
    3 => usize::from(stream.read_u8().await.map_err(lost)?),
    _ => {
      return Err(proxy_refused(
        Opened::Unreachable,
        "answered in a form SOCKS5 does not have",
      ));
    },
  };
  read_vec(stream, bound + 2).await.map_err(lost)?;
  match reply[1] {
    0 => Ok(()),
    2 => Err(proxy_refused(Opened::Refused, &format!("refused {host}:{port}"))),
    6 => Err(proxy_refused(
      Opened::TimedOut,
      &format!("timed out reaching {host}:{port}"),
    )),
    code => Err(proxy_refused(
      Opened::Unreachable,
      &format!("could not reach {host}:{port} (SOCKS reply {code})"),
    )),
  }
}

/// A connection the upstream opened.
pub enum Connection {
  Stream(Halves),
  Tcp(TcpStream),
}

impl Connection {
  /// Joins the connection to a client's until both are done.
  async fn join<S>(self, client: S)
  where
    S: AsyncRead + AsyncWrite + Send + Unpin,
  {
    match self {
      Self::Stream((sender, receiver)) => {
        pump(client, sender, receiver).await;
      },
      Self::Tcp(mut target) => {
        let mut client = client;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut target).await;
      },
    }
  }

  /// The connection as something an HTTP client can talk over.
  fn into_io(self, stop: CancellationToken) -> Box<dyn Io> {
    match self {
      Self::Tcp(stream) => Box::new(stream),
      Self::Stream((sender, receiver)) => {
        let (near, far) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
          tokio::select! {
            _ = pump(far, sender, receiver) => {},
            () = stop.cancelled() => {},
          }
        });
        Box::new(near)
      },
    }
  }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

impl Upstream {
  async fn connect(&self, host: &str, port: u16) -> Result<Connection, Refusal> {
    match self {
      Self::Tunnel(socket) => socket.connect(host, port).await.map(Connection::Stream),
      Self::Direct(ctx) => direct(ctx, host, port).await.map(Connection::Tcp),
      Self::Proxy(chained) => chained.connect(host, port).await.map(Connection::Tcp),
    }
  }
}

/// A job's socket to the control plane for its tunnel, opened when the
/// first connection needs it and again after it drops.
pub struct TunnelSocket {
  plane: ControlPlane,
  job: Uuid,
  live: tokio::sync::Mutex<Option<(Arc<Streams>, CancellationToken)>>,
  /// Lock-free permanent close token cancelled unconditionally by [`Self::close`].
  closed: CancellationToken,
  /// Connections the tunnel had no agent for.
  no_agent: std::sync::atomic::AtomicU32,
}

impl TunnelSocket {
  #[must_use]
  pub fn new(plane: ControlPlane, job: Uuid) -> Arc<Self> {
    Arc::new(Self {
      plane,
      job,
      live: tokio::sync::Mutex::new(None),
      closed: CancellationToken::new(),
      no_agent: std::sync::atomic::AtomicU32::new(0),
    })
  }

  /// Whether a connection the job tried found no agent of its tunnel, so a
  /// failure says the agent was gone rather than that the target was down.
  #[must_use]
  pub fn missed_agent(&self) -> bool {
    self.no_agent.load(std::sync::atomic::Ordering::Relaxed) > 0
  }

  async fn streams(&self) -> anyhow::Result<Arc<Streams>> {
    if self.closed.is_cancelled() {
      anyhow::bail!("the tunnel socket was closed");
    }
    let mut live = self.live.lock().await;
    if self.closed.is_cancelled() {
      anyhow::bail!("the tunnel socket was closed");
    }
    if let Some((streams, closed)) = live.as_ref()
      && !closed.is_cancelled()
    {
      return Ok(streams.clone());
    }
    let socket = tokio::select! {
      biased;
      () = self.closed.cancelled() => anyhow::bail!("the tunnel socket was closed"),
      socket = self.plane.tunnel_socket(self.job) => socket?,
    };
    if self.closed.is_cancelled() {
      anyhow::bail!("the tunnel socket was closed");
    }
    let (out, outgoing) = mpsc::channel(1024);
    let streams = Streams::new(out, JOB_STREAMS);
    let closed = self.closed.child_token();
    let (held, ended) = (streams.clone(), closed.clone());
    tokio::spawn(async move {
      let (_texts, texts) = mpsc::channel(1);
      let handlers = Handlers {
        open: |control: Control| refuse_open(&held, &control),
        text: |_: String| {},
      };
      drive(
        Tungstenite,
        socket,
        held.clone(),
        outgoing,
        texts,
        handlers,
        ended.clone(),
      )
      .await;
      ended.cancel();
    });
    *live = Some((streams.clone(), closed));
    Ok(streams)
  }

  async fn connect(&self, host: &str, port: u16) -> Result<Halves, Refusal> {
    let opened = match self.streams().await {
      Ok(streams) => connect(&streams, host, port, (None, None), TUNNEL_PATIENCE).await,
      Err(error) => Err(Refusal::new(
        Opened::NoAgent,
        format!("the job's tunnel socket could not be opened: {error:#}"),
      )),
    };
    if opened.as_ref().is_err_and(|refusal| refusal.opened == Opened::NoAgent) {
      self.no_agent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    opened
  }
  /// Cancels this tunnel socket and any live tunnel WebSocket immediately.
  fn close(&self) {
    self.closed.cancel();
    if let Ok(live) = self.live.try_lock()
      && let Some((_, closed)) = live.as_ref()
    {
      closed.cancel();
    }
  }
}

impl Drop for TunnelSocket {
  fn drop(&mut self) {
    self.close();
  }
}

/// Opens a connection straight to `host:port`, refusing addresses the
/// runner may not reach. Every address the name has is checked, and only
/// one that passed is dialled, so the name cannot point the check one way
/// and the connection another. Through the runner's own proxy, which
/// resolves the name itself, the name must have no address the runner may
/// not reach.
async fn direct(ctx: &Context, host: &str, port: u16) -> Result<TcpStream, Refusal> {
  let host = normalize_host(host);
  let refused = |what: String| Refusal::new(Opened::Refused, format!("{what}, which this runner may not reach"));
  let addresses: Vec<SocketAddr> = match literal(&host) {
    Some(ip) => vec![SocketAddr::new(ip, port)],
    None => tokio::net::lookup_host((host.as_str(), port))
      .await
      .map_err(|error| Refusal::new(Opened::Unreachable, format!("{host} did not resolve: {error}")))?
      .collect(),
  };
  let allowed: Vec<SocketAddr> = addresses
    .iter()
    .copied()
    .filter(|address| ctx.policy.allows(address.ip()))
    .collect();
  if ctx.proxies.intercepts(true, &host, port) {
    if allowed.len() != addresses.len() {
      return Err(refused(format!("{host} resolves to a private address")));
    }
    let dialed = crate::exec::net::dial(ctx, true, &host, port, &mut |_| {})
      .await
      .map_err(|(_, error)| Refusal::new(Opened::Unreachable, error))?;
    return Ok(dialed.stream);
  }
  if allowed.is_empty() {
    return Err(match addresses.first() {
      Some(address) => refused(format!("{host} is {}", address.ip())),
      None => Refusal::new(Opened::Unreachable, format!("{host} has no address")),
    });
  }
  let mut last = String::new();
  for address in allowed {
    match tokio::time::timeout(DIAL, TcpStream::connect(address)).await {
      Ok(Ok(stream)) => return Ok(stream),
      Ok(Err(error)) => last = format!("could not connect to {address}: {error}"),
      Err(_) => {
        return Err(Refusal::new(
          Opened::TimedOut,
          format!("{address} did not answer within {} s", DIAL.as_secs()),
        ));
      },
    }
  }
  Err(Refusal::new(Opened::Unreachable, last))
}

/// How a job's children and checks reach the proxy.
#[derive(Clone)]
pub struct Settings {
  pub address: SocketAddr,
  pub username: String,
  pub password: String,
}

impl std::fmt::Debug for Settings {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Settings")
      .field("address", &self.address)
      .field("password", &"<redacted>")
      .finish_non_exhaustive()
  }
}

impl Settings {
  /// The proxy as `HTTP_PROXY` and friends name one, credentials included.
  #[must_use]
  pub fn url(&self) -> String {
    format!("http://{}:{}@{}", self.username, self.password, self.address)
  }

  #[must_use]
  pub fn server(&self) -> String {
    format!("http://{}", self.address)
  }

  /// The `proxy` option of a browser context. With no bypass, loopback
  /// leaves through it too, so a tunnel reaching `localhost` on its far
  /// side works.
  #[must_use]
  pub fn context_proxy(&self) -> serde_json::Value {
    serde_json::json!({
      "server": self.server(),
      "username": self.username,
      "password": self.password,
    })
  }
}

struct Shared {
  upstream: RwLock<Arc<Upstream>>,
  upstream_gen: AtomicU64,
  /// `Basic` credentials as a client sends them, and the SOCKS pair.
  basic: String,
  username: String,
  password: String,
}

impl Shared {
  fn upstream(&self) -> (u64, Arc<Upstream>) {
    let generation = self.upstream_gen.load(Ordering::Acquire);
    let upstream = self.upstream.read().clone();
    (generation, upstream)
  }

  fn authorized(&self, headers: &HeaderMap) -> bool {
    headers
      .get(header::PROXY_AUTHORIZATION)
      .and_then(|value| value.to_str().ok())
      .is_some_and(|value| same(value.trim(), &self.basic))
  }

  fn matches(&self, username: &[u8], password: &[u8]) -> bool {
    same_bytes(username, self.username.as_bytes()) & same_bytes(password, self.password.as_bytes())
  }
}

/// Compares in time that depends only on the lengths.
fn same_bytes(given: &[u8], expected: &[u8]) -> bool {
  given.len() == expected.len() && given.iter().zip(expected).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

fn same(given: &str, expected: &str) -> bool {
  same_bytes(given.as_bytes(), expected.as_bytes())
}

/// A job's proxy, listening until it is dropped.
pub struct Egress {
  settings: Settings,
  shared: Arc<Shared>,
  stop: CancellationToken,
  tunnel: Mutex<Option<Arc<TunnelSocket>>>,
}

impl Egress {
  pub async fn start(upstream: Upstream) -> std::io::Result<Self> {
    let tunnel = match &upstream {
      Upstream::Tunnel(socket) => Some(socket.clone()),
      Upstream::Direct(_) | Upstream::Proxy(_) => None,
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let settings = Settings {
      address: listener.local_addr()?,
      username: Uuid::new_v4().simple().to_string(),
      password: Uuid::new_v4().simple().to_string(),
    };
    let basic = format!(
      "Basic {}",
      base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", settings.username, settings.password))
    );
    let shared = Arc::new(Shared {
      upstream: RwLock::new(Arc::new(upstream)),
      upstream_gen: AtomicU64::new(0),
      basic,
      username: settings.username.clone(),
      password: settings.password.clone(),
    });
    let stop = CancellationToken::new();
    tokio::spawn(accept(listener, shared.clone(), stop.clone()));
    Ok(Self {
      settings,
      shared,
      stop,
      tunnel: Mutex::new(tunnel),
    })
  }

  /// Atomically swaps the upstream for all future connections without
  /// restarting the loopback listener. Any previous tunnel socket is closed
  /// immediately so its WebSocket drops cleanly.
  pub fn set_upstream(&self, next: Upstream) {
    let next_tunnel = match &next {
      Upstream::Tunnel(socket) => Some(socket.clone()),
      Upstream::Direct(_) | Upstream::Proxy(_) => None,
    };
    {
      let mut upstream = self.shared.upstream.write();
      *upstream = Arc::new(next);
    }
    self.shared.upstream_gen.fetch_add(1, Ordering::Release);
    let old_tunnel = std::mem::replace(&mut *self.tunnel.lock(), next_tunnel);
    if let Some(old) = old_tunnel {
      old.close();
    }
  }

  #[must_use]
  pub fn settings(&self) -> &Settings {
    &self.settings
  }

  /// Whether the job goes through a tunnel that had no agent for a
  /// connection it tried.
  #[must_use]
  pub fn missed_agent(&self) -> bool {
    self.tunnel.lock().as_ref().is_some_and(|tunnel| tunnel.missed_agent())
  }

  /// Whether the current upstream routes through a tunnel.
  #[must_use]
  pub fn is_tunnel(&self) -> bool {
    self.tunnel.lock().is_some()
  }
}

impl Drop for Egress {
  fn drop(&mut self) {
    self.stop.cancel();
  }
}

async fn accept(listener: TcpListener, shared: Arc<Shared>, stop: CancellationToken) {
  loop {
    let accepted = tokio::select! {
      accepted = listener.accept() => accepted,
      () = stop.cancelled() => return,
    };
    let Ok((stream, _)) = accepted else { continue };
    let _ = stream.set_nodelay(true);
    let (shared, stop) = (shared.clone(), stop.clone());
    tokio::spawn(async move {
      tokio::select! {
        () = serve(stream, shared, stop.clone()) => {},
        () = stop.cancelled() => {},
      }
    });
  }
}

async fn serve(stream: TcpStream, shared: Arc<Shared>, stop: CancellationToken) {
  let mut first = [0u8; 1];
  let peeked = tokio::time::timeout(HANDSHAKE, stream.peek(&mut first)).await;
  if !matches!(peeked, Ok(Ok(1))) {
    return;
  }
  if first[0] == SOCKS_VERSION {
    let _ = socks(stream, &shared).await;
  } else {
    http(stream, shared, stop).await;
  }
}

// ── HTTP ──

type Body = BoxBody<Bytes, hyper::Error>;
type Pool = Arc<
  tokio::sync::Mutex<rustc_hash::FxHashMap<(String, u16), (u64, hyper::client::conn::http1::SendRequest<Incoming>)>>,
>;

fn text(status: StatusCode, message: &str) -> Response<Body> {
  let mut response = Response::new(
    Full::new(Bytes::from(format!("{message}\n")))
      .map_err(|never| match never {})
      .boxed(),
  );
  *response.status_mut() = status;
  response.headers_mut().insert(
    header::CONTENT_TYPE,
    HeaderValue::from_static("text/plain; charset=utf-8"),
  );
  response
}

fn refused(refusal: &Refusal) -> Response<Body> {
  let status = match refusal.opened {
    Opened::Refused => StatusCode::FORBIDDEN,
    Opened::NoAgent => StatusCode::SERVICE_UNAVAILABLE,
    Opened::TimedOut => StatusCode::GATEWAY_TIMEOUT,
    Opened::Connected | Opened::Unreachable => StatusCode::BAD_GATEWAY,
  };
  text(status, &refusal.reason)
}

async fn http(stream: TcpStream, shared: Arc<Shared>, stop: CancellationToken) {
  let pool: Pool = Arc::default();
  let service = hyper::service::service_fn(move |request| handle(request, shared.clone(), pool.clone(), stop.clone()));
  let _ = hyper::server::conn::http1::Builder::new()
    .timer(hyper_util::rt::TokioTimer::new())
    .header_read_timeout(HANDSHAKE)
    .serve_connection(TokioIo::new(stream), service)
    .with_upgrades()
    .await;
}

async fn handle(
  request: Request<Incoming>,
  shared: Arc<Shared>,
  pool: Pool,
  stop: CancellationToken,
) -> Result<Response<Body>, Infallible> {
  if !shared.authorized(request.headers()) {
    let mut response = text(
      StatusCode::PROXY_AUTHENTICATION_REQUIRED,
      "the job's proxy credentials are required",
    );
    response.headers_mut().insert(
      header::PROXY_AUTHENTICATE,
      HeaderValue::from_static("Basic realm=\"ferricheck\""),
    );
    return Ok(response);
  }
  if request.method() == Method::CONNECT {
    return Ok(tunnel(request, shared, stop).await);
  }
  Ok(forward(request, &shared, &pool, &stop).await)
}

fn target(uri: &Uri, default_port: Option<u16>) -> Option<(String, u16)> {
  let authority = uri.authority()?;
  let port = authority.port_u16().or(default_port)?;
  Some((authority.host().trim_matches(['[', ']']).to_owned(), port))
}

/// `CONNECT host:port`: once the upstream has the connection, the client's
/// becomes a plain pipe to it.
async fn tunnel(mut request: Request<Incoming>, shared: Arc<Shared>, stop: CancellationToken) -> Response<Body> {
  let Some((host, port)) = target(request.uri(), None) else {
    return text(StatusCode::BAD_REQUEST, "CONNECT names host:port");
  };
  let (_, upstream) = shared.upstream();
  let connection = match upstream.connect(&host, port).await {
    Ok(connection) => connection,
    Err(refusal) => return refused(&refusal),
  };
  let upgrade = hyper::upgrade::on(&mut request);
  tokio::spawn(async move {
    tokio::select! {
      upgraded = upgrade => {
        if let Ok(upgraded) = upgraded {
          tokio::select! {
            () = connection.join(TokioIo::new(upgraded)) => {},
            () = stop.cancelled() => {},
          }
        }
      },
      () = stop.cancelled() => {},
    }
  });
  Response::new(Empty::new().map_err(|never| match never {}).boxed())
}

/// Headers that describe one hop, not the request: never passed on.
const HOP_BY_HOP: &[&str] = &[
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "proxy-connection",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
];

/// Formats a `Host` header value, bracketing IPv6 literals per RFC 9110.
fn host_header(host: &str, port: u16) -> String {
  if host.contains(':') {
    if port == 80 {
      format!("[{host}]")
    } else {
      format!("[{host}]:{port}")
    }
  } else if port == 80 {
    host.to_owned()
  } else {
    format!("{host}:{port}")
  }
}

/// A plain HTTP request in the absolute form: sent on to its host over a
/// connection the upstream opened, kept for the client's next request to
/// the same host.
async fn forward(
  mut request: Request<Incoming>,
  shared: &Shared,
  pool: &Pool,
  stop: &CancellationToken,
) -> Response<Body> {
  if request.uri().scheme_str() != Some("http") {
    return text(
      StatusCode::BAD_REQUEST,
      "send an absolute http:// URL, or CONNECT for anything else",
    );
  }
  let Some((host, port)) = target(request.uri(), Some(80)) else {
    return text(StatusCode::BAD_REQUEST, "the URL names no host");
  };
  let path = request
    .uri()
    .path_and_query()
    .map_or_else(|| "/".to_owned(), ToString::to_string);
  *request.uri_mut() = match path.parse() {
    Ok(uri) => uri,
    Err(_) => return text(StatusCode::BAD_REQUEST, "the URL's path is not valid"),
  };
  let listed: Vec<String> = request
    .headers()
    .get_all(header::CONNECTION)
    .iter()
    .filter_map(|value| value.to_str().ok())
    .flat_map(|value| value.split(','))
    .map(|name| name.trim().to_ascii_lowercase())
    .collect();
  let headers = request.headers_mut();
  for name in HOP_BY_HOP.iter().copied().map(str::to_owned).chain(listed) {
    headers.remove(name.as_str());
  }
  if !headers.contains_key(header::HOST) {
    let authority = host_header(&host, port);
    if let Ok(value) = HeaderValue::from_str(&authority) {
      headers.insert(header::HOST, value);
    }
  }
  let mut pool = pool.lock().await;
  let key = (host.clone(), port);
  let (generation, upstream) = shared.upstream();
  if pool
    .get(&key)
    .is_none_or(|(kept_gen, sender)| *kept_gen != generation || sender.is_closed())
  {
    let connection = match upstream.connect(&host, port).await {
      Ok(connection) => connection,
      Err(refusal) => return refused(&refusal),
    };
    match hyper::client::conn::http1::handshake(TokioIo::new(connection.into_io(stop.clone()))).await {
      Ok((sender, driver)) => {
        let stop = stop.clone();
        tokio::spawn(async move {
          tokio::select! {
            _ = driver => {},
            () = stop.cancelled() => {},
          }
        });
        pool.insert(key.clone(), (generation, sender));
      },
      Err(error) => {
        return text(
          StatusCode::BAD_GATEWAY,
          &format!("{host}:{port} did not speak HTTP: {error}"),
        );
      },
    }
  }
  let Some((_, sender)) = pool.get_mut(&key) else {
    return text(StatusCode::BAD_GATEWAY, "the connection was lost");
  };
  if sender.ready().await.is_err() {
    pool.remove(&key);
    return text(StatusCode::BAD_GATEWAY, &format!("{host}:{port} closed the connection"));
  }
  match sender.send_request(request).await {
    Ok(response) => response.map(http_body_util::BodyExt::boxed),
    Err(error) => {
      pool.remove(&key);
      text(
        StatusCode::BAD_GATEWAY,
        &format!("{host}:{port} did not answer: {error}"),
      )
    },
  }
}

// ── SOCKS5 (RFC 1928, with RFC 1929 credentials) ──

/// The reply to a SOCKS request, by how its connection went.
const fn socks_code(opened: Opened) -> u8 {
  match opened {
    Opened::Connected => 0,
    Opened::NoAgent => 1,
    Opened::Refused => 2,
    Opened::Unreachable => 4,
    Opened::TimedOut => 6,
  }
}

async fn socks_reply(stream: &mut TcpStream, code: u8) -> std::io::Result<()> {
  stream.write_all(&[SOCKS_VERSION, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

async fn read_vec(stream: &mut TcpStream, len: usize) -> std::io::Result<Vec<u8>> {
  let mut bytes = vec![0u8; len];
  stream.read_exact(&mut bytes).await?;
  Ok(bytes)
}

/// The greeting, the credentials and the request; the target when the
/// client asked to connect somewhere with the job's credentials.
async fn socks_handshake(stream: &mut TcpStream, shared: &Shared) -> std::io::Result<Option<(String, u16)>> {
  let mut head = [0u8; 2];
  stream.read_exact(&mut head).await?;
  let methods = read_vec(stream, usize::from(head[1])).await?;
  if !methods.contains(&2) {
    stream.write_all(&[SOCKS_VERSION, 0xff]).await?;
    return Ok(None);
  }
  stream.write_all(&[SOCKS_VERSION, 2]).await?;
  let mut version = [0u8; 2];
  stream.read_exact(&mut version).await?;
  let username = read_vec(stream, usize::from(version[1])).await?;
  let length = stream.read_u8().await?;
  let password = read_vec(stream, usize::from(length)).await?;
  if version[0] != 1 || !shared.matches(&username, &password) {
    stream.write_all(&[1, 1]).await?;
    return Ok(None);
  }
  stream.write_all(&[1, 0]).await?;
  let mut request = [0u8; 4];
  stream.read_exact(&mut request).await?;
  let (host, valid) = match request[3] {
    1 => {
      let mut octets = [0u8; 4];
      stream.read_exact(&mut octets).await?;
      (IpAddr::V4(Ipv4Addr::from(octets)).to_string(), true)
    },
    3 => {
      let length = stream.read_u8().await?;
      let raw = read_vec(stream, usize::from(length)).await?;
      match String::from_utf8(raw) {
        Ok(name) if valid_host(&name) => (name, true),
        _ => (String::new(), false),
      }
    },
    4 => {
      let mut octets = [0u8; 16];
      stream.read_exact(&mut octets).await?;
      (IpAddr::V6(Ipv6Addr::from(octets)).to_string(), true)
    },
    _ => {
      socks_reply(stream, 8).await?;
      return Ok(None);
    },
  };
  let port = stream.read_u16().await?;
  if request[0] != SOCKS_VERSION || request[1] != 1 {
    socks_reply(stream, 7).await?;
    return Ok(None);
  }
  if !valid {
    socks_reply(stream, 2).await?;
    return Ok(None);
  }
  Ok(Some((host, port)))
}

async fn socks(mut stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
  let Ok(handshake) = tokio::time::timeout(HANDSHAKE, socks_handshake(&mut stream, shared)).await else {
    return Ok(());
  };
  let Some((host, port)) = handshake? else {
    return Ok(());
  };
  let (_, upstream) = shared.upstream();
  match upstream.connect(&host, port).await {
    Ok(connection) => {
      socks_reply(&mut stream, 0).await?;
      connection.join(stream).await;
    },
    Err(refusal) => socks_reply(&mut stream, socks_code(refusal.opened)).await?,
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use super::*;
  use crate::exec::net::Proxies;
  use crate::exec::testing::ctx;

  /// An echo server: each connection gets back what it sends.
  async fn echo() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        tokio::spawn(async move {
          let (mut read, mut write) = stream.split();
          let _ = tokio::io::copy(&mut read, &mut write).await;
        });
      }
    });
    address
  }

  /// An HTTP server answering every request with its method, path and
  /// `Host`, keeping connections alive; counts the connections it took.
  async fn site() -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = connections.clone();
    tokio::spawn(async move {
      while let Ok((stream, _)) = listener.accept().await {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move {
          let service = hyper::service::service_fn(|request: Request<Incoming>| async move {
            let host = request
              .headers()
              .get(header::HOST)
              .and_then(|value| value.to_str().ok())
              .unwrap_or_default()
              .to_owned();
            let leaked = request.headers().contains_key(header::PROXY_AUTHORIZATION);
            let body = format!("{} {} host={host} leaked={leaked}", request.method(), request.uri());
            Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(body))))
          });
          let _ = hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .await;
        });
      }
    });
    (address, connections)
  }

  async fn proxy(allow_private: bool) -> Egress {
    Egress::start(Upstream::Direct(Box::new(ctx(allow_private, Proxies::none()))))
      .await
      .unwrap()
  }

  /// Sends raw bytes and reads the answer's head.
  async fn head(stream: &mut TcpStream, request: &str) -> String {
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let mut byte = [0u8; 1];
    while !answer.ends_with(b"\r\n\r\n") {
      if stream.read(&mut byte).await.unwrap() == 0 {
        break;
      }
      answer.push(byte[0]);
    }
    String::from_utf8_lossy(&answer).into_owned()
  }

  fn basic(settings: &Settings) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", settings.username, settings.password))
  }

  #[tokio::test]
  async fn connect_needs_the_job_s_credentials_and_then_pipes_bytes() {
    let target = echo().await;
    let egress = proxy(true).await;
    let settings = egress.settings().clone();
    let mut anonymous = TcpStream::connect(settings.address).await.unwrap();
    let refused = head(
      &mut anonymous,
      &format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n"),
    )
    .await;
    assert!(refused.starts_with("HTTP/1.1 407"), "{refused}");
    assert!(
      refused.to_ascii_lowercase().contains("proxy-authenticate: basic"),
      "{refused}"
    );
    let mut wrong = TcpStream::connect(settings.address).await.unwrap();
    let refused = head(
      &mut wrong,
      &format!("CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic d3Jvbmc6cGFzcw==\r\n\r\n"),
    )
    .await;
    assert!(refused.starts_with("HTTP/1.1 407"), "{refused}");

    let mut stream = TcpStream::connect(settings.address).await.unwrap();
    let opened = head(
      &mut stream,
      &format!(
        "CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic {}\r\n\r\n",
        basic(&settings)
      ),
    )
    .await;
    assert!(opened.starts_with("HTTP/1.1 200"), "{opened}");
    let payload: Vec<u8> = (0..200_000u32).map(|n| (n % 253) as u8).collect();
    let (mut read, mut write) = stream.into_split();
    let sent = payload.clone();
    tokio::spawn(async move { write.write_all(&sent).await.unwrap() });
    let mut back = vec![0u8; payload.len()];
    read.read_exact(&mut back).await.unwrap();
    assert_eq!(back, payload);
  }

  #[tokio::test]
  async fn plain_http_is_forwarded_in_origin_form_over_one_kept_connection() {
    let (site, connections) = site().await;
    let egress = proxy(true).await;
    let settings = egress.settings().clone();
    let client = reqwest::Client::builder()
      .proxy(reqwest::Proxy::http(settings.url()).unwrap())
      .build()
      .unwrap();
    for path in ["/a?x=1", "/b"] {
      let body = client
        .get(format!("http://{site}{path}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
      assert_eq!(body, format!("GET {path} host={site} leaked=false"));
    }
    assert_eq!(
      connections.load(std::sync::atomic::Ordering::SeqCst),
      1,
      "the second request reused the upstream connection"
    );
    let anonymous = reqwest::Client::builder()
      .proxy(reqwest::Proxy::http(settings.server()).unwrap())
      .build()
      .unwrap();
    let refused = anonymous.get(format!("http://{site}/")).send().await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::PROXY_AUTHENTICATION_REQUIRED);
  }

  /// The SOCKS greeting offering credentials, and the credentials: the
  /// method chosen and whether they were taken.
  async fn greet(stream: &mut TcpStream, user: &str, pass: &str) -> [u8; 4] {
    let mut bytes = vec![SOCKS_VERSION, 1, 2, 1, u8::try_from(user.len()).unwrap()];
    bytes.extend(user.as_bytes());
    bytes.push(u8::try_from(pass.len()).unwrap());
    bytes.extend(pass.as_bytes());
    stream.write_all(&bytes).await.unwrap();
    let mut answer = [0u8; 4];
    stream.read_exact(&mut answer).await.unwrap();
    answer
  }

  #[tokio::test]
  async fn socks5_takes_names_and_the_job_s_credentials() {
    let target = echo().await;
    let egress = proxy(true).await;
    let settings = egress.settings().clone();
    let mut stream = TcpStream::connect(settings.address).await.unwrap();
    assert_eq!(
      greet(&mut stream, &settings.username, "wrong").await,
      [SOCKS_VERSION, 2, 1, 1],
      "a wrong password is refused"
    );
    let mut stream = TcpStream::connect(settings.address).await.unwrap();
    assert_eq!(
      greet(&mut stream, &settings.username, &settings.password).await,
      [SOCKS_VERSION, 2, 1, 0]
    );
    let name = b"localhost";
    let mut request = vec![SOCKS_VERSION, 1, 0, 3, u8::try_from(name.len()).unwrap()];
    request.extend(name);
    request.extend(target.port().to_be_bytes());
    stream.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0, "connected by name");
    stream.write_all(b"over socks").await.unwrap();
    let mut back = [0u8; 10];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"over socks");
  }

  #[tokio::test]
  async fn socks5_rejects_crlf_and_invalid_hostnames() {
    let (proxy, asked) = http_proxy().await;
    let egress = chained(ferricheck_core::session::ProxyScheme::Http, proxy, "user:secret").await;
    let settings = egress.settings().clone();
    let invalid: &[&[u8]] = &[
      b"evil.com\r\nX-Injected: 1",
      b"",
      b"evil.com foo",
      b"evil.com/path",
      b"user@evil.com",
      b"evil.com:443",
      b"evil.com\x00.example.com",
      &[0xff, 0xfe],
    ];
    for name in invalid {
      let mut stream = TcpStream::connect(settings.address).await.unwrap();
      assert_eq!(
        greet(&mut stream, &settings.username, &settings.password).await,
        [SOCKS_VERSION, 2, 1, 0]
      );
      let mut request = vec![SOCKS_VERSION, 1, 0, 3, u8::try_from(name.len()).unwrap()];
      request.extend_from_slice(name);
      request.extend(443u16.to_be_bytes());
      stream.write_all(&request).await.unwrap();
      let mut reply = [0u8; 10];
      stream.read_exact(&mut reply).await.unwrap();
      assert_eq!(
        reply[1],
        2,
        "invalid SOCKS5 host {:?} must be refused",
        String::from_utf8_lossy(name)
      );
    }
    assert!(
      asked.lock().is_empty(),
      "upstream HTTP proxy must never receive smuggled hosts: {:?}",
      *asked.lock()
    );
  }

  #[tokio::test]
  async fn dropping_egress_terminates_open_connect_tunnels() {
    let target = echo().await;
    let egress = proxy(true).await;
    let (answer, mut stream) = through_egress(egress.settings(), &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");

    drop(egress);

    let mut eof = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut eof))
      .await
      .expect("tunnel must close promptly when egress drops");
    assert!(matches!(read, Ok(0) | Err(_)), "expected closed tunnel, got {read:?}");
  }

  /// The direct upstream keeps the runner's policy: private addresses are
  /// refused, by address or by a name resolving to one, on every protocol.
  #[tokio::test]
  async fn the_direct_upstream_refuses_private_addresses() {
    let target = echo().await;
    let egress = proxy(false).await;
    let settings = egress.settings().clone();
    for host in [target.to_string(), format!("localhost:{}", target.port())] {
      let mut stream = TcpStream::connect(settings.address).await.unwrap();
      let answer = head(
        &mut stream,
        &format!(
          "CONNECT {host} HTTP/1.1\r\nProxy-Authorization: Basic {}\r\n\r\n",
          basic(&settings)
        ),
      )
      .await;
      assert!(answer.starts_with("HTTP/1.1 403"), "{host}: {answer}");
    }
    let client = reqwest::Client::builder()
      .proxy(reqwest::Proxy::http(settings.url()).unwrap())
      .build()
      .unwrap();
    let refused = client.get(format!("http://{target}/")).send().await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::FORBIDDEN);
    assert!(refused.text().await.unwrap().contains("may not reach"));
  }

  /// A customer's HTTP proxy wanting `user:secret`: answers `CONNECT` by
  /// joining the client to the target, and counts what it was asked.
  async fn http_proxy() -> (SocketAddr, Arc<parking_lot::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let asked = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let seen = asked.clone();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let seen = seen.clone();
        tokio::spawn(async move {
          let mut head = Vec::new();
          let mut byte = [0u8; 1];
          while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).await.unwrap() == 0 {
              return;
            }
            head.push(byte[0]);
          }
          let head = String::from_utf8_lossy(&head).into_owned();
          let target = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
          seen.lock().push(target.clone());
          let expected = base64::engine::general_purpose::STANDARD.encode("user:secret");
          if !head.contains(&format!("Proxy-Authorization: Basic {expected}")) {
            let _ = stream
              .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
              .await;
            return;
          }
          let Ok(mut upstream) = TcpStream::connect(target.as_str()).await else {
            let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            return;
          };
          stream
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .unwrap();
          let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
        });
      }
    });
    (address, asked)
  }

  /// A customer's SOCKS5 proxy wanting `user:secret`, connecting by name.
  async fn socks_proxy() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        tokio::spawn(async move {
          let mut head = [0u8; 2];
          stream.read_exact(&mut head).await.unwrap();
          let methods = read_vec(&mut stream, usize::from(head[1])).await.unwrap();
          if !methods.contains(&2) {
            stream.write_all(&[SOCKS_VERSION, 0xff]).await.unwrap();
            return;
          }
          stream.write_all(&[SOCKS_VERSION, 2]).await.unwrap();
          let mut version = [0u8; 2];
          stream.read_exact(&mut version).await.unwrap();
          let user = read_vec(&mut stream, usize::from(version[1])).await.unwrap();
          let length = stream.read_u8().await.unwrap();
          let password = read_vec(&mut stream, usize::from(length)).await.unwrap();
          if user != b"user" || password != b"secret" {
            stream.write_all(&[1, 1]).await.unwrap();
            return;
          }
          stream.write_all(&[1, 0]).await.unwrap();
          let mut request = [0u8; 5];
          stream.read_exact(&mut request).await.unwrap();
          assert_eq!(request[3], 3, "the proxy is given the name to resolve");
          let name = read_vec(&mut stream, usize::from(request[4])).await.unwrap();
          let port = stream.read_u16().await.unwrap();
          let host = String::from_utf8(name).unwrap();
          let mut upstream = TcpStream::connect((host.as_str(), port)).await.unwrap();
          stream
            .write_all(&[SOCKS_VERSION, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
          let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
        });
      }
    });
    address
  }

  async fn chained(scheme: ferricheck_core::session::ProxyScheme, proxy: SocketAddr, credentials: &str) -> Egress {
    Egress::start(Upstream::Proxy(Box::new(Chained {
      ctx: ctx(true, Proxies::none()),
      proxy: ferricheck_core::session::SessionProxy {
        scheme,
        host: proxy.ip().to_string(),
        port: proxy.port(),
        credentials: Some("PROXY_LOGIN".into()),
      },
      credentials: Some(credentials.into()),
    })))
    .await
    .unwrap()
  }

  async fn through_egress(settings: &Settings, target: &str) -> (String, TcpStream) {
    let mut stream = TcpStream::connect(settings.address).await.unwrap();
    let answer = head(
      &mut stream,
      &format!(
        "CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic {}\r\n\r\n",
        basic(settings)
      ),
    )
    .await;
    (answer, stream)
  }

  #[tokio::test]
  async fn a_session_leaves_through_the_customer_s_http_proxy() {
    let target = echo().await;
    let (proxy, asked) = http_proxy().await;
    let egress = chained(ferricheck_core::session::ProxyScheme::Http, proxy, "user:secret").await;
    let (answer, mut stream) = through_egress(egress.settings(), &format!("localhost:{}", target.port())).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    stream.write_all(b"via proxy").await.unwrap();
    let mut back = [0u8; 9];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"via proxy");
    assert_eq!(
      *asked.lock(),
      [format!("localhost:{}", target.port())],
      "the proxy resolved the name"
    );

    let wrong = chained(ferricheck_core::session::ProxyScheme::Http, proxy, "user:wrong").await;
    let (answer, _) = through_egress(wrong.settings(), &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
  }

  #[tokio::test]
  async fn a_session_leaves_through_the_customer_s_socks5_proxy() {
    let target = echo().await;
    let proxy = socks_proxy().await;
    let egress = chained(ferricheck_core::session::ProxyScheme::Socks5, proxy, "user:secret").await;
    let (answer, mut stream) = through_egress(egress.settings(), &format!("localhost:{}", target.port())).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    stream.write_all(b"over socks").await.unwrap();
    let mut back = [0u8; 10];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"over socks");

    let wrong = chained(ferricheck_core::session::ProxyScheme::Socks5, proxy, "user:wrong").await;
    let (answer, _) = through_egress(wrong.settings(), &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
  }

  /// The proxy is a host like any other to the runner's policy: a runner
  /// that may not reach private addresses does not dial one named as a
  /// proxy.
  #[tokio::test]
  async fn a_proxy_at_a_private_address_is_refused() {
    let (proxy, asked) = http_proxy().await;
    let egress = Egress::start(Upstream::Proxy(Box::new(Chained {
      ctx: ctx(false, Proxies::none()),
      proxy: ferricheck_core::session::SessionProxy {
        scheme: ferricheck_core::session::ProxyScheme::Http,
        host: proxy.ip().to_string(),
        port: proxy.port(),
        credentials: None,
      },
      credentials: None,
    })))
    .await
    .unwrap();
    let (answer, _) = through_egress(egress.settings(), "example.com:443").await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert!(asked.lock().is_empty(), "the proxy was never dialled");
  }

  #[test]
  fn the_context_proxy_carries_credentials_and_bypasses_nothing() {
    let settings = Settings {
      address: "127.0.0.1:4100".parse().unwrap(),
      username: "u".into(),
      password: "p".into(),
    };
    let proxy = settings.context_proxy();
    assert_eq!(proxy["server"], "http://127.0.0.1:4100");
    assert_eq!(proxy["username"], "u");
    assert!(proxy.get("bypass").is_none(), "loopback goes through the proxy");
    assert_eq!(settings.url(), "http://u:p@127.0.0.1:4100");
    assert!(
      !format!("{settings:?}").contains("\"p\""),
      "the password stays out of logs"
    );
  }

  #[test]
  fn host_header_brackets_ipv6_literals() {
    assert_eq!(host_header("example.com", 80), "example.com");
    assert_eq!(host_header("example.com", 8080), "example.com:8080");
    assert_eq!(host_header("127.0.0.1", 80), "127.0.0.1");
    assert_eq!(host_header("127.0.0.1", 3000), "127.0.0.1:3000");
    assert_eq!(host_header("::1", 80), "[::1]");
    assert_eq!(host_header("::1", 8080), "[::1]:8080");
    assert_eq!(host_header("2001:db8::1", 8080), "[2001:db8::1]:8080");
  }

  #[tokio::test]
  async fn set_upstream_swaps_upstream_without_dropping_listener() {
    let target = echo().await;
    let egress = proxy(false).await;
    let settings = egress.settings().clone();

    // Initially private addresses are refused (403).
    let (answer, _) = through_egress(&settings, &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

    // Swap upstream live to allow private addresses without restarting the listener.
    egress.set_upstream(Upstream::Direct(Box::new(ctx(true, Proxies::none()))));

    let (answer, mut stream) = through_egress(&settings, &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    stream.write_all(b"swapped").await.unwrap();
    let mut back = [0u8; 7];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"swapped");

    // Swap back to refusing private addresses; new connections are refused again.
    egress.set_upstream(Upstream::Direct(Box::new(ctx(false, Proxies::none()))));
    let (answer, _) = through_egress(&settings, &target.to_string()).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
  }

  #[tokio::test]
  async fn tunnel_socket_close_cancels_concurrent_and_subsequent_connects() {
    // A listener that accepts connections and stalls the HTTP upgrade forever.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
    let _server = tokio::spawn(async move {
      if let Ok((stream, _)) = listener.accept().await {
        let _ = accepted_tx.send(());
        // Hold the connection open until test finishes.
        std::future::pending::<()>().await;
        drop(stream);
      }
    });

    let plane = ControlPlane::new(format!("http://{addr}").parse().unwrap(), "token", &[]).unwrap();
    let socket = TunnelSocket::new(plane, Uuid::now_v7());

    // Start `streams()` concurrently so it holds `self.live.lock()` while awaiting the stalled handshake.
    let connecting = {
      let socket = socket.clone();
      tokio::spawn(async move { socket.streams().await })
    };
    tokio::time::timeout(Duration::from_secs(2), accepted_rx)
      .await
      .expect("runner must dial the stalled server")
      .unwrap();

    // `close()` must cancel the in-flight connect cleanly without waiting on `self.live`.
    socket.close();
    let result = tokio::time::timeout(Duration::from_secs(2), connecting)
      .await
      .expect("in-flight streams() must abort promptly on close()")
      .unwrap();
    let Err(error) = result else {
      panic!("closed TunnelSocket must return error");
    };
    assert!(
      error.to_string().contains("closed"),
      "error must explain that the tunnel socket was closed: {error:#}"
    );

    // Subsequent calls also fail immediately.
    let again = socket.streams().await;
    assert!(again.is_err());
  }
}
