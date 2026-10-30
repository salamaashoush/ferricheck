//! Live updates for the web app over server-sent events. A client that falls
//! behind gets a `resync` event and refetches, rather than a silent gap.

use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use futures::Stream;
use rustc_hash::FxHashMap;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::auth::{Actor, OrgAccess};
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
    let mut projects = ProjectCache::default();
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
          // Who reaches what may have changed; the event itself is for
          // those who reach its project afterwards.
          if (event.kind == "access.updated" || event.kind == "project.updated")
            && let Err(error) = access.refresh(&state).await
          {
            tracing::debug!(%error, "refreshing a stream's access failed");
          }
          if let Some(visible) = access.visible() {
            let shown = match projects.of(&state, &event.data).await {
              Some(project) => visible.binary_search(&project).is_ok(),
              None => access.org_wide(),
            };
            if !shown {
              continue;
            }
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
/// still an active member (or staff).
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
    Actor::Agent { grant_id, .. } => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM oauth_grants g
                          JOIN memberships m ON m.org_id = g.org_id AND m.user_id = g.user_id
                          WHERE g.id = $1 AND g.revoked_at IS NULL AND m.suspended_at IS NULL) AS "e!""#,
        grant_id,
      )
      .fetch_one(&state.db)
      .await
    },
  };
  // A database hiccup is not a revocation; the next check decides.
  result.unwrap_or(true)
}

/// The project an event is about, for callers limited to some projects.
/// Checks, incidents, drafts and browser sessions keep their project, so those
/// answers are kept; jobs come and go and are looked up each time.
#[derive(Default)]
struct ProjectCache {
  known: FxHashMap<Uuid, Option<Uuid>>,
}

impl ProjectCache {
  const LIMIT: usize = 10_000;

  async fn of(&mut self, state: &AppState, data: &serde_json::Value) -> Option<Uuid> {
    let id = |key: &str| data[key].as_str().and_then(|text| text.parse::<Uuid>().ok());
    if let Some(check) = id("checkId") {
      return self.cached(check, check_project(state, check)).await;
    }
    if let Some(incident) = id("incidentId") {
      return self.cached(incident, incident_project(state, incident)).await;
    }
    if let Some(draft) = id("draftId") {
      return self.cached(draft, draft_project(state, draft)).await;
    }
    if let Some(session) = id("sessionId") {
      return self.cached(session, session_project(state, session)).await;
    }
    if let Some(job) = id("jobId") {
      return job_project(state, job).await;
    }
    id("projectId")
  }

  async fn cached(&mut self, id: Uuid, lookup: impl Future<Output = Option<Uuid>>) -> Option<Uuid> {
    if let Some(project) = self.known.get(&id) {
      return *project;
    }
    let project = lookup.await;
    if self.known.len() >= Self::LIMIT {
      self.known.clear();
    }
    self.known.insert(id, project);
    project
  }
}

async fn check_project(state: &AppState, check: Uuid) -> Option<Uuid> {
  sqlx::query_scalar!("SELECT project_id FROM checks WHERE id = $1", check)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
}

async fn incident_project(state: &AppState, incident: Uuid) -> Option<Uuid> {
  sqlx::query_scalar!(
    "SELECT c.project_id FROM incidents i JOIN checks c ON c.id = i.check_id WHERE i.id = $1",
    incident
  )
  .fetch_optional(&state.db)
  .await
  .ok()
  .flatten()
}

async fn draft_project(state: &AppState, draft: Uuid) -> Option<Uuid> {
  sqlx::query_scalar!("SELECT project_id FROM check_drafts WHERE id = $1", draft)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
}

async fn session_project(state: &AppState, session: Uuid) -> Option<Uuid> {
  sqlx::query_scalar!("SELECT project_id FROM browser_sessions WHERE id = $1", session)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
}

async fn job_project(state: &AppState, job: Uuid) -> Option<Uuid> {
  sqlx::query_scalar!(
    r#"SELECT coalesce(c.project_id, (j.payload->>'projectId')::uuid, d.project_id) AS project
       FROM jobs j
       LEFT JOIN checks c ON c.id = j.check_id
       LEFT JOIN check_drafts d ON d.id = j.draft_id
       WHERE j.id = $1"#,
    job
  )
  .fetch_optional(&state.db)
  .await
  .ok()
  .flatten()
  .flatten()
}
