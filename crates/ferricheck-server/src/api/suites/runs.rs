//! Suite runs: CI ships a ferridriver suite (JS/TS specs or Cucumber
//! features) with every file it needs, and the control plane runs its
//! tests across a location's workers, recording each attempt as it
//! finishes.
//!
//! The client uploads the suite's files and ferridriver's listing of its
//! tests as blobs (see `blobs`), then starts a run naming both. The run
//! joins the suite its source names, made by its first run. Its tests are
//! grouped into units, one `suite` job each (see `engine::suites`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::{Artifact, ArtifactKind, MAX_LABELS, valid_label};
use ferricheck_core::suite::{ListedTest, Listing, sha256_hex, valid_digest};
use ferricheck_core::{BrowserName, ProjectRole, SuiteMode};
use futures::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::tests::{
  AttemptRow, ListedRow, MAX_BULK_TEST_IDS, SuiteAttempt, SuiteTest, TestTriage, TestsQuery, TriageCategory,
  TriageSummary, dedup_test_ids, fold_tests,
};
use super::{RunBrief, SuiteRef, can_in, run_path};
use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::api::wait::{self, Wait};
use crate::auth::{Actor, OrgAccess, ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::engine::results;
use crate::engine::suites::{self, DEFAULT_UNIT_MS, RunQueue, Stopper};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::{Event, publish, wake_location};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;
use crate::storage::Storage;

/// The largest listing a run is started from.
const MAX_LISTING: u64 = 32 * 1024 * 1024;
const MAX_TESTS: usize = 50_000;
const MAX_RESULTS_PAGE: i64 = 1000;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(create_suite_run, list_suite_runs))
    .routes(routes!(list_org_suite_runs))
    .routes(routes!(get_suite_run))
    .routes(routes!(cancel_suite_run))
    .routes(routes!(suite_run_results))
    .routes(routes!(suite_run_tests))
    .routes(routes!(upsert_test_triage))
    .routes(routes!(bulk_triage_tests))
    .routes(routes!(export_suite_run))
    .routes(routes!(suite_result))
    .routes(routes!(result_artifact))
    .routes(routes!(result_heal_hints))
    .routes(routes!(unit_events))
}

/// Where a run came from in CI. `buildId`, `attempt` and what the run does
/// together name at most one run per project: starting it again returns
/// that run, while legs of one build that differ (a browser, labels,
/// files) are runs of their own.
#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCi {
  /// `github`, `gitlab`, `buildkite`, or any name.
  pub provider: Option<String>,
  pub repository: Option<String>,
  pub branch: Option<String>,
  pub commit: Option<String>,
  /// The commit's subject.
  pub message: Option<String>,
  pub pull_request: Option<i32>,
  /// `push`, `pull_request`, `schedule`, `manual` or `local`.
  pub trigger: Option<String>,
  /// The repository's default branch, which a new suite adopts.
  #[serde(default, skip_serializing)]
  pub default_branch: Option<String>,
  pub build_id: Option<String>,
  /// The build's attempt, from 1.
  pub attempt: Option<i32>,
  pub url: Option<String>,
}

const TRIGGERS: [&str; 5] = ["push", "pull_request", "schedule", "manual", "local"];

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunRequest {
  /// One of the project's environments, by name; its secrets and variables
  /// come before the project's.
  pub environment: Option<String>,
  /// The digest of the uploaded manifest of the suite's files.
  pub manifest: Option<String>,
  /// The digest of the uploaded blob holding `ferridriver test --list
  /// --format json` (or `bdd --list`) as run in `workdir`.
  pub listing: Option<String>,
  /// `test` for specs, `bdd` for features.
  pub mode: Option<SuiteMode>,
  /// The config's directory inside the manifest; empty for its root.
  pub workdir: Option<String>,
  /// The config file in `workdir`, when it is not one ferridriver finds by
  /// itself (`ferridriver.toml` and the like).
  pub config: Option<String>,
  /// The suite: a repository and directory, such as `acme/web:e2e`, which
  /// tests' identities are scoped to inside the project. Defaults to the
  /// repository and workdir, or `default`. Its first run makes the suite.
  pub source: Option<String>,
  #[serde(default)]
  pub ci: SuiteCi,
  /// The location to run on, by slug. Defaults to one with a worker online
  /// that runs suites, the organization's own first.
  pub location: Option<String>,
  /// Labels every worker taking a unit must carry.
  #[serde(default)]
  pub labels: Vec<String>,
  /// The browser workers must have; `chromium` by default.
  pub browser: Option<BrowserName>,
  /// Stop handing out units once this many tests have failed.
  pub max_failures: Option<i32>,
  /// Retries per test, over the suite's own setting.
  pub retries: Option<i32>,
  /// ferridriver workers per unit, each with its own browser; 1 by default.
  pub workers: Option<i16>,
  /// Secrets and variables the suite reads from `process.env`, by name.
  #[serde(default)]
  pub env: Vec<String>,
  /// How long a unit should take, in seconds; 30 by default.
  pub unit_seconds: Option<u32>,
  /// Runs the files and tests of this earlier run again; fields given here
  /// replace its settings.
  pub rerun_of: Option<Uuid>,
  /// Only the tests without a final pass: in `rerunOf`, or without it in
  /// the previous attempt of this CI build (the same `ci.buildId` and the
  /// same work), counting the attempts before that one reran.
  #[serde(default)]
  pub only_failed: bool,
  /// One of the project's tunnels, by name or id, that the tests'
  /// connections leave through.
  pub tunnel: Option<String>,
  /// The suite's web servers run where the run was started, behind its
  /// tunnel, so workers start none of their own.
  #[serde(default)]
  pub skip_web_server: bool,
}

/// Tests by how they ended, each folded over its attempts.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCounts {
  pub total: i64,
  pub passed: i64,
  pub failed: i64,
  /// Failed, then passed on a retry.
  pub flaky: i64,
  pub skipped: i64,
  /// Failed while muted, which cannot fail the run.
  pub muted: i64,
  /// No final result yet.
  pub pending: i64,
}

/// Who or what stopped a run before its tests ran out.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoppedBy {
  /// `person`, `api_key`, `ci` (the CI job running it was cancelled) or
  /// `max_failures`.
  pub kind: String,
  pub name: Option<String>,
}

/// The tests put into the first units because they failed in an earlier
/// run of the suite.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Prioritized {
  pub tests: i32,
  pub from: Uuid,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunSummary {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub suite: SuiteRef,
  pub environment: Option<String>,
  pub location: RunLocation,
  pub mode: SuiteMode,
  pub source: String,
  pub ci: SuiteCi,
  /// `running`, then `passed`, `failed`, `not_judged` (the platform could
  /// not run some tests) or `cancelled`.
  pub status: String,
  /// Running with a test failed already.
  pub failing: bool,
  /// Why it stopped early or was not judged.
  pub reason: Option<String>,
  pub stopped_by: Option<StoppedBy>,
  pub counts: SuiteCounts,
  /// The run whose files and tests this one ran again.
  pub rerun_of: Option<Uuid>,
  /// It ran only the tests without a final pass before.
  pub only_failed: bool,
  pub prioritized: Option<Prioritized>,
  pub browser: String,
  pub labels: Vec<String>,
  pub created_at: DateTime<Utc>,
  pub started_at: Option<DateTime<Utc>>,
  pub finished_at: Option<DateTime<Utc>>,
  /// Who started it: a person's name or an API key's.
  pub created_by: Option<String>,
  /// The run's page in the web app, under its suite.
  pub url: String,
  pub role: Option<ProjectRole>,
  pub can: Vec<ProjectAction>,
}

/// A location as a run names it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunLocation {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
}

