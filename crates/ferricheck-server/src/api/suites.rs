//! Suite runs: CI ships a ferridriver suite (JS/TS specs or Cucumber
//! features) with every file it needs, and the control plane runs its
//! tests across a pool's workers, recording each attempt as it finishes.
//!
//! The client uploads the suite's files and ferridriver's listing of its
//! tests as blobs (see `blobs`), then starts a run naming both. The run's
//! tests are grouped into units, one `suite` job each (see
//! `engine::suites`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::{Artifact, ArtifactKind, MAX_LABELS, valid_label};
use ferricheck_core::suite::{ListedTest, Listing, valid_digest};
use ferricheck_core::{BrowserName, SuiteMode};
use futures::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::api::wait::{self, Wait};
use crate::auth::{Actor, OrgAccess, ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::engine::results;
use crate::engine::suites::{self, DEFAULT_UNIT_MS, RunQueue};
use crate::error::{ApiError, ApiResult};
use crate::events::{Event, publish, wake_location};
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
    .routes(routes!(suite_result))
    .routes(routes!(result_artifact))
    .routes(routes!(unit_events))
    .routes(routes!(get_test))
    .routes(routes!(check_tests))
}

/// Where a run came from in CI. `buildId` and `attempt` together name at
/// most one run per project: starting it again returns that run.
#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteCi {
  /// `github`, `gitlab`, `buildkite`, or any name.
  pub provider: Option<String>,
  pub repository: Option<String>,
  pub branch: Option<String>,
  pub commit: Option<String>,
  pub build_id: Option<String>,
  /// The build's attempt, from 1.
  pub attempt: Option<i32>,
  pub url: Option<String>,
}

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
  /// What tests' identities are scoped to inside the project: a repository
  /// and directory, such as `acme/web:e2e`. Defaults to the repository and
  /// workdir, or `default`.
  pub source: Option<String>,
  #[serde(default)]
  pub ci: SuiteCi,
  /// The pool to run on, by location slug. Defaults to a location with a
  /// worker online that runs suites, the organization's own first.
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
  /// With `rerunOf`, only the tests that did not pass there.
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
  /// No final result yet.
  pub pending: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRunSummary {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub environment: Option<String>,
  /// The pool's location slug.
  pub location: String,
  pub mode: SuiteMode,
  pub source: String,
  pub ci: SuiteCi,
  /// `running`, then `passed`, `failed`, `not_judged` (the platform could
  /// not run some tests) or `cancelled`.
  pub status: String,
  /// Why it stopped early or was not judged.
  pub reason: Option<String>,
  pub counts: SuiteCounts,
  pub created_at: DateTime<Utc>,
  pub started_at: Option<DateTime<Utc>>,
  pub finished_at: Option<DateTime<Utc>>,
  /// Who started it: a person's name or an API key's.
  pub created_by: Option<String>,
  /// The run's page in the web app.
  pub url: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuiteRun {
  #[serde(flatten)]
  pub summary: SuiteRunSummary,
  pub manifest: String,
  pub workdir: String,
  pub config: Option<String>,
  pub labels: Vec<String>,
  pub browser: String,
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
  pub expected_ms: i32,
  /// How often these tests had been handed out, this time included.
  pub delivery: i16,
  /// The lost unit whose tests this one runs again.
  pub replaces: Option<Uuid>,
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
    r#"SELECT r.manifest, r.listing, r.mode, r.workdir, r.config, r.source,
              (SELECT e.name FROM environments e WHERE e.id = r.environment_id) AS environment,
              l.slug AS location, r.labels, r.browser, r.max_failures, r.retries, r.workers, r.env_names
       FROM suite_runs r JOIN locations l ON l.id = r.location_id
       WHERE r.id = $1 AND r.org_id = $2 AND r.project_id = $3"#,
    id,
    access.org_id,
    project,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::invalid("rerunOf", "no suite run of this project with that id"))
}

