//! `ferricheck run`: runs a ferridriver suite (JS/TS specs or Cucumber
//! features) on a location's workers instead of this machine. It lists the
//! suite with ferridriver here, ships the files it needs (only those the
//! control plane lacks), starts the run, prints results as they arrive,
//! and exits with the verdict, so a CI step gates on it. A re-attempt of a
//! CI build reruns only the tests that failed in the attempt before.
//!
//! `ferricheck test` is something else: it tries the checks a declaration
//! file describes, once, without deploying them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use ferricheck_core::SuiteMode;
use ferricheck_core::suite::{Listing, pack_header, sha256_hex};
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, NOT_JUDGED_EXIT, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::{Idempotency, Remote};
use crate::trigger::{LONG_POLL_SECONDS, MIN_POLL};

/// What one upload request carries at most; a larger file goes alone.
const PACK_BYTES: u64 = 16 * 1024 * 1024;
const UPLOADS_AT_ONCE: usize = 4;
/// Config files ferridriver finds in a directory by itself.
const CONFIG_NAMES: &[&str] = &[
  "ferridriver.toml",
  "ferridriver.yaml",
  "ferridriver.yml",
  "ferridriver.json",
  "ferridriver.config.ts",
  "ferridriver.config.mts",
  "ferridriver.config.js",
  "ferridriver.config.mjs",
  "playwright.config.ts",
  "playwright.config.mts",
  "playwright.config.js",
  "playwright.config.mjs",
];

#[derive(Debug, clap::Args)]
pub struct RunArgs {
  #[command(flatten)]
  project: ProjectArg,
  /// One of the project's environments, whose variables come before the
  /// project's.
  #[arg(long, env = "FERRICHECK_ENVIRONMENT")]
  environment: Option<String>,
  /// The suite's directory, where its ferridriver config is.
  #[arg(long, short = 'C', value_name = "DIR", default_value = ".")]
  dir: PathBuf,
  /// The ferridriver config file in that directory, when it is not one
  /// ferridriver finds by itself.
  #[arg(long, short = 'c', value_name = "FILE")]
  config: Option<PathBuf>,
  /// Run Cucumber features (`ferridriver bdd`). Without `--bdd` or
  /// `--specs`, features run when the suite lists no specs.
  #[arg(long, conflicts_with = "specs")]
  bdd: bool,
  /// Run JS/TS specs (`ferridriver test`).
  #[arg(long)]
  specs: bool,
  /// The location to run on, by slug. Defaults to one with a worker online
  /// that runs suites.
  #[arg(long, value_name = "SLUG")]
  location: Option<String>,
  /// A label every worker taking the run's tests must carry; repeat for more.
  #[arg(long = "label", value_name = "LABEL")]
  labels: Vec<String>,
  /// The browser the workers must have.
  #[arg(long, value_parser = ["chromium", "firefox", "webkit", "lightpanda"])]
  browser: Option<String>,
  /// Stop handing out tests once this many have failed.
  #[arg(long, value_name = "N")]
  max_failures: Option<u32>,
  /// Retries per failing test, over the suite's own setting.
  #[arg(long, value_name = "N")]
  retries: Option<u32>,
  /// ferridriver workers per unit of tests, each with its own browser.
  #[arg(long, value_name = "N")]
  workers: Option<u16>,
  /// A variable, plain or secret, the suite reads from `process.env`, by
  /// name; repeat for more.
  #[arg(long = "env", value_name = "NAME")]
  env: Vec<String>,
  /// How long a unit of tests should take, in seconds.
  #[arg(long, value_name = "SECONDS")]
  unit_seconds: Option<u32>,
  /// The suite, such as `acme/web:e2e`: what test identities are scoped to
  /// in the project. Defaults to the repository and the suite's directory.
  #[arg(long)]
  source: Option<String>,
  /// The CI build this run belongs to. Detected on GitHub Actions, GitLab
  /// CI and Buildkite; give one per suite when a CI job runs several.
  #[arg(long, env = "FERRICHECK_BUILD_ID")]
  build_id: Option<String>,
  /// Write a report from the merged results, as `NAME=PATH`: `junit`,
  /// `json`, `blob`, or any reporter `ferridriver merge-reports` knows.
  #[arg(long = "reporter", value_name = "NAME=PATH")]
  reporters: Vec<String>,
  /// Start the run and print it without waiting for its verdict.
  #[arg(long)]
  no_wait: bool,
  #[command(flatten)]
  attempts: Attempts,
  #[command(flatten)]
  github: GitHubArgs,
  /// How long to follow the run before giving up on it (it keeps running).
  #[arg(long, value_name = "SECONDS", default_value_t = 3600)]
  timeout: u64,
  /// Send the tests' connections through one of the project's tunnels, by
  /// name. Without a name, open a tunnel from this machine for this run
  /// alone, reaching the hosts the config's `baseURL` and `webServer`
  /// name, and start those web servers here rather than on the workers.
  #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "")]
  tunnel: Option<String>,
  /// A further `host:port` the run's own tunnel reaches, beside what the
  /// config names; repeat for more.
  #[arg(long = "tunnel-allow", value_name = "HOST:PORT", requires = "tunnel")]
  tunnel_allow: Vec<String>,
  /// What a screenshot change nobody approved does to the exit status.
  #[arg(long, value_enum, default_value_t = VisualChanges::Fail)]
  visual_changes: VisualChanges,
  /// The `ferridriver` binary that lists the suite and merges reports.
  #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
  ferridriver: PathBuf,
  /// Selects tests as `ferridriver test --list` would: files, `--grep`,
  /// `--tag`, `--project` (ferridriver's), `--tags` for features.
  #[arg(last = true, value_name = "FILTER")]
  filter: Vec<String>,
  #[command(flatten)]
  remote: Remote,
  #[command(flatten)]
  idempotency: Idempotency,
}

