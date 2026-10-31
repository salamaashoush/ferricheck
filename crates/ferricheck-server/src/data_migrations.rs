//! Data migrations: steps that need the application's own code, such as
//! the extractor in `ferricheck-core`, and so cannot be SQL. Each runs once,
//! after the SQL migrations, recorded in `data_migrations` under an advisory
//! lock, so replicas starting together run it once between them.

use anyhow::Context;
use ferricheck_core::CheckKind;
use ferricheck_core::check::CheckConfig;
use ferricheck_core::tls::TlsOptions;
use sqlx::{PgPool, Postgres, Transaction};

use crate::crypto::{Crypto, OrgKeys};

/// In the order they run. A step's name is its record; never rename one.
const STEPS: &[&str] = &["reads", "data_keys"];

async fn apply(
  name: &str,
  tx: &mut Transaction<'static, Postgres>,
  crypto: &Crypto,
  keys: &OrgKeys,
) -> anyhow::Result<()> {
  match name {
    "reads" => reads(tx).await,
    "data_keys" => crate::engine::encryption::reseal_unversioned(tx, crypto, keys).await,
    other => anyhow::bail!("no data migration named {other}"),
  }
}

/// Runs every step not yet applied, each in its own transaction.
pub async fn run(pool: &PgPool, crypto: &Crypto) -> anyhow::Result<()> {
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

/// Fills `checks.reads` and `locations.reads` with the names each
/// definition reads.
async fn reads(tx: &mut Transaction<'static, Postgres>) -> anyhow::Result<()> {
  let checks = sqlx::query!("SELECT id, kind, config FROM checks")
    .fetch_all(&mut **tx)
    .await?;
  for check in checks {
    let kind: CheckKind = check.kind.parse()?;
    let Ok(config) = CheckConfig::from_parts(kind, check.config) else {
      continue;
    };
    let reads: Vec<String> = config.references().into_iter().collect();
    sqlx::query!("UPDATE checks SET reads = $2 WHERE id = $1", check.id, &reads)
      .execute(&mut **tx)
      .await?;
  }
  let locations = sqlx::query!("SELECT id, tls FROM locations WHERE tls <> '{}'::jsonb")
    .fetch_all(&mut **tx)
    .await?;
  for location in locations {
    let Ok(tls) = serde_json::from_value::<TlsOptions>(location.tls) else {
      continue;
    };
    let reads: Vec<String> = tls.secret_names().into_iter().collect();
    sqlx::query!("UPDATE locations SET reads = $2 WHERE id = $1", location.id, &reads)
      .execute(&mut **tx)
      .await?;
  }
  Ok(())
}
