//! Many agent sessions at once: admission, the CDP relay between replicas,
//! and what holding them costs.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::Args;
use crate::api::Org;
use crate::stack::Stack;
use crate::stats::summary;

pub struct Opened {
  pub id: String,
  pub token: String,
  /// The connect URL the API answered with.
  pub url: String,
  /// From the request to the 201, waits after refusals included.
  pub admitted: Duration,
  pub refusals: usize,
}

/// Opens a `cdp` session, asking again after each `no_capacity` refusal
/// as its `Retry-After` says.
pub async fn open(org: &Org, location: &str, name: &str, page: &str) -> anyhow::Result<Opened> {
  let started = Instant::now();
  let mut refusals = 0;
  loop {
    let answer = org
      .post(
        &org.in_project("sessions"),
        json!({ "locationId": location, "kind": "cdp", "name": name,
                "url": page, "idleSeconds": 600 }),
      )
      .await?;
    if answer.status.as_u16() == 429 && answer.body["error"]["code"] == "no_capacity" {
      refusals += 1;
      anyhow::ensure!(
        started.elapsed() < Duration::from_mins(5),
        "no room for {name} in five minutes"
      );
      tokio::time::sleep(answer.retry_after()).await;
      continue;
    }
    let admitted = started.elapsed();
    let body = answer.ok("opening a session")?;
    let url = body["connect"]["url"]
      .as_str()
      .context("a cdp session comes with a connect URL")?;
    let token = url::Url::parse(url)?
      .query_pairs()
      .find(|(key, _)| key == "token")
      .map(|(_, value)| value.into_owned())
      .context("connect URL token")?;
    return Ok(Opened {
      id: body["id"].as_str().context("session id")?.to_owned(),
      token,
      url: url.to_owned(),
      admitted,
      refusals,
    });
  }
}

/// Waits until the session's browser is up; returns how long that took.
pub async fn active(org: &Org, id: &str) -> anyhow::Result<Duration> {
  let started = Instant::now();
  loop {
    let session = org
      .get(&org.in_project(&format!("sessions/{id}?waitSeconds=20")))
      .await?
      .ok("session")?;
    match session["status"].as_str() {
      Some("live") => return Ok(started.elapsed()),
      Some("queued" | "starting") => {},
      other => anyhow::bail!("session {id} ended before it started: {other:?} {session}"),
    }
    anyhow::ensure!(started.elapsed() < Duration::from_mins(3), "session {id} never started");
  }
}

pub type Cdp = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// A CDP client of the session through `replica`'s own endpoint.
pub async fn connect(port: u16, place: &str, id: &str, token: &str) -> anyhow::Result<(Cdp, Duration)> {
  let started = Instant::now();
  let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
  stream.set_nodelay(true)?;
  let url = format!("ws://127.0.0.1:{port}/api/v1/orgs/{place}/sessions/{id}/cdp?token={token}");
  let (socket, _) = tokio_tungstenite::client_async(url, stream)
    .await
    .with_context(|| format!("connecting to session {id}"))?;
  Ok((socket, started.elapsed()))
}

