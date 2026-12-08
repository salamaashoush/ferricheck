//! A suite's tests across its runs: each one's history, flake rate and
//! duration, and its mute. A browser check's tests read the same way, each
//! of its retry chains one run.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::ratio;
use super::runs::{ResultArtifact, artifacts_of};
use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::Page;
use crate::auth::ProjectAccess;
use crate::engine::results;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub(super) fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(suite_tests))
    .routes(routes!(suite_clusters))
    .routes(routes!(mute_tests_bulk))
    .routes(routes!(get_test))
    .routes(routes!(mute_test, unmute_test))
    .routes(routes!(check_tests))
}

/// Failure classification attached to a test in a suite run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriageCategory {
  ProductBug,
  AutomationBug,
  Environment,
  Flaky,
  ToInvestigate,
}

impl TriageCategory {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::ProductBug => "product_bug",
      Self::AutomationBug => "automation_bug",
      Self::Environment => "environment",
      Self::Flaky => "flaky",
      Self::ToInvestigate => "to_investigate",
    }
  }

  #[must_use]
  pub fn from_db(value: &str) -> Option<Self> {
    match value {
      "product_bug" => Some(Self::ProductBug),
      "automation_bug" => Some(Self::AutomationBug),
      "environment" => Some(Self::Environment),
      "flaky" => Some(Self::Flaky),
      "to_investigate" => Some(Self::ToInvestigate),
      _ => None,
    }
  }
}

/// Failure triage recorded for a test in a specific suite run.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestTriage {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub category: Option<TriageCategory>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub issue_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub note: Option<String>,
  /// The person or API key that last updated this triage.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub updated_by: Option<String>,
  pub updated_at: DateTime<Utc>,
}

/// Counts of failed, flaky, and muted tests in a suite run by triage category.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TriageSummary {
  pub product_bug: usize,
  pub automation_bug: usize,
  pub environment: usize,
  pub flaky: usize,
  pub to_investigate: usize,
  pub untriaged: usize,
}

impl TriageSummary {
  /// Summarizes triage categories across all failed, flaky, and muted tests of a run.
  #[must_use]
  pub fn from_tests(tests: &[SuiteTest]) -> Self {
    let mut summary = Self::default();
    for test in tests {
      if !matches!(test.outcome.as_str(), "failed" | "flaky" | "muted") {
        continue;
      }
      match test.triage.as_ref().and_then(|triage| triage.category) {
        Some(TriageCategory::ProductBug) => summary.product_bug += 1,
        Some(TriageCategory::AutomationBug) => summary.automation_bug += 1,
        Some(TriageCategory::Environment) => summary.environment += 1,
        Some(TriageCategory::Flaky) => summary.flaky += 1,
        Some(TriageCategory::ToInvestigate) => summary.to_investigate += 1,
        None => summary.untriaged += 1,
      }
    }
    summary
  }
}

/// One attempt of a test, in a suite run or in a monitor's retry chain.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteAttempt {
  pub result_id: Uuid,
  /// The suite unit's ordinal; absent for a browser check's attempt.
  pub unit: Option<i32>,
  /// The browser check run this attempt was recorded with, whose artifact
  /// route serves its files; absent in a suite run.
  pub run_id: Option<Uuid>,
  /// Where it ran: a suite's pool, or the check's location.
  pub location_id: Option<Uuid>,
  pub delivery: i16,
  /// 0 for the first try, then each retry: ferridriver's in a suite, the
  /// check's own for a browser check.
  pub attempt: i16,
  pub status: String,
  pub duration_ms: i32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub started_at: Option<DateTime<Utc>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub worker_index: Option<i32>,
  pub error: Option<String>,
  pub artifacts: Vec<ResultArtifact>,
  pub runner: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteTest {
  pub test_id: Uuid,
  pub stable_id: String,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  pub tags: Vec<String>,
  /// ferridriver's project (browser configuration); empty without any.
  pub config_project: String,
  /// `passed`, `failed`, `flaky` (failed, then passed on a retry),
  /// `skipped`, `muted` (failed while muted, which fails nothing), or
  /// `pending` while it has no final result.
  pub outcome: String,
  /// The latest attempt's.
  pub duration_ms: Option<i32>,
  pub error: Option<String>,
  pub attempts: Vec<SuiteAttempt>,
  /// Muted when the run started.
  pub muted: bool,
  /// How it ended in the run's baseline: `passed`, `failed` or `absent`;
  /// none without a baseline.
  pub on_baseline: Option<String>,
  /// Failure triage recorded for this test in the suite run, if any.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub triage: Option<TestTriage>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TestsQuery {
  /// Only these outcomes, comma-separated (`failed,flaky`).
  pub outcome: Option<String>,
}

/// How a test ended in a run, from its attempts in order: the one
/// definition of flaky, for suites and monitors alike.
fn outcome(attempts: &[SuiteAttempt], finals: &[bool]) -> &'static str {
  let Some(latest) = attempts.last() else {
    return "pending";
  };
  let failed_once = attempts
    .iter()
    .any(|a| matches!(a.status.as_str(), "failed" | "timed_out"));
  match latest.status.as_str() {
    "passed" if failed_once => "flaky",
    "passed" => "passed",
    "skipped" => "skipped",
    _ if finals.last().copied().unwrap_or(false) => "failed",
    _ => "pending",
  }
}

/// A test's identity as a run lists it.
pub(crate) struct ListedRow {
  pub id: Uuid,
  pub stable_id: String,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  pub tags: Vec<String>,
  pub config_project: String,
}

/// One attempt of one test, and whether a retry follows it.
pub(crate) struct AttemptRow {
  pub test_id: Uuid,
  pub r#final: bool,
  pub attempt: SuiteAttempt,
}