/// The tests that passed (or were skipped) in a run.
async fn passed_in(state: &AppState, run: Uuid) -> ApiResult<BTreeSet<String>> {
  let passed = sqlx::query_scalar!(
    r#"SELECT t.stable_id FROM tests t
       WHERE EXISTS (SELECT 1 FROM test_results r WHERE r.test_id = t.id AND r.suite_run_id = $1
                     AND r.status IN ('passed', 'skipped'))"#,
    run,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(passed.into_iter().collect())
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
    (None, true) => return Err(ApiError::invalid("onlyFailed", "onlyFailed needs rerunOf")),
    _ => None,
  };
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
      previous.as_ref().map(|p| p.labels.clone()).unwrap_or_default()
    } else {
      request.labels
    },
  )?;
  let browser = match (request.browser, &previous) {
    (Some(browser), _) => browser,
    (None, Some(previous)) => previous.browser.parse().map_err(anyhow::Error::from)?,
    (None, None) => BrowserName::Chromium,
  };
  let max_failures = request.max_failures.or(previous.as_ref().and_then(|p| p.max_failures));
  if max_failures.is_some_and(|n| n < 1) {
    return Err(ApiError::invalid("maxFailures", "maxFailures must be at least 1"));
  }
  let retries = request.retries.or(previous.as_ref().and_then(|p| p.retries));
  if retries.is_some_and(|n| !(0..=10).contains(&n)) {
    return Err(ApiError::invalid("retries", "retries must be 0 to 10"));
  }
  let workers = request.workers.or(previous.as_ref().map(|p| p.workers)).unwrap_or(1);
  if !(1..=32).contains(&workers) {
    return Err(ApiError::invalid("workers", "workers must be 1 to 32"));
  }
  let env = env_names_of(if request.env.is_empty() {
    previous.as_ref().map(|p| p.env_names.clone()).unwrap_or_default()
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
  })
}

/// The pool a run (or a listing, by `kind`) goes to: the one asked for,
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
async fn read_listing(state: &AppState, org: Uuid, digest: &str) -> ApiResult<Listing> {
  let size = sqlx::query_scalar!("SELECT size FROM blobs WHERE org_id = $1 AND digest = $2", org, digest)
    .fetch_optional(&state.db)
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

/// Every name must be a secret or variable the run can read.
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
      format!("no secret or variable {unknown} in this project"),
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
  Ok(SuiteCi {
    provider: optional_text("ci.provider", given.provider, 40)?,
    repository: optional_text("ci.repository", given.repository, 200)?,
    branch: optional_text("ci.branch", given.branch, 255)?,
    commit: optional_text("ci.commit", given.commit, 64)?,
    build_id: optional_text("ci.buildId", given.build_id, 200)?,
    attempt: Some(given.attempt.unwrap_or(1).max(1)),
    url: optional_text("ci.url", given.url, 2000)?,
  })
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
    Some(given) => Some(crate::api::tunnels::resolve(state, project, &given).await?),
    None => None,
  };
  let skip_web_server = request.skip_web_server;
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
  let known = sqlx::query_scalar!(
    "UPDATE manifests SET used_at = now() WHERE org_id = $1 AND digest = $2 RETURNING digest",
    access.org_id,
    settings.manifest,
  )
  .fetch_optional(&state.db)
  .await?;
  if known.is_none() {
    return Err(ApiError::invalid("manifest", "upload the manifest first"));
  }
  let listing = read_listing(state, access.org_id, &settings.listing).await?;
  let mut seen = BTreeSet::new();
  let tests: Vec<ListedTest> = listing
    .tests
    .into_iter()
    .filter(|test| {
      settings
        .only
        .as_ref()
        .is_none_or(|passed| !passed.contains(&test.stable_id))
    })
    .filter(|test| seen.insert(test.stable_id.clone()))
    .collect();
  if tests.is_empty() {
    return Err(ApiError::invalid("listing", "there are no tests to run"));
  }
  if tests.len() > MAX_TESTS {
    return Err(ApiError::invalid(
      "listing",
      format!("a run has at most {MAX_TESTS} tests"),
    ));
  }
  let source = settings.source.clone().unwrap_or_else(|| match &ci.repository {
    Some(repository) if settings.workdir.is_empty() => repository.clone(),
    Some(repository) => format!("{repository}:{}", settings.workdir),
    None => "default".to_owned(),
  });
  Ok(NewRun {
    project,
    environment,
    location,
    settings,
    tests,
    source,
    ci,
    unit_ms,
    tunnel,
    skip_web_server,
  })
}

