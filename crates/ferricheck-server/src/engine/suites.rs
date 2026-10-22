//! Suite runs on the job queue: a run's tests grouped into units, each unit
//! one `suite` job a worker leases when it has room, results recorded as
//! the worker forwards ferridriver's events, and the run's verdict once
//! every unit has settled.
//!
//! A unit is one delivery of its tests. A worker that is lost, or that
//! fails for reasons of its own, leaves its tests without a final result;
//! those go back to the queue as a new unit with the delivery count raised,
//! so a dead machine never spends a test's own retries.

use std::collections::BTreeMap;
use std::time::Duration;

use ferricheck_core::suite::{
  AttachedArtifact, EventAck, EventBatch, ForwardedEvent, ListedTest, SuiteTask, UnitOutcome, UnitTest, exit,
};
use ferricheck_core::{BrowserName, ErrorCause, SuiteMode};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::events::{publish, wake_location};
use crate::state::AppState;
use crate::storage::Storage;

/// Handed out at most this many times before its tests are given up on.
pub const MAX_DELIVERIES: i16 = 3;
/// A test with no history and no history in its file.
const DEFAULT_TEST_MS: u64 = 1000;
/// Units aim at this long by default: long enough that starting
/// ferridriver is noise, short enough that workers share the work.
pub const DEFAULT_UNIT_MS: u64 = 30_000;
/// A large suite gets longer units rather than more of them.
const MAX_UNITS: u64 = 256;
/// A unit no worker starts within this long is given up on, so a pool with
/// no workers fails the run instead of holding CI forever.
const QUEUE_LIMIT: Duration = Duration::from_hours(1);
/// What ferridriver needs beyond its tests' own time: starting, bundling,
/// launching browsers, writing reports.
const UNIT_GRACE_MS: u64 = 2 * 60 * 1000;
const MAX_UNIT_TIMEOUT_MS: u64 = 6 * 60 * 60 * 1000;
/// Steps kept per result; a test past this keeps the first ones.
const MAX_STEPS: usize = 500;

/// One unit of a plan: indices into the listing, and how long it should take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
  pub tests: Vec<usize>,
  pub expected_ms: u64,
}

/// Groups `tests` (each its serial group, if any, and expected duration)
/// into units of about `target_ms`. A serial group stays whole in one unit;
/// everything else is packed longest first into the fullest unit it still
/// fits, so units come out few and near the target. A suite that would need
/// more than 256 units gets longer ones instead. Units come back longest
/// first, each listing its tests in the order they were listed.
#[must_use]
pub fn plan(tests: &[(Option<&str>, u64)], target_ms: u64) -> Vec<Planned> {
  let mut pieces: Vec<Planned> = Vec::new();
  let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
  for (index, (group, ms)) in tests.iter().enumerate() {
    if let Some(&at) = group.and_then(|group| groups.get(group)) {
      pieces[at].tests.push(index);
      pieces[at].expected_ms += ms;
      continue;
    }
    if let Some(group) = group {
      groups.insert(group, pieces.len());
    }
    pieces.push(Planned {
      tests: vec![index],
      expected_ms: *ms,
    });
  }
  let total: u64 = pieces.iter().map(|piece| piece.expected_ms).sum();
  let mut target = target_ms.max(total.div_ceil(MAX_UNITS)).max(1);
  // Longest first, ties in listing order.
  pieces.sort_by(|a, b| b.expected_ms.cmp(&a.expected_ms).then(a.tests[0].cmp(&b.tests[0])));
  loop {
    let units = pack(&pieces, target);
    if units.len() as u64 <= MAX_UNITS {
      return units;
    }
    target += target / 10 + 1;
  }
}

/// Best fit, longest first: each piece goes to the fullest unit it fits.
fn pack(pieces: &[Planned], target: u64) -> Vec<Planned> {
  let mut units: Vec<Planned> = Vec::new();
  for piece in pieces {
    let fits = units
      .iter_mut()
      .filter(|unit| unit.expected_ms + piece.expected_ms <= target)
      .max_by_key(|unit| unit.expected_ms);
    match fits {
      Some(unit) => {
        unit.tests.extend_from_slice(&piece.tests);
        unit.expected_ms += piece.expected_ms;
      },
      None => units.push(piece.clone()),
    }
  }
  for unit in &mut units {
    unit.tests.sort_unstable();
  }
  units.sort_by(|a, b| b.expected_ms.cmp(&a.expected_ms).then(a.tests[0].cmp(&b.tests[0])));
  units
}

