//! Cross-replica signalling over Postgres `LISTEN/NOTIFY`.
//!
//! Writers call `pg_notify` inside their transaction, so a notification is
//! delivered on commit and never for work that rolled back. One listener per
//! replica fans notifications out: organization events to SSE subscribers,
//! job wakeups to one runner long-polling on that location, and jobs taken
//! away from a runner to its heartbeat.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Postgres};
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

pub const EVENTS_CHANNEL: &str = "fc_events";
pub const JOBS_CHANNEL: &str = "fc_jobs";
/// Written by the `jobs_withdrawn` triggers: `{"runner": ..., "job": ...}`.
pub const CANCEL_CHANNEL: &str = "fc_cancel";

/// A job its runner must stop. `runner` is nil when the listener lost its
/// connection and anything may have been missed; `job` is nil when what an
/// admin said about the runner changed (paused, resumed, draining,
/// removed), so its heartbeat answers at once.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Withdrawn {
  pub runner: Uuid,
  pub job: Uuid,
}

/// What an event says changed, as the stream names it: the SSE event's
/// type and `Event.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub enum EventKind {
  #[serde(rename = "run.completed")]
  RunCompleted,
  #[serde(rename = "run.diagnosed")]
  RunDiagnosed,
  #[serde(rename = "job.completed")]
  JobCompleted,
  #[serde(rename = "incident.opened")]
  IncidentOpened,
  #[serde(rename = "incident.updated")]
  IncidentUpdated,
  #[serde(rename = "incident.resolved")]
  IncidentResolved,
  #[serde(rename = "check.updated")]
  CheckUpdated,
  #[serde(rename = "agent_run.updated")]
  AgentRunUpdated,
  #[serde(rename = "session.updated")]
  SessionUpdated,
  #[serde(rename = "location.updated")]
  LocationUpdated,
  #[serde(rename = "runner.updated")]
  RunnerUpdated,
  #[serde(rename = "observability.updated")]
  ObservabilityUpdated,
  #[serde(rename = "config.updated")]
  ConfigUpdated,
  #[serde(rename = "agent.updated")]
  AgentUpdated,
  #[serde(rename = "suite.updated")]
  SuiteUpdated,
  #[serde(rename = "tunnel.updated")]
  TunnelUpdated,
  #[serde(rename = "visual.updated")]
  VisualUpdated,
  #[serde(rename = "project.updated")]
  ProjectUpdated,
  #[serde(rename = "access.updated")]
  AccessUpdated,
  #[serde(rename = "alerting.updated")]
  AlertingUpdated,
  #[serde(rename = "status_page.updated")]
  StatusPageUpdated,
  #[serde(rename = "billing.updated")]
  BillingUpdated,
  #[serde(rename = "org.updated")]
  OrgUpdated,
}

