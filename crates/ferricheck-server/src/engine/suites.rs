//! Suite runs on the job queue: a run's tests grouped into units, each unit
//! one `suite` job a worker leases when it has room, results recorded as
//! the worker forwards ferridriver's events, and the run's verdict once
//! every unit has settled.
//!
//! A unit is one delivery of its tests. A worker that is lost, or that
//! fails for reasons of its own, leaves its tests without a final result;
//! those go back to the queue as a new unit with the delivery count raised,
//! so a dead machine never spends a test's own retries.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ferricheck_core::suite::{
  EventAck, EventBatch, ForwardedEvent, ListedTest, SuiteTask, UnitOutcome, UnitTest, exit,
};
use ferricheck_core::text::clip_bytes;
use ferricheck_core::{BrowserName, ErrorCause, SuiteMode};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::engine::results::{self, NewResult, Place, new_result};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{publish_soon, wake_location};
use crate::notify::platform::{PlatformAlert, Subject};
use crate::state::AppState;
use crate::storage::Storage;
use crate::sweep::{Pass, drain};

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

/// As [`plan`], with the tests `first` marks packed into units of their own
/// that come out before the rest, so workers take them first. A serial
/// group goes first when any of its tests does, and stays whole.
#[must_use]
pub fn plan_first(tests: &[(Option<&str>, u64)], first: &[bool], target_ms: u64) -> Vec<Planned> {
  let failed_groups: BTreeSet<&str> = tests
    .iter()
    .zip(first)
    .filter(|(_, first)| **first)
    .filter_map(|((group, _), _)| *group)
    .collect();
  let goes_first = |at: usize| first[at] || tests[at].0.is_some_and(|group| failed_groups.contains(group));
  let (ahead, rest): (Vec<usize>, Vec<usize>) = (0..tests.len()).partition(|at| goes_first(*at));
  let mut units = Vec::new();
  for part in [ahead, rest] {
    let items: Vec<(Option<&str>, u64)> = part.iter().map(|at| tests[*at]).collect();
    for mut unit in plan(&items, target_ms) {
      unit.tests = unit.tests.iter().map(|at| part[*at]).collect();
      units.push(unit);
    }
  }
  units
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
  pub project: Uuid,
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
  // The next ordinal is read from the run's units, so units of one run
  // queued at once (workers failing together) take the run's row first:
  // otherwise both read the same one and the second is refused. Callers
  // already hold the unit's row, and settling takes units then the run,
  // so the order is the same everywhere.
  sqlx::query!("SELECT id FROM suite_runs WHERE id = $1 FOR UPDATE", queue.run)
    .fetch_one(&mut *conn)
    .await?;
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
    "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, suite_unit_id, resource, browser, labels,
                       created_by)
     VALUES ($1, $7, $2, 'suite', 'api', $3, 'browser', $4, $5, $6)",
    queue.org,
    queue.location,
    unit,
    queue.browser,
    &queue.labels,
    queue.created_by,
    queue.project,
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
/// A run started with an exchanged CI token has its secrets and variables
/// released by the claims the token carried, under its trust policy as the
/// policy stands when each unit starts: one since narrowed, switched off or
/// deleted releases nothing, and the unit is not run.
async fn released(conn: &mut PgConnection, run: Uuid, environment: Option<Uuid>, claims: Value) -> anyhow::Result<()> {
  let policy = sqlx::query!(
    r#"SELECT p.name, p.conditions,
            ARRAY(SELECT t.environment_id FROM trust_policy_environments t WHERE t.policy_id = p.id) AS "environment_ids!"
     FROM suite_runs r JOIN trust_policies p ON p.id = r.trust_policy_id AND p.enabled WHERE r.id = $1"#,
    run
  )
  .fetch_optional(&mut *conn)
  .await?
  .ok_or_else(|| anyhow::anyhow!("the trust policy that started this run was deleted or switched off"))?;
  let conditions: Vec<crate::federation::Condition> = serde_json::from_value(policy.conditions)?;
  let Value::Object(claims) = claims else {
    anyhow::bail!("the run's CI claims are unreadable");
  };
  if crate::federation::unmet(&conditions, &claims).is_some() {
    anyhow::bail!(
      "trust policy {} no longer admits the CI job that started this run",
      policy.name
    );
  }
  if environment.is_some_and(|environment| !policy.environment_ids.contains(&environment)) {
    anyhow::bail!("trust policy {} does not release this run's environment", policy.name);
  }
  Ok(())
}