/// What a re-attempt runs, and what a flaky test does to the exit status.
#[derive(Debug, clap::Args)]
struct Attempts {
  /// On a re-attempt of a CI build, run every test, not only those that
  /// had no final pass in the attempt before.
  #[arg(long)]
  rerun_all: bool,
  /// Exit 1 when any test was flaky (failed, then passed on a retry).
  #[arg(long)]
  fail_on_flaky: bool,
}

/// What the run tells GitHub, with the job's `GITHUB_TOKEN`.
#[derive(Debug, clap::Args)]
struct GitHubArgs {
  /// Post the run as a commit status (`ferricheck/<suite>`) on the commit
  /// it tested; the token needs `statuses: write`.
  #[arg(long)]
  github_status: bool,
  /// Write the run's verdict, failed and flaky tests to the pull request it
  /// tested, as one comment per suite edited on each run; the token needs
  /// `pull-requests: write`.
  #[arg(long)]
  pr_comment: bool,
}

/// What screenshots that changed, are new or could not be taken do to the
/// command's exit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum VisualChanges {
  /// Fail until each one is approved (or rejected and fixed), even when
  /// every test passed.
  Fail,
  /// Pass when the only failures are screenshot comparisons, printing them
  /// with the link to review them.
  Pass,
}

/// A run's screenshots, as its verdict reads them.
#[derive(Debug, Default)]
struct Visual {
  /// Changes nobody approved, rejected ones and screenshots not taken.
  outstanding: u64,
  line: String,
  /// Every test that failed did so on a screenshot comparison alone.
  only_screenshots_failed: bool,
}

/// A reporter to write once the run ends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Report {
  name: String,
  path: PathBuf,
}

fn reports(given: &[String]) -> anyhow::Result<Vec<Report>> {
  given
    .iter()
    .map(|spec| {
      let (name, path) = spec
        .split_once('=')
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .with_context(|| format!("`--reporter {spec}`: give it as NAME=PATH, such as junit=results.xml"))?;
      let path = PathBuf::from(path);
      let path = if path.is_absolute() {
        path
      } else {
        std::env::current_dir()?.join(path)
      };
      Ok(Report {
        name: name.to_owned(),
        path,
      })
    })
    .collect()
}

/// `ferridriver <mode> --list --format json` in the suite's directory, with
/// only its own config, as the workers will run it.
async fn list(args: &RunArgs, dir: &Path, mode: SuiteMode) -> anyhow::Result<(Vec<u8>, Listing)> {
  let mut command = tokio::process::Command::new(&args.ferridriver);
  command
    .current_dir(dir)
    .arg(mode.as_str())
    .args(["--list", "--format", "json", "--no-inherit"])
    .stdin(Stdio::null())
    .env("NO_COLOR", "1");
  if let Some(config) = &args.config {
    command.arg("-c").arg(config);
  }
  command.args(&args.filter);
  let output = command
    .output()
    .await
    .with_context(|| format!("running {}", args.ferridriver.display()))?;
  let listing: Option<Listing> = serde_json::from_slice(&output.stdout).ok();
  match listing {
    Some(listing) if output.status.success() || !listing.errors.is_empty() => Ok((output.stdout, listing)),
    _ => bail!(
      "`ferridriver {} --list` failed ({}):\n{}{}",
      mode.as_str(),
      output.status,
      String::from_utf8_lossy(&output.stderr).trim(),
      String::from_utf8_lossy(&output.stdout).trim()
    ),
  }
}

