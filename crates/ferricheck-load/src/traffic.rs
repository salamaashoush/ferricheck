//! What browser session traffic costs the API: an unrelated route's
//! latency, and each replica's CPU and memory, with no session open, one
//! busy session, and several, each streaming screenshots and a screencast
//! over CDP through the URL the API hands its client.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;

use crate::Args;
use crate::api::Org;
use crate::sessions::{active, open};
use crate::stack::Stack;
use crate::stats::summary;

/// A page that repaints every frame, so a screencast always has something
/// to send.
const ANIMATED: &str = "<!doctype html><title>busy</title><style>body{margin:0}canvas{width:100vw;height:100vh}</style>\
<canvas id=c></canvas><script>const c=document.getElementById('c');c.width=1280;c.height=720;const g=c.getContext('2d');\
let t=0;function f(){t++;for(let i=0;i<40;i++){g.fillStyle=`hsl(${(t*7+i*9)%360} 80% 50%)`;\
g.fillRect((i*97+t*13)%1280,(i*53+t*7)%720,160,90)}requestAnimationFrame(f)}f()</script>";

async fn animated() -> anyhow::Result<SocketAddr> {
  let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        if stream.read(&mut buffer).await.unwrap_or(0) == 0 {
          return;
        }
        let head = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
          ANIMATED.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(ANIMATED.as_bytes()).await;
      });
    }
  });
  Ok(address)
}

/// Drives one session until `stop`: a screencast acknowledged frame by
/// frame and full-page screenshots back to back, counting the bytes
/// received.
async fn drive(url: String, stop: Arc<AtomicBool>, bytes: Arc<AtomicU64>) -> anyhow::Result<()> {
  let parsed = url::Url::parse(&url)?;
  let stream = tokio::net::TcpStream::connect((
    parsed.host_str().context("a host")?,
    parsed.port_or_known_default().context("a port")?,
  ))
  .await?;
  stream.set_nodelay(true)?;
  let (mut socket, _) = tokio_tungstenite::client_async(url.as_str(), stream)
    .await
    .with_context(|| format!("connecting to {url}"))?;
  let mut next = 1u64;
  let mut call = async |socket: &mut crate::sessions::Cdp, method: &str, params: Value, session: Option<&str>| {
    let id = next;
    next += 1;
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
      message["sessionId"] = json!(session);
    }
    socket.send(Message::text(message.to_string())).await?;
    loop {
      let Some(answer) = socket.next().await else {
        anyhow::bail!("the session's socket closed");
      };
      if let Message::Text(text) = answer? {
        let answer: Value = serde_json::from_str(&text)?;
        if answer["id"] == json!(id) {
          return Ok::<Value, anyhow::Error>(answer);
        }
      }
    }
  };
  let targets = call(&mut socket, "Target.getTargets", json!({}), None).await?;
  let page = targets["result"]["targetInfos"]
    .as_array()
    .and_then(|all| all.iter().find(|t| t["type"] == "page"))
    .and_then(|t| t["targetId"].as_str())
    .context("the session has a page")?
    .to_owned();
  let attached = call(
    &mut socket,
    "Target.attachToTarget",
    json!({ "targetId": page, "flatten": true }),
    None,
  )
  .await?;
  let session = attached["result"]["sessionId"].as_str().context("attached")?.to_owned();
  call(
    &mut socket,
    "Page.startScreencast",
    json!({ "format": "jpeg", "quality": 80, "maxWidth": 1280, "maxHeight": 720 }),
    Some(&session),
  )
  .await?;
  let mut shot: Option<u64> = None;
  while !stop.load(Ordering::Relaxed) {
    if shot.is_none() {
      let id = next;
      next += 1;
      socket
        .send(Message::text(
          json!({ "id": id, "method": "Page.captureScreenshot", "params": { "format": "png" }, "sessionId": session })
            .to_string(),
        ))
        .await?;
      shot = Some(id);
    }
    let Ok(Some(message)) = tokio::time::timeout(Duration::from_millis(500), socket.next()).await else {
      continue;
    };
    let Message::Text(text) = message? else {
      continue;
    };
    bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
    let message: Value = serde_json::from_str(&text)?;
    if message["method"] == "Page.screencastFrame" {
      let frame = message["params"]["sessionId"].clone();
      socket
        .send(Message::text(
          json!({ "id": next, "method": "Page.screencastFrameAck", "params": { "sessionId": frame }, "sessionId": session })
            .to_string(),
        ))
        .await?;
      next += 1;
    } else if Some(&message["id"]) == shot.map(|id| json!(id)).as_ref() {
      shot = None;
    }
  }
  Ok(())
}

/// Cumulative CPU seconds `ps` reports for a process.
async fn cpu_seconds(pid: u32) -> f64 {
  let output = tokio::process::Command::new("ps")
    .args(["-o", "cputime=", "-p", &pid.to_string()])
    .output()
    .await;
  let Ok(output) = output else { return 0.0 };
  let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
  text
    .split(':')
    .fold(0.0, |total, part| total * 60.0 + part.parse::<f64>().unwrap_or(0.0))
}