/// How long each listed test should take: the median of its recent passes,
/// else the median of the tests in its file that have any, else a second.
pub async fn expected_durations(
  conn: &mut PgConnection,
  project: Uuid,
  source: &str,
  tests: &[ListedTest],
) -> sqlx::Result<Vec<u64>> {
  let ids: Vec<String> = tests.iter().map(|test| test.stable_id.clone()).collect();
  let rows = sqlx::query!(
    r#"SELECT t.stable_id, array_agg(r.duration_ms) AS "durations!"
       FROM tests t
       CROSS JOIN LATERAL (
         SELECT duration_ms FROM test_results r
         WHERE r.test_id = t.id AND r.status = 'passed'
         ORDER BY r.id DESC LIMIT 20
       ) r
       WHERE t.project_id = $1 AND t.source = $2 AND t.stable_id = ANY($3)
       GROUP BY t.stable_id"#,
    project,
    source,
    &ids,
  )
  .fetch_all(&mut *conn)
  .await?;
  let known: BTreeMap<String, u64> = rows
    .into_iter()
    .filter_map(|row| {
      let durations: Vec<u64> = row
        .durations
        .into_iter()
        .filter_map(|ms| u64::try_from(ms).ok())
        .collect();
      median(durations).map(|ms| (row.stable_id, ms))
    })
    .collect();
  let mut by_file: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
  for test in tests {
    if let Some(ms) = known.get(&test.stable_id) {
      by_file.entry(test.file.as_str()).or_default().push(*ms);
    }
  }
  let file_median: BTreeMap<&str, u64> = by_file
    .into_iter()
    .filter_map(|(file, values)| median(values).map(|ms| (file, ms)))
    .collect();
  Ok(
    tests
      .iter()
      .map(|test| {
        known
          .get(&test.stable_id)
          .or_else(|| file_median.get(test.file.as_str()))
          .copied()
          .unwrap_or(DEFAULT_TEST_MS)
      })
      .collect(),
  )
}

fn median(mut values: Vec<u64>) -> Option<u64> {
  values.sort_unstable();
  values.get(values.len() / 2).copied()
}

/// How long ferridriver may take over a unit: each test's timeout for each
/// attempt it may make, shared among the unit's workers, plus startup.
#[must_use]
pub fn unit_timeout_ms(tests: &[&ListedTest], retries: Option<u32>, workers: u16) -> u64 {
  let budget: u64 = tests
    .iter()
    .map(|test| {
      let timeout = if test.timeout == 0 { 30_000 } else { test.timeout };
      timeout.saturating_mul(u64::from(retries.unwrap_or(test.retries)) + 1)
    })
    .sum();
  (budget / u64::from(workers.max(1)) + UNIT_GRACE_MS).min(MAX_UNIT_TIMEOUT_MS)
}

/// What a new unit's job needs from its run.
pub struct RunQueue {
  pub run: Uuid,
  pub org: Uuid,
  pub location: Uuid,
  pub browser: String,
  pub labels: Vec<String>,
  pub created_by: Option<Uuid>,
}

/// Inserts a unit and the job that hands it out. Units of one run queued
/// together are inserted longest first, so their jobs' ids, which break
/// ties in the claim's ordering, hand the longest out first.
pub async fn enqueue_unit(
  conn: &mut PgConnection,
  queue: &RunQueue,
  tests: &[Uuid],
  expected_ms: u64,
  timeout_ms: u64,
  delivery: i16,
  replaces: Option<Uuid>,
) -> sqlx::Result<Uuid> {
  let unit = sqlx::query_scalar!(
    "INSERT INTO suite_units (suite_run_id, ordinal, tests, expected_ms, timeout_ms, delivery, replaces)
     VALUES ($1, (SELECT coalesce(max(ordinal), 0) + 1 FROM suite_units WHERE suite_run_id = $1), $2, $3, $4, $5, $6)
     RETURNING id",
    queue.run,
    tests,
    i32::try_from(expected_ms).unwrap_or(i32::MAX),
    i32::try_from(timeout_ms).unwrap_or(i32::MAX),
    delivery,
    replaces,
  )
  .fetch_one(&mut *conn)
  .await?;
  sqlx::query!(
    "INSERT INTO jobs (org_id, location_id, kind, trigger, suite_unit_id, resource, browser, labels, created_by)
     VALUES ($1, $2, 'suite', 'api', $3, 'browser', $4, $5, $6)",
    queue.org,
    queue.location,
    unit,
    queue.browser,
    &queue.labels,
    queue.created_by,
  )
  .execute(&mut *conn)
  .await?;
  Ok(unit)
}

/// Where a unit's secrets and variables come from: the names its run asked
/// for, resolved at its project and environment.
pub struct UnitValues {
  pub project: Uuid,
  pub environment: Option<Uuid>,
  pub names: Vec<String>,
}