/// Uploads the blobs the project lacks, in packs side by side.
async fn upload(remote: &Remote, project: &str, wanted: &BTreeMap<String, Blob>) -> anyhow::Result<(usize, u64)> {
  let digests: Vec<&String> = wanted.keys().collect();
  let mut missing = Vec::new();
  for chunk in digests.chunks(50_000) {
    let answer = remote
      .send(
        Method::POST,
        &projects::path(project, "blobs/missing"),
        Some(&json!({ "digests": chunk })),
      )
      .await?;
    missing.extend(
      answer["missing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned),
    );
  }
  let mut packs: Vec<Vec<String>> = Vec::new();
  let mut size = PACK_BYTES;
  for digest in &missing {
    let blob = wanted
      .get(digest)
      .context("the control plane asked for a blob never offered")?;
    if size + blob.size > PACK_BYTES {
      packs.push(Vec::new());
      size = 0;
    }
    size += blob.size;
    if let Some(pack) = packs.last_mut() {
      pack.push(digest.clone());
    }
  }
  let bytes: u64 = missing.iter().filter_map(|d| wanted.get(d)).map(|b| b.size).sum();
  let mut running = tokio::task::JoinSet::new();
  let mut queue = packs.into_iter();
  loop {
    while running.len() < UPLOADS_AT_ONCE {
      let Some(pack) = queue.next() else { break };
      let blobs: Vec<(String, Blob)> = pack
        .iter()
        .filter_map(|d| wanted.get(d).map(|b| (d.clone(), b.clone())))
        .collect();
      let remote = remote.clone();
      let path = projects::path(project, "blobs");
      running.spawn(async move {
        let mut body = Vec::new();
        for (digest, blob) in blobs {
          let bytes = blob.read().await?;
          body.extend_from_slice(pack_header(&digest, bytes.len() as u64).as_bytes());
          body.extend_from_slice(&bytes);
        }
        remote
          .send_bytes(Method::POST, &path, &body, "application/octet-stream")
          .await
          .map(|_| ())
      });
    }
    match running.join_next().await {
      Some(done) => done.context("an upload stopped")??,
      None => break,
    }
  }
  Ok((missing.len(), bytes))
}

/// Where a blob's bytes come from.
#[derive(Debug, Clone)]
enum Source {
  File(PathBuf),
  Bytes(std::sync::Arc<Vec<u8>>),
}

#[derive(Debug, Clone)]
struct Blob {
  size: u64,
  source: Source,
}

impl Blob {
  async fn read(&self) -> anyhow::Result<Vec<u8>> {
    match &self.source {
      Source::File(path) => tokio::fs::read(path)
        .await
        .with_context(|| format!("reading {}", path.display())),
      Source::Bytes(bytes) => Ok(bytes.as_ref().clone()),
    }
  }
}

fn plural(n: u64, word: &str) -> String {
  if n == 1 {
    format!("1 {word}")
  } else {
    format!("{n} {word}s")
  }
}

/// The config file ferridriver uses in `dir`, given or found.
fn config_file(dir: &Path, given: Option<&Path>) -> Option<PathBuf> {
  match given {
    Some(path) => Some(dir.join(path)),
    None => CONFIG_NAMES
      .iter()
      .map(|name| dir.join(name))
      .find(|path| path.is_file()),
  }
}

/// Lists the suite as `--bdd` or `--specs` say, or specs and then features
/// when neither does. A suite that does not list cleanly fails here, before
/// anything is shipped.
async fn listed(args: &RunArgs, dir: &Path, out: Output) -> anyhow::Result<(SuiteMode, Vec<u8>, Listing)> {
  let (mode, bytes, listing) = if args.bdd || args.specs {
    let mode = if args.bdd { SuiteMode::Bdd } else { SuiteMode::Test };
    let (bytes, listing) = list(args, dir, mode).await?;
    (mode, bytes, listing)
  } else {
    let lists = |listed: &anyhow::Result<(Vec<u8>, Listing)>| {
      listed
        .as_ref()
        .is_ok_and(|(_, listing)| !listing.tests.is_empty() || !listing.errors.is_empty())
    };
    let specs = list(args, dir, SuiteMode::Test).await;
    if lists(&specs) {
      let (bytes, listing) = specs?;
      (SuiteMode::Test, bytes, listing)
    } else {
      let features = list(args, dir, SuiteMode::Bdd).await;
      match (specs, features) {
        (_, Ok((bytes, listing))) if !listing.tests.is_empty() || !listing.errors.is_empty() => {
          (SuiteMode::Bdd, bytes, listing)
        },
        (Err(error), _) => return Err(error),
        (Ok((bytes, listing)), _) => (SuiteMode::Test, bytes, listing),
      }
    }
  };
  let problems = listing.problems();
  if !problems.is_empty() {
    let message = format!(
      "the suite does not list cleanly, so nothing was run:\n  {}",
      problems.join("\n  ")
    );
    return Err(
      Failure::new("suite_not_listed", message)
        .with_data(json!({ "errors": listing.errors }))
        .into(),
    );
  }
  if listing.tests.is_empty() {
    return Err(Failure::new("no_tests", "the suite lists no tests").into());
  }
  out.line(format!(
    "listed {} with ferridriver {}",
    plural(listing.tests.len() as u64, "test"),
    mode.as_str()
  ));
  Ok((mode, bytes, listing))
}

/// What a run names once its files are shipped.
struct Shipped {
  manifest: String,
  listing: String,
  workdir: String,
}

/// Uploads the suite's files the project lacks, its listing among them,
/// and names the tree with its manifest.
async fn ship(
  args: &RunArgs,
  project: &str,
  dir: &Path,
  config: Option<&Path>,
  listed: &Listing,
  listing: Vec<u8>,
  out: Output,
) -> anyhow::Result<Shipped> {
  // The files the listing names go whatever git says of them: a suite
  // under an ignored directory listed here would otherwise reach workers
  // without its specs, and every unit would end without results.
  let base = config.and_then(Path::parent).unwrap_or(dir);
  let extra: Vec<PathBuf> = config
    .into_iter()
    .map(Path::to_path_buf)
    .chain(
      listed
        .tests
        .iter()
        .map(|test| base.join(&test.file))
        .collect::<BTreeSet<_>>(),
    )
    .collect();
  let (tree, skipped) = tokio::task::spawn_blocking({
    let dir = dir.to_path_buf();
    move || crate::files::collect(&dir, &extra)
  })
  .await
  .context("choosing the suite's files")??;
  if !skipped.is_empty() {
    out.line(format!(
      "not shipped, not found in node_modules: {} (install dependencies first if the suite needs them)",
      skipped.join(", ")
    ));
  }
  let mut blobs: BTreeMap<String, Blob> = tree
    .manifest
    .files
    .iter()
    .map(|file| {
      let blob = Blob {
        size: file.size,
        source: Source::File(tree.sources[&file.digest].clone()),
      };
      (file.digest.clone(), blob)
    })
    .collect();
  let listing_digest = sha256_hex(&listing);
  blobs.insert(
    listing_digest.clone(),
    Blob {
      size: listing.len() as u64,
      source: Source::Bytes(std::sync::Arc::new(listing)),
    },
  );
  let (uploaded, bytes) = upload(&args.remote, project, &blobs).await?;
  let manifest_bytes = tree.manifest.to_bytes();
  let manifest = sha256_hex(&manifest_bytes);
  args
    .remote
    .send_bytes(
      Method::PUT,
      &projects::path(project, &format!("manifests/{manifest}")),
      &manifest_bytes,
      "application/json",
    )
    .await?;
  out.line(format!(
    "shipped {} ({} new, {} KiB)",
    plural(tree.manifest.files.len() as u64, "file"),
    uploaded,
    bytes / 1024
  ));
  Ok(Shipped {
    manifest,
    listing: listing_digest,
    workdir: tree.workdir,
  })
}

/// Where the run comes from: the CI build, or the local checkout.
fn identity(args: &RunArgs, dir: &Path) -> crate::ci::Identity {
  let mut ci = crate::ci::detect(|name| std::env::var(name).ok()).unwrap_or_else(|| crate::ci::local(dir));
  if args.build_id.is_some() {
    ci.build_id.clone_from(&args.build_id);
  }
  ci
}

/// Starts the run, idempotently: a retried step of the same CI build gets
/// the run it started. A re-attempt asks for only the tests the attempt
/// before left without a final pass.
async fn start(
  args: &RunArgs,
  suite: &Suite<'_>,
  ci: &crate::ci::Identity,
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
) -> anyhow::Result<Value> {
  let (project, dir, config, mode, shipped) = (suite.project, suite.dir, suite.config, suite.mode, suite.shipped);
  let config_name = config
    .filter(|_| args.config.is_some())
    .and_then(|path| path.strip_prefix(dir).ok())
    .map(|relative| relative.to_string_lossy().replace('\\', "/"));
  let body = json!({
    "environment": args.environment,
    "manifest": shipped.manifest,
    "listing": shipped.listing,
    "mode": mode,
    "workdir": shipped.workdir,
    "config": config_name,
    "source": args.source,
    "ci": ci.to_json(),
    "onlyFailed": ci.attempt.is_some_and(|attempt| attempt > 1) && !args.attempts.rerun_all,
    "location": args.location,
    "labels": args.labels,
    "browser": args.browser,
    "maxFailures": args.max_failures,
    "retries": args.retries,
    "workers": args.workers,
    "env": args.env,
    "unitSeconds": args.unit_seconds,
    "tunnel": ephemeral.map_or_else(|| args.tunnel.clone(), |tunnel| Some(tunnel.id.clone())),
    "skipWebServer": ephemeral.is_some_and(|tunnel| tunnel.skips_web_servers),
  });
  args
    .remote
    .send_keyed(
      Method::POST,
      &projects::path(project, "suite-runs"),
      &body,
      &args.idempotency.key(),
    )
    .await
}

pub async fn run(args: RunArgs, out: Output) -> anyhow::Result<Value> {
  let reports = reports(&args.reporters)?;
  let dir = args
    .dir
    .canonicalize()
    .with_context(|| format!("reading {}", args.dir.display()))?;
  let config = config_file(&dir, args.config.as_deref());
  if args.config.is_some() && !config.as_ref().is_some_and(|path| path.is_file()) {
    bail!("no config file at {}", config.unwrap_or_default().display());
  }
  if args.no_wait && args.tunnel.as_deref() == Some("") {
    bail!(
      "a run's own tunnel closes when this command ends; leave out --no-wait, or name one of the project's tunnels"
    );
  }
  let project = args.project.resolve(&args.remote).await?;
  let (mode, listing_bytes, listing) = listed(&args, &dir, out).await?;
  let shipped = ship(&args, &project, &dir, config.as_deref(), &listing, listing_bytes, out).await?;
  let ephemeral = match args.tunnel.as_deref() {
    Some("") => {
      let scope = crate::ephemeral::scope(&args.ferridriver, &dir, config.as_deref(), &args.tunnel_allow).await?;
      Some(crate::ephemeral::open(&args.remote, &project, scope, &dir, out).await?)
    },
    _ => None,
  };
  let suite = Suite {
    project: &project,
    dir: &dir,
    config: config.as_deref(),
    mode,
    shipped: &shipped,
    reports: &reports,
  };
  let result = start_and_follow(&args, &suite, ephemeral.as_ref(), out).await;
  if let Some(ephemeral) = ephemeral {
    ephemeral.close().await;
  }
  result
}

/// A listed and shipped suite, ready to start.
struct Suite<'a> {
  project: &'a str,
  dir: &'a Path,
  config: Option<&'a Path>,
  mode: SuiteMode,
  shipped: &'a Shipped,
  reports: &'a [Report],
}

