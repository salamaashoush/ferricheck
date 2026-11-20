#![cfg(test)]

//! Migrations from 0200 on change tables that already hold rows without a
//! long lock: a key or check is added NOT VALID and validated in a later
//! migration, and an index is built CONCURRENTLY in a file of its own that
//! runs outside a transaction.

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
