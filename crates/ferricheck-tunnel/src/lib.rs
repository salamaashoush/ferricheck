//! Outbound private-network tunnel agent (`ferricheck-tunnel` / `ferricheck-runner tunnel`):
//! an agent inside a network that opens TCP connections there for jobs running
//! elsewhere. It only connects out, over a few long-lived sockets to the control
//! plane, and the control plane spreads a tunnel's connections across them and
//! across every agent running with one of the tunnel's keys. The key decides the
//! tunnel; a `--name` is only shown beside the agent.
//!
//! It says goodbye when it is stopped, so the control plane can tell a
//! stop from a loss, and stops for good when told to: an admin dropped it
//! or revoked its key. With `--health-addr` it answers `/healthz` while it
//! runs and `/readyz` while it holds a socket, for orchestrators' probes.
//!
//! Each connection asked for names `host:port`. The agent resolves the
//! name itself and connects only to an address both the tunnel's allowlist
//! (as the control plane sent it) and the agent's own `--allow`, when it
//! has one, admit; it never resolves a name twice, so a name cannot
//! answer one address to the check and another to the connection. With
//! `--allow` set, a control plane that sends a wider list still gets no
//! further.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::mux::{Control, Handlers, Streams, Tungstenite, drive, pump};
use ferricheck_core::recording::Refused;
use ferricheck_core::tunnel::{
  AGENT_PROTOCOL, AGENT_STREAMS, AgentMessage, Allowlist, Opened, Refusal, answer, literal, normalize_host, permitted,
  refuse_open, unless_abandoned,
};
use parking_lot::{Mutex, RwLock};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How long a connection to a target may take to open.
const DIAL: Duration = Duration::from_secs(10);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// How long the sockets stay open after the goodbye: the control plane
/// stops giving them streams once it has it, and those already open finish.
const DRAIN: Duration = Duration::from_secs(1);

/// Alias for [`TunnelConfig`].
pub type Config = TunnelConfig;

#[derive(Debug, Clone, clap::Args)]
pub struct TunnelConfig {
  /// The control plane's base URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  pub url: url::Url,

  /// One of the tunnel's keys (`fct_…`), shown once when it was created.
  /// It decides the tunnel this agent serves.
  #[arg(long, env = "FERRICHECK_TUNNEL_KEY", hide_env_values = true)]
  pub key: String,

  /// What to call this agent's tunnel in its logs and beside it in the web
  /// app. The key decides the tunnel, so after a rename the agent keeps
  /// working and the page shows the name it was started with.
  #[arg(long, env = "FERRICHECK_TUNNEL_NAME")]
  pub name: Option<String>,

  /// Sockets kept to the control plane; the tunnel's traffic is spread
  /// across them, and fewer than this reads degraded.
  #[arg(long, env = "FERRICHECK_TUNNEL_CONNECTIONS", default_value_t = 3,
        value_parser = clap::value_parser!(u8).range(1..=8))]
  pub connections: u8,

  /// What this agent reaches whatever the control plane says, as allowlist
  /// entries (`localhost:3000`, `*.corp.example.com:443`, `10.0.0.0/8:*`),
  /// repeated or space-separated. Without it, the tunnel's allowlist alone
  /// decides.
  #[arg(long = "allow", env = "FERRICHECK_TUNNEL_ALLOW", value_delimiter = ' ')]
  pub allow: Vec<String>,

  /// PEM certificates trusted beside the public roots for the connection
  /// to the control plane: the CA of a proxy that inspects TLS.
  #[arg(long, env = "FERRICHECK_CA_FILE")]
  pub ca_file: Option<PathBuf>,

  /// Where to answer health probes, such as `127.0.0.1:9090`: `/healthz`
  /// while the agent runs, `/readyz` 200 while it holds a socket to the
  /// control plane and 503 otherwise. Off unless given.
  #[arg(long, env = "FERRICHECK_TUNNEL_HEALTH_ADDR")]
  pub health_addr: Option<SocketAddr>,
}

