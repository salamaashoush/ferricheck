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

use crate::auth::{Actor, OrgAccess};
use crate::events::EventKind;
use crate::state::AppState;

/// How often a stream confirms its credentials still grant access, so a
/// revoked session, key or membership stops receiving events.
const RECHECK: Duration = Duration::from_mins(1);

pub fn router() -> Router<AppState> {
  Router::new().route("/api/v1/orgs/{org}/events", get(stream))
}

async fn stream(
  State(state): State<AppState>,
  mut access: OrgAccess,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
  let mut events = state.hub.subscribe();
  let org = access.org_id;
  let shutdown = state.shutdown.clone();
  let stream = async_stream::stream! {
    yield Ok(Event::default().event("ready").data("{}"));
    let mut recheck = tokio::time::interval(RECHECK);
    recheck.tick().await;
    loop {
      // Ending the stream on shutdown lets the server drain; the client's
      // EventSource reconnects to whichever replica is up.
      let next = tokio::select! {
        next = events.recv() => next,
        _ = recheck.tick() => {
          if still_allowed(&state, &access).await {
            continue;
          }
          break;
        },
        () = shutdown.cancelled() => break,
      };
      match next {
        Ok(event) if event.org_id == org => {
          let reached = event.project_id.is_some_and(|project| access.role_in(project).is_some());
          // A membership that went or was suspended ends the stream now,
          // not at the next recheck.
          if event.kind == EventKind::AccessUpdated && !still_allowed(&state, &access).await {
            break;
          }
          // Who reaches what may have changed. Those who reached the
          // project before still hear of the change, so their pages learn
          // they lost it.
          if (event.kind == EventKind::AccessUpdated || event.kind == EventKind::ProjectUpdated)
            && let Err(error) = access.refresh(&state).await
          {
            tracing::debug!(%error, "refreshing a stream's access failed");
          }
          let shown = match event.project_id {
            Some(project) => reached || access.role_in(project).is_some(),
            None => access.org_wide() || event.kind == EventKind::AccessUpdated,
          };
          if !shown {
            continue;
          }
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

/// The session or key behind the stream is still live and, for a person,
/// still an active member (or staff), and the allowlist still admits its
/// address. A check that cannot run answers no: the stream ends and the
/// client reconnects through the extractor, which decides afresh.
async fn still_allowed(state: &AppState, access: &OrgAccess) -> bool {
  let result = match &access.actor {
    Actor::User {
      session_id, user_id, ..
    } => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.id = $1 AND s.expires_at > now()
               AND (u.is_staff OR EXISTS (SELECT 1 FROM memberships m
                                          WHERE m.org_id = $2 AND m.user_id = $3 AND m.suspended_at IS NULL))) AS "e!""#,
        session_id,
        access.org_id,
        user_id,
      )
      .fetch_one(&state.db)
      .await
    },
    Actor::ApiKey { key_id, .. } => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM api_keys WHERE id = $1 AND revoked_at IS NULL
                          AND (expires_at IS NULL OR expires_at > now())) AS "e!""#,
        key_id,
      )
      .fetch_one(&state.db)
      .await
    },
    Actor::Share { link_id, .. } => crate::api::share_links::live(&state.db, *link_id).await,
    Actor::Agent { grant_id, .. } => {
      let live = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM oauth_grants WHERE id = $1 AND revoked_at IS NULL) AS "e!""#,
        grant_id,
      )
      .fetch_one(&state.db)
      .await;
      match live {
        Ok(true) => Ok(
          crate::auth::agent_standings(state, &access.actor, Some(&access.slug))
            .await
            .is_ok_and(|orgs| orgs.first().is_some_and(|org| org.held.is_ok())),
        ),
        other => other,
      }
    },
  };
  if !result.unwrap_or(false) {
    return false;
  }
  // An allowlist saved since the stream opened ends it from outside.
  let exempt = matches!(
    access.actor,
    Actor::Share { .. } | Actor::ApiKey { agent_run: Some(_), .. }
  );
  exempt
    || crate::network::admits(state, access.org_id, access.client.ip)
      .await
      .unwrap_or(false)
}
