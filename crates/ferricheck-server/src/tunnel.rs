//! The live half of tunnels: the connections of agents this replica holds,
//! the links to replicas holding the others, and what jobs sent through
//! them.
//!
//! A job's connection travels worker, control plane, agent. The worker's
//! tunnel socket lands on some replica, which opens the connection on a
//! connection of one of the tunnel's agents: its own when it holds one,
//! else over a link to a replica that does, found from `tunnel_agents`.
//! One link per pair of replicas carries every stream between them, so
//! opening a connection costs a message, not a socket. Every hop is a
//! `ferricheck_core::mux` stream, flow controlled on its own, and the hops
//! are spliced end to end, so a slow reader anywhere holds back its own
//! connection's writer and nothing else.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::Message;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ferricheck_core::mux::{Control, Frame, Outgoing, Streams, Wire};
use ferricheck_core::tunnel::{
  AgentMessage, Allowlist, Halves, LINK_STREAMS, OPEN_TIMEOUT, Opened, Refusal, connect, refuse_open,
};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::events::EventKind;
use crate::state::AppState;

/// How long which replicas hold a tunnel's agents, and its allowlist, are
/// kept before being read again; a change to either clears them at once.
const CACHE_TTL: Duration = Duration::from_secs(5);
/// Stream messages waiting for a tunnel socket's writer, across its
/// streams; each stream's window keeps any one from filling it.
pub const SOCKET_QUEUE: usize = 1024;
const FLUSH_EVERY: Duration = Duration::from_secs(5);
const SEEN_EVERY: Duration = Duration::from_secs(30);
/// Distinct targets a job's record keeps; the rest are counted under `*`.
pub const MAX_TARGETS: usize = 100;
pub const LINK_PURPOSE: &str = "tunnel";

/// A socket of an agent held by this replica.
pub struct Agent {
  /// Its `tunnel_agents` row.
  pub row: Uuid,
  pub tunnel: Uuid,
  /// The agent process it belongs to, and the key it connected with.
  pub process: Uuid,
  pub key: Option<Uuid>,
  pub streams: Arc<Streams>,
  config: mpsc::Sender<String>,
  /// Cancelled to drop the connection.
  pub closed: CancellationToken,
  /// Leaving: it said goodbye or was told to stop, so it is given no new
  /// stream while the ones it carries finish.
  draining: std::sync::atomic::AtomicBool,
}

impl Agent {
  /// Queues `message` for the agent. A connection too far behind to take
  /// it is dropped: an agent must not keep working from a list that
  /// changed.
  pub fn send(&self, message: &AgentMessage) {
    if self
      .config
      .try_send(serde_json::to_string(message).unwrap_or_default())
      .is_err()
    {
      self.closed.cancel();
    }
  }
}

/// Which of a tunnel's sockets to drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Only {
  All,
  Agent(Uuid),
  Key(Uuid),
}

/// How long a socket told to stop gets to read it before it is closed.
const STOP_GRACE: Duration = Duration::from_millis(500);

impl Agent {
  /// Gives the socket no new stream; the agent is leaving.
  pub fn drain(&self) {
    self.draining.store(true, std::sync::atomic::Ordering::Relaxed);
  }

  fn taking_streams(&self) -> bool {
    !self.closed.is_cancelled() && !self.draining.load(std::sync::atomic::Ordering::Relaxed)
  }

  /// Tells the agent to stop for good, then closes the socket.
  pub fn stop(self: &Arc<Self>, reason: &str) {
    self.drain();
    self.send(&AgentMessage::Stop {
      reason: reason.to_owned(),
    });
    let closed = self.closed.clone();
    tokio::spawn(async move {
      tokio::time::sleep(STOP_GRACE).await;
      closed.cancel();
    });
  }
}

/// What an agent's socket writer sends.
pub struct AgentOutbox {
  pub streams: mpsc::Receiver<Outgoing>,
  pub config: mpsc::Receiver<String>,
}

/// A link this replica dialled to another, carrying streams it opens.
struct Link {
  streams: Arc<Streams>,
  closed: CancellationToken,
}

/// Where a job's connection went and how it ended, as its record keys it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamKey {
  pub tunnel: Uuid,
  pub job: Uuid,
  pub host: String,
  pub port: u16,
  pub outcome: Opened,
}

/// What a job is, for its streams' record.
#[derive(Debug, Clone, Default)]
pub struct JobMeta {
  pub kind: String,
  pub check: Option<Uuid>,
  pub suite_run: Option<Uuid>,
  pub session: Option<Uuid>,
}

