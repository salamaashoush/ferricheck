//! Long polls for work a client waits on (a test, a batch): the request is
//! held until the thing settles or the wait runs out, woken by the same
//! `LISTEN/NOTIFY` events the web app's live updates use, so a waiting
//! client costs one read per relevant event rather than one per second.

use std::time::Duration;

use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;
use uuid::Uuid;

use crate::error::ApiResult;
use crate::events::Event;
use crate::state::AppState;

/// The longest a request is held, under the 60-second request timeout and
/// the idle timeouts of common proxies.
pub const MAX_WAIT_SECONDS: u32 = 25;

/// A notification lost while the replica's listener reconnects would hold
/// the request to its deadline; reading again this often bounds that.
const RECHECK: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct Wait {
  /// Hold the request until it has settled, for up to this many seconds
  /// (at most 25), instead of answering at once.
  pub wait_seconds: Option<u32>,
}

impl Wait {
  fn duration(&self) -> Duration {
    Duration::from_secs(u64::from(self.wait_seconds.unwrap_or(0).min(MAX_WAIT_SECONDS)))
  }
}

/// Whether `event` finished one of `jobs`: a test or draft step
/// (`job.completed`) or a run (`run.completed`).
#[must_use]
pub fn finishes(event: &Event, jobs: &[Uuid]) -> bool {
  matches!(event.kind.as_str(), "job.completed" | "run.completed")
    && event.data["jobId"]
      .as_str()
      .and_then(|id| id.parse::<Uuid>().ok())
      .is_some_and(|id| jobs.contains(&id))
}

/// Reads with `load` until `settled` holds or the wait runs out, reading
/// again whenever `wakes` says an event in `org` may have changed the
/// answer. Without a wait it reads once.
pub async fn until<T, F, Fut>(
  state: &AppState,
  org: Uuid,
  wait: &Wait,
  mut load: F,
  settled: impl Fn(&T) -> bool,
  wakes: impl Fn(&Event, &T) -> bool,
) -> ApiResult<T>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = ApiResult<T>>,
{
  let budget = wait.duration();
  if budget.is_zero() {
    return load().await;
  }
  // Subscribed before the first read, so an event between the read and the
  // wait is not missed.
  let mut events = state.hub.subscribe();
  let deadline = Instant::now() + budget;
  loop {
    let value = load().await?;
    if settled(&value) || Instant::now() >= deadline {
      return Ok(value);
    }
    let recheck = (Instant::now() + RECHECK).min(deadline);
    loop {
      tokio::select! {
        next = events.recv() => match next {
          Ok(event) if event.org_id == org && wakes(&event, &value) => break,
          Ok(_) => {},
          Err(RecvError::Lagged(_)) => break,
          Err(RecvError::Closed) => {
            tokio::time::sleep_until(recheck).await;
            break;
          },
        },
        () = tokio::time::sleep_until(recheck) => break,
        () = state.shutdown.cancelled() => return Ok(value),
      }
    }
  }
}