/// The CI trust policy whose exchanged token started a run.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunPolicy {
  pub id: Uuid,
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRun {
  #[serde(flatten)]
  pub summary: SuiteRunSummary,
  pub manifest: String,
  pub workdir: String,
  pub config: Option<String>,
  /// What the run does, hashed: one CI build's runs differ in it.
  pub fingerprint: String,
  pub trust_policy: Option<SuiteRunPolicy>,
  /// The latest settled run of the suite on its default branch before this
  /// one, which its tests are compared with.
  pub baseline: Option<RunBrief>,
  pub max_failures: Option<i32>,
  pub retries: Option<i32>,
  pub workers: i16,
  pub env: Vec<String>,
  pub units: Vec<SuiteUnit>,
  /// The project's tunnel its tests' connections went through: a named one,
  /// or the one `ferricheck run --tunnel` opened for it.
  pub tunnel: Option<crate::api::tunnels::TunnelRef>,
  /// The run's screenshot comparisons, when it made any.
  pub visual: Option<crate::api::visual::VisualSummary>,
  /// The page reviewing them in the web app.
  pub visual_url: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteUnit {
  pub id: Uuid,
  pub ordinal: i32,
  /// `queued`, `running`, `passed`, `failed`, `lost` (its worker went away;
  /// a later unit carries its unfinished tests), `error` or `cancelled`.
  pub status: String,
  pub tests: usize,
  /// How long it was planned to take, from its tests' recent passes.
  pub planned_ms: i32,
  /// How often these tests had been handed out, this time included.
  pub delivery: i16,
  /// The lost unit whose tests this one runs again.
  pub replaces: Option<Uuid>,
  pub runner_id: Option<Uuid>,
  pub runner: Option<String>,
  pub exit_code: Option<i32>,
  /// `check` (the suite's own fault) or `platform`.
  pub cause: Option<String>,
  pub error: Option<String>,
  pub started_at: Option<DateTime<Utc>>,
  pub finished_at: Option<DateTime<Utc>>,
}

fn optional_text(field: &'static str, value: Option<String>, max: usize) -> ApiResult<Option<String>> {
  match value
    .map(|value| value.trim().to_owned())
    .filter(|value| !value.is_empty())
  {
    Some(value) if value.chars().count() > max => Err(ApiError::invalid(
      field,
      format!("{field} must be at most {max} characters"),
    )),
    other => Ok(other),
  }
}

fn valid_env_name(name: &str) -> bool {
  let mut chars = name.chars();
  name.len() <= 64
    && chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
    && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The settings a run starts with, from the request and, for a rerun, the
/// run it repeats.
struct Settings {
  manifest: String,
  listing: String,
  mode: SuiteMode,
  workdir: String,
  config: Option<String>,
  source: Option<String>,
  environment: Option<String>,
  location: Option<String>,
  labels: Vec<String>,
  browser: BrowserName,
  max_failures: Option<i32>,
  retries: Option<i32>,
  workers: i16,
  env: Vec<String>,
  only: Option<BTreeSet<String>>,
  /// Only the tests without a final pass in the previous attempt of the
  /// run's CI build, found once the run's fingerprint is known.
  previous_attempt: bool,
}

/// The run a rerun repeats.
struct Previous {
  manifest: String,
  listing: String,
  mode: String,
  workdir: String,
  config: Option<String>,
  source: String,
  environment: Option<String>,
  location: String,
  labels: Vec<String>,
  browser: String,
  max_failures: Option<i32>,
  retries: Option<i32>,
  workers: i16,
  env_names: Vec<String>,
}

async fn previous_run(state: &AppState, access: &ProjectAccess, project: Uuid, id: Uuid) -> ApiResult<Previous> {
  sqlx::query_as!(
    Previous,
    r#"SELECT r.manifest, r.listing, r.mode, r.workdir, r.config, s.source,
              (SELECT e.name FROM environments e WHERE e.id = r.environment_id) AS environment,
              l.slug AS location, r.labels, r.browser, r.max_failures, r.retries, r.workers, r.env_names
       FROM suite_runs r JOIN locations l ON l.id = r.location_id JOIN suites s ON s.id = r.suite_id
       WHERE r.id = $1 AND r.org_id = $2 AND r.project_id = $3"#,
    id,
    access.org_id,
    project,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::invalid("rerunOf", "no suite run of this project with that id"))
}

/// The tests that passed (or were skipped) in a run, and, when it reran
/// only failures, in the runs before it that it reran: everything with a
/// final pass along the chain.
async fn passed_in(state: &AppState, run: Uuid) -> ApiResult<BTreeSet<String>> {
  let passed = sqlx::query_scalar!(
    r#"WITH RECURSIVE chain AS (
         SELECT id, rerun_of, only_failed FROM suite_runs WHERE id = $1
         UNION ALL
         SELECT r.id, r.rerun_of, r.only_failed FROM suite_runs r JOIN chain c ON r.id = c.rerun_of
         WHERE c.only_failed
       )
       SELECT DISTINCT t.stable_id AS "stable_id!" FROM tests t
       WHERE EXISTS (SELECT 1 FROM test_results r WHERE r.test_id = t.id AND r.suite_run_id IN (SELECT id FROM chain)
                     AND r.status IN ('passed', 'skipped'))"#,
    run,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(passed.into_iter().collect())
}

/// The previous attempt of a CI build doing the same work: what a
/// re-attempt that reruns only failures repeats.
async fn previous_attempt(state: &AppState, project: Uuid, ci: &SuiteCi, fingerprint: &str) -> ApiResult<Option<Uuid>> {
  let Some(build) = &ci.build_id else {
    return Ok(None);
  };
  Ok(
    sqlx::query_scalar!(
      "SELECT id FROM suite_runs WHERE project_id = $1 AND build_id = $2 AND fingerprint = $3 AND build_attempt < $4
       ORDER BY build_attempt DESC LIMIT 1",
      project,
      build,
      fingerprint,
      ci.attempt.unwrap_or(1),
    )
    .fetch_optional(&state.db)
    .await?,
  )
}

/// Runner labels work requires, trimmed, sorted and unique.
pub(crate) fn labels_of(field: &str, mut labels: Vec<String>) -> ApiResult<Vec<String>> {
  for label in &mut labels {
    *label = label.trim().to_owned();
  }
  labels.retain(|label| !label.is_empty());
  labels.sort();
  labels.dedup();
  if labels.len() > MAX_LABELS {
    return Err(ApiError::invalid(field, format!("at most {MAX_LABELS} labels")));
  }
  if let Some(bad) = labels.iter().find(|label| !valid_label(label)) {
    return Err(ApiError::invalid(
      field,
      format!("{bad} is not a valid label: use lowercase letters, digits and the characters : . _ - /"),
    ));
  }
  Ok(labels)
}

fn env_names_of(mut env: Vec<String>) -> ApiResult<Vec<String>> {
  env.sort();
  env.dedup();
  if let Some(bad) = env.iter().find(|name| !valid_env_name(name)) {
    return Err(ApiError::invalid(
      "env",
      format!("{bad} is not an UPPER_SNAKE_CASE name"),
    ));
  }
  if let Some(reserved) = env
    .iter()
    .find(|name| ferricheck_core::protocol::reserved_env_name(name))
  {
    return Err(ApiError::invalid(
      "env",
      format!("{reserved} is a name the runner keeps for itself"),
    ));
  }
  Ok(env)
}

/// `maxFailures`, `retries` and `workers`, given or from the run a rerun
/// repeats.
fn limits(request: &SuiteRunRequest, previous: Option<&Previous>) -> ApiResult<(Option<i32>, Option<i32>, i16)> {
  let max_failures = request.max_failures.or(previous.and_then(|p| p.max_failures));
  if max_failures.is_some_and(|n| n < 1) {
    return Err(ApiError::invalid("maxFailures", "maxFailures must be at least 1"));
  }
  let retries = request.retries.or(previous.and_then(|p| p.retries));
  if retries.is_some_and(|n| !(0..=10).contains(&n)) {
    return Err(ApiError::invalid("retries", "retries must be 0 to 10"));
  }
  let workers = request.workers.or(previous.map(|p| p.workers)).unwrap_or(1);
  if !(1..=32).contains(&workers) {
    return Err(ApiError::invalid("workers", "workers must be 1 to 32"));
  }
  Ok((max_failures, retries, workers))
}

async fn settings(
  state: &AppState,
  access: &ProjectAccess,
  project: Uuid,
  request: SuiteRunRequest,
) -> ApiResult<Settings> {
  let previous = match request.rerun_of {
    Some(id) => Some(previous_run(state, access, project, id).await?),
    None => None,
  };
  let only = match (request.rerun_of, request.only_failed) {
    (Some(id), true) => Some(passed_in(state, id).await?),
    _ => None,
  };
  let previous_attempt = request.rerun_of.is_none() && request.only_failed;
  let (max_failures, retries, workers) = limits(&request, previous.as_ref())?;
  let manifest = request
    .manifest
    .or_else(|| previous.as_ref().map(|p| p.manifest.clone()))
    .ok_or_else(|| ApiError::invalid("manifest", "name the uploaded manifest"))?;
  let listing = request
    .listing
    .or_else(|| previous.as_ref().map(|p| p.listing.clone()))
    .ok_or_else(|| ApiError::invalid("listing", "name the uploaded listing"))?;
  for (field, digest) in [("manifest", &manifest), ("listing", &listing)] {
    if !valid_digest(digest) {
      return Err(ApiError::invalid(field, format!("{digest} is not a SHA-256 digest")));
    }
  }
  let mode = match (request.mode, &previous) {
    (Some(mode), _) => mode,
    (None, Some(previous)) => previous.mode.parse().map_err(anyhow::Error::from)?,
    (None, None) => SuiteMode::Test,
  };
  let workdir = request
    .workdir
    .or_else(|| previous.as_ref().map(|p| p.workdir.clone()))
    .unwrap_or_default();
  let workdir = workdir.trim_matches('/').to_owned();
  if !workdir.is_empty() && !ferricheck_core::suite::valid_path(&workdir) {
    return Err(ApiError::invalid(
      "workdir",
      "workdir must be a relative path inside the manifest",
    ));
  }
  let config =
    optional_text("config", request.config, 500)?.or_else(|| previous.as_ref().and_then(|p| p.config.clone()));
  if config
    .as_deref()
    .is_some_and(|config| !ferricheck_core::suite::valid_path(config))
  {
    return Err(ApiError::invalid(
      "config",
      "config must be a relative path inside workdir",
    ));
  }
  let labels = labels_of(
    "labels",
    if request.labels.is_empty() {
      previous.as_ref().map_or_default(|p| p.labels.clone())
    } else {
      request.labels
    },
  )?;
  let browser = match (request.browser, &previous) {
    (Some(browser), _) => browser,
    (None, Some(previous)) => previous.browser.parse().map_err(anyhow::Error::from)?,
    (None, None) => BrowserName::Chromium,
  };
  let env = env_names_of(if request.env.is_empty() {
    previous.as_ref().map_or_default(|p| p.env_names.clone())
  } else {
    request.env
  })?;
  Ok(Settings {
    manifest,
    listing,
    mode,
    workdir,
    config,
    source: optional_text("source", request.source, 200)?.or(previous.as_ref().map(|p| p.source.clone())),
    environment: request
      .environment
      .or(previous.as_ref().and_then(|p| p.environment.clone())),
    location: request.location.or(previous.as_ref().map(|p| p.location.clone())),
    labels,
    browser,
    max_failures,
    retries,
    workers,
    env,
    only,
    previous_attempt,
  })
}

/// The location a run (or a listing, by `kind`) goes to: the one asked for,
/// else a location the project may use with a worker online that runs
/// `kind`, the organization's own before public ones.
pub(crate) async fn location_for(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  slug: Option<&str>,
  kind: ferricheck_core::JobKind,
) -> ApiResult<Uuid> {
  if let Some(slug) = slug {
    let slugs = BTreeSet::from([slug]);
    let found = crate::api::deploy::location_ids(state, org, &slugs)
      .await
      .map_err(|error| ApiError::invalid("location", error.to_string()))?;
    let id = found
      .into_values()
      .next()
      .ok_or_else(|| ApiError::invalid("location", format!("unknown location {slug}")))?;
    crate::api::locations::refuse_unusable(&state.db, project, &[id], "location", true).await?;
    return Ok(id);
  }
  sqlx::query_scalar!(
    r#"SELECT l.id FROM locations l
       WHERE (l.org_id = $1 OR l.org_id IS NULL) AND l.id <> $2 AND l.deleted_at IS NULL AND l.paused_at IS NULL
         AND location_grants(l.id, $3)
         AND EXISTS (SELECT 1 FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
                       AND r.last_seen_at > now() - interval '2 minutes'
                       AND r.capabilities->'kinds' ? $4)
       ORDER BY l.org_id NULLS LAST, l.slug LIMIT 1"#,
    org,
    CONTROL_PLANE_LOCATION,
    project,
    kind.as_str(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| {
    ApiError::invalid(
      "location",
      "no location the project may use has a worker online that runs suites; name one with location",
    )
  })
}

/// Reads and checks ferridriver's listing from its blob.
async fn read_listing(state: &AppState, org: Uuid, project: Uuid, digest: &str) -> ApiResult<Listing> {
  let size = crate::api::blobs::held_blob(state, org, project, digest)
    .await?
    .ok_or_else(|| ApiError::invalid("listing", "upload the listing as a blob first"))?;
  if u64::try_from(size).unwrap_or(u64::MAX) > MAX_LISTING {
    return Err(ApiError::invalid("listing", "the listing is over 32 MiB"));
  }
  let bytes = state
    .storage
    .get(&Storage::blob_key(org, digest))
    .await?
    .bytes()
    .await
    .map_err(anyhow::Error::from)?;
  let listing: Listing = serde_json::from_slice(&bytes)
    .map_err(|error| ApiError::invalid("listing", format!("not a ferridriver listing: {error}")))?;
  if listing.schema != 1 {
    return Err(ApiError::invalid(
      "listing",
      format!("listing schema {} is not one this control plane reads", listing.schema),
    ));
  }
  let problems = listing.problems();
  if !problems.is_empty() {
    return Err(ApiError::invalid(
      "listing",
      format!("the suite does not list cleanly: {}", problems.join("; ")),
    ));
  }
  Ok(listing)
}

/// Every name must be a variable the run can read.
async fn check_env(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  environment: Option<Uuid>,
  names: &[String],
) -> ApiResult<()> {
  if names.is_empty() {
    return Ok(());
  }
  let known: BTreeSet<String> = crate::api::variables::resolve(&state.db, org, Some(project), environment)
    .await?
    .into_iter()
    .map(|row| row.name)
    .collect();
  if let Some(unknown) = names.iter().find(|name| !known.contains(*name)) {
    return Err(ApiError::invalid(
      "env",
      format!("there is no variable named {unknown} in this project"),
    ));
  }
  Ok(())
}

fn actor_ids(actor: &Actor) -> (Option<Uuid>, Option<Uuid>) {
  (actor.user_id(), actor.key_id())
}

/// A run started with an exchanged CI token records where it came from as
/// the provider signed it, not as the request says.
fn verified_ci(actor: &Actor, mut ci: SuiteCi) -> SuiteCi {
  let Actor::ApiKey {
    federation: Some(federation),
    ..
  } = actor
  else {
    return ci;
  };
  let summary = federation.provider.summary(&federation.claims);
  let claim = |name: &str| crate::federation::claim_text(&federation.claims, name);
  ci.provider = Some(federation.provider.as_str().to_owned());
  ci.repository = summary.repository.or(ci.repository);
  if let Some(git_ref) = summary.git_ref {
    ci.branch = Some(
      git_ref
        .strip_prefix("refs/heads/")
        .map_or_else(|| git_ref.clone(), str::to_owned),
    );
  }
  ci.commit = claim("sha").or_else(|| claim("build_commit")).or(ci.commit);
  ci
}

fn ci_of(given: SuiteCi) -> ApiResult<SuiteCi> {
  let trigger = optional_text("ci.trigger", given.trigger, 20)?;
  if let Some(trigger) = trigger.as_deref().filter(|trigger| !TRIGGERS.contains(trigger)) {
    return Err(ApiError::invalid(
      "ci.trigger",
      format!("{trigger} is not one of push, pull_request, schedule, manual or local"),
    ));
  }
  let message = optional_text("ci.message", given.message.map(|message| subject(&message)), 500)?;
  Ok(SuiteCi {
    trigger: trigger.or_else(|| Some(if given.provider.is_some() { "push" } else { "local" }.to_owned())),
    provider: optional_text("ci.provider", given.provider, 40)?,
    repository: optional_text("ci.repository", given.repository, 200)?,
    branch: optional_text("ci.branch", given.branch, 255)?,
    commit: optional_text("ci.commit", given.commit, 64)?,
    message,
    pull_request: given.pull_request.filter(|number| *number > 0),
    default_branch: optional_text("ci.defaultBranch", given.default_branch, 255)?,
    build_id: optional_text("ci.buildId", given.build_id, 200)?,
    attempt: Some(given.attempt.unwrap_or(1).max(1)),
    url: optional_text("ci.url", given.url, 2000)?,
  })
}

/// A commit message's first line.
fn subject(message: &str) -> String {
  message
    .lines()
    .next()
    .unwrap_or_default()
    .trim()
    .chars()
    .take(500)
    .collect()
}

/// A run about to start, every input checked.
struct NewRun {
  project: Uuid,
  environment: Option<Uuid>,
  location: Uuid,
  settings: Settings,
  tests: Vec<ListedTest>,
  source: String,
  ci: SuiteCi,
  unit_ms: u64,
  tunnel: Option<Uuid>,
  skip_web_server: bool,
  fingerprint: String,
  /// The run whose failures this one reruns.
  rerun_of: Option<Uuid>,
  /// A CI re-attempt whose previous attempt left nothing to rerun: the
  /// answer is that attempt's run.
  settled_by: Option<Uuid>,
}

/// What a run does, hashed, so a retried CI step finds its run and legs of
/// one build that differ in any of it are runs of their own.
fn fingerprint(run: &NewRun) -> String {
  let settings = &run.settings;
  let parts = json!([
    settings.manifest,
    settings.listing,
    settings.mode,
    settings.workdir,
    settings.config,
    run.source,
    run.environment,
    run.location,
    settings.browser,
    settings.labels,
    settings.env,
    settings.retries,
    settings.workers,
    settings.max_failures,
    run.tunnel,
    run.skip_web_server,
  ]);
  sha256_hex(parts.to_string().as_bytes())
}

async fn new_run(
  state: &AppState,
  access: &ProjectAccess,
  mut request: SuiteRunRequest,
  ci: SuiteCi,
) -> ApiResult<NewRun> {
  let project = access.project_id;
  let unit_ms = request
    .unit_seconds
    .map_or(DEFAULT_UNIT_MS, |seconds| u64::from(seconds.clamp(1, 3600)) * 1000);
  let tunnel = match request.tunnel.take() {
    Some(given) => {
      Some(crate::api::tunnels::resolve(state, project, &given, crate::auth::Opener::of(&access.actor)).await?)
    },
    None => None,
  };
  let skip_web_server = request.skip_web_server;
  let rerun_of = request.rerun_of;
  let settings = settings(state, access, project, request).await?;
  let environment = match &settings.environment {
    Some(name) => Some(
      sqlx::query_scalar!(
        "SELECT id FROM environments WHERE project_id = $1 AND name = $2",
        project,
        name
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or_else(|| ApiError::invalid("environment", format!("the project has no environment {name}")))?,
    ),
    None => None,
  };
  access.release_environment(environment)?;
  check_env(state, access.org_id, project, environment, &settings.env).await?;
  let location = location_for(
    state,
    access.org_id,
    access.project_id,
    settings.location.as_deref(),
    ferricheck_core::JobKind::Suite,
  )
  .await?;
  crate::billing::meter::admit_browser(state, access.org_id, location).await?;
  if !crate::api::blobs::touch_manifest(state, access.org_id, access.project_id, &settings.manifest).await? {
    return Err(ApiError::invalid("manifest", "upload the manifest first"));
  }
  let source = settings.source.clone().unwrap_or_else(|| match &ci.repository {
    Some(repository) if settings.workdir.is_empty() => repository.clone(),
    Some(repository) => format!("{repository}:{}", settings.workdir),
    None => "default".to_owned(),
  });
  let mut run = NewRun {
    project,
    environment,
    location,
    settings,
    tests: Vec::new(),
    source,
    ci,
    unit_ms,
    tunnel,
    skip_web_server,
    fingerprint: String::new(),
    rerun_of,
    settled_by: None,
  };
  run.fingerprint = fingerprint(&run);
  if run.settings.previous_attempt
    && let Some(previous) = previous_attempt(state, project, &run.ci, &run.fingerprint).await?
  {
    run.settings.only = Some(passed_in(state, previous).await?);
    run.rerun_of = Some(previous);
  }
  let listing = read_listing(state, access.org_id, access.project_id, &run.settings.listing).await?;
  take_tests(&mut run, listing)?;
  Ok(run)
}

/// The listed tests the run runs: those without a final pass before when
/// it reruns failures, each once. A re-attempt left nothing is answered
/// with the run before it.
fn take_tests(run: &mut NewRun, listing: Listing) -> ApiResult<()> {
  let mut seen = BTreeSet::new();
  run.tests = listing
    .tests
    .into_iter()
    .filter(|test| {
      run
        .settings
        .only
        .as_ref()
        .is_none_or(|passed| !passed.contains(&test.stable_id))
    })
    .filter(|test| seen.insert(test.stable_id.clone()))
    .collect();
  if run.tests.is_empty() && run.settings.previous_attempt {
    run.settled_by = run.rerun_of;
    return Ok(());
  }
  if run.tests.is_empty() {
    return Err(match run.settings.only {
      Some(_) => ApiError::invalid("onlyFailed", "every test passed there, so there is nothing to rerun"),
      None => ApiError::invalid("listing", "there are no tests to run"),
    });
  }
  if run.tests.len() > MAX_TESTS {
    return Err(ApiError::invalid(
      "listing",
      format!("a run has at most {MAX_TESTS} tests"),
    ));
  }
  Ok(())
}

/// The suite a run's source names, made by its first run, which also
/// gives it CI's default branch when it has none.
async fn suite_of(conn: &mut sqlx::PgConnection, access: &ProjectAccess, run: &NewRun) -> sqlx::Result<Uuid> {
  let name: String = run.source.chars().take(100).collect();
  sqlx::query_scalar!(
    "INSERT INTO suites (org_id, project_id, source, name, default_branch, last_run_at)
     VALUES ($1, $2, $3, $4, $5, now())
     ON CONFLICT (project_id, source) DO UPDATE
       SET last_run_at = now(), default_branch = coalesce(suites.default_branch, EXCLUDED.default_branch)
     RETURNING id",
    access.org_id,
    run.project,
    run.source,
    name,
    run.ci.default_branch,
  )
  .fetch_one(&mut *conn)
  .await
}

/// The tests that failed in the suite's previous settled run on this
/// branch, else on its default branch: they go into the first units, so a
/// change still broken fails within the first minute.
async fn failed_before(
  conn: &mut sqlx::PgConnection,
  suite: Uuid,
  branch: Option<&str>,
) -> sqlx::Result<Option<(Uuid, BTreeSet<String>)>> {
  let previous = sqlx::query!(
    r#"SELECT r.id, r.failed FROM suites s
       CROSS JOIN LATERAL (
         SELECT o.id, o.failed, o.branch IS NOT DISTINCT FROM $2 AS here FROM suite_runs o
         WHERE o.suite_id = s.id AND o.status IN ('passed', 'failed')
           AND (o.branch IS NOT DISTINCT FROM $2 OR o.branch = s.default_branch)
         ORDER BY (o.branch IS NOT DISTINCT FROM $2) DESC, o.id DESC LIMIT 1
       ) r
       WHERE s.id = $1"#,
    suite,
    branch,
  )
  .fetch_optional(&mut *conn)
  .await?;
  let Some(previous) = previous.filter(|previous| previous.failed > 0) else {
    return Ok(None);
  };
  let failed = sqlx::query_scalar!(
    r#"SELECT DISTINCT t.stable_id AS "stable_id!" FROM test_results r JOIN tests t ON t.id = r.test_id
       WHERE r.suite_run_id = $1 AND r.final AND r.status IN ('failed', 'timed_out', 'interrupted')"#,
    previous.id,
  )
  .fetch_all(&mut *conn)
  .await?;
  Ok(Some((previous.id, failed.into_iter().collect())))
}

/// Which of the run's tests go first, as [`failed_before`] picks them,
/// recording how many and from which run.
async fn prioritize(conn: &mut sqlx::PgConnection, id: Uuid, suite: Uuid, run: &NewRun) -> sqlx::Result<Vec<bool>> {
  let before = failed_before(conn, suite, run.ci.branch.as_deref()).await?;
  let first: Vec<bool> = run
    .tests
    .iter()
    .map(|test| {
      before
        .as_ref()
        .is_some_and(|(_, failed)| failed.contains(&test.stable_id))
    })
    .collect();
  let ahead = first.iter().filter(|first| **first).count();
  if let Some((from, _)) = before.filter(|_| ahead > 0) {
    sqlx::query!(
      "UPDATE suite_runs SET prioritized = $2, prioritized_from = $3 WHERE id = $1",
      id,
      i32::try_from(ahead).unwrap_or(i32::MAX),
      from,
    )
    .execute(&mut *conn)
    .await?;
  }
  Ok(first)
}

/// The run's row, `None` when its CI build already has a run doing the
/// same work.
async fn insert_run(
  conn: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  run: &NewRun,
  suite: Uuid,
) -> sqlx::Result<Option<Uuid>> {
  let (created_by, api_key) = actor_ids(&access.actor);
  let (trust_policy, claims) = match &access.actor {
    Actor::ApiKey {
      federation: Some(federation),
      ..
    } => (Some(federation.policy), Some(Value::Object(federation.claims.clone()))),
    _ => (None, None),
  };
  let (settings, ci) = (&run.settings, &run.ci);
  sqlx::query_scalar!(
    "INSERT INTO suite_runs (org_id, project_id, environment_id, location_id, mode, manifest, listing, workdir, suite_id,
                             ci_provider, repository, branch, commit_sha, build_id, build_attempt, build_url, labels,
                             browser, max_failures, retries, workers, env_names, total, created_by, api_key_id, config,
                             trust_policy_id, oidc_claims, tunnel_id, skip_web_server, message, pull_request, trigger,
                             fingerprint, rerun_of, only_failed)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23,
             $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34, $35, $36)
     ON CONFLICT (project_id, build_id, build_attempt, fingerprint) WHERE build_id IS NOT NULL DO NOTHING
     RETURNING id",
    access.org_id,
    run.project,
    run.environment,
    run.location,
    settings.mode.as_str(),
    settings.manifest,
    settings.listing,
    settings.workdir,
    suite,
    ci.provider,
    ci.repository,
    ci.branch,
    ci.commit,
    ci.build_id,
    ci.attempt.unwrap_or(1),
    ci.url,
    &settings.labels,
    settings.browser.as_str(),
    settings.max_failures,
    settings.retries,
    settings.workers,
    &settings.env,
    i32::try_from(run.tests.len()).unwrap_or(i32::MAX),
    created_by,
    api_key,
    settings.config,
    trust_policy,
    claims,
    run.tunnel,
    run.skip_web_server,
    ci.message,
    ci.pull_request,
    ci.trigger.as_deref().unwrap_or("local"),
    run.fingerprint,
    run.rerun_of,
    settings.only.is_some(),
  )
  .fetch_optional(&mut *conn)
  .await
}

/// Inserts the run, its tests' identities and its units with their jobs.
/// `None` when its CI build already has a run doing the same work,
/// inserted in between.
async fn queue_run(
  conn: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  run: &NewRun,
) -> ApiResult<Option<(Uuid, usize)>> {
  let suite = suite_of(conn, access, run).await?;
  let Some(id) = insert_run(conn, access, run, suite).await? else {
    return Ok(None);
  };
  let settings = &run.settings;
  let (created_by, _) = actor_ids(&access.actor);
  let ids = results::upsert_tests(conn, access.org_id, run.project, &run.source, None, &run.tests).await?;
  let test_ids: Vec<Uuid> = ids.values().copied().collect();
  sqlx::query!(
    "UPDATE suite_runs SET muted = ARRAY(SELECT test_id FROM test_mutes WHERE test_id = ANY($2) AND until > now())
     WHERE id = $1",
    id,
    &test_ids,
  )
  .execute(&mut *conn)
  .await?;
  let durations = suites::expected_durations(conn, run.project, &run.source, &run.tests).await?;
  let items: Vec<(Option<&str>, u64)> = run
    .tests
    .iter()
    .zip(&durations)
    .map(|(test, ms)| (test.group_key.as_deref(), *ms))
    .collect();
  let first = prioritize(conn, id, suite, run).await?;
  let planned = suites::plan_first(&items, &first, run.unit_ms);
  let queue = RunQueue {
    run: id,
    org: access.org_id,
    project: access.project_id,
    location: run.location,
    browser: settings.browser.as_str().to_owned(),
    labels: settings.labels.clone(),
    created_by,
  };
  let retries = settings.retries.and_then(|n| u32::try_from(n).ok());
  let workers = u16::try_from(settings.workers).unwrap_or(1);
  for unit in &planned {
    let members: Vec<&ListedTest> = unit.tests.iter().map(|at| &run.tests[*at]).collect();
    let test_ids: Vec<Uuid> = members
      .iter()
      .filter_map(|test| ids.get(&test.stable_id).copied())
      .collect();
    let timeout = suites::unit_timeout_ms(&members, retries, workers);
    suites::enqueue_unit(conn, &queue, &test_ids, unit.expected_ms, timeout, 1, None).await?;
  }
  wake_location(&mut *conn, run.location).await?;
  Ok(Some((id, planned.len())))
}

/// Start a suite run.
///
/// Starts a suite run: its tests are grouped into units that the
/// location's workers take as they free up. A CI build and attempt that
/// already has a run doing the same work gets it back (`200`), so a
/// retried step does not run the suite twice.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs", tag = "suites", params(("org" = String, Path), ("project" = String, Path)),
  request_body = SuiteRunRequest,
  responses((status = 201, body = SuiteRun), (status = 200, body = SuiteRun)))]
