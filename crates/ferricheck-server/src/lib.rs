//! The ferricheck control plane.

pub mod access;
pub mod agent;
pub mod agent_policy;
pub mod ai;
pub mod api;
pub mod audit_stream;
pub mod auth;
pub mod billing;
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
pub mod network;
pub mod notify;
pub mod oauth_client;
pub mod oidc;
pub mod oncall;
pub mod phone;
pub mod plans;
pub mod relay;
pub mod resource;
pub mod saml;
pub mod scopes;
pub mod state;
pub mod storage;
pub mod stores;
pub mod sweep;
pub mod totp;
pub mod tunnel;
mod zip_index;

use std::net::SocketAddr;
use std::str::FromStr as _;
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

/// The API's pool: its statements cancelled after
/// `FERRICHECK_DATABASE_STATEMENT_TIMEOUT_SECONDS`.
pub async fn connect(config: &ServerConfig) -> anyhow::Result<sqlx::PgPool> {
  pool(config, config.database_pool, config.database_statement_timeout_seconds).await
}

/// The background loops' pool, apart from the API's, so a maintenance pass
/// cannot take the connections requests wait for, nor a burst of requests
/// the scheduler's.
pub async fn connect_background(config: &ServerConfig) -> anyhow::Result<sqlx::PgPool> {
  pool(
    config,
    config.database_background_pool,
    config.database_background_statement_timeout_seconds,
  )
  .await
}

/// The pool runners' claims take, apart from the API's.
pub async fn connect_claims(config: &ServerConfig) -> anyhow::Result<sqlx::PgPool> {
  pool(
    config,
    config.database_claim_pool,
    config.database_statement_timeout_seconds,
  )
  .await
}

/// A connection for the schema's migrations and the data migrations after
/// them, which take as long as the database's size asks and set no limit.
pub async fn connect_unbounded(config: &ServerConfig) -> anyhow::Result<sqlx::PgPool> {
  pool(config, 2, 0).await
}

async fn pool(config: &ServerConfig, size: u32, statement_timeout: u32) -> anyhow::Result<sqlx::PgPool> {
  let options = sqlx::postgres::PgConnectOptions::from_str(&config.database_url)
    .context("reading DATABASE_URL")?
    .options([
      ("statement_timeout", format!("{statement_timeout}s")),
      (
        "idle_in_transaction_session_timeout",
        format!("{}s", config.database_idle_transaction_timeout_seconds),
      ),
      // The planner cannot tell how many queued jobs a runner fits, so the
      // claim's estimate passes the JIT threshold, and compiling it took
      // longer than running it (58 ms against 22 ms with 100,000 queued).
      // No statement here runs long enough to repay a compile.
      ("jit", "off".to_owned()),
    ]);
  PgPoolOptions::new()
    .max_connections(size)
    .min_connections(size.min(2))
    .acquire_timeout(Duration::from_secs(10))
    .connect_with(options)
    .await
    .context("connecting to Postgres")
}

/// Raises the statement timeout for the rest of the transaction `executor`
/// is in, for work that is long by nature: an export streaming an
/// organization's data, a purge deleting it.
pub async fn allow_long<'e, E>(executor: E, limit: &str) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  sqlx::query!("SELECT FROM set_config('statement_timeout', $1, true)", limit)
    .execute(executor)
    .await?;
  Ok(())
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
  let unbounded = connect_unbounded(&config).await?;
  migrate(&unbounded).await?;
  let pool = connect(&config).await?;
  let background = connect_background(&config).await?;
  let claims = connect_claims(&config).await?;
  let state = AppState::with_pools(pool.clone(), background, claims, config.clone())?;
  state.mailer.require(config.email)?;
  data_migrations::run(&unbounded, &state.crypto).await?;
  unbounded.close().await;
  engine::maintenance::ensure_partitions(&state).await?;
  engine::public_locations::declare(&pool, &config.public_locations).await?;
  engine::operator::bootstrap(&pool, &config).await?;
  engine::spawn_hub(&state.background());
  if config.role == config::Role::All {
    engine::spawn_all(&state.background());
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
      ferricheck_core::shutdown::signal().await;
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

/// Serves session traffic alone (`ferricheck-server gateway`): live views, CDP and
/// MCP endpoints and runners' session sockets, so API replicas can deploy,
/// scale and answer requests apart from it. It migrates nothing and runs
/// no background loop: a replica (`serve`) owns the schema and the loops,
/// and must have migrated the database first.
pub async fn gateway(config: ServerConfig, listening: Option<tokio::sync::oneshot::Sender<()>>) -> anyhow::Result<()> {
  let pool = connect(&config).await?;
  let ours = MIGRATOR.iter().map(|m| m.version).max().unwrap_or_default();
  let applied = sqlx::query_scalar!(r#"SELECT max(version) AS "version!" FROM _sqlx_migrations"#)
    .fetch_one(&pool)
    .await
    .context("reading the schema's version: start a replica (`ferricheck-server serve`) first")?;
  anyhow::ensure!(
    applied >= ours,
    "the database is at migration {applied} and this gateway needs {ours}: start a replica of this release first"
  );
  let background = connect_background(&config).await?;
  let state = AppState::with_pools(pool.clone(), background, pool, config.clone())?;
  engine::spawn_hub(&state.background());
  let shutdown = state.shutdown.clone();
  let app = api::gateway_router(state);
  tokio::spawn({
    let shutdown = shutdown.clone();
    async move {
      ferricheck_core::shutdown::signal().await;
      shutdown.cancel();
    }
  });
  let listener = tokio::net::TcpListener::bind(config.bind)
    .await
    .with_context(|| format!("binding {}", config.bind))?;
  tracing::info!(address = %config.bind, "ferricheck session gateway listening");
  if let Some(listening) = listening {
    let _ = listening.send(());
  }
  axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await?;
  Ok(())
}