pub async fn task(state: &AppState, unit: Uuid, runner: Option<Uuid>) -> anyhow::Result<(SuiteTask, UnitValues)> {
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT u.suite_run_id, u.delivery, u.tests, u.timeout_ms, u.status, r.mode, r.manifest, r.workdir, r.config,
              r.workers,
              r.retries, r.browser, r.project_id, r.environment_id, r.env_names, r.status AS run_status, r.org_id,
              r.oidc_claims, r.skip_web_server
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
  if let Some(claims) = row.oidc_claims {
    released(&mut tx, row.suite_run_id, row.environment_id, claims).await?;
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
  publish_soon(
    &mut *tx,
    [(
      row.org_id,
      Some(row.project_id),
      EventKind::SuiteUpdated,
      json!({ "suiteRunId": row.suite_run_id, "status": "running" }),
    )],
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
    skip_web_server: row.skip_web_server,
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
      && let Some(result) = new_result(*test, &event.event["outcome"], &event.artifacts, prefix)
    {
      recorded.results.push(result.with_visual(&event.visual));
    }
  }
  recorded
}

/// A suite's videos are kept for the organization's video retention, the
/// heaviest of its files; the rest go with the run.
async fn expire_videos(
  state: &AppState,
  conn: &mut PgConnection,
  org: Uuid,
  results: &mut [NewResult],
) -> sqlx::Result<()> {
  let mut videos: Vec<&mut Value> = results
    .iter_mut()
    .flat_map(NewResult::artifacts_mut)
    .filter(|artifact| artifact["kind"] == "video")
    .collect();
  if videos.is_empty() {
    return Ok(());
  }
  let days = crate::api::data::effective_for(state, &mut *conn, org)
    .await?
    .video_days;
  let expires_at = chrono::Utc::now() + chrono::Days::new(u64::from(days));
  for video in &mut videos {
    video["expiresAt"] = json!(expires_at);
    if let Some(key) = video["key"].as_str() {
      sqlx::query!(
        "INSERT INTO artifact_expiry (key, expires_at) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET expires_at = $2",
        key,
        expires_at,
      )
      .execute(&mut *conn)
      .await?;
    }
  }
  Ok(())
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
  let place = Place {
    org: job.org,
    suite_run: Some(job.run),
    suite_unit: Some(job.unit),
    run: None,
    first_run: None,
    delivery: ran.delivery,
    runner_id: ran.runner_id,
    runner_name: ran.runner_name.clone(),
    location: Some(ran.location),
  };
  let visual = if results.iter().any(|result| !result.visual().is_empty()) {
    Some(crate::engine::visual::Context::for_suite_run(conn, job.org, job.run).await?)
  } else {
    None
  };
  results::insert(conn, &place, results, &numbers, visual.as_ref()).await
}

/// Stops the run once `limit` tests not muted have failed for good, adding
/// those that just did to the ones the run holds.
async fn fail_fast(conn: &mut PgConnection, run: Uuid, limit: i32, failed: &[Uuid]) -> sqlx::Result<bool> {
  let failures = sqlx::query_scalar!(
    r#"UPDATE suite_runs SET failed_tests = ARRAY(SELECT DISTINCT unnest(failed_tests || $2::uuid[]))
       WHERE id = $1
       RETURNING cardinality(ARRAY(SELECT unnest(failed_tests) EXCEPT SELECT unnest(muted))) AS "n!""#,
    run,
    failed,
  )
  .fetch_one(&mut *conn)
  .await?;
  if failures < limit {
    return Ok(false);
  }
  let reason = format!(
    "Stopped after {failures} failing test{}, at its limit of {limit}.",
    if failures == 1 { "" } else { "s" }
  );
  stop(conn, run, None, &reason, Some(Stopper::MaxFailures)).await?;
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
  let mut recorded = record(batch.events, from, &tests, &prefix);
  expire_videos(state, &mut tx, job.org, &mut recorded.results).await?;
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
      let failed: Vec<Uuid> = recorded.results.iter().filter_map(NewResult::failed_for_good).collect();
      stopped = fail_fast(&mut tx, job.run, limit, &failed).await?;
    }
    publish_soon(
      &mut *tx,
      [(
        job.org,
        Some(unit.project_id),
        EventKind::SuiteUpdated,
        json!({ "suiteRunId": job.run, "results": recorded.results.len() }),
      )],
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
  let error = outcome.error.as_deref().map(|text| clip_bytes(text, 4000));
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
  sqlx::query!(
    "UPDATE jobs SET platform_error = EXISTS (SELECT 1 FROM suite_units WHERE id = $2 AND cause = 'platform')
     WHERE id = $1",
    job.job,
    job.unit,
  )
  .execute(&mut *tx)
  .await?;
  settle(&mut tx, job.run).await?;
  tx.commit().await?;
  Ok(())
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
    r#"SELECT u.delivery, u.tests, u.expected_ms, u.timeout_ms, r.id AS run, r.org_id, r.project_id, r.location_id,
              r.browser, r.labels, r.created_by, r.status AS run_status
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
    project: row.project_id,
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

/// Who or what stopped a run before its tests ran out.
#[derive(Debug, Clone, Copy)]
pub enum Stopper<'a> {
  Person(&'a str),
  ApiKey(&'a str),
  /// The CI job running `ferricheck run` was cancelled.
  Ci,
  MaxFailures,
}

impl Stopper<'_> {
  const fn kind(self) -> &'static str {
    match self {
      Self::Person(_) => "person",
      Self::ApiKey(_) => "api_key",
      Self::Ci => "ci",
      Self::MaxFailures => "max_failures",
    }
  }

  fn who(self) -> Option<String> {
    match self {
      Self::Person(name) | Self::ApiKey(name) => Some(name.to_owned()),
      Self::Ci | Self::MaxFailures => None,
    }
  }
}

/// Stops handing out a run's work: units waiting or running are called
/// off, and taking their jobs away tells the workers running them, which
/// stop their ferridriver at once. `status` ends the run there (a cancel);
/// otherwise its verdict waits for the units to settle.
pub async fn stop(
  conn: &mut PgConnection,
  run: Uuid,
  status: Option<&str>,
  reason: &str,
  by: Option<Stopper<'_>>,
) -> sqlx::Result<()> {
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
                           finished_at = CASE WHEN $3::text IS NULL THEN finished_at ELSE now() END,
                           stopped_by = coalesce(stopped_by, $4), stopped_by_name = coalesce(stopped_by_name, $5)
     WHERE id = $1 AND status = 'running'",
    run,
    reason,
    status,
    by.map(Stopper::kind),
    by.and_then(Stopper::who),
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// The run's tests folded over their attempts and deliveries: passed,
/// failed, flaky (a failed attempt, then a pass) and skipped, by each
/// test's latest attempt. A test muted when the run started that failed
/// counts as muted, never failed.
pub struct Counts {
  pub passed: i64,
  pub failed: i64,
  pub flaky: i64,
  pub skipped: i64,
  pub muted: i64,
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
       ),
       run AS (SELECT muted FROM suite_runs WHERE id = $1)
       SELECT count(*) FILTER (WHERE latest = 'passed' AND NOT failed_once) AS "passed!",
              count(*) FILTER (WHERE latest = 'passed' AND failed_once) AS "flaky!",
              count(*) FILTER (WHERE settled AND latest IN ('failed', 'timed_out', 'interrupted')
                                 AND test_id <> ALL(run.muted)) AS "failed!",
              count(*) FILTER (WHERE settled AND latest IN ('failed', 'timed_out', 'interrupted')
                                 AND test_id = ANY(run.muted)) AS "muted!",
              count(*) FILTER (WHERE latest = 'skipped') AS "skipped!"
       FROM tests CROSS JOIN run"#,
    run,
  )
  .fetch_one(executor)
  .await?;
  Ok(Counts {
    passed: row.passed,
    failed: row.failed,
    flaky: row.flaky,
    skipped: row.skipped,
    muted: row.muted,
  })
}