/// What the worker that acknowledged `unit` runs, marking the unit started.
/// A unit of a run that stopped in between is not run.
pub async fn task(state: &AppState, unit: Uuid, runner: Option<Uuid>) -> anyhow::Result<(SuiteTask, UnitValues)> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT u.suite_run_id, u.delivery, u.tests, u.timeout_ms, u.status, r.mode, r.manifest, r.workdir, r.config,
              r.workers,
              r.retries, r.browser, r.project_id, r.environment_id, r.env_names, r.status AS run_status, r.org_id
       FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id
       WHERE u.id = $1 FOR UPDATE OF u"#,
    unit,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| anyhow::anyhow!("the unit no longer exists"))?;
  if row.run_status != "running" || !matches!(row.status.as_str(), "queued" | "running") {
    anyhow::bail!("the suite run has stopped");
  }
  let tests = sqlx::query!(
    r#"SELECT t.stable_id, t.config_project, t.file, t.title_path, t.repeat_index
       FROM unnest($1::uuid[]) WITH ORDINALITY AS u(id, n) JOIN tests t ON t.id = u.id
       ORDER BY u.n"#,
    &row.tests,
  )
  .fetch_all(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE suite_units SET status = 'running', started_at = coalesce(started_at, now()), runner_id = $2,
                            runner_name = (SELECT name FROM runners WHERE id = $2)
     WHERE id = $1",
    unit,
    runner,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE suite_runs SET started_at = coalesce(started_at, now()) WHERE id = $1",
    row.suite_run_id,
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    row.org_id,
    "suite.updated",
    json!({ "suiteRunId": row.suite_run_id, "projectId": row.project_id, "status": "running" }),
  )
  .await?;
  tx.commit().await?;
  let task = SuiteTask {
    run_id: row.suite_run_id,
    unit_id: unit,
    delivery: u16::try_from(row.delivery).unwrap_or(1),
    mode: row.mode.parse::<SuiteMode>()?,
    manifest: row.manifest,
    workdir: row.workdir,
    config: row.config,
    tests: tests
      .into_iter()
      .map(|test| UnitTest {
        stable_id: test.stable_id,
        project: test.config_project,
        file: test.file,
        title_path: test.title_path,
        repeat_each_index: u32::try_from(test.repeat_index).unwrap_or(0),
      })
      .collect(),
    workers: u16::try_from(row.workers).unwrap_or(1),
    retries: row.retries.and_then(|n| u32::try_from(n).ok()),
    browser: row.browser.parse::<BrowserName>()?,
    timeout_ms: u64::try_from(row.timeout_ms).unwrap_or(0),
  };
  Ok((
    task,
    UnitValues {
      project: row.project_id,
      environment: row.environment_id,
      names: row.env_names,
    },
  ))
}

/// A suite job as the routes that act on it see it.
#[derive(Debug, Clone, Copy)]
pub struct UnitJob {
  pub job: Uuid,
  pub org: Uuid,
  pub unit: Uuid,
  pub run: Uuid,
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
struct NewResult {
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
}

fn new_result(
  test: Uuid,
  outcome: &Value,
  artifacts: &[AttachedArtifact],
  prefix: &str,
  attachments_kind: impl Fn(&str, &str) -> ferricheck_core::protocol::ArtifactKind,
) -> Option<NewResult> {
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
      let source = attachments.and_then(|list| list.get(attached.attachment));
      let name = source.and_then(|a| a["name"].as_str()).unwrap_or_default();
      artifact.kind = Some(attachments_kind(name, &artifact.content_type));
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
      .and_then(chrono::DateTime::from_timestamp_millis),
    error: outcome["error"]["message"].as_str().map(str::to_owned),
    stack: outcome["error"]["stack"].as_str().map(str::to_owned),
    steps: Value::Array(steps),
    artifacts: Value::Array(kept),
    worker: outcome["worker_index"].as_i64().and_then(|n| i32::try_from(n).ok()),
  })
}

/// What an attachment is, from its name and type: ferridriver names traces
/// `trace`, videos `video`, failure screenshots `screenshot-on-failure`.
#[must_use]
pub fn attachment_kind(name: &str, content_type: &str) -> ferricheck_core::protocol::ArtifactKind {
  use ferricheck_core::protocol::ArtifactKind;
  match (name, content_type) {
    (_, "application/zip") => ArtifactKind::Trace,
    (_, t) if t.starts_with("video/") => ArtifactKind::Video,
    (_, t) if t.starts_with("image/") => ArtifactKind::Screenshot,
    ("error-context", _) | (_, "text/markdown") => ArtifactKind::ErrorContext,
    _ => ArtifactKind::Log,
  }
}

/// A batch's events past what was recorded, ready to store.
struct Recorded {
  /// The last event taken.
  seq: u64,
  seqs: Vec<i64>,
  lines: Vec<String>,
  results: Vec<NewResult>,
}