/// Every test with its attempts, given in order, folded into how it ended;
/// only the outcomes `wanted` when given.
pub(crate) fn fold_tests(
  tests: Vec<ListedRow>,
  attempts: Vec<AttemptRow>,
  wanted: Option<&BTreeSet<&str>>,
) -> Vec<SuiteTest> {
  let mut by_test: HashMap<Uuid, (Vec<SuiteAttempt>, Vec<bool>)> = HashMap::new();
  for row in attempts {
    let entry = by_test.entry(row.test_id).or_default();
    entry.1.push(row.r#final);
    entry.0.push(row.attempt);
  }
  let mut out = Vec::with_capacity(tests.len());
  for test in tests {
    let (attempts, finals) = by_test.remove(&test.id).unwrap_or_default();
    let outcome = outcome(&attempts, &finals);
    if wanted.is_some_and(|wanted| !wanted.contains(outcome)) {
      continue;
    }
    out.push(SuiteTest {
      test_id: test.id,
      stable_id: test.stable_id,
      title_path: test.title_path,
      file: test.file,
      line: test.line,
      tags: test.tags,
      config_project: test.config_project,
      outcome: outcome.to_owned(),
      duration_ms: attempts.last().map(|a| a.duration_ms),
      error: attempts.iter().rev().find_map(|a| a.error.clone()),
      attempts,
      muted: false,
      on_baseline: None,
      triage: None,
    });
  }
  out
}

#[derive(sqlx::FromRow)]
struct ChainAttemptRow {
  id: Uuid,
  test_id: Uuid,
  run_id: Uuid,
  location_id: Option<Uuid>,
  delivery: i16,
  attempt: i16,
  #[sqlx(rename = "final")]
  is_final: bool,
  status: String,
  duration_ms: i32,
  started_at: Option<DateTime<Utc>>,
  worker_index: Option<i32>,
  error: Option<String>,
  artifacts: serde_json::Value,
  runner_name: Option<String>,
}

/// Every test of a browser check run, with its attempts across the run's
/// retry chain: each of a check's attempts is a run of its own.
pub(crate) async fn chain_tests(state: &AppState, run: Uuid) -> ApiResult<Vec<SuiteTest>> {
  let first = results::chain_root(&state.db, run).await?.unwrap_or(run);
  let tests = sqlx::query_as!(
    ListedRow,
    r#"SELECT t.id, t.stable_id, t.title_path, t.file, t.line, t.tags, t.config_project
       FROM tests t
       WHERE t.id IN (SELECT test_id FROM test_results WHERE first_run_id = $1)
       ORDER BY t.file, t.line NULLS LAST, t.title_path"#,
    first,
  )
  .fetch_all(&state.db)
  .await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let attempts = sqlx::query_as::<_, ChainAttemptRow>(
    "SELECT r.id, r.test_id, r.run_id, r.location_id, r.delivery, r.attempt, r.final, r.status,
            r.duration_ms, r.started_at, r.worker_index, r.error, r.artifacts, r.runner_name
     FROM test_results r
     WHERE r.first_run_id = $1 ORDER BY r.attempt, r.delivery, r.run_id, r.seq",
  )
  .bind(first)
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| AttemptRow {
    test_id: row.test_id,
    r#final: row.is_final,
    attempt: SuiteAttempt {
      result_id: row.id,
      unit: None,
      run_id: Some(row.run_id),
      location_id: row.location_id,
      delivery: row.delivery,
      attempt: row.attempt,
      status: row.status,
      duration_ms: row.duration_ms,
      started_at: row.started_at,
      worker_index: row.worker_index,
      error: row.error,
      artifacts: artifacts_of(row.artifacts),
      runner: row.runner_name,
    },
  })
  .collect();
  Ok(fold_tests(tests, attempts, None))
}
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestStats {
  /// Runs in the window below.
  pub runs: usize,
  pub passed: usize,
  pub failed: usize,
  pub flaky: usize,
  /// Flaky runs over runs with a verdict for the test.
  pub flake_rate: f64,
  /// Failed runs over runs with a verdict for the test.
  pub fail_rate: f64,
  /// Times it went from passing to failing or back between consecutive
  /// runs.
  pub transitions: usize,
  /// Median of the passing attempts.
  pub median_ms: Option<i32>,
  pub p95_ms: Option<i32>,
  pub last_failed_at: Option<DateTime<Utc>>,
}

/// Why a test cannot fail a run for now, and who said so.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestMute {
  pub reason: String,
  pub until: DateTime<Utc>,
  /// The person or API key that muted it.
  pub by: Option<String>,
  pub created_at: DateTime<Utc>,
}

/// How a test went in one run: a suite run, or a browser check's retry
/// chain, linked by its last attempt's run.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestRun {
  /// The suite run, for a suite's test.
  pub suite_run_id: Option<Uuid>,
  /// The last attempt's run, for a browser check's test.
  pub run_id: Option<Uuid>,
  /// Where a browser check's last attempt ran.
  pub location_id: Option<Uuid>,
  /// The suite run's verdict, or the last attempt run's status.
  pub run_status: String,
  pub branch: Option<String>,
  pub commit: Option<String>,
  pub created_at: DateTime<Utc>,
  pub outcome: String,
  pub duration_ms: Option<i32>,
  pub attempts: usize,
  pub error: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestDetail {
  pub id: Uuid,
  pub project_id: Uuid,
  pub source: String,
  pub stable_id: String,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  pub tags: Vec<String>,
  pub config_project: String,
  /// The browser check whose script holds the test; absent for a suite's.
  pub check_id: Option<Uuid>,
  pub check_name: Option<String>,
  /// The suite whose test it is; absent for a browser check's.
  pub suite_id: Option<Uuid>,
  pub suite_name: Option<String>,
  /// The branch the history and stats are read on, when one was asked
  /// for or the suite has a default.
  pub branch: Option<String>,
  pub mute: Option<TestMute>,
  pub stats: TestStats,
  /// The test's recent runs, newest first.
  pub history: Vec<TestRun>,
}

const HISTORY_RUNS: usize = 50;

/// One attempt as a test's history reads it.
struct HistoryRow {
  /// The suite run, or a monitor's first run of the chain.
  group: Uuid,
  run: Uuid,
  location: Option<Uuid>,
  created_at: DateTime<Utc>,
  delivery: i16,
  attempt: i16,
  r#final: bool,
  status: String,
  duration_ms: i32,
  error: Option<String>,
}

