//! The operator's organization (`FERRICHECK_OPERATOR_ORG`), made at start
//! when missing so the platform watches itself from its first deploy: on
//! the Enterprise plan, with a `platform` project for the checks that watch
//! it, and no member. The declared operator API key
//! (`FERRICHECK_OPERATOR_API_KEY`) is what acts in it, applying those checks
//! as a `ferricheck.toml`. People become staff, or get a role in the
//! organization, only through [`grant`], which runs where the database is
//! (`ferricheck-server operator`), never by signing up.

use anyhow::{Context as _, bail};
use ferricheck_core::Role;
use serde::Serialize;
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::api::audit;
use crate::api::projects::{NewProject, create_in};
use crate::auth::API_KEY_PREFIX;
use crate::config::ServerConfig;
use crate::crypto::hash_token;

/// The project the platform's own checks live in.
pub const PLATFORM_PROJECT: &str = "platform";

/// Makes the operator's organization when it is missing, with no member,
/// and accepts the declared operator key. Replicas starting at once take
/// turns. An organization already there keeps its plan, name, projects and
/// members.
///
/// # Errors
///
/// When the database fails, the slug cannot name an organization, or the
/// declared key belongs to another organization.
pub async fn bootstrap(pool: &PgPool, config: &ServerConfig) -> anyhow::Result<()> {
  bootstrap_admin(pool, config).await?;
  let Some(slug) = config.operator_org.as_deref() else {
    if config.operator_api_key.is_some() {
      bail!("FERRICHECK_OPERATOR_API_KEY is set without FERRICHECK_OPERATOR_ORG");
    }
    return Ok(());
  };
  valid_slug(slug)?;
  let mut tx = pool.begin().await?;
  sqlx::query!("SELECT pg_advisory_xact_lock(hashtext('ferricheck.operator_org'))")
    .execute(&mut *tx)
    .await?;
  let org = match sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
    .fetch_optional(&mut *tx)
    .await?
  {
    Some(org) => org,
    None => make(&mut tx, slug).await?,
  };
  if let Some(key) = &config.operator_api_key {
    accept_key(&mut tx, org, key).await?;
  }
  tx.commit().await?;
  Ok(())
}

fn valid_slug(slug: &str) -> anyhow::Result<()> {
  if crate::api::types::slugify(slug) != slug || slug.len() < 3 || crate::api::orgs::RESERVED_ORG_SLUGS.contains(&slug)
  {
    bail!("FERRICHECK_OPERATOR_ORG={slug} cannot name an organization");
  }
  Ok(())
}

/// Creates a verified staff account from `FERRICHECK_ADMIN_EMAIL` and
/// `FERRICHECK_ADMIN_PASSWORD` when configured and not yet present, enabling
/// headless zero-SMTP initial bootstrap.
async fn bootstrap_admin(pool: &PgPool, config: &ServerConfig) -> anyhow::Result<()> {
  let (email, password) = match (config.admin_email.as_deref(), config.admin_password.as_deref()) {
    (None, None) => return Ok(()),
    (Some(_), None) | (None, Some(_)) => {
      bail!("FERRICHECK_ADMIN_EMAIL and FERRICHECK_ADMIN_PASSWORD must both be set");
    },
    (Some(email), Some(password)) => (email.trim().to_lowercase(), password.to_owned()),
  };
  email
    .parse::<lettre::Address>()
    .context("FERRICHECK_ADMIN_EMAIL is not a valid email address")?;
  if password.chars().count() < 10 {
    bail!("FERRICHECK_ADMIN_PASSWORD needs at least 10 characters");
  }
  if password.len() > 1024 {
    bail!("FERRICHECK_ADMIN_PASSWORD is too long");
  }
  let hash = tokio::task::spawn_blocking(move || crate::crypto::hash_password(&password))
    .await
    .map_err(anyhow::Error::from)??;
  let name = email
    .split('@')
    .next()
    .filter(|part| !part.is_empty())
    .unwrap_or("Admin")
    .chars()
    .take(100)
    .collect::<String>();
  let mut tx = pool.begin().await?;
  // Static SQL with no user input
  sqlx::query("SELECT pg_advisory_xact_lock(hashtext('ferricheck.admin_bootstrap'))")
    .execute(&mut *tx)
    .await?;
  // Static SQL with no user input
  let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1)")
    .bind(&email)
    .fetch_one(&mut *tx)
    .await?;
  if !exists {
    // Static SQL with no user input
    sqlx::query(
      "INSERT INTO users (email, name, password_hash, email_verified_at, is_staff)
       VALUES ($1, $2, $3, now(), true)",
    )
    .bind(&email)
    .bind(&name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    tracing::info!(email = %email, "bootstrapped initial admin user");
  }
  tx.commit().await?;
  Ok(())
}