/// Inserts the run, its tests' identities and its units with their jobs.
/// `None` when its CI build already has a run, inserted in between.
async fn queue_run(
  conn: &mut sqlx::PgConnection,
  access: &ProjectAccess,
  run: &NewRun,
) -> ApiResult<Option<(Uuid, usize)>> {
  let (created_by, api_key) = actor_ids(&access.actor);
  let (trust_policy, claims) = match &access.actor {
    Actor::ApiKey {
      federation: Some(federation),
      ..
    } => (Some(federation.policy), Some(Value::Object(federation.claims.clone()))),
    _ => (None, None),
  };
  let (settings, ci) = (&run.settings, &run.ci);
  let id = sqlx::query_scalar!(
    "INSERT INTO suite_runs (org_id, project_id, environment_id, location_id, mode, manifest, listing, workdir, source,
                             ci_provider, repository, branch, commit_sha, build_id, build_attempt, build_url, labels,
                             browser, max_failures, retries, workers, env_names, total, created_by, api_key_id, config,
                             trust_policy_id, oidc_claims, tunnel_id, skip_web_server)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23,
             $24, $25, $26, $27, $28, $29, $30)
     ON CONFLICT (org_id, project_id, build_id, build_attempt) WHERE build_id IS NOT NULL DO NOTHING
     RETURNING id",
    access.org_id,
    run.project,
    run.environment,
    run.location,
    settings.mode.as_str(),
    settings.manifest,
    settings.listing,
    settings.workdir,
    run.source,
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
  )
  .fetch_optional(&mut *conn)
  .await?;
  let Some(id) = id else {
    return Ok(None);
  };
  let ids = results::upsert_tests(conn, access.org_id, run.project, &run.source, None, &run.tests).await?;
  let durations = suites::expected_durations(conn, run.project, &run.source, &run.tests).await?;
  let items: Vec<(Option<&str>, u64)> = run
    .tests
    .iter()
    .zip(&durations)
    .map(|(test, ms)| (test.group_key.as_deref(), *ms))
    .collect();
  let planned = suites::plan(&items, run.unit_ms);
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

/// Starts a suite run: its tests are grouped into units that the pool's
/// workers take as they free up. A CI build and attempt that already has a
/// run gets it back (`200`), so a retried step does not run the suite twice.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs", tag = "suites", params(("org" = String, Path), ("project" = String, Path)),
  request_body = SuiteRunRequest,
  responses((status = 201, body = SuiteRun), (status = 200, body = SuiteRun)))]