/// Takes events in order from just after `from`: every line but steps' for
/// the merged report, every finished test of the unit as a result. One
/// already recorded is skipped; at a gap the rest wait for the worker to
/// resend them.
fn record(events: Vec<ForwardedEvent>, from: u64, tests: &BTreeMap<String, Uuid>, prefix: &str) -> Recorded {
  let mut recorded = Recorded {
    seq: from,
    seqs: Vec::new(),
    lines: Vec::new(),
    results: Vec::new(),
  };
  for event in events {
    if event.seq <= recorded.seq {
      continue;
    }
    if event.seq != recorded.seq + 1 {
      break;
    }
    recorded.seq = event.seq;
    let kind = event.event["kind"].as_str().unwrap_or_default();
    if !kind.starts_with("step-") {
      recorded.seqs.push(i64::try_from(event.seq).unwrap_or(i64::MAX));
      recorded.lines.push(event.event.to_string());
    }
    if kind == "test-finished"
      && let Some(test) = event.stable_id.as_ref().and_then(|id| tests.get(id))
      && let Some(result) = new_result(
        *test,
        &event.event["outcome"],
        &event.artifacts,
        prefix,
        attachment_kind,
      )
    {
      recorded.results.push(result);
    }
  }
  recorded
}

/// Who ran a unit, as its results record it.
struct Ran {
  delivery: i16,
  runner_id: Option<Uuid>,
  runner_name: Option<String>,
  location: Uuid,
}

async fn insert_results(conn: &mut PgConnection, job: UnitJob, ran: &Ran, results: &[NewResult]) -> sqlx::Result<()> {
  // Taken under the run's row lock, held to commit, so results become
  // visible in the order of their numbers and a reader paging by number
  // never skips one.
  let last = sqlx::query_scalar!(
    "UPDATE suite_runs SET results_seq = results_seq + $2 WHERE id = $1 RETURNING results_seq",
    job.run,
    i64::try_from(results.len()).unwrap_or(i64::MAX),
  )
  .fetch_one(&mut *conn)
  .await?;
  let first = last - i64::try_from(results.len()).unwrap_or(0) + 1;
  let numbers: Vec<i64> = (first..=last).collect();
  sqlx::query!(
    r#"INSERT INTO test_results (org_id, test_id, suite_run_id, suite_unit_id, seq, delivery, attempt, final, status,
                                duration_ms, started_at, error, error_stack, steps, artifacts, worker_index,
                                runner_id, runner_name, location_id)
       SELECT $1, r.test, $2, $3, r.seq, $4, r.attempt, r.final, r.status, r.duration, r.started, r.error, r.stack,
              r.steps, r.artifacts, r.worker, $5, $6, $7
       FROM unnest($8::uuid[], $9::bigint[], $10::smallint[], $11::boolean[], $12::text[], $13::int[],
                   $14::timestamptz[], $15::text[], $16::text[], $17::jsonb[], $18::jsonb[], $19::int[])
            AS r(test, seq, attempt, final, status, duration, started, error, stack, steps, artifacts, worker)
       ON CONFLICT (suite_unit_id, test_id, attempt) DO NOTHING"#,
    job.org,
    job.run,
    job.unit,
    ran.delivery,
    ran.runner_id,
    ran.runner_name,
    ran.location,
    &results.iter().map(|r| r.test).collect::<Vec<_>>(),
    &numbers,
    &results.iter().map(|r| r.attempt).collect::<Vec<_>>(),
    &results.iter().map(|r| r.is_final).collect::<Vec<_>>(),
    &results.iter().map(|r| r.status.to_owned()).collect::<Vec<_>>(),
    &results.iter().map(|r| r.duration_ms).collect::<Vec<_>>(),
    &results.iter().map(|r| r.started_at).collect::<Vec<_>>() as &[Option<chrono::DateTime<chrono::Utc>>],
    &results.iter().map(|r| r.error.clone()).collect::<Vec<_>>() as &[Option<String>],
    &results.iter().map(|r| r.stack.clone()).collect::<Vec<_>>() as &[Option<String>],
    &results.iter().map(|r| r.steps.clone()).collect::<Vec<_>>(),
    &results.iter().map(|r| r.artifacts.clone()).collect::<Vec<_>>(),
    &results.iter().map(|r| r.worker).collect::<Vec<_>>() as &[Option<i32>],
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// Stops the run once `limit` tests have failed for good.
async fn fail_fast(conn: &mut PgConnection, run: Uuid, limit: i32) -> sqlx::Result<bool> {
  let failures = sqlx::query_scalar!(
    r#"SELECT count(DISTINCT test_id) AS "n!" FROM test_results
       WHERE suite_run_id = $1 AND final AND status IN ('failed', 'timed_out')"#,
    run,
  )
  .fetch_one(&mut *conn)
  .await?;
  if failures < i64::from(limit) {
    return Ok(false);
  }
  let reason = format!(
    "Stopped after {failures} failing test{}, at its limit of {limit}.",
    if failures == 1 { "" } else { "s" }
  );
  stop(conn, run, None, &reason).await?;
  Ok(true)
}

/// Records a batch of a unit's events: every line kept for the merged
/// report, every finished test as a result. Events arrive numbered; one
/// already recorded is skipped, so a worker resending after a lost answer
/// changes nothing. The answer says how far the unit's events are recorded,
/// and whether the run has stopped handing out work.
pub async fn ingest(state: &AppState, job: UnitJob, mut batch: EventBatch) -> ApiResult<EventAck> {
  batch.events.sort_by_key(|event| event.seq);
  let mut tx = state.db.begin().await?;
  let unit = sqlx::query!(
    r#"SELECT u.events_seq, u.delivery, u.tests, u.runner_id, u.runner_name, r.max_failures, r.status AS run_status,
              r.location_id, r.project_id
       FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id
       WHERE u.id = $1 FOR UPDATE OF u"#,
    job.unit,
  )
  .fetch_one(&mut *tx)
  .await?;
  let tests: BTreeMap<String, Uuid> = sqlx::query!("SELECT id, stable_id FROM tests WHERE id = ANY($1)", &unit.tests)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.stable_id, row.id))
    .collect();
  let prefix = Storage::suite_artifact_key(job.org, job.run, job.job, "");
  let from = u64::try_from(unit.events_seq).unwrap_or(0);
  let recorded = record(batch.events, from, &tests, &prefix);
  if !recorded.lines.is_empty() {
    sqlx::query!(
      "INSERT INTO suite_unit_events (suite_unit_id, seq, line) SELECT $1, * FROM unnest($2::bigint[], $3::text[])
       ON CONFLICT DO NOTHING",
      job.unit,
      &recorded.seqs,
      &recorded.lines,
    )
    .execute(&mut *tx)
    .await?;
  }
  if !recorded.results.is_empty() {
    let ran = Ran {
      delivery: unit.delivery,
      runner_id: unit.runner_id,
      runner_name: unit.runner_name,
      location: unit.location_id,
    };
    insert_results(&mut tx, job, &ran, &recorded.results).await?;
  }
  sqlx::query!(
    "UPDATE suite_units SET events_seq = $2 WHERE id = $1",
    job.unit,
    i64::try_from(recorded.seq).unwrap_or(i64::MAX),
  )
  .execute(&mut *tx)
  .await?;
  let mut stopped = unit.run_status != "running";
  if !recorded.results.is_empty() && !stopped {
    if let Some(limit) = unit.max_failures {
      stopped = fail_fast(&mut tx, job.run, limit).await?;
    }
    publish(
      &mut *tx,
      job.org,
      "suite.updated",
      json!({ "suiteRunId": job.run, "projectId": unit.project_id, "results": recorded.results.len() }),
    )
    .await?;
  }
  settle(&mut tx, job.run).await?;
  tx.commit().await?;
  Ok(EventAck {
    seq: recorded.seq,
    stopped,
  })
}

