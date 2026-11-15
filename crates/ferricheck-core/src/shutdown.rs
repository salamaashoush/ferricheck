//! The signal every long-running command stops on: a control plane, a
//! gateway, a runner, a tunnel agent, a session held open from CI.

/// Resolves on Ctrl-C, or SIGTERM where there is one.
pub async fn signal() {
  let interrupt = tokio::signal::ctrl_c();
  #[cfg(unix)]
  let terminate = async {
    if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
      signal.recv().await;
    }
  };
  #[cfg(not(unix))]
  let terminate = std::future::pending::<()>();
  tokio::select! {
    _ = interrupt => {},
    () = terminate => {},
  }
  tracing::info!("shutting down");
}
