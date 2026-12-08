//! A tunnel carrying traffic for a long while: the real agent connected to
//! one replica, a job's proxy (the runner's own egress code) holding its
//! tunnel socket on the other, so every byte crosses the link between them.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ferricheck_core::protocol::{Capabilities, ClaimRequest, HeartbeatRequest, RegisterRequest, ResourceSlots, Slot};
use ferricheck_core::{Isolation, JobKind};
use ferricheck_runner::client::ControlPlane;
use ferricheck_runner::egress::{Egress, Settings, TunnelSocket, Upstream};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::Args;
use crate::api::Org;
use crate::stack::Stack;
use crate::stats::summary;

const CHUNK: usize = 256 * 1024;

/// Sends bytes to whoever connects until they hang up.
pub async fn source_server() -> anyhow::Result<SocketAddr> {
  let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move {
    let chunk = vec![7u8; CHUNK];
    while let Ok((mut stream, _)) = listener.accept().await {
      let chunk = chunk.clone();
      tokio::spawn(async move { while stream.write_all(&chunk).await.is_ok() {} });
    }
  });
  Ok(address)
}

/// Writes back what it reads.
pub async fn echo_server() -> anyhow::Result<SocketAddr> {
  let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buffer).await {
          if n == 0 || stream.write_all(&buffer[..n]).await.is_err() {
            break;
          }
        }
      });
    }
  });
  Ok(address)
}

/// A connection to `target` through the job's proxy.
pub async fn through(proxy: &Settings, target: SocketAddr) -> anyhow::Result<TcpStream> {
  use base64::Engine as _;
  let mut stream = TcpStream::connect(proxy.address).await?;
  stream.set_nodelay(true)?;
  let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", proxy.username, proxy.password));
  stream
    .write_all(
      format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {auth}\r\n\r\n").as_bytes(),
    )
    .await?;
  let mut head = Vec::new();
  let mut byte = [0u8; 1];
  while !head.ends_with(b"\r\n\r\n") {
    anyhow::ensure!(stream.read(&mut byte).await? == 1, "the proxy hung up");
    head.push(byte[0]);
  }
  let head = String::from_utf8_lossy(&head).into_owned();
  if !head.starts_with("HTTP/1.1 200") {
    let mut reason = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut reason))
      .await
      .unwrap_or(Ok(0))
      .unwrap_or(0);
    anyhow::bail!(
      "the tunnel refused: {} {}",
      head.lines().next().unwrap_or_default(),
      String::from_utf8_lossy(&reason[..n])
    );
  }
  Ok(stream)
}

/// A worker holding one leased job that names the tunnel, as a runner
/// does: it claims and acknowledges the job and renews its lease.
pub struct Worker {
  pub proxy: Egress,
  stop: CancellationToken,
}

impl Drop for Worker {
  fn drop(&mut self) {
    self.stop.cancel();
  }
}

fn capabilities() -> Capabilities {
  Capabilities {
    kinds: vec![JobKind::Run],
    browsers: Vec::new(),
    browsers_probed: true,
    ferridriver: None,
    wlandr: None,
    os: std::env::consts::OS.to_owned(),
    arch: std::env::consts::ARCH.to_owned(),
    slots: ResourceSlots {
      cpu: Slot { total: 1, free: 1 },
      browser: Slot::default(),
    },
    labels: Vec::new(),
    isolation: Isolation::default(),
    worker_pool: false,
    standby_sandboxes: 0,
    mobile_devices: Vec::new(),
  }
}

impl Worker {
  pub async fn start(plane_url: url::Url, key: &str, name: &str) -> anyhow::Result<Self> {
    let plane = ControlPlane::new(plane_url, "", &[])?;
    plane
      .register(
        key,
        &RegisterRequest {
          instance: uuid::Uuid::now_v7(),
          name: Some(format!("{name} worker")),
          hostname: format!("{name}-worker"),
          version: env!("CARGO_PKG_VERSION").to_owned(),
          protocol: ferricheck_core::protocol::PROTOCOL_VERSION,
          capabilities: capabilities(),
        },
      )
      .await?;
    let deadline = Instant::now() + Duration::from_mins(2);
    let offer = loop {
      let claimed = plane
        .claim(&ClaimRequest {
          capacity: 1,
          wait_ms: 5000,
          version: env!("CARGO_PKG_VERSION").to_owned(),
          protocol: ferricheck_core::protocol::PROTOCOL_VERSION,
          capabilities: capabilities(),
        })
        .await?;
      if let Some(offer) = claimed.offers.into_iter().next() {
        break offer;
      }
      anyhow::ensure!(Instant::now() < deadline, "no job naming the tunnel was offered");
    };
    let job = plane.for_job(&offer.token);
    job.ack(offer.id).await?;
    let stop = CancellationToken::new();
    let renew = plane.clone();
    let (id, stopping) = (offer.id, stop.clone());
    tokio::spawn(async move {
      loop {
        let request = HeartbeatRequest {
          version: env!("CARGO_PKG_VERSION").to_owned(),
          protocol: ferricheck_core::protocol::PROTOCOL_VERSION,
          running: vec![id],
          capabilities: capabilities(),
          wait_ms: 15_000,
        };
        let beat = renew.heartbeat(&request);
        tokio::select! {
          () = stopping.cancelled() => return,
          _ = beat => {},
        }
        tokio::select! {
          () = stopping.cancelled() => return,
          () = tokio::time::sleep(Duration::from_secs(5)) => {},
        }
      }
    });
    let proxy = Egress::start(Upstream::Tunnel(TunnelSocket::new(job, offer.id))).await?;
    Ok(Self { proxy, stop })
  }
}