async fn start_and_follow(
  args: &RunArgs,
  suite: &Suite<'_>,
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
  out: Output,
) -> anyhow::Result<Value> {
  let project = suite.project;
  let ci = identity(args, suite.dir);
  let started = start(args, suite, &ci, ephemeral).await?;
  let id = started["id"]
    .as_str()
    .context("the control plane returned no suite run")?
    .to_owned();
  let units = started["units"].as_array().map_or(0, Vec::len) as u64;
  let attempt = ci.attempt.unwrap_or(1);
  if started["ci"]["attempt"]
    .as_i64()
    .is_some_and(|ran| ran < i64::from(attempt))
  {
    out.line(format!(
      "attempt {} left no test to rerun; this is its run",
      started["ci"]["attempt"]
    ));
  } else if started["onlyFailed"] == true {
    out.line(format!(
      "attempt {attempt} reruns the {} that had no final pass before",
      plural(started["counts"]["total"].as_u64().unwrap_or(0), "test")
    ));
  }
  out.line(format!(
    "suite run {id} of {} in {project}: {} in {} at {}",
    started["suite"]["name"].as_str().unwrap_or("?"),
    plural(started["counts"]["total"].as_u64().unwrap_or(0), "test"),
    plural(units, "unit"),
    started["location"]["name"].as_str().unwrap_or("?"),
  ));
  if let Some(url) = started["url"].as_str() {
    out.line(format!("  {url}"));
  }
  let github = github(args, out);
  if let Some(github) = &github {
    tell_github(github, args, &ci, &started, None, out).await;
  }
  if args.no_wait {
    return Ok(started);
  }
  let followed = tokio::select! {
    followed = follow(&args.remote, project, &id, args.timeout, out) => followed?,
    () = interrupted() => return Err(cancel(args, project, &id, false, out).await),
    () = terminated() => return Err(cancel(args, project, &id, true, out).await),
  };
  let run = args
    .remote
    .send(Method::GET, &projects::path(project, &format!("suite-runs/{id}")), None)
    .await?;
  if !suite.reports.is_empty() {
    write_reports(args, project, &id, &run, suite.reports, out).await?;
  }
  let visual = visual(&args.remote, project, &id, &run, args.visual_changes).await?;
  if let Some(visual) = &visual {
    out.line(&visual.line);
  }
  if let Some(github) = &github {
    let tests = args
      .remote
      .every(&projects::path(
        project,
        &format!("suite-runs/{id}/tests?outcome=failed,flaky"),
      ))
      .await
      .ok();
    tell_github(github, args, &ci, &run, tests.as_ref(), out).await;
  }
  verdict(run, followed, visual.as_ref(), args, out)
}

