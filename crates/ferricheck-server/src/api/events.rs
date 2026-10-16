//! Live updates for the web app over server-sent events. A client that falls
//! behind gets a `resync` event and refetches, rather than a silent gap.

use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use futures::Stream;
use tokio::sync::broadcast::error::RecvError;

use crate::auth::OrgAccess;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
  Router::new().route("/api/v1/orgs/{org}/events", get(stream))
}

async fn stream(
  State(state): State<AppState>,
  access: OrgAccess,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
  let mut events = state.hub.subscribe();
  let org = access.org_id;
  let shutdown = state.shutdown.clone();
  let stream = async_stream::stream! {
    yield Ok(Event::default().event("ready").data("{}"));
    loop {
      // Ending the stream on shutdown lets the server drain; the client's
      // EventSource reconnects to whichever replica is up.
      let next = tokio::select! {
        next = events.recv() => next,
        () = shutdown.cancelled() => break,
      };
      match next {
        Ok(event) if event.org_id == org => {
          let data = serde_json::to_string(&event.data).unwrap_or_else(|_| "{}".to_owned());
          yield Ok(Event::default().event(event.kind.as_str()).data(data));
        },
        Ok(_) => {},
        Err(RecvError::Lagged(_)) => yield Ok(Event::default().event("resync").data("{}")),
        Err(RecvError::Closed) => break,
      }
    }
  };
  Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