/// Records how a unit ended, once all its events are in: a normal end
/// settles it; a failure of the worker's own sends its unfinished tests out
/// again as a new unit.
pub async fn finish(state: &AppState, job: UnitJob, outcome: &UnitOutcome) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  let unit = sqlx::query!(
    "SELECT events_seq, status FROM suite_units WHERE id = $1 FOR UPDATE",
    job.unit
  )
  .fetch_one(&mut *tx)
  .await?;
  if u64::try_from(unit.events_seq).unwrap_or(0) < outcome.seq {
    return Err(ApiError::Conflict(format!(
      "events up to {} are recorded, not {}; send the rest first",
      unit.events_seq, outcome.seq
    )));
  }
  sqlx::query!(
    "UPDATE jobs SET status = 'done', lease_until = NULL WHERE id = $1",
    job.job
  )
  .execute(&mut *tx)
  .await?;
  let error = outcome.error.as_deref().map(|text| truncate(text, 4000));
  let platform = outcome.cause == Some(ErrorCause::Platform)
    || matches!(outcome.exit_code, None | Some(exit::INTERRUPTED | exit::INFRASTRUCTURE));
  let suite_fault = outcome.cause == Some(ErrorCause::Check) || outcome.exit_code == Some(exit::USAGE);
  if unit.status == "running" {
    if suite_fault {
      settle_unit(
        &mut tx,
        job.unit,
        "error",
        Some("check"),
        error.as_deref(),
        outcome.exit_code,
      )
      .await?;
    } else if platform {
      redeliver(
        &mut tx,
        job.unit,
        error.as_deref().unwrap_or("ferridriver did not finish"),
        outcome.exit_code,
      )
      .await?;
    } else {
      let unfinished = unfinished(&mut tx, job.unit).await?;
      if unfinished.is_empty() {
        let failed = sqlx::query_scalar!(
          r#"SELECT EXISTS (SELECT 1 FROM test_results WHERE suite_unit_id = $1 AND final
                            AND status IN ('failed', 'timed_out', 'interrupted')) AS "e!""#,
          job.unit,
        )
        .fetch_one(&mut *tx)
        .await?;
        let status = if failed { "failed" } else { "passed" };
        settle_unit(&mut tx, job.unit, status, None, None, outcome.exit_code).await?;
      } else {
        let reason = format!(
          "ferridriver exited without results for {} of its tests",
          unfinished.len()
        );
        redeliver(&mut tx, job.unit, &reason, outcome.exit_code).await?;
      }
    }
  }
  settle(&mut tx, job.run).await?;
  tx.commit().await?;
  Ok(())
}

