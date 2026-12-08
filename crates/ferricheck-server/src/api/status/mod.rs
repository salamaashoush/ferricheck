//! Status pages: what customers read about the organization's services,
//! the components they see, and what the team tells them.

pub mod announcements;
pub mod automation;
pub mod components;
pub mod deliver;
pub mod feeds;
pub mod pages;
pub mod public;
pub mod reports;
pub mod subscribers;

use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::events::EventKind;
use crate::events::publish;
use crate::state::AppState;

pub use public::StatusCache;

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .merge(pages::router())
    .merge(components::router())
    .merge(reports::router())
    .merge(announcements::router())
    .merge(subscribers::router())
    .merge(feeds::router())
    .merge(public::router())
}

/// Tells every replica and the web app that a page changed, when `tx`
/// commits. Each replica drops its cached public copies on hearing it.
pub(crate) async fn changed(tx: &mut Transaction<'_, Postgres>, org: Uuid, page: Uuid) -> sqlx::Result<()> {
  publish(
    &mut **tx,
    org,
    None,
    EventKind::StatusPageUpdated,
    json!({ "pageId": page }),
  )
  .await
}

/// Where readers find `path` (`""`, `/history`, ...) of the page: at its
/// verified custom domain's root, or under /status on this server.
pub(crate) fn link(state: &AppState, slug: &str, domain: Option<&str>, path: &str) -> String {
  match domain {
    Some(domain) => format!("https://{domain}{}", if path.is_empty() { "/" } else { path }),
    None => state.config.link(&format!("/status/{slug}{path}")),
  }
}

/// Drops this replica's cached public pages whenever something they show
/// may have changed: a page itself, an incident, or a project (whose
/// deletion hides its checks).
pub async fn run_cache_invalidation(state: AppState) {
  let mut events = state.hub.subscribe();
  loop {
    match events.recv().await {
      Ok(event) => {
        if event.kind == EventKind::StatusPageUpdated
          || matches!(
            event.kind,
            EventKind::IncidentOpened | EventKind::IncidentUpdated | EventKind::IncidentResolved
          )
          || event.kind == EventKind::ProjectUpdated
        {
          state.status_cache.invalidate_org(event.org_id);
        }
      },
      Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => state.status_cache.clear(),
      Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
    }
  }
}