async fn create_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(mut request): Json<SuiteRunRequest>,
) -> ApiResult<(StatusCode, Json<SuiteRun>)> {
  access.allow(ProjectAction::SuitesRun)?;
  let project = access.project_id;
  let ci = verified_ci(&access.actor, ci_of(std::mem::take(&mut request.ci))?);
  let attempt = ci.attempt.unwrap_or(1);
  if let Some(build) = &ci.build_id
    && let Some(existing) = existing_build(&state, access.org_id, project, build, attempt).await?
  {
    return same_build(&state, &access, existing, &request).await;
  }
  let run = new_run(&state, &access, request, ci).await?;
  let mut tx = state.db.begin().await?;
  let Some((id, units)) = queue_run(&mut tx, &access, &run).await? else {
    // Another request for the same build got there first.
    drop(tx);
    let build = run.ci.build_id.as_deref().unwrap_or_default();
    let existing = existing_build(&state, access.org_id, project, build, attempt)
      .await?
      .ok_or(ApiError::NotFound("suite run"))?;
    return Ok((StatusCode::OK, Json(load(&state, &access, existing.0).await?)));
  };
  audit::record(
    &mut *tx,
    &access,
    "suites.started",
    id,
    json!({ "tests": run.tests.len(), "units": units, "manifest": run.settings.manifest, "branch": run.ci.branch,
            "commit": run.ci.commit, "buildId": run.ci.build_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(project),
    "suite.updated",
    json!({ "suiteRunId": id, "status": "running" }),
  )
  .await?;
  tx.commit().await?;
  metrics::counter!("ferricheck_suite_units_queued_total").increment(units as u64);
  Ok((StatusCode::CREATED, Json(load(&state, &access, id).await?)))
}

async fn existing_build(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  build: &str,
  attempt: i32,
) -> ApiResult<Option<(Uuid, String, String)>> {
  Ok(
    sqlx::query!(
      "SELECT id, manifest, listing FROM suite_runs
       WHERE org_id = $1 AND project_id = $2 AND build_id = $3 AND build_attempt = $4",
      org,
      project,
      build,
      attempt,
    )
    .fetch_optional(&state.db)
    .await?
    .map(|row| (row.id, row.manifest, row.listing)),
  )
}

/// The run a build already has, as long as it is the same suite: the same
/// build and attempt shipping different files is a mistake to point out.
async fn same_build(
  state: &AppState,
  access: &ProjectAccess,
  existing: (Uuid, String, String),
  request: &SuiteRunRequest,
) -> ApiResult<(StatusCode, Json<SuiteRun>)> {
  let (id, manifest, listing) = existing;
  let differs = |given: Option<&String>, kept: &str| given.is_some_and(|given| given != kept);
  if differs(request.manifest.as_ref(), &manifest) || differs(request.listing.as_ref(), &listing) {
    return Err(ApiError::Conflict(
      "this build and attempt already ran a suite with other files; give each suite of a build its own build id"
        .to_owned(),
    ));
  }
  Ok((StatusCode::OK, Json(load(state, access, id).await?)))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SuiteRunFilter {
  pub branch: Option<String>,
  /// `running`, `passed`, `failed`, `not_judged` or `cancelled`.
  pub status: Option<String>,
}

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
    suite_runs(&state, &access.slug, &Within::project(&access), &cursor, &filter).await?,
  ))
}

/// The recent suite runs of every project the caller reaches, or of those
/// `project` names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/suite-runs", tag = "suites",
  params(("org" = String, Path), Cursor, SuiteRunFilter, ProjectFacet), responses((status = 200, body = Page<SuiteRunSummary>)))]
async fn list_org_suite_runs(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<SuiteRunFilter>,
  axum_extra::extract::Query(facet): axum_extra::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<SuiteRunSummary>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(suite_runs(&state, &access.slug, &within, &cursor, &filter).await?))
}