async fn create_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(mut request): Json<SuiteRunRequest>,
) -> ApiResult<(StatusCode, Json<SuiteRun>)> {
  access.allow(ProjectAction::SuitesRun)?;
  let mut ci = verified_ci(&access.actor, ci_of(std::mem::take(&mut request.ci))?);
  if let Some(previous) = request.rerun_of {
    rerun_ci(&state, &access, previous, &mut ci).await?;
  }
  let run = new_run(&state, &access, request, ci).await?;
  if let Some(existing) = run.settled_by {
    return Ok((StatusCode::OK, Json(load(&state, &access, existing).await?)));
  }
  if let Some(existing) = existing_build(&state, &run).await? {
    return Ok((StatusCode::OK, Json(load(&state, &access, existing).await?)));
  }
  let mut tx = state.db.begin().await?;
  let Some((id, units)) = queue_run(&mut tx, &access, &run).await? else {
    // Another request for the same build got there first.
    drop(tx);
    let existing = existing_build(&state, &run)
      .await?
      .ok_or(ApiError::NotFound("suite run"))?;
    return Ok((StatusCode::OK, Json(load(&state, &access, existing).await?)));
  };
  audit::record(
    &mut *tx,
    &access,
    "suites.started",
    id,
    json!({ "tests": run.tests.len(), "units": units, "manifest": run.settings.manifest, "branch": run.ci.branch,
            "commit": run.ci.commit, "buildId": run.ci.build_id, "source": run.source }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(run.project),
    EventKind::SuiteUpdated,
    json!({ "suiteRunId": id, "status": "running" }),
  )
  .await?;
  tx.commit().await?;
  metrics::counter!("ferricheck_suite_units_queued_total").increment(units as u64);
  Ok((StatusCode::CREATED, Json(load(&state, &access, id).await?)))
}

/// A rerun tests the commit the run it repeats did: what CI said of that
/// run fills in what the rerun's own request leaves out, its build aside.
async fn rerun_ci(state: &AppState, access: &ProjectAccess, previous: Uuid, ci: &mut SuiteCi) -> ApiResult<()> {
  let Some(row) = sqlx::query!(
    "SELECT ci_provider, repository, branch, commit_sha, message, pull_request FROM suite_runs
     WHERE id = $1 AND project_id = $2",
    previous,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(());
  };
  if ci.build_id.is_none() {
    ci.provider = ci.provider.take().or(row.ci_provider);
    ci.repository = ci.repository.take().or(row.repository);
    ci.branch = ci.branch.take().or(row.branch);
    ci.commit = ci.commit.take().or(row.commit_sha);
    ci.message = ci.message.take().or(row.message);
    ci.pull_request = ci.pull_request.or(row.pull_request);
  }
  Ok(())
}

/// The run a CI build and attempt already has for the same work.
async fn existing_build(state: &AppState, run: &NewRun) -> ApiResult<Option<Uuid>> {
  let Some(build) = &run.ci.build_id else {
    return Ok(None);
  };
  Ok(
    sqlx::query_scalar!(
      "SELECT id FROM suite_runs WHERE project_id = $1 AND build_id = $2 AND build_attempt = $3 AND fingerprint = $4",
      run.project,
      build,
      run.ci.attempt.unwrap_or(1),
      run.fingerprint,
    )
    .fetch_optional(&state.db)
    .await?,
  )
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteRunFilter {
  /// One suite's runs.
  pub suite: Option<Uuid>,
  /// Branches starting with this.
  pub branch: Option<String>,
  /// Commits starting with this.
  pub commit: Option<String>,
  /// `push`, `pull_request`, `schedule`, `manual` or `local`.
  pub trigger: Option<String>,
  /// `running`, `passed`, `failed`, `not_judged` or `cancelled`.
  pub status: Option<String>,
  /// `chromium`, `firefox`, `webkit` or `lightpanda`.
  pub browser: Option<String>,
  /// Exact CI build id.
  pub build_id: Option<String>,
}

/// List suite runs.
///
/// The project's recent suite runs, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), Cursor, SuiteRunFilter), responses((status = 200, body = Page<SuiteRunSummary>)))]
async fn list_suite_runs(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<SuiteRunFilter>,
) -> ApiResult<Json<Page<SuiteRunSummary>>> {
  Ok(Json(
    suite_runs(&state, &access, &Within::project(&access), &cursor, &filter).await?,
  ))
}

/// List suite runs across projects.
///
/// The recent suite runs of every project the caller reaches, or of those
/// `project` names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/suite-runs", tag = "suites",
  params(("org" = String, Path), Cursor, SuiteRunFilter, ProjectFacet), responses((status = 200, body = Page<SuiteRunSummary>)))]
async fn list_org_suite_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<SuiteRunFilter>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<SuiteRunSummary>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(suite_runs(&state, &access, &within, &cursor, &filter).await?))
}

/// `text` as a `LIKE` prefix that matches it literally.
fn prefix(text: Option<&str>) -> Option<String> {
  text.map(str::trim).filter(|text| !text.is_empty()).map(|text| {
    format!(
      "{}%",
      text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
    )
  })
}

async fn suite_runs(
  state: &AppState,
  access: &OrgAccess,
  within: &Within,
  cursor: &Cursor,
  filter: &SuiteRunFilter,
) -> ApiResult<Page<SuiteRunSummary>> {
  let limit = cursor.limit();
  let browser = filter.browser.as_deref().map(str::trim).filter(|s| !s.is_empty());
  let build_id = filter.build_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let ids = sqlx::query_scalar::<_, Uuid>(
    "SELECT r.id FROM suite_runs r JOIN projects p ON p.id = r.project_id
     WHERE ($6::uuid IS NULL OR p.org_id = $6) AND p.deleted_at IS NULL
       AND ($1::uuid[] IS NULL OR r.project_id = ANY($1)) AND r.id < $2
       AND ($3::text IS NULL OR r.branch LIKE $3) AND ($4::text IS NULL OR r.status = $4)
       AND ($7::uuid IS NULL OR r.suite_id = $7) AND ($8::text IS NULL OR r.commit_sha LIKE $8)
       AND ($9::text IS NULL OR r.trigger = $9)
       AND ($10::text IS NULL OR r.browser = $10)
       AND ($11::text IS NULL OR r.build_id = $11)
     ORDER BY r.id DESC LIMIT $5",
  )
  .bind(within.projects())
  .bind(cursor.before())
  .bind(prefix(filter.branch.as_deref()))
  .bind(filter.status.as_deref().filter(|s| !s.is_empty()))
  .bind(limit + 1)
  .bind(within.org())
  .bind(filter.suite)
  .bind(prefix(filter.commit.as_deref()))
  .bind(filter.trigger.as_deref().filter(|s| !s.is_empty()))
  .bind(browser)
  .bind(build_id)
  .fetch_all(&state.db)
  .await?;
  let summaries = summaries(state, access, within, &ids).await?;
  Ok(Page::from_overfetch(summaries, limit, |run| run.id))
}

/// A run as [`summaries`] reads it, with a running run's counts so far.
struct SummaryRow {
  id: Uuid,
  project_id: Uuid,
  project_slug: String,
  suite_id: Uuid,
  suite_name: String,
  source: String,
  environment: Option<String>,
  location_id: Uuid,
  location: String,
  location_name: String,
  mode: String,
  ci_provider: Option<String>,
  repository: Option<String>,
  branch: Option<String>,
  commit_sha: Option<String>,
  message: Option<String>,
  pull_request: Option<i32>,
  trigger: String,
  build_id: Option<String>,
  build_attempt: i32,
  build_url: Option<String>,
  status: String,
  reason: Option<String>,
  stopped_by: Option<String>,
  stopped_by_name: Option<String>,
  total: i32,
  passed: i32,
  failed: i32,
  flaky: i32,
  skipped: i32,
  muted_failed: i32,
  rerun_of: Option<Uuid>,
  only_failed: bool,
  prioritized: i32,
  prioritized_from: Option<Uuid>,
  browser: String,
  labels: Vec<String>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  finished_at: Option<DateTime<Utc>>,
  created_by: Option<String>,
  live_passed: Option<i64>,
  live_failed: Option<i64>,
  live_flaky: Option<i64>,
  live_skipped: Option<i64>,
  live_muted: Option<i64>,
}

fn summary_of(state: &AppState, access: &OrgAccess, row: SummaryRow) -> ApiResult<SuiteRunSummary> {
  let total = i64::from(row.total);
  let (passed, failed, flaky, skipped, muted) = match row.live_passed {
    Some(passed) => (
      passed,
      row.live_failed.unwrap_or(0),
      row.live_flaky.unwrap_or(0),
      row.live_skipped.unwrap_or(0),
      row.live_muted.unwrap_or(0),
    ),
    None => (
      i64::from(row.passed),
      i64::from(row.failed),
      i64::from(row.flaky),
      i64::from(row.skipped),
      i64::from(row.muted_failed),
    ),
  };
  let (role, can) = can_in(access, row.project_id);
  Ok(SuiteRunSummary {
    id: row.id,
    project_id: row.project_id,
    suite: SuiteRef {
      id: row.suite_id,
      name: row.suite_name,
      source: row.source.clone(),
    },
    environment: row.environment,
    location: RunLocation {
      id: row.location_id,
      slug: row.location,
      name: row.location_name,
    },
    mode: row.mode.parse().map_err(anyhow::Error::from)?,
    source: row.source,
    ci: SuiteCi {
      provider: row.ci_provider,
      repository: row.repository,
      branch: row.branch,
      commit: row.commit_sha,
      message: row.message,
      pull_request: row.pull_request,
      trigger: Some(row.trigger),
      default_branch: None,
      build_id: row.build_id,
      attempt: Some(row.build_attempt),
      url: row.build_url,
    },
    failing: row.status == "running" && failed > 0,
    status: row.status,
    reason: row.reason,
    stopped_by: row.stopped_by.map(|kind| StoppedBy {
      kind,
      name: row.stopped_by_name,
    }),
    counts: SuiteCounts {
      total,
      passed,
      failed,
      flaky,
      skipped,
      muted,
      pending: (total - passed - failed - flaky - skipped - muted).max(0),
    },
    rerun_of: row.rerun_of,
    only_failed: row.only_failed,
    prioritized: row
      .prioritized_from
      .filter(|_| row.prioritized > 0)
      .map(|from| Prioritized {
        tests: row.prioritized,
        from,
      }),
    browser: row.browser,
    labels: row.labels,
    created_at: row.created_at,
    started_at: row.started_at,
    finished_at: row.finished_at,
    created_by: row.created_by,
    url: state
      .config
      .link(&run_path(&access.slug, &row.project_slug, row.suite_id, row.id)),
    project_slug: row.project_slug,
    role,
    can,
  })
}

/// The runs `ids` among the projects `within`, in that order. A running
/// run's counts are read from its results so far, in the same query.
async fn summaries(
  state: &AppState,
  access: &OrgAccess,
  within: &Within,
  ids: &[Uuid],
) -> ApiResult<Vec<SuiteRunSummary>> {
  let rows = sqlx::query_as!(
    SummaryRow,
    r#"SELECT r.id, r.project_id, p.slug AS project_slug, r.suite_id, s.name AS suite_name, s.source,
              (SELECT e.name FROM environments e WHERE e.id = r.environment_id) AS environment,
              l.id AS location_id, l.slug AS location, l.name AS location_name, r.mode,
              r.ci_provider, r.repository, r.branch, r.commit_sha, r.message, r.pull_request, r.trigger,
              r.build_id, r.build_attempt, r.build_url, r.status, r.reason, r.stopped_by, r.stopped_by_name,
              r.total, r.passed, r.failed, r.flaky, r.skipped, r.muted_failed, r.rerun_of, r.only_failed,
              r.prioritized, r.prioritized_from, r.browser, r.labels,
              r.created_at, r.started_at, r.finished_at,
              coalesce((SELECT coalesce(u.name, u.email) FROM users u WHERE u.id = r.created_by),
                       (SELECT k.name FROM api_keys k WHERE k.id = r.api_key_id)) AS created_by,
              live.passed AS "live_passed?", live.failed AS "live_failed?", live.flaky AS "live_flaky?",
              live.skipped AS "live_skipped?", live.muted AS "live_muted?"
       FROM unnest($1::uuid[]) WITH ORDINALITY AS x(id, n)
       JOIN suite_runs r ON r.id = x.id
       JOIN suites s ON s.id = r.suite_id
       JOIN projects p ON p.id = r.project_id
       JOIN locations l ON l.id = r.location_id
       LEFT JOIN LATERAL (
         SELECT count(*) FILTER (WHERE latest = 'passed' AND NOT failed_once) AS passed,
                count(*) FILTER (WHERE latest = 'passed' AND failed_once) AS flaky,
                count(*) FILTER (WHERE settled AND latest IN ('failed', 'timed_out', 'interrupted')
                                   AND test_id <> ALL(r.muted)) AS failed,
                count(*) FILTER (WHERE settled AND latest IN ('failed', 'timed_out', 'interrupted')
                                   AND test_id = ANY(r.muted)) AS muted,
                count(*) FILTER (WHERE latest = 'skipped') AS skipped
         FROM (SELECT test_id, bool_or(status IN ('failed', 'timed_out')) AS failed_once,
                      (array_agg(status ORDER BY delivery DESC, attempt DESC))[1] AS latest, bool_or(final) AS settled
               FROM test_results WHERE suite_run_id = r.id GROUP BY test_id) t
       ) live ON r.status = 'running'
       WHERE ($2::uuid[] IS NULL OR r.project_id = ANY($2)) AND ($3::uuid IS NULL OR p.org_id = $3)
       ORDER BY x.n"#,
    ids,
    within.projects(),
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  rows.into_iter().map(|row| summary_of(state, access, row)).collect()
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<SuiteRun> {
  let summary = summaries(state, access, &Within::project(access), &[id])
    .await?
    .pop()
    .ok_or(ApiError::NotFound("suite run"))?;
  let run = sqlx::query!(
    r#"SELECT r.manifest, r.workdir, r.config, r.max_failures, r.retries, r.workers, r.env_names, r.fingerprint,
              t.id AS "tunnel_id?", t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?",
              tp.id AS "policy_id?", tp.name AS "policy_name?",
              b.id AS "baseline_id?", b.status AS "baseline_status?", b.branch AS baseline_branch,
              b.commit_sha AS baseline_commit, b.message AS baseline_message,
              b.created_at AS "baseline_created_at?", b.finished_at AS baseline_finished_at
       FROM suite_runs r
       LEFT JOIN tunnels t ON t.id = r.tunnel_id
       LEFT JOIN trust_policies tp ON tp.id = r.trust_policy_id
       LEFT JOIN LATERAL (
         SELECT o.id, o.status, o.branch, o.commit_sha, o.message, o.created_at, o.finished_at
         FROM suite_runs o JOIN suites s ON s.id = o.suite_id
         WHERE o.suite_id = r.suite_id AND o.id < r.id AND o.branch = s.default_branch
           AND o.status IN ('passed', 'failed')
         ORDER BY o.id DESC LIMIT 1
       ) b ON true
       WHERE r.id = $1"#,
    id
  )
  .fetch_one(&state.db)
  .await?;
  let units = sqlx::query!(
    "SELECT id, ordinal, status, cardinality(tests) AS tests, expected_ms, delivery, replaces, runner_id, runner_name,
            exit_code, cause, error, started_at, finished_at
     FROM suite_units WHERE suite_run_id = $1 ORDER BY ordinal",
    id
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|unit| SuiteUnit {
    id: unit.id,
    ordinal: unit.ordinal,
    status: unit.status,
    tests: unit.tests.and_then(|n| usize::try_from(n).ok()).unwrap_or(0),
    planned_ms: unit.expected_ms,
    delivery: unit.delivery,
    replaces: unit.replaces,
    runner_id: unit.runner_id,
    runner: unit.runner_name,
    exit_code: unit.exit_code,
    cause: unit.cause,
    error: unit.error,
    started_at: unit.started_at,
    finished_at: unit.finished_at,
  })
  .collect();
  let visual = crate::api::visual::summary(state, access.project_id, Some(id), None, None).await?;
  let baseline = run
    .baseline_id
    .zip(run.baseline_created_at)
    .map(|(id, created_at)| RunBrief {
      id,
      status: run.baseline_status.clone().unwrap_or_default(),
      failing: false,
      branch: run.baseline_branch,
      commit: run.baseline_commit,
      message: run.baseline_message,
      created_at,
      finished_at: run.baseline_finished_at,
    });
  Ok(SuiteRun {
    visual_url: state.config.link(&format!(
      "{}/visual",
      run_path(&access.slug, &access.project_slug, summary.suite.id, id)
    )),
    visual: (visual.total > 0).then_some(visual),
    summary,
    manifest: run.manifest,
    workdir: run.workdir,
    config: run.config,
    fingerprint: run.fingerprint,
    trust_policy: run
      .policy_id
      .zip(run.policy_name)
      .map(|(id, name)| SuiteRunPolicy { id, name }),
    baseline,
    max_failures: run.max_failures,
    retries: run.retries,
    workers: run.workers,
    env: run.env_names,
    units,
    tunnel: run
      .tunnel_id
      .zip(run.tunnel_name)
      .map(|(id, name)| crate::api::tunnels::TunnelRef {
        id,
        name,
        ephemeral: run.tunnel_ephemeral.unwrap_or(false),
      }),
  })
}

fn about(event: &Event, run: Uuid) -> bool {
  event.kind == EventKind::SuiteUpdated && event.data["suiteRunId"].as_str() == Some(run.to_string().as_str())
}

/// Get a suite run.
///
/// A suite run with its units. With `waitSeconds` the answer waits until
/// the run has a verdict.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), Wait), responses((status = 200, body = SuiteRun)))]
async fn get_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(wait): Query<Wait>,
) -> ApiResult<Json<SuiteRun>> {
  let (_, _, id) = path;
  let run = wait::until(
    &state,
    access.org_id,
    &wait,
    || load(&state, &access, id),
    |run: &SuiteRun| run.summary.status != "running",
    |event, _| about(event, id),
  )
  .await?;
  Ok(Json(run))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CancelSuiteRun {
  /// The CI job running `ferricheck run` was cancelled.
  #[serde(default)]
  pub ci: bool,
}

/// Cancel a suite run.
///
/// Stops a run: no more units are handed out, and the workers running its
/// units are told to stop at once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/cancel", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body(content = Option<CancelSuiteRun>),
  responses((status = 200, body = SuiteRun)))]