async fn make(tx: &mut Transaction<'_, Postgres>, slug: &str) -> anyhow::Result<Uuid> {
  let org = sqlx::query_scalar!(
    "INSERT INTO organizations (slug, name, assigned_plan) VALUES ($1, 'Operations', 'enterprise') RETURNING id",
    slug
  )
  .fetch_one(&mut **tx)
  .await?;
  create_in(
    tx,
    org,
    audit::Actor::SYSTEM,
    &NewProject {
      name: "Platform",
      slug: PLATFORM_PROJECT,
      description: "The checks that watch this platform.",
      default_access: ferricheck_core::DefaultAccess::Member,
    },
  )
  .await
  .map_err(|error| anyhow::anyhow!("making the operator's platform project: {error:?}"))?;
  audit::write(
    &mut **tx,
    audit::Scope::Org(org),
    audit::Actor::SYSTEM,
    "organization.created",
    slug,
    json!({ "operator": true, "plan": "enterprise" }),
  )
  .await?;
  tracing::info!(organization = slug, "made the operator's organization");
  Ok(org)
}

async fn accept_key(tx: &mut Transaction<'_, Postgres>, org: Uuid, key: &str) -> anyhow::Result<()> {
  let hash = hash_token(key);
  let prefix: String = key.chars().take(10).collect();
  let added = sqlx::query_scalar!(
    "INSERT INTO api_keys (org_id, name, prefix, token_hash, role) VALUES ($1, 'Operator deploy', $2, $3, 'admin')
     ON CONFLICT (token_hash) DO NOTHING
     RETURNING id",
    org,
    prefix,
    hash,
  )
  .fetch_optional(&mut **tx)
  .await?;
  if let Some(id) = added {
    audit::write(
      &mut **tx,
      audit::Scope::Org(org),
      audit::Actor::SYSTEM,
      "api_key.created",
      id,
      json!({ "name": "Operator deploy", "role": "admin", "declared": true }),
    )
    .await?;
    tracing::info!("accepting the declared operator API key");
    return Ok(());
  }
  let held = sqlx::query!(
    r#"SELECT org_id, revoked_at IS NOT NULL AS "revoked!" FROM api_keys WHERE token_hash = $1"#,
    hash
  )
  .fetch_one(&mut **tx)
  .await?;
  if held.org_id != org {
    bail!("FERRICHECK_OPERATOR_API_KEY belongs to another organization");
  }
  if held.revoked {
    tracing::warn!("the declared operator API key was revoked: declare a new one");
  }
  Ok(())
}

/// Whether `key` is an API key's token in shape: `fck_` and random bytes.
pub(crate) fn api_key_shape(key: &str) -> bool {
  key
    .strip_prefix(API_KEY_PREFIX)
    .is_some_and(|rest| rest.starts_with('_') && rest.len() > 40)
}

/// Someone with standing on the platform: staff, a role in the operator's
/// organization, or both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operator {
  pub email: String,
  pub staff: bool,
  /// Their role in the operator's organization.
  pub role: Option<String>,
}

/// What a [`grant`] or [`revoke`] changes about one account.
#[derive(Debug, Clone, Copy, Default)]
pub struct Change {
  /// Make the account staff, or take staff away.
  pub staff: bool,
  /// For a grant, the role to hold in the operator's organization; for a
  /// revoke, any role there.
  pub role: Option<Role>,
}

/// Where mail to the operator organization's owners is sealed and what its
/// links point at, for a change that takes away an owner's recovery code.
#[derive(Clone, Copy)]
pub struct Mailer<'a> {
  pub crypto: &'a crate::crypto::Crypto,
  pub public_url: &'a url::Url,
}

impl<'a> Mailer<'a> {
  fn teller(self) -> crate::api::network::Teller<'a> {
    crate::api::network::Teller {
      crypto: self.crypto,
      public_url: self.public_url,
    }
  }
}

/// Gives the account with `email` what `change` says: staff, a role in the
/// operator's organization, or both. Only a verified address is granted
/// anything, and each change is in the operator's audit log. An owner given
/// another role goes through the owner checks every demotion does.
///
/// # Errors
///
/// When the operator's organization `slug` is not made, no verified account
/// has the address, the change would leave it without an owner, or the
/// database fails.
pub async fn grant(
  pool: &PgPool,
  mailer: Mailer<'_>,
  slug: &str,
  email: &str,
  change: Change,
) -> anyhow::Result<Operator> {
  grant_with(pool, Some(mailer), Some(slug), email, change, false).await
}