async fn rss_mib(pid: u32) -> f64 {
  let output = tokio::process::Command::new("ps")
    .args(["-o", "rss=", "-p", &pid.to_string()])
    .output()
    .await;
  output
    .ok()
    .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
    .map_or(0.0, |kib| (kib / 1024.0).round())
}

/// `seconds` of probing an unrelated route on `api` while whatever is
/// running runs, and what each process in `watched` spent meanwhile.
async fn phase(api: &url::Url, org: &Org, watched: &[(String, u32)], seconds: u64, bytes: &AtomicU64) -> Value {
  let http = reqwest::Client::new();
  let before: Vec<f64> = futures::future::join_all(watched.iter().map(|(_, pid)| cpu_seconds(*pid))).await;
  let received = bytes.load(Ordering::Relaxed);
  let started = Instant::now();
  let mut samples = Vec::new();
  let mut peak = vec![0.0f64; watched.len()];
  let url = api
    .join(&format!("api/v1/orgs/{}", org.slug))
    .unwrap_or_else(|_| api.clone());
  while started.elapsed() < Duration::from_secs(seconds) {
    let sent = Instant::now();
    if let Ok(answer) = http.get(url.clone()).bearer_auth(&org.key).send().await {
      let _ = answer.bytes().await;
      samples.push(sent.elapsed());
    }
    if samples.len() % 20 == 0 {
      for (at, (_, pid)) in watched.iter().enumerate() {
        peak[at] = peak[at].max(rss_mib(*pid).await);
      }
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  let wall = started.elapsed().as_secs_f64();
  let after: Vec<f64> = futures::future::join_all(watched.iter().map(|(_, pid)| cpu_seconds(*pid))).await;
  let processes: serde_json::Map<String, Value> = watched
    .iter()
    .enumerate()
    .map(|(at, (name, _))| {
      (
        name.clone(),
        json!({ "cpuCores": ((after[at] - before[at]) / wall * 100.0).round() / 100.0, "peakRssMiB": peak[at] }),
      )
    })
    .collect();
  json!({
    "probe": summary(&samples),
    "processes": processes,
    "sessionMiBPerSecond": ((crate::stats::mib(bytes.load(Ordering::Relaxed) - received) / wall) * 10.0).round() / 10.0,
  })
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let org = Org::create(&stack.url(), "Session traffic", stack.database_url(), "enterprise").await?;
  let (location, _, key) = org.location("traffic pool").await?;
  let busy = args.traffic_sessions.max(1);
  stack.runner("traffic-0", &key, u32::try_from(busy)? + 2, u32::try_from(busy)?)?;
  org.wait_runners(&location, 1).await?;
  let page = format!("http://{}/", animated().await?);
  let api = stack.replicas[0].url();
  let mut watched: Vec<(String, u32)> = stack
    .replicas
    .iter()
    .enumerate()
    .filter_map(|(at, replica)| replica.pid().map(|pid| (format!("replica{at}"), pid)))
    .collect();
  if let Some(pid) = stack.gateway_pid() {
    watched.push(("gateway".to_owned(), pid));
  }
  let seconds = args.traffic_seconds;
  let bytes = Arc::new(AtomicU64::new(0));
  let stop = Arc::new(AtomicBool::new(false));
  let mut report = serde_json::Map::new();
  report.insert("idle".to_owned(), phase(&api, &org, &watched, seconds, &bytes).await);

  let mut drivers = Vec::new();
  let mut opened = Vec::new();
  for (count, label) in [(1usize, "oneSession"), (busy, "sessions")] {
    while opened.len() < count {
      let session = open(&org, &location, &format!("busy {}", opened.len()), &page).await?;
      active(&org, &session.id).await?;
      // Through the gateway when there is one, as the connect URL the API
      // answered says; otherwise through the first replica's own endpoint,
      // where the web app's socket relay would bring it.
      let url = match stack.gateway_port() {
        Some(_) => session.url.clone(),
        None => format!(
          "ws://127.0.0.1:{}/api/v1/orgs/{}/projects/{}/sessions/{}/cdp?token={}",
          stack.replicas[0].port, org.slug, org.project, session.id, session.token
        ),
      };
      drivers.push(tokio::spawn(drive(url, stop.clone(), bytes.clone())));
      opened.push(session.id);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    report.insert(
      label.to_owned(),
      json!({ "open": count, "measured": phase(&api, &org, &watched, seconds, &bytes).await }),
    );
  }
  stop.store(true, Ordering::Relaxed);
  for driver in drivers {
    driver.await??;
  }
  for id in &opened {
    let _ = org
      .post(&org.in_project(&format!("sessions/{id}/end")), json!({}))
      .await;
  }
  stack.stop_processes().await;
  report.insert("gateway".to_owned(), json!(stack.gateway_pid().is_some()));
  Ok(Value::Object(report))
}