async fn cancel_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  body: Option<Json<CancelSuiteRun>>,
) -> ApiResult<Json<SuiteRun>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let ci = body.is_some_and(|Json(body)| body.ci);
  let status = sqlx::query_scalar!(
    "SELECT status FROM suite_runs WHERE id = $1 AND project_id = $2",
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("suite run"))?;
  if status == "running" {
    let name = sqlx::query_scalar!(
      "SELECT coalesce((SELECT name FROM users WHERE id = $1), (SELECT name FROM api_keys WHERE id = $2))",
      access.actor.user_id(),
      access.actor.key_id(),
    )
    .fetch_one(&state.db)
    .await?
    .unwrap_or_default();
    let (by, reason) = match &access.actor {
      _ if ci => (Stopper::Ci, "Cancelled by CI.".to_owned()),
      Actor::ApiKey { .. } => (Stopper::ApiKey(&name), format!("Cancelled by the API key {name}.")),
      _ => (Stopper::Person(&name), format!("Cancelled by {name}.")),
    };
    let mut tx = state.db.begin().await?;
    suites::stop(&mut tx, id, Some("cancelled"), &reason, Some(by)).await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(access.project_id),
      EventKind::SuiteUpdated,
      json!({ "suiteRunId": id, "status": "cancelled" }),
    )
    .await?;
    audit::record(&mut *tx, &access, "suites.cancelled", id, json!({ "ci": ci })).await?;
    tx.commit().await?;
  }
  Ok(Json(load(&state, &access, id).await?))
}

/// An artifact of a result, without its storage key.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResultArtifact {
  pub name: String,
  /// The attachment's own name in ferridriver (`trace`, `video`,
  /// `screenshot-on-failure`, `error-context`).
  #[serde(default)]
  pub attachment: String,
  pub content_type: String,
  pub size: u64,
  pub kind: Option<ArtifactKind>,
  /// When a video is deleted; the rest go with the run.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteResult {
  pub id: Uuid,
  /// Its place among the run's results, in the order they were recorded.
  pub seq: i64,
  pub test_id: Uuid,
  pub stable_id: String,
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  /// The unit's ordinal.
  pub unit: i32,
  pub delivery: i16,
  /// 0 for the first try, then each retry.
  pub attempt: i16,
  /// No retry follows it.
  pub r#final: bool,
  /// `passed`, `failed`, `timed_out`, `skipped` or `interrupted`.
  pub status: String,
  pub duration_ms: i32,
  pub error: Option<String>,
  pub artifacts: Vec<ResultArtifact>,
  pub runner: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ResultsQuery {
  /// Results after this `seq`; the last answer's `seq` to page on.
  pub after: Option<i64>,
  pub limit: Option<i64>,
  /// Hold the request until a result arrives or the run ends, for up to
  /// this many seconds (at most 25).
  pub wait_seconds: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteResults {
  pub items: Vec<SuiteResult>,
  /// The last result's `seq`, to ask for what comes after.
  pub seq: i64,
  pub status: String,
  pub counts: SuiteCounts,
}

pub(super) fn artifacts_of(value: Value) -> Vec<ResultArtifact> {
  serde_json::from_value(value).unwrap_or_default()
}

/// Follow a suite run's results.
///
/// Results as they are recorded, oldest first, for following a run live.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ResultsQuery), responses((status = 200, body = SuiteResults)))]
async fn suite_run_results(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<ResultsQuery>,
) -> ApiResult<Json<SuiteResults>> {
  let (_, _, id) = path;
  let after = query.after.unwrap_or(0);
  let limit = query.limit.unwrap_or(MAX_RESULTS_PAGE).clamp(1, MAX_RESULTS_PAGE);
  let wait = Wait {
    wait_seconds: query.wait_seconds,
  };
  let read = || async {
    let summary = summaries(&state, &access, &Within::project(&access), &[id])
      .await?
      .pop()
      .ok_or(ApiError::NotFound("suite run"))?;
    let rows = sqlx::query!(
      r#"SELECT r.id, r.seq, r.test_id, t.stable_id, t.title_path, t.file, t.line, u.ordinal, r.delivery, r.attempt,
                r.final, r.status, r.duration_ms, r.error, r.artifacts, r.runner_name, r.created_at
         FROM test_results r JOIN tests t ON t.id = r.test_id JOIN suite_units u ON u.id = r.suite_unit_id
         WHERE r.suite_run_id = $1 AND r.seq > $2 ORDER BY r.seq LIMIT $3"#,
      id,
      after,
      limit,
    )
    .fetch_all(&state.db)
    .await?;
    let items: Vec<SuiteResult> = rows
      .into_iter()
      .map(|row| SuiteResult {
        id: row.id,
        seq: row.seq,
        test_id: row.test_id,
        stable_id: row.stable_id,
        title_path: row.title_path,
        file: row.file,
        line: row.line,
        unit: row.ordinal,
        delivery: row.delivery,
        attempt: row.attempt,
        r#final: row.r#final,
        status: row.status,
        duration_ms: row.duration_ms,
        error: row.error,
        artifacts: artifacts_of(row.artifacts),
        runner: row.runner_name,
        created_at: row.created_at,
      })
      .collect();
    Ok::<_, ApiError>(SuiteResults {
      seq: items.last().map_or(after, |item| item.seq),
      items,
      status: summary.status,
      counts: summary.counts,
    })
  };
  let results = wait::until(
    &state,
    access.org_id,
    &wait,
    read,
    |results: &SuiteResults| !results.items.is_empty() || results.status != "running",
    |event, _| about(event, id),
  )
  .await?;
  Ok(Json(results))
}

#[derive(sqlx::FromRow)]
struct SuiteAttemptQueryRow {
  id: Uuid,
  test_id: Uuid,
  ordinal: i32,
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
  artifacts: Value,
  runner_name: Option<String>,
}

#[derive(sqlx::FromRow)]
struct TriageRow {
  test_id: Uuid,
  category: Option<String>,
  issue_url: Option<String>,
  note: Option<String>,
  updated_by_name: Option<String>,
  updated_at: DateTime<Utc>,
}

impl TriageRow {
  fn into_triage(self) -> TestTriage {
    TestTriage {
      category: self.category.as_deref().and_then(TriageCategory::from_db),
      issue_url: self.issue_url,
      note: self.note,
      updated_by: self.updated_by_name,
      updated_at: self.updated_at,
    }
  }
}

/// Loads every test of a suite run with its attempts, folded outcome, mute
/// status, triage, and (optionally) comparison against the run's baseline.
async fn load_run_tests(state: &AppState, id: Uuid, with_baseline: bool) -> ApiResult<Vec<SuiteTest>> {
  let tests = sqlx::query_as!(
    ListedRow,
    r#"SELECT t.id, t.stable_id, t.title_path, t.file, t.line, t.tags, t.config_project
       FROM tests t
       WHERE t.id IN (SELECT DISTINCT unnest(tests) FROM suite_units WHERE suite_run_id = $1)
       ORDER BY t.file, t.line NULLS LAST, t.title_path"#,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let attempts = sqlx::query_as::<_, SuiteAttemptQueryRow>(
    "SELECT r.id, r.test_id, u.ordinal, r.location_id, r.delivery, r.attempt, r.final, r.status, r.duration_ms,
            r.started_at, r.worker_index, r.error, r.artifacts, r.runner_name
     FROM test_results r JOIN suite_units u ON u.id = r.suite_unit_id
     WHERE r.suite_run_id = $1 ORDER BY r.delivery, r.attempt, r.seq",
  )
  .bind(id)
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| AttemptRow {
    test_id: row.test_id,
    r#final: row.is_final,
    attempt: SuiteAttempt {
      result_id: row.id,
      unit: Some(row.ordinal),
      run_id: None,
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
  let run = sqlx::query!(
    r#"SELECT r.muted,
              (SELECT o.id FROM suite_runs o JOIN suites s ON s.id = o.suite_id
               WHERE o.suite_id = r.suite_id AND o.id < r.id AND o.branch = s.default_branch
                 AND o.status IN ('passed', 'failed')
               ORDER BY o.id DESC LIMIT 1) AS baseline
       FROM suite_runs r WHERE r.id = $1"#,
    id,
  )
  .fetch_one(&state.db)
  .await?;
  let baseline: Option<HashMap<Uuid, bool>> = match run.baseline.filter(|_| with_baseline) {
    Some(baseline) => Some(
      sqlx::query!(
        r#"SELECT test_id, bool_or(final AND status IN ('failed', 'timed_out', 'interrupted'))
                    AND NOT bool_or(status = 'passed') AS "failed!"
           FROM test_results WHERE suite_run_id = $1 GROUP BY test_id"#,
        baseline,
      )
      .fetch_all(&state.db)
      .await?
      .into_iter()
      .map(|row| (row.test_id, row.failed))
      .collect(),
    ),
    None => None,
  };
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let mut triages: HashMap<Uuid, TestTriage> = sqlx::query_as::<_, TriageRow>(
    "SELECT test_id, category, issue_url, note, updated_by_name, updated_at
     FROM suite_test_triage
     WHERE suite_run_id = $1",
  )
  .bind(id)
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| (row.test_id, row.into_triage()))
  .collect();
  let mut tests = fold_tests(tests, attempts, None);
  for test in &mut tests {
    test.muted = run.muted.contains(&test.test_id);
    if test.muted && test.outcome == "failed" {
      "muted".clone_into(&mut test.outcome);
    }
    test.on_baseline = baseline.as_ref().map(|baseline| {
      match baseline.get(&test.test_id) {
        Some(true) => "failed",
        Some(false) => "passed",
        None => "absent",
      }
      .to_owned()
    });
    test.triage = triages.remove(&test.test_id);
  }
  Ok(tests)
}

/// Paginated list of a suite run's tests with a triage summary across all
/// failed, flaky, and muted tests of the run.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunTestsPage {
  pub items: Vec<SuiteTest>,
  pub next_cursor: Option<Uuid>,
  pub triage_summary: TriageSummary,
}

/// List a suite run's tests.
///
/// Every test of a run with its attempts, folded into how it ended.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests", tag = "suites",
  params(crate::api::types::Cursor, ("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), TestsQuery),
  responses((status = 200, body = SuiteRunTestsPage)))]
async fn suite_run_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<TestsQuery>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<SuiteRunTestsPage>> {
  let (_, _, id) = path;
  visible_run(&state, &access, id).await?;
  let wanted: Option<BTreeSet<&str>> = query
    .outcome
    .as_deref()
    .map(|list| list.split(',').map(str::trim).filter(|s| !s.is_empty()).collect());
  let mut tests = load_run_tests(&state, id, true).await?;
  let triage_summary = TriageSummary::from_tests(&tests);
  tests.retain(|test| {
    wanted
      .as_ref()
      .is_none_or(|wanted| wanted.contains(test.outcome.as_str()))
  });
  let page = Page::after(tests, &cursor, |item| item.test_id);
  Ok(Json(SuiteRunTestsPage {
    items: page.items,
    next_cursor: page.next_cursor,
    triage_summary,
  }))
}

/// Validates a triage issue URL: must be `http://` or `https://` with a host
/// and at most 2000 characters. Empty/whitespace input clears the field.
fn validate_issue_url(value: Option<String>) -> ApiResult<Option<String>> {
  let Some(trimmed) = value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) else {
    return Ok(None);
  };
  if trimmed.chars().count() > 2000 {
    return Err(ApiError::invalid(
      "issueUrl",
      "issueUrl must be at most 2000 characters",
    ));
  }
  if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
    return Err(ApiError::invalid(
      "issueUrl",
      "issueUrl must not contain whitespace or control characters",
    ));
  }
  let after_scheme = trimmed
    .split_once("://")
    .map(|(_, rest)| rest)
    .ok_or_else(|| ApiError::invalid("issueUrl", "issueUrl must be an http or https URL with a host"))?;
  if after_scheme.is_empty() || after_scheme.starts_with('/') || after_scheme.starts_with('\\') {
    return Err(ApiError::invalid(
      "issueUrl",
      "issueUrl must be an http or https URL with a host",
    ));
  }
  let parsed = url::Url::parse(&trimmed)
    .map_err(|_| ApiError::invalid("issueUrl", "issueUrl must be a valid http or https URL"))?;
  if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
    return Err(ApiError::invalid(
      "issueUrl",
      "issueUrl must be an http or https URL with a host",
    ));
  }
  // Ensure lowercase http(s):// prefix so Postgres's `^https?://` check always matches.
  let normalized = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
    trimmed
  } else {
    parsed.to_string()
  };
  if normalized.chars().count() > 2000 {
    return Err(ApiError::invalid(
      "issueUrl",
      "issueUrl must be at most 2000 characters",
    ));
  }
  Ok(Some(normalized))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpsertTriageInput {
  pub category: Option<TriageCategory>,
  pub issue_url: Option<String>,
  pub note: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TriageResponse {
  pub triage: Option<TestTriage>,
}

async fn suite_run_for_triage(state: &AppState, access: &ProjectAccess, run_id: Uuid) -> ApiResult<Uuid> {
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query_scalar::<_, Uuid>("SELECT suite_id FROM suite_runs WHERE id = $1 AND project_id = $2")
    .bind(run_id)
    .bind(access.project_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("suite run"))
}

async fn apply_single_triage(
  tx: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  run_id: Uuid,
  test_id: Uuid,
  category: Option<TriageCategory>,
  issue_url: Option<&str>,
  note: Option<&str>,
) -> ApiResult<Option<TestTriage>> {
  if category.is_none() && issue_url.is_none() && note.is_none() {
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    sqlx::query("DELETE FROM suite_test_triage WHERE suite_run_id = $1 AND test_id = $2")
      .bind(run_id)
      .bind(test_id)
      .execute(&mut *tx)
      .await?;
    audit::record(
      &mut *tx,
      access,
      "suite_test.triage_cleared",
      run_id,
      json!({ "suiteRunId": run_id, "testId": test_id }),
    )
    .await?;
    return Ok(None);
  }
  let category_str = category.map(TriageCategory::as_str);
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let row = sqlx::query_as::<_, TriageRow>(
    "INSERT INTO suite_test_triage
       (suite_run_id, test_id, org_id, category, issue_url, note, updated_by, api_key_id, updated_by_name, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
             coalesce((SELECT coalesce(name, email) FROM users WHERE id = $7),
                      (SELECT name FROM api_keys WHERE id = $8)),
             now())
     ON CONFLICT (suite_run_id, test_id) DO UPDATE
       SET category = EXCLUDED.category,
           issue_url = EXCLUDED.issue_url,
           note = EXCLUDED.note,
           updated_by = EXCLUDED.updated_by,
           api_key_id = EXCLUDED.api_key_id,
           updated_by_name = EXCLUDED.updated_by_name,
           updated_at = now()
     RETURNING test_id, category, issue_url, note, updated_by_name, updated_at",
  )
  .bind(run_id)
  .bind(test_id)
  .bind(access.org_id)
  .bind(category_str)
  .bind(issue_url)
  .bind(note)
  .bind(access.actor.user_id())
  .bind(access.actor.key_id())
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    access,
    "suite_test.triaged",
    run_id,
    json!({
      "suiteRunId": run_id,
      "testId": test_id,
      "category": category_str,
      "hasIssueUrl": issue_url.is_some(),
      "hasNote": note.is_some(),
    }),
  )
  .await?;
  Ok(Some(row.into_triage()))
}

/// Set or clear failure triage for a test in a suite run.
///
/// Records a classification category, linked issue URL, or investigation note
/// on a single test within a suite run. Passing all three fields as empty/null
/// clears the triage record.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/{test_id}/triage", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("test_id" = Uuid, Path)),
  request_body = UpsertTriageInput,
  responses((status = 200, body = TriageResponse)))]