impl EventKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::RunCompleted => "run.completed",
      Self::RunDiagnosed => "run.diagnosed",
      Self::JobCompleted => "job.completed",
      Self::IncidentOpened => "incident.opened",
      Self::IncidentUpdated => "incident.updated",
      Self::IncidentResolved => "incident.resolved",
      Self::CheckUpdated => "check.updated",
      Self::AgentRunUpdated => "agent_run.updated",
      Self::SessionUpdated => "session.updated",
      Self::LocationUpdated => "location.updated",
      Self::RunnerUpdated => "runner.updated",
      Self::ObservabilityUpdated => "observability.updated",
      Self::ConfigUpdated => "config.updated",
      Self::AgentUpdated => "agent.updated",
      Self::SuiteUpdated => "suite.updated",
      Self::TunnelUpdated => "tunnel.updated",
      Self::VisualUpdated => "visual.updated",
      Self::ProjectUpdated => "project.updated",
      Self::AccessUpdated => "access.updated",
      Self::AlertingUpdated => "alerting.updated",
      Self::StatusPageUpdated => "status_page.updated",
      Self::BillingUpdated => "billing.updated",
      Self::OrgUpdated => "org.updated",
    }
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Event {
  #[serde(skip_serializing)]
  pub org_id: Uuid,
  /// The project the event is about, also in `data` as `projectId`; none
  /// for an organization's own (locations, channels, runners).
  #[serde(skip_serializing)]
  pub project_id: Option<Uuid>,
  /// `run.completed`, `job.completed`, `incident.opened`, `incident.updated`,
  /// `incident.resolved`, `check.updated`, `agent_run.updated` (a run of the built-in agent took a step, proposed an action or ended), `session.updated`,
  /// `location.updated`, `observability.updated`, `config.updated` (secrets,
  /// variables, environments and trust policies), `agent.updated`,
  /// `suite.updated` (a suite run started, recorded results, or got its
  /// verdict), `visual.updated` (screenshot comparisons were approved or
  /// rejected, or a branch's baselines merged), `project.updated` (a
  /// project was created, changed or deleted), `access.updated` (who
  /// reaches a project, or a member's role, changed), `alerting.updated`
  /// (an alert route or maintenance window was added, changed or removed),
  /// `billing.updated` (the plan, the subscription or a usage refusal
  /// changed).
  #[serde(rename = "type")]
  pub kind: EventKind,
  /// What the event is about. One too large to pass between replicas keeps
  /// only its ids and other short values, with `refetch: true`: read the
  /// rest again.
  pub data: serde_json::Value,
  /// Lazily serialized JSON of `data` so SSE fan-out serializes once per event
  /// instead of once per connected browser tab.
  #[serde(skip)]
  serialized_data: std::sync::OnceLock<String>,
}

impl Event {
  #[must_use]
  pub fn new(org_id: Uuid, project_id: Option<Uuid>, kind: EventKind, data: serde_json::Value) -> Self {
    Self {
      org_id,
      project_id,
      kind,
      data,
      serialized_data: std::sync::OnceLock::new(),
    }
  }

  /// Cached JSON encoding of `self.data`, computed at most once across all SSE
  /// subscribers receiving this event.
  #[must_use]
  pub fn data_json(&self) -> &str {
    self
      .serialized_data
      .get_or_init(|| serde_json::to_string(&self.data).unwrap_or_else(|_| "{}".to_owned()))
  }
}

#[derive(Serialize, Deserialize)]
struct Wire {
  org: Uuid,
  project: Option<Uuid>,
  kind: EventKind,
  data: serde_json::Value,
}

#[derive(Serialize)]
struct WireRef<'a, T: Serialize> {
  org: Uuid,
  project: Option<Uuid>,
  kind: EventKind,
  data: &'a T,
}

/// Postgres refuses a `NOTIFY` payload of 8000 bytes or more, failing the
/// transaction that sent it.
const MAX_PAYLOAD: usize = 7900;
/// The longest string an event cut down to fit keeps: an id, a status, a
/// name.
const MAX_KEPT_STRING: usize = 200;

/// Queues an event for delivery when `tx` commits. An event about a
/// project names it, and reaches only those who reach the project. Data too
/// large to notify is cut down to its short top-level values with
/// `"refetch": true`, saying the rest must be read again.
pub async fn publish<'e, E>(
  executor: E,
  org_id: Uuid,
  project: Option<Uuid>,
  kind: EventKind,
  data: serde_json::Value,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let payload = event_payload(org_id, project, kind, data).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
  sqlx::query!("SELECT FROM pg_notify($1, $2)", EVENTS_CHANNEL, payload)
    .execute(executor)
    .await?;
  Ok(())
}

/// [`publish`] for an event written as often as runs are recorded: it is
/// queued in `tx` and notified by [`run_outbox`] a moment after `tx`
/// commits, with others. Each transaction that notifies takes, through its
/// commit, a lock every other notifying transaction waits for, so a NOTIFY
/// in each run's own transaction let only one run be recorded at a time.
pub async fn publish_soon<'e, E>(
  executor: E,
  events: impl IntoIterator<Item = (Uuid, Option<Uuid>, EventKind, serde_json::Value)>,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let payloads = events
    .into_iter()
    .map(|(org, project, kind, data)| event_payload(org, project, kind, data))
    .collect::<serde_json::Result<Vec<String>>>()
    .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
  if payloads.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    "INSERT INTO event_outbox (payload) SELECT * FROM unnest($1::text[])",
    &payloads
  )
  .execute(executor)
  .await?;
  Ok(())
}