/// Each run's attempts, newest run first, attempts in order, folded into how
/// the test went in it; `fill` adds what the kind of run knows about itself.
fn history_of(
  rows: Vec<HistoryRow>,
  mut fill: impl FnMut(&mut TestRun, &HistoryRow),
) -> Vec<(TestRun, Vec<SuiteAttempt>)> {
  let mut runs: BTreeMap<std::cmp::Reverse<Uuid>, (TestRun, Vec<SuiteAttempt>, Vec<bool>)> = BTreeMap::new();
  for row in rows {
    let entry = runs.entry(std::cmp::Reverse(row.group)).or_insert_with(|| {
      (
        TestRun {
          suite_run_id: None,
          run_id: None,
          location_id: None,
          run_status: String::new(),
          branch: None,
          commit: None,
          created_at: row.created_at,
          outcome: String::new(),
          duration_ms: None,
          attempts: 0,
          error: None,
        },
        Vec::new(),
        Vec::new(),
      )
    });
    fill(&mut entry.0, &row);
    entry.2.push(row.r#final);
    entry.1.push(SuiteAttempt {
      result_id: Uuid::nil(),
      unit: None,
      run_id: None,
      location_id: row.location,
      delivery: row.delivery,
      attempt: row.attempt,
      status: row.status,
      duration_ms: row.duration_ms,
      started_at: None,
      worker_index: None,
      error: row.error,
      artifacts: Vec::new(),
      runner: None,
    });
  }
  runs
    .into_values()
    .map(|(mut run, attempts, finals)| {
      outcome(&attempts, &finals).clone_into(&mut run.outcome);
      run.duration_ms = attempts.last().map(|a| a.duration_ms);
      run.attempts = attempts.len();
      run.error = attempts.iter().rev().find_map(|a| a.error.clone());
      (run, attempts)
    })
    .collect()
}

/// How often a test passed, failed and flaked over `history`, and how long
/// its passing attempts took.
fn stats_of(history: &[(TestRun, Vec<SuiteAttempt>)]) -> TestStats {
  let count = |outcome: &str| history.iter().filter(|(run, _)| run.outcome == outcome).count();
  let (passed, failed, flaky) = (count("passed"), count("failed"), count("flaky"));
  let judged = passed + failed + flaky;
  let mut passing: Vec<i32> = history
    .iter()
    .flat_map(|(_, attempts)| attempts.iter())
    .filter(|a| a.status == "passed")
    .map(|a| a.duration_ms)
    .collect();
  passing.sort_unstable();
  let ratio = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
  // History is newest first; a flaky run passed.
  let judged_runs: Vec<bool> = history
    .iter()
    .rev()
    .filter(|(run, _)| matches!(run.outcome.as_str(), "passed" | "failed" | "flaky"))
    .map(|(run, _)| run.outcome == "failed")
    .collect();
  let transitions = judged_runs.windows(2).filter(|pair| pair[0] != pair[1]).count();
  let p95 = (!passing.is_empty()).then(|| passing[(passing.len() * 95 / 100).min(passing.len() - 1)]);
  TestStats {
    runs: history.len(),
    passed,
    failed,
    flaky,
    flake_rate: if judged == 0 { 0.0 } else { ratio(flaky) / ratio(judged) },
    fail_rate: if judged == 0 {
      0.0
    } else {
      ratio(failed) / ratio(judged)
    },
    transitions,
    median_ms: passing.get(passing.len() / 2).copied(),
    p95_ms: p95,
    last_failed_at: history
      .iter()
      .find(|(run, _)| run.outcome == "failed")
      .map(|(run, _)| run.created_at),
  }
}

/// A suite test's attempts in its latest runs.
async fn suite_history(
  state: &AppState,
  test: Uuid,
  branch: Option<&str>,
) -> ApiResult<Vec<(TestRun, Vec<SuiteAttempt>)>> {
  let rows = sqlx::query!(
    r#"SELECT r.suite_run_id AS "run!", s.status AS run_status, s.branch, s.commit_sha, s.created_at, r.location_id,
              r.delivery, r.attempt, r.final, r.status, r.duration_ms, r.error
       FROM test_results r JOIN suite_runs s ON s.id = r.suite_run_id
       WHERE r.test_id = $1 AND r.suite_run_id IN (
         SELECT DISTINCT tr.suite_run_id FROM test_results tr JOIN suite_runs sr ON sr.id = tr.suite_run_id
         WHERE tr.test_id = $1 AND ($3::text IS NULL OR sr.branch = $3)
         ORDER BY tr.suite_run_id DESC LIMIT $2)
       ORDER BY r.suite_run_id DESC, r.delivery, r.attempt"#,
    test,
    i64::try_from(HISTORY_RUNS).unwrap_or(50),
    branch,
  )
  .fetch_all(&state.db)
  .await?;
  let mut about: HashMap<Uuid, (String, Option<String>, Option<String>)> = HashMap::new();
  let rows = rows
    .into_iter()
    .map(|row| {
      about
        .entry(row.run)
        .or_insert_with(|| (row.run_status, row.branch, row.commit_sha));
      HistoryRow {
        group: row.run,
        run: row.run,
        location: row.location_id,
        created_at: row.created_at,
        delivery: row.delivery,
        attempt: row.attempt,
        r#final: row.r#final,
        status: row.status,
        duration_ms: row.duration_ms,
        error: row.error,
      }
    })
    .collect();
  Ok(history_of(rows, |run, row| {
    run.suite_run_id = Some(row.run);
    if let Some((status, branch, commit)) = about.get(&row.run) {
      run.run_status.clone_from(status);
      run.branch.clone_from(branch);
      run.commit.clone_from(commit);
    }
  }))
}

/// A browser check test's attempts in its latest retry chains, each linked
/// by its last attempt's run.
async fn monitor_history(state: &AppState, test: Uuid) -> ApiResult<Vec<(TestRun, Vec<SuiteAttempt>)>> {
  let rows: Vec<HistoryRow> = sqlx::query!(
    r#"SELECT r.first_run_id AS "chain!", r.run_id AS "run!", r.location_id, r.created_at, r.delivery, r.attempt,
              r.final, r.status, r.duration_ms, r.error
       FROM test_results r
       WHERE r.test_id = $1 AND r.first_run_id IN (
         SELECT DISTINCT first_run_id FROM test_results WHERE test_id = $1 AND first_run_id IS NOT NULL
         ORDER BY first_run_id DESC LIMIT $2)
       ORDER BY r.first_run_id DESC, r.attempt, r.delivery"#,
    test,
    i64::try_from(HISTORY_RUNS).unwrap_or(50),
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| HistoryRow {
    group: row.chain,
    run: row.run,
    location: row.location_id,
    created_at: row.created_at,
    delivery: row.delivery,
    attempt: row.attempt,
    r#final: row.r#final,
    status: row.status,
    duration_ms: row.duration_ms,
    error: row.error,
  })
  .collect();
  let last: Vec<Uuid> = rows.iter().map(|row| row.run).collect();
  let statuses: HashMap<Uuid, String> = sqlx::query!("SELECT id, status FROM runs WHERE id = ANY($1)", &last)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.id, row.status))
    .collect();
  Ok(history_of(rows, |run, row| {
    run.run_id = Some(row.run);
    run.location_id = row.location;
    run.run_status = statuses.get(&row.run).cloned().unwrap_or_default();
  }))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct TestQuery {
  /// The branch to read a suite test's history on: its suite's default
  /// branch when absent, every branch when empty.
  pub branch: Option<String>,
}

/// Get a test's history.
///
/// A test's history across runs: how each ended, how long it took, and how
/// often it was flaky. A browser check's tests read the same way, each of
/// its retry chains one run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tests/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), TestQuery),
  responses((status = 200, body = TestDetail)))]