/// A tunnel reaching `targets`, its agent running on `agent_url`, and a
/// worker on `worker_url` holding a job that names it.
pub async fn set_up(
  stack: &mut Stack,
  org: &Org,
  name: &str,
  targets: &[SocketAddr],
  agent_url: &url::Url,
  worker_url: &url::Url,
) -> anyhow::Result<Worker> {
  let allowlist: Vec<String> = targets.iter().map(ToString::to_string).collect();
  let tunnel = org
    .post(
      &org.in_project("tunnels"),
      json!({ "name": name, "allowlist": allowlist }),
    )
    .await?
    .ok("creating a tunnel")?;
  let key = tunnel["key"]["token"].as_str().context("tunnel key")?.to_owned();
  let agent_url = agent_url.to_string();
  stack.spawn_runner(
    &format!("agent-{name}"),
    &["tunnel"],
    &[
      ("FERRICHECK_URL", &agent_url),
      ("FERRICHECK_TUNNEL_KEY", &key),
      ("FERRICHECK_TUNNEL_NAME", name),
      ("RUST_LOG", "info"),
    ],
  )?;
  let (location, _, key) = org.location(&format!("{name} worker")).await?;
  let target = targets.first().context("a target")?;
  org
    .post(
      &org.in_project("checks"),
      json!({ "name": format!("through {name}"), "kind": "tcp",
              "config": { "host": target.ip().to_string(), "port": target.port() },
              "intervalSeconds": 3600, "locations": [location], "tunnelId": tunnel["tunnel"]["id"] }),
    )
    .await?
    .ok("creating a check through the tunnel")?;
  let worker = Worker::start(worker_url.clone(), &key, name).await?;
  // The agent is up once a connection through it opens.
  let deadline = Instant::now() + Duration::from_mins(1);
  loop {
    match through(worker.proxy.settings(), *target).await {
      Ok(_) => return Ok(worker),
      Err(error) if Instant::now() > deadline => return Err(error.context("the tunnel never carried a connection")),
      Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
    }
  }
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let org = Org::create(&stack.url(), "Tunnel", stack.database_url(), "enterprise").await?;
  let (source, echo) = (source_server().await?, echo_server().await?);
  let (agent_url, worker_url) = (stack.replicas[0].url(), stack.replicas[1].url());
  let worker = set_up(stack, &org, "soak", &[echo, source], &agent_url, &worker_url).await?;
  let proxy = worker.proxy.settings().clone();

  let bytes = Arc::new(AtomicU64::new(0));
  let reopened = Arc::new(AtomicU64::new(0));
  let stop = CancellationToken::new();
  for _ in 0..args.tunnel_streams {
    let (proxy, bytes, reopened, stop) = (proxy.clone(), bytes.clone(), reopened.clone(), stop.clone());
    tokio::spawn(async move {
      let mut buffer = vec![0u8; CHUNK];
      while !stop.is_cancelled() {
        let Ok(mut stream) = through(&proxy, source).await else {
          reopened.fetch_add(1, Ordering::Relaxed);
          tokio::time::sleep(Duration::from_millis(200)).await;
          continue;
        };
        loop {
          tokio::select! {
            () = stop.cancelled() => return,
            read = stream.read(&mut buffer) => match read {
              Ok(n) if n > 0 => { bytes.fetch_add(n as u64, Ordering::Relaxed); },
              _ => { reopened.fetch_add(1, Ordering::Relaxed); break; },
            },
          }
        }
      }
    });
  }

  let mut probe = through(&proxy, echo).await?;
  let started = Instant::now();
  let end = started + Duration::from_mins(args.tunnel_minutes);
  let mut minutes = Vec::new();
  let mut trips = Vec::new();
  let mut memory = Vec::new();
  let mut last = 0u64;
  while Instant::now() < end {
    let minute = Instant::now();
    let mut minute_trips = Vec::new();
    while minute.elapsed() < Duration::from_mins(1) && Instant::now() < end {
      let sent = Instant::now();
      probe.write_all(&[1u8; 64]).await?;
      let mut back = [0u8; 64];
      probe.read_exact(&mut back).await?;
      minute_trips.push(sent.elapsed());
      tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let total = bytes.load(Ordering::Relaxed);
    let mib = crate::stats::mib(total - last) / minute.elapsed().as_secs_f64();
    last = total;
    println!(
      "  minute {}: {mib:.1} MiB/s, round trip {}",
      minutes.len() + 1,
      summary(&minute_trips)["p50Ms"]
    );
    minutes.push((mib * 10.0).round() / 10.0);
    trips.extend(minute_trips);
    memory.push(stack.memory().await);
  }
  stop.cancel();
  let carried = bytes.load(Ordering::Relaxed);
  drop(worker);
  stack.stop_processes().await;
  let average = crate::stats::mib(carried) / started.elapsed().as_secs_f64();
  Ok(json!({
    "minutes": args.tunnel_minutes,
    "streams": args.tunnel_streams,
    "carriedGiB": (crate::stats::mib(carried) / 1024.0 * 10.0).round() / 10.0,
    "averageMiBPerSecond": (average * 10.0).round() / 10.0,
    "perMinuteMiBPerSecond": minutes,
    "minMinuteMiBPerSecond": minutes.iter().copied().fold(f64::INFINITY, f64::min),
    "roundTrip": summary(&trips),
    "streamsReopened": reopened.load(Ordering::Relaxed),
    "memoryFirstMinute": memory.first(),
    "memoryLastMinute": memory.last(),
  }))
}
