//! The ferricheck control plane.

pub mod access;
pub mod agent;
pub mod agent_policy;
pub mod ai;
pub mod api;
pub mod audit_stream;
pub mod auth;
pub mod bot_auth;
pub mod cloud;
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
use axum::serve::ListenerExt as _;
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

/// How long a replica waits for another's migration before it gives up.
pub const MIGRATION_WAIT: Duration = Duration::from_mins(15);

/// Applies this release's pending migrations, saying so when the database
/// already has some of a later release.
pub async fn migrate(pool: &sqlx::PgPool) -> anyhow::Result<()> {
  migrate_within(pool, MIGRATION_WAIT).await
}

/// [`migrate`], waiting at most `wait` for another replica's migration and
/// then failing with who holds it.
pub async fn migrate_within(pool: &sqlx::PgPool, wait: Duration) -> anyhow::Result<()> {
  // One replica at a time clears failed builds and migrates: another's
  // build in progress is INVALID too, and must not be taken for a leftover.
  // The migrator's own lock covers only its run, so this one, held on a
  // connection closed afterwards, covers both; closing releases it however
  // either step ends. It is tried rather than waited on: a session waiting
  // inside `pg_advisory_lock` holds a transaction the other replica's
  // concurrent index build waits out, and Postgres ends the two as a
  // deadlock.
  let mut conn = pool.acquire().await?;
  conn.close_on_drop();
  let until = std::time::Instant::now() + wait;
  while !sqlx::query_scalar!(r#"SELECT pg_try_advisory_lock(hashtextextended('migrate', 0)) AS "locked!""#)
    .fetch_one(&mut *conn)
    .await
    .context("waiting for another replica's migration")?
  {
    if std::time::Instant::now() >= until {
      anyhow::bail!(
        "waited {}s for the advisory lock 'migrate' another migration holds: {}",
        wait.as_secs(),
        migration_holder(&mut conn).await?
      );
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  drop_failed_builds(&mut conn)
    .await
    .context("clearing failed index builds")?;
  MIGRATOR.run(&mut *conn).await.context("running migrations")?;
  drop(conn);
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

/// Who holds the advisory lock [`migrate_within`] takes, as `pg_locks` and
/// `pg_stat_activity` show it, to name in its refusal.
async fn migration_holder(conn: &mut sqlx::PgConnection) -> anyhow::Result<String> {
  // An advisory lock's 64-bit key is its class id (high half) and object
  // id (low half), with `objsubid` 1 for a single-key lock.
  let holder = sqlx::query!(
    r#"SELECT a.pid AS "pid!", a.application_name, host(a.client_addr) AS client, a.backend_start, a.state
       FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
       WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1
         AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database())
         AND ((l.classid::bigint << 32) | l.objid::bigint) = hashtextextended('migrate', 0)
       LIMIT 1"#
  )
  .fetch_optional(&mut *conn)
  .await?;
  Ok(holder.map_or_else(
    || "pg_locks shows no holder now".to_owned(),
    |holder| {
      format!(
        "pid {} ({}, from {}, connected since {}, {})",
        holder.pid,
        holder
          .application_name
          .filter(|name| !name.is_empty())
          .unwrap_or_else(|| "no application name".to_owned()),
        holder.client.unwrap_or_else(|| "a local socket".to_owned()),
        holder
          .backend_start
          .map_or_else(|| "an unknown time".to_owned(), |at| at.to_rfc3339()),
        holder.state.unwrap_or_else(|| "state unknown".to_owned()),
      )
    },
  ))
}

/// Drops what a concurrent index build that failed left behind: an INVALID
/// index named as one a pending `-- no-transaction` migration builds. No
/// transaction undoes such a build, and Postgres runs a file of several
/// statements as one implicit transaction, where `CONCURRENTLY` is refused,
/// so the migration cannot drop the leftover itself; without this its rerun
/// fails with "already exists".
async fn drop_failed_builds(conn: &mut sqlx::PgConnection) -> anyhow::Result<()> {
  // A database never migrated has no table to read yet, and no leftovers.
  let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success")
    .fetch_all(&mut *conn)
    .await
    .unwrap_or_default();
  for migration in MIGRATOR.iter().filter(|m| m.no_tx && !applied.contains(&m.version)) {
    for name in concurrent_index_names(migration.sql.as_str()) {
      let invalid = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
                          JOIN pg_namespace n ON n.oid = c.relnamespace
                          WHERE c.relname = $1 AND n.nspname = current_schema() AND NOT i.indisvalid) AS "e!""#,
        name
      )
      .fetch_one(&mut *conn)
      .await?;
      if invalid {
        tracing::warn!(
          index = name,
          "dropping an index a failed concurrent build left, so its migration runs again"
        );
        // The name comes from a migration compiled into this binary and is
        // a plain identifier (checked in `concurrent_index_names`), never
        // input.
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX CONCURRENTLY IF EXISTS {name}")))
          .execute(&mut *conn)
          .await?;
      }
    }
  }
  Ok(())
}

/// The indexes `sql` builds concurrently, by name.
fn concurrent_index_names(sql: &str) -> Vec<String> {
  let words: Vec<String> = sql
    .lines()
    .map(|line| line.split("--").next().unwrap_or_default())
    .flat_map(str::split_whitespace)
    .map(str::to_lowercase)
    .collect();
  let mut names = Vec::new();
  for at in 0..words.len().saturating_sub(2) {
    if words[at] == "index" && words[at + 1] == "concurrently" {
      let mut next = at + 2;
      if words.get(next).map(String::as_str) == Some("if") {
        next += 3;
      }
      if let Some(name) = words.get(next)
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
      {
        names.push(name.clone());
      }
    }
  }
  names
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
  config.validate_edition()?;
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
  let mut background_tasks = engine::spawn_hub(&state.background());
  if config.role == config::Role::All {
    background_tasks.extend(engine::spawn_all(&state.background()));
  }
  let shutdown = state.shutdown.clone();
  match (&metrics, config.metrics_bind) {
    (Some(handle), Some(address)) => {
      let metrics = api::health::metrics_router(handle.clone(), config.metrics_token.clone()).with_state(state.clone());
      let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("binding {address} for metrics"))?
        .tap_io(|stream| {
          let _ = stream.set_nodelay(true);
        });
      tracing::info!(%address, "serving /metrics");
      let stop = shutdown.clone();
      background_tasks.spawn("metrics_server", async move {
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
  tracing::info!(
    edition = config.edition.cli_str(),
    billing = if state.billing.configured() {
      "stripe"
    } else if state.billing.is_active() {
      "unmetered"
    } else {
      "disabled"
    },
    signup = match config.signup {
      config::Signup::Open => "open",
      config::Signup::Invite => "invite",
    },
    email = if state.mailer.configured() { "smtp" } else { "off" },
    ai_provider = state.ai.server_provider().map_or("none", |p| p.as_str()),
    role = match config.role {
      config::Role::All => "all",
      config::Role::Api => "api",
    },
    api_pool = config.database_pool,
    background_pool = config.database_background_pool,
    claim_pool = config.database_claim_pool,
    "ferricheck control plane configured"
  );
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
    .with_context(|| format!("binding {}", config.bind))?
    .tap_io(|stream| {
      let _ = stream.set_nodelay(true);
    });
  tracing::info!(address = %config.bind, "ferricheck control plane listening");
  if let Some(listening) = listening {
    let _ = listening.send(());
  }
  let served = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
    .with_graceful_shutdown(shutdown.clone().cancelled_owned())
    .await;
  shutdown.cancel();
  let drained = background_tasks.drain(engine::DRAIN_TIMEOUT).await;
  if drained.timed_out > 0 || drained.panicked > 0 {
    tracing::warn!(
      completed = drained.completed,
      panicked = drained.panicked,
      timed_out = drained.timed_out,
      "background task drain finished with warnings"
    );
  }
  served?;
  Ok(())
}

/// Serves session traffic alone (`ferricheck-server gateway`): live views, CDP and
/// MCP endpoints and runners' session sockets, so API replicas can deploy,
/// scale and answer requests apart from it. It migrates nothing and runs
/// no background loop: a replica (`serve`) owns the schema and the loops,
/// and must have migrated the database first.
pub async fn gateway(
  config: ServerConfig,
  metrics: Option<metrics_exporter_prometheus::PrometheusHandle>,
  listening: Option<tokio::sync::oneshot::Sender<()>>,
) -> anyhow::Result<()> {
  config.validate_edition()?;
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
  let mut background_tasks = engine::spawn_gateway_hub(&state.background());
  let shutdown = state.shutdown.clone();
  match (&metrics, config.metrics_bind) {
    (Some(handle), Some(address)) => {
      let metrics_app =
        api::health::metrics_router(handle.clone(), config.metrics_token.clone()).with_state(state.clone());
      let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("binding {address} for metrics"))?
        .tap_io(|stream| {
          let _ = stream.set_nodelay(true);
        });
      tracing::info!(%address, "serving gateway /metrics");
      let stop = shutdown.clone();
      background_tasks.spawn("metrics_server", async move {
        let _ = axum::serve(listener, metrics_app)
          .with_graceful_shutdown(stop.cancelled_owned())
          .await;
      });
    },
    (Some(_), None) if config.metrics_token.is_none() => tracing::info!(
      "/metrics is not served: set FERRICHECK_METRICS_TOKEN, or FERRICHECK_METRICS_BIND for an address of its own"
    ),
    _ => {},
  }
  let app = api::gateway_router(state, metrics);
  tokio::spawn({
    let shutdown = shutdown.clone();
    async move {
      ferricheck_core::shutdown::signal().await;
      shutdown.cancel();
    }
  });
  let listener = tokio::net::TcpListener::bind(config.bind)
    .await
    .with_context(|| format!("binding {}", config.bind))?
    .tap_io(|stream| {
      let _ = stream.set_nodelay(true);
    });
  tracing::info!(address = %config.bind, "ferricheck session gateway listening");
  if let Some(listening) = listening {
    let _ = listening.send(());
  }
  let served = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
    .with_graceful_shutdown(shutdown.clone().cancelled_owned())
    .await;
  shutdown.cancel();
  let drained = background_tasks.drain(engine::DRAIN_TIMEOUT).await;
  if drained.timed_out > 0 || drained.panicked > 0 {
    tracing::warn!(
      completed = drained.completed,
      panicked = drained.panicked,
      timed_out = drained.timed_out,
      "gateway background task drain finished with warnings"
    );
  }
  served?;
  Ok(())
}