/// Probes an HTTP health endpoint (such as `/readyz`), returning `Ok(status)`
/// on a 2xx response and an error otherwise.
pub async fn healthcheck(url: &url::Url, timeout: Duration) -> anyhow::Result<u16> {
  let client = reqwest::Client::builder()
    .user_agent(concat!("ferricheck-tunnel/", env!("CARGO_PKG_VERSION")))
    .timeout(timeout)
    .build()
    .context("building HTTP client")?;
  let response = client
    .get(url.clone())
    .send()
    .await
    .with_context(|| format!("requesting {url}"))?;
  let status = response.status();
  if status.is_success() {
    Ok(status.as_u16())
  } else {
    anyhow::bail!("{url} returned HTTP {}", status.as_u16());
  }
}

/// `backoff` and up to half again, so agents reconnecting after a control
/// plane restart do not all reconnect at the same instant.
fn jittered(backoff: Duration) -> Duration {
  let half = u64::try_from(backoff.as_millis() / 2).unwrap_or(u64::MAX);
  let bytes = Uuid::new_v4().into_bytes();
  let random = u64::from(u16::from_be_bytes([bytes[0], bytes[1]]));
  backoff + Duration::from_millis(random % (half + 1))
}

/// What every connection of the agent shares.
struct Shared {
  http: reqwest::Client,
  socket: url::Url,
  goodbye: url::Url,
  key: String,
  name: Option<String>,
  agent: Uuid,
  sockets: u8,
  hostname: Option<String>,
  /// The agent's own allowlist, when its operator gave one.
  local: Option<Allowlist>,
  /// The tunnel's allowlist, as the control plane last sent it.
  plane: RwLock<Option<Arc<Allowlist>>>,
  ready: watch::Sender<bool>,
  /// Sockets open to the control plane now.
  live: AtomicUsize,
  /// Why the control plane told the agent to stop, once it did.
  stopped: Mutex<Option<String>>,
  /// Cancelled to close every socket: on shutdown, after the goodbye, or
  /// when the control plane says stop.
  close: CancellationToken,
}

impl Shared {
  fn stop(&self, reason: String) {
    self.stopped.lock().get_or_insert(reason);
    self.close.cancel();
  }
}

/// A running agent.
pub struct Agent {
  shared: Arc<Shared>,
  ready: watch::Receiver<bool>,
  connections: tokio::task::JoinSet<anyhow::Result<()>>,
  shutdown: CancellationToken,
}

impl Agent {
  /// Resolves once a connection has been told the tunnel's allowlist, so
  /// the tunnel carries traffic; an error when the agent gave up first.
  pub async fn ready(&mut self) -> anyhow::Result<()> {
    loop {
      if *self.ready.borrow_and_update() {
        return Ok(());
      }
      tokio::select! {
        changed = self.ready.changed() => changed.context("the agent stopped")?,
        ended = self.connections.join_next() => match ended {
          Some(Ok(Err(error))) => return Err(error),
          Some(Err(error)) => return Err(error.into()),
          Some(Ok(Ok(()))) | None => anyhow::bail!("the agent stopped before it connected"),
        },
      }
    }
  }

  /// Runs until shutdown, saying goodbye first, or until the control plane
  /// refuses it for good (a wrong or revoked key, an agent too old) or
  /// tells it to stop.
  pub async fn wait(mut self) -> anyhow::Result<()> {
    let shared = self.shared.clone();
    let shutdown = self.shutdown.clone();
    let goodbye = async {
      shutdown.cancelled().await;
      if say_goodbye(&shared).await {
        tokio::time::sleep(DRAIN).await;
      }
      shared.close.cancel();
      std::future::pending::<()>().await;
    };
    tokio::pin!(goodbye);
    let mut failed = None;
    loop {
      tokio::select! {
        ended = self.connections.join_next() => match ended {
          Some(Ok(Ok(()))) => {},
          Some(Ok(Err(error))) => {
            failed.get_or_insert(error);
            self.shared.close.cancel();
          },
          Some(Err(error)) => {
            failed.get_or_insert(error.into());
            self.shared.close.cancel();
          },
          None => break,
        },
        () = &mut goodbye => {},
      }
    }
    if let Some(reason) = self.shared.stopped.lock().take() {
      anyhow::bail!("the control plane stopped this agent: {reason}");
    }
    failed.map_or(Ok(()), Err)
  }

