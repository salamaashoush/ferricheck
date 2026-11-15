use ferricheck_server::ServerConfig;

/// Ensures the public location `local` and gives it a fresh runner token,
/// revoking the previous embedded runner's. `local` requires the
/// isolation its runner gives: the one public pool allowed to require
/// less than a sandbox, since its runner shares the control plane's
/// process and nothing it runs could be isolated from the control plane.
/// Without a sandbox that is for a single-binary install only, so it is
/// refused while other replicas use the database.
pub async fn register(config: &ServerConfig, isolation: ferricheck_core::Isolation) -> anyhow::Result<String> {
  let pool = ferricheck_server::connect_unbounded(config).await?;
  ferricheck_server::migrate(&pool).await?;
  let location = sqlx::query_scalar!(
    "INSERT INTO locations (slug, name, region) VALUES ('local', 'Local', 'self-hosted')
       ON CONFLICT ((coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid)), slug) WHERE deleted_at IS NULL
       DO UPDATE SET name = EXCLUDED.name
       RETURNING id",
  )
  .fetch_one(&pool)
  .await?;
  if isolation == ferricheck_core::Isolation::Process {
    let others = ferricheck_server::engine::platform::other_replicas(&pool).await?;
    if others > 0 {
      anyhow::bail!(
        "the embedded runner runs jobs in this process only in a single-binary install, and {others} other control plane replicas use this database: give it a sandbox (FERRICHECK_SANDBOX) or run runners of their own"
      );
    }
    tracing::warn!(
      "the embedded runner runs every organization's browser jobs in this process; give it a sandbox (FERRICHECK_SANDBOX) unless every organization here is yours"
    );
  }
  sqlx::query!(
    "UPDATE locations SET isolation = $2 WHERE id = $1",
    location,
    isolation.as_str()
  )
  .execute(&pool)
  .await?;
  let token = ferricheck_server::crypto::new_token(ferricheck_server::api::locations::RUNNER_TOKEN_PREFIX);
  sqlx::query!(
    "UPDATE runners SET revoked_at = now() WHERE location_id = $1 AND name = 'embedded' AND revoked_at IS NULL",
    location
  )
  .execute(&pool)
  .await?;
  sqlx::query!(
    "INSERT INTO runners (location_id, name, token_hash) VALUES ($1, 'embedded', $2)",
    location,
    ferricheck_server::crypto::hash_token(&token)
  )
  .execute(&pool)
  .await?;
  Ok(token)
}