/// One connection's part of a record.
#[derive(Debug, Clone, Copy, Default)]
pub struct Crossed {
  pub up: u64,
  pub down: u64,
  pub duration: Duration,
}

struct Totals {
  meta: Arc<JobMeta>,
  streams: i32,
  bytes_up: i64,
  bytes_down: i64,
  duration_ms: i64,
  max_ms: i32,
  error: Option<String>,
  first: DateTime<Utc>,
  last: DateTime<Utc>,
}

impl Totals {
  /// Adds what an earlier flush failed to write.
  fn absorb(&mut self, earlier: Self) {
    self.streams = self.streams.saturating_add(earlier.streams);
    self.bytes_up = self.bytes_up.saturating_add(earlier.bytes_up);
    self.bytes_down = self.bytes_down.saturating_add(earlier.bytes_down);
    self.duration_ms = self.duration_ms.saturating_add(earlier.duration_ms);
    self.max_ms = self.max_ms.max(earlier.max_ms);
    self.first = self.first.min(earlier.first);
    if self.error.is_none() {
      self.error = earlier.error;
    }
  }
}

type Route = (Uuid, url::Url);
/// A tunnel's allowlist as last read, `None` once it is gone.
type Cached = (Instant, Option<Arc<Allowlist>>);

#[derive(Default)]
pub struct Tunnels {
  agents: Mutex<FxHashMap<Uuid, Vec<Arc<Agent>>>>,
  links: Mutex<FxHashMap<Uuid, Arc<Link>>>,
  /// Held while dialling, so connections opened together share one link.
  dialling: tokio::sync::Mutex<()>,
  routes: Mutex<FxHashMap<Uuid, (Instant, Vec<Route>)>>,
  allowlists: Mutex<FxHashMap<Uuid, Cached>>,
  log: Mutex<FxHashMap<StreamKey, Totals>>,
}

impl Tunnels {
  /// Takes on an agent's socket.
  pub fn attach(&self, row: Uuid, tunnel: Uuid, agent: Uuid, key: Option<Uuid>) -> (Arc<Agent>, AgentOutbox) {
    let (out, streams) = mpsc::channel(SOCKET_QUEUE);
    let (config, configs) = mpsc::channel(8);
    let agent = Arc::new(Agent {
      row,
      tunnel,
      process: agent,
      key,
      streams: Streams::new(out, ferricheck_core::tunnel::AGENT_STREAMS),
      config,
      closed: CancellationToken::new(),
      draining: std::sync::atomic::AtomicBool::new(false),
    });
    self.agents.lock().entry(tunnel).or_default().push(agent.clone());
    (
      agent,
      AgentOutbox {
        streams,
        config: configs,
      },
    )
  }

  pub fn detach(&self, agent: &Arc<Agent>) {
    agent.closed.cancel();
    agent.streams.close_all();
    let mut agents = self.agents.lock();
    if let Some(held) = agents.get_mut(&agent.tunnel) {
      held.retain(|other| !Arc::ptr_eq(other, agent));
      if held.is_empty() {
        agents.remove(&agent.tunnel);
      }
    }
  }

  /// Whether any connection of `tunnel` is held here.
  #[must_use]
  pub fn holds(&self, tunnel: Uuid) -> bool {
    self.agents.lock().contains_key(&tunnel)
  }

  /// Tells every connection of `tunnel` held here what it may reach now.
  pub fn configure(&self, tunnel: Uuid, message: &AgentMessage) {
    for agent in self.agents.lock().get(&tunnel).into_iter().flatten() {
      agent.send(message);
    }
  }

  /// Drops every socket of `tunnel` held here, or those of one agent or
  /// key. With a reason, each agent is first told to stop for good, so it
  /// does not dial again.
  pub fn disconnect(&self, tunnel: Uuid, only: Only, stop: Option<&str>) {
    for agent in self.agents.lock().get(&tunnel).into_iter().flatten() {
      let picked = match only {
        Only::All => true,
        Only::Agent(id) => agent.process == id,
        Only::Key(id) => agent.key == Some(id),
      };
      if !picked {
        continue;
      }
      match stop {
        Some(reason) => agent.stop(reason),
        None => agent.closed.cancel(),
      }
    }
  }

  /// Gives one agent's sockets held here no new stream: it said goodbye
  /// and closes them once what they carry is done.
  pub fn drain_agent(&self, tunnel: Uuid, agent: Uuid) {
    for held in self.agents.lock().get(&tunnel).into_iter().flatten() {
      if held.process == agent {
        held.drain();
      }
    }
  }