async fn upsert_test_triage(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
  Json(input): Json<UpsertTriageInput>,
) -> ApiResult<Json<TriageResponse>> {
  let (_, _, run_id, test_id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let issue_url = validate_issue_url(input.issue_url)?;
  let note = optional_text("note", input.note, 1000)?;
  let suite_id = suite_run_for_triage(&state, &access, run_id).await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let in_run = sqlx::query_scalar::<_, bool>(
    "SELECT EXISTS (
       SELECT 1 FROM suite_units u
       JOIN tests t ON t.id = $2
       WHERE u.suite_run_id = $1 AND $2 = ANY(u.tests) AND t.project_id = $3
     )",
  )
  .bind(run_id)
  .bind(test_id)
  .bind(access.project_id)
  .fetch_one(&state.db)
  .await?;
  if !in_run {
    return Err(ApiError::NotFound("test"));
  }
  let mut tx = state.db.begin().await?;
  let triage = apply_single_triage(
    &mut tx,
    &access,
    run_id,
    test_id,
    input.category,
    issue_url.as_deref(),
    note.as_deref(),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": suite_id, "suiteRunId": run_id, "testId": test_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(TriageResponse { triage }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkTriageInput {
  /// Suite run tests to classify, 1 to 200 unique ids.
  pub test_ids: Vec<Uuid>,
  /// Category to apply, or `null` to clear category without wiping notes or issue URLs.
  pub category: Option<TriageCategory>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkTriageResult {
  pub updated: usize,
}

async fn apply_bulk_triage(
  tx: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  run_id: Uuid,
  test_ids: &[Uuid],
  category: Option<TriageCategory>,
) -> ApiResult<u64> {
  if let Some(category) = category {
    let category_str = category.as_str();
    // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
    let updated = sqlx::query(
      "INSERT INTO suite_test_triage
         (suite_run_id, test_id, org_id, category, updated_by, api_key_id, updated_by_name, updated_at)
       SELECT $1, test_id, $3, $4, $5, $6,
              coalesce((SELECT coalesce(name, email) FROM users WHERE id = $5),
                       (SELECT name FROM api_keys WHERE id = $6)),
              now()
       FROM unnest($2::uuid[]) AS test_id
       ON CONFLICT (suite_run_id, test_id) DO UPDATE
         SET category = EXCLUDED.category,
             updated_by = EXCLUDED.updated_by,
             api_key_id = EXCLUDED.api_key_id,
             updated_by_name = EXCLUDED.updated_by_name,
             updated_at = now()",
    )
    .bind(run_id)
    .bind(test_ids)
    .bind(access.org_id)
    .bind(category_str)
    .bind(access.actor.user_id())
    .bind(access.actor.key_id())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    return Ok(updated);
  }
  // Delete rows that have no issue_url or note first so the remaining UPDATE
  // never violates the non-empty CHECK constraint.
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let deleted = sqlx::query(
    "DELETE FROM suite_test_triage
     WHERE suite_run_id = $1 AND test_id = ANY($2)
       AND issue_url IS NULL AND note IS NULL",
  )
  .bind(run_id)
  .bind(test_ids)
  .execute(&mut *tx)
  .await?
  .rows_affected();
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let cleared = sqlx::query(
    "UPDATE suite_test_triage
     SET category = NULL,
         updated_by = $3,
         api_key_id = $4,
         updated_by_name = coalesce((SELECT coalesce(name, email) FROM users WHERE id = $3),
                                    (SELECT name FROM api_keys WHERE id = $4)),
         updated_at = now()
     WHERE suite_run_id = $1 AND test_id = ANY($2)
       AND (issue_url IS NOT NULL OR note IS NOT NULL)",
  )
  .bind(run_id)
  .bind(test_ids)
  .bind(access.actor.user_id())
  .bind(access.actor.key_id())
  .execute(&mut *tx)
  .await?
  .rows_affected();
  Ok(deleted + cleared)
}

/// Bulk-classify tests in a suite run.
///
/// Updates the triage category for up to 200 tests in a suite run without
/// overwriting existing issue URLs or notes. When `category` is `null`, rows
/// are deleted only if their issue URL and note are also empty.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/triage-bulk", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  request_body = BulkTriageInput,
  responses((status = 200, body = BulkTriageResult)))]
async fn bulk_triage_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<BulkTriageInput>,
) -> ApiResult<Json<BulkTriageResult>> {
  let (_, _, run_id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let test_ids = dedup_test_ids(input.test_ids, MAX_BULK_TEST_IDS)?;
  let suite_id = suite_run_for_triage(&state, &access, run_id).await?;
  let mut tx = state.db.begin().await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let owned = sqlx::query_scalar::<_, i64>(
    "SELECT count(DISTINCT t.id)
     FROM suite_units u
     JOIN tests t ON t.id = ANY(u.tests)
     WHERE u.suite_run_id = $1 AND t.id = ANY($2) AND t.project_id = $3",
  )
  .bind(run_id)
  .bind(&test_ids)
  .bind(access.project_id)
  .fetch_one(&mut *tx)
  .await?;
  if usize::try_from(owned).unwrap_or(0) != test_ids.len() {
    return Err(ApiError::invalid("testIds", "every test must belong to this suite run"));
  }
  let updated = apply_bulk_triage(&mut tx, &access, run_id, &test_ids, input.category).await?;
  let updated = usize::try_from(updated).unwrap_or(0);
  let action = if input.category.is_some() {
    "suite_test.triaged_bulk"
  } else {
    "suite_test.triage_cleared_bulk"
  };
  audit::record(
    &mut *tx,
    &access,
    action,
    run_id,
    json!({
      "suiteRunId": run_id,
      "count": updated,
      "testIds": test_ids,
      "category": input.category.map(TriageCategory::as_str),
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::SuiteUpdated,
    json!({ "suiteId": suite_id, "suiteRunId": run_id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(BulkTriageResult { updated }))
}

/// Refuses a run that is not the caller's project's.
async fn visible_run(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<()> {
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM suite_runs WHERE id = $1 AND project_id = $2) AS "e!""#,
    id,
    access.project_id
  )
  .fetch_one(&state.db)
  .await?;
  if found {
    Ok(())
  } else {
    Err(ApiError::NotFound("suite run"))
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteResultDetail {
  #[serde(flatten)]
  pub result: SuiteResult,
  pub error_stack: Option<String>,
  /// The attempt's steps as ferridriver reported them.
  #[schema(value_type = Vec<Object>)]
  pub steps: Value,
}

/// Get a test attempt.
///
/// One attempt with its steps.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results/{result}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("result" = Uuid, Path)),
  responses((status = 200, body = SuiteResultDetail)))]
async fn suite_result(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<Json<SuiteResultDetail>> {
  let (_, _, id, result) = path;
  visible_run(&state, &access, id).await?;
  let row = sqlx::query!(
    r#"SELECT r.id, r.seq, r.test_id, t.stable_id, t.title_path, t.file, t.line, u.ordinal, r.delivery, r.attempt,
              r.final, r.status, r.duration_ms, r.error, r.error_stack, r.steps, r.artifacts, r.runner_name,
              r.created_at
       FROM test_results r JOIN tests t ON t.id = r.test_id JOIN suite_units u ON u.id = r.suite_unit_id
       WHERE r.id = $1 AND r.suite_run_id = $2"#,
    result,
    id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("result"))?;
  Ok(Json(SuiteResultDetail {
    result: SuiteResult {
      id: row.id,
      seq: row.seq,
      test_id: row.test_id,
      stable_id: row.stable_id,
      title_path: row.title_path,
      file: row.file,
      line: row.line,
      unit: row.ordinal,
      delivery: row.delivery,
      attempt: row.attempt,
      r#final: row.r#final,
      status: row.status,
      duration_ms: row.duration_ms,
      error: row.error,
      artifacts: artifacts_of(row.artifacts),
      runner: row.runner_name,
      created_at: row.created_at,
    },
    error_stack: row.error_stack,
    steps: row.steps,
  }))
}

/// Get a test attempt's artifact.
///
/// A trace, video, screenshot or error context of one attempt. Answers byte
/// ranges, so a video seeks.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results/{result}/artifacts/{name}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("result" = Uuid, Path), ("name" = String, Path)),
  responses((status = 200, content_type = "application/octet-stream"), (status = 206, content_type = "application/octet-stream")))]
async fn result_artifact(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, _, id, result, name) = path;
  visible_run(&state, &access, id).await?;
  let artifacts = sqlx::query_scalar!(
    "SELECT artifacts FROM test_results WHERE id = $1 AND suite_run_id = $2",
    result,
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("artifact"))?;
  let artifact: Artifact = artifacts
    .as_array()
    .into_iter()
    .flatten()
    .filter(|artifact| artifact["name"] == name.as_str())
    .find_map(|artifact| <Artifact as serde::Deserialize>::deserialize(artifact).ok())
    .ok_or(ApiError::NotFound("artifact"))?;
  crate::api::runs::serve_artifact(&state, artifact, &headers).await
}

/// Maximum trace archive size fetched for deterministic locator healing (64 MiB).
const MAX_TRACE_ZIP_BYTES: usize = 64 * 1024 * 1024;
/// Maximum `.trace` stream entries extracted from a single trace archive.
const MAX_TRACE_ENTRIES: usize = 64;
/// Maximum combined decompressed `.trace` bytes parsed per request (32 MiB).
const MAX_TOTAL_TRACE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum healing hints returned per test attempt.
const MAX_HEAL_HINTS: usize = 50;
/// Zip central directory entry signature (`PK\x01\x02`).
const ZIP_DIRECTORY_ENTRY: u32 = 0x0201_4b50;

/// One deterministic, zero-LLM locator healing suggestion for a failed
/// interaction recorded in a test attempt's trace archive.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealHint {
  pub action: String,
  pub failed_selector: String,
  pub suggested: String,
  pub strategy: String,
  pub confidence: f64,
  pub reason: String,
}

/// Ranked deterministic locator healing hints for a test attempt.
#[derive(Debug, Clone, Default, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealHintsResponse {
  pub hints: Vec<HealHint>,
}

/// Maximum concurrent `heal-hints` trace archive extractions across requests.
const MAX_CONCURRENT_HEAL_EXTRACTIONS: usize = 8;

static HEAL_HINTS_SEMAPHORE: std::sync::LazyLock<tokio::sync::Semaphore> =
  std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_HEAL_EXTRACTIONS));

fn create_heal_temp_dir() -> std::io::Result<std::path::PathBuf> {
  let tmp_dir = std::env::temp_dir().join(format!("ferricheck-heal-{}", Uuid::now_v7()));
  let mut builder = std::fs::DirBuilder::new();
  #[cfg(unix)]
  {
    use std::os::unix::fs::DirBuilderExt as _;
    builder.mode(0o700);
  }
  builder.create(&tmp_dir)?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o700))?;
  }
  Ok(tmp_dir)
}

struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn strategy_name(strategy: ferridriver_trace::heal::LocatorStrategy) -> &'static str {
  use ferridriver_trace::heal::LocatorStrategy;
  match strategy {
    LocatorStrategy::TestId => "test_id",
    LocatorStrategy::RoleAndName => "role_and_name",
    LocatorStrategy::Label => "label",
    LocatorStrategy::Placeholder => "placeholder",
    LocatorStrategy::AltText => "alt_text",
    LocatorStrategy::Text => "text",
    LocatorStrategy::CssStable => "css_stable",
  }
}

fn zip_u16_at(bytes: &[u8], at: usize) -> Option<u16> {
  let slice = bytes.get(at..at.checked_add(2)?)?;
  Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn zip_u32_at(bytes: &[u8], at: usize) -> Option<u32> {
  let slice = bytes.get(at..at.checked_add(4)?)?;
  Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Extracts bounded `.trace` streams from an in-memory Playwright/ferridriver
/// trace zip archive using `crate::zip_index` size and decompression guards.
fn extract_trace_streams(trace_zip: &[u8]) -> anyhow::Result<Vec<bytes::Bytes>> {
  if trace_zip.len() < 22 || trace_zip.len() > MAX_TRACE_ZIP_BYTES {
    return Ok(Vec::new());
  }
  let tail_start = trace_zip.len().saturating_sub(64 * 1024 + 22);
  let (dir_offset, dir_len) = crate::zip_index::end_of_directory(&trace_zip[tail_start..])?;
  if dir_len > crate::zip_index::MAX_DIRECTORY_BYTES {
    anyhow::bail!("trace zip central directory exceeds limit");
  }
  let dir_start = usize::try_from(dir_offset)?;
  let dir_size = usize::try_from(dir_len)?;
  let dir_end = dir_start
    .checked_add(dir_size)
    .filter(|&end| end <= trace_zip.len())
    .ok_or_else(|| anyhow::anyhow!("trace zip central directory out of bounds"))?;
  let directory = &trace_zip[dir_start..dir_end];

  let mut streams = Vec::new();
  let mut total_bytes: usize = 0;
  let mut at: usize = 0;
  while at.checked_add(46).is_some_and(|end| end <= directory.len()) {
    if zip_u32_at(directory, at) != Some(ZIP_DIRECTORY_ENTRY) {
      anyhow::bail!("corrupt trace zip central directory");
    }
    let method = zip_u16_at(directory, at + 10).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?;
    let compressed_size =
      u64::from(zip_u32_at(directory, at + 20).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);
    let size = u64::from(zip_u32_at(directory, at + 24).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);
    let name_len = usize::from(zip_u16_at(directory, at + 28).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);
    let extra_len = usize::from(zip_u16_at(directory, at + 30).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);
    let comment_len =
      usize::from(zip_u16_at(directory, at + 32).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);
    let header_offset =
      u64::from(zip_u32_at(directory, at + 42).ok_or_else(|| anyhow::anyhow!("truncated zip entry"))?);

    let name_start = at + 46;
    let name_end = name_start
      .checked_add(name_len)
      .filter(|&end| end <= directory.len())
      .ok_or_else(|| anyhow::anyhow!("truncated zip entry name"))?;
    let next = name_end
      .checked_add(extra_len)
      .and_then(|pos| pos.checked_add(comment_len))
      .filter(|&end| end <= directory.len())
      .ok_or_else(|| anyhow::anyhow!("truncated zip entry trailer"))?;

    let is_trace_stream = std::str::from_utf8(&directory[name_start..name_end]).is_ok_and(|name| {
      std::path::Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("trace"))
    });
    at = next;
    if !is_trace_stream {
      continue;
    }
    if streams.len() >= MAX_TRACE_ENTRIES {
      break;
    }
    if compressed_size > crate::zip_index::MAX_ENTRY_COMPRESSED_BYTES {
      anyhow::bail!("trace stream compressed size exceeds limit");
    }
    let declared_size = usize::try_from(size).unwrap_or(usize::MAX);
    if total_bytes.saturating_add(declared_size) > MAX_TOTAL_TRACE_BYTES {
      anyhow::bail!("trace streams exceed total decompressed size limit");
    }
    let header_start = usize::try_from(header_offset)?;
    let header_end = header_start
      .checked_add(30)
      .filter(|&end| end <= trace_zip.len())
      .ok_or_else(|| anyhow::anyhow!("trace zip local header out of bounds"))?;
    let local_len = usize::try_from(crate::zip_index::local_header_len(
      &trace_zip[header_start..header_end],
    )?)?;
    let data_start = header_start
      .checked_add(local_len)
      .ok_or_else(|| anyhow::anyhow!("trace zip data offset overflow"))?;
    let data_end = data_start
      .checked_add(usize::try_from(compressed_size)?)
      .filter(|&end| end <= trace_zip.len())
      .ok_or_else(|| anyhow::anyhow!("trace zip entry data out of bounds"))?;
    let entry = crate::zip_index::Entry {
      method,
      compressed_size,
      size,
      header_offset,
    };
    let decompressed =
      crate::zip_index::decompress(entry, bytes::Bytes::copy_from_slice(&trace_zip[data_start..data_end]))?;
    total_bytes = total_bytes.saturating_add(decompressed.len());
    if total_bytes > MAX_TOTAL_TRACE_BYTES {
      anyhow::bail!("trace streams exceed total decompressed size limit");
    }
    streams.push(decompressed);
  }

  Ok(streams)
}

/// Parses a Playwright/ferridriver trace archive safely and returns ranked,
/// zero-LLM deterministic locator healing hints for failed interactions.
/// Corrupt, oversized, or non-matching archives return an empty `Vec`.
fn extract_heal_hints_from_trace(trace_zip: &[u8]) -> Vec<HealHint> {
  let streams = match extract_trace_streams(trace_zip) {
    Ok(streams) if !streams.is_empty() => streams,
    Ok(_) => return Vec::new(),
    Err(error) => {
      tracing::debug!(error = %format!("{error:#}"), "could not read trace streams for heal hints");
      return Vec::new();
    },
  };

  let tmp_dir = match create_heal_temp_dir() {
    Ok(dir) => dir,
    Err(error) => {
      tracing::debug!(error = %error, "could not create temp dir for trace heal hints");
      return Vec::new();
    },
  };
  let _guard = TempDirGuard(tmp_dir.clone());
  let mut staged_bytes: usize = 0;
  for (idx, stream) in streams.iter().enumerate() {
    let next_total = staged_bytes.saturating_add(stream.len());
    if next_total > MAX_TOTAL_TRACE_BYTES {
      tracing::debug!(next_total, "staged trace streams exceed decompressed byte budget");
      return Vec::new();
    }
    staged_bytes = next_total;
    if let Err(error) = std::fs::write(tmp_dir.join(format!("ctx-{idx}.trace")), stream) {
      tracing::debug!(error = %error, "could not stage trace stream for heal hints");
      return Vec::new();
    }
  }

  let model = match ferridriver_trace::model::TraceModel::load(&ferridriver_trace::model::TraceSource::Dir(tmp_dir)) {
    Ok(model) => model,
    Err(error) => {
      tracing::debug!(%error, "could not parse trace model for heal hints");
      return Vec::new();
    },
  };

  let mut hints = Vec::new();
  for ctx in &model.contexts {
    let mut elements = ctx.page_elements.clone();
    for action in &ctx.actions {
      if action.error.is_none()
        && let Some(fp) = action.dom_fingerprint.as_ref()
      {
        elements.push(fp.clone());
      }
    }
    if elements.is_empty() {
      continue;
    }
    for action in &ctx.actions {
      if action.error.is_none() || (action.locator_bundle.is_none() && action.dom_fingerprint.is_none()) {
        continue;
      }
      let api_name = action.api_name();
      if ferridriver_trace::heal::is_assertion_action(&api_name)
        || ferridriver_trace::heal::is_assertion_action(&action.title)
      {
        continue;
      }
      let failed_selector = action
        .params
        .get("selector")
        .and_then(Value::as_str)
        .or_else(|| action.locator_bundle.as_ref().and_then(|b| b.css.as_deref()))
        .unwrap_or_default()
        .to_owned();
      let action_name = if api_name.is_empty() {
        action.display_title().to_owned()
      } else {
        api_name
      };
      for candidate in ferridriver_trace::heal::rank_heal_candidates(action, &elements) {
        hints.push(HealHint {
          action: action_name.clone(),
          failed_selector: failed_selector.clone(),
          suggested: candidate.locator,
          strategy: strategy_name(candidate.strategy).to_owned(),
          confidence: candidate.confidence,
          reason: candidate.reason,
        });
        if hints.len() >= MAX_HEAL_HINTS {
          return hints;
        }
      }
    }
  }
  hints
}

/// Get locator healing hints
///
/// Lazily inspects the attempt's recorded trace archive (when present) using
/// `ferridriver-trace`'s zero-LLM multi-locator scorer and returns ranked
/// Playwright locator suggestions. Returns an empty list when no trace
/// artifact is attached or no failed interactions have matching candidates.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results/{result}/heal-hints",
  tag = "suites",
  params(
    ("org" = String, Path),
    ("project" = String, Path),
    ("id" = Uuid, Path),
    ("result" = Uuid, Path)
  ),
  responses((status = 200, body = HealHintsResponse))
)]
async fn result_heal_hints(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<Json<HealHintsResponse>> {
  let (_, _, id, result) = path;
  visible_run(&state, &access, id).await?;
  let artifacts = sqlx::query_scalar!(
    "SELECT artifacts FROM test_results WHERE id = $1 AND suite_run_id = $2",
    result,
    id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("result"))?;
  let Some(trace) = artifacts
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|artifact| <Artifact as serde::Deserialize>::deserialize(artifact).ok())
    .find(|artifact| artifact.kind() == ArtifactKind::Trace)
  else {
    return Ok(Json(HealHintsResponse { hints: Vec::new() }));
  };
  let max_bytes = u64::try_from(MAX_TRACE_ZIP_BYTES).unwrap_or(u64::MAX);
  let size = match state.storage.size(&trace.key).await {
    Ok(size) if size <= max_bytes => size,
    Ok(size) => {
      tracing::debug!(%result, size, "trace artifact exceeds heal-hints size cap");
      return Ok(Json(HealHintsResponse { hints: Vec::new() }));
    },
    Err(error) => {
      tracing::debug!(%result, error = %format!("{error:#}"), "trace artifact unavailable for heal-hints");
      return Ok(Json(HealHintsResponse { hints: Vec::new() }));
    },
  };
  if size == 0 {
    return Ok(Json(HealHintsResponse { hints: Vec::new() }));
  }
  let _permit = HEAL_HINTS_SEMAPHORE
    .acquire()
    .await
    .map_err(|error| anyhow::anyhow!("heal-hints semaphore closed: {error}"))?;
  let bytes = match state.storage.get(&trace.key).await {
    Ok(object) => match object.bytes().await {
      Ok(bytes) => bytes,
      Err(error) => {
        tracing::debug!(%result, error = %format!("{error:#}"), "failed reading trace artifact bytes");
        return Ok(Json(HealHintsResponse { hints: Vec::new() }));
      },
    },
    Err(error) => {
      tracing::debug!(%result, error = %format!("{error:#}"), "failed loading trace artifact for heal-hints");
      return Ok(Json(HealHintsResponse { hints: Vec::new() }));
    },
  };
  let hints = tokio::task::spawn_blocking(move || extract_heal_hints_from_trace(&bytes))
    .await
    .unwrap_or_default();
  Ok(Json(HealHintsResponse { hints }))
}