  /// Sockets open to the control plane now.
  #[must_use]
  pub fn sockets(&self) -> usize {
    self.shared.live.load(Ordering::Relaxed)
  }
}

/// Tells the control plane the agent is stopping on purpose; whether it
/// heard. A goodbye that does not arrive leaves the agent reading lost,
/// which is all it costs.
async fn say_goodbye(shared: &Shared) -> bool {
  if shared.live.load(Ordering::Relaxed) == 0 {
    return false;
  }
  let sent = shared
    .http
    .post(shared.goodbye.clone())
    .bearer_auth(&shared.key)
    .json(&serde_json::json!({ "agent": shared.agent }))
    .timeout(Duration::from_secs(5))
    .send()
    .await;
  match sent {
    Ok(response) if response.status().is_success() => {
      tracing::info!(agent = %shared.agent, "said goodbye");
      true
    },
    Ok(response) => {
      tracing::warn!(status = %response.status(), "the control plane did not take the goodbye");
      false
    },
    Err(error) => {
      tracing::warn!(%error, "could not say goodbye");
      false
    },
  }
}

fn client(ca_file: Option<&std::path::Path>) -> anyhow::Result<reqwest::Client> {
  let mut builder = reqwest::Client::builder()
    .user_agent(concat!("ferricheck-tunnel/", env!("CARGO_PKG_VERSION")))
    .http1_only()
    .connect_timeout(Duration::from_secs(10));
  if let Some(path) = ca_file {
    let pem = std::fs::read(path).with_context(|| format!("reading the CA file {}", path.display()))?;
    let roots = CertificateDer::pem_slice_iter(&pem)
      .map(|der| Ok(reqwest::Certificate::from_der(&der?)?))
      .collect::<anyhow::Result<Vec<_>>>()
      .with_context(|| format!("{} is not PEM certificates", path.display()))?;
    builder = builder.tls_certs_merge(roots);
  }
  Ok(builder.build()?)
}

async fn hostname() -> Option<String> {
  let output = tokio::process::Command::new("hostname").output().await.ok()?;
  let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
  (!name.is_empty()).then_some(name)
}

/// Starts the agent's connections.
pub async fn start(config: TunnelConfig, shutdown: CancellationToken) -> anyhow::Result<Agent> {
  let local = if config.allow.is_empty() {
    None
  } else {
    Some(Allowlist::parse(&config.allow).context("reading --allow")?)
  };
  let mut socket = config.url.join("tunnel/v1/socket")?;
  match socket.scheme() {
    "https" | "http" => {},
    other => anyhow::bail!("the control plane's URL must be http or https, not {other}"),
  }
  socket.set_query(None);
  let goodbye = config.url.join("tunnel/v1/goodbye")?;
  let (ready, ready_rx) = watch::channel(false);
  let shared = Arc::new(Shared {
    http: client(config.ca_file.as_deref())?,
    socket,
    goodbye,
    key: config.key.trim().to_owned(),
    name: config
      .name
      .as_deref()
      .map(str::trim)
      .filter(|name| !name.is_empty())
      .map(str::to_owned),
    agent: Uuid::now_v7(),
    sockets: config.connections,
    hostname: hostname().await,
    local,
    plane: RwLock::new(None),
    ready,
    live: AtomicUsize::new(0),
    stopped: Mutex::new(None),
    close: CancellationToken::new(),
  });
  tracing::info!(
    tunnel = ?shared.name,
    agent = %shared.agent,
    sockets = config.connections,
    local_allowlist = ?shared.local.as_ref().map(Allowlist::entries),
    "tunnel agent starting"
  );
  if let Some(address) = config.health_addr {
    let listener = tokio::net::TcpListener::bind(address)
      .await
      .with_context(|| format!("listening for health probes on {address}"))?;
    tokio::spawn(serve_health(listener, shared.clone()));
  }
  let mut connections = tokio::task::JoinSet::new();
  for index in 0..config.connections {
    connections.spawn(keep(shared.clone(), index));
  }
  Ok(Agent {
    shared,
    ready: ready_rx,
    connections,
    shutdown,
  })
}