async fn get_test(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<TestQuery>,
) -> ApiResult<Json<TestDetail>> {
  let (_, _, id) = path;
  let test = sqlx::query!(
    r#"SELECT t.id, t.project_id, t.source, t.stable_id, t.title_path, t.file, t.line, t.tags, t.config_project,
              t.check_id, (SELECT c.name FROM checks c WHERE c.id = t.check_id) AS "check_name?",
              s.id AS "suite_id?", s.name AS "suite_name?", s.default_branch,
              m.reason AS "mute_reason?", m.until AS "mute_until?", m.by_name, m.created_at AS "muted_at?"
       FROM tests t
       LEFT JOIN suites s ON s.project_id = t.project_id AND s.source = t.source AND t.check_id IS NULL
       LEFT JOIN test_mutes m ON m.test_id = t.id AND m.until > now()
       WHERE t.id = $1 AND t.project_id = $2"#,
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("test"))?;
  let branch = match query.branch {
    Some(branch) => Some(branch).filter(|branch| !branch.is_empty()),
    None => test.default_branch,
  };
  let runs = if test.check_id.is_some() {
    monitor_history(&state, id).await?
  } else {
    suite_history(&state, id, branch.as_deref()).await?
  };
  Ok(Json(TestDetail {
    id: test.id,
    project_id: test.project_id,
    source: test.source,
    stable_id: test.stable_id,
    title_path: test.title_path,
    file: test.file,
    line: test.line,
    tags: test.tags,
    config_project: test.config_project,
    check_id: test.check_id,
    check_name: test.check_name,
    suite_id: test.suite_id,
    suite_name: test.suite_name,
    branch: branch.filter(|_| test.check_id.is_none()),
    mute: mute_of(test.mute_reason, test.mute_until, test.by_name, test.muted_at),
    stats: stats_of(&runs),
    history: runs.into_iter().map(|(run, _)| run).collect(),
  }))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteTestsQuery {
  /// `flaky` (flaky or changing between passing and failing, most first),
  /// `failing` (failed at least once, most first), `slowest`, or `all` by
  /// file; `flaky` by default.
  pub view: Option<String>,
  /// The branch to read: the suite's default branch when absent, every
  /// branch when empty.
  pub branch: Option<String>,
  /// How many days back, 1 to 90; 30 by default.
  pub days: Option<u32>,
  /// At most this many tests, up to 500; 200 by default.
  pub limit: Option<i64>,
}

/// A test of a suite over a window of its runs.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteTestStat {
  pub test_id: Uuid,
  pub stable_id: String,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  /// Runs with a verdict for the test.
  pub runs: i64,
  pub failed: i64,
  pub flaky: i64,
  pub fail_rate: f64,
  pub flake_rate: f64,
  /// Times it went from passing to failing or back between consecutive
  /// runs.
  pub transitions: i64,
  pub p50_ms: Option<i64>,
  pub p95_ms: Option<i64>,
  pub last_failed_at: Option<DateTime<Utc>>,
  pub mute: Option<TestMute>,
  /// The last 12 settled attempt statuses for this test, oldest first.
  #[serde(default)]
  pub recent_outcomes: Vec<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteTests {
  /// The branch read; none for every branch.
  pub branch: Option<String>,
  pub days: u32,
  pub items: Vec<SuiteTestStat>,
}

/// A test's numbers as [`suite_tests`] reads them.
struct StatRow {
  id: Uuid,
  stable_id: String,
  title_path: Vec<String>,
  file: String,
  line: Option<i32>,
  runs: i64,
  failed: i64,
  flaky: i64,
  transitions: i64,
  p50_ms: Option<i64>,
  p95_ms: Option<i64>,
  last_failed_at: Option<DateTime<Utc>>,
  mute_reason: Option<String>,
  mute_until: Option<DateTime<Utc>>,
  by_name: Option<String>,
  muted_at: Option<DateTime<Utc>>,
}

fn mute_of(
  reason: Option<String>,
  until: Option<DateTime<Utc>>,
  by: Option<String>,
  at: Option<DateTime<Utc>>,
) -> Option<TestMute> {
  Some(TestMute {
    reason: reason?,
    until: until?,
    by,
    created_at: at?,
  })
}

impl From<StatRow> for SuiteTestStat {
  fn from(row: StatRow) -> Self {
    let rate = |n: i64| if row.runs == 0 { 0.0 } else { ratio(n) / ratio(row.runs) };
    Self {
      test_id: row.id,
      stable_id: row.stable_id,
      title_path: row.title_path,
      file: row.file,
      line: row.line,
      fail_rate: rate(row.failed),
      flake_rate: rate(row.flaky),
      runs: row.runs,
      failed: row.failed,
      flaky: row.flaky,
      transitions: row.transitions,
      p50_ms: row.p50_ms,
      p95_ms: row.p95_ms,
      last_failed_at: row.last_failed_at,
      mute: mute_of(row.mute_reason, row.mute_until, row.by_name, row.muted_at),
      recent_outcomes: Vec::new(),
    }
  }
}

#[derive(sqlx::FromRow)]
struct RecentOutcomeRow {
  test_id: Uuid,
  status: String,
}

async fn recent_outcomes_for(
  state: &AppState,
  suite_id: Uuid,
  test_ids: &[Uuid],
  branch: Option<&str>,
) -> ApiResult<HashMap<Uuid, Vec<String>>> {
  if test_ids.is_empty() {
    return Ok(HashMap::new());
  }
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let recent_rows = sqlx::query_as::<_, RecentOutcomeRow>(
    "SELECT test_id, status
     FROM (
       SELECT tr.test_id,
              tr.status,
              row_number() OVER (
                PARTITION BY tr.test_id
                ORDER BY tr.suite_run_id DESC, tr.delivery DESC, tr.attempt DESC, tr.seq DESC
              ) AS rn
       FROM test_results tr
       JOIN suite_runs r ON r.id = tr.suite_run_id
       WHERE r.suite_id = $1
         AND tr.test_id = ANY($2)
         AND tr.final
         AND ($3::text IS NULL OR r.branch = $3)
     ) ranked
     WHERE rn <= 12
     ORDER BY test_id, rn DESC",
  )
  .bind(suite_id)
  .bind(test_ids)
  .bind(branch)
  .fetch_all(&state.db)
  .await?;
  let mut by_test: HashMap<Uuid, Vec<String>> = HashMap::new();
  for row in recent_rows {
    by_test.entry(row.test_id).or_default().push(row.status);
  }
  Ok(by_test)
}

/// List a suite's tests.
///
/// A suite's tests over its recent runs on a branch: the flaky, the
/// failing, or the slowest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SuiteTestsQuery),
  responses((status = 200, body = SuiteTests)))]
