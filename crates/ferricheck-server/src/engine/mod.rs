//! The control plane's background work. Every loop is safe to run in every
//! replica: each claims its rows with `FOR UPDATE SKIP LOCKED`.

pub mod digest;
pub mod maintenance;
pub mod record;
pub mod scheduler;

use crate::state::AppState;

pub fn spawn_all(state: &AppState) {
  tokio::spawn(scheduler::run_scheduler(state.clone()));
  tokio::spawn(scheduler::run_heartbeats(state.clone()));
  tokio::spawn(scheduler::run_reaper(state.clone()));
  tokio::spawn(maintenance::run_maintenance(state.clone()));
  tokio::spawn(digest::run_digests(state.clone()));
  tokio::spawn(crate::notify::run_notifier(state.clone()));
  tokio::spawn(crate::notify::alerts::run_escalations(state.clone()));
}
