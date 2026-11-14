//! The ferricheck control plane.

pub mod access;
pub mod agent_policy;
pub mod ai;
pub mod api;
pub mod auth;
pub mod config;
pub mod crypto;
pub mod data_migrations;
pub mod dns;
pub mod egress;
pub mod engine;
pub mod error;
pub mod events;
pub mod extract;
pub mod federation;
pub mod issuer;
pub mod limiter;
pub mod mail;
pub mod mcp;
#[cfg(test)]
mod migration_policy;
pub mod notify;
pub mod oauth_client;
pub mod oidc;
pub mod oncall;
pub mod plans;
pub mod relay;
pub mod resource;
pub mod scopes;
pub mod state;
pub mod storage;
pub mod stores;
pub mod totp;
pub mod tunnel;
mod zip_index;

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use sqlx::postgres::PgPoolOptions;

pub use config::ServerConfig;
pub use state::AppState;

/// The schema's migrations. A database a later release migrated is left as
/// it is rather than refused: while a rolling upgrade lasts, and after a
/// rollback, the release before runs on the schema the next one expanded
/// (`migration_policy`).
pub static MIGRATOR: std::sync::LazyLock<sqlx::migrate::Migrator> = std::sync::LazyLock::new(|| {
  let mut migrator = sqlx::migrate!("../../migrations");
  migrator.set_ignore_missing(true);
  migrator
});

/// Applies this release's pending migrations, saying so when the database
/// already has some of a later release.
pub async fn migrate(pool: &sqlx::PgPool) -> anyhow::Result<()> {
  MIGRATOR.run(pool).await.context("running migrations")?;
  let ours = MIGRATOR.iter().map(|m| m.version).max().unwrap_or_default();
  let newest = sqlx::query_scalar!(r#"SELECT max(version) AS "version!" FROM _sqlx_migrations"#)
    .fetch_one(pool)
    .await?;
  if newest > ours {
    tracing::warn!(
      schema = newest,
      release = ours,
      "the database was migrated by a later release; running on it, as a rolling upgrade or a rollback does"
    );
  }
  Ok(())
}

pub async fn connect(config: &ServerConfig) -> anyhow::Result<sqlx::PgPool> {
  PgPoolOptions::new()
    .max_connections(config.database_pool)
    .min_connections(2)
    .acquire_timeout(Duration::from_secs(10))
    .connect(&config.database_url)
    .await
    .context("connecting to Postgres")
}

/// Migrates, starts the background loops (unless API-only) and serves until
/// SIGINT or SIGTERM, then drains in-flight requests.
/// Runs the control plane until shutdown. `listening` fires once the port
/// accepts connections.
pub async fn serve(
  config: ServerConfig,
  metrics: Option<metrics_exporter_prometheus::PrometheusHandle>,
  listening: Option<tokio::sync::oneshot::Sender<()>>,
) -> anyhow::Result<()> {
  let pool = connect(&config).await?;
  migrate(&pool).await?;
  let state = AppState::new(pool.clone(), config.clone())?;
  state.mailer.require(config.email)?;
  data_migrations::run(&pool, &state.crypto).await?;
  engine::maintenance::ensure_partitions(&state).await?;
  engine::public_locations::declare(&pool, &config.public_locations).await?;
  engine::operator::bootstrap(&pool, &config).await?;
  engine::spawn_hub(&state);
  if config.role == config::Role::All {
    engine::spawn_all(&state);
  }
  let shutdown = state.shutdown.clone();
  match (&metrics, config.metrics_bind) {
    (Some(handle), Some(address)) => {
      let metrics = api::health::metrics_router(handle.clone(), config.metrics_token.clone()).with_state(state.clone());
      let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("binding {address} for metrics"))?;
      tracing::info!(%address, "serving /metrics");
      let stop = shutdown.clone();
      tokio::spawn(async move {
        let _ = axum::serve(listener, metrics)
          .with_graceful_shutdown(stop.cancelled_owned())
          .await;
      });
    },
    (Some(_), None) if config.metrics_token.is_none() => tracing::info!(
      "/metrics is not served: set FERRICHECK_METRICS_TOKEN, or FERRICHECK_METRICS_BIND for an address of its own"
    ),
    _ => {},
  }
  let app = api::router(state, metrics);
  tokio::spawn({
    let shutdown = shutdown.clone();
    async move {
      shutdown_signal().await;
      shutdown.cancel();
    }
  });
  let listener = tokio::net::TcpListener::bind(config.bind)
    .await
    .with_context(|| format!("binding {}", config.bind))?;
  tracing::info!(address = %config.bind, "ferricheck control plane listening");
  if let Some(listening) = listening {
    let _ = listening.send(());
  }
  axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await?;
  Ok(())
}

pub async fn shutdown_signal() {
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