/// Like [`grant`], with optional `slug`/`mailer` (when only granting `--staff`
/// on a self-hosted install without an operator organization) and `verify` to
/// mark an unverified address as verified in the same transaction.
///
/// # Errors
///
/// When a role is requested without `slug` or `mailer`, no account has the
/// address, the address is unverified and `verify` is false, the change would
/// leave the operator's organization without an owner, or the database fails.
pub async fn grant_with(
  pool: &PgPool,
  mailer: Option<Mailer<'_>>,
  slug: Option<&str>,
  email: &str,
  change: Change,
  verify: bool,
) -> anyhow::Result<Operator> {
  if !change.staff && change.role.is_none() {
    bail!("name what to grant: staff, a role in the operator's organization, or both");
  }
  if change.role == Some(Role::Guest) {
    bail!("the operator's organization has no guests: grant owner, admin, member or viewer");
  }
  if change.role.is_some() && slug.is_none() {
    bail!("FERRICHECK_OPERATOR_ORG is required when granting a role");
  }
  if change.role.is_some() && mailer.is_none() {
    bail!("FERRICHECK_SECRET_KEY is required when granting a role");
  }
  let mut tx = pool.begin().await?;
  let org = match slug {
    Some(slug) => Some(operator_org(&mut tx, slug).await?),
    None => None,
  };
  let user = account(&mut tx, email).await?;
  if !user.verified {
    if verify {
      // Static SQL with no user input
      sqlx::query("UPDATE users SET email_verified_at = now() WHERE id = $1")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    } else {
      bail!(
        "{email} has not verified its address, so it is granted nothing (pass --verify or set FERRICHECK_EMAIL=off)"
      );
    }
  }
  if change.staff && !user.staff {
    sqlx::query!("UPDATE users SET is_staff = true WHERE id = $1", user.id)
      .execute(&mut *tx)
      .await?;
    if let Some(org) = org {
      record(&mut tx, org, "staff.granted", user.id, json!({ "email": email })).await?;
    }
  }
  if let Some(role) = change.role {
    let org = org.ok_or_else(|| anyhow::anyhow!("FERRICHECK_OPERATOR_ORG is required when granting a role"))?;
    let mailer = mailer.ok_or_else(|| anyhow::anyhow!("FERRICHECK_SECRET_KEY is required when granting a role"))?;
    crate::api::orgs::lock_org(&mut tx, org)
      .await
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    let previous = sqlx::query_scalar!(
      "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2",
      org,
      user.id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if previous.as_deref() != Some(role.as_str()) {
      if previous.as_deref() == Some(Role::Owner.as_str()) {
        crate::api::orgs::ensure_another_owner(
          &mut tx,
          mailer.teller(),
          org,
          user.id,
          crate::api::network::Departure::ByOther,
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
      }
      sqlx::query!(
        "INSERT INTO memberships (org_id, user_id, role) VALUES ($1, $2, $3)
         ON CONFLICT (org_id, user_id) DO UPDATE SET role = EXCLUDED.role",
        org,
        user.id,
        role.as_str(),
      )
      .execute(&mut *tx)
      .await?;
      let action = if previous.is_some() {
        "member.role_changed"
      } else {
        "member.joined"
      };
      record(
        &mut tx,
        org,
        action,
        user.id,
        json!({ "email": email, "role": role.as_str(), "from": previous }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  one_opt(pool, slug, email).await
}

/// Takes away from the account with `email` what `change` says: staff, its
/// place in the operator's organization, or both. Staff ends at its next
/// request: every request reads it.
///
/// # Errors
///
/// When the operator's organization `slug` is not made, no account has the
/// address, or the database fails.
pub async fn revoke(
  pool: &PgPool,
  mailer: Mailer<'_>,
  slug: &str,
  email: &str,
  change: Change,
) -> anyhow::Result<Operator> {
  revoke_with(pool, Some(mailer), Some(slug), email, change).await
}

/// Like [`revoke`], allowing `slug` and `mailer` to be omitted when only
/// revoking `--staff`.
///
/// # Errors
///
/// When a role is revoked without `slug` or `mailer`, no account has the
/// address, or the database fails.
pub async fn revoke_with(
  pool: &PgPool,
  mailer: Option<Mailer<'_>>,
  slug: Option<&str>,
  email: &str,
  change: Change,
) -> anyhow::Result<Operator> {
  if !change.staff && change.role.is_none() {
    bail!("name what to revoke: staff, the place in the operator's organization, or both");
  }
  if change.role.is_some() && slug.is_none() {
    bail!("FERRICHECK_OPERATOR_ORG is required when revoking a role");
  }
  if change.role.is_some() && mailer.is_none() {
    bail!("FERRICHECK_SECRET_KEY is required when revoking a role");
  }
  let mut tx = pool.begin().await?;
  let org = match slug {
    Some(slug) => Some(operator_org(&mut tx, slug).await?),
    None => None,
  };
  let user = account(&mut tx, email).await?;
  if change.staff && user.staff {
    sqlx::query!("UPDATE users SET is_staff = false WHERE id = $1", user.id)
      .execute(&mut *tx)
      .await?;
    if let Some(org) = org {
      record(&mut tx, org, "staff.revoked", user.id, json!({ "email": email })).await?;
    }
  }
  if change.role.is_some() {
    let org = org.ok_or_else(|| anyhow::anyhow!("FERRICHECK_OPERATOR_ORG is required when revoking a role"))?;
    let mailer = mailer.ok_or_else(|| anyhow::anyhow!("FERRICHECK_SECRET_KEY is required when revoking a role"))?;
    crate::api::orgs::lock_org(&mut tx, org)
      .await
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    let held = sqlx::query_scalar!(
      "SELECT role FROM memberships WHERE org_id = $1 AND user_id = $2",
      org,
      user.id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(held) = held {
      if held == "owner" {
        // The operator's organization may be left without members, so only
        // the recovery code is checked, not that another owner stays.
        crate::api::network::release_owner(
          &mut tx,
          mailer.teller(),
          org,
          user.id,
          crate::api::network::Departure::ByOther,
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
      }
      crate::api::orgs::leave(&mut tx, org, user.id).await?;
      record(
        &mut tx,
        org,
        "member.removed",
        user.id,
        json!({ "email": email, "role": held }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  one_opt(pool, slug, email).await
}

/// Everyone who is staff or has a role in the operator's organization.
///
/// # Errors
///
/// When the database fails.
pub async fn list(pool: &PgPool, slug: &str) -> anyhow::Result<Vec<Operator>> {
  list_with(pool, Some(slug)).await
}

/// Like [`list`], listing staff accounts when no operator organization is set.
///
/// # Errors
///
/// When the database fails.
pub async fn list_with(pool: &PgPool, slug: Option<&str>) -> anyhow::Result<Vec<Operator>> {
  let Some(slug) = slug else {
    // Static SQL with no user input
    let rows: Vec<(String, bool)> =
      sqlx::query_as("SELECT email::text, is_staff FROM users WHERE is_staff ORDER BY email")
        .fetch_all(pool)
        .await?;
    return Ok(
      rows
        .into_iter()
        .map(|(email, staff)| Operator {
          email,
          staff,
          role: None,
        })
        .collect(),
    );
  };
  Ok(
    sqlx::query_as!(
      Operator,
      r#"SELECT u.email::text AS "email!", u.is_staff AS staff, m.role AS "role?"
         FROM users u
         LEFT JOIN memberships m ON m.user_id = u.id AND m.org_id = (SELECT id FROM organizations WHERE slug = $1)
         WHERE u.is_staff OR m.role IS NOT NULL
         ORDER BY u.email"#,
      slug
    )
    .fetch_all(pool)
    .await?,
  )
}

async fn one_opt(pool: &PgPool, slug: Option<&str>, email: &str) -> anyhow::Result<Operator> {
  if let Some(slug) = slug {
    return one(pool, slug, email).await;
  }
  // Static SQL with no user input
  let (email, staff): (String, bool) = sqlx::query_as("SELECT email::text, is_staff FROM users WHERE email = $1")
    .bind(email)
    .fetch_one(pool)
    .await?;
  Ok(Operator {
    email,
    staff,
    role: None,
  })
}

async fn one(pool: &PgPool, slug: &str, email: &str) -> anyhow::Result<Operator> {
  Ok(
    sqlx::query_as!(
      Operator,
      r#"SELECT u.email::text AS "email!", u.is_staff AS staff, m.role AS "role?"
         FROM users u
         LEFT JOIN memberships m ON m.user_id = u.id AND m.org_id = (SELECT id FROM organizations WHERE slug = $1)
         WHERE u.email = $2"#,
      slug,
      email
    )
    .fetch_one(pool)
    .await?,
  )
}

async fn operator_org(tx: &mut Transaction<'_, Postgres>, slug: &str) -> anyhow::Result<Uuid> {
  sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
    .fetch_optional(&mut **tx)
    .await?
    .with_context(|| format!("the operator's organization {slug} is not made yet: start the control plane first"))
}

struct Account {
  id: Uuid,
  staff: bool,
  verified: bool,
}

async fn account(tx: &mut Transaction<'_, Postgres>, email: &str) -> anyhow::Result<Account> {
  sqlx::query_as!(
    Account,
    r#"SELECT id, is_staff AS staff, email_verified_at IS NOT NULL AS "verified!" FROM users WHERE email = $1"#,
    email
  )
  .fetch_optional(&mut **tx)
  .await?
  .with_context(|| format!("no account has the address {email}"))
}

async fn record(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  action: &str,
  target: Uuid,
  mut data: serde_json::Value,
) -> sqlx::Result<()> {
  data["by"] = json!("ferricheck-server operator");
  audit::write(
    &mut **tx,
    audit::Scope::Org(org),
    audit::Actor::SYSTEM,
    action,
    target,
    data,
  )
  .await
}