async fn suite_runs(
  state: &AppState,
  org_slug: &str,
  within: &Within,
  cursor: &Cursor,
  filter: &SuiteRunFilter,
) -> ApiResult<Page<SuiteRunSummary>> {
  let limit = cursor.limit();
  let ids = sqlx::query_scalar!(
    "SELECT r.id FROM suite_runs r JOIN projects p ON p.id = r.project_id
     WHERE ($6::uuid IS NULL OR p.org_id = $6) AND p.deleted_at IS NULL
       AND ($1::uuid[] IS NULL OR r.project_id = ANY($1)) AND r.id < $2
       AND ($3::text IS NULL OR r.branch = $3) AND ($4::text IS NULL OR r.status = $4)
     ORDER BY r.id DESC LIMIT $5",
    within.projects(),
    cursor.before(),
    filter.branch.as_deref().filter(|b| !b.is_empty()),
    filter.status.as_deref().filter(|s| !s.is_empty()),
    limit + 1,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  let summaries = summaries(state, org_slug, within, &ids).await?;
  Ok(Page::from_overfetch(summaries, limit, |run| run.id))
}

/// The runs `ids` among the projects `within`, in that order.
async fn summaries(state: &AppState, org_slug: &str, within: &Within, ids: &[Uuid]) -> ApiResult<Vec<SuiteRunSummary>> {
  let rows = sqlx::query!(
    r#"SELECT r.id, r.project_id, p.slug AS project_slug,
              (SELECT e.name FROM environments e WHERE e.id = r.environment_id) AS environment,
              l.slug AS location, r.mode, r.source,
              r.ci_provider, r.repository, r.branch, r.commit_sha, r.build_id, r.build_attempt, r.build_url, r.status,
              r.reason, r.total, r.passed, r.failed, r.flaky, r.skipped, r.created_at, r.started_at, r.finished_at,
              coalesce((SELECT coalesce(u.name, u.email) FROM users u WHERE u.id = r.created_by),
                       (SELECT k.name FROM api_keys k WHERE k.id = r.api_key_id)) AS created_by
       FROM unnest($1::uuid[]) WITH ORDINALITY AS x(id, n)
       JOIN suite_runs r ON r.id = x.id
       JOIN projects p ON p.id = r.project_id
       JOIN locations l ON l.id = r.location_id
       WHERE ($2::uuid[] IS NULL OR r.project_id = ANY($2)) AND ($3::uuid IS NULL OR p.org_id = $3)
       ORDER BY x.n"#,
    ids,
    within.projects(),
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  let mut summaries = Vec::with_capacity(rows.len());
  for row in rows {
    let counts = if row.status == "running" {
      let live = suites::counts(&state.db, row.id).await?;
      SuiteCounts {
        total: i64::from(row.total),
        passed: live.passed,
        failed: live.failed,
        flaky: live.flaky,
        skipped: live.skipped,
        pending: (i64::from(row.total) - live.passed - live.failed - live.flaky - live.skipped).max(0),
      }
    } else {
      let settled = i64::from(row.passed + row.failed + row.flaky + row.skipped);
      SuiteCounts {
        total: i64::from(row.total),
        passed: i64::from(row.passed),
        failed: i64::from(row.failed),
        flaky: i64::from(row.flaky),
        skipped: i64::from(row.skipped),
        pending: (i64::from(row.total) - settled).max(0),
      }
    };
    summaries.push(SuiteRunSummary {
      id: row.id,
      project_id: row.project_id,
      environment: row.environment,
      location: row.location,
      mode: row.mode.parse().map_err(anyhow::Error::from)?,
      source: row.source,
      ci: SuiteCi {
        provider: row.ci_provider,
        repository: row.repository,
        branch: row.branch,
        commit: row.commit_sha,
        build_id: row.build_id,
        attempt: Some(row.build_attempt),
        url: row.build_url,
      },
      status: row.status,
      reason: row.reason,
      counts,
      created_at: row.created_at,
      started_at: row.started_at,
      finished_at: row.finished_at,
      created_by: row.created_by,
      url: state
        .config
        .link(&format!("/{}/{}/suites/{}", org_slug, row.project_slug, row.id)),
      project_slug: row.project_slug,
    });
  }
  Ok(summaries)
}

async fn load(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<SuiteRun> {
  let summary = summaries(state, &access.slug, &Within::project(access), &[id])
    .await?
    .pop()
    .ok_or(ApiError::NotFound("suite run"))?;
  let run = sqlx::query!(
    r#"SELECT r.manifest, r.workdir, r.config, r.labels, r.browser, r.max_failures, r.retries, r.workers, r.env_names,
              t.id AS "tunnel_id?", t.name AS "tunnel_name?", t.ephemeral AS "tunnel_ephemeral?"
       FROM suite_runs r LEFT JOIN tunnels t ON t.id = r.tunnel_id WHERE r.id = $1"#,
    id
  )
  .fetch_one(&state.db)
  .await?;
  let units = sqlx::query!(
    "SELECT id, ordinal, status, cardinality(tests) AS tests, expected_ms, delivery, replaces, runner_name, exit_code,
            cause, error, started_at, finished_at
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
    expected_ms: unit.expected_ms,
    delivery: unit.delivery,
    replaces: unit.replaces,
    runner: unit.runner_name,
    exit_code: unit.exit_code,
    cause: unit.cause,
    error: unit.error,
    started_at: unit.started_at,
    finished_at: unit.finished_at,
  })
  .collect();
  let visual = crate::api::visual::summary(state, access.project_id, Some(id), None, None).await?;
  Ok(SuiteRun {
    visual_url: state
      .config
      .link(&format!("/{}/{}/suites/{id}/visual", access.slug, access.project_slug)),
    visual: (visual.total > 0).then_some(visual),
    summary,
    manifest: run.manifest,
    workdir: run.workdir,
    config: run.config,
    labels: run.labels,
    browser: run.browser,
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
  event.kind == "suite.updated" && event.data["suiteRunId"].as_str() == Some(run.to_string().as_str())
}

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

/// Stops a run: no more units are handed out, and the workers running its
/// units are told to stop at once.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/cancel", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = SuiteRun)))]
async fn cancel_suite_run(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SuiteRun>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::SuitesRun)?;
  let status = sqlx::query_scalar!(
    "SELECT status FROM suite_runs WHERE id = $1 AND project_id = $2",
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("suite run"))?;
  if status == "running" {
    let who = match &access.actor {
      Actor::ApiKey { .. } => "an API key".to_owned(),
      _ => "a person".to_owned(),
    };
    let mut tx = state.db.begin().await?;
    suites::stop(&mut tx, id, Some("cancelled"), &format!("Cancelled by {who}.")).await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(access.project_id),
      "suite.updated",
      json!({ "suiteRunId": id, "status": "cancelled" }),
    )
    .await?;
    audit::record(&mut *tx, &access, "suites.cancelled", id, json!({})).await?;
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

fn artifacts_of(value: Value) -> Vec<ResultArtifact> {
  serde_json::from_value(value).unwrap_or_default()
}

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
    let summary = summaries(&state, &access.slug, &Within::project(&access), &[id])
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
  /// `skipped`, or `pending` while it has no final result.
  pub outcome: String,
  /// The latest attempt's.
  pub duration_ms: Option<i32>,
  pub error: Option<String>,
  pub attempts: Vec<SuiteAttempt>,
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
    });
  }
  out
}

