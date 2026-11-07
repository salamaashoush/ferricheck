//! Migrations expand, then contract a release later (web/src/docs/content/self-hosting/upgrading.md,
//! Upgrading the control plane). During a rolling deploy the replicas of
//! the release before run on the migrated schema, so a migration may add
//! but not take away or reshape what they read and write. One that must
//! says why it is safe in a `-- contract:` comment: the expand it follows
//! shipped in an earlier release, and no release still running reads what
//! it removes.

use std::path::Path;

/// Migrations that contract, all written before the first release. Every
/// install starts from an empty schema, so none of them runs beside the
/// replicas of an older release.
const PRE_RELEASE: &[u32] = &[
  20, 23, 26, 36, 38, 39, 42, 43, 44, 49, 50, 80, 83, 85, 86, 87, 88, 89, 92, 93, 94, 95, 97,
];

/// What would break a replica of the release before, as it reads and
/// writes the schema it was built against.
const CONTRACTS: &[(&str, &str)] = &[
  ("drop table", "drops a table"),
  ("drop column", "drops a column"),
  ("drop view", "drops a view"),
  ("rename column", "renames a column"),
  ("rename to", "renames a table or constraint"),
  (" type ", "changes a column's type"),
  ("set not null", "makes a column required"),
];

/// Lower case, comments gone, whitespace collapsed, statements split.
fn statements(sql: &str) -> Vec<String> {
  let code: String = sql
    .lines()
    .map(|line| line.split("--").next().unwrap_or_default())
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase();
  code
    .split(';')
    .map(|statement| statement.split_whitespace().collect::<Vec<_>>().join(" "))
    .filter(|statement| !statement.is_empty())
    .collect()
}

/// Why `sql` would break the release before it, if it would.
fn breaks(sql: &str) -> Vec<String> {
  let mut found = Vec::new();
  for statement in statements(sql) {
    // Objects a migration makes and replaces in itself are its own.
    if statement.starts_with("create")
      || statement.starts_with("drop trigger")
      || statement.starts_with("drop function")
    {
      continue;
    }
    if statement.starts_with("alter table") {
      for (pattern, why) in CONTRACTS {
        let applies = match *pattern {
          " type " => statement.contains("alter column") && statement.contains(" type "),
          _ => statement.contains(pattern),
        };
        if applies {
          found.push(format!("{why}: {statement}"));
        }
      }
      if statement.contains("add column") && statement.contains("not null") && !statement.contains("default") {
        found.push(format!(
          "adds a required column the release before does not fill: {statement}"
        ));
      }
    } else if statement.starts_with("drop table") || statement.starts_with("drop view") {
      found.push(format!("drops a table or view: {statement}"));
    }
  }
  found
}

fn number(name: &str) -> Option<u32> {
  name.split('_').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn migrations_only_expand() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut offending = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
      let path = entry.unwrap().path();
      let name = path.file_name().unwrap().to_string_lossy().into_owned();
      let Some(number) = number(&name) else { continue };
      if PRE_RELEASE.contains(&number) {
        continue;
      }
      let sql = std::fs::read_to_string(&path).unwrap();
      if sql.lines().any(|line| line.trim_start().starts_with("-- contract:")) {
        continue;
      }
      for why in breaks(&sql) {
        offending.push(format!("{name} {why}"));
      }
    }
    assert!(
      offending.is_empty(),
      "these would break the replicas still running the release before; expand now and contract a release later, \
       or say why it is safe in a `-- contract:` comment:\n{}",
      offending.join("\n")
    );
  }

  #[test]
  fn the_check_tells_expanding_from_contracting() {
    for safe in [
      "ALTER TABLE runners ADD COLUMN pod text;",
      "ALTER TABLE runners ADD COLUMN seen boolean NOT NULL DEFAULT false;",
      "CREATE TABLE replicas (id uuid PRIMARY KEY, version text NOT NULL);",
      "CREATE INDEX runners_pod ON runners (pod);",
      "DROP TRIGGER IF EXISTS t ON jobs; CREATE TRIGGER t AFTER INSERT ON jobs FOR EACH ROW EXECUTE FUNCTION f();",
      "-- DROP TABLE nothing, in a comment\nSELECT 1;",
    ] {
      assert_eq!(breaks(safe), Vec::<String>::new(), "{safe}");
    }
    for unsafe_sql in [
      "ALTER TABLE runners DROP COLUMN pod;",
      "ALTER TABLE runners RENAME COLUMN pod TO node;",
      "ALTER TABLE runners RENAME TO workers;",
      "ALTER TABLE runners ALTER COLUMN pod TYPE integer USING 0;",
      "ALTER TABLE runners ALTER COLUMN pod SET NOT NULL;",
      "ALTER TABLE runners ADD COLUMN pod text NOT NULL;",
      "DROP TABLE runners;",
    ] {
      assert!(!breaks(unsafe_sql).is_empty(), "{unsafe_sql}");
    }
  }
}