  /// Forgets what is known about `tunnel`, after a change to it.
  pub fn forget(&self, tunnel: Uuid) {
    self.routes.lock().remove(&tunnel);
    self.allowlists.lock().remove(&tunnel);
  }

  fn forget_all(&self) {
    self.routes.lock().clear();
    self.allowlists.lock().clear();
  }

  /// The least busy connection of `tunnel` held here.
  fn local(&self, tunnel: Uuid) -> Option<Arc<Agent>> {
    self
      .agents
      .lock()
      .get(&tunnel)?
      .iter()
      .filter(|agent| agent.taking_streams())
      .min_by_key(|agent| agent.streams.len())
      .cloned()
  }

  /// The tunnel's allowlist; `None` when it was deleted or closed.
  pub async fn allowlist(&self, state: &AppState, tunnel: Uuid) -> Result<Option<Arc<Allowlist>>, sqlx::Error> {
    if let Some((at, list)) = self.allowlists.lock().get(&tunnel)
      && at.elapsed() < CACHE_TTL
    {
      return Ok(list.clone());
    }
    let entries = sqlx::query_scalar!(
      "SELECT allowlist FROM tunnels WHERE id = $1 AND closed_at IS NULL",
      tunnel
    )
    .fetch_optional(&state.db)
    .await?;
    let list = entries.map(|entries| Arc::new(Allowlist::parse(&entries).unwrap_or_default()));
    self.allowlists.lock().insert(tunnel, (Instant::now(), list.clone()));
    Ok(list)
  }

  /// Opens a connection to `host:port` through one of `tunnel`'s agents,
  /// wherever it is held.
  pub async fn open(
    &self,
    state: &AppState,
    tunnel: Uuid,
    host: &str,
    port: u16,
    job: Option<Uuid>,
  ) -> Result<Halves, Refusal> {
    if let Some(agent) = self.local(tunnel) {
      return connect(&agent.streams, host, port, (None, job), OPEN_TIMEOUT).await;
    }
    self.open_elsewhere(state, tunnel, host, port, job).await
  }

  /// Opens a connection only on an agent held here, for a link from a
  /// replica that found it here, so a stale route never bounces on.
  pub async fn open_here(&self, tunnel: Uuid, host: &str, port: u16, job: Option<Uuid>) -> Result<Halves, Refusal> {
    match self.local(tunnel) {
      Some(agent) => connect(&agent.streams, host, port, (None, job), OPEN_TIMEOUT).await,
      None => Err(Refusal::new(
        Opened::NoAgent,
        "the tunnel's agent left this replica; try again",
      )),
    }
  }

  async fn open_elsewhere(
    &self,
    state: &AppState,
    tunnel: Uuid,
    host: &str,
    port: u16,
    job: Option<Uuid>,
  ) -> Result<Halves, Refusal> {
    let routes = self
      .routes(state, tunnel)
      .await
      .map_err(|error| Refusal::new(Opened::NoAgent, format!("could not look the tunnel up: {error}")))?;
    if routes.is_empty() {
      return Err(Refusal::new(Opened::NoAgent, "no agent of this tunnel is connected"));
    }
    // Spread a job's connections across the replicas holding agents.
    let pick = usize::from(rand::random::<u16>()) % routes.len();
    let (replica, address) = &routes[pick];
    let link = self.link(state, *replica, address).await.map_err(|error| {
      self.forget(tunnel);
      Refusal::new(
        Opened::NoAgent,
        format!("the replica holding the tunnel's agent could not be reached: {error:#}"),
      )
    })?;
    connect(&link.streams, host, port, (Some(tunnel), job), OPEN_TIMEOUT).await
  }

  /// The other replicas holding a live connection of `tunnel`.
  async fn routes(&self, state: &AppState, tunnel: Uuid) -> Result<Vec<Route>, sqlx::Error> {
    if let Some((at, routes)) = self.routes.lock().get(&tunnel)
      && at.elapsed() < CACHE_TTL
    {
      return Ok(routes.clone());
    }
    let rows = sqlx::query!(
      r#"SELECT DISTINCT replica, relay_url AS "relay_url!" FROM tunnel_agents
         WHERE tunnel_id = $1 AND replica <> $2 AND relay_url IS NOT NULL
           AND seen_at > now() - interval '90 seconds'"#,
      tunnel,
      state.relay.replica,
    )
    .fetch_all(&state.db)
    .await?;
    let routes: Vec<Route> = rows
      .into_iter()
      .filter_map(|row| Some((row.replica, row.relay_url.parse().ok()?)))
      .collect();
    self.routes.lock().insert(tunnel, (Instant::now(), routes.clone()));
    Ok(routes)
  }