/// Every test of a run with its attempts, folded into how it ended.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), TestsQuery), responses((status = 200, body = Vec<SuiteTest>)))]
async fn suite_run_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(query): Query<TestsQuery>,
) -> ApiResult<Json<Vec<SuiteTest>>> {
  let (_, _, id) = path;
  visible_run(&state, &access, id).await?;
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
  let attempts = sqlx::query!(
    r#"SELECT r.id, r.test_id, u.ordinal, r.location_id, r.delivery, r.attempt, r.final, r.status, r.duration_ms,
              r.error, r.artifacts, r.runner_name
       FROM test_results r JOIN suite_units u ON u.id = r.suite_unit_id
       WHERE r.suite_run_id = $1 ORDER BY r.delivery, r.attempt, r.seq"#,
    id,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| AttemptRow {
    test_id: row.test_id,
    r#final: row.r#final,
    attempt: SuiteAttempt {
      result_id: row.id,
      unit: Some(row.ordinal),
      run_id: None,
      location_id: row.location_id,
      delivery: row.delivery,
      attempt: row.attempt,
      status: row.status,
      duration_ms: row.duration_ms,
      error: row.error,
      artifacts: artifacts_of(row.artifacts),
      runner: row.runner_name,
    },
  })
  .collect();
  let wanted: Option<BTreeSet<&str>> = query
    .outcome
    .as_deref()
    .map(|list| list.split(',').map(str::trim).filter(|s| !s.is_empty()).collect());
  Ok(Json(fold_tests(tests, attempts, wanted.as_ref())))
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
  let attempts = sqlx::query!(
    r#"SELECT r.id, r.test_id, r.run_id AS "run_id!", r.location_id, r.delivery, r.attempt, r.final, r.status,
              r.duration_ms, r.error, r.artifacts, r.runner_name
       FROM test_results r
       WHERE r.first_run_id = $1 ORDER BY r.attempt, r.delivery, r.run_id, r.seq"#,
    first,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| AttemptRow {
    test_id: row.test_id,
    r#final: row.r#final,
    attempt: SuiteAttempt {
      result_id: row.id,
      unit: None,
      run_id: Some(row.run_id),
      location_id: row.location_id,
      delivery: row.delivery,
      attempt: row.attempt,
      status: row.status,
      duration_ms: row.duration_ms,
      error: row.error,
      artifacts: artifacts_of(row.artifacts),
      runner: row.runner_name,
    },
  })
  .collect();
  Ok(fold_tests(tests, attempts, None))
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
    .find_map(|artifact| serde_json::from_value(artifact.clone()).ok())
    .ok_or(ApiError::NotFound("artifact"))?;
  crate::api::runs::serve_artifact(&state, artifact, &headers).await
}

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
  /// Median of the passing attempts.
  pub median_ms: Option<i32>,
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
  TestStats {
    runs: history.len(),
    passed,
    failed,
    flaky,
    flake_rate: if judged == 0 { 0.0 } else { ratio(flaky) / ratio(judged) },
    median_ms: passing.get(passing.len() / 2).copied(),
  }
}

