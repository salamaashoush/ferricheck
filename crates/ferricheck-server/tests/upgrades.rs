#![cfg(test)]
//! A release starting on a database the next release already migrated, as
//! the release before does while a rolling upgrade lasts and after a
//! rollback (web/src/docs/content/self-hosting/upgrading.md).

use sqlx::PgPool;

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_release_starts_on_the_schema_of_the_next(pool: PgPool) {
  let ours = ferricheck_server::MIGRATOR.iter().map(|m| m.version).max().unwrap();
  sqlx::query!(
    "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
     VALUES ($1, 'from the next release', true, '\\x00', 1)",
    ours + 1,
  )
  .execute(&pool)
  .await
  .unwrap();

  ferricheck_server::migrate(&pool)
    .await
    .expect("the release before starts on the expanded schema");

  let applied = sqlx::query_scalar!(
    r#"SELECT count(*) AS "count!" FROM _sqlx_migrations WHERE version <= $1"#,
    ours
  )
  .fetch_one(&pool)
  .await
  .unwrap();
  assert_eq!(
    applied,
    i64::try_from(ferricheck_server::MIGRATOR.iter().count()).unwrap()
  );
}
