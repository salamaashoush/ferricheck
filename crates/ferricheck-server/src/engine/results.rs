//! The test as the unit of record. Suite units and browser checks both
//! report ferridriver's `test-finished` events; each becomes one
//! `test_results` row under a stable `tests` identity, read by one
//! implementation whichever kind of run it came from. A suite's attempts
//! are grouped by its suite run; a monitor's by the first run of its retry
//! chain, since each of a check's attempts is a run of its own.

use std::collections::{BTreeMap, HashMap};

use ferricheck_core::protocol::{Artifact, ArtifactKind};
use ferricheck_core::suite::{AttachedArtifact, ListedTest, UnitResults};
use ferricheck_core::visual::VisualRecord;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

/// Steps kept per result; a test past this keeps the first ones.
const MAX_STEPS: usize = 500;

/// The source a browser check's tests are identified within: its script is
/// a one-file suite of its own.
#[must_use]
pub fn check_source(check: Uuid) -> String {
  format!("check:{check}")
}

/// Upserts `tests` under `source` in `project` (and, for a browser check's
/// script, its check) and returns each one's id by stable id.
pub async fn upsert_tests(
  conn: &mut PgConnection,
  org: Uuid,
  project: Uuid,
  source: &str,
  check: Option<Uuid>,
  tests: &[ListedTest],
) -> sqlx::Result<HashMap<String, Uuid>> {
  let rows = sqlx::query!(
    r#"INSERT INTO tests (org_id, project_id, source, stable_id, title_path, file, line, config_project, repeat_index,
                          tags, check_id)
       SELECT $1, $2, $3, t."stableId", t."titlePath", t.file, t.line, coalesce(t.project, ''),
              coalesce(t."repeatEachIndex", 0), coalesce(t.tags, '{}'), $5
       FROM jsonb_to_recordset($4) AS t("stableId" text, "titlePath" text[], file text, line int, project text,
                                        "repeatEachIndex" int, tags text[])
       ON CONFLICT (project_id, source, stable_id) DO UPDATE
         SET title_path = EXCLUDED.title_path, file = EXCLUDED.file, line = EXCLUDED.line, tags = EXCLUDED.tags,
             config_project = EXCLUDED.config_project, seen_at = now()
       RETURNING id, stable_id"#,
    org,
    project,
    source,
    serde_json::to_value(tests).unwrap_or_default(),
    check,
  )
  .fetch_all(&mut *conn)
  .await?;
  Ok(rows.into_iter().map(|row| (row.stable_id, row.id)).collect())
}

/// ferridriver's per-attempt status as the results table spells it.
fn result_status(status: &str) -> Option<&'static str> {
  Some(match status {
    "passed" => "passed",
    "failed" => "failed",
    "timedOut" | "timed_out" | "timedout" => "timed_out",
    "skipped" => "skipped",
    "interrupted" => "interrupted",
    _ => return None,
  })
}

/// One result row taken from a `test-finished` event.
pub struct NewResult {
  test: Uuid,
  attempt: i16,
  is_final: bool,
  status: &'static str,
  duration_ms: i32,
  started_at: Option<chrono::DateTime<chrono::Utc>>,
  error: Option<String>,
  stack: Option<String>,
  steps: Value,
  artifacts: Value,
  worker: Option<i32>,
  visual: Vec<VisualRecord>,
}

impl NewResult {
  #[must_use]
  pub fn visual(&self) -> &[VisualRecord] {
    &self.visual
  }

  /// The artifacts it names, each a JSON object.
  pub fn artifacts_mut(&mut self) -> impl Iterator<Item = &mut Value> {
    self.artifacts.as_array_mut().into_iter().flatten()
  }

  /// The test, when this attempt failed it for good.
  #[must_use]
  pub fn failed_for_good(&self) -> Option<Uuid> {
    (self.is_final && matches!(self.status, "failed" | "timed_out")).then_some(self.test)
  }

  /// The screenshots the attempt compared, as its worker forwarded them.
  #[must_use]
  pub fn with_visual(mut self, visual: &[VisualRecord]) -> Self {
    visual.clone_into(&mut self.visual);
    self
  }
}

