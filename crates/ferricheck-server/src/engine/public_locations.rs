//! The public locations the operator declares (`FERRICHECK_PUBLIC_LOCATIONS`):
//! each is made at start when missing and its key added, so the platform's
//! own runners join with a key kept beside their settings rather than one
//! copied out of the web app after someone signed up.

use anyhow::bail;
use sqlx::PgPool;

use crate::config::PublicLocation;
use crate::crypto::hash_token;

/// Makes every location in `declared` that is missing, as a public pool
/// requiring a sandbox, and accepts its key. A location already there keeps
/// its name and settings; a key already there is left as it is, revoked or
/// not. Replicas starting at once take turns.
///
/// # Errors
///
/// When the database fails, or a declared key belongs to another location.
pub async fn declare(pool: &PgPool, declared: &[PublicLocation]) -> anyhow::Result<()> {
  if declared.is_empty() {
    return Ok(());
  }
  let mut tx = pool.begin().await?;
  sqlx::query!("SELECT pg_advisory_xact_lock(hashtext('ferricheck.public_locations'))")
    .execute(&mut *tx)
    .await?;
  for location in declared {
    let made = sqlx::query_scalar!(
      "INSERT INTO locations (slug, name, region, isolation) VALUES ($1, $1, '', 'sandbox')
       ON CONFLICT ((coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid)), slug) WHERE deleted_at IS NULL
       DO NOTHING
       RETURNING id",
      location.slug,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let id = match made {
      Some(id) => {
        tracing::info!(location = location.slug, "made the declared public location");
        id
      },
      None => {
        sqlx::query_scalar!(
          "SELECT id FROM locations WHERE org_id IS NULL AND slug = $1 AND deleted_at IS NULL",
          location.slug,
        )
        .fetch_one(&mut *tx)
        .await?
      },
    };
    let hash = hash_token(&location.key);
    let last_four: String = location
      .key
      .chars()
      .skip(location.key.chars().count().saturating_sub(4))
      .collect();
    let added = sqlx::query_scalar!(
      "INSERT INTO location_keys (location_id, name, token_hash, last_four) VALUES ($1, 'Declared', $2, $3)
       ON CONFLICT (token_hash) DO NOTHING
       RETURNING id",
      id,
      hash,
      last_four,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if added.is_some() {
      tracing::info!(location = location.slug, "accepting the declared key");
      continue;
    }
    let held = sqlx::query!(
      r#"SELECT location_id, revoked_at IS NOT NULL AS "revoked!" FROM location_keys WHERE token_hash = $1"#,
      hash,
    )
    .fetch_one(&mut *tx)
    .await?;
    if held.location_id != id {
      bail!(
        "FERRICHECK_PUBLIC_LOCATIONS gives {} a key that belongs to another location",
        location.slug
      );
    }
    if held.revoked {
      tracing::warn!(
        location = location.slug,
        "the declared key was revoked, so runners joining with it are refused: declare a new one"
      );
    }
  }
  tx.commit().await?;
  Ok(())
}