/// `/healthz` while the agent runs; `/readyz` while it holds a socket.
async fn serve_health(listener: tokio::net::TcpListener, shared: Arc<Shared>) {
  let ready = shared.clone();
  let app = axum::Router::new()
    .route("/healthz", axum::routing::get(|| async { "ok\n" }))
    .route(
      "/readyz",
      axum::routing::get(move || {
        let ready = ready.clone();
        async move {
          let sockets = ready.live.load(Ordering::Relaxed);
          if sockets > 0 {
            (
              http::StatusCode::OK,
              format!("ready: {sockets} of {} sockets\n", ready.sockets),
            )
          } else {
            (
              http::StatusCode::SERVICE_UNAVAILABLE,
              "not ready: no socket to the control plane\n".to_owned(),
            )
          }
        }
      }),
    );
  let close = shared.close.clone();
  let served = axum::serve(listener, app)
    .with_graceful_shutdown(async move { close.cancelled().await })
    .await;
  if let Err(error) = served {
    tracing::warn!(%error, "the health endpoint stopped");
  }
}

/// Runs an agent until shutdown.
pub async fn run(config: TunnelConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
  start(config, shutdown).await?.wait().await
}

/// The socket URL for socket `index`, saying who the agent is.
fn socket_url(shared: &Shared, index: u8) -> url::Url {
  let mut url = shared.socket.clone();
  {
    let mut query = url.query_pairs_mut();
    query
      .append_pair("agent", &shared.agent.to_string())
      .append_pair("connection", &index.to_string())
      .append_pair("sockets", &shared.sockets.to_string())
      .append_pair("version", env!("CARGO_PKG_VERSION"))
      .append_pair("protocol", &AGENT_PROTOCOL.to_string());
    if let Some(name) = &shared.name {
      query.append_pair("name", name);
    }
    if let Some(hostname) = &shared.hostname {
      query.append_pair("hostname", hostname);
    }
    if let Some(local) = &shared.local {
      query.append_pair("allow", &local.entries().join(" "));
    }
  }
  url
}

/// The error of a refusal no retry will change: a key that is wrong or
/// revoked, an agent removed, or one too old for the control plane.
fn refused_for_good(refused: &Refused) -> Option<anyhow::Error> {
  let body = refused.body.trim();
  let message = serde_json::from_str::<serde_json::Value>(body)
    .ok()
    .and_then(|value| value["error"]["message"].as_str().map(str::to_owned))
    .unwrap_or_else(|| body.to_owned());
  match refused.status {
    401 => Some(anyhow::anyhow!(
      "the control plane refused the key: it is wrong, expired or revoked. Create a key on the tunnel's Keys tab and start the agent with it in FERRICHECK_TUNNEL_KEY"
    )),
    410 => Some(anyhow::anyhow!("the control plane removed this agent: {message}")),
    426 => Some(anyhow::anyhow!("the control plane needs a newer agent: {message}")),
    _ => None,
  }
}