/// Events [`run_outbox`] notifies in one transaction.
const OUTBOX_BATCH: i64 = 1000;

/// Notifies what [`publish_soon`] queued, oldest first, a batch per
/// transaction, every replica taking what the others have not.
pub async fn run_outbox(db: PgPool) {
  let mut tick = tokio::time::interval(Duration::from_millis(100));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    if let Err(error) = crate::sweep::drain(OUTBOX_BATCH, || async {
      send_outbox(&db).await.map(crate::sweep::Pass::moved)
    })
    .await
    {
      tracing::error!(%error, "sending queued events failed");
    }
  }
}

pub async fn send_outbox(db: &PgPool) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"WITH sent AS (
         DELETE FROM event_outbox
         WHERE id IN (SELECT id FROM event_outbox ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED)
         RETURNING id, payload
       )
       SELECT count(pg_notify($1, s.payload)) AS "sent!" FROM (SELECT * FROM sent ORDER BY id) s"#,
    EVENTS_CHANNEL,
    OUTBOX_BATCH,
  )
  .fetch_one(db)
  .await
}

/// [`publish`] for many events in one statement, as a sweep settling
/// thousands of jobs sends them.
pub async fn publish_all<'e, E>(
  executor: E,
  events: impl IntoIterator<Item = (Uuid, Option<Uuid>, EventKind, serde_json::Value)>,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let payloads = events
    .into_iter()
    .map(|(org, project, kind, data)| event_payload(org, project, kind, data))
    .collect::<serde_json::Result<Vec<String>>>()
    .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
  if payloads.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    "SELECT FROM unnest($2::text[]) AS p, pg_notify($1, p)",
    EVENTS_CHANNEL,
    &payloads,
  )
  .execute(executor)
  .await?;
  Ok(())
}

pub(crate) fn event_payload(
  org: Uuid,
  project: Option<Uuid>,
  kind: EventKind,
  mut data: serde_json::Value,
) -> serde_json::Result<String> {
  if let (Some(project), Some(fields)) = (project, data.as_object_mut()) {
    fields.insert("projectId".to_owned(), serde_json::Value::String(project.to_string()));
  }
  payload(org, project, kind, data)
}

fn payload(org: Uuid, project: Option<Uuid>, kind: EventKind, data: serde_json::Value) -> serde_json::Result<String> {
  let full = serde_json::to_string(&WireRef {
    org,
    project,
    kind,
    data: &data,
  })?;
  if full.len() < MAX_PAYLOAD {
    return Ok(full);
  }
  tracing::warn!(
    kind = kind.as_str(),
    bytes = full.len(),
    "an event too large to notify was cut down"
  );
  let mut kept: serde_json::Map<String, serde_json::Value> = match data {
    serde_json::Value::Object(fields) => fields
      .into_iter()
      .filter(|(_, value)| match value {
        serde_json::Value::String(text) => text.len() <= MAX_KEPT_STRING,
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => false,
        _ => true,
      })
      .collect(),
    _ => serde_json::Map::new(),
  };
  kept.insert("refetch".to_owned(), serde_json::Value::Bool(true));
  let cut = serde_json::to_string(&WireRef {
    org,
    project,
    kind,
    data: &kept,
  })?;
  if cut.len() < MAX_PAYLOAD {
    return Ok(cut);
  }
  kept.retain(|key, _| key.ends_with("Id") || key == "refetch");
  serde_json::to_string(&WireRef {
    org,
    project,
    kind,
    data: &kept,
  })
}

pub async fn wake_location<'e, E>(executor: E, location_id: Uuid) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query!("SELECT FROM pg_notify($1, $2)", JOBS_CHANNEL, location_id.to_string())
    .execute(executor)
    .await?;
  Ok(())
}