async fn interrupted() {
  let _ = tokio::signal::ctrl_c().await;
}

/// SIGTERM, which a CI system sends a job it cancels.
#[cfg(unix)]
async fn terminated() {
  match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
    Ok(mut signal) => {
      signal.recv().await;
    },
    Err(_) => std::future::pending().await,
  }
}

#[cfg(not(unix))]
async fn terminated() {
  std::future::pending::<()>().await;
}

/// Cancels the run this command started, as by CI when CI cancelled the
/// job, and the failure the command exits with.
async fn cancel(args: &RunArgs, project: &str, id: &str, ci: bool, out: Output) -> anyhow::Error {
  out.line(if ci {
    "the CI job was cancelled; cancelling the run"
  } else {
    "interrupted; cancelling the run"
  });
  let cancelled = args
    .remote
    .send(
      Method::POST,
      &projects::path(project, &format!("suite-runs/{id}/cancel")),
      Some(&json!({ "ci": ci })),
    )
    .await;
  let failure =
    Failure::new("interrupted", "interrupted; the run was cancelled").with_data(cancelled.unwrap_or(Value::Null));
  Failure {
    exit: NOT_JUDGED_EXIT,
    ..failure
  }
  .into()
}

/// GitHub, when `--github-status` or `--pr-comment` asks for it and the job
/// can reach it.
fn github(args: &RunArgs, out: Output) -> Option<crate::github::GitHub> {
  if !args.github.github_status && !args.github.pr_comment {
    return None;
  }
  match crate::github::GitHub::from_env() {
    Ok(github) => Some(github),
    Err(error) => {
      out.line(format!("github: {error:#}; nothing is posted"));
      None
    },
  }
}