/// Once no unit is waiting or running, the verdict: failed when a test
/// failed or the suite itself could not run, not judged when the platform
/// gave up on some tests, otherwise passed.
async fn settle(conn: &mut PgConnection, run: Uuid) -> sqlx::Result<()> {
  // Locked first, and read in a statement of its own: a statement that
  // waits for the lock still reads with the snapshot it began with, so two
  // units finishing together would each see the other still running and
  // neither would settle the run.
  if sqlx::query_scalar!("SELECT id FROM suite_runs WHERE id = $1 FOR UPDATE", run)
    .fetch_optional(&mut *conn)
    .await?
    .is_none()
  {
    return Ok(());
  }
  let Some(row) = sqlx::query!(
    r#"SELECT r.status, r.org_id, r.project_id, r.reason,
              EXISTS (SELECT 1 FROM suite_units u WHERE u.suite_run_id = r.id AND u.status IN ('queued', 'running'))
                AS "open!",
              (SELECT u.error FROM suite_units u WHERE u.suite_run_id = r.id AND u.status = 'error' AND u.cause = 'check'
               ORDER BY u.ordinal LIMIT 1) AS suite_error,
              (SELECT u.error FROM suite_units u WHERE u.suite_run_id = r.id AND u.status = 'error'
                 AND u.cause = 'platform' ORDER BY u.ordinal LIMIT 1) AS platform_error
       FROM suite_runs r WHERE r.id = $1"#,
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
                           muted_failed = $8, finished_at = now()
     WHERE id = $1",
    run,
    status,
    reason,
    as_count(counts.passed),
    as_count(counts.failed),
    as_count(counts.flaky),
    as_count(counts.skipped),
    as_count(counts.muted),
  )
  .execute(&mut *conn)
  .await?;
  tell(conn, run, status).await?;
  publish_soon(
    &mut *conn,
    [(
      row.org_id,
      Some(row.project_id),
      EventKind::SuiteUpdated,
      json!({ "suiteRunId": run, "status": status }),
    )],
  )
  .await?;
  metrics::counter!("ferricheck_suite_runs_total", "status" => status).increment(1);
  Ok(())
}