/// One CDP command and its answer, timed.
pub async fn round_trip(socket: &mut Cdp, id: u64) -> anyhow::Result<Duration> {
  let started = Instant::now();
  socket
    .send(Message::text(
      json!({ "id": id, "method": "Browser.getVersion" }).to_string(),
    ))
    .await?;
  while let Some(message) = tokio::time::timeout(Duration::from_secs(30), socket.next())
    .await
    .context("no answer in 30 seconds")?
  {
    if let Message::Text(text) = message? {
      let answer: Value = serde_json::from_str(&text)?;
      if answer["id"] == json!(id) {
        anyhow::ensure!(answer["result"]["product"].is_string(), "unexpected answer: {answer}");
        return Ok(started.elapsed());
      }
    }
  }
  anyhow::bail!("the session's socket closed")
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let org = Org::create(&stack.url(), "Sessions", stack.database_url(), "enterprise").await?;
  let per = u32::try_from(args.sessions.div_ceil(args.session_runners))?;
  let (location, _, key) = org.location("session pool").await?;
  for n in 0..args.session_runners {
    stack.runner(&format!("sessions-{n}"), &key, per + 4, per)?;
  }
  org.wait_runners(&location, args.session_runners).await?;
  let idle = stack.memory().await;
  let page = format!("http://{}/", crate::monitors::target().await?);

  let started = Instant::now();
  let opened: Vec<Opened> = futures::stream::iter(0..args.sessions)
    .map(|n| {
      let (org, location, page) = (&org, &location, &page);
      async move { open(org, location, &format!("agent {n}"), page).await }
    })
    .buffer_unordered(25)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .collect::<anyhow::Result<_>>()?;
  let all_admitted = started.elapsed();
  let starts: Vec<Duration> = futures::stream::iter(&opened)
    .map(|session| active(&org, &session.id))
    .buffer_unordered(50)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .collect::<anyhow::Result<_>>()?;
  let all_active = started.elapsed();

  // Every client through the second replica: the sessions whose runner
  // socket landed on the first are relayed between them.
  let port = stack.replicas[1].port;
  let mut clients = Vec::with_capacity(opened.len());
  let mut handshakes = Vec::with_capacity(opened.len());
  for session in &opened {
    let (socket, took) = connect(
      port,
      &format!("{}/projects/{}", org.slug, org.project),
      &session.id,
      &session.token,
    )
    .await?;
    clients.push(socket);
    handshakes.push(took);
  }
  let mut trips = Vec::new();
  for round in 0..3u64 {
    let timed = futures::future::join_all(clients.iter_mut().map(|socket| round_trip(socket, round + 1))).await;
    for took in timed {
      trips.push(took?);
    }
  }
  let holding = stack.memory().await;
  let relayed = relayed_share(stack.database_url(), &org.slug).await?;

  let ending = Instant::now();
  drop(clients);
  futures::stream::iter(&opened)
    .map(|session| {
      let org = &org;
      async move {
        org
          .post(&org.in_project(&format!("sessions/{}/end", session.id)), json!({}))
          .await
      }
    })
    .buffer_unordered(25)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .try_for_each(|answer| answer.and_then(|a| a.ok("ending").map(drop)))?;
  let ended = ending.elapsed();
  stack.stop_processes().await;

  Ok(json!({
    "sessions": args.sessions,
    "runners": args.session_runners,
    "admission": summary(&opened.iter().map(|s| s.admitted).collect::<Vec<_>>()),
    "refusedWithNoCapacity": opened.iter().map(|s| s.refusals).sum::<usize>(),
    "allAdmittedMs": crate::stats::ms(all_admitted),
    "toActive": summary(&starts),
    "allActiveMs": crate::stats::ms(all_active),
    "cdpHandshake": summary(&handshakes),
    "cdpRoundTrip": summary(&trips),
    "relayedBetweenReplicas": relayed,
    "endAllMs": crate::stats::ms(ended),
    "memoryIdle": idle,
    "memoryHolding": holding,
  }))
}

/// How many of the organization's sessions the first replica's runner
/// sockets hold, against all: those its clients reached through the other.
async fn relayed_share(database_url: &str, org: &str) -> anyhow::Result<Value> {
  let pool = sqlx::PgPool::connect(database_url).await?;
  let rows = sqlx::query!(
    r#"SELECT relay_url, count(*) AS "count!" FROM browser_sessions s JOIN organizations o ON o.id = s.org_id
       WHERE o.slug = $1 GROUP BY relay_url"#,
    org
  )
  .fetch_all(&pool)
  .await?;
  pool.close().await;
  Ok(Value::Object(
    rows
      .into_iter()
      .map(|row| (row.relay_url.unwrap_or_else(|| "none".to_owned()), json!(row.count)))
      .collect(),
  ))
}