/// Posts the run to GitHub as `--github-status` and `--pr-comment` ask: a
/// pending status when it starts, then its verdict, and the comment once it
/// ends. What GitHub refuses is said and never fails the run.
async fn tell_github(
  github: &crate::github::GitHub,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  tests: Option<&Value>,
  out: Output,
) {
  let status = run["status"].as_str().unwrap_or("running");
  let url = run["url"].as_str().unwrap_or_default();
  let suite = run["suite"]["name"].as_str().unwrap_or("suite");
  let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
  let (state, description) = match status {
    "running" => ("pending", format!("{} running", plural(count("total"), "test"))),
    "passed" => (
      "success",
      format!("{} passed, {} flaky", count("passed"), count("flaky")),
    ),
    "failed" => (
      "failure",
      format!("{} failed, {} passed", count("failed"), count("passed")),
    ),
    "cancelled" => ("error", "cancelled".to_owned()),
    _ => ("error", "not judged: the platform could not run every test".to_owned()),
  };
  if let Some(sha) = ci.commit.as_deref().filter(|_| args.github.github_status) {
    match github
      .status(sha, &format!("ferricheck/{suite}"), state, &description, url)
      .await
    {
      Ok(()) => {
        if status != "running" {
          out.line(format!("github: commit status {state} on {}", &sha[..sha.len().min(7)]));
        }
      },
      Err(error) => out.line(format!("github: the commit status was not posted: {error:#}")),
    }
  }
  if let (true, Some(pull_request), Some(tests)) = (args.github.pr_comment, ci.pull_request, tests) {
    let tests = tests.as_array().cloned().unwrap_or_default();
    let marker = crate::github::marker(run["suite"]["id"].as_str().unwrap_or(suite));
    match github
      .comment(pull_request, &marker, &crate::github::comment_body(run, &tests))
      .await
    {
      Ok(()) => out.line(format!("github: commented on pull request #{pull_request}")),
      Err(error) => out.line(format!("github: the pull request comment was not written: {error:#}")),
    }
  }
}

/// The run's screenshot comparisons, when it made any: what is left to
/// review, where, and with `--visual-changes pass`, whether its failures
/// were screenshot comparisons alone.
async fn visual(
  remote: &Remote,
  project: &str,
  id: &str,
  run: &Value,
  mode: VisualChanges,
) -> anyhow::Result<Option<Visual>> {
  let summary = &run["visual"];
  if !summary.is_object() {
    return Ok(None);
  }
  let count = |field: &str| summary[field].as_u64().unwrap_or(0);
  let outstanding = count("unreviewed") + count("rejected") + count("missing");
  let url = run["visualUrl"].as_str().unwrap_or_default();
  let mut parts = vec![format!("{} compared", count("total"))];
  for (field, word) in [
    ("changed", "changed"),
    ("new", "new"),
    ("missing", "not taken"),
    ("rejected", "rejected"),
  ] {
    if count(field) > 0 {
      parts.push(format!("{} {word}", count(field)));
    }
  }
  let line = if outstanding > 0 {
    format!("screenshots: {}; {outstanding} to review at {url}", parts.join(", "))
  } else {
    format!("screenshots: {}", parts.join(", "))
  };
  let mut visual = Visual {
    outstanding,
    line,
    only_screenshots_failed: false,
  };
  if mode == VisualChanges::Pass && run["status"] == "failed" {
    let comparisons = remote
      .send(
        Method::GET,
        &projects::path(
          project,
          &format!("visual/comparisons?suiteRun={id}&status=changed,new,missing"),
        ),
        None,
      )
      .await?;
    let failing = remote
      .every(&projects::path(
        project,
        &format!("suite-runs/{id}/tests?outcome=failed"),
      ))
      .await?;
    visual.only_screenshots_failed = screenshots_alone(&comparisons, &failing);
  }
  Ok(Some(visual))
}

/// Whether every failed test failed on a screenshot comparison and nothing
/// else: it has a comparison that failed it, and its error is that
/// comparison's.
fn screenshots_alone(comparisons: &Value, failing: &Value) -> bool {
  let failed_by_screenshot: HashSet<&str> = comparisons["items"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|item| item["failed"] == true)
    .filter_map(|item| item["testId"].as_str())
    .collect();
  let tests = failing.as_array().map_or_default(Vec::as_slice);
  !tests.is_empty()
    && tests.iter().all(|test| {
      let error = test["error"].as_str().unwrap_or_default();
      test["testId"]
        .as_str()
        .is_some_and(|id| failed_by_screenshot.contains(id))
        && (error.contains("Screenshot comparison failed") || error.contains("A snapshot doesn't exist"))
    })
}

/// Prints results as they are recorded until the run has a verdict.
/// Returns whether it ended before the timeout.
async fn follow(remote: &Remote, project: &str, id: &str, timeout: u64, out: Output) -> anyhow::Result<bool> {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
  let mut after = 0i64;
  let mut failed_before: HashSet<String> = HashSet::new();
  loop {
    let now = tokio::time::Instant::now();
    if now >= deadline {
      return Ok(false);
    }
    let seconds = (deadline - now).as_secs().clamp(1, LONG_POLL_SECONDS);
    let page = remote
      .send(
        Method::GET,
        &projects::path(
          project,
          &format!("suite-runs/{id}/results?after={after}&waitSeconds={seconds}"),
        ),
        None,
      )
      .await?;
    let items = page["items"].as_array().cloned().unwrap_or_default();
    for item in &items {
      out.line(result_line(item, &mut failed_before));
    }
    after = page["seq"].as_i64().unwrap_or(after);
    if page["status"] != "running" && items.is_empty() {
      return Ok(true);
    }
    if items.is_empty() && now.elapsed() < MIN_POLL {
      tokio::time::sleep(MIN_POLL).await;
    }
  }
}