pub const FAILED: &str = "suite.failed";
pub const RECOVERED: &str = "suite.recovered";

/// Tells the suite's channels when a run on a branch they watch (its
/// default branch, or every branch when the suite says so) fails after not
/// failing there, or passes after failing. Each branch is compared with
/// its own previous verdict, so a red pull request never reads as main
/// recovering.
async fn tell(conn: &mut PgConnection, run: Uuid, status: &str) -> sqlx::Result<()> {
  if !matches!(status, "passed" | "failed") {
    return Ok(());
  }
  let Some(row) = sqlx::query!(
    r#"SELECT r.org_id, r.suite_id, r.branch AS "branch!", r.commit_sha, r.message, r.failed, s.name,
              p.slug AS project, p.name AS project_name
       FROM suite_runs r JOIN suites s ON s.id = r.suite_id JOIN projects p ON p.id = r.project_id
       WHERE r.id = $1 AND r.branch IS NOT NULL
         AND (s.notify_every_branch OR r.branch = s.default_branch)
         AND EXISTS (SELECT 1 FROM suite_channels c WHERE c.suite_id = s.id)"#,
    run,
  )
  .fetch_optional(&mut *conn)
  .await?
  else {
    return Ok(());
  };
  let previous = sqlx::query_scalar!(
    "SELECT status FROM suite_runs WHERE suite_id = $1 AND branch = $2 AND id < $3 AND status IN ('passed', 'failed')
     ORDER BY id DESC LIMIT 1",
    row.suite_id,
    row.branch,
    run,
  )
  .fetch_optional(&mut *conn)
  .await?;
  let commit = row
    .message
    .clone()
    .or_else(|| row.commit_sha.as_deref().map(|sha| sha.chars().take(7).collect()));
  let about = commit.map_or_default(|commit| format!(" ({commit})"));
  let (event, title) = match (status, previous.as_deref()) {
    ("failed", Some("failed")) | ("passed", None | Some("passed")) => return Ok(()),
    ("failed", _) => (
      FAILED,
      format!(
        "{} failed on {}: {} test{} failed{about}",
        row.name,
        row.branch,
        row.failed,
        if row.failed == 1 { "" } else { "s" }
      ),
    ),
    _ => (RECOVERED, format!("{} passes again on {}{about}", row.name, row.branch)),
  };
  let alert = PlatformAlert {
    subject: Subject::Suite {
      id: row.suite_id,
      run,
      name: row.name,
      project: row.project,
      project_name: row.project_name,
    },
    title,
    severity: "major".to_owned(),
    dedup_key: format!("suite:{}:{}", row.suite_id, row.branch),
  };
  sqlx::query!(
    "INSERT INTO notifications (org_id, channel_id, event, payload)
     SELECT $1, c.channel_id, $2, $3 FROM suite_channels c
     JOIN alert_channels ch ON ch.id = c.channel_id AND ch.enabled AND ch.deleted_at IS NULL
     WHERE c.suite_id = $4",
    row.org_id,
    event,
    sqlx::types::Json(&alert) as _,
    row.suite_id,
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// Suite jobs whose worker stopped renewing the lease, and units no worker
/// started in time. A lost unit's unfinished tests go out again; a unit
/// nobody takes is given up on, which leaves its run not judged. A batch of
/// each at a time, until none is left.
pub async fn reap(state: &AppState) -> anyhow::Result<()> {
  drain(REAP_BATCH, || async { reap_batch(state).await.map(Pass::moved) }).await
}

/// Jobs one transaction of the suite reaper takes, of each kind.
const REAP_BATCH: i64 = 200;

/// Returns the most jobs it took of one kind.
async fn reap_batch(state: &AppState) -> anyhow::Result<i64> {
  let mut tx = state.db.begin().await?;
  let lost = sqlx::query!(
    r#"UPDATE jobs SET status = 'done', lease_until = NULL, platform_error = true
       WHERE id IN (
         SELECT id FROM jobs WHERE kind = 'suite' AND status = 'leased' AND lease_until < now()
         LIMIT $1
         FOR UPDATE SKIP LOCKED
       )
       RETURNING suite_unit_id AS "unit!", (SELECT suite_run_id FROM suite_units u WHERE u.id = suite_unit_id) AS "run!""#,
    REAP_BATCH,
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
         LIMIT $2
         FOR UPDATE SKIP LOCKED
       )
       RETURNING suite_unit_id AS "unit!", (SELECT suite_run_id FROM suite_units u WHERE u.id = suite_unit_id) AS "run!""#,
    QUEUE_LIMIT.as_secs_f64(),
    REAP_BATCH,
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
  Ok(i64::try_from(lost.len().max(waited.len())).unwrap_or(i64::MAX))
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
  use super::{Planned, plan, settle, settle_unit, unit_timeout_ms};

  /// Two units finishing at once, each in its own transaction: the second
  /// waits for the first's lock on the run, and must then see that unit
  /// finished, or the run stays running with nothing left to settle it.
  #[sqlx::test(migrator = "crate::MIGRATOR")]
  async fn units_finishing_together_settle_their_run(pool: sqlx::PgPool) {
    let org = sqlx::query_scalar!("INSERT INTO organizations (slug, name) VALUES ('acme', 'Acme') RETURNING id")
      .fetch_one(&pool)
      .await
      .unwrap();
    let project = sqlx::query_scalar!(
      "INSERT INTO projects (org_id, slug, name) VALUES ($1, 'web', 'Web') RETURNING id",
      org
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let location = sqlx::query_scalar!("INSERT INTO locations (slug, name) VALUES ('office', 'Office') RETURNING id")
      .fetch_one(&pool)
      .await
      .unwrap();
    let suite = sqlx::query_scalar!(
      "INSERT INTO suites (org_id, project_id, source, name) VALUES ($1, $2, 'local', 'default') RETURNING id",
      org,
      project
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let run = sqlx::query_scalar!(
      "INSERT INTO suite_runs (org_id, project_id, location_id, suite_id, mode, manifest, listing, total)
       VALUES ($1, $2, $3, $4, 'test', '', '', 0) RETURNING id",
      org,
      project,
      location,
      suite
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut units = Vec::new();
    for ordinal in 1..=2 {
      units.push(
        sqlx::query_scalar!(
          "INSERT INTO suite_units (suite_run_id, ordinal, tests, expected_ms, timeout_ms, status)
           VALUES ($1, $2, '{}', 0, 60000, 'running') RETURNING id",
          run,
          ordinal
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
      );
    }

    let mut first = pool.begin().await.unwrap();
    settle_unit(&mut first, units[0], "passed", None, None, Some(0))
      .await
      .unwrap();
    settle(&mut first, run).await.unwrap();
    let second = {
      let (pool, unit) = (pool.clone(), units[1]);
      tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        settle_unit(&mut tx, unit, "passed", None, None, Some(0)).await.unwrap();
        settle(&mut tx, run).await.unwrap();
        tx.commit().await.unwrap();
      })
    };
    // The second is waiting on the run's lock by now.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    first.commit().await.unwrap();
    second.await.unwrap();

    let status = sqlx::query_scalar!("SELECT status FROM suite_runs WHERE id = $1", run)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(status, "passed");
  }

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
