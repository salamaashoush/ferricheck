//! Tunnel mode (`ferricheck tunnel --name office`): an agent inside a
//! network that opens TCP connections there for jobs running elsewhere.
//! It only connects out, over a few long-lived sockets to the control
//! plane, and the control plane spreads a tunnel's connections across
//! them and across every agent running with the tunnel's token.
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
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::mux::{Control, Handlers, Streams, Tungstenite, drive, pump};
use ferricheck_core::recording::Refused;
use ferricheck_core::tunnel::{
  AGENT_STREAMS, AgentMessage, Allowlist, Opened, Refusal, answer, literal, normalize_host, permitted, refuse_open,
  unless_abandoned,
};
use parking_lot::RwLock;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How long a connection to a target may take to open.
const DIAL: Duration = Duration::from_secs(10);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, clap::Args)]
pub struct TunnelConfig {
  /// The control plane's base URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  pub url: url::Url,

  /// The tunnel's token, shown when the tunnel was made or its token
  /// rotated.
  #[arg(long, env = "FERRICHECK_TUNNEL_TOKEN", hide_env_values = true)]
  pub token: String,

  /// The tunnel's name. The token must be this tunnel's, so a token pasted
  /// into the wrong agent is refused rather than serving another tunnel.
  #[arg(long, env = "FERRICHECK_TUNNEL_NAME")]
  pub name: String,

  /// Connections kept to the control plane; the tunnel's traffic is
  /// spread across them.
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
}

/// What every connection of the agent shares.
struct Shared {
  http: reqwest::Client,
  socket: url::Url,
  token: String,
  name: String,
  agent: Uuid,
  hostname: Option<String>,
  /// The agent's own allowlist, when its operator gave one.
  local: Option<Allowlist>,
  /// The tunnel's allowlist, as the control plane last sent it.
  plane: RwLock<Option<Arc<Allowlist>>>,
  ready: watch::Sender<bool>,
}

/// A running agent.
pub struct Agent {
  ready: watch::Receiver<bool>,
  connections: tokio::task::JoinSet<anyhow::Result<()>>,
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

  /// Runs until shutdown, or until a connection is refused for good (a
  /// wrong token or name).
  pub async fn wait(mut self) -> anyhow::Result<()> {
    while let Some(ended) = self.connections.join_next().await {
      ended??;
    }
    Ok(())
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
  let (ready, ready_rx) = watch::channel(false);
  let shared = Arc::new(Shared {
    http: client(config.ca_file.as_deref())?,
    socket,
    token: config.token.trim().to_owned(),
    name: config.name.trim().to_owned(),
    agent: Uuid::now_v7(),
    hostname: hostname().await,
    local,
    plane: RwLock::new(None),
    ready,
  });
  tracing::info!(
    tunnel = %shared.name,
    agent = %shared.agent,
    connections = config.connections,
    local_allowlist = ?shared.local.as_ref().map(Allowlist::entries),
    "tunnel agent starting"
  );
  let mut connections = tokio::task::JoinSet::new();
  for index in 0..config.connections {
    connections.spawn(keep(shared.clone(), index, shutdown.clone()));
  }
  Ok(Agent {
    ready: ready_rx,
    connections,
  })
}

/// Runs an agent until shutdown.
pub async fn run(config: TunnelConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
  start(config, shutdown).await?.wait().await
}

/// Keeps connection `index` open, reconnecting with backoff, until shutdown
/// or a refusal no retry will change.
async fn keep(shared: Arc<Shared>, index: u8, shutdown: CancellationToken) -> anyhow::Result<()> {
  let mut backoff = Duration::from_millis(500);
  loop {
    let mut url = shared.socket.clone();
    {
      let mut query = url.query_pairs_mut();
      query
        .append_pair("name", &shared.name)
        .append_pair("agent", &shared.agent.to_string())
        .append_pair("connection", &index.to_string())
        .append_pair("version", env!("CARGO_PKG_VERSION"));
      if let Some(hostname) = &shared.hostname {
        query.append_pair("hostname", hostname);
      }
    }
    let request = shared.http.get(url).bearer_auth(&shared.token);
    let dialled = tokio::select! {
      dialled = ferricheck_core::recording::websocket(request) => dialled,
      () = shutdown.cancelled() => return Ok(()),
    };
    match dialled {
      Ok(socket) => {
        backoff = Duration::from_millis(500);
        serve(&shared, index, socket, &shutdown).await;
        if shutdown.is_cancelled() {
          return Ok(());
        }
        tracing::warn!(
          connection = index,
          "the control plane closed the tunnel connection; reconnecting"
        );
      },
      Err(error) => match error.downcast_ref::<Refused>() {
        Some(refused) if matches!(refused.status, 401 | 409) => {
          anyhow::bail!("the control plane refused the tunnel: {}", refused.body.trim());
        },
        Some(refused) if refused.status == 429 => {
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
    let half = u64::try_from(backoff.as_millis() / 2).unwrap_or(u64::MAX);
    let jitter = Duration::from_millis(u64::from(rand_jitter()) % (half + 1));
    tokio::select! {
      () = tokio::time::sleep(backoff + jitter) => {},
      () = shutdown.cancelled() => return Ok(()),
    }
    backoff = (backoff * 2).min(MAX_BACKOFF);
  }
}

fn rand_jitter() -> u16 {
  let bytes = Uuid::new_v4().into_bytes();
  u16::from_be_bytes([bytes[0], bytes[1]])
}

/// Serves one connection until it drops.
async fn serve(
  shared: &Arc<Shared>,
  index: u8,
  socket: tokio_tungstenite::WebSocketStream<reqwest::Upgraded>,
  shutdown: &CancellationToken,
) {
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
    shutdown.clone(),
  )
  .await;
}

fn on_text(shared: &Shared, index: u8, text: &str) {
  let Ok(AgentMessage::Config { allowlist, name, .. }) = serde_json::from_str::<AgentMessage>(text) else {
    return;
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
      token: String::new(),
      name: "office".into(),
      agent: Uuid::now_v7(),
      hostname: None,
      local: local.map(|entries| Allowlist::parse(entries).unwrap()),
      plane: RwLock::new(plane.map(|entries| Arc::new(Allowlist::parse(entries).unwrap()))),
      ready: watch::channel(false).0,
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
}