/// A suite test's attempts in its latest runs.
async fn suite_history(state: &AppState, test: Uuid) -> ApiResult<Vec<(TestRun, Vec<SuiteAttempt>)>> {
  let rows = sqlx::query!(
    r#"SELECT r.suite_run_id AS "run!", s.status AS run_status, s.branch, s.commit_sha, s.created_at, r.location_id,
              r.delivery, r.attempt, r.final, r.status, r.duration_ms, r.error
       FROM test_results r JOIN suite_runs s ON s.id = r.suite_run_id
       WHERE r.test_id = $1 AND r.suite_run_id IN (
         SELECT DISTINCT suite_run_id FROM test_results WHERE test_id = $1 AND suite_run_id IS NOT NULL
         ORDER BY suite_run_id DESC LIMIT $2)
       ORDER BY r.suite_run_id DESC, r.delivery, r.attempt"#,
    test,
    i64::try_from(HISTORY_RUNS).unwrap_or(50),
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

/// A test's history across runs: how each ended, how long it took, and how
/// often it was flaky. A browser check's tests read the same way, each of
/// its retry chains one run.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/tests/{id}", tag = "suites",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = TestDetail)))]
async fn get_test(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<TestDetail>> {
  let (_, _, id) = path;
  let test = sqlx::query!(
    r#"SELECT id, project_id, source, stable_id, title_path, file, line, tags, config_project, check_id,
              (SELECT c.name FROM checks c WHERE c.id = tests.check_id) AS "check_name?"
       FROM tests WHERE id = $1 AND project_id = $2"#,
    id,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("test"))?;
  let runs = if test.check_id.is_some() {
    monitor_history(&state, id).await?
  } else {
    suite_history(&state, id).await?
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
    stats: stats_of(&runs),
    history: runs.into_iter().map(|(run, _)| run).collect(),
  }))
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

/// The tests of a browser check's script, each with its flake rate and
/// duration over the check's latest 50 runs.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/tests", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<CheckTest>)))]
async fn check_tests(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Vec<CheckTest>>> {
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
  Ok(Json(
    tests
      .into_iter()
      .filter_map(|test| {
        let history = history_of(by_test.remove(&test.id)?, |_, _| {});
        Some(CheckTest {
          test_id: test.id,
          title_path: test.title_path,
          file: test.file,
          line: test.line,
          latest: history.first().map(|(run, _)| run.outcome.clone()).unwrap_or_default(),
          stats: stats_of(&history),
        })
      })
      .collect(),
  ))
}