/// Wakes every location in `location_ids` in one round trip.
pub async fn wake_locations<'e, E>(executor: E, location_ids: &[Uuid]) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  if location_ids.is_empty() {
    return Ok(());
  }
  sqlx::query!(
    "SELECT FROM unnest($2::uuid[]) AS loc, pg_notify($1, loc::text)",
    JOBS_CHANNEL,
    location_ids,
  )
  .execute(executor)
  .await?;
  Ok(())
}

/// Makes the runner's heartbeat in flight answer now, so it learns at
/// once that it was paused, resumed, asked to drain or removed.
pub async fn nudge_runners<'e, E>(executor: E, runners: &[Uuid]) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query!(
    "SELECT FROM unnest($2::uuid[]) AS r,
       pg_notify($1, json_build_object('runner', r, 'job', '00000000-0000-0000-0000-000000000000'::uuid)::text)",
    CANCEL_CHANNEL,
    runners,
  )
  .execute(executor)
  .await?;
  Ok(())
}

#[derive(Clone)]
pub struct EventHub {
  events: broadcast::Sender<Arc<Event>>,
  withdrawn: broadcast::Sender<Withdrawn>,
  lanes: Arc<parking_lot::Mutex<Lanes>>,
}

#[derive(Default)]
struct Lanes {
  /// Counts the wakeups this replica heard. Kept outside individual lanes so
  /// dropping an idle lane never resets `seq` below an in-flight `pass`.
  seq: u64,
  /// Monotonic waiter id so dropping a previously woken `Parked` can never
  /// collide with a waiter parked in a recreated lane.
  next: u64,
  by_location: FxHashMap<Uuid, Lane>,
}

/// The runners long-polling one location for work, in the order they
/// parked. A wakeup goes to one of them; the one woken passes it on while
/// due work is left (`EventHub::pass`), so a job wakes one runner rather
/// than every runner waiting there.
#[derive(Default)]
struct Lane {
  waiting: VecDeque<Waiter>,
}

struct Waiter {
  id: u64,
  looked: u64,
  wake: oneshot::Sender<u64>,
}

impl Lane {
  /// Wakes the longest waiting runner that has not looked since wakeup
  /// `seq`; false when there is none.
  fn pass(&mut self, seq: u64) -> bool {
    let mut at = 0;
    while at < self.waiting.len() {
      if self.waiting[at].looked >= seq {
        at += 1;
        continue;
      }
      if let Some(waiter) = self.waiting.remove(at)
        && waiter.wake.send(seq).is_ok()
      {
        return true;
      }
    }
    false
  }
}

/// A runner's place in its location's lane while it long-polls. Parked
/// before it looks at the queue, so a job queued while it looks still
/// wakes it.
pub struct Parked {
  hub: EventHub,
  location: Uuid,
  id: u64,
  woken: oneshot::Receiver<u64>,
}

impl Parked {
  /// The wakeup that woke it, once one does.
  pub async fn woken(&mut self) -> Option<u64> {
    (&mut self.woken).await.ok()
  }
}

impl Drop for Parked {
  fn drop(&mut self) {
    match self.woken.try_recv() {
      // Woken after it stopped waiting (it took work, or its wait ran out):
      // the wakeup goes to the next runner rather than nowhere.
      Ok(seq) => self.hub.pass(self.location, seq),
      // Still parked: remove our waiter and drop the lane once idle.
      Err(oneshot::error::TryRecvError::Empty) => {
        let mut lanes = self.hub.lanes.lock();
        if let Some(lane) = lanes.by_location.get_mut(&self.location) {
          lane.waiting.retain(|waiter| waiter.id != self.id);
          if lane.waiting.is_empty() {
            lanes.by_location.remove(&self.location);
          }
        }
      },
      // Already woken and consumed (or sender dropped): no longer in any lane.
      Err(oneshot::error::TryRecvError::Closed) => {},
    }
  }
}

impl Default for EventHub {
  fn default() -> Self {
    Self::new()
  }
}

impl EventHub {
  #[must_use]
  pub fn new() -> Self {
    Self {
      events: broadcast::channel(4096).0,
      withdrawn: broadcast::channel(1024).0,
      lanes: Arc::default(),
    }
  }

