#![cfg(test)]

//! What the database connections themselves refuse: a statement or an
//! idle transaction running past its limit, and requests and background
//! loops taking each other's connections.

mod common;

use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The server's configuration for the test's own database, with timeouts
/// short enough to watch.
fn config(connect: &PgConnectOptions) -> ferricheck_server::ServerConfig {
  let mut url = url::Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).unwrap();
  url.set_path(connect.get_database().unwrap());
  let mut config = common::config(url.to_string());
  config.database_pool = 2;
  config.database_background_pool = 2;
  config.database_claim_pool = 2;
  config.database_statement_timeout_seconds = 1;
  config.database_background_statement_timeout_seconds = 3;
  config.database_idle_transaction_timeout_seconds = 1;
  config
}

fn cancelled(error: &sqlx::Error) -> bool {
  error
    .as_database_error()
    .and_then(sqlx::error::DatabaseError::code)
    .as_deref()
    == Some("57014")
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn requests_and_background_loops_each_have_their_limits_and_their_connections(
  _: PgPoolOptions,
  connect: PgConnectOptions,
) {
  let config = config(&connect);
  let api = ferricheck_server::connect(&config).await.unwrap();
  let background = ferricheck_server::connect_background(&config).await.unwrap();

  let slow = sqlx::query("SELECT pg_sleep(2)").execute(&api).await.unwrap_err();
  assert!(cancelled(&slow), "a request's statement is cancelled: {slow}");
  sqlx::query("SELECT pg_sleep(2)")
    .execute(&background)
    .await
    .expect("a background statement may run longer");

  let mut tx = api.begin().await.unwrap();
  ferricheck_server::allow_long(&mut *tx, "10s").await.unwrap();
  sqlx::query("SELECT pg_sleep(2)")
    .execute(&mut *tx)
    .await
    .expect("work that is long by nature lifts the limit for itself");
  tx.commit().await.unwrap();

  let mut idle = api.begin().await.unwrap();
  sqlx::query("SELECT 1").execute(&mut *idle).await.unwrap();
  tokio::time::sleep(Duration::from_millis(1500)).await;
  assert!(
    sqlx::query("SELECT 1").execute(&mut *idle).await.is_err(),
    "a transaction left idle is ended, and its locks with it"
  );
  drop(idle);

  let jit: String = sqlx::query_scalar("SHOW jit").fetch_one(&api).await.unwrap();
  assert_eq!(jit, "off");

  // Maintenance holding every background connection leaves the API's free.
  let held = [background.acquire().await.unwrap(), background.acquire().await.unwrap()];
  let started = Instant::now();
  sqlx::query("SELECT 1").execute(&api).await.unwrap();
  assert!(
    started.elapsed() < Duration::from_millis(500),
    "{:?}",
    started.elapsed()
  );
  drop(held);
}