/// Keeps socket `index` open, reconnecting with backoff, until the agent
/// closes or a refusal no retry will change.
async fn keep(shared: Arc<Shared>, index: u8) -> anyhow::Result<()> {
  let mut backoff = Duration::from_millis(500);
  loop {
    let request = shared.http.get(socket_url(&shared, index)).bearer_auth(&shared.key);
    let dialled = tokio::select! {
      dialled = ferricheck_core::recording::websocket(request) => dialled,
      () = shared.close.cancelled() => return Ok(()),
    };
    match dialled {
      Ok(socket) => {
        backoff = Duration::from_millis(500);
        shared.live.fetch_add(1, Ordering::Relaxed);
        serve(&shared, index, socket).await;
        shared.live.fetch_sub(1, Ordering::Relaxed);
        if shared.close.is_cancelled() {
          return Ok(());
        }
        tracing::warn!(
          connection = index,
          "the control plane closed the tunnel connection; reconnecting"
        );
      },
      Err(error) => match error.downcast_ref::<Refused>() {
        Some(refused) if let Some(fatal) = refused_for_good(refused) => return Err(fatal),
        Some(refused) if matches!(refused.status, 409 | 429) => {
          tracing::warn!(connection = index, "{}", refused.body.trim());
          backoff = MAX_BACKOFF;
        },
        _ => {
          tracing::warn!(connection = index, error = %format!("{error:#}"), retry_in = ?backoff, "tunnel connection failed");
        },
      },
    }
    // Spread reconnections so a control plane restarting is not met by
    // every agent's connections at once.
    tokio::select! {
      () = tokio::time::sleep(jittered(backoff)) => {},
      () = shared.close.cancelled() => return Ok(()),
    }
    backoff = (backoff * 2).min(MAX_BACKOFF);
  }
}

/// Serves one connection until it drops.
async fn serve(shared: &Arc<Shared>, index: u8, socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>) {
  let (out, outgoing) = mpsc::channel(1024);
  let streams = Streams::new(out, AGENT_STREAMS);
  let opener = streams.clone();
  let handlers = Handlers {
    open: |control: Control| on_open(shared, &opener, control),
    text: |text: String| on_text(shared, index, &text),
  };
  let (_texts, texts) = mpsc::channel(1);
  drive(
    Tungstenite,
    socket,
    streams.clone(),
    outgoing,
    texts,
    handlers,
    shared.close.clone(),
  )
  .await;
}

fn on_text(shared: &Shared, index: u8, text: &str) {
  let (allowlist, name) = match serde_json::from_str::<AgentMessage>(text) {
    Ok(AgentMessage::Config { allowlist, name, .. }) => (allowlist, name),
    Ok(AgentMessage::Stop { reason }) => {
      tracing::error!(%reason, "the control plane told this agent to stop");
      shared.stop(reason);
      return;
    },
    Err(_) => return,
  };
  let parsed = match Allowlist::parse(&allowlist) {
    Ok(parsed) => parsed,
    Err(error) => {
      // A list this agent cannot read reaches nothing, rather than what
      // it read of it.
      tracing::error!(%error, "the control plane sent an allowlist this agent cannot read");
      Allowlist::default()
    },
  };
  tracing::info!(tunnel = %name, connection = index, allowlist = ?parsed.entries(), "tunnel allowlist");
  *shared.plane.write() = Some(Arc::new(parsed));
  shared.ready.send_replace(true);
}

fn on_open(shared: &Arc<Shared>, streams: &Arc<Streams>, control: Control) {
  let Control::StreamConnect {
    stream,
    host,
    port,
    job,
    ..
  } = control
  else {
    refuse_open(streams, &control);
    return;
  };
  let Some(mut halves) = streams.open(stream) else {
    streams.refuse(stream, "the agent's connection is carrying as many streams as it may");
    return;
  };
  let shared = shared.clone();
  tokio::spawn(async move {
    let opened = unless_abandoned(&mut halves.1, reach(&shared, &host, port)).await;
    match opened {
      Some(Err(refusal)) => {
        tracing::info!(job = ?job, %host, port, outcome = refusal.opened.as_str(), reason = %refusal.reason, "tunnel connection not opened");
        answer(&halves, Some(&refusal)).await;
      },
      Some(Ok(target)) if answer(&halves, None).await => {
        let (sender, receiver) = halves;
        let pumped = pump(target, sender, receiver).await;
        tracing::debug!(job = ?job, %host, port, sent = pumped.sent, received = pumped.received, "tunnel connection closed");
      },
      None | Some(Ok(_)) => {},
    }
  });
}

