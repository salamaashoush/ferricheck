//! Cross-replica signalling over Postgres `LISTEN/NOTIFY`.
//!
//! Writers call `pg_notify` inside their transaction, so a notification is
//! delivered on commit and never for work that rolled back. One listener per
//! replica fans notifications out: organization events to SSE subscribers,
//! job wakeups to the runners long-polling on that location, and jobs taken
//! away from a runner to its heartbeat.

use std::sync::Arc;
use std::time::Duration;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Postgres};
use tokio::sync::{Notify, broadcast};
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
  /// `incident.resolved`, `check.updated`, `draft.updated`, `session.updated`,
  /// `location.updated`, `observability.updated`, `config.updated` (secrets,
  /// variables, environments and trust policies), `agent.updated`,
  /// `suite.updated` (a suite run started, recorded results, or got its
  /// verdict), `visual.updated` (screenshot comparisons were approved or
  /// rejected, or a branch's baselines merged), `project.updated` (a
  /// project was created, changed or deleted), `access.updated` (who
  /// reaches a project, or a member's role, changed), `alerting.updated`
  /// (an alert route or maintenance window was added, changed or removed).
  #[serde(rename = "type")]
  pub kind: String,
  /// What the event is about. One too large to pass between replicas keeps
  /// only its ids and other short values, with `refetch: true`: read the
  /// rest again.
  pub data: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct Wire {
  org: Uuid,
  project: Option<Uuid>,
  kind: String,
  data: serde_json::Value,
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
  kind: &str,
  mut data: serde_json::Value,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  if let (Some(project), Some(fields)) = (project, data.as_object_mut()) {
    fields.insert("projectId".to_owned(), serde_json::Value::String(project.to_string()));
  }
  let payload = payload(org_id, project, kind, data).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
  sqlx::query!("SELECT FROM pg_notify($1, $2)", EVENTS_CHANNEL, payload)
    .execute(executor)
    .await?;
  Ok(())
}

fn payload(org: Uuid, project: Option<Uuid>, kind: &str, data: serde_json::Value) -> serde_json::Result<String> {
  let wire = |data| {
    serde_json::to_string(&Wire {
      org,
      project,
      kind: kind.to_owned(),
      data,
    })
  };
  let full = wire(data.clone())?;
  if full.len() < MAX_PAYLOAD {
    return Ok(full);
  }
  tracing::warn!(kind, bytes = full.len(), "an event too large to notify was cut down");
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
  let cut = wire(serde_json::Value::Object(kept.clone()))?;
  if cut.len() < MAX_PAYLOAD {
    return Ok(cut);
  }
  kept.retain(|key, _| key.ends_with("Id") || key == "refetch");
  wire(serde_json::Value::Object(kept))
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
  wakers: Arc<parking_lot::Mutex<FxHashMap<Uuid, Arc<Notify>>>>,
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
      wakers: Arc::default(),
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

  /// The `Notify` a runner on `location` parks on while it long-polls.
  #[must_use]
  pub fn waker(&self, location: Uuid) -> Arc<Notify> {
    self.wakers.lock().entry(location).or_default().clone()
  }

  fn wake(&self, location: Uuid) {
    if let Some(notify) = self.wakers.lock().get(&location) {
      notify.notify_waiters();
    }
  }

  fn wake_all(&self) {
    for notify in self.wakers.lock().values() {
      notify.notify_waiters();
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
            let _ = self.events.send(Arc::new(Event {
              org_id: wire.org,
              project_id: wire.project,
              kind: wire.kind,
              data: wire.data,
            }));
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

  #[test]
  fn an_event_too_large_to_notify_keeps_what_names_it() {
    let (org, project) = (Uuid::now_v7(), Some(Uuid::now_v7()));
    let small = json!({ "tunnelId": org, "change": "allowlist" });
    let sent: Wire = serde_json::from_str(&payload(org, project, "tunnel.updated", small.clone()).unwrap()).unwrap();
    assert_eq!(sent.data, small);

    let huge = json!({ "sessionId": org, "status": "failed", "error": "x".repeat(20_000),
                       "userIds": vec![Uuid::nil(); 500] });
    let sent = payload(org, project, "session.updated", huge).unwrap();
    assert!(sent.len() < MAX_PAYLOAD, "{} bytes", sent.len());
    let sent: Wire = serde_json::from_str(&sent).unwrap();
    assert_eq!(
      sent.data,
      json!({ "sessionId": org, "status": "failed", "refetch": true })
    );
  }
}