  /// The link to `replica`, dialled when there is none.
  async fn link(&self, state: &AppState, replica: Uuid, address: &url::Url) -> anyhow::Result<Arc<Link>> {
    if let Some(link) = self.live_link(replica) {
      return Ok(link);
    }
    let _dialling = self.dialling.lock().await;
    if let Some(link) = self.live_link(replica) {
      return Ok(link);
    }
    let url = address.join("internal/v1/tunnels/link")?;
    let request = state.relay.http.get(url).header(
      crate::relay::RELAY_TOKEN_HEADER,
      crate::relay::relay_token(&state.crypto, replica, LINK_PURPOSE)?,
    );
    let socket = ferricheck_core::recording::websocket(request).await?;
    let (out, outgoing) = mpsc::channel(SOCKET_QUEUE);
    let link = Arc::new(Link {
      streams: Streams::new(out, LINK_STREAMS),
      closed: CancellationToken::new(),
    });
    self.links.lock().insert(replica, link.clone());
    let (held, shutdown) = (link.clone(), state.shutdown.clone());
    let state = state.clone();
    tokio::spawn(async move {
      let stop = held.closed.clone();
      let stopping = {
        let stop = stop.clone();
        async move {
          shutdown.cancelled().await;
          stop.cancel();
        }
      };
      let (_texts, texts) = mpsc::channel(1);
      let handlers = ferricheck_core::mux::Handlers {
        open: |control: Control| refuse_open(&held.streams, &control),
        text: |_: String| {},
      };
      tokio::select! {
        () = ferricheck_core::mux::drive(ferricheck_core::mux::Tungstenite, socket, held.streams.clone(), outgoing, texts, handlers, stop.clone()) => {},
        () = stopping => {},
      }
      stop.cancel();
      let mut links = state.tunnels.links.lock();
      if links.get(&replica).is_some_and(|current| Arc::ptr_eq(current, &held)) {
        links.remove(&replica);
      }
    });
    Ok(link)
  }

  fn live_link(&self, replica: Uuid) -> Option<Arc<Link>> {
    self
      .links
      .lock()
      .get(&replica)
      .filter(|link| !link.closed.is_cancelled())
      .cloned()
  }

  /// Adds one connection to its job's record.
  pub fn record(&self, key: StreamKey, meta: &Arc<JobMeta>, crossed: Crossed, error: Option<&str>) {
    let now = Utc::now();
    let ms = i64::try_from(crossed.duration.as_millis()).unwrap_or(i64::MAX);
    let mut log = self.log.lock();
    let totals = log.entry(key).or_insert_with(|| Totals {
      meta: meta.clone(),
      streams: 0,
      bytes_up: 0,
      bytes_down: 0,
      duration_ms: 0,
      max_ms: 0,
      error: None,
      first: now,
      last: now,
    });
    totals.streams = totals.streams.saturating_add(1);
    totals.bytes_up = totals
      .bytes_up
      .saturating_add(i64::try_from(crossed.up).unwrap_or(i64::MAX));
    totals.bytes_down = totals
      .bytes_down
      .saturating_add(i64::try_from(crossed.down).unwrap_or(i64::MAX));
    totals.duration_ms = totals.duration_ms.saturating_add(ms);
    totals.max_ms = totals.max_ms.max(i32::try_from(ms).unwrap_or(i32::MAX));
    totals.last = now;
    if let Some(error) = error {
      totals.error = Some(error.chars().take(300).collect());
    }
  }