fn truncate(text: &str, max: usize) -> String {
  if text.len() <= max {
    return text.to_owned();
  }
  let mut end = max;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  format!("{}…", &text[..end])
}

async fn settle_unit(
  conn: &mut PgConnection,
  unit: Uuid,
  status: &str,
  cause: Option<&str>,
  error: Option<&str>,
  exit_code: Option<i32>,
) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE suite_units SET status = $2, cause = $3, error = $4, exit_code = $5, finished_at = now() WHERE id = $1",
    unit,
    status,
    cause,
    error,
    exit_code,
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// The unit's tests with no final result in it.
async fn unfinished(conn: &mut PgConnection, unit: Uuid) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"SELECT t AS "t!" FROM suite_units u, unnest(u.tests) WITH ORDINALITY AS x(t, n)
       WHERE u.id = $1 AND NOT EXISTS (
         SELECT 1 FROM test_results r WHERE r.suite_unit_id = u.id AND r.test_id = x.t AND r.final)
       ORDER BY x.n"#,
    unit,
  )
  .fetch_all(&mut *conn)
  .await
}

/// The platform failed the unit: it is settled as lost, and its tests
/// without a final result go out again as a new unit, unless they have
/// been handed out too often already.
async fn redeliver(conn: &mut PgConnection, unit: Uuid, reason: &str, exit_code: Option<i32>) -> sqlx::Result<()> {
  let row = sqlx::query!(
    r#"SELECT u.delivery, u.tests, u.expected_ms, u.timeout_ms, r.id AS run, r.org_id, r.location_id, r.browser,
              r.labels, r.created_by, r.status AS run_status
       FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id WHERE u.id = $1"#,
    unit,
  )
  .fetch_one(&mut *conn)
  .await?;
  let left = unfinished(conn, unit).await?;
  if row.run_status != "running" {
    return settle_unit(conn, unit, "cancelled", None, Some(reason), exit_code).await;
  }
  if left.is_empty() {
    return settle_unit(conn, unit, "lost", Some("platform"), Some(reason), exit_code).await;
  }
  if row.delivery >= MAX_DELIVERIES {
    let given_up = format!(
      "{reason}. Its tests were handed out {} times, so they were given up on.",
      row.delivery
    );
    return settle_unit(conn, unit, "error", Some("platform"), Some(&given_up), exit_code).await;
  }
  settle_unit(conn, unit, "lost", Some("platform"), Some(reason), exit_code).await?;
  let share = |ms: i32| {
    let all = u64::try_from(row.tests.len()).unwrap_or(1).max(1);
    u64::try_from(ms).unwrap_or(0) * left.len() as u64 / all
  };
  let queue = RunQueue {
    run: row.run,
    org: row.org_id,
    location: row.location_id,
    browser: row.browser,
    labels: row.labels,
    created_by: row.created_by,
  };
  enqueue_unit(
    conn,
    &queue,
    &left,
    share(row.expected_ms),
    u64::try_from(row.timeout_ms).unwrap_or(0),
    row.delivery + 1,
    Some(unit),
  )
  .await?;
  wake_location(&mut *conn, row.location_id).await?;
  Ok(())
}

/// Stops handing out a run's work: units waiting or running are called
/// off, and taking their jobs away tells the workers running them, which
/// stop their ferridriver at once. `status` ends the run there (a cancel);
/// otherwise its verdict waits for the units to settle.
pub async fn stop(conn: &mut PgConnection, run: Uuid, status: Option<&str>, reason: &str) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE suite_units SET status = 'cancelled', finished_at = now()
     WHERE suite_run_id = $1 AND status IN ('queued', 'running')",
    run
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE jobs SET status = 'cancelled', lease_until = NULL
     WHERE suite_unit_id IN (SELECT id FROM suite_units WHERE suite_run_id = $1)
       AND status IN ('queued', 'offered', 'leased')",
    run
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE suite_runs SET reason = coalesce(reason, $2),
                           status = coalesce($3, status),
                           finished_at = CASE WHEN $3::text IS NULL THEN finished_at ELSE now() END
     WHERE id = $1 AND status = 'running'",
    run,
    reason,
    status,
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// The run's tests folded over their attempts and deliveries: passed,
/// failed, flaky (a failed attempt, then a pass) and skipped, by each
/// test's latest attempt.
pub struct Counts {
  pub passed: i64,
  pub failed: i64,
  pub flaky: i64,
  pub skipped: i64,
}