/// The result a `test-finished` event's outcome describes, naming the
/// artifacts under `prefix` that were uploaded for it.
#[must_use]
pub fn new_result(test: Uuid, outcome: &Value, artifacts: &[AttachedArtifact], prefix: &str) -> Option<NewResult> {
  let status = result_status(outcome["status"].as_str()?)?;
  let attempt = outcome["attempt"].as_u64().unwrap_or(1).max(1) - 1;
  let max_attempts = outcome["max_attempts"].as_u64().unwrap_or(1).max(1);
  let is_final = matches!(status, "passed" | "skipped") || attempt + 1 >= max_attempts;
  let mut steps = outcome["steps"].as_array().cloned().unwrap_or_default();
  steps.truncate(MAX_STEPS);
  let attachments = outcome["attachments"].as_array();
  let kept: Vec<Value> = artifacts
    .iter()
    .filter(|attached| attached.artifact.key.starts_with(prefix))
    .map(|attached| {
      let mut artifact = attached.artifact.clone();
      let source = attached
        .attachment
        .and_then(|index| attachments.and_then(|list| list.get(index)));
      let name = source.and_then(|a| a["name"].as_str()).unwrap_or_default();
      artifact.kind = Some(attachment_kind(name, &artifact.content_type));
      let mut value = serde_json::to_value(&artifact).unwrap_or_default();
      value["attachment"] = json!(name);
      value
    })
    .collect();
  Some(NewResult {
    test,
    attempt: i16::try_from(attempt).unwrap_or(i16::MAX),
    is_final,
    status,
    duration_ms: outcome["duration_ms"]
      .as_u64()
      .and_then(|ms| i32::try_from(ms).ok())
      .unwrap_or(0),
    started_at: outcome["start_time_ms"]
      .as_i64()
      .filter(|ms| *ms > 0)
      .and_then(chrono::DateTime::from_timestamp_millis),
    error: outcome["error"]["message"].as_str().map(str::to_owned),
    stack: outcome["error"]["stack"].as_str().map(str::to_owned),
    steps: Value::Array(steps),
    artifacts: Value::Array(kept),
    worker: outcome["worker_index"].as_i64().and_then(|n| i32::try_from(n).ok()),
    visual: Vec::new(),
  })
}

/// What an attachment is, from its name and type: ferridriver names traces
/// `trace`, videos `video`, failure screenshots `screenshot-on-failure`.
#[must_use]
pub fn attachment_kind(name: &str, content_type: &str) -> ArtifactKind {
  match (name, content_type) {
    (_, "application/zip") => ArtifactKind::Trace,
    (_, t) if t.starts_with("video/") => ArtifactKind::Video,
    (_, t) if t.starts_with("image/") => ArtifactKind::Screenshot,
    ("error-context", _) | (_, "text/markdown") => ArtifactKind::ErrorContext,
    _ => ArtifactKind::Log,
  }
}

/// What a batch of results belongs to: a suite unit's delivery, or one
/// attempt of a browser check.
pub struct Place {
  pub org: Uuid,
  pub suite_run: Option<Uuid>,
  pub suite_unit: Option<Uuid>,
  pub run: Option<Uuid>,
  pub first_run: Option<Uuid>,
  pub delivery: i16,
  pub runner_id: Option<Uuid>,
  /// Looked up from `runner_id` when not given.
  pub runner_name: Option<String>,
  pub location: Option<Uuid>,
}

