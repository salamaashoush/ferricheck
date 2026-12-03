//! The control plane's background work. Every loop is safe to run in every
//! replica: each claims its rows with `FOR UPDATE SKIP LOCKED`.

pub mod digest;
pub mod encryption;
pub mod history;
pub mod locations;
pub mod maintenance;
pub mod metering;
pub mod operator;
pub mod platform;
pub mod public_locations;
pub mod record;
pub mod results;
pub mod scheduler;
pub mod suites;
pub mod tunnels;
pub mod visual;

use crate::state::AppState;

/// Starts every loop below. Each stops when the server shuts down, so a
/// draining replica claims no new work and nothing outlives the server
/// holding a database connection.
pub fn spawn_all(state: &AppState) {
  until_shutdown(state, scheduler::run_scheduler(state.clone()));
  until_shutdown(state, scheduler::run_heartbeats(state.clone()));
  until_shutdown(state, scheduler::run_reaper(state.clone()));
  until_shutdown(state, scheduler::run_offers(state.clone()));
  until_shutdown(state, maintenance::run_maintenance(state.clone()));
  until_shutdown(state, maintenance::run_purges(state.clone()));
  until_shutdown(state, history::run_backfill(state.clone()));
  until_shutdown(state, digest::run_digests(state.clone()));
  until_shutdown(state, crate::notify::run_notifier(state.clone()));
  until_shutdown(state, crate::audit_stream::run_delivery(state.clone()));
  until_shutdown(state, crate::mail::run_outbox(state.clone()));
  until_shutdown(state, crate::notify::alerts::run_escalations(state.clone()));
  until_shutdown(state, crate::api::status::deliver::run_deliveries(state.clone()));
  until_shutdown(
    state,
    crate::api::status::announcements::run_announcements(state.clone()),
  );
  until_shutdown(state, locations::run_location_health(state.clone()));
  until_shutdown(state, tunnels::run_tunnel_health(state.clone()));
  until_shutdown(state, metering::run_meter(state.clone()));
  if state.billing.configured() {
    until_shutdown(state, crate::billing::report::run_reporter(state.clone()));
  }
  until_shutdown(state, encryption::run_rotation(state.clone()));
  until_shutdown(state, platform::run_checks(state.clone()));
  crate::agent::spawn(state);
}

/// Starts the listener that turns database notifications into events for
/// this replica, until shutdown.
pub fn spawn_hub(state: &AppState) {
  until_shutdown(state, state.hub.clone().run(state.db.clone()));
  until_shutdown(state, crate::events::run_outbox(state.db.clone()));
  until_shutdown(state, crate::tunnel::run_replica(state.clone()));
  until_shutdown(state, crate::api::status::run_cache_invalidation(state.clone()));
  until_shutdown(state, crate::api::health::probe_pools(state.clone()));
  // Not until_shutdown: it says the replica has gone as the server stops.
  tokio::spawn(platform::run_replica(state.clone()));
}

fn until_shutdown(state: &AppState, task: impl Future<Output = ()> + Send + 'static) {
  let stop = state.shutdown.clone();
  tokio::spawn(async move {
    tokio::select! {
      () = stop.cancelled() => {},
      () = task => {},
    }
  });
}