/// `passed   tests/a.spec.ts › adds  12 ms`, with a retry's or failure's
/// error after it.
fn result_line(item: &Value, failed_before: &mut HashSet<String>) -> String {
  let test = item["stableId"].as_str().unwrap_or_default().to_owned();
  let status = item["status"].as_str().unwrap_or("?");
  let last = item["final"].as_bool().unwrap_or(true);
  let label = match (status, last) {
    ("passed", _) if failed_before.contains(&test) => "flaky",
    ("failed" | "timed_out" | "interrupted", false) => "retry",
    (status, _) => status,
  };
  if matches!(status, "failed" | "timed_out") {
    failed_before.insert(test);
  }
  let title = item["titlePath"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect::<Vec<_>>()
    .join(" › ");
  let duration = item["durationMs"].as_i64().unwrap_or(0);
  let error = item["error"]
    .as_str()
    .filter(|_| !matches!(status, "passed" | "skipped"))
    .and_then(|error| error.lines().find(|line| !line.trim().is_empty()))
    .map_or_default(|line| format!(": {}", line.trim()));
  format!("  {label:<9}{title}  {duration} ms{error}")
}

/// The run's verdict as the command's outcome: 0 passed, 1 failed, and 3
/// when there is none (the platform could not run it, or it was cancelled).
/// Screenshots left to review fail a passing run unless `--visual-changes
/// pass`, which instead passes a run whose only failures they are.
fn verdict(run: Value, ended: bool, visual: Option<&Visual>, args: &RunArgs, out: Output) -> anyhow::Result<Value> {
  let mode = args.visual_changes;
  let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
  let muted = match count("muted") {
    0 => String::new(),
    1 => "; 1 muted test failed".to_owned(),
    n => format!("; {n} muted tests failed"),
  };
  let summary = format!(
    "{}: {} passed, {} flaky, {} failed, {} skipped{muted}",
    plural(count("total"), "test"),
    count("passed"),
    count("flaky"),
    count("failed"),
    count("skipped"),
  );
  let reason = run["reason"].as_str().map_or_default(|reason| format!(" ({reason})"));
  if !ended {
    let message = format!("gave up following the run while it was still running; {summary}");
    return Err(
      Failure {
        exit: NOT_JUDGED_EXIT,
        ..Failure::new("timeout", message).with_data(run)
      }
      .into(),
    );
  }
  let outstanding = visual.map_or(0, |visual| visual.outstanding);
  match run["status"].as_str() {
    Some("passed") if outstanding > 0 && mode == VisualChanges::Fail => Err(
      Failure::new(
        "visual_changes",
        format!(
          "failed: {summary}, but {} (--visual-changes pass ignores them)",
          if outstanding == 1 {
            "1 screenshot needs review".to_owned()
          } else {
            format!("{outstanding} screenshots need review")
          }
        ),
      )
      .with_data(run)
      .into(),
    ),
    Some("passed") if args.attempts.fail_on_flaky && count("flaky") > 0 => Err(
      Failure::new(
        "flaky",
        format!("failed: {summary}, and --fail-on-flaky counts a flaky test as failed"),
      )
      .with_data(run)
      .into(),
    ),
    Some("passed") => {
      out.line(format!("passed: {summary}"));
      Ok(run)
    },
    Some("failed") if mode == VisualChanges::Pass && visual.is_some_and(|visual| visual.only_screenshots_failed) => {
      out.line(format!(
        "passed: {summary}; the failures are screenshot changes left to review"
      ));
      Ok(run)
    },
    Some("failed") => Err(
      Failure::new("tests_failed", format!("failed: {summary}{reason}"))
        .with_data(run)
        .into(),
    ),
    Some("cancelled") => Err(
      Failure {
        exit: NOT_JUDGED_EXIT,
        ..Failure::new("cancelled", format!("cancelled: {summary}{reason}")).with_data(run)
      }
      .into(),
    ),
    _ => Err(
      Failure {
        exit: NOT_JUDGED_EXIT,
        ..Failure::new(
          "not_judged",
          format!("not judged: the platform could not run every test{reason}"),
        )
        .with_data(run)
      }
      .into(),
    ),
  }
}

/// Writes the requested reports from every unit's events through
/// `ferridriver merge-reports`, which folds each test's attempts across
/// units into one result, so a report reads as the suite run locally would.
async fn write_reports(
  args: &RunArgs,
  project: &str,
  id: &str,
  run: &Value,
  reports: &[Report],
  out: Output,
) -> anyhow::Result<()> {
  let dir = std::env::temp_dir().join(format!("ferricheck-run-{id}"));
  let _ = tokio::fs::remove_dir_all(&dir).await;
  tokio::fs::create_dir_all(&dir).await?;
  for unit in run["units"].as_array().into_iter().flatten() {
    let (Some(unit_id), Some(ordinal)) = (unit["id"].as_str(), unit["ordinal"].as_i64()) else {
      continue;
    };
    let lines = args
      .remote
      .text(&projects::path(
        project,
        &format!("suite-runs/{id}/units/{unit_id}/events"),
      ))
      .await?;
    if !lines.trim().is_empty() {
      tokio::fs::write(dir.join(format!("unit-{ordinal}.jsonl")), local_lines(&lines)).await?;
    }
  }
  for report in reports {
    if let Some(parent) = report.path.parent() {
      tokio::fs::create_dir_all(parent).await?;
    }
  }
  let mut command = tokio::process::Command::new(&args.ferridriver);
  command
    .current_dir(&dir)
    .args(["merge-reports", "--no-inherit", "--output-dir"])
    .arg(dir.join("out"))
    .arg(&dir)
    .stdin(Stdio::null())
    .env("NO_COLOR", "1");
  for report in reports {
    command
      .arg("--reporter")
      .arg(format!("{}={}", report.name, report.path.display()));
  }
  let output = command.output().await.context("running ferridriver merge-reports")?;
  for report in reports {
    if tokio::fs::metadata(&report.path).await.is_err() {
      bail!(
        "ferridriver merge-reports wrote no {} report ({}):\n{}",
        report.name,
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
      );
    }
    out.line(format!("wrote {} report to {}", report.name, report.path.display()));
  }
  let _ = tokio::fs::remove_dir_all(&dir).await;
  Ok(())
}

/// The events with attachments left out: they name files on the worker,
/// which a report written here would point at and not find. The run's page
/// has them.
fn local_lines(lines: &str) -> String {
  let mut out = String::with_capacity(lines.len());
  for line in lines.lines().filter(|line| !line.trim().is_empty()) {
    match serde_json::from_str::<Value>(line) {
      Ok(mut event) => {
        if let Some(attachments) = event["outcome"].get_mut("attachments") {
          *attachments = json!([]);
        }
        out.push_str(&event.to_string());
      },
      Err(_) => out.push_str(line),
    }
    out.push('\n');
  }
  out
}

#[cfg(test)]
mod tests {
  use std::collections::HashSet;

  use serde_json::json;

  use super::{reports, result_line, screenshots_alone};

  #[test]
  fn reporters_are_name_and_path() {
    let parsed = reports(&["junit=out/results.xml".to_owned()]).unwrap();
    assert_eq!(parsed[0].name, "junit");
    assert!(parsed[0].path.is_absolute());
    assert!(parsed[0].path.ends_with("out/results.xml"));
    assert!(reports(&["junit".to_owned()]).is_err());
    assert!(reports(&["=x".to_owned()]).is_err());
  }

  #[test]
  fn reports_leave_worker_files_out() {
    let lines = "{\"kind\":\"header\"}\n{\"kind\":\"test-finished\",\"outcome\":{\"status\":\"failed\",\
                 \"attachments\":[{\"name\":\"trace\",\"path\":\"/worker/trace.zip\"}]}}\n";
    let local = super::local_lines(lines);
    assert!(!local.contains("/worker/"), "{local}");
    assert_eq!(local.lines().count(), 2);
  }

  #[test]
  fn only_screenshot_failures_count_as_screenshots_alone() {
    let comparisons = json!({ "items": [
      { "testId": "a", "failed": true, "status": "changed" },
      { "testId": "b", "failed": false, "status": "new" },
    ] });
    let screenshot = json!([{ "testId": "a", "error": "Screenshot comparison failed:\n\n  12 pixels differ" }]);
    assert!(screenshots_alone(&comparisons, &screenshot));
    let other = json!([{ "testId": "a", "error": "expect(locator).toBeVisible() failed" }]);
    assert!(
      !screenshots_alone(&comparisons, &other),
      "a failing assertion is not a screenshot"
    );
    let unrelated = json!([
      { "testId": "a", "error": "Screenshot comparison failed" },
      { "testId": "c", "error": "Screenshot comparison failed" },
    ]);
    assert!(
      !screenshots_alone(&comparisons, &unrelated),
      "c has no comparison that failed it"
    );
    assert!(!screenshots_alone(&comparisons, &json!([])));
  }

  #[test]
  fn retries_then_a_pass_read_as_flaky() {
    let mut failed = HashSet::new();
    let retry = json!({ "stableId": "a", "status": "failed", "final": false, "titlePath": ["a.spec.ts", "flaky"],
                        "durationMs": 3, "error": "expect(value).toBe() failed\n\nExpected: 1" });
    assert_eq!(
      result_line(&retry, &mut failed),
      "  retry    a.spec.ts › flaky  3 ms: expect(value).toBe() failed"
    );
    let pass = json!({ "stableId": "a", "status": "passed", "final": true, "titlePath": ["a.spec.ts", "flaky"],
                       "durationMs": 2 });
    assert_eq!(result_line(&pass, &mut failed), "  flaky    a.spec.ts › flaky  2 ms");
  }

  #[test]
  fn config_file_discovers_playwright_configs() {
    for name in [
      "playwright.config.ts",
      "playwright.config.mts",
      "playwright.config.js",
      "playwright.config.mjs",
    ] {
      assert!(super::CONFIG_NAMES.contains(&name), "{name} missing from CONFIG_NAMES");
      let dir = std::env::temp_dir().join(format!("ferricheck-cfg-{}", uuid::Uuid::now_v7()));
      std::fs::create_dir_all(&dir).unwrap();
      let path = dir.join(name);
      std::fs::write(&path, "export default {};\n").unwrap();
      assert_eq!(super::config_file(&dir, None), Some(path));
      std::fs::remove_dir_all(&dir).unwrap();
    }
  }
}