pub async fn counts<'e, E>(executor: E, run: Uuid) -> sqlx::Result<Counts>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let row = sqlx::query!(
    r#"WITH tests AS (
         SELECT test_id,
                bool_or(status IN ('failed', 'timed_out')) AS failed_once,
                (array_agg(status ORDER BY delivery DESC, attempt DESC))[1] AS latest,
                bool_or(final) AS settled
         FROM test_results WHERE suite_run_id = $1 GROUP BY test_id
       )
       SELECT count(*) FILTER (WHERE latest = 'passed' AND NOT failed_once) AS "passed!",
              count(*) FILTER (WHERE latest = 'passed' AND failed_once) AS "flaky!",
              count(*) FILTER (WHERE settled AND latest IN ('failed', 'timed_out', 'interrupted')) AS "failed!",
              count(*) FILTER (WHERE latest = 'skipped') AS "skipped!"
       FROM tests"#,
    run,
  )
  .fetch_one(executor)
  .await?;
  Ok(Counts {
    passed: row.passed,
    failed: row.failed,
    flaky: row.flaky,
    skipped: row.skipped,
  })
}

/// Once no unit is waiting or running, the verdict: failed when a test
/// failed or the suite itself could not run, not judged when the platform
/// gave up on some tests, otherwise passed.
async fn settle(conn: &mut PgConnection, run: Uuid) -> sqlx::Result<()> {
  let Some(row) = sqlx::query!(
    r#"SELECT r.status, r.org_id, r.project_id, r.reason,
              EXISTS (SELECT 1 FROM suite_units u WHERE u.suite_run_id = r.id AND u.status IN ('queued', 'running'))
                AS "open!",
              (SELECT u.error FROM suite_units u WHERE u.suite_run_id = r.id AND u.status = 'error' AND u.cause = 'check'
               ORDER BY u.ordinal LIMIT 1) AS suite_error,
              (SELECT u.error FROM suite_units u WHERE u.suite_run_id = r.id AND u.status = 'error'
                 AND u.cause = 'platform' ORDER BY u.ordinal LIMIT 1) AS platform_error
       FROM suite_runs r WHERE r.id = $1 FOR UPDATE OF r"#,
    run,
  )
  .fetch_optional(&mut *conn)
  .await?
  else {
    return Ok(());
  };
  if row.status != "running" || row.open {
    return Ok(());
  }
  let counts = counts(&mut *conn, run).await?;
  let (status, reason) = if counts.failed > 0 {
    ("failed", row.reason)
  } else if let Some(error) = row.suite_error {
    ("failed", Some(format!("The suite could not run: {error}")))
  } else if let Some(error) = row.platform_error {
    ("not_judged", Some(error))
  } else if row.reason.is_some() {
    // Stopped early with nothing failing: a limit reached by tests that
    // later passed elsewhere. Nothing ran to the end, so nothing is judged.
    ("not_judged", row.reason)
  } else {
    ("passed", None)
  };
  let as_count = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
  sqlx::query!(
    "UPDATE suite_runs SET status = $2, reason = $3, passed = $4, failed = $5, flaky = $6, skipped = $7,
                           finished_at = now()
     WHERE id = $1",
    run,
    status,
    reason,
    as_count(counts.passed),
    as_count(counts.failed),
    as_count(counts.flaky),
    as_count(counts.skipped),
  )
  .execute(&mut *conn)
  .await?;
  publish(
    &mut *conn,
    row.org_id,
    "suite.updated",
    json!({ "suiteRunId": run, "projectId": row.project_id, "status": status }),
  )
  .await?;
  metrics::counter!("ferricheck_suite_runs_total", "status" => status).increment(1);
  Ok(())
}