/// Inserts `results`, numbered by `seqs`, with the screenshots each
/// compared. One recorded already is left as it is, its screenshots too.
pub async fn insert(
  conn: &mut PgConnection,
  place: &Place,
  results: &[NewResult],
  seqs: &[i64],
  visual: Option<&crate::engine::visual::Context>,
) -> sqlx::Result<()> {
  let started_at: Vec<_> = results.iter().map(|r| r.started_at).collect();
  let errors: Vec<_> = results.iter().map(|r| r.error.clone()).collect();
  let stacks: Vec<_> = results.iter().map(|r| r.stack.clone()).collect();
  let workers: Vec<_> = results.iter().map(|r| r.worker).collect();
  let inserted = sqlx::query!(
    r#"INSERT INTO test_results (org_id, test_id, suite_run_id, suite_unit_id, run_id, first_run_id, seq, delivery,
                                attempt, final, status, duration_ms, started_at, error, error_stack, steps, artifacts,
                                worker_index, runner_id, runner_name, location_id)
       SELECT $1, r.test, $2, $3, $4, $5, r.seq, $6, r.attempt, r.final, r.status, r.duration, r.started, r.error,
              r.stack, r.steps, r.artifacts, r.worker, $7,
              coalesce($8::text, (SELECT name FROM runners WHERE id = $7)), $9
       FROM unnest($10::uuid[], $11::bigint[], $12::smallint[], $13::boolean[], $14::text[], $15::int[],
                   $16::timestamptz[], $17::text[], $18::text[], $19::jsonb[], $20::jsonb[], $21::int[])
            AS r(test, seq, attempt, final, status, duration, started, error, stack, steps, artifacts, worker)
       ON CONFLICT DO NOTHING
       RETURNING id, test_id, attempt"#,
    place.org,
    place.suite_run,
    place.suite_unit,
    place.run,
    place.first_run,
    place.delivery,
    place.runner_id,
    place.runner_name,
    place.location,
    &results.iter().map(|r| r.test).collect::<Vec<_>>(),
    seqs,
    &results.iter().map(|r| r.attempt).collect::<Vec<_>>(),
    &results.iter().map(|r| r.is_final).collect::<Vec<_>>(),
    &results.iter().map(|r| r.status.to_owned()).collect::<Vec<_>>(),
    &results.iter().map(|r| r.duration_ms).collect::<Vec<_>>(),
    started_at.as_slice() as _,
    errors.as_slice() as _,
    stacks.as_slice() as _,
    &results.iter().map(|r| r.steps.clone()).collect::<Vec<_>>(),
    &results.iter().map(|r| r.artifacts.clone()).collect::<Vec<_>>(),
    workers.as_slice() as _,
  )
  .fetch_all(&mut *conn)
  .await?;
  let Some(ctx) = visual else {
    return Ok(());
  };
  let attempts: Vec<crate::engine::visual::Attempt<'_>> = inserted
    .iter()
    .filter_map(|row| {
      let result = results
        .iter()
        .find(|r| r.test == row.test_id && r.attempt == row.attempt && !r.visual.is_empty())?;
      Some(crate::engine::visual::Attempt {
        result: row.id,
        test: row.test_id,
        records: &result.visual,
      })
    })
    .collect();
  crate::engine::visual::record(conn, ctx, &attempts).await?;
  Ok(())
}

/// One attempt of a browser check, as its run records it.
pub struct CheckAttempt<'a> {
  pub org: Uuid,
  pub project: Uuid,
  pub check: Uuid,
  pub run: Uuid,
  pub first_run: Uuid,
  /// The check's own attempt: ferridriver runs each test once per attempt.
  pub attempt: u16,
  pub delivery: u16,
  /// No retry of the check follows this attempt.
  pub is_final: bool,
  pub runner: Option<Uuid>,
  pub location: Uuid,
  /// What the store holds for the run, with expiry: a test names only these.
  pub artifacts: &'a [Artifact],
}