  #[must_use]
  pub fn subscribe(&self) -> broadcast::Receiver<Arc<Event>> {
    self.events.subscribe()
  }

  /// Jobs taken away from their runners, for heartbeats to pass on.
  #[must_use]
  pub fn withdrawn(&self) -> broadcast::Receiver<Withdrawn> {
    self.withdrawn.subscribe()
  }

  /// Parks a runner long-polling `location` at the back of its lane.
  #[must_use]
  pub fn park(&self, location: Uuid) -> Parked {
    let (wake, woken) = oneshot::channel();
    let mut lanes = self.lanes.lock();
    lanes.next += 1;
    let id = lanes.next;
    let looked = lanes.seq;
    let lane = lanes.by_location.entry(location).or_default();
    lane.waiting.push_back(Waiter { id, looked, wake });
    Parked {
      hub: self.clone(),
      location,
      id,
      woken,
    }
  }

  /// Passes wakeup `seq` on to the next runner at `location` that has not
  /// looked since, when the one it woke leaves due work behind.
  pub fn pass(&self, location: Uuid, seq: u64) {
    let mut lanes = self.lanes.lock();
    if let Some(lane) = lanes.by_location.get_mut(&location) {
      lane.pass(seq);
      if lane.waiting.is_empty() {
        lanes.by_location.remove(&location);
      }
    }
  }

  fn wake(&self, location: Uuid) {
    let mut lanes = self.lanes.lock();
    if lanes.by_location.contains_key(&location) {
      lanes.seq += 1;
      let seq = lanes.seq;
      if let Some(lane) = lanes.by_location.get_mut(&location) {
        lane.pass(seq);
        if lane.waiting.is_empty() {
          lanes.by_location.remove(&location);
        }
      }
    }
  }

  fn wake_all(&self) {
    {
      let mut lanes = self.lanes.lock();
      if !lanes.by_location.is_empty() {
        lanes.seq += 1;
        let seq = lanes.seq;
        for (_, mut lane) in lanes.by_location.drain() {
          for waiter in lane.waiting.drain(..) {
            let _ = waiter.wake.send(seq);
          }
        }
      }
    }
    let _ = self.withdrawn.send(Withdrawn {
      runner: Uuid::nil(),
      job: Uuid::nil(),
    });
  }

  /// Listens until the process ends, reconnecting after a dropped connection.
  pub async fn run(self, pool: PgPool) {
    loop {
      if let Err(error) = self.listen(&pool).await {
        tracing::warn!(%error, "event listener lost its connection; reconnecting");
      }
      // Whatever arrived while disconnected is lost, so let every parked
      // runner look at the queue again.
      self.wake_all();
      tokio::time::sleep(Duration::from_secs(1)).await;
    }
  }