/// Suite jobs whose worker stopped renewing the lease, and units no worker
/// started in time. A lost unit's unfinished tests go out again; a unit
/// nobody takes is given up on, which leaves its run not judged.
pub async fn reap(state: &AppState) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let lost = sqlx::query!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL
       WHERE id IN (
         SELECT id FROM jobs WHERE kind = 'suite' AND status = 'leased' AND lease_until < now()
         FOR UPDATE SKIP LOCKED
       )
       RETURNING suite_unit_id AS "unit!", (SELECT suite_run_id FROM suite_units u WHERE u.id = suite_unit_id) AS "run!""#,
  )
  .fetch_all(&mut *tx)
  .await?;
  for job in &lost {
    redeliver(
      &mut tx,
      job.unit,
      "The worker stopped responding while running these tests",
      None,
    )
    .await?;
    settle(&mut tx, job.run).await?;
  }
  let waited = sqlx::query!(
    r#"UPDATE jobs SET status = 'cancelled'
       WHERE id IN (
         SELECT id FROM jobs WHERE kind = 'suite' AND status = 'queued'
           AND scheduled_at < now() - make_interval(secs => $1)
         FOR UPDATE SKIP LOCKED
       )
       RETURNING suite_unit_id AS "unit!", (SELECT suite_run_id FROM suite_units u WHERE u.id = suite_unit_id) AS "run!""#,
    QUEUE_LIMIT.as_secs_f64(),
  )
  .fetch_all(&mut *tx)
  .await?;
  for job in &waited {
    let reason = "No worker in the pool started these tests within an hour. Check that it has workers that run suites.";
    settle_unit(&mut tx, job.unit, "error", Some("platform"), Some(reason), None).await?;
    settle(&mut tx, job.run).await?;
  }
  tx.commit().await?;
  if !lost.is_empty() {
    metrics::counter!("ferricheck_suite_units_lost_total").increment(lost.len() as u64);
  }
  Ok(())
}

/// Units whose jobs could not be run at all (no worker can, or the job
/// could not be prepared), each with why: given up on, so the run is not
/// judged rather than left waiting.
pub async fn give_up(state: &AppState, units: &[(Uuid, String)]) -> anyhow::Result<()> {
  if units.is_empty() {
    return Ok(());
  }
  let mut tx = state.db.begin().await?;
  for (unit, reason) in units {
    let run = sqlx::query_scalar!(
      "UPDATE suite_units SET status = 'error', cause = 'platform', error = $2, finished_at = now()
       WHERE id = $1 AND status IN ('queued', 'running') RETURNING suite_run_id",
      unit,
      reason,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(run) = run {
      settle(&mut tx, run).await?;
    }
  }
  tx.commit().await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::{Planned, plan, unit_timeout_ms};

  fn units(planned: &[Planned]) -> Vec<Vec<usize>> {
    planned.iter().map(|unit| unit.tests.clone()).collect()
  }

  #[test]
  fn serial_groups_stay_whole() {
    let tests = [
      (None, 1000),
      (Some("a.spec.ts > serial"), 400),
      (None, 1000),
      (Some("a.spec.ts > serial"), 400),
    ];
    let planned = plan(&tests, 1);
    assert_eq!(units(&planned), [vec![0], vec![2], vec![1, 3]]);
    assert_eq!(planned[2].expected_ms, 800);
  }

  #[test]
  fn units_come_out_longest_first_and_even() {
    let tests: Vec<(Option<&str>, u64)> = [9, 1, 5, 4, 3, 2, 6].into_iter().map(|s| (None, s * 1000)).collect();
    let planned = plan(&tests, 10_000);
    let loads: Vec<u64> = planned.iter().map(|unit| unit.expected_ms).collect();
    assert_eq!(loads.iter().sum::<u64>(), 30_000);
    assert!(loads.windows(2).all(|pair| pair[0] >= pair[1]), "{loads:?}");
    assert!(loads.iter().all(|load| *load <= 10_000), "{loads:?}");
    assert_eq!(planned.len(), 3, "{planned:?}");
    for unit in &planned {
      assert!(
        unit.tests.windows(2).all(|pair| pair[0] < pair[1]),
        "listing order kept"
      );
    }
  }

  #[test]
  fn a_group_longer_than_the_target_is_its_own_unit() {
    let tests = [(Some("g"), 40_000), (Some("g"), 40_000), (None, 1000), (None, 1000)];
    let planned = plan(&tests, 30_000);
    assert_eq!(units(&planned), [vec![0, 1], vec![2, 3]]);
  }

  #[test]
  fn huge_suites_get_longer_units_not_more() {
    let tests: Vec<(Option<&str>, u64)> = (0..10_000).map(|_| (None, 1000)).collect();
    let planned = plan(&tests, 1000);
    assert!(planned.len() <= 256, "{}", planned.len());
    assert_eq!(planned.iter().map(|unit| unit.tests.len()).sum::<usize>(), 10_000);
  }

  #[test]
  fn timeouts_cover_every_attempt() {
    let test = ferricheck_core::suite::ListedTest {
      stable_id: "x".into(),
      project: String::new(),
      file: "a.spec.ts".into(),
      line: None,
      column: None,
      title_path: vec!["a.spec.ts".into(), "x".into()],
      tags: Vec::new(),
      annotations: Vec::new(),
      retries: 1,
      timeout: 10_000,
      group_key: None,
      repeat_each_index: 0,
    };
    assert_eq!(unit_timeout_ms(&[&test, &test], None, 1), 40_000 + 120_000);
    assert_eq!(unit_timeout_ms(&[&test, &test], Some(0), 2), 10_000 + 120_000);
  }
}
