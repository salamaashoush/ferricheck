//! Keeping sealed values under current keys: after the operator key is
//! rotated, data keys are rewrapped and TOTP secrets and web push keys
//! re-sealed under the new one; after an organization's data key is rotated, its values move
//! to the new key and the retired key goes once nothing uses it.

use anyhow::Context;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::crypto::{Crypto, OrgKeys, Purpose};
use crate::state::AppState;

/// A column holding an organization's sealed values.
struct Sealed {
  table: &'static str,
  /// The table's primary key, each column with its type.
  key: &'static [(&'static str, &'static str)],
  /// The rows, aliased `t`, joined to what names their organization.
  from: &'static str,
  org: &'static str,
  column: &'static str,
  purpose: Purpose,
}

/// Every column an organization's data key seals. `org_key_uses` in the
/// schema counts the same columns.
const SEALED: &[Sealed] = &[
  Sealed {
    table: "variables",
    key: &[("id", "uuid")],
    from: "variables t",
    org: "t.org_id",
    column: "ciphertext",
    purpose: Purpose::Variable,
  },
  Sealed {
    table: "variable_versions",
    key: &[("variable_id", "uuid"), ("version", "integer")],
    from: "variable_versions t JOIN variables v ON v.id = t.variable_id",
    org: "v.org_id",
    column: "ciphertext",
    purpose: Purpose::Variable,
  },
  Sealed {
    table: "browser_files",
    key: &[("id", "uuid")],
    from: "browser_files t",
    org: "t.org_id",
    column: "ciphertext",
    purpose: Purpose::BrowserFile,
  },
  Sealed {
    table: "alert_channels",
    key: &[("id", "uuid")],
    from: "alert_channels t",
    org: "t.org_id",
    column: "config",
    purpose: Purpose::Channel,
  },
  Sealed {
    table: "org_observability",
    key: &[("org_id", "uuid")],
    from: "org_observability t",
    org: "t.org_id",
    column: "otlp_headers",
    purpose: Purpose::OtlpHeaders,
  },
  Sealed {
    table: "secret_stores",
    key: &[("id", "uuid")],
    from: "secret_stores t",
    org: "t.org_id",
    column: "credential",
    purpose: Purpose::SecretStore,
  },
  Sealed {
    table: "sso_connections",
    key: &[("org_id", "uuid")],
    from: "sso_connections t",
    org: "t.org_id",
    column: "client_secret",
    purpose: Purpose::SsoClientSecret,
  },
  Sealed {
    table: "status_subscribers",
    key: &[("id", "uuid")],
    from: "status_subscribers t JOIN status_pages p ON p.id = t.page_id",
    org: "p.org_id",
    column: "webhook_url",
    purpose: Purpose::StatusWebhookUrl,
  },
  Sealed {
    table: "status_subscribers",
    key: &[("id", "uuid")],
    from: "status_subscribers t JOIN status_pages p ON p.id = t.page_id",
    org: "p.org_id",
    column: "webhook_secret",
    purpose: Purpose::StatusWebhookSecret,
  },
  Sealed {
    table: "status_subscribers",
    key: &[("id", "uuid")],
    from: "status_subscribers t JOIN status_pages p ON p.id = t.page_id",
    org: "p.org_id",
    column: "token_sealed",
    purpose: Purpose::StatusSubscriberToken,
  },
  Sealed {
    table: "browser_session_secrets",
    key: &[("session_id", "uuid"), ("name", "text")],
    from: "browser_session_secrets t JOIN browser_sessions s ON s.id = t.session_id",
    org: "s.org_id",
    column: "ciphertext",
    purpose: Purpose::RecordedSecret,
  },
  Sealed {
    table: "browser_profiles",
    key: &[("id", "uuid")],
    from: "browser_profiles t",
    org: "t.org_id",
    column: "ciphertext",
    purpose: Purpose::BrowserProfile,
  },
  Sealed {
    table: "saml_sp_keys",
    key: &[("org_id", "uuid")],
    from: "saml_sp_keys t",
    org: "t.org_id",
    column: "private_key",
    purpose: Purpose::SamlSpKey,
  },
  Sealed {
    table: "organizations",
    key: &[("id", "uuid")],
    from: "organizations t",
    org: "t.id",
    column: "anthropic_key",
    purpose: Purpose::AnthropicKey,
  },
  Sealed {
    table: "audit_destinations",
    key: &[("id", "uuid")],
    from: "audit_destinations t",
    org: "t.org_id",
    column: "secret",
    purpose: Purpose::AuditDestination,
  },
  Sealed {
    table: "org_ai_config",
    key: &[("org_id", "uuid")],
    from: "org_ai_config t",
    org: "t.org_id",
    column: "credentials_encrypted",
    purpose: Purpose::AiProvider,
  },
];