async fn suite_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SuiteTestsQuery>,
) -> ApiResult<Json<SuiteTests>> {
  let (_, _, id) = path;
  let suite = sqlx::query!(
    "SELECT default_branch FROM suites WHERE id = $1 AND project_id = $2",
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("suite"))?;
  let view = query.view.as_deref().unwrap_or("flaky");
  if !matches!(view, "flaky" | "failing" | "slowest" | "all") {
    return Err(ApiError::invalid("view", "view is flaky, failing, slowest or all"));
  }
  let branch = match query.branch {
    Some(branch) => Some(branch).filter(|branch| !branch.is_empty()),
    None => suite.default_branch,
  };
  let days = query.days.unwrap_or(30).clamp(1, 90);
  let rows = sqlx::query_as!(
    StatRow,
    r#"WITH per AS (
         SELECT tr.test_id, r.id AS run_id, r.created_at,
                bool_or(tr.status IN ('failed', 'timed_out')) AS failed_once,
                (array_agg(tr.status ORDER BY tr.delivery DESC, tr.attempt DESC))[1] AS latest,
                bool_or(tr.final) AS settled,
                max(tr.duration_ms) FILTER (WHERE tr.status = 'passed') AS pass_ms
         FROM test_results tr JOIN suite_runs r ON r.id = tr.suite_run_id
         WHERE r.suite_id = $1 AND r.created_at > now() - make_interval(days => $2)
           AND ($3::text IS NULL OR r.branch = $3)
         GROUP BY tr.test_id, r.id, r.created_at
       ),
       judged AS (
         SELECT test_id, run_id, created_at, pass_ms,
                CASE WHEN latest = 'passed' AND failed_once THEN 'flaky' WHEN latest = 'passed' THEN 'passed'
                     ELSE 'failed' END AS outcome
         FROM per WHERE latest = 'passed' OR (settled AND latest IN ('failed', 'timed_out', 'interrupted'))
       ),
       ordered AS (
         SELECT *, lag(outcome) OVER (PARTITION BY test_id ORDER BY run_id) AS before FROM judged
       )
       SELECT t.id, t.stable_id, t.title_path, t.file, t.line,
              count(*) AS "runs!", count(*) FILTER (WHERE o.outcome = 'failed') AS "failed!",
              count(*) FILTER (WHERE o.outcome = 'flaky') AS "flaky!",
              count(*) FILTER (WHERE o.before IS NOT NULL AND (o.before = 'failed') <> (o.outcome = 'failed'))
                AS "transitions!",
              (percentile_cont(0.5) WITHIN GROUP (ORDER BY o.pass_ms))::bigint AS p50_ms,
              (percentile_cont(0.95) WITHIN GROUP (ORDER BY o.pass_ms))::bigint AS p95_ms,
              max(o.created_at) FILTER (WHERE o.outcome = 'failed') AS last_failed_at,
              m.reason AS "mute_reason?", m.until AS "mute_until?", m.by_name, m.created_at AS "muted_at?"
       FROM ordered o JOIN tests t ON t.id = o.test_id
       LEFT JOIN test_mutes m ON m.test_id = t.id AND m.until > now()
       GROUP BY t.id, m.test_id
       HAVING $4 IN ('slowest', 'all')
           OR ($4 = 'flaky' AND (count(*) FILTER (WHERE o.outcome = 'flaky') > 0
                                 OR count(*) FILTER (WHERE o.before IS NOT NULL
                                                       AND (o.before = 'failed') <> (o.outcome = 'failed')) > 0))
           OR ($4 = 'failing' AND count(*) FILTER (WHERE o.outcome = 'failed') > 0)
       ORDER BY
         CASE WHEN $4 = 'flaky' THEN count(*) FILTER (WHERE o.outcome = 'flaky')
                                     + count(*) FILTER (WHERE o.before IS NOT NULL
                                                          AND (o.before = 'failed') <> (o.outcome = 'failed'))
              WHEN $4 = 'failing' THEN count(*) FILTER (WHERE o.outcome = 'failed')
              WHEN $4 = 'slowest' THEN (percentile_cont(0.5) WITHIN GROUP (ORDER BY o.pass_ms))::bigint
         END DESC NULLS LAST,
         t.file, t.line NULLS LAST, t.title_path
       LIMIT $5"#,
    id,
    i32::try_from(days).unwrap_or(30),
    branch,
    view,
    query.limit.unwrap_or(200).clamp(1, 500),
  )
  .fetch_all(&state.db)
  .await?;
  let mut items: Vec<SuiteTestStat> = rows.into_iter().map(SuiteTestStat::from).collect();
  let test_ids: Vec<Uuid> = items.iter().map(|item| item.test_id).collect();
  let mut recent = recent_outcomes_for(&state, id, &test_ids, branch.as_deref()).await?;
  for item in &mut items {
    if let Some(outcomes) = recent.remove(&item.test_id) {
      item.recent_outcomes = outcomes;
    }
  }
  Ok(Json(SuiteTests { branch, days, items }))
}

const DEFAULT_CLUSTER_DAYS: u32 = 14;
const MAX_CLUSTER_DAYS: u32 = 90;
const MAX_CLUSTER_SAMPLE_ERROR_CHARS: usize = 500;

fn clamp_cluster_days(days: Option<u32>) -> u32 {
  days.unwrap_or(DEFAULT_CLUSTER_DAYS).clamp(1, MAX_CLUSTER_DAYS)
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteClustersQuery {
  /// How many days back to aggregate, 1 to 90; 14 by default.
  pub days: Option<u32>,
  /// Only runs on this branch; every branch when omitted or empty.
  pub branch: Option<String>,
}

/// Cross-run cluster of test failures sharing a normalized error fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FailureCluster {
  pub fingerprint: String,
  pub sample_error: String,
  pub occurrences: i64,
  pub affected_tests: i64,
  pub last_seen_at: DateTime<Utc>,
  pub first_seen_at: DateTime<Utc>,
  pub triage_category: Option<TriageCategory>,
  pub issue_url: Option<String>,
}

/// Aggregated failure clusters for a suite over a lookback window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteClusters {
  pub clusters: Vec<FailureCluster>,
}

#[derive(Debug, sqlx::FromRow)]
struct ClusterRow {
  fingerprint: String,
  sample_error: String,
  occurrences: i64,
  affected_tests: i64,
  last_seen_at: DateTime<Utc>,
  first_seen_at: DateTime<Utc>,
  triage_category: Option<String>,
  issue_url: Option<String>,
}