  async fn listen(&self, pool: &PgPool) -> sqlx::Result<()> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener
      .listen_all([EVENTS_CHANNEL, JOBS_CHANNEL, CANCEL_CHANNEL])
      .await?;
    loop {
      let notification = listener.recv().await?;
      match notification.channel() {
        JOBS_CHANNEL => {
          if let Ok(location) = notification.payload().parse() {
            self.wake(location);
          }
        },
        CANCEL_CHANNEL => match serde_json::from_str::<Withdrawn>(notification.payload()) {
          Ok(withdrawn) => {
            let _ = self.withdrawn.send(withdrawn);
          },
          Err(error) => tracing::warn!(%error, "malformed cancel notification"),
        },
        _ => match serde_json::from_str::<Wire>(notification.payload()) {
          Ok(wire) => {
            // No subscribers is not an error.
            let _ = self
              .events
              .send(Arc::new(Event::new(wire.org, wire.project, wire.kind, wire.data)));
          },
          Err(error) => tracing::warn!(%error, "malformed event notification"),
        },
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  fn woken(parked: &mut Parked) -> Option<u64> {
    parked.woken.try_recv().ok()
  }

  #[test]
  fn a_wakeup_reaches_one_parked_runner_and_is_passed_on_in_turn() {
    let hub = EventHub::new();
    let (here, elsewhere) = (Uuid::now_v7(), Uuid::now_v7());
    let mut first = hub.park(here);
    let mut second = hub.park(here);
    let mut third = hub.park(here);
    let mut other = hub.park(elsewhere);

    hub.wake(here);
    let seq = woken(&mut first).expect("the longest waiting runner is woken");
    assert_eq!(woken(&mut second), None);
    assert_eq!(woken(&mut third), None);
    assert_eq!(woken(&mut other), None, "another location's runners sleep on");

    // The first looks again, parking behind the rest, and leaves work.
    let mut again = hub.park(here);
    hub.pass(here, seq);
    assert_eq!(woken(&mut second), Some(seq));
    assert_eq!(woken(&mut third), None);
    hub.pass(here, seq);
    assert_eq!(woken(&mut third), Some(seq));
    hub.pass(here, seq);
    assert_eq!(
      woken(&mut again),
      None,
      "a runner that looked after the wakeup is not woken by it again"
    );

    hub.wake(here);
    assert!(woken(&mut again).is_some(), "a new wakeup reaches it");
  }

  #[test]
  fn a_wakeup_a_runner_no_longer_waits_for_goes_to_the_next() {
    let hub = EventHub::new();
    let here = Uuid::now_v7();
    let gone = hub.park(here);
    let mut next = hub.park(here);
    drop(gone);
    hub.wake(here);
    assert!(woken(&mut next).is_some(), "a runner that left is skipped");

    let woken_late = hub.park(here);
    let mut behind = hub.park(here);
    hub.wake(here);
    drop(woken_late);
    assert!(
      woken(&mut behind).is_some(),
      "a wakeup that arrived as its runner stopped waiting is passed on"
    );
    assert!(!hub.lanes.lock().by_location.contains_key(&here));
  }

  #[test]
  fn idle_lanes_are_removed_and_preserve_wakeup_ordering() {
    let hub = EventHub::new();
    let loc = Uuid::now_v7();

    // Dropping the last waiter removes the lane entry.
    let solo = hub.park(loc);
    assert_eq!(hub.lanes.lock().by_location.len(), 1);
    drop(solo);
    assert!(hub.lanes.lock().by_location.is_empty());

    // Waking the only waiter empties and removes the lane, while keeping `seq`
    // monotonic so a re-parked runner is not re-woken by an in-flight `pass`.
    let mut first = hub.park(loc);
    hub.wake(loc);
    let seq = woken(&mut first).expect("waiter woken");
    assert!(hub.lanes.lock().by_location.is_empty());

    let mut second = hub.park(loc);
    drop(first);
    hub.pass(loc, seq);
    assert_eq!(
      woken(&mut second),
      None,
      "re-parked runner must not be woken by an earlier wakeup seq"
    );
    assert_eq!(hub.lanes.lock().by_location.len(), 1);

    // `wake_all` wakes every waiter and clears all lanes.
    hub.wake_all();
    assert!(woken(&mut second).is_some());
    assert!(hub.lanes.lock().by_location.is_empty());
  }

  #[test]
  fn an_event_too_large_to_notify_keeps_what_names_it() {
    let (org, project) = (Uuid::now_v7(), Some(Uuid::now_v7()));
    let small = json!({ "tunnelId": org, "change": "allowlist" });
    let sent: Wire =
      serde_json::from_str(&payload(org, project, EventKind::TunnelUpdated, small.clone()).unwrap()).unwrap();
    assert_eq!(sent.data, small);

    let huge = json!({ "sessionId": org, "status": "failed", "error": "x".repeat(20_000),
                       "userIds": vec![Uuid::nil(); 500] });
    let sent = payload(org, project, EventKind::SessionUpdated, huge).unwrap();
    assert!(sent.len() < MAX_PAYLOAD, "{} bytes", sent.len());
    let sent: Wire = serde_json::from_str(&sent).unwrap();
    assert_eq!(
      sent.data,
      json!({ "sessionId": org, "status": "failed", "refetch": true })
    );
  }
}