/// Get a unit's events.
///
/// A unit's ferridriver events as JSON Lines in the blob schema, step
/// events left out: `ferridriver merge-reports` reads them to build the
/// run's `JUnit`, JSON or blob report.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/units/{unit}/events", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("unit" = Uuid, Path)),
  responses((status = 200, content_type = "application/x-ndjson")))]
async fn unit_events(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid)>,
) -> ApiResult<Response> {
  let (_, _, id, unit) = path;
  visible_run(&state, &access, id).await?;
  let belongs = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM suite_units WHERE id = $1 AND suite_run_id = $2) AS "e!""#,
    unit,
    id
  )
  .fetch_one(&state.db)
  .await?;
  if !belongs {
    return Err(ApiError::NotFound("unit"));
  }
  let db = state.db.clone();
  let lines = async_stream::try_stream! {
    let mut rows = sqlx::query_scalar!(
      "SELECT line FROM suite_unit_events WHERE suite_unit_id = $1 ORDER BY seq",
      unit
    )
    .fetch(&db);
    while let Some(line) = rows.try_next().await? {
      yield line;
    }
  };
  Ok(crate::api::types::json_lines(&format!("unit-{unit}.jsonl"), lines))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
  #[default]
  Junit,
  Json,
  Markdown,
  Html,
  Ctrf,
  Sarif,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteRunExportQuery {
  /// Report format: `junit` (default), `json`, `markdown`, `html`, `ctrf`, or `sarif`.
  #[serde(default)]
  #[param(inline)]
  pub format: ExportFormat,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportTestJson<'a> {
  test_id: Uuid,
  stable_id: &'a str,
  file: &'a str,
  line: Option<i32>,
  title_path: &'a [String],
  config_project: &'a str,
  outcome: &'a str,
  duration_ms: Option<i32>,
  attempts: usize,
  muted: bool,
  error: Option<&'a str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SuiteRunExportJson<'a> {
  id: Uuid,
  suite: &'a SuiteRef,
  status: &'a str,
  browser: &'a str,
  branch: Option<&'a str>,
  commit: Option<&'a str>,
  build_id: Option<&'a str>,
  created_at: DateTime<Utc>,
  started_at: Option<DateTime<Utc>>,
  finished_at: Option<DateTime<Utc>>,
  duration_ms: Option<i64>,
  counts: &'a SuiteCounts,
  tests: Vec<ExportTestJson<'a>>,
}

/// Escapes XML special characters and strips invalid XML 1.0 control bytes.
fn xml_escape(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&apos;"),
      // Valid XML 1.0 character ranges exclude ASCII control chars other than HT, LF, CR.
      '\t' | '\n' | '\r' => out.push(ch),
      c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {},
      other => out.push(other),
    }
  }
  out
}

fn run_duration_ms(summary: &SuiteRunSummary) -> Option<i64> {
  let start = summary.started_at.unwrap_or(summary.created_at);
  summary.finished_at.map(|end| (end - start).num_milliseconds().max(0))
}

fn format_seconds(duration_ms: i64) -> String {
  let clamped = duration_ms.max(0);
  let secs = clamped / 1000;
  let millis = clamped % 1000;
  format!("{secs}.{millis:03}")
}

fn test_display_name(test: &SuiteTest) -> String {
  if test.title_path.is_empty() {
    test.stable_id.clone()
  } else {
    test.title_path.join(" › ")
  }
}

fn format_junit(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> String {
  let mut by_file: BTreeMap<&str, Vec<&SuiteTest>> = BTreeMap::new();
  for test in tests {
    by_file.entry(test.file.as_str()).or_default().push(test);
  }
  let total_tests = tests.len();
  let total_failures = tests.iter().filter(|test| test.outcome == "failed").count();
  let total_skipped = tests
    .iter()
    .filter(|test| matches!(test.outcome.as_str(), "skipped" | "muted"))
    .count();
  let total_ms = run_duration_ms(summary).unwrap_or_else(|| {
    tests
      .iter()
      .map(|test| i64::from(test.duration_ms.unwrap_or(0).max(0)))
      .sum()
  });

  let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
  let _ = writeln!(
    out,
    "<testsuites name=\"{}\" tests=\"{total_tests}\" failures=\"{total_failures}\" skipped=\"{total_skipped}\" time=\"{}\">",
    xml_escape(&summary.suite.name),
    format_seconds(total_ms),
  );
  for (file, group) in by_file {
    let suite_failures = group.iter().filter(|test| test.outcome == "failed").count();
    let suite_skipped = group
      .iter()
      .filter(|test| matches!(test.outcome.as_str(), "skipped" | "muted"))
      .count();
    let suite_ms: i64 = group
      .iter()
      .map(|test| i64::from(test.duration_ms.unwrap_or(0).max(0)))
      .sum();
    let _ = writeln!(
      out,
      "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{suite_failures}\" skipped=\"{suite_skipped}\" time=\"{}\">",
      xml_escape(file),
      group.len(),
      format_seconds(suite_ms),
    );
    for test in group {
      let name = test_display_name(test);
      let time = format_seconds(i64::from(test.duration_ms.unwrap_or(0).max(0)));
      match test.outcome.as_str() {
        "failed" => {
          let error = test.error.as_deref().unwrap_or("Test failed");
          let headline = error.lines().next().unwrap_or(error);
          let _ = writeln!(
            out,
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{time}\">",
            xml_escape(file),
            xml_escape(&name),
          );
          let _ = writeln!(
            out,
            "      <failure message=\"{}\">{}</failure>",
            xml_escape(headline),
            xml_escape(error),
          );
          out.push_str("    </testcase>\n");
        },
        "skipped" => {
          let _ = writeln!(
            out,
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{time}\">",
            xml_escape(file),
            xml_escape(&name),
          );
          out.push_str("      <skipped/>\n");
          out.push_str("    </testcase>\n");
        },
        "muted" => {
          let _ = writeln!(
            out,
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{time}\">",
            xml_escape(file),
            xml_escape(&name),
          );
          out.push_str("      <skipped message=\"Muted\"/>\n");
          out.push_str("    </testcase>\n");
        },
        _ => {
          let _ = writeln!(
            out,
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{time}\"/>",
            xml_escape(file),
            xml_escape(&name),
          );
        },
      }
    }
    out.push_str("  </testsuite>\n");
  }
  out.push_str("</testsuites>\n");
  out
}

fn format_json_report(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> Result<String, serde_json::Error> {
  let payload = SuiteRunExportJson {
    id: summary.id,
    suite: &summary.suite,
    status: &summary.status,
    browser: &summary.browser,
    branch: summary.ci.branch.as_deref(),
    commit: summary.ci.commit.as_deref(),
    build_id: summary.ci.build_id.as_deref(),
    created_at: summary.created_at,
    started_at: summary.started_at,
    finished_at: summary.finished_at,
    duration_ms: run_duration_ms(summary),
    counts: &summary.counts,
    tests: tests
      .iter()
      .map(|test| ExportTestJson {
        test_id: test.test_id,
        stable_id: &test.stable_id,
        file: &test.file,
        line: test.line,
        title_path: &test.title_path,
        config_project: &test.config_project,
        outcome: &test.outcome,
        duration_ms: test.duration_ms,
        attempts: test.attempts.len(),
        muted: test.muted,
        error: test.error.as_deref(),
      })
      .collect(),
  };
  serde_json::to_string_pretty(&payload)
}

fn markdown_cell(text: &str) -> String {
  text.replace('|', "\\|").replace(['\r', '\n'], " ").trim().to_owned()
}

fn format_duration_human(duration_ms: Option<i64>) -> String {
  match duration_ms {
    Some(ms) if ms >= 1000 => format!("{}s", format_seconds(ms)),
    Some(ms) => format!("{}ms", ms.max(0)),
    None => "-".to_owned(),
  }
}

fn format_markdown(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> String {
  let mut out = String::new();
  let _ = writeln!(out, "## {} — {}\n", summary.suite.name, summary.status);
  let mut meta = vec![
    format!("**Run:** `{}`", summary.id),
    format!("**Browser:** {}", summary.browser),
  ];
  if let Some(branch) = summary.ci.branch.as_deref() {
    meta.push(format!("**Branch:** `{branch}`"));
  }
  if let Some(commit) = summary.ci.commit.as_deref() {
    let short: String = commit.chars().take(7).collect();
    meta.push(format!("**Commit:** `{short}`"));
  }
  if let Some(duration) = run_duration_ms(summary) {
    meta.push(format!("**Duration:** {}", format_duration_human(Some(duration))));
  }
  let _ = writeln!(out, "{}\n", meta.join(" | "));
  let counts = &summary.counts;
  let mut count_parts = vec![
    format!("**Total:** {}", counts.total),
    format!("**Passed:** {}", counts.passed),
    format!("**Failed:** {}", counts.failed),
    format!("**Flaky:** {}", counts.flaky),
    format!("**Skipped:** {}", counts.skipped),
  ];
  if counts.muted > 0 {
    count_parts.push(format!("**Muted:** {}", counts.muted));
  }
  let _ = writeln!(out, "{}\n", count_parts.join(" | "));
  out.push_str("| Status | Test | File | Duration | Error |\n");
  out.push_str("| --- | --- | --- | ---: | --- |\n");
  for test in tests {
    let duration = format_duration_human(test.duration_ms.map(i64::from));
    let error = test
      .error
      .as_deref()
      .and_then(|err| err.lines().next())
      .map_or_default(markdown_cell);
    let file = match test.line {
      Some(line) => format!("{}:{line}", test.file),
      None => test.file.clone(),
    };
    let _ = writeln!(
      out,
      "| {} | {} | `{}` | {} | {} |",
      markdown_cell(&test.outcome),
      markdown_cell(&test_display_name(test)),
      markdown_cell(&file),
      duration,
      error,
    );
  }
  out
}

/// Escapes HTML special characters to prevent XSS in text and attribute contexts.
fn html_escape(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      '\0' => {},
      other => out.push(other),
    }
  }
  out
}

fn safe_http_href(raw: &str) -> Option<&str> {
  let trimmed = raw.trim();
  let parsed = url::Url::parse(trimmed).ok()?;
  matches!(parsed.scheme(), "http" | "https").then_some(trimmed)
}

fn canonical_outcome(outcome: &str) -> &'static str {
  match outcome {
    "passed" => "passed",
    "failed" => "failed",
    "flaky" => "flaky",
    "skipped" => "skipped",
    "muted" => "muted",
    "pending" => "pending",
    _ => "other",
  }
}

const HTML_REPORT_CSS: &str = "\
:root {
  color-scheme: light dark;
  --bg: #f8fafc;
  --surface: #ffffff;
  --surface-alt: #f1f5f9;
  --border: #e2e8f0;
  --text: #0f172a;
  --muted: #475569;
  --accent: #2563eb;
  --passed: #15803d;
  --passed-bg: #dcfce7;
  --failed: #b91c1c;
  --failed-bg: #fee2e2;
  --flaky: #b45309;
  --flaky-bg: #fef3c7;
  --skipped: #475569;
  --skipped-bg: #e2e8f0;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0b1120;
    --surface: #111827;
    --surface-alt: #1e293b;
    --border: #273449;
    --text: #f1f5f9;
    --muted: #94a3b8;
    --accent: #60a5fa;
    --passed: #4ade80;
    --passed-bg: #14532d;
    --failed: #f87171;
    --failed-bg: #7f1d1d;
    --flaky: #fbbf24;
    --flaky-bg: #78350f;
    --skipped: #cbd5e1;
    --skipped-bg: #334155;
  }
}
* { box-sizing: border-box; }
body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif; background: var(--bg); color: var(--text); line-height: 1.5; }
.wrap { max-width: 1200px; margin: 0 auto; padding: 24px 20px 48px; }
header { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: flex-start; gap: 16px; margin-bottom: 20px; }
h1 { margin: 0 0 8px; font-size: 1.5rem; display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.meta { display: flex; flex-wrap: wrap; gap: 8px 16px; font-size: 0.875rem; color: var(--muted); }
.meta code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; background: var(--surface-alt); padding: 1px 6px; border-radius: 4px; }
.run-link { display: inline-flex; align-items: center; gap: 6px; padding: 8px 14px; border-radius: 8px; background: var(--accent); color: #ffffff; text-decoration: none; font-weight: 600; font-size: 0.875rem; }
.run-link:hover { opacity: 0.9; }
.kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: 12px; margin-bottom: 20px; }
.kpi { background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }
.kpi-label { font-size: 0.75rem; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
.kpi-value { font-size: 1.5rem; font-weight: 700; margin-top: 4px; }
.kpi-passed .kpi-value { color: var(--passed); }
.kpi-failed .kpi-value { color: var(--failed); }
.kpi-flaky .kpi-value { color: var(--flaky); }
.kpi-skipped .kpi-value { color: var(--skipped); }
.controls { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 14px; }
.filters { display: flex; flex-wrap: wrap; gap: 8px; }
.filter-btn { border: 1px solid var(--border); background: var(--surface); color: var(--text); padding: 6px 12px; border-radius: 999px; font-size: 0.85rem; cursor: pointer; }
.filter-btn.active { background: var(--accent); border-color: var(--accent); color: #ffffff; }
.search { min-width: 220px; flex: 0 1 320px; padding: 7px 12px; border-radius: 8px; border: 1px solid var(--border); background: var(--surface); color: var(--text); font-size: 0.875rem; }
.table-wrap { background: var(--surface); border: 1px solid var(--border); border-radius: 10px; overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: 0.875rem; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); vertical-align: top; }
th { background: var(--surface-alt); font-size: 0.75rem; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
tr:last-child td { border-bottom: none; }
tr.hidden { display: none; }
.badge { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 0.75rem; font-weight: 600; text-transform: uppercase; }
.badge-passed { background: var(--passed-bg); color: var(--passed); }
.badge-failed { background: var(--failed-bg); color: var(--failed); }
.badge-flaky { background: var(--flaky-bg); color: var(--flaky); }
.badge-skipped, .badge-muted, .badge-pending, .badge-other { background: var(--skipped-bg); color: var(--skipped); }
.num { text-align: right; white-space: nowrap; font-variant-numeric: tabular-nums; }
.file { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.8rem; color: var(--muted); }
.sub { font-size: 0.75rem; color: var(--muted); margin-top: 2px; }
.err { margin: 6px 0 0; padding: 8px 10px; border-radius: 6px; background: var(--surface-alt); border: 1px solid var(--border); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.78rem; white-space: pre-wrap; word-break: break-word; max-height: 220px; overflow: auto; }
.empty { padding: 24px; text-align: center; color: var(--muted); }
";

const HTML_REPORT_SCRIPT: &str = "\
(function () {
  var active = 'all';
  var rows = Array.prototype.slice.call(document.querySelectorAll('#results-table tbody tr[data-outcome]'));
  var buttons = Array.prototype.slice.call(document.querySelectorAll('.filter-btn'));
  var search = document.getElementById('test-search');
  function apply() {
    var q = (search && search.value ? search.value : '').trim().toLowerCase();
    rows.forEach(function (row) {
      var matchStatus = active === 'all' || row.getAttribute('data-outcome') === active;
      var matchText = !q || row.textContent.toLowerCase().indexOf(q) !== -1;
      row.classList.toggle('hidden', !(matchStatus && matchText));
    });
  }
  buttons.forEach(function (btn) {
    btn.addEventListener('click', function () {
      active = btn.getAttribute('data-filter') || 'all';
      buttons.forEach(function (b) { b.classList.toggle('active', b === btn); });
      apply();
    });
  });
  if (search) { search.addEventListener('input', apply); }
})();
";