fn shape_clusters(rows: Vec<ClusterRow>) -> SuiteClusters {
  let clusters = rows
    .into_iter()
    .map(|row| {
      let trimmed = row.sample_error.trim();
      let sample_error = if trimmed.chars().count() <= MAX_CLUSTER_SAMPLE_ERROR_CHARS {
        trimmed.to_owned()
      } else {
        let mut cut: String = trimmed.chars().take(MAX_CLUSTER_SAMPLE_ERROR_CHARS).collect();
        cut.push('…');
        cut
      };
      FailureCluster {
        fingerprint: row.fingerprint,
        sample_error,
        occurrences: row.occurrences,
        affected_tests: row.affected_tests,
        last_seen_at: row.last_seen_at,
        first_seen_at: row.first_seen_at,
        triage_category: row.triage_category.as_deref().and_then(TriageCategory::from_db),
        issue_url: row.issue_url,
      }
    })
    .collect();
  SuiteClusters { clusters }
}

/// List suite failure clusters
///
/// Aggregates failed and timed-out test results across runs of the suite over
/// the lookback window (default 14 days, max 90) grouped by normalized
/// server-side error fingerprint, ordered by occurrence count descending.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}/clusters",
  tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SuiteClustersQuery),
  responses((status = 200, body = SuiteClusters))
)]
async fn suite_clusters(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SuiteClustersQuery>,
) -> ApiResult<Json<SuiteClusters>> {
  let (_, _, suite_id) = path;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM suites WHERE id = $1 AND project_id = $2)")
    .bind(suite_id)
    .bind(access.project_id)
    .fetch_one(&state.db)
    .await?;
  if !exists {
    return Err(ApiError::NotFound("suite"));
  }
  let days = i32::try_from(clamp_cluster_days(query.days)).unwrap_or(14);
  let branch = query
    .branch
    .as_deref()
    .map(str::trim)
    .filter(|branch| !branch.is_empty());

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let rows = sqlx::query_as::<_, ClusterRow>(
    "SELECT tr.error_fingerprint AS fingerprint,
            coalesce(
              (array_agg(tr.error ORDER BY tr.created_at DESC, tr.id DESC) FILTER (WHERE tr.error IS NOT NULL))[1],
              ''
            ) AS sample_error,
            count(*) AS occurrences,
            count(DISTINCT tr.test_id) AS affected_tests,
            max(tr.created_at) AS last_seen_at,
            min(tr.created_at) AS first_seen_at,
            (array_agg(st.category ORDER BY st.updated_at DESC) FILTER (WHERE st.category IS NOT NULL))[1]
              AS triage_category,
            (array_agg(st.issue_url ORDER BY st.updated_at DESC) FILTER (WHERE st.issue_url IS NOT NULL))[1]
              AS issue_url
     FROM test_results tr
     JOIN suite_runs sr ON sr.id = tr.suite_run_id
     LEFT JOIN suite_test_triage st
       ON st.suite_run_id = tr.suite_run_id AND st.test_id = tr.test_id
     WHERE sr.suite_id = $1
       AND tr.org_id = $2
       AND tr.status IN ('failed', 'timed_out')
       AND tr.error_fingerprint IS NOT NULL
       AND tr.created_at >= now() - make_interval(days => $3)
       AND ($4::text IS NULL OR sr.branch = $4)
     GROUP BY tr.error_fingerprint
     ORDER BY occurrences DESC, last_seen_at DESC, tr.error_fingerprint ASC
     LIMIT 200",
  )
  .bind(suite_id)
  .bind(access.org_id)
  .bind(days)
  .bind(branch)
  .fetch_all(&state.db)
  .await?;

  Ok(Json(shape_clusters(rows)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MuteInput {
  /// Why, shown wherever the mute is.
  pub reason: String,
  /// How long, 1 to 90 days; 14 by default.
  pub days: Option<u32>,
}

/// The suite a test of one belongs to, refusing a browser check's.
async fn suite_of_test(state: &AppState, access: &ProjectAccess, test: Uuid) -> ApiResult<Uuid> {
  let row = sqlx::query!(
    r#"SELECT t.check_id, s.id AS "suite?" FROM tests t
       LEFT JOIN suites s ON s.project_id = t.project_id AND s.source = t.source
       WHERE t.id = $1 AND t.project_id = $2"#,
    test,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("test"))?;
  match (row.check_id, row.suite) {
    (None, Some(suite)) => Ok(suite),
    _ => Err(ApiError::BadRequest(
      "only a suite's tests are muted; a browser check's alerts are muted with the check".to_owned(),
    )),
  }
}

/// Mute a test.
///
/// Mutes a suite's test: it still runs and records its attempts, and its
/// failures fail no run started while the mute lasts.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = MuteInput,
  responses((status = 200, body = TestMute)))]
