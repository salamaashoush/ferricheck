#![cfg(test)]

//! Migrations from 0200 on change tables that already hold rows without a
//! long lock: a key or check is added NOT VALID and validated in a later
//! migration, an index is built CONCURRENTLY in a file of its own that runs
//! outside a transaction (and a build that failed is cleared so it runs
//! again), and a migration that alters such a table gives up after a
//! `lock_timeout` rather than queue every writer behind a long transaction.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const FIRST: u32 = 200;

fn migrations() -> Vec<(u32, PathBuf)> {
  let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
  let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .filter_map(|path| {
      let number = path.file_name()?.to_str()?.split('_').next()?.parse().ok()?;
      Some((number, path))
    })
    .collect();
  files.sort();
  files
}

/// The statements of `sql`, comments dropped, lowercased, one space apart.
fn statements(sql: &str) -> Vec<String> {
  let code: String = sql
    .lines()
    .map(|line| line.split("--").next().unwrap_or_default())
    .collect::<Vec<_>>()
    .join(" ");
  code
    .split(';')
    .map(|statement| {
      statement
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
    })
    .filter(|statement| !statement.is_empty())
    .collect()
}

/// The table `statement` creates, alters or indexes, after `keyword`.
fn after(statement: &str, keyword: &str) -> Option<String> {
  let rest = statement.split_once(keyword)?.1;
  let name = rest
    .trim_start_matches("if not exists ")
    .trim_start_matches("only ")
    .split([' ', '('])
    .next()?;
  Some(name.to_owned())
}