/// Records a browser check attempt's tests and returns how many results it
/// recorded. A finished event for a test the listing does not name is left
/// out.
pub async fn record_check(
  conn: &mut PgConnection,
  attempt: &CheckAttempt<'_>,
  results: &UnitResults,
) -> sqlx::Result<usize> {
  if results.tests.is_empty() {
    return Ok(0);
  }
  let ids = upsert_tests(
    conn,
    attempt.org,
    attempt.project,
    &check_source(attempt.check),
    Some(attempt.check),
    &results.tests,
  )
  .await?;
  let stored: BTreeMap<&str, &Artifact> = attempt.artifacts.iter().map(|a| (a.key.as_str(), a)).collect();
  let mut rows = Vec::new();
  for event in &results.finished {
    let Some(test) = event.stable_id.as_ref().and_then(|id| ids.get(id)) else {
      continue;
    };
    let kept: Vec<AttachedArtifact> = event
      .artifacts
      .iter()
      .filter_map(|attached| {
        stored
          .get(attached.artifact.key.as_str())
          .map(|artifact| AttachedArtifact {
            attachment: attached.attachment,
            artifact: (*artifact).clone(),
          })
      })
      .collect();
    if let Some(mut row) = new_result(*test, &event.event["outcome"], &kept, "").map(|r| r.with_visual(&event.visual)) {
      row.attempt = i16::try_from(attempt.attempt).unwrap_or(i16::MAX);
      row.is_final = attempt.is_final;
      rows.push(row);
    }
  }
  if rows.is_empty() {
    return Ok(0);
  }
  let place = Place {
    org: attempt.org,
    suite_run: None,
    suite_unit: None,
    run: Some(attempt.run),
    first_run: Some(attempt.first_run),
    delivery: i16::try_from(attempt.delivery).unwrap_or(i16::MAX),
    runner_id: attempt.runner,
    runner_name: None,
    location: Some(attempt.location),
  };
  let seqs: Vec<i64> = (1..=i64::try_from(rows.len()).unwrap_or(i64::MAX)).collect();
  let visual = if rows.iter().any(|row| !row.visual.is_empty()) {
    Some(
      crate::engine::visual::Context::for_check(conn, attempt.org, attempt.project, attempt.check, attempt.run).await?,
    )
  } else {
    None
  };
  insert(conn, &place, &rows, &seqs, visual.as_ref()).await?;
  Ok(rows.len())
}

/// How many of `run`'s tests passed after failing in an earlier attempt of
/// its chain: flaky, by the definition suites use, across the check's own
/// retries and the platform's redeliveries alike.
pub async fn flaky_tests(conn: &mut PgConnection, first_run: Uuid, run: Uuid) -> sqlx::Result<i64> {
  sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM test_results c
       WHERE c.run_id = $2 AND c.status = 'passed'
         AND EXISTS (SELECT 1 FROM test_results p
                     WHERE p.first_run_id = $1 AND p.test_id = c.test_id AND p.run_id <> $2
                       AND p.status IN ('failed', 'timed_out'))"#,
    first_run,
    run,
  )
  .fetch_one(&mut *conn)
  .await
}

/// The first run of the retry chain `run` belongs to, following `retry_of`
/// up; `None` when `run` is not found. A check retries a handful of times,
/// so the walk is short and bounded.
pub async fn chain_root<'e, E>(executor: E, run: Uuid) -> sqlx::Result<Option<Uuid>>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  sqlx::query_scalar!(
    r#"WITH RECURSIVE chain AS (
         SELECT id, retry_of, 0 AS depth FROM runs WHERE id = $1
         UNION ALL
         SELECT r.id, r.retry_of, c.depth + 1 FROM runs r JOIN chain c ON r.id = c.retry_of WHERE c.depth < 16
       )
       SELECT id AS "id!" FROM chain ORDER BY depth DESC LIMIT 1"#,
    run,
  )
  .fetch_optional(executor)
  .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_outcome_becomes_a_result_naming_its_own_artifacts() {
    let outcome = json!({ "status": "timedOut", "attempt": 2, "max_attempts": 2, "duration_ms": 900,
      "error": { "message": "boom", "stack": "at x" }, "start_time_ms": 1_792_688_855_023_i64,
      "attachments": [{ "name": "trace", "content_type": "application/zip" }], "worker_index": 0 });
    let artifact = |key: &str| Artifact {
      name: "trace.zip".into(),
      key: key.into(),
      content_type: "application/zip".into(),
      size: 10,
      kind: None,
      expires_at: None,
    };
    let artifacts = [
      AttachedArtifact {
        attachment: Some(0),
        artifact: artifact("orgs/a/job/trace.zip"),
      },
      AttachedArtifact {
        attachment: None,
        artifact: artifact("orgs/b/job/trace.zip"),
      },
    ];
    let result = new_result(Uuid::nil(), &outcome, &artifacts, "orgs/a/").unwrap();
    assert_eq!((result.status, result.attempt, result.is_final), ("timed_out", 1, true));
    assert_eq!(result.error.as_deref(), Some("boom"));
    assert_eq!(result.artifacts.as_array().unwrap().len(), 1);
    assert_eq!(result.artifacts[0]["attachment"], "trace");
    assert_eq!(result.artifacts[0]["kind"], "trace");
    assert!(new_result(Uuid::nil(), &json!({ "status": "unknown" }), &[], "").is_none());
  }
}