/// Opens a connection to `host:port` if the allowlists admit it.
async fn reach(shared: &Shared, host: &str, port: u16) -> Result<TcpStream, Refusal> {
  let plane = shared.plane.read().clone().ok_or_else(|| {
    Refusal::new(
      Opened::Refused,
      "the agent has not been told the tunnel's allowlist yet",
    )
  })?;
  let host = normalize_host(host);
  let mut lists: Vec<&Allowlist> = vec![&plane];
  lists.extend(shared.local.as_ref());
  let outside = |which: &str| Refusal::new(Opened::Refused, format!("{host}:{port} is not in {which}"));
  if !plane.may_reach(&host, port) {
    return Err(outside("the tunnel's allowlist"));
  }
  if shared.local.as_ref().is_some_and(|local| !local.may_reach(&host, port)) {
    return Err(outside("the agent's allowlist"));
  }
  let resolved: Vec<IpAddr> = match literal(&host) {
    Some(ip) => vec![ip],
    None => tokio::net::lookup_host((host.as_str(), port))
      .await
      .map_err(|error| Refusal::new(Opened::Unreachable, format!("{host} did not resolve: {error}")))?
      .map(|address| address.ip())
      .collect(),
  };
  let allowed = permitted(&lists, &host, port, &resolved).map_err(|reason| Refusal::new(Opened::Refused, reason))?;
  let mut last = String::new();
  for ip in allowed {
    let address = SocketAddr::new(ip, port);
    match tokio::time::timeout(DIAL, TcpStream::connect(address)).await {
      Ok(Ok(stream)) => {
        let _ = stream.set_nodelay(true);
        return Ok(stream);
      },
      Ok(Err(error)) => last = format!("could not connect to {address}: {error}"),
      Err(_) => last = format!("{address} did not answer within {} s", DIAL.as_secs()),
    }
  }
  Err(Refusal::new(Opened::Unreachable, last))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shared(plane: Option<&[&str]>, local: Option<&[&str]>) -> Shared {
    Shared {
      http: reqwest::Client::new(),
      socket: "http://localhost/tunnel/v1/socket".parse().unwrap(),
      goodbye: "http://localhost/tunnel/v1/goodbye".parse().unwrap(),
      key: String::new(),
      name: Some("office".into()),
      agent: Uuid::now_v7(),
      sockets: 3,
      hostname: None,
      local: local.map(|entries| Allowlist::parse(entries).unwrap()),
      plane: RwLock::new(plane.map(|entries| Arc::new(Allowlist::parse(entries).unwrap()))),
      ready: watch::channel(false).0,
      live: AtomicUsize::new(0),
      stopped: Mutex::new(None),
      close: CancellationToken::new(),
    }
  }

  async fn listener() -> (tokio::net::TcpListener, u16) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
  }

  #[tokio::test]
  async fn the_agent_reaches_only_what_every_list_admits() {
    let (_open, port) = listener().await;
    let entry = format!("localhost:{port}");
    let both = shared(Some(&[&entry, "127.0.0.1:1-65535"]), Some(&[&entry]));
    assert!(reach(&both, "localhost", port).await.is_ok(), "named in both");
    let refused = reach(&both, "127.0.0.1", port).await.unwrap_err();
    assert_eq!(
      refused.opened,
      Opened::Refused,
      "the plane allows it, the agent does not"
    );
    assert!(refused.reason.contains("agent's allowlist"), "{}", refused.reason);
    let plane_only = shared(Some(&[&entry]), None);
    let missed = reach(&plane_only, "localhost", port + 1).await.unwrap_err();
    assert_eq!(missed.opened, Opened::Refused);
    assert!(missed.reason.contains("tunnel's allowlist"));
    let unconfigured = shared(None, None);
    assert_eq!(
      reach(&unconfigured, "localhost", port).await.unwrap_err().opened,
      Opened::Refused
    );
  }

  /// A name only the wildcard admits resolves to loopback here, which the
  /// wildcard never covers, so nothing is dialled.
  #[tokio::test]
  async fn a_wildcard_never_reaches_a_private_address() {
    let (_open, port) = listener().await;
    let wildcard = shared(Some(&["*:*"]), None);
    let refused = reach(&wildcard, "localhost", port).await.unwrap_err();
    assert_eq!(refused.opened, Opened::Refused, "{}", refused.reason);
  }

  #[tokio::test]
  async fn a_closed_port_is_unreachable_not_refused() {
    let (closed, port) = listener().await;
    drop(closed);
    let open = shared(Some(&[&format!("127.0.0.1:{port}")]), None);
    assert_eq!(
      reach(&open, "127.0.0.1", port).await.unwrap_err().opened,
      Opened::Unreachable
    );
  }

  #[test]
  fn a_config_message_sets_the_list_and_readiness() {
    let agent = shared(None, None);
    let mut ready = agent.ready.subscribe();
    let message = serde_json::to_string(&AgentMessage::Config {
      tunnel: Uuid::now_v7(),
      name: "office".into(),
      allowlist: vec!["db.example.com:5432".into()],
    })
    .unwrap();
    on_text(&agent, 0, &message);
    assert!(*ready.borrow_and_update());
    assert!(agent.plane.read().as_ref().unwrap().may_reach("db.example.com", 5432));
    on_text(
      &agent,
      0,
      r#"{"type":"config","tunnel":"00000000-0000-0000-0000-000000000000","name":"x","allowlist":["bad"]}"#,
    );
    assert!(
      agent.plane.read().as_ref().unwrap().is_empty(),
      "an unreadable list reaches nothing"
    );
  }

  #[test]
  fn a_stop_message_closes_the_agent_with_its_reason() {
    let agent = shared(None, None);
    on_text(
      &agent,
      0,
      r#"{"type":"stop","reason":"an admin disconnected this agent"}"#,
    );
    assert!(agent.close.is_cancelled());
    assert_eq!(
      agent.stopped.lock().as_deref(),
      Some("an admin disconnected this agent")
    );
  }

  #[test]
  fn the_socket_says_who_the_agent_is() {
    let agent = shared(None, Some(&["localhost:3000", "db.example.com:5432"]));
    let url = socket_url(&agent, 1);
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["protocol"], AGENT_PROTOCOL.to_string());
    assert_eq!(query["sockets"], "3");
    assert_eq!(query["connection"], "1");
    assert_eq!(query["name"], "office");
    assert_eq!(query["allow"], "localhost:3000 db.example.com:5432");
  }

  #[tokio::test]
  async fn readyz_flips_on_the_first_accepted_socket() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let agent = Arc::new(shared(None, None));
    tokio::spawn(serve_health(listener, agent.clone()));
    let get = |path: &'static str| async move {
      reqwest::get(format!("http://{address}{path}"))
        .await
        .unwrap()
        .status()
        .as_u16()
    };
    assert_eq!(get("/healthz").await, 200, "alive before it connects");
    assert_eq!(get("/readyz").await, 503, "not ready without a socket");
    agent.live.fetch_add(1, Ordering::Relaxed);
    assert_eq!(get("/readyz").await, 200, "ready once a socket is accepted");
    agent.live.fetch_sub(1, Ordering::Relaxed);
    assert_eq!(get("/readyz").await, 503, "not ready once it lost them");
    agent.close.cancel();
  }

  #[tokio::test]
  async fn healthcheck_returns_ok_on_2xx_and_err_on_503() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let agent = Arc::new(shared(None, None));
    tokio::spawn(serve_health(listener, agent.clone()));
    let healthz: url::Url = format!("http://{address}/healthz").parse().unwrap();
    let readyz: url::Url = format!("http://{address}/readyz").parse().unwrap();
    assert_eq!(healthcheck(&healthz, Duration::from_secs(2)).await.unwrap(), 200);
    assert!(healthcheck(&readyz, Duration::from_secs(2)).await.is_err());
    agent.live.fetch_add(1, Ordering::Relaxed);
    assert_eq!(healthcheck(&readyz, Duration::from_secs(2)).await.unwrap(), 200);
    agent.close.cancel();
  }
}
