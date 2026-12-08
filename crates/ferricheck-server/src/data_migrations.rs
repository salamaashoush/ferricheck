//! Data migrations: steps that need the application's own code and so cannot
//! be expressed in SQL alone. Each runs once, after the SQL migrations,
//! recorded in `data_migrations` under an advisory lock so replicas starting
//! together run it once between them.

use anyhow::Context;
use sqlx::{PgPool, Postgres, Transaction};

use crate::crypto::{Crypto, OrgKeys};

/// In the order they run. A step's name is its record; never rename one.
const STEPS: &[&str] = &[];

#[expect(
  clippy::unused_async,
  reason = "placeholder dispatcher for future async post-v0.1.0 data migration steps"
)]
async fn apply(
  name: &str,
  _tx: &mut Transaction<'static, Postgres>,
  _crypto: &Crypto,
  _keys: &OrgKeys,
) -> anyhow::Result<()> {
  anyhow::bail!("no data migration named {name}")
}

/// Runs every step not yet applied, each in its own transaction.
pub async fn run(pool: &PgPool, crypto: &Crypto) -> anyhow::Result<()> {
  if STEPS.is_empty() {
    return Ok(());
  }
  let keys = OrgKeys::new(pool.clone(), crypto.clone());
  for name in STEPS {
    let mut tx = pool.begin().await?;
    sqlx::query_scalar!(
      r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended('data_migrations', 0))"#
    )
    .fetch_one(&mut *tx)
    .await?;
    let applied = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM data_migrations WHERE name = $1) AS "applied!""#,
      name
    )
    .fetch_one(&mut *tx)
    .await?;
    if applied {
      continue;
    }
    apply(name, &mut tx, crypto, &keys)
      .await
      .with_context(|| format!("data migration {name}"))?;
    sqlx::query!("INSERT INTO data_migrations (name) VALUES ($1)", name)
      .execute(&mut *tx)
      .await?;
    tx.commit().await?;
    tracing::info!(step = name, "data migration applied");
  }
  Ok(())
}