/// Rows per batch, each batch its own transaction.
const BATCH: i64 = 200;

/// One maintenance pass: rewraps, re-seals and deletes what a rotation left.
pub async fn rotate(state: &AppState) -> anyhow::Result<()> {
  rewrap(&state.db, &state.crypto).await?;
  reseal_totp(&state.db, &state.crypto).await?;
  reseal_push(&state.db, &state.crypto).await?;
  for sealed in SEALED {
    move_off_retired(&state.db, &state.keys, sealed).await?;
  }
  sqlx::query!("DELETE FROM org_keys WHERE retired_at < now() - interval '1 day' AND org_key_uses(id) = 0")
    .execute(&state.db)
    .await?;
  Ok(())
}

/// Data keys wrapped under an operator key other than the active one.
async fn rewrap(db: &PgPool, crypto: &Crypto) -> anyhow::Result<()> {
  let active = crypto.active_id().to_vec();
  let mut tx = db.begin().await?;
  let rows = sqlx::query!(
    "SELECT id, org_id, wrapped FROM org_keys WHERE substring(wrapped FROM 1 FOR 8) <> $1
     ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED",
    active,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in rows {
    let wrapped = crypto.rewrap(row.org_id, &row.wrapped)?;
    sqlx::query!("UPDATE org_keys SET wrapped = $2 WHERE id = $1", row.id, wrapped)
      .execute(&mut *tx)
      .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// TOTP secrets sealed under an operator key other than the active one.
async fn reseal_totp(db: &PgPool, crypto: &Crypto) -> anyhow::Result<()> {
  let active = crypto.active_id().to_vec();
  let mut tx = db.begin().await?;
  let rows = sqlx::query!(
    r#"SELECT id, totp_secret AS "sealed!" FROM users
       WHERE totp_secret IS NOT NULL AND substring(totp_secret FROM 2 FOR 8) <> $1
       ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED"#,
    active,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in rows {
    let secret = crypto.open(Purpose::Totp, &row.sealed)?;
    sqlx::query!(
      "UPDATE users SET totp_secret = $2 WHERE id = $1",
      row.id,
      crypto.seal(Purpose::Totp, &secret)?
    )
    .execute(&mut *tx)
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// Web push keys sealed under an operator key other than the active one:
/// the server's signing key and each browser's subscription keys, which
/// belong to a person rather than an organization.
async fn reseal_push(db: &PgPool, crypto: &Crypto) -> anyhow::Result<()> {
  let active = crypto.active_id().to_vec();
  let mut tx = db.begin().await?;
  let keys = sqlx::query!(
    "SELECT id, private_key FROM web_push_keys WHERE substring(private_key FROM 2 FOR 8) <> $1
     ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED",
    active,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in keys {
    let key = crypto.open(Purpose::PushKey, &row.private_key)?;
    sqlx::query!(
      "UPDATE web_push_keys SET private_key = $2 WHERE id = $1",
      row.id,
      crypto.seal(Purpose::PushKey, &key)?
    )
    .execute(&mut *tx)
    .await?;
  }
  let subscriptions = sqlx::query!(
    "SELECT id, keys FROM push_subscriptions WHERE substring(keys FROM 2 FOR 8) <> $1
     ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED",
    active,
    BATCH,
  )
  .fetch_all(&mut *tx)
  .await?;
  for row in subscriptions {
    let keys = crypto.open(Purpose::PushSubscription, &row.keys)?;
    sqlx::query!(
      "UPDATE push_subscriptions SET keys = $2 WHERE id = $1",
      row.id,
      crypto.seal(Purpose::PushSubscription, &keys)?
    )
    .execute(&mut *tx)
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

/// Values of `sealed` still under a retired data key, moved to their
/// organization's current one. Nothing is locked while a value is
/// re-sealed, which may call the key service: each row is read unlocked
/// and replaced, by its primary key, only if it still holds what was read.
/// A row whose other columns change all the time (a destination's lease)
/// still matches, so the retired key drains; one whose value changed is
/// taken again next pass. The update takes only the lock any update of a
/// non-key column does, which audit writes queuing rows that name the row
/// (a key-share lock) never wait on.
async fn move_off_retired(db: &PgPool, keys: &OrgKeys, sealed: &Sealed) -> anyhow::Result<()> {
  // Built from the constant table above, never from input, which is why
  // these two statements are not checked macros; the key's values are
  // bound as text and cast to the column's own type, so its index is used.
  let named: Vec<String> = sealed
    .key
    .iter()
    .enumerate()
    .map(|(at, (column, _))| format!("t.{column}::text AS key{at}"))
    .collect();
  let select = format!(
    "SELECT {named}, {org} AS org, t.{column} AS sealed FROM {from}
     JOIN org_keys k ON k.org_id = {org} AND k.retired_at IS NOT NULL
       AND substring(t.{column} FROM 2 FOR 16) = uuid_send(k.id)
     LIMIT $1",
    named = named.join(", "),
    org = sealed.org,
    column = sealed.column,
    from = sealed.from,
  );
  let matched: Vec<String> = sealed
    .key
    .iter()
    .enumerate()
    .map(|(at, (column, kind))| format!("{column} = ${}::{kind}", at + 3))
    .collect();
  let update = format!(
    "UPDATE {table} SET {column} = $1 WHERE {column} = $2 AND {matched}",
    table = sealed.table,
    column = sealed.column,
    matched = matched.join(" AND "),
  );
  let rows = sqlx::query(sqlx::AssertSqlSafe(select.as_str()))
    .bind(BATCH)
    .fetch_all(db)
    .await?;
  for row in rows {
    let org: Uuid = row.try_get("org")?;
    let value: Vec<u8> = row.try_get("sealed")?;
    let moved = keys.reseal(org, sealed.purpose, &value).await?;
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
      .bind(moved)
      .bind(value);
    for at in 0..sealed.key.len() {
      let key: String = row.try_get(format!("key{at}").as_str())?;
      statement = statement.bind(key);
    }
    statement.execute(db).await?;
  }
  Ok(())
}

/// Re-seals every value sealed before data keys existed (`nonce ||
/// ciphertext` under the operator key): an organization's under its data
/// key, a person's TOTP secret and a waiting test's values as their
/// purposes say. The data migration `data_keys` runs it once.
pub(crate) async fn reseal_unversioned(
  tx: &mut Transaction<'static, Postgres>,
  crypto: &Crypto,
  keys: &OrgKeys,
) -> anyhow::Result<()> {
  for sealed in SEALED {
    // Constant table and column names, as in `move_off_retired`.
    let select = format!(
      "SELECT t.ctid::text AS at, {org} AS org, t.{column} AS sealed FROM {from} WHERE t.{column} IS NOT NULL",
      org = sealed.org,
      column = sealed.column,
      from = sealed.from,
    );
    let update = format!(
      "UPDATE {table} SET {column} = $2 WHERE ctid = $1::tid",
      table = sealed.table,
      column = sealed.column
    );
    for row in sqlx::query(sqlx::AssertSqlSafe(select.as_str()))
      .fetch_all(&mut **tx)
      .await?
    {
      let at: String = row.try_get("at")?;
      let org: Uuid = row.try_get("org")?;
      let value: Vec<u8> = row.try_get("sealed")?;
      let plaintext = crypto
        .open_unversioned(&value)
        .with_context(|| format!("{}.{}", sealed.table, sealed.column))?;
      let resealed = keys.seal(org, sealed.purpose, &plaintext).await?;
      sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
        .bind(at)
        .bind(resealed)
        .execute(&mut **tx)
        .await?;
    }
  }
  for row in sqlx::query!(r#"SELECT id, totp_secret AS "sealed!" FROM users WHERE totp_secret IS NOT NULL"#)
    .fetch_all(&mut **tx)
    .await?
  {
    let secret = crypto.open_unversioned(&row.sealed)?;
    sqlx::query!(
      "UPDATE users SET totp_secret = $2 WHERE id = $1",
      row.id,
      crypto.seal(Purpose::Totp, &secret)?
    )
    .execute(&mut **tx)
    .await?;
  }
  for row in sqlx::query!(
    r#"SELECT id, org_id, payload->>'env' AS "env!" FROM jobs WHERE payload ? 'env' AND status IN ('queued', 'leased')"#
  )
  .fetch_all(&mut **tx)
  .await?
  {
    let plaintext = crypto.open_unversioned(&STANDARD.decode(&row.env)?)?;
    let resealed = STANDARD.encode(keys.seal(row.org_id, Purpose::TrialEnv, &plaintext).await?);
    sqlx::query!(
      "UPDATE jobs SET payload = jsonb_set(payload, '{env}', to_jsonb($2::text)) WHERE id = $1",
      row.id,
      resealed
    )
    .execute(&mut **tx)
    .await?;
  }
  sqlx::query!(
    "UPDATE jobs SET payload = payload - 'env' WHERE payload ? 'env' AND status NOT IN ('queued', 'leased')"
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// What the operator keys and data keys hold, for `ferricheck-server keys status`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyStatus {
  /// The active operator key's id, in hex.
  pub active: String,
  /// Data keys per operator key id they are wrapped under.
  pub data_keys: Vec<(String, i64)>,
  /// TOTP secrets still under another operator key.
  pub stale_totp_secrets: i64,
  /// The web push signing key and browsers' push keys still under another
  /// operator key.
  pub stale_push_keys: i64,
  /// Organizations moving values off a retired data key, and how many are left.
  pub rotations: Vec<(String, i64)>,
  /// Operator keys data keys are wrapped under that this process lacks.
  pub missing: Vec<String>,
}

pub async fn status(db: &PgPool, crypto: &Crypto) -> anyhow::Result<KeyStatus> {
  let active = crypto.active_id();
  let data_keys: Vec<(String, i64)> = sqlx::query!(
    r#"SELECT encode(substring(wrapped FROM 1 FOR 8), 'hex') AS "id!", count(*) AS "n!"
       FROM org_keys GROUP BY 1 ORDER BY 1"#
  )
  .fetch_all(db)
  .await?
  .into_iter()
  .map(|row| (row.id, row.n))
  .collect();
  let configured: Vec<String> = crypto.ids().iter().map(hex::encode).collect();
  let missing = data_keys
    .iter()
    .map(|(id, _)| id.clone())
    .filter(|id| !configured.contains(id))
    .collect();
  let stale_totp_secrets = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM users WHERE totp_secret IS NOT NULL AND substring(totp_secret FROM 2 FOR 8) <> $1"#,
    active.to_vec()
  )
  .fetch_one(db)
  .await?;
  let stale_push_keys = sqlx::query_scalar!(
    r#"SELECT (SELECT count(*) FROM web_push_keys WHERE substring(private_key FROM 2 FOR 8) <> $1)
            + (SELECT count(*) FROM push_subscriptions WHERE substring(keys FROM 2 FOR 8) <> $1) AS "n!""#,
    active.to_vec()
  )
  .fetch_one(db)
  .await?;
  let rotations = sqlx::query!(
    r#"SELECT o.slug, org_key_uses(k.id) AS "left!" FROM org_keys k JOIN organizations o ON o.id = k.org_id
       WHERE k.retired_at IS NOT NULL ORDER BY o.slug"#
  )
  .fetch_all(db)
  .await?
  .into_iter()
  .map(|row| (row.slug, row.left))
  .collect();
  Ok(KeyStatus {
    active: hex::encode(active),
    data_keys,
    stale_totp_secrets,
    stale_push_keys,
    rotations,
    missing,
  })
}

/// Whether every data key is wrapped under an operator key this process
/// has: a replica missing one is not ready, so a key forgotten in one
/// deploy shows there rather than at the next run.
pub async fn ready(db: &PgPool, crypto: &Crypto) -> sqlx::Result<bool> {
  let ids: Vec<Vec<u8>> = crypto.ids().iter().map(|id| id.to_vec()).collect();
  sqlx::query_scalar!(
    r#"SELECT NOT EXISTS (SELECT 1 FROM org_keys WHERE NOT (substring(wrapped FROM 1 FOR 8) = ANY($1))) AS "ready!""#,
    &ids
  )
  .fetch_one(db)
  .await
}

/// Moves what rotations left behind, a batch per table every 15 seconds
/// while there is any: rotations finish in minutes, and an idle pass is a
/// few indexed queries.
pub async fn run_rotation(state: AppState) {
  let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
  loop {
    tick.tick().await;
    if let Err(error) = rotate(&state).await {
      tracing::error!(%error, "moving sealed values to current keys failed");
    }
  }
}