fn append_html_test_rows(out: &mut String, tests: &[SuiteTest]) {
  if tests.is_empty() {
    out.push_str("<tr><td colspan=\"4\" class=\"empty\">No test results recorded for this run.</td></tr>\n");
    return;
  }
  for test in tests {
    let outcome_class = canonical_outcome(&test.outcome);
    let outcome_text = html_escape(&test.outcome);
    let name = html_escape(&test_display_name(test));
    let file = match test.line {
      Some(line) => html_escape(&format!("{}:{line}", test.file)),
      None => html_escape(&test.file),
    };
    let duration = html_escape(&format_duration_human(test.duration_ms.map(i64::from)));
    let _ = write!(
      out,
      "<tr data-outcome=\"{outcome_class}\">\
       <td><span class=\"badge badge-{outcome_class}\">{outcome_text}</span></td>\
       <td><div>{name}</div>"
    );
    if !test.config_project.is_empty() {
      let _ = write!(out, "<div class=\"sub\">{}</div>", html_escape(&test.config_project));
    }
    if let Some(error) = test.error.as_deref().filter(|err| !err.trim().is_empty()) {
      let _ = write!(out, "<pre class=\"err\">{}</pre>", html_escape(error));
    }
    let _ = writeln!(
      out,
      "</td><td class=\"file\">{file}</td><td class=\"num\">{duration}</td></tr>"
    );
  }
}

fn format_html(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> String {
  let suite_name = html_escape(&summary.suite.name);
  let status_badge = html_escape(&summary.status);
  let status_class = canonical_outcome(&summary.status);
  let duration_ms = run_duration_ms(summary).or_else(|| {
    Some(
      tests
        .iter()
        .map(|test| i64::from(test.duration_ms.unwrap_or(0).max(0)))
        .sum(),
    )
  });
  let duration_label = html_escape(&format_duration_human(duration_ms));
  let counts = &summary.counts;

  let mut out = String::with_capacity(8192);
  let _ = writeln!(
    out,
    "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
     <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
     <title>{suite_name} — {status_badge} | ferricheck report</title>\n\
     <style>\n{HTML_REPORT_CSS}</style>\n</head>\n<body>\n<div class=\"wrap\">\n<header>\n<div>\n\
     <h1>{suite_name} <span class=\"badge badge-{status_class}\">{status_badge}</span></h1>\n<div class=\"meta\">"
  );
  let _ = writeln!(
    out,
    "<span>Run: <code>{}</code></span>",
    html_escape(&summary.id.to_string())
  );
  let _ = writeln!(out, "<span>Browser: {}</span>", html_escape(&summary.browser));
  let _ = writeln!(out, "<span>Location: {}</span>", html_escape(&summary.location.name));
  if let Some(branch) = summary.ci.branch.as_deref() {
    let _ = writeln!(out, "<span>Branch: <code>{}</code></span>", html_escape(branch));
  }
  if let Some(commit) = summary.ci.commit.as_deref() {
    let short: String = commit.chars().take(7).collect();
    let _ = writeln!(out, "<span>Commit: <code>{}</code></span>", html_escape(&short));
  }
  if let Some(build_id) = summary.ci.build_id.as_deref() {
    let _ = writeln!(out, "<span>Build: <code>{}</code></span>", html_escape(build_id));
  }
  let _ = writeln!(
    out,
    "<span>Created: {}</span>",
    html_escape(&summary.created_at.to_rfc3339())
  );
  out.push_str("</div>\n</div>\n");
  if let Some(href) = safe_http_href(&summary.url) {
    let _ = writeln!(
      out,
      "<a class=\"run-link\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Open run in ferricheck &#8599;</a>",
      html_escape(href),
    );
  }
  let _ = writeln!(
    out,
    "</header>\n<section class=\"kpis\" aria-label=\"Summary\">\n\
     <div class=\"kpi\"><div class=\"kpi-label\">Total</div><div class=\"kpi-value\">{}</div></div>\n\
     <div class=\"kpi kpi-passed\"><div class=\"kpi-label\">Passed</div><div class=\"kpi-value\">{}</div></div>\n\
     <div class=\"kpi kpi-failed\"><div class=\"kpi-label\">Failed</div><div class=\"kpi-value\">{}</div></div>\n\
     <div class=\"kpi kpi-flaky\"><div class=\"kpi-label\">Flaky</div><div class=\"kpi-value\">{}</div></div>\n\
     <div class=\"kpi kpi-skipped\"><div class=\"kpi-label\">Skipped</div><div class=\"kpi-value\">{}</div></div>\n\
     <div class=\"kpi\"><div class=\"kpi-label\">Duration</div><div class=\"kpi-value\">{duration_label}</div></div>\n\
     </section>\n<div class=\"controls\">\n<div class=\"filters\" role=\"group\" aria-label=\"Filter by outcome\">\n\
     <button type=\"button\" class=\"filter-btn active\" data-filter=\"all\">All ({})</button>\n\
     <button type=\"button\" class=\"filter-btn\" data-filter=\"failed\">Failed ({})</button>\n\
     <button type=\"button\" class=\"filter-btn\" data-filter=\"flaky\">Flaky ({})</button>\n\
     <button type=\"button\" class=\"filter-btn\" data-filter=\"passed\">Passed ({})</button>\n\
     <button type=\"button\" class=\"filter-btn\" data-filter=\"skipped\">Skipped ({})</button>",
    counts.total,
    counts.passed,
    counts.failed,
    counts.flaky,
    counts.skipped,
    tests.len(),
    counts.failed,
    counts.flaky,
    counts.passed,
    counts.skipped,
  );
  if counts.muted > 0 {
    let _ = writeln!(
      out,
      "<button type=\"button\" class=\"filter-btn\" data-filter=\"muted\">Muted ({})</button>",
      counts.muted
    );
  }
  out.push_str(
    "</div>\n\
     <input type=\"search\" id=\"test-search\" class=\"search\" placeholder=\"Filter by test, file, or error...\" aria-label=\"Filter tests\">\n\
     </div>\n<div class=\"table-wrap\">\n<table id=\"results-table\">\n\
     <thead><tr><th>Status</th><th>Test</th><th>File</th><th class=\"num\">Duration</th></tr></thead>\n<tbody>\n",
  );
  append_html_test_rows(&mut out, tests);
  let _ = write!(
    out,
    "</tbody>\n</table>\n</div>\n</div>\n<script>\n{HTML_REPORT_SCRIPT}</script>\n</body>\n</html>\n"
  );
  out
}

fn ctrf_test_item(test: &SuiteTest, status: &str, flaky: bool) -> Value {
  let mut item = serde_json::Map::new();
  item.insert("name".to_owned(), json!(test_display_name(test)));
  item.insert("status".to_owned(), json!(status));
  item.insert("duration".to_owned(), json!(test.duration_ms.unwrap_or(0).max(0)));
  if !test.file.is_empty() {
    item.insert("filePath".to_owned(), json!(test.file));
  }
  if let Some(line) = test.line.filter(|line| *line > 0) {
    item.insert("line".to_owned(), json!(line));
  }
  if !test.config_project.is_empty() {
    item.insert("suite".to_owned(), json!(test.config_project));
  }
  let retries = test.attempts.len().saturating_sub(1);
  if retries > 0 {
    item.insert("retries".to_owned(), json!(retries));
  }
  if flaky {
    item.insert("flaky".to_owned(), json!(true));
  }
  if let Some(error) = test.error.as_deref().filter(|err| !err.trim().is_empty()) {
    let headline = error.lines().next().unwrap_or(error);
    item.insert("message".to_owned(), json!(headline));
    if error.contains('\n') {
      item.insert("trace".to_owned(), json!(error));
    }
  }
  Value::Object(item)
}

fn format_ctrf(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> Result<String, serde_json::Error> {
  let start = summary.started_at.unwrap_or(summary.created_at).timestamp_millis();
  let stop = summary
    .finished_at
    .map_or(start, |finished| finished.timestamp_millis().max(start));
  let (mut passed, mut failed, mut skipped, mut pending, mut other) = (0usize, 0usize, 0usize, 0usize, 0usize);
  let ctrf_tests: Vec<Value> = tests
    .iter()
    .map(|test| {
      let (status, flaky) = match test.outcome.as_str() {
        "passed" => {
          passed += 1;
          ("passed", false)
        },
        "flaky" => {
          passed += 1;
          ("passed", true)
        },
        "failed" => {
          failed += 1;
          ("failed", false)
        },
        "skipped" => {
          skipped += 1;
          ("skipped", false)
        },
        "pending" => {
          pending += 1;
          ("pending", false)
        },
        _ => {
          other += 1;
          ("other", false)
        },
      };
      ctrf_test_item(test, status, flaky)
    })
    .collect();

  let mut environment = serde_json::Map::new();
  environment.insert("appName".to_owned(), json!(summary.suite.name));
  environment.insert("browser".to_owned(), json!(summary.browser));
  if let Some(branch) = summary.ci.branch.as_deref() {
    environment.insert("branchName".to_owned(), json!(branch));
  }
  if let Some(commit) = summary.ci.commit.as_deref() {
    environment.insert("commit".to_owned(), json!(commit));
  }
  if let Some(build_id) = summary.ci.build_id.as_deref() {
    environment.insert("buildId".to_owned(), json!(build_id));
  }

  let report = json!({
    "results": {
      "tool": {
        "name": "ferricheck",
        "version": env!("CARGO_PKG_VERSION"),
      },
      "summary": {
        "tests": tests.len(),
        "passed": passed,
        "failed": failed,
        "skipped": skipped,
        "pending": pending,
        "other": other,
        "start": start,
        "stop": stop,
      },
      "environment": Value::Object(environment),
      "tests": ctrf_tests,
    }
  });
  serde_json::to_string_pretty(&report)
}

fn format_sarif(summary: &SuiteRunSummary, tests: &[SuiteTest]) -> Result<String, serde_json::Error> {
  let results: Vec<Value> = tests
    .iter()
    .filter(|test| test.outcome == "failed")
    .map(|test| {
      let name = test_display_name(test);
      let message = match test.error.as_deref().filter(|err| !err.trim().is_empty()) {
        Some(error) => format!("{name}: {error}"),
        None => format!("{name} failed"),
      };
      let mut entry = json!({
        "ruleId": "test-failure",
        "level": "error",
        "message": { "text": message },
        "partialFingerprints": {
          "primaryLocationLineHash": test.stable_id,
        },
      });
      let normalized_file = test.file.trim().replace('\\', "/");
      if !normalized_file.is_empty() {
        let mut physical = serde_json::Map::new();
        physical.insert("artifactLocation".to_owned(), json!({ "uri": normalized_file }));
        if let Some(line) = test.line.filter(|line| *line >= 1) {
          physical.insert("region".to_owned(), json!({ "startLine": line }));
        }
        entry["locations"] = json!([{ "physicalLocation": Value::Object(physical) }]);
      }
      entry
    })
    .collect();

  let report = json!({
    "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
    "version": "2.1.0",
    "runs": [
      {
        "tool": {
          "driver": {
            "name": "ferricheck",
            "version": env!("CARGO_PKG_VERSION"),
            "informationUri": "https://ferricheck.com",
            "rules": [
              {
                "id": "test-failure",
                "name": "TestFailure",
                "shortDescription": { "text": "Automated test failed" },
                "fullDescription": {
                  "text": "An automated browser or synthetic test failed during a ferricheck suite run."
                },
                "defaultConfiguration": { "level": "error" },
              }
            ],
          }
        },
        "invocations": [
          {
            "executionSuccessful": summary.status == "passed",
          }
        ],
        "results": results,
      }
    ],
  });
  serde_json::to_string_pretty(&report)
}

const HTML_EXPORT_CSP: &str =
  "sandbox allow-scripts; default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'";

fn build_export_response(
  id: Uuid,
  format: ExportFormat,
  summary: &SuiteRunSummary,
  tests: &[SuiteTest],
) -> ApiResult<Response> {
  let (content_type, disposition, body) = match format {
    ExportFormat::Junit => (
      HeaderValue::from_static("application/xml; charset=utf-8"),
      format!("attachment; filename=\"suite-run-{id}.xml\""),
      format_junit(summary, tests),
    ),
    ExportFormat::Json => (
      HeaderValue::from_static("application/json"),
      format!("attachment; filename=\"suite-run-{id}.json\""),
      format_json_report(summary, tests).map_err(anyhow::Error::from)?,
    ),
    ExportFormat::Markdown => (
      HeaderValue::from_static("text/markdown; charset=utf-8"),
      format!("inline; filename=\"suite-run-{id}.md\""),
      format_markdown(summary, tests),
    ),
    ExportFormat::Html => (
      HeaderValue::from_static("text/html; charset=utf-8"),
      format!("inline; filename=\"suite-run-{id}.html\""),
      format_html(summary, tests),
    ),
    ExportFormat::Ctrf => (
      HeaderValue::from_static("application/json"),
      format!("attachment; filename=\"suite-run-{id}.ctrf.json\""),
      format_ctrf(summary, tests).map_err(anyhow::Error::from)?,
    ),
    ExportFormat::Sarif => (
      HeaderValue::from_static("application/sarif+json"),
      format!("attachment; filename=\"suite-run-{id}.sarif\""),
      format_sarif(summary, tests).map_err(anyhow::Error::from)?,
    ),
  };
  let disposition = HeaderValue::from_str(&disposition).map_err(anyhow::Error::from)?;
  let mut headers = HeaderMap::new();
  headers.insert(header::CONTENT_TYPE, content_type);
  headers.insert(header::CONTENT_DISPOSITION, disposition);
  headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
  if matches!(format, ExportFormat::Html) {
    headers.insert(
      header::CONTENT_SECURITY_POLICY,
      HeaderValue::from_static(HTML_EXPORT_CSP),
    );
  }
  Ok((headers, body).into_response())
}

/// Export a suite run report.
///
/// Downloads a suite run's test outcomes as `JUnit` XML, JSON,
/// GitHub-flavored Markdown, a self-contained HTML report, CTRF JSON, or
/// SARIF v2.1.0 JSON.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/export", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), SuiteRunExportQuery),
  responses((status = 200, description = "Suite run report in the requested format", content_type = "application/xml")))]