  /// Writes what was recorded since the last flush, adding it to each
  /// record already written.
  pub async fn flush(&self, db: &sqlx::PgPool) -> sqlx::Result<()> {
    let taken: Vec<(StreamKey, Totals)> = std::mem::take(&mut *self.log.lock()).into_iter().collect();
    if taken.is_empty() {
      return Ok(());
    }
    let mut columns = Columns::default();
    for (key, totals) in &taken {
      columns.push(key, totals);
    }
    let written = sqlx::query!(
      r#"INSERT INTO tunnel_streams (tunnel_id, job_id, job_kind, check_id, suite_run_id, session_id, host, port,
                                     outcome, streams, bytes_up, bytes_down, duration_ms, max_duration_ms, error,
                                     first_at, last_at)
         SELECT r.tunnel_id, r.job_id, r.job_kind, c.id, s.id, b.id, r.host, r.port, r.outcome, r.streams,
                r.bytes_up, r.bytes_down, r.duration_ms, r.max_duration_ms, r.error, r.first_at, r.last_at
         FROM UNNEST($1::uuid[], $2::uuid[], $3::text[], $4::uuid[], $5::uuid[], $6::uuid[], $7::text[], $8::int[],
                     $9::text[], $10::int[], $11::bigint[], $12::bigint[], $13::bigint[], $14::int[], $15::text[],
                     $16::timestamptz[], $17::timestamptz[])
              AS r(tunnel_id, job_id, job_kind, check_id, suite_run_id, session_id, host, port, outcome, streams,
                   bytes_up, bytes_down, duration_ms, max_duration_ms, error, first_at, last_at)
         JOIN tunnels t ON t.id = r.tunnel_id
         LEFT JOIN checks c ON c.id = r.check_id
         LEFT JOIN suite_runs s ON s.id = r.suite_run_id
         LEFT JOIN browser_sessions b ON b.id = r.session_id
         ON CONFLICT (tunnel_id, job_id, host, port, outcome) DO UPDATE SET
           streams = tunnel_streams.streams + EXCLUDED.streams,
           bytes_up = tunnel_streams.bytes_up + EXCLUDED.bytes_up,
           bytes_down = tunnel_streams.bytes_down + EXCLUDED.bytes_down,
           duration_ms = tunnel_streams.duration_ms + EXCLUDED.duration_ms,
           max_duration_ms = greatest(tunnel_streams.max_duration_ms, EXCLUDED.max_duration_ms),
           error = coalesce(EXCLUDED.error, tunnel_streams.error),
           last_at = EXCLUDED.last_at"#,
      &columns.tunnel,
      &columns.job,
      &columns.kind,
      &columns.check as &[Option<Uuid>],
      &columns.suite_run as &[Option<Uuid>],
      &columns.session as &[Option<Uuid>],
      &columns.host,
      &columns.port,
      &columns.outcome,
      &columns.streams,
      &columns.bytes_up,
      &columns.bytes_down,
      &columns.duration,
      &columns.max,
      &columns.error as &[Option<String>],
      &columns.first,
      &columns.last,
    )
    .execute(db)
    .await;
    if written.is_err() {
      // Put the counts back for the next flush rather than lose them; a
      // database that stays away loses them with the replica.
      let mut log = self.log.lock();
      for (key, totals) in taken {
        match log.entry(key) {
          std::collections::hash_map::Entry::Occupied(mut newer) => newer.get_mut().absorb(totals),
          std::collections::hash_map::Entry::Vacant(empty) => {
            empty.insert(totals);
          },
        }
      }
    }
    written.map(|_| ())
  }
}

#[derive(Default)]
struct Columns {
  tunnel: Vec<Uuid>,
  job: Vec<Uuid>,
  kind: Vec<String>,
  check: Vec<Option<Uuid>>,
  suite_run: Vec<Option<Uuid>>,
  session: Vec<Option<Uuid>>,
  host: Vec<String>,
  port: Vec<i32>,
  outcome: Vec<String>,
  streams: Vec<i32>,
  bytes_up: Vec<i64>,
  bytes_down: Vec<i64>,
  duration: Vec<i64>,
  max: Vec<i32>,
  error: Vec<Option<String>>,
  first: Vec<DateTime<Utc>>,
  last: Vec<DateTime<Utc>>,
}

impl Columns {
  fn push(&mut self, key: &StreamKey, totals: &Totals) {
    self.tunnel.push(key.tunnel);
    self.job.push(key.job);
    self.kind.push(totals.meta.kind.clone());
    self.check.push(totals.meta.check);
    self.suite_run.push(totals.meta.suite_run);
    self.session.push(totals.meta.session);
    self.host.push(key.host.clone());
    self.port.push(i32::from(key.port));
    self.outcome.push(key.outcome.as_str().to_owned());
    self.streams.push(totals.streams);
    self.bytes_up.push(totals.bytes_up);
    self.bytes_down.push(totals.bytes_down);
    self.duration.push(totals.duration_ms);
    self.max.push(totals.max_ms);
    self.error.push(totals.error.clone());
    self.first.push(totals.first);
    self.last.push(totals.last);
  }
}

/// axum's messages, as a socket served here carries them.
pub struct Axum;

impl Wire for Axum {
  type Message = Message;