async fn mute_test(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<MuteInput>,
) -> ApiResult<Json<TestMute>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let reason = input.reason.trim();
  if reason.is_empty() {
    return Err(ApiError::invalid("reason", "say why the test is muted"));
  }
  if reason.chars().count() > 500 {
    return Err(ApiError::invalid("reason", "use 500 characters at most"));
  }
  let days = input.days.unwrap_or(14);
  if !(1..=90).contains(&days) {
    return Err(ApiError::invalid("days", "mute a test for 1 to 90 days"));
  }
  let suite = suite_of_test(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let mute = sqlx::query!(
    "INSERT INTO test_mutes (test_id, org_id, reason, until, muted_by, api_key_id, by_name)
     VALUES ($1, $2, $3, now() + make_interval(days => $4), $5, $6,
             coalesce((SELECT name FROM users WHERE id = $5), (SELECT name FROM api_keys WHERE id = $6)))
     ON CONFLICT (test_id) DO UPDATE SET reason = EXCLUDED.reason, until = EXCLUDED.until,
       muted_by = EXCLUDED.muted_by, api_key_id = EXCLUDED.api_key_id, by_name = EXCLUDED.by_name,
       created_at = now()
     RETURNING reason, until, by_name, created_at",
    id,
    access.org_id,
    reason,
    i32::try_from(days).unwrap_or(14),
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "test.muted",
    id,
    json!({ "reason": reason, "days": days }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": suite, "testId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(TestMute {
    reason: mute.reason,
    until: mute.until,
    by: mute.by_name,
    created_at: mute.created_at,
  }))
}

/// Unmute a test.
///
/// Ends a test's mute before it runs out.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/tests/{id}/mute", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn unmute_test(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let suite = suite_of_test(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM test_mutes WHERE test_id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "test.unmuted", id, json!({})).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": suite, "testId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

pub(super) const MAX_BULK_TEST_IDS: usize = 200;

/// Deduplicates test ids in first-seen order and enforces `1..=max`.
pub(super) fn dedup_test_ids(ids: Vec<Uuid>, max: usize) -> ApiResult<Vec<Uuid>> {
  let mut seen = BTreeSet::new();
  let unique: Vec<Uuid> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
  if unique.is_empty() {
    return Err(ApiError::invalid("testIds", "select at least one test"));
  }
  if unique.len() > max {
    return Err(ApiError::invalid(
      "testIds",
      format!("select at most {max} tests at once"),
    ));
  }
  Ok(unique)
}

/// Resolves a bulk mute expiry from `until` or `days`, bounded to 1..=90 days.
fn resolve_mute_until(now: DateTime<Utc>, until: Option<DateTime<Utc>>, days: Option<u32>) -> ApiResult<DateTime<Utc>> {
  match (until, days) {
    (Some(_), Some(_)) => Err(ApiError::invalid("until", "give either until or days, not both")),
    (Some(until), None) => {
      if until <= now {
        return Err(ApiError::invalid("until", "until must be in the future"));
      }
      if until > now + chrono::Duration::days(90) {
        return Err(ApiError::invalid("until", "mute tests for at most 90 days"));
      }
      Ok(until)
    },
    (None, days) => {
      let days = days.unwrap_or(14);
      if !(1..=90).contains(&days) {
        return Err(ApiError::invalid("days", "mute tests for 1 to 90 days"));
      }
      Ok(now + chrono::Duration::days(i64::from(days)))
    },
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkMuteInput {
  /// Suite tests to mute, 1 to 200 unique ids.
  pub test_ids: Vec<Uuid>,
  /// Why, shown wherever the mute is.
  pub reason: String,
  /// When the mute expires, up to 90 days from now.
  pub until: Option<DateTime<Utc>>,
  /// How long, 1 to 90 days; 14 by default when `until` is omitted.
  pub days: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkMuteResult {
  pub muted: usize,
}

/// Mute suite tests in bulk.
///
/// Atomically mutes up to 200 tests belonging to the suite until `until` or
/// `days` from now.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests/mute-bulk", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = BulkMuteInput,
  responses((status = 200, body = BulkMuteResult)))]
async fn mute_tests_bulk(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<BulkMuteInput>,
) -> ApiResult<Json<BulkMuteResult>> {
  let (_, _, suite_id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let test_ids = dedup_test_ids(input.test_ids, MAX_BULK_TEST_IDS)?;
  let reason = input.reason.trim();
  if reason.is_empty() {
    return Err(ApiError::invalid("reason", "say why the tests are muted"));
  }
  if reason.chars().count() > 500 {
    return Err(ApiError::invalid("reason", "use 500 characters at most"));
  }
  let until = resolve_mute_until(Utc::now(), input.until, input.days)?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let suite_source = sqlx::query_scalar::<_, String>("SELECT source FROM suites WHERE id = $1 AND project_id = $2")
    .bind(suite_id)
    .bind(access.project_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("suite"))?;
  let mut tx = state.db.begin().await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let owned = sqlx::query_scalar::<_, i64>(
    "SELECT count(*) FROM tests
     WHERE id = ANY($1) AND project_id = $2 AND source = $3 AND check_id IS NULL",
  )
  .bind(&test_ids)
  .bind(access.project_id)
  .bind(&suite_source)
  .fetch_one(&mut *tx)
  .await?;
  if usize::try_from(owned).unwrap_or(0) != test_ids.len() {
    return Err(ApiError::invalid("testIds", "every test must belong to this suite"));
  }
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let muted = sqlx::query(
    "INSERT INTO test_mutes (test_id, org_id, reason, until, muted_by, api_key_id, by_name)
     SELECT t.id, $2, $3, $4, $5, $6,
            coalesce((SELECT name FROM users WHERE id = $5), (SELECT name FROM api_keys WHERE id = $6))
     FROM tests t
     WHERE t.id = ANY($1) AND t.project_id = $7 AND t.source = $8 AND t.check_id IS NULL
     ON CONFLICT (test_id) DO UPDATE
       SET reason = EXCLUDED.reason,
           until = EXCLUDED.until,
           muted_by = EXCLUDED.muted_by,
           api_key_id = EXCLUDED.api_key_id,
           by_name = EXCLUDED.by_name,
           created_at = now()",
  )
  .bind(&test_ids)
  .bind(access.org_id)
  .bind(reason)
  .bind(until)
  .bind(access.actor.user_id())
  .bind(access.actor.key_id())
  .bind(access.project_id)
  .bind(&suite_source)
  .execute(&mut *tx)
  .await?
  .rows_affected();
  let muted = usize::try_from(muted).unwrap_or(0);
  audit::record(
    &mut *tx,
    &access,
    "tests.muted_bulk",
    suite_id,
    json!({ "count": muted, "testIds": test_ids, "reason": reason, "until": until }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": suite_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(BulkMuteResult { muted }))
}

/// A browser check's test with how it has gone lately.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckTest {
  pub test_id: Uuid,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  /// How it went in the latest run that ran it.
  pub latest: String,
  /// Over the check's latest runs that ran it, by retry chain, at every
  /// location.
  pub stats: TestStats,
}

/// List a browser check's tests.
///
/// The tests of a browser check's script, each with its flake rate and
/// duration over the check's latest 50 runs.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/tests", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<CheckTest>)))]
async fn check_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Page<CheckTest>>> {
  let (_, _, check) = path;
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM checks WHERE id = $1 AND project_id = $2) AS "e!""#,
    check,
    access.project_id
  )
  .fetch_one(&state.db)
  .await?;
  if !found {
    return Err(ApiError::NotFound("check"));
  }
  let tests = sqlx::query!(
    "SELECT id, title_path, file, line FROM tests WHERE check_id = $1 ORDER BY file, line NULLS LAST, title_path",
    check,
  )
  .fetch_all(&state.db)
  .await?;
  let rows = sqlx::query!(
    r#"SELECT r.test_id, r.first_run_id AS "chain!", r.run_id AS "run!", r.location_id, r.created_at, r.delivery,
              r.attempt, r.final, r.status, r.duration_ms, r.error
       FROM test_results r JOIN tests t ON t.id = r.test_id
       WHERE t.check_id = $1 AND r.first_run_id IN (
         SELECT DISTINCT r2.first_run_id FROM test_results r2 JOIN tests t2 ON t2.id = r2.test_id
         WHERE t2.check_id = $1 AND r2.first_run_id IS NOT NULL
         ORDER BY r2.first_run_id DESC LIMIT $2)
       ORDER BY r.first_run_id DESC, r.attempt, r.delivery"#,
    check,
    i64::try_from(HISTORY_RUNS).unwrap_or(50),
  )
  .fetch_all(&state.db)
  .await?;
  let mut by_test: HashMap<Uuid, Vec<HistoryRow>> = HashMap::new();
  for row in rows {
    by_test.entry(row.test_id).or_default().push(HistoryRow {
      group: row.chain,
      run: row.run,
      location: row.location_id,
      created_at: row.created_at,
      delivery: row.delivery,
      attempt: row.attempt,
      r#final: row.r#final,
      status: row.status,
      duration_ms: row.duration_ms,
      error: row.error,
    });
  }
  Ok(Json(Page::all(
    tests
      .into_iter()
      .filter_map(|test| {
        let history = history_of(by_test.remove(&test.id)?, |_, _| {});
        Some(CheckTest {
          test_id: test.id,
          title_path: test.title_path,
          file: test.file,
          line: test.line,
          latest: history.first().map_or_default(|(run, _)| run.outcome.clone()),
          stats: stats_of(&history),
        })
      })
      .collect(),
  )))
}

#[cfg(test)]
mod unit_tests {
  use super::*;

  fn make_test(outcome: &str, category: Option<TriageCategory>, note: Option<&str>) -> SuiteTest {
    let triage = (category.is_some() || note.is_some()).then(|| TestTriage {
      category,
      issue_url: None,
      note: note.map(str::to_owned),
      updated_by: Some("Alice".to_owned()),
      updated_at: Utc::now(),
    });
    SuiteTest {
      test_id: Uuid::now_v7(),
      stable_id: "s".to_owned(),
      title_path: vec!["suite".to_owned(), "case".to_owned()],
      file: "a.spec.ts".to_owned(),
      line: None,
      tags: Vec::new(),
      config_project: String::new(),
      outcome: outcome.to_owned(),
      duration_ms: Some(10),
      error: None,
      attempts: Vec::new(),
      muted: outcome == "muted",
      on_baseline: None,
      triage,
    }
  }

  #[test]
  fn triage_summary_counts_failed_flaky_and_muted_only() {
    let tests = vec![
      make_test("passed", Some(TriageCategory::ProductBug), None),
      make_test("skipped", None, None),
      make_test("pending", None, None),
      make_test("failed", Some(TriageCategory::ProductBug), None),
      make_test("failed", Some(TriageCategory::AutomationBug), None),
      make_test("failed", Some(TriageCategory::Environment), None),
      make_test("flaky", Some(TriageCategory::Flaky), None),
      make_test("muted", Some(TriageCategory::ToInvestigate), None),
      make_test("failed", None, None),
      make_test("flaky", None, Some("note without category")),
    ];
    let summary = TriageSummary::from_tests(&tests);
    assert_eq!(
      summary,
      TriageSummary {
        product_bug: 1,
        automation_bug: 1,
        environment: 1,
        flaky: 1,
        to_investigate: 1,
        untriaged: 2,
      }
    );
  }

  #[test]
  fn dedup_test_ids_preserves_order_and_enforces_bounds() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    assert_eq!(dedup_test_ids(vec![b, a, b], 200).unwrap(), vec![b, a]);
    assert!(dedup_test_ids(vec![], 200).is_err());
    let too_many: Vec<Uuid> = (1..=201).map(Uuid::from_u128).collect();
    assert!(dedup_test_ids(too_many, 200).is_err());
  }

  #[test]
  fn resolve_mute_until_validates_days_and_until() {
    let now = DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    assert_eq!(
      resolve_mute_until(now, None, None).unwrap(),
      now + chrono::Duration::days(14)
    );
    assert_eq!(
      resolve_mute_until(now, None, Some(30)).unwrap(),
      now + chrono::Duration::days(30)
    );
    assert!(resolve_mute_until(now, None, Some(0)).is_err());
    assert!(resolve_mute_until(now, None, Some(91)).is_err());
    let good_until = now + chrono::Duration::days(7);
    assert_eq!(resolve_mute_until(now, Some(good_until), None).unwrap(), good_until);
    assert!(resolve_mute_until(now, Some(now), None).is_err());
    assert!(resolve_mute_until(now, Some(now + chrono::Duration::days(91)), None).is_err());
    assert!(resolve_mute_until(now, Some(good_until), Some(7)).is_err());
  }

  #[test]
  fn cluster_days_and_response_shaping_handle_bounds_and_triage() {
    assert_eq!(clamp_cluster_days(None), 14);
    assert_eq!(clamp_cluster_days(Some(0)), 1);
    assert_eq!(clamp_cluster_days(Some(30)), 30);
    assert_eq!(clamp_cluster_days(Some(365)), 90);

    let first = DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let last = DateTime::parse_from_rfc3339("2026-12-08T10:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let shaped = shape_clusters(vec![
      ClusterRow {
        fingerprint: "a".repeat(32),
        sample_error: "  Timeout 30000ms exceeded  ".to_owned(),
        occurrences: 12,
        affected_tests: 4,
        last_seen_at: last,
        first_seen_at: first,
        triage_category: Some("product_bug".to_owned()),
        issue_url: Some("https://github.com/acme/web/issues/99".to_owned()),
      },
      ClusterRow {
        fingerprint: "b".repeat(32),
        sample_error: "x".repeat(600),
        occurrences: 3,
        affected_tests: 1,
        last_seen_at: last,
        first_seen_at: first,
        triage_category: Some("unknown_category".to_owned()),
        issue_url: None,
      },
    ]);
    assert_eq!(shaped.clusters.len(), 2);
    assert_eq!(shaped.clusters[0].sample_error, "Timeout 30000ms exceeded");
    assert_eq!(shaped.clusters[0].triage_category, Some(TriageCategory::ProductBug));
    assert_eq!(
      shaped.clusters[0].issue_url.as_deref(),
      Some("https://github.com/acme/web/issues/99")
    );
    assert_eq!(shaped.clusters[1].triage_category, None);
    assert!(shaped.clusters[1].sample_error.ends_with('…'));
    assert_eq!(shaped.clusters[1].sample_error.chars().count(), 501);

    let json = serde_json::to_value(&shaped).unwrap();
    assert!(json["clusters"][0].get("sampleError").is_some());
    assert!(json["clusters"][0].get("affectedTests").is_some());
    assert!(json["clusters"][0].get("lastSeenAt").is_some());
    assert!(json["clusters"][0].get("firstSeenAt").is_some());
    assert!(json["clusters"][0].get("triageCategory").is_some());
    assert!(json["clusters"][0].get("issueUrl").is_some());
  }
}