#[test]
fn constraints_and_indexes_on_tables_with_rows_take_no_long_lock() {
  let mut existing = BTreeSet::new();
  let mut failures = Vec::new();
  for (number, path) in migrations() {
    let sql = std::fs::read_to_string(&path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    for statement in statements(&sql) {
      if number < FIRST {
        if statement.starts_with("create table") {
          existing.extend(after(&statement, "create table "));
        }
        continue;
      }
      if statement.starts_with("alter table")
        && let Some(table) = after(&statement, "alter table ")
        && existing.contains(&table)
        && statement.contains("add constraint")
        && !statement.contains("not valid")
      {
        failures.push(format!("{name}: a constraint on {table} is added valid: {statement}"));
      }
      if statement.starts_with("create index") || statement.starts_with("create unique index") {
        let Some(table) = after(&statement, " on ") else {
          continue;
        };
        if !existing.contains(&table) {
          continue;
        }
        if !statement.contains(" concurrently ") {
          failures.push(format!("{name}: an index on {table} is built under lock: {statement}"));
        }
        if !sql.starts_with("-- no-transaction") {
          failures.push(format!("{name}: {table}'s index is built inside a transaction"));
        }
      }
    }
  }
  assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn altering_a_table_with_rows_gives_up_rather_than_queue_writers() {
  let mut existing = BTreeSet::new();
  let mut failures = Vec::new();
  for (number, path) in migrations() {
    let sql = std::fs::read_to_string(&path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let mut bounded = false;
    for statement in statements(&sql) {
      if number < FIRST {
        if statement.starts_with("create table") {
          existing.extend(after(&statement, "create table "));
        }
        continue;
      }
      if statement.starts_with("set local lock_timeout") {
        bounded = true;
      }
      let altered = (statement.starts_with("alter table")
        && after(&statement, "alter table ").is_some_and(|t| existing.contains(&t)))
        || (statement.starts_with("update ") && after(&statement, "update ").is_some_and(|t| existing.contains(&t)));
      if altered && !bounded && !sql.starts_with("-- no-transaction") {
        failures.push(format!(
          "{name}: alters a table with rows with no lock_timeout set first: {statement}"
        ));
      }
    }
  }
  assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A migration altering a table some transaction holds open fails after its
/// lock timeout instead of waiting, with every writer queued behind it.
#[sqlx::test(migrations = false)]
async fn a_migration_waits_for_no_long_transaction(pool: sqlx::PgPool) {
  ferricheck_server::MIGRATOR.run_to(199, &pool).await.unwrap();
  let mut reading = pool.begin().await.unwrap();
  sqlx::query("LOCK TABLE memberships IN ACCESS SHARE MODE")
    .execute(&mut *reading)
    .await
    .unwrap();
  let ran = tokio::time::timeout(
    std::time::Duration::from_secs(20),
    ferricheck_server::MIGRATOR.run_to(200, &pool),
  )
  .await
  .expect("the migration queued behind the open transaction");
  assert!(ran.is_err(), "the migration should give up on the lock");
  reading.rollback().await.unwrap();
  ferricheck_server::MIGRATOR.run_to(200, &pool).await.unwrap();
}

/// A concurrent index build that failed leaves an INVALID index; the next
/// migrate clears it and builds it again.
#[sqlx::test(migrations = false)]
async fn a_failed_concurrent_index_build_runs_again(pool: sqlx::PgPool) {
  ferricheck_server::MIGRATOR.run_to(204, &pool).await.unwrap();
  sqlx::query("CREATE INDEX memberships_custom_role ON memberships (custom_role_id) WHERE custom_role_id IS NOT NULL")
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query("UPDATE pg_index SET indisvalid = false WHERE indexrelid = 'memberships_custom_role'::regclass")
    .execute(&pool)
    .await
    .unwrap();
  let plain = ferricheck_server::MIGRATOR.run(&pool).await;
  assert!(
    plain
      .as_ref()
      .is_err_and(|error| error.to_string().contains("already exists")),
    "{plain:?}"
  );
  ferricheck_server::migrate(&pool).await.unwrap();
  let valid: bool =
    sqlx::query_scalar("SELECT indisvalid FROM pg_index WHERE indexrelid = 'memberships_custom_role'::regclass")
      .fetch_one(&pool)
      .await
      .unwrap();
  assert!(valid);
}

#[test]
fn every_constraint_added_not_valid_is_validated() {
  let mut pending = BTreeSet::new();
  for (number, path) in migrations() {
    if number < FIRST {
      continue;
    }
    for statement in statements(&std::fs::read_to_string(&path).unwrap()) {
      for clause in statement.split("add constraint ").skip(1) {
        if clause.contains("not valid") {
          pending.insert(clause.split(' ').next().unwrap().to_owned());
        }
      }
      if let Some(validated) = statement.split("validate constraint ").nth(1) {
        pending.remove(validated.trim());
      }
    }
  }
  assert!(pending.is_empty(), "never validated: {pending:?}");
}

/// Two replicas migrating at once while one's concurrent build is still in
/// progress: the other must not take the build for a failed one.
#[sqlx::test(migrations = false)]
async fn two_migrations_at_once_keep_a_build_in_progress(pool: sqlx::PgPool) {
  ferricheck_server::MIGRATOR.run_to(204, &pool).await.unwrap();
  // An open write on the table holds the first replica's concurrent build
  // in progress, its index INVALID until the write ends.
  let mut writing = pool.begin().await.unwrap();
  sqlx::query("UPDATE memberships SET role = role WHERE false")
    .execute(&mut *writing)
    .await
    .unwrap();
  sqlx::query("LOCK TABLE memberships IN ROW EXCLUSIVE MODE")
    .execute(&mut *writing)
    .await
    .unwrap();
  let building = || async {
    loop {
      let seen: bool = sqlx::query_scalar("SELECT to_regclass('memberships_custom_role') IS NOT NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
      if seen {
        break;
      }
      tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
  };
  let first = ferricheck_server::migrate(&pool);
  let second = async {
    building().await;
    ferricheck_server::migrate(&pool).await
  };
  let release = async {
    building().await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    writing.rollback().await.unwrap();
  };
  let (first, second, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
    tokio::join!(first, second, release)
  })
  .await
  .expect("the migrations never finished");
  first.unwrap();
  second.unwrap();
  let valid: Option<bool> =
    sqlx::query_scalar("SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass('memberships_custom_role')")
      .fetch_optional(&pool)
      .await
      .unwrap();
  assert_eq!(valid, Some(true), "the index built is still there, and valid");
}

/// Roles stored before single sign-on stayed with the built-in roles lose it.
#[sqlx::test(migrations = false)]
async fn stored_roles_lose_single_sign_on(pool: sqlx::PgPool) {
  ferricheck_server::MIGRATOR.run_to(213, &pool).await.unwrap();
  sqlx::query("INSERT INTO organizations (name, slug) VALUES ('Acme', 'acme')")
    .execute(&pool)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO org_roles (org_id, name, base, org_actions) SELECT id, 'Identity', 'viewer', '{sso.manage,audit.read}'
     FROM organizations",
  )
  .execute(&pool)
  .await
  .unwrap();
  ferricheck_server::MIGRATOR.run_to(214, &pool).await.unwrap();
  let actions: Vec<String> = sqlx::query_scalar("SELECT unnest(org_actions) FROM org_roles")
    .fetch_all(&pool)
    .await
    .unwrap();
  assert_eq!(actions, ["audit.read"]);
}

/// A replica waiting on another's migration gives up after its bound and
/// says who holds the lock.
#[sqlx::test(migrations = false)]
async fn a_migration_waits_a_bounded_time_and_names_who_holds_it(pool: sqlx::PgPool) {
  let mut holding = pool.acquire().await.unwrap();
  let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
    .fetch_one(&mut *holding)
    .await
    .unwrap();
  sqlx::query("SELECT pg_advisory_lock(hashtextextended('migrate', 0))")
    .execute(&mut *holding)
    .await
    .unwrap();
  let waited = tokio::time::timeout(
    std::time::Duration::from_secs(20),
    ferricheck_server::migrate_within(&pool, std::time::Duration::from_secs(1)),
  )
  .await
  .expect("the migration waited past its bound");
  let refusal = format!("{:#}", waited.unwrap_err());
  assert!(refusal.contains("'migrate'"), "{refusal}");
  assert!(refusal.contains(&format!("pid {pid}")), "{refusal}");
}