  fn text(text: String) -> Message {
    Message::Text(text.into())
  }

  fn binary(data: Vec<u8>) -> Message {
    Message::Binary(data.into())
  }

  fn ping() -> Message {
    Message::Ping(Bytes::new())
  }

  fn frame(message: Message) -> Frame {
    match message {
      Message::Text(text) => Frame::Text(text.as_str().to_owned()),
      Message::Binary(data) => Frame::Binary(data),
      Message::Close(_) => Frame::Close,
      Message::Ping(_) | Message::Pong(_) => Frame::Other,
    }
  }
}

/// What changed about a tunnel, as `tunnel.updated` says.
async fn on_event(state: &AppState, event: &crate::events::Event) {
  if event.kind != EventKind::TunnelUpdated {
    return;
  }
  let Some(tunnel) = event.data["tunnelId"].as_str().and_then(|id| id.parse::<Uuid>().ok()) else {
    return;
  };
  state.tunnels.forget(tunnel);
  match event.data["change"].as_str() {
    // The allowlist is read rather than carried: at its longest it would
    // not fit in a notification.
    Some("allowlist") if state.tunnels.holds(tunnel) => {
      let row = sqlx::query!("SELECT name, allowlist FROM tunnels WHERE id = $1", tunnel)
        .fetch_optional(&state.db)
        .await;
      match row {
        Ok(Some(row)) => state.tunnels.configure(
          tunnel,
          &AgentMessage::Config {
            tunnel,
            name: row.name,
            allowlist: row.allowlist,
          },
        ),
        Ok(None) => {},
        Err(error) => tracing::warn!(%tunnel, %error, "could not read a tunnel's allowlist for its agents"),
      }
    },
    // Its project was archived or deleted: agents dial again until it is
    // back.
    Some("stopped") => state.tunnels.disconnect(tunnel, Only::All, None),
    Some(change @ ("deleted" | "closed")) => {
      state
        .tunnels
        .disconnect(tunnel, Only::All, Some(crate::api::tunnels::stop_reason(change)));
    },
    Some("agent_goodbye") => {
      if let Some(agent) = event.data["agentId"].as_str().and_then(|id| id.parse::<Uuid>().ok()) {
        state.tunnels.drain_agent(tunnel, agent);
      }
    },
    Some("agent_disconnected") => {
      if let Some(agent) = event.data["agentId"].as_str().and_then(|id| id.parse().ok()) {
        state.tunnels.disconnect(
          tunnel,
          Only::Agent(agent),
          Some(crate::api::tunnels::stop_reason("kicked")),
        );
      }
    },
    Some("key_revoked") if event.data["disconnect"].as_bool() == Some(true) => {
      if let Some(key) = event.data["keyId"].as_str().and_then(|id| id.parse().ok()) {
        state.tunnels.disconnect(
          tunnel,
          Only::Key(key),
          Some(crate::api::tunnels::stop_reason("key_revoked")),
        );
      }
    },
    _ => {},
  }
}

/// Renews the sockets held here, and the agents they belong to.
async fn renew(state: &AppState) -> sqlx::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE tunnel_agents SET seen_at = now() WHERE replica = $1",
    state.relay.replica
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE tunnel_agent_sessions s SET last_seen_at = now()
     FROM (SELECT DISTINCT tunnel_id, agent_id FROM tunnel_agents WHERE replica = $1) a
     WHERE s.tunnel_id = a.tunnel_id AND s.agent_id = a.agent_id AND s.disconnected_at IS NULL",
    state.relay.replica
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await
}

/// This replica's part in keeping tunnels: passing changes on to the agents
/// it holds, renewing their rows, and writing what jobs sent.
pub async fn run_replica(state: AppState) {
  let mut events = state.hub.subscribe();
  let mut flush = tokio::time::interval(FLUSH_EVERY);
  let mut seen = tokio::time::interval(SEEN_EVERY);
  loop {
    tokio::select! {
      event = events.recv() => match event {
        Ok(event) => on_event(&state, &event).await,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => state.tunnels.forget_all(),
        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
      },
      _ = flush.tick() => {
        if let Err(error) = state.tunnels.flush(&state.db).await {
          tracing::warn!(%error, "could not record tunnel streams");
        }
      },
      _ = seen.tick() => {
        if let Err(error) = renew(&state).await {
          tracing::warn!(%error, "could not renew the tunnel agents held here");
        }
      },
      () = state.shutdown.cancelled() => {
        let _ = state.tunnels.flush(&state.db).await;
        return;
      },
    }
  }
}