async fn export_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<SuiteRunExportQuery>,
) -> ApiResult<Response> {
  let (_, _, id) = path;
  let summary = summaries(&state, &access, &Within::project(&access), &[id])
    .await?
    .pop()
    .ok_or(ApiError::NotFound("suite run"))?;
  let tests = load_run_tests(&state, id, false).await?;
  build_export_response(id, query.format, &summary, &tests)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sample_summary() -> SuiteRunSummary {
    let created = DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let finished = DateTime::parse_from_rfc3339("2026-12-01T10:00:05.250Z")
      .unwrap()
      .with_timezone(&Utc);
    SuiteRunSummary {
      id: Uuid::nil(),
      project_id: Uuid::nil(),
      project_slug: "web".to_owned(),
      suite: SuiteRef {
        id: Uuid::nil(),
        name: "acme/web & <e2e>".to_owned(),
        source: "acme/web:e2e".to_owned(),
      },
      environment: None,
      location: RunLocation {
        id: Uuid::nil(),
        slug: "us-east".to_owned(),
        name: "US East".to_owned(),
      },
      mode: SuiteMode::Test,
      source: "acme/web:e2e".to_owned(),
      ci: SuiteCi {
        branch: Some("main".to_owned()),
        commit: Some("abcdef1234567890".to_owned()),
        build_id: Some("build-42".to_owned()),
        ..SuiteCi::default()
      },
      status: "failed".to_owned(),
      failing: false,
      reason: None,
      stopped_by: None,
      counts: SuiteCounts {
        total: 4,
        passed: 1,
        failed: 1,
        flaky: 1,
        skipped: 1,
        muted: 0,
        pending: 0,
      },
      rerun_of: None,
      only_failed: false,
      prioritized: None,
      browser: "chromium".to_owned(),
      labels: Vec::new(),
      created_at: created,
      started_at: Some(created),
      finished_at: Some(finished),
      created_by: None,
      url: "https://example.com".to_owned(),
      role: None,
      can: Vec::new(),
    }
  }

  fn sample_tests() -> Vec<SuiteTest> {
    vec![
      SuiteTest {
        test_id: Uuid::nil(),
        stable_id: "t-pass".to_owned(),
        title_path: vec!["auth".to_owned(), "logs in".to_owned()],
        file: "auth.spec.ts".to_owned(),
        line: Some(12),
        tags: Vec::new(),
        config_project: "chromium".to_owned(),
        outcome: "passed".to_owned(),
        duration_ms: Some(1234),
        error: None,
        attempts: Vec::new(),
        muted: false,
        on_baseline: None,
        triage: None,
      },
      SuiteTest {
        test_id: Uuid::nil(),
        stable_id: "t-fail".to_owned(),
        title_path: vec!["checkout".to_owned(), "pays with <card> & \"3DS\"".to_owned()],
        file: "checkout.spec.ts".to_owned(),
        line: Some(40),
        tags: Vec::new(),
        config_project: "chromium".to_owned(),
        outcome: "failed".to_owned(),
        duration_ms: Some(2500),
        error: Some("Expected 'ok' & <200> | got \"500\"\n\x1b[31mstack line\x1b[0m".to_owned()),
        attempts: Vec::new(),
        muted: false,
        on_baseline: None,
        triage: None,
      },
      SuiteTest {
        test_id: Uuid::nil(),
        stable_id: "t-skip".to_owned(),
        title_path: vec!["checkout".to_owned(), "skips promo".to_owned()],
        file: "checkout.spec.ts".to_owned(),
        line: None,
        tags: Vec::new(),
        config_project: "chromium".to_owned(),
        outcome: "skipped".to_owned(),
        duration_ms: Some(0),
        error: None,
        attempts: Vec::new(),
        muted: false,
        on_baseline: None,
        triage: None,
      },
      SuiteTest {
        test_id: Uuid::nil(),
        stable_id: "t-flaky".to_owned(),
        title_path: vec!["auth".to_owned(), "refreshes token".to_owned()],
        file: "auth.spec.ts".to_owned(),
        line: Some(28),
        tags: Vec::new(),
        config_project: "chromium".to_owned(),
        outcome: "flaky".to_owned(),
        duration_ms: Some(850),
        error: Some("first try failed".to_owned()),
        attempts: Vec::new(),
        muted: false,
        on_baseline: None,
        triage: None,
      },
    ]
  }

  #[test]
  fn xml_escape_escapes_all_special_chars_and_strips_control_chars() {
    assert_eq!(
      xml_escape("<tag attr=\"a\" single='b'>x & y\x1b\x00\n\tok</tag>"),
      "&lt;tag attr=&quot;a&quot; single=&apos;b&apos;&gt;x &amp; y\n\tok&lt;/tag&gt;"
    );
  }

  #[test]
  fn junit_export_groups_by_file_and_escapes_xml() {
    let xml = format_junit(&sample_summary(), &sample_tests());
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
    assert!(xml.contains("name=\"acme/web &amp; &lt;e2e&gt;\""));
    assert!(xml.contains("tests=\"4\" failures=\"1\" skipped=\"1\" time=\"5.250\""));
    assert!(xml.contains("<testsuite name=\"auth.spec.ts\" tests=\"2\" failures=\"0\" skipped=\"0\" time=\"2.084\">"));
    assert!(
      xml.contains("<testsuite name=\"checkout.spec.ts\" tests=\"2\" failures=\"1\" skipped=\"1\" time=\"2.500\">")
    );
    assert!(xml.contains("name=\"checkout › pays with &lt;card&gt; &amp; &quot;3DS&quot;\""));
    assert!(xml.contains("<failure message=\"Expected &apos;ok&apos; &amp; &lt;200&gt; | got &quot;500&quot;\">"));
    assert!(!xml.contains('\x1b'), "ANSI ESC byte must be stripped from XML");
    assert!(xml.contains("<skipped/>"));
    assert!(xml.ends_with("</testsuites>\n"));
  }

  #[test]
  fn json_export_produces_valid_structured_report() {
    let raw = format_json_report(&sample_summary(), &sample_tests()).unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["browser"], "chromium");
    assert_eq!(parsed["durationMs"], 5250);
    assert_eq!(parsed["counts"]["total"], 4);
    assert_eq!(parsed["tests"].as_array().unwrap().len(), 4);
    assert_eq!(parsed["tests"][1]["outcome"], "failed");
  }

  #[test]
  fn markdown_export_renders_gfm_summary_table_with_escaped_pipes() {
    let md = format_markdown(&sample_summary(), &sample_tests());
    assert!(md.contains("## acme/web & <e2e> — failed"));
    assert!(md.contains("**Browser:** chromium"));
    assert!(md.contains("**Branch:** `main`"));
    assert!(md.contains("**Commit:** `abcdef1`"));
    assert!(md.contains("**Duration:** 5.250s"));
    assert!(md.contains("| Status | Test | File | Duration | Error |"));
    assert!(md.contains("| failed | checkout › pays with <card> & \"3DS\" | `checkout.spec.ts:40` | 2.500s | Expected 'ok' & <200> \\| got \"500\" |"));
  }

  #[test]
  fn html_escape_escapes_xss_vectors() {
    assert_eq!(
      html_escape("<script>alert('xss' & \"1\")</script>\0"),
      "&lt;script&gt;alert(&#39;xss&#39; &amp; &quot;1&quot;)&lt;/script&gt;"
    );
    assert_eq!(
      safe_http_href("https://example.com/runs/1"),
      Some("https://example.com/runs/1")
    );
    assert_eq!(safe_http_href("javascript:alert(1)"), None);
    assert_eq!(safe_http_href("data:text/html,<script>alert(1)</script>"), None);
  }

  #[test]
  fn html_export_renders_kpis_filters_run_link_and_escapes_xss() {
    let mut summary = sample_summary();
    summary.suite.name = "checkout <script>alert(1)</script> & \"e2e\"".to_owned();
    summary.url = "https://ferricheck.example.com/orgs/acme/projects/web/suite-runs/1?a=1&b=\"2\"".to_owned();
    let mut tests = sample_tests();
    tests[1].error = Some("<img src=x onerror=alert('xss')>\nExpected 200".to_owned());

    let html = format_html(&summary, &tests);
    assert!(html.starts_with("<!DOCTYPE html>\n"));
    assert!(html.contains("@media (prefers-color-scheme: dark)"));
    assert!(html.contains("data-filter=\"failed\""));
    assert!(html.contains("id=\"test-search\""));
    assert!(html.contains("<div class=\"kpi-label\">Duration</div><div class=\"kpi-value\">5.250s</div>"));
    assert!(html.contains("checkout &lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;e2e&quot;"));
    assert!(html.contains("&lt;img src=x onerror=alert(&#39;xss&#39;)&gt;"));
    assert!(
      html.contains(
        "href=\"https://ferricheck.example.com/orgs/acme/projects/web/suite-runs/1?a=1&amp;b=&quot;2&quot;\""
      )
    );
    assert!(
      !html.contains("<script>alert(1)</script>"),
      "raw script tag must be escaped"
    );
    assert!(
      !html.contains("<img src=x onerror="),
      "raw img XSS payload must be escaped"
    );
    assert!(!html.contains("pays with <card>"), "test title HTML must be escaped");

    // Unsafe href schemes in summary.url are omitted rather than rendered.
    summary.url = "javascript:alert(1)".to_owned();
    let unsafe_html = format_html(&summary, &tests);
    assert!(!unsafe_html.contains("javascript:alert(1)"));
  }

  #[test]
  fn html_export_sets_nosniff_and_sandbox_csp_headers() {
    let summary = sample_summary();
    let tests = sample_tests();
    let html_resp = build_export_response(Uuid::nil(), ExportFormat::Html, &summary, &tests).unwrap();
    assert_eq!(
      html_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS),
      Some(&HeaderValue::from_static("nosniff"))
    );
    assert_eq!(
      html_resp.headers().get(header::CONTENT_SECURITY_POLICY),
      Some(&HeaderValue::from_static(HTML_EXPORT_CSP))
    );

    let json_resp = build_export_response(Uuid::nil(), ExportFormat::Json, &summary, &tests).unwrap();
    assert_eq!(
      json_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS),
      Some(&HeaderValue::from_static("nosniff"))
    );
    assert!(json_resp.headers().get(header::CONTENT_SECURITY_POLICY).is_none());
  }

  #[test]
  fn ctrf_export_produces_valid_common_test_report_format() {
    let summary = sample_summary();
    let tests = sample_tests();
    let raw = format_ctrf(&summary, &tests).unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();

    assert_eq!(parsed["results"]["tool"]["name"], "ferricheck");
    assert_eq!(parsed["results"]["summary"]["tests"], 4);
    assert_eq!(parsed["results"]["summary"]["passed"], 2);
    assert_eq!(parsed["results"]["summary"]["failed"], 1);
    assert_eq!(parsed["results"]["summary"]["skipped"], 1);
    assert_eq!(parsed["results"]["summary"]["pending"], 0);
    assert_eq!(parsed["results"]["summary"]["other"], 0);
    assert!(
      parsed["results"]["summary"]["stop"].as_i64().unwrap() > parsed["results"]["summary"]["start"].as_i64().unwrap()
    );
    assert_eq!(parsed["results"]["environment"]["branchName"], "main");

    let items = parsed["results"]["tests"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["name"], "auth › logs in");
    assert_eq!(items[0]["status"], "passed");
    assert_eq!(items[0]["duration"], 1234);
    assert_eq!(items[0]["filePath"], "auth.spec.ts");
    assert_eq!(items[0]["line"], 12);
    assert_eq!(items[1]["status"], "failed");
    assert_eq!(items[1]["message"], "Expected 'ok' & <200> | got \"500\"");
    assert!(items[1]["trace"].as_str().unwrap().contains("stack line"));
    assert_eq!(items[3]["status"], "passed");
    assert_eq!(items[3]["flaky"], true);

    let resp = build_export_response(Uuid::nil(), ExportFormat::Ctrf, &summary, &tests).unwrap();
    assert_eq!(
      resp.headers().get(header::CONTENT_TYPE),
      Some(&HeaderValue::from_static("application/json"))
    );
    assert!(
      resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap()
        .contains(".ctrf.json")
    );
  }

  #[test]
  fn sarif_export_produces_valid_v210_code_scanning_report() {
    let summary = sample_summary();
    let tests = sample_tests();
    let raw = format_sarif(&summary, &tests).unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();

    assert_eq!(parsed["version"], "2.1.0");
    assert_eq!(parsed["$schema"], "https://json.schemastore.org/sarif-2.1.0.json");
    let runs = parsed["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["tool"]["driver"]["name"], "ferricheck");
    assert_eq!(runs[0]["tool"]["driver"]["rules"][0]["id"], "test-failure");
    assert_eq!(runs[0]["invocations"][0]["executionSuccessful"], false);

    let results = runs[0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "test-failure");
    assert_eq!(results[0]["level"], "error");
    assert!(results[0]["message"]["text"].as_str().unwrap().contains("checkout ›"));
    assert_eq!(
      results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
      "checkout.spec.ts"
    );
    assert_eq!(
      results[0]["locations"][0]["physicalLocation"]["region"]["startLine"],
      40
    );
    assert_eq!(results[0]["partialFingerprints"]["primaryLocationLineHash"], "t-fail");

    let resp = build_export_response(Uuid::nil(), ExportFormat::Sarif, &summary, &tests).unwrap();
    assert_eq!(
      resp.headers().get(header::CONTENT_TYPE),
      Some(&HeaderValue::from_static("application/sarif+json"))
    );
    assert!(
      resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap()
        .contains(".sarif")
    );

    // Backslashes are normalized to forward slashes and empty files omit `locations`.
    let mut edge_tests = sample_tests();
    if let Some(failed) = edge_tests.iter_mut().find(|t| t.outcome == "failed") {
      failed.file = r"e2e\win\checkout.spec.ts".to_owned();
    }
    let mut no_file = sample_tests().into_iter().find(|t| t.outcome == "failed").unwrap();
    no_file.stable_id = "t-no-file".to_owned();
    no_file.file = "   ".to_owned();
    edge_tests.push(no_file);
    let edge_raw = format_sarif(&summary, &edge_tests).unwrap();
    let edge_parsed: Value = serde_json::from_str(&edge_raw).unwrap();
    let edge_results = edge_parsed["runs"][0]["results"].as_array().unwrap();
    assert_eq!(edge_results.len(), 2);
    assert_eq!(
      edge_results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
      "e2e/win/checkout.spec.ts"
    );
    assert!(
      edge_results[1].get("locations").is_none(),
      "empty file path must omit locations"
    );
  }

  #[test]
  fn issue_url_validation_accepts_http_and_https_and_rejects_unsafe_schemes() {
    assert_eq!(validate_issue_url(None).unwrap(), None);
    assert_eq!(validate_issue_url(Some("   ".to_owned())).unwrap(), None);
    assert_eq!(
      validate_issue_url(Some("  https://github.com/acme/web/issues/42  ".to_owned())).unwrap(),
      Some("https://github.com/acme/web/issues/42".to_owned())
    );
    assert_eq!(
      validate_issue_url(Some("http://jira.local:8080/browse/WEB-1".to_owned())).unwrap(),
      Some("http://jira.local:8080/browse/WEB-1".to_owned())
    );
    assert_eq!(
      validate_issue_url(Some("HTTPS://linear.app/acme/issue/ENG-1".to_owned())).unwrap(),
      Some("https://linear.app/acme/issue/ENG-1".to_owned())
    );

    for bad in [
      "javascript:alert(1)",
      "file:///etc/passwd",
      "data:text/html,<script>alert(1)</script>",
      "ftp://example.com/issue",
      "https://",
      "https:///no-host",
      "not-a-url",
      "https://github.com/org/repo/issues/1\nfoo",
      "https://github.com/org/repo/issues/1\tfoo",
      "https://github.com/org/repo/issues/1\r\nfoo",
      "https://github.com/org/repo/issues/1 foo",
      "https://github.com/org/repo/issues/1\x00",
    ] {
      assert!(
        validate_issue_url(Some(bad.to_owned())).is_err(),
        "expected {bad:?} to fail"
      );
    }

    let too_long = format!("https://example.com/{}", "a".repeat(2000));
    assert!(validate_issue_url(Some(too_long)).is_err());
  }

  fn build_synthetic_trace_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
      let mut zip = zip::ZipWriter::new(&mut buffer);
      let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
      for &(name, contents) in entries {
        zip.start_file(name, opts).unwrap();
        zip.write_all(contents.as_bytes()).unwrap();
      }
      zip.finish().unwrap();
    }
    buffer.into_inner()
  }

  #[test]
  fn extract_heal_hints_from_trace_ranks_candidates_and_skips_assertions() {
    let stream = concat!(
      r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"linux","wallTime":1000,"monotonicTime":0,"title":"checkout","options":{}}"#,
      "\n",
      r##"{"type":"before","callId":"call@1","startTime":10,"class":"Locator","method":"click","title":"locator.click","params":{"selector":"#old-checkout-btn"},"locatorBundle":{"role":"button","name":"Complete Purchase","testId":"checkout-submit","css":"#old-checkout-btn","tag":"button","landmark":"main"}}"##,
      "\n",
      r#"{"type":"after","callId":"call@1","endTime":50,"error":{"name":"TimeoutError","message":"locator not found"},"pageElements":[{"ariaRole":"button","accessibleName":"Cancel","tag":"button","attributes":{"id":"cancel-btn"},"ancestorRoles":["main"],"siblingIndex":0},{"ariaRole":"button","accessibleName":"Complete Purchase","tag":"button","attributes":{"id":"new-checkout-btn-v2","data-testid":"checkout-submit"},"ancestorRoles":["main","form"],"siblingIndex":1}]}"#,
      "\n",
      r##"{"type":"before","callId":"call@2","startTime":60,"class":"LocatorAssertions","method":"toBeVisible","title":"expect(locator).toBeVisible","params":{"selector":"#old-checkout-btn"},"locatorBundle":{"role":"button","name":"Complete Purchase","testId":"checkout-submit"}}"##,
      "\n",
      r#"{"type":"after","callId":"call@2","endTime":90,"error":{"name":"AssertionError","message":"not visible"}}"#,
      "\n",
    );
    let archive = build_synthetic_trace_zip(&[("trace.trace", stream)]);

    let hints = extract_heal_hints_from_trace(&archive);
    assert!(hints.len() >= 2, "expected ranked test_id + role hints, got {hints:?}");
    assert_eq!(hints[0].action, "Locator.click");
    assert_eq!(hints[0].failed_selector, "#old-checkout-btn");
    assert_eq!(hints[0].suggested, "getByTestId('checkout-submit')");
    assert_eq!(hints[0].strategy, "test_id");
    assert!(hints[0].confidence >= 0.95, "got {}", hints[0].confidence);
    assert_eq!(hints[1].suggested, "getByRole('button', { name: 'Complete Purchase' })");
    assert_eq!(hints[1].strategy, "role_and_name");
    assert!(hints[0].confidence >= hints[1].confidence);
    // Assertion calls must never be healed.
    assert!(
      hints
        .iter()
        .all(|h| !h.action.contains("Assertions") && !h.action.contains("toBeVisible")),
      "assertions must never emit heal hints: {hints:?}"
    );
  }

  #[test]
  fn extract_heal_hints_from_trace_handles_corrupt_empty_and_unmatched_archives() {
    assert_eq!(extract_heal_hints_from_trace(&[]), Vec::new());
    assert_eq!(extract_heal_hints_from_trace(b"not a zip archive at all"), Vec::new());

    // Valid zip without any `.trace` streams.
    let no_trace = build_synthetic_trace_zip(&[("readme.txt", "hello")]);
    assert_eq!(extract_heal_hints_from_trace(&no_trace), Vec::new());

    // Trace with only passing actions / no matching candidates returns empty cleanly.
    let passing_stream = concat!(
      r#"{"version":8,"type":"context-options","origin":"library","browserName":"chromium","platform":"linux","wallTime":1000,"monotonicTime":0,"title":"ok","options":{}}"#,
      "\n",
      r##"{"type":"before","callId":"call@1","startTime":10,"class":"Locator","method":"click","title":"locator.click","params":{"selector":"#ok"}}"##,
      "\n",
      r#"{"type":"after","callId":"call@1","endTime":20}"#,
      "\n",
    );
    let passing_zip = build_synthetic_trace_zip(&[("trace.trace", passing_stream)]);
    assert_eq!(extract_heal_hints_from_trace(&passing_zip), Vec::new());
  }

  #[test]
  fn heal_temp_dir_uses_0700_permissions_and_concurrency_cap_is_bounded() {
    let dir = create_heal_temp_dir().unwrap();
    let _guard = TempDirGuard(dir.clone());
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
      assert_eq!(mode, 0o700, "heal-hints temp dir must be mode 0700");
    }
    assert_eq!(MAX_CONCURRENT_HEAL_EXTRACTIONS, 8);
  }
}
