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
  /// The browser(s) the workers must have; repeat or comma-separate for a
  /// cross-browser matrix (`--browser chromium,firefox`).
  #[arg(
    long = "browser",
    value_delimiter = ',',
    value_parser = ["chromium", "firefox", "webkit", "lightpanda"]
  )]
  browsers: Vec<String>,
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
  selection: SelectionArgs,
  #[command(flatten)]
  github: GitHubArgs,
  #[command(flatten)]
  gitlab: GitLabArgs,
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

/// Test selection flags forwarded to `ferridriver <mode> --list`.
#[derive(Debug, clap::Args)]
struct SelectionArgs {
  /// Run only tests affected by files changed since `REF` (forwarded to
  /// `ferridriver test --list --only-changed`).
  #[arg(long, value_name = "REF", num_args = 0..=1, default_missing_value = "")]
  only_changed: Option<String>,
  /// Fail if any test is marked `.only` (forwarded to `ferridriver`).
  #[arg(long)]
  forbid_only: bool,
}

/// What the run tells GitHub, with the job's `GITHUB_TOKEN`.
#[derive(Debug, clap::Args)]
struct GitHubArgs {
  /// Post the run as a commit status (`ferricheck/<suite>`) on the commit
  /// it tested; the token needs `statuses: write`.
  #[arg(long)]
  github_status: bool,
  /// Post the run as a GitHub Check Run with inline failure annotations
  /// pinned to `file:line`; the token needs `checks: write`.
  #[arg(long)]
  github_check: bool,
  /// Write the run's verdict, failed and flaky tests to the pull request it
  /// tested, as one comment per suite edited on each run; the token needs
  /// `pull-requests: write`.
  #[arg(long)]
  pr_comment: bool,
}

/// What the run tells GitLab CI, with `GITLAB_TOKEN` or `CI_JOB_TOKEN`.
#[derive(Debug, clap::Args)]
struct GitLabArgs {
  /// Post the run as a commit status (`ferricheck/<suite>`) on the commit
  /// it tested (`POST /api/v4/projects/{id}/statuses/{sha}`).
  #[arg(long)]
  gitlab_status: bool,
  /// Write/update one Merge Request note per suite (`CI_MERGE_REQUEST_IID`).
  #[arg(long)]
  mr_comment: bool,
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

/// Deduplicates browser names while preserving first-seen order.
fn dedup_browsers(browsers: &[String]) -> Vec<String> {
  let mut seen = HashSet::new();
  browsers
    .iter()
    .filter(|browser| seen.insert((*browser).as_str()))
    .cloned()
    .collect()
}

/// Inserts `-<browser>` before the file extension of a report path
/// (`results.xml` -> `results-firefox.xml`, `results` -> `results-firefox`).
fn suffix_path(path: &Path, browser: &str) -> PathBuf {
  let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
    return path.to_path_buf();
  };
  let file_name = match path.extension().and_then(|e| e.to_str()) {
    Some(ext) => format!("{stem}-{browser}.{ext}"),
    None => format!("{stem}-{browser}"),
  };
  path.with_file_name(file_name)
}

/// Derives per-browser report paths so concurrent matrix legs do not overwrite
/// each other's reports.
fn browser_reports(reports: &[Report], browser: &str) -> Vec<Report> {
  reports
    .iter()
    .map(|report| Report {
      name: report.name.clone(),
      path: suffix_path(&report.path, browser),
    })
    .collect()
}

/// Padded `[browser]` tag aligned to the widest browser name in the matrix.
fn browser_prefix(browser: &str, max_width: usize) -> String {
  let width = max_width + 2;
  format!("{:<width$}", format!("[{browser}]"))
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

/// Builds the `ferridriver <mode> --list ...` argument vector, forwarding
/// `--only-changed`, `--forbid-only`, config, and trailing filters.
fn list_command_args(args: &RunArgs, mode: SuiteMode) -> Vec<String> {
  let mut flags = vec![
    mode.as_str().to_owned(),
    "--list".to_owned(),
    "--format".to_owned(),
    "json".to_owned(),
    "--no-inherit".to_owned(),
  ];
  if let Some(config) = &args.config {
    flags.push("-c".to_owned());
    flags.push(config.to_string_lossy().into_owned());
  }
  if let Some(reference) = &args.selection.only_changed {
    flags.push("--only-changed".to_owned());
    if !reference.trim().is_empty() {
      flags.push(reference.trim().to_owned());
    }
  }
  if args.selection.forbid_only {
    flags.push("--forbid-only".to_owned());
  }
  flags.extend(args.filter.iter().cloned());
  flags
}

/// `ferridriver <mode> --list --format json` in the suite's directory, with
/// only its own config, as the workers will run it.
async fn list(args: &RunArgs, dir: &Path, mode: SuiteMode) -> anyhow::Result<(Vec<u8>, Listing)> {
  let mut command = tokio::process::Command::new(&args.ferridriver);
  command
    .current_dir(dir)
    .args(list_command_args(args, mode))
    .stdin(Stdio::null())
    .env("NO_COLOR", "1");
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

/// Builds the `POST /suite-runs` request payload for a single run or matrix leg.
fn run_request_body(
  args: &RunArgs,
  suite: &Suite<'_>,
  ci: &crate::ci::Identity,
  browser: Option<&str>,
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
) -> Value {
  let (dir, config, mode, shipped) = (suite.dir, suite.config, suite.mode, suite.shipped);
  let config_name = config
    .filter(|_| args.config.is_some())
    .and_then(|path| path.strip_prefix(dir).ok())
    .map(|relative| relative.to_string_lossy().replace('\\', "/"));
  json!({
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
    "browser": browser,
    "maxFailures": args.max_failures,
    "retries": args.retries,
    "workers": args.workers,
    "env": args.env,
    "unitSeconds": args.unit_seconds,
    "tunnel": ephemeral.map_or_else(|| args.tunnel.clone(), |tunnel| Some(tunnel.id.clone())),
    "skipWebServer": ephemeral.is_some_and(|tunnel| tunnel.skips_web_servers),
  })
}

/// Starts the run, idempotently: a retried step of the same CI build gets
/// the run it started. A re-attempt asks for only the tests the attempt
/// before left without a final pass.
async fn start(
  args: &RunArgs,
  suite: &Suite<'_>,
  ci: &crate::ci::Identity,
  browser: Option<&str>,
  idempotency_key: &str,
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
) -> anyhow::Result<Value> {
  let body = run_request_body(args, suite, ci, browser, ephemeral);
  args
    .remote
    .send_keyed(
      Method::POST,
      &projects::path(suite.project, "suite-runs"),
      &body,
      idempotency_key,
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
  let browsers = dedup_browsers(&args.browsers);
  let result = if browsers.len() > 1 {
    start_and_follow_matrix(&args, &suite, &browsers, ephemeral.as_ref(), out).await
  } else {
    start_and_follow(
      &args,
      &suite,
      browsers.first().map(String::as_str),
      ephemeral.as_ref(),
      out,
    )
    .await
  };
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
  browser: Option<&str>,
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
  out: Output,
) -> anyhow::Result<Value> {
  let project = suite.project;
  let ci = identity(args, suite.dir);
  let started = start(args, suite, &ci, browser, &args.idempotency.key(), ephemeral).await?;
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
  let check_run_id = if let Some(github) = &github {
    tell_github(github, args, &ci, &started, None, None, None, out).await
  } else {
    None
  };
  let gitlab = gitlab(args, out);
  if let Some(gitlab) = &gitlab {
    tell_gitlab(gitlab, args, &ci, &started, None, None, out).await;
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
  if github.is_some() || gitlab.is_some() {
    let tests = args
      .remote
      .every(&projects::path(
        project,
        &format!("suite-runs/{id}/tests?outcome=failed,flaky"),
      ))
      .await
      .ok();
    if let Some(github) = &github {
      let _ = tell_github(github, args, &ci, &run, tests.as_ref(), None, check_run_id, out).await;
    }
    if let Some(gitlab) = &gitlab {
      tell_gitlab(gitlab, args, &ci, &run, tests.as_ref(), None, out).await;
    }
  }
  verdict(run, followed, visual.as_ref(), args, out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegOutcome {
  Passed,
  Failed,
  NotJudged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatrixVerdict {
  Passed,
  Failed,
  NotJudged,
}

impl MatrixVerdict {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Passed => "passed",
      Self::Failed => "failed",
      Self::NotJudged => "not_judged",
    }
  }
}

/// Aggregates per-browser leg outcomes: any failure fails the matrix (exit 1),
/// else any unjudged leg makes the matrix not judged (exit 3), else passed (0).
fn aggregate_matrix_verdict(outcomes: &[LegOutcome]) -> MatrixVerdict {
  if outcomes.contains(&LegOutcome::Failed) {
    MatrixVerdict::Failed
  } else if outcomes.contains(&LegOutcome::NotJudged) {
    MatrixVerdict::NotJudged
  } else {
    MatrixVerdict::Passed
  }
}

/// Evaluates a single leg's effective outcome under `--visual-changes` and
/// `--fail-on-flaky`, plus the display status for the summary table.
fn leg_outcome(run: &Value, ended: bool, visual: Option<&Visual>, args: &RunArgs) -> (LegOutcome, String) {
  if !ended {
    return (LegOutcome::NotJudged, "timeout".to_owned());
  }
  let mode = args.visual_changes;
  let outstanding = visual.map_or(0, |visual| visual.outstanding);
  let flaky = run["counts"]["flaky"].as_u64().unwrap_or(0);
  match run["status"].as_str() {
    Some("passed") if outstanding > 0 && mode == VisualChanges::Fail => (LegOutcome::Failed, "failed".to_owned()),
    Some("passed") if args.attempts.fail_on_flaky && flaky > 0 => (LegOutcome::Failed, "failed".to_owned()),
    Some("passed") => (LegOutcome::Passed, "passed".to_owned()),
    Some("failed") if mode == VisualChanges::Pass && visual.is_some_and(|visual| visual.only_screenshots_failed) => {
      (LegOutcome::Passed, "passed".to_owned())
    },
    Some("failed") => (LegOutcome::Failed, "failed".to_owned()),
    Some("cancelled") => (LegOutcome::NotJudged, "cancelled".to_owned()),
    _ => (LegOutcome::NotJudged, "not_judged".to_owned()),
  }
}

/// Cancels a set of suite runs concurrently, ignoring individual errors.
async fn cancel_runs(remote: &Remote, project: &str, ids: &[String], ci: bool) -> Vec<Value> {
  let mut set = tokio::task::JoinSet::new();
  for id in ids {
    let remote = remote.clone();
    let path = projects::path(project, &format!("suite-runs/{id}/cancel"));
    set.spawn(async move {
      remote
        .send(Method::POST, &path, Some(&json!({ "ci": ci })))
        .await
        .unwrap_or(Value::Null)
    });
  }
  let mut results = Vec::with_capacity(ids.len());
  while let Some(joined) = set.join_next().await {
    if let Ok(val) = joined {
      results.push(val);
    }
  }
  results
}

async fn cancel_matrix(remote: &Remote, project: &str, ids: &[String], ci: bool, out: Output) -> anyhow::Error {
  out.line(if ci {
    format!(
      "the CI job was cancelled; cancelling {}",
      plural(ids.len() as u64, "run")
    )
  } else {
    format!("interrupted; cancelling {}", plural(ids.len() as u64, "run"))
  });
  let cancelled = cancel_runs(remote, project, ids, ci).await;
  let failure =
    Failure::new("interrupted", "interrupted; the matrix runs were cancelled").with_data(json!({ "runs": cancelled }));
  Failure {
    exit: NOT_JUDGED_EXIT,
    ..failure
  }
  .into()
}

struct StartedLeg {
  browser: String,
  id: String,
  started: Value,
  check_run_id: Option<u64>,
}

fn started_slot_ids(slots: &[Option<(String, Value)>]) -> Vec<String> {
  slots
    .iter()
    .flatten()
    .filter_map(|(_, run)| run["id"].as_str().map(str::to_owned))
    .collect()
}

/// Starts all matrix browser legs concurrently; if any fails to start, cancels
/// the legs that did start so nothing is orphaned.
async fn start_matrix_legs(
  args: &RunArgs,
  suite: &Suite<'_>,
  ci: &crate::ci::Identity,
  browsers: &[String],
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
) -> anyhow::Result<Vec<StartedLeg>> {
  let project = suite.project;
  let mut start_set = tokio::task::JoinSet::new();
  let start_path = projects::path(project, "suite-runs");
  for (index, browser) in browsers.iter().enumerate() {
    let body = run_request_body(args, suite, ci, Some(browser.as_str()), ephemeral);
    let key = args.idempotency.key_for(Some(browser.as_str()));
    let remote = args.remote.clone();
    let path = start_path.clone();
    let browser = browser.clone();
    start_set.spawn(async move {
      let res = remote.send_keyed(Method::POST, &path, &body, &key).await;
      (index, browser, res)
    });
  }

  let mut started_slots: Vec<Option<(String, Value)>> = vec![None; browsers.len()];
  let mut start_error: Option<anyhow::Error> = None;
  while let Some(joined) = start_set.join_next().await {
    match joined {
      Ok((index, browser, Ok(value))) => {
        started_slots[index] = Some((browser, value));
      },
      Ok((_, browser, Err(error))) => {
        if start_error.is_none() {
          start_error = Some(error.context(format!("starting {browser} run")));
        }
      },
      Err(error) => {
        if start_error.is_none() {
          start_error = Some(anyhow::Error::from(error).context("starting matrix run"));
        }
      },
    }
  }
  if let Some(error) = start_error {
    let ids = started_slot_ids(&started_slots);
    if !ids.is_empty() {
      cancel_runs(&args.remote, project, &ids, false).await;
    }
    return Err(error);
  }

  if let Some((browser, _)) = started_slots
    .iter()
    .flatten()
    .find(|(_, started)| started["id"].as_str().is_none())
  {
    let ids = started_slot_ids(&started_slots);
    if !ids.is_empty() {
      cancel_runs(&args.remote, project, &ids, false).await;
    }
    bail!("the control plane returned no suite run for {browser}");
  }

  let mut legs: Vec<StartedLeg> = Vec::with_capacity(browsers.len());
  for (browser, started) in started_slots.into_iter().flatten() {
    let Some(id) = started["id"].as_str().map(str::to_owned) else {
      continue;
    };
    legs.push(StartedLeg {
      browser,
      id,
      started,
      check_run_id: None,
    });
  }
  Ok(legs)
}

/// Follows all matrix legs concurrently under one shared deadline, cancelling
/// every still-running leg on Ctrl-C or SIGTERM.
async fn follow_matrix_legs(
  args: &RunArgs,
  project: &str,
  legs: &[StartedLeg],
  max_browser_width: usize,
  out: Output,
) -> anyhow::Result<Vec<bool>> {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  let mut follow_set = tokio::task::JoinSet::new();
  let mut running_ids: HashSet<String> = HashSet::with_capacity(legs.len());
  for (index, leg) in legs.iter().enumerate() {
    running_ids.insert(leg.id.clone());
    let remote = args.remote.clone();
    let project_owned = project.to_owned();
    let id = leg.id.clone();
    let prefix = browser_prefix(&leg.browser, max_browser_width);
    follow_set.spawn(async move {
      let ended = follow_until(&remote, &project_owned, &id, deadline, Some(&prefix), out).await;
      (index, ended)
    });
  }

  let mut ended_by_leg = vec![false; legs.len()];
  loop {
    tokio::select! {
      joined = follow_set.join_next() => match joined {
        Some(Ok((index, Ok(ended)))) => {
          ended_by_leg[index] = ended;
          if ended {
            running_ids.remove(&legs[index].id);
          }
        },
        Some(Ok((index, Err(error)))) => {
          follow_set.abort_all();
          let remaining: Vec<String> = running_ids.into_iter().collect();
          if !remaining.is_empty() {
            cancel_runs(&args.remote, project, &remaining, false).await;
          }
          return Err(error.context(format!("following {} run", legs[index].browser)));
        },
        Some(Err(error)) => {
          follow_set.abort_all();
          let remaining: Vec<String> = running_ids.into_iter().collect();
          if !remaining.is_empty() {
            cancel_runs(&args.remote, project, &remaining, false).await;
          }
          return Err(anyhow::Error::from(error).context("following matrix run"));
        },
        None => return Ok(ended_by_leg),
      },
      () = interrupted() => {
        follow_set.abort_all();
        let remaining: Vec<String> = running_ids.into_iter().collect();
        return Err(cancel_matrix(&args.remote, project, &remaining, false, out).await);
      },
      () = terminated() => {
        follow_set.abort_all();
        let remaining: Vec<String> = running_ids.into_iter().collect();
        return Err(cancel_matrix(&args.remote, project, &remaining, true, out).await);
      },
    }
  }
}

fn finish_matrix_verdict(
  build_id: &str,
  matrix_url: &str,
  final_runs: &[Value],
  outcomes: &[LegOutcome],
  summary_rows: &[Vec<String>],
  out: Output,
) -> anyhow::Result<Value> {
  out.line("");
  out.line(crate::output::table(
    &["BROWSER", "STATUS", "PASSED", "FLAKY", "FAILED", "SKIPPED", "URL"],
    summary_rows,
  ));
  if !matrix_url.is_empty() {
    out.line(format!("matrix: {matrix_url}"));
  }

  let leg_count = outcomes.len() as u64;
  let overall = aggregate_matrix_verdict(outcomes);
  let data = json!({
    "buildId": build_id,
    "matrixUrl": matrix_url,
    "status": overall.as_str(),
    "runs": final_runs,
  });

  match overall {
    MatrixVerdict::Passed => {
      out.line(format!(
        "passed: cross-browser matrix ({})",
        plural(leg_count, "browser")
      ));
      Ok(data)
    },
    MatrixVerdict::Failed => {
      let failed_count = outcomes.iter().filter(|o| **o == LegOutcome::Failed).count();
      Err(
        Failure::new(
          "tests_failed",
          format!(
            "failed: cross-browser matrix ({failed_count} of {} failed)",
            plural(leg_count, "browser")
          ),
        )
        .with_data(data)
        .into(),
      )
    },
    MatrixVerdict::NotJudged => {
      let unjudged_count = outcomes.iter().filter(|o| **o == LegOutcome::NotJudged).count();
      Err(
        Failure {
          exit: NOT_JUDGED_EXIT,
          ..Failure::new(
            "not_judged",
            format!(
              "not judged: cross-browser matrix ({unjudged_count} of {} had no verdict)",
              plural(leg_count, "browser")
            ),
          )
          .with_data(data)
        }
        .into(),
      )
    },
  }
}

struct MatrixResults {
  final_runs: Vec<Value>,
  outcomes: Vec<LegOutcome>,
  summary_rows: Vec<Vec<String>>,
  pr_tests: Vec<Vec<Value>>,
}

struct CiFeedback<'a> {
  github: Option<&'a crate::github::GitHub>,
  gitlab: Option<&'a crate::gitlab::GitLab>,
}

async fn collect_matrix_results(
  args: &RunArgs,
  suite: &Suite<'_>,
  ci: &crate::ci::Identity,
  legs: &[StartedLeg],
  ended_by_leg: &[bool],
  feedback: CiFeedback<'_>,
  out: Output,
) -> anyhow::Result<MatrixResults> {
  let (github, gitlab) = (feedback.github, feedback.gitlab);
  let project = suite.project;
  let max_browser_width = legs.iter().map(|leg| leg.browser.len()).max().unwrap_or(0);
  let mut final_runs: Vec<Value> = Vec::with_capacity(legs.len());
  let mut outcomes: Vec<LegOutcome> = Vec::with_capacity(legs.len());
  let mut summary_rows: Vec<Vec<String>> = Vec::with_capacity(legs.len());
  let mut pr_tests: Vec<Vec<Value>> = Vec::with_capacity(legs.len());

  for (index, leg) in legs.iter().enumerate() {
    let tag = browser_prefix(&leg.browser, max_browser_width);
    let run = args
      .remote
      .send(
        Method::GET,
        &projects::path(project, &format!("suite-runs/{}", leg.id)),
        None,
      )
      .await?;
    if !suite.reports.is_empty() {
      let leg_reports = browser_reports(suite.reports, &leg.browser);
      write_reports(args, project, &leg.id, &run, &leg_reports, out).await?;
    }
    let visual = visual(&args.remote, project, &leg.id, &run, args.visual_changes).await?;
    if let Some(visual) = &visual {
      out.line(format!("{tag} {}", visual.line));
    }
    let need_tests = (github.is_some()
      && ((args.github.pr_comment && ci.pull_request.is_some()) || args.github.github_check))
      || (gitlab.is_some() && args.gitlab.mr_comment && ci.pull_request.is_some());
    let leg_tests = if need_tests {
      args
        .remote
        .every(&projects::path(
          project,
          &format!("suite-runs/{}/tests?outcome=failed,flaky", leg.id),
        ))
        .await
        .ok()
        .and_then(|val| val.as_array().cloned())
        .unwrap_or_default()
    } else {
      Vec::new()
    };
    if let Some(github) = github {
      post_github_status(github, args, ci, &run, Some(leg.browser.as_str()), out).await;
      let _ = post_github_check(
        github,
        args,
        ci,
        &run,
        &leg_tests,
        Some(leg.browser.as_str()),
        leg.check_run_id,
        out,
      )
      .await;
    }
    if let Some(gitlab) = gitlab {
      post_gitlab_status(gitlab, args, ci, &run, Some(leg.browser.as_str()), out).await;
    }
    if (github.is_some() && args.github.pr_comment && ci.pull_request.is_some())
      || (gitlab.is_some() && args.gitlab.mr_comment && ci.pull_request.is_some())
    {
      pr_tests.push(leg_tests);
    }
    let (outcome, display_status) = leg_outcome(&run, ended_by_leg[index], visual.as_ref(), args);
    let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
    summary_rows.push(vec![
      leg.browser.clone(),
      display_status,
      count("passed").to_string(),
      count("flaky").to_string(),
      count("failed").to_string(),
      count("skipped").to_string(),
      run["url"].as_str().unwrap_or_default().to_owned(),
    ]);
    outcomes.push(outcome);
    final_runs.push(run);
  }

  Ok(MatrixResults {
    final_runs,
    outcomes,
    summary_rows,
    pr_tests,
  })
}

async fn post_matrix_comments(
  args: &RunArgs,
  ci: &crate::ci::Identity,
  legs: &[StartedLeg],
  results: &MatrixResults,
  matrix_url: &str,
  feedback: CiFeedback<'_>,
  out: Output,
) {
  let (Some(pull_request), Some(first_run)) = (ci.pull_request, results.final_runs.first()) else {
    return;
  };
  let suite_name = first_run["suite"]["name"].as_str().unwrap_or("suite");
  let marker = crate::github::marker(first_run["suite"]["id"].as_str().unwrap_or(suite_name));
  let matrix_legs: Vec<crate::github::MatrixLeg<'_>> = legs
    .iter()
    .enumerate()
    .map(|(index, leg)| crate::github::MatrixLeg {
      browser: &leg.browser,
      run: &results.final_runs[index],
      tests: results.pr_tests.get(index).map_or(&[], Vec::as_slice),
    })
    .collect();
  let body = crate::github::matrix_comment_body(&matrix_legs, matrix_url);

  if let (Some(github), true) = (feedback.github, args.github.pr_comment) {
    match github.comment(pull_request, &marker, &body).await {
      Ok(()) => out.line(format!("github: commented on pull request #{pull_request}")),
      Err(error) => out.line(format!("github: the pull request comment was not written: {error:#}")),
    }
  }
  if let (Some(gitlab), true) = (feedback.gitlab, args.gitlab.mr_comment) {
    match gitlab.upsert_mr_note(pull_request, &marker, &body).await {
      Ok(()) => out.line(format!("gitlab: updated note on merge request !{pull_request}")),
      Err(error) => out.line(format!("gitlab: the merge request note was not written: {error:#}")),
    }
  }
}

async fn start_and_follow_matrix(
  args: &RunArgs,
  suite: &Suite<'_>,
  browsers: &[String],
  ephemeral: Option<&crate::ephemeral::Ephemeral>,
  out: Output,
) -> anyhow::Result<Value> {
  let project = suite.project;
  let mut ci = identity(args, suite.dir);
  let build_id = ci
    .build_id
    .clone()
    .unwrap_or_else(|| format!("matrix-{}", uuid::Uuid::now_v7()));
  ci.build_id = Some(build_id.clone());

  let mut legs = start_matrix_legs(args, suite, &ci, browsers, ephemeral).await?;
  let max_browser_width = legs.iter().map(|leg| leg.browser.len()).max().unwrap_or(0);
  for leg in &legs {
    let tag = browser_prefix(&leg.browser, max_browser_width);
    let units = leg.started["units"].as_array().map_or(0, Vec::len) as u64;
    out.line(format!(
      "{tag} suite run {} of {} in {project}: {} in {} at {}",
      leg.id,
      leg.started["suite"]["name"].as_str().unwrap_or("?"),
      plural(leg.started["counts"]["total"].as_u64().unwrap_or(0), "test"),
      plural(units, "unit"),
      leg.started["location"]["name"].as_str().unwrap_or("?"),
    ));
    if let Some(url) = leg.started["url"].as_str() {
      out.line(format!("{tag}   {url}"));
    }
  }

  let matrix_url = legs
    .first()
    .and_then(|leg| leg.started["url"].as_str())
    .map_or_default(|url| format!("{url}?matrix=1"));
  if !matrix_url.is_empty() {
    out.line(format!("matrix: {matrix_url}"));
  }

  let github = github(args, out);
  if let Some(github) = &github {
    for leg in &mut legs {
      leg.check_run_id = tell_github(
        github,
        args,
        &ci,
        &leg.started,
        None,
        Some(leg.browser.as_str()),
        None,
        out,
      )
      .await;
    }
  }
  let gitlab = gitlab(args, out);
  if let Some(gitlab) = &gitlab {
    for leg in &legs {
      tell_gitlab(gitlab, args, &ci, &leg.started, None, Some(leg.browser.as_str()), out).await;
    }
  }

  if args.no_wait {
    let runs: Vec<Value> = legs.into_iter().map(|leg| leg.started).collect();
    return Ok(json!({
      "buildId": build_id,
      "matrixUrl": matrix_url,
      "status": "running",
      "runs": runs,
    }));
  }

  let ended_by_leg = follow_matrix_legs(args, project, &legs, max_browser_width, out).await?;
  let feedback = CiFeedback {
    github: github.as_ref(),
    gitlab: gitlab.as_ref(),
  };
  let results = collect_matrix_results(
    args,
    suite,
    &ci,
    &legs,
    &ended_by_leg,
    CiFeedback {
      github: feedback.github,
      gitlab: feedback.gitlab,
    },
    out,
  )
  .await?;
  post_matrix_comments(args, &ci, &legs, &results, &matrix_url, feedback, out).await;

  finish_matrix_verdict(
    &build_id,
    &matrix_url,
    &results.final_runs,
    &results.outcomes,
    &results.summary_rows,
    out,
  )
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

/// GitHub, when `--github-status`, `--github-check` or `--pr-comment` asks for
/// it and the job can reach it.
fn github(args: &RunArgs, out: Output) -> Option<crate::github::GitHub> {
  if !args.github.github_status && !args.github.github_check && !args.github.pr_comment {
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

/// GitLab, when `--gitlab-status` or `--mr-comment` asks for it and the job can
/// reach it.
fn gitlab(args: &RunArgs, out: Output) -> Option<crate::gitlab::GitLab> {
  if !args.gitlab.gitlab_status && !args.gitlab.mr_comment {
    return None;
  }
  match crate::gitlab::GitLab::from_env() {
    Ok(gitlab) => Some(gitlab),
    Err(error) => {
      out.line(format!("gitlab: {error:#}; nothing is posted"));
      None
    },
  }
}

fn short_sha(sha: &str) -> String {
  sha.chars().take(7).collect()
}

/// Posts a commit status for a run, suffixing the context with `(<browser>)`
/// when part of a cross-browser matrix.
async fn post_github_status(
  github: &crate::github::GitHub,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  browser_suffix: Option<&str>,
  out: Output,
) {
  let Some(sha) = ci.commit.as_deref().filter(|_| args.github.github_status) else {
    return;
  };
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
  let context = match browser_suffix {
    Some(browser) => format!("ferricheck/{suite} ({browser})"),
    None => format!("ferricheck/{suite}"),
  };
  match github.status(sha, &context, state, &description, url).await {
    Ok(()) => {
      if status != "running" {
        out.line(format!(
          "github: commit status {state} ({context}) on {}",
          short_sha(sha)
        ));
      }
    },
    Err(error) => out.line(format!("github: the commit status was not posted: {error:#}")),
  }
}

/// Creates or updates a GitHub Check Run with inline failure annotations pinned
/// to `file:line`. When `check_run_id` is `Some`, updates that existing Check
/// Run via `PATCH` instead of creating a duplicate Check Run.
#[expect(
  clippy::too_many_arguments,
  reason = "GitHub status and check-run helpers forward the run context directly"
)]
async fn post_github_check(
  github: &crate::github::GitHub,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  tests: &[Value],
  browser_suffix: Option<&str>,
  check_run_id: Option<u64>,
  out: Output,
) -> Option<u64> {
  let sha = ci.commit.as_deref().filter(|_| args.github.github_check)?;
  let suite = run["suite"]["name"].as_str().unwrap_or("suite");
  let name = match browser_suffix {
    Some(browser) => format!("ferricheck/{suite} ({browser})"),
    None => format!("ferricheck/{suite}"),
  };
  if let Some(id) = check_run_id {
    match github.update_check_run(id, run, tests).await {
      Ok(()) => {
        if run["status"].as_str() != Some("running") {
          out.line(format!("github: check run {name} on {}", short_sha(sha)));
        }
      },
      Err(error) => out.line(format!("github: the check run was not updated: {error:#}")),
    }
    return Some(id);
  }
  match github.create_check_run(sha, &name, run, tests).await {
    Ok(created_id) => {
      if run["status"].as_str() != Some("running") {
        out.line(format!("github: check run {name} on {}", short_sha(sha)));
      }
      created_id
    },
    Err(error) => {
      out.line(format!("github: the check run was not posted: {error:#}"));
      None
    },
  }
}

/// Posts the run to GitHub as `--github-status`, `--github-check`, and
/// `--pr-comment` ask: a pending status when it starts, then its verdict,
/// inline check annotations, and the comment once it ends.
#[expect(
  clippy::too_many_arguments,
  reason = "GitHub status and check-run helpers forward the run context directly"
)]
async fn tell_github(
  github: &crate::github::GitHub,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  tests: Option<&Value>,
  browser_suffix: Option<&str>,
  check_run_id: Option<u64>,
  out: Output,
) -> Option<u64> {
  post_github_status(github, args, ci, run, browser_suffix, out).await;
  let suite = run["suite"]["name"].as_str().unwrap_or("suite");
  let test_list = tests.and_then(Value::as_array).cloned().unwrap_or_default();
  let check_id = if args.github.github_check && (tests.is_some() || run["status"].as_str() == Some("running")) {
    post_github_check(github, args, ci, run, &test_list, browser_suffix, check_run_id, out).await
  } else {
    check_run_id
  };
  if let (true, Some(pull_request), Some(_)) = (args.github.pr_comment, ci.pull_request, tests) {
    let marker = crate::github::marker(run["suite"]["id"].as_str().unwrap_or(suite));
    match github
      .comment(pull_request, &marker, &crate::github::comment_body(run, &test_list))
      .await
    {
      Ok(()) => out.line(format!("github: commented on pull request #{pull_request}")),
      Err(error) => out.line(format!("github: the pull request comment was not written: {error:#}")),
    }
  }
  check_id
}

async fn post_gitlab_status(
  gitlab: &crate::gitlab::GitLab,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  browser_suffix: Option<&str>,
  out: Output,
) {
  let Some(sha) = ci.commit.as_deref().filter(|_| args.gitlab.gitlab_status) else {
    return;
  };
  let status = run["status"].as_str().unwrap_or("running");
  let url = run["url"].as_str().unwrap_or_default();
  let suite = run["suite"]["name"].as_str().unwrap_or("suite");
  let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
  let description = match status {
    "running" => format!("{} running", plural(count("total"), "test")),
    "passed" => format!("{} passed, {} flaky", count("passed"), count("flaky")),
    "failed" => format!("{} failed, {} passed", count("failed"), count("passed")),
    "cancelled" => "cancelled".to_owned(),
    _ => "not judged: the platform could not run every test".to_owned(),
  };
  let state = crate::gitlab::gitlab_state(status);
  let name = match browser_suffix {
    Some(browser) => format!("ferricheck/{suite} ({browser})"),
    None => format!("ferricheck/{suite}"),
  };
  match gitlab.commit_status(sha, &name, state, &description, url).await {
    Ok(()) => {
      if status != "running" {
        out.line(format!("gitlab: commit status {state} ({name}) on {}", short_sha(sha)));
      }
    },
    Err(error) => out.line(format!("gitlab: the commit status was not posted: {error:#}")),
  }
}

async fn tell_gitlab(
  gitlab: &crate::gitlab::GitLab,
  args: &RunArgs,
  ci: &crate::ci::Identity,
  run: &Value,
  tests: Option<&Value>,
  browser_suffix: Option<&str>,
  out: Output,
) {
  post_gitlab_status(gitlab, args, ci, run, browser_suffix, out).await;
  let suite = run["suite"]["name"].as_str().unwrap_or("suite");
  if let (true, Some(merge_request), Some(tests)) = (args.gitlab.mr_comment, ci.pull_request, tests) {
    let tests = tests.as_array().cloned().unwrap_or_default();
    let marker = crate::github::marker(run["suite"]["id"].as_str().unwrap_or(suite));
    match gitlab
      .upsert_mr_note(merge_request, &marker, &crate::github::comment_body(run, &tests))
      .await
    {
      Ok(()) => out.line(format!("gitlab: updated note on merge request !{merge_request}")),
      Err(error) => out.line(format!("gitlab: the merge request note was not written: {error:#}")),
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
  follow_until(remote, project, id, deadline, None, out).await
}

async fn follow_until(
  remote: &Remote,
  project: &str,
  id: &str,
  deadline: tokio::time::Instant,
  prefix: Option<&str>,
  out: Output,
) -> anyhow::Result<bool> {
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
      out.line(result_line(item, &mut failed_before, prefix));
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
/// error after it, optionally prefixed with a padded `[browser]` tag.
fn result_line(item: &Value, failed_before: &mut HashSet<String>, prefix: Option<&str>) -> String {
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
  match prefix {
    Some(prefix) => format!("{prefix} {label:<9}{title}  {duration} ms{error}"),
    None => format!("  {label:<9}{title}  {duration} ms{error}"),
  }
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
  use std::path::PathBuf;

  use serde_json::json;

  use super::{
    LegOutcome, MatrixVerdict, Report, aggregate_matrix_verdict, browser_prefix, browser_reports, dedup_browsers,
    reports, result_line, screenshots_alone,
  };
  use crate::remote::Idempotency;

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
      result_line(&retry, &mut failed, None),
      "  retry    a.spec.ts › flaky  3 ms: expect(value).toBe() failed"
    );
    let pass = json!({ "stableId": "a", "status": "passed", "final": true, "titlePath": ["a.spec.ts", "flaky"],
                       "durationMs": 2 });
    assert_eq!(
      result_line(&pass, &mut failed, None),
      "  flaky    a.spec.ts › flaky  2 ms"
    );
  }

  #[test]
  fn result_line_prefixes_and_pads_browser_tags() {
    let mut failed = HashSet::new();
    let item = json!({ "stableId": "a", "status": "passed", "final": true, "titlePath": ["a.spec.ts", "ok"],
                       "durationMs": 12 });
    let chrome = browser_prefix("chromium", 8);
    let firefox = browser_prefix("firefox", 8);
    let webkit = browser_prefix("webkit", 8);
    assert_eq!(chrome.len(), firefox.len());
    assert_eq!(chrome.len(), webkit.len());
    assert_eq!(
      result_line(&item, &mut failed, Some(&chrome)),
      "[chromium] passed   a.spec.ts › ok  12 ms"
    );
    assert_eq!(
      result_line(&item, &mut failed, Some(&firefox)),
      "[firefox]  passed   a.spec.ts › ok  12 ms"
    );
    assert_eq!(
      result_line(&item, &mut failed, Some(&webkit)),
      "[webkit]   passed   a.spec.ts › ok  12 ms"
    );
  }

  #[test]
  fn dedup_browsers_preserves_order() {
    let input: Vec<String> = ["firefox", "chromium", "firefox", "webkit", "chromium"]
      .into_iter()
      .map(str::to_owned)
      .collect();
    assert_eq!(dedup_browsers(&input), vec!["firefox", "chromium", "webkit"]);
    assert_eq!(dedup_browsers(&[]), Vec::<String>::new());
  }

  #[test]
  fn browser_reports_suffixes_file_stems() {
    let base = vec![
      Report {
        name: "junit".to_owned(),
        path: PathBuf::from("/tmp/out/results.xml"),
      },
      Report {
        name: "json".to_owned(),
        path: PathBuf::from("/tmp/out/report"),
      },
    ];
    let suffixed = browser_reports(&base, "firefox");
    assert_eq!(suffixed[0].name, "junit");
    assert_eq!(suffixed[0].path, PathBuf::from("/tmp/out/results-firefox.xml"));
    assert_eq!(suffixed[1].name, "json");
    assert_eq!(suffixed[1].path, PathBuf::from("/tmp/out/report-firefox"));
  }

  #[test]
  fn idempotency_key_for_derives_per_browser_keys() {
    let keyed = Idempotency::with_key(Some("build-99".to_owned()));
    assert_eq!(keyed.key_for(None), "build-99");
    assert_eq!(keyed.key_for(Some("chromium")), "build-99:chromium");
    assert_eq!(keyed.key_for(Some("webkit")), "build-99:webkit");

    let random = Idempotency::with_key(None);
    assert_ne!(random.key_for(Some("chromium")), random.key_for(Some("firefox")));
  }

  #[test]
  fn aggregate_matrix_verdict_prioritizes_failed_then_not_judged() {
    assert_eq!(
      aggregate_matrix_verdict(&[LegOutcome::Passed, LegOutcome::Passed]),
      MatrixVerdict::Passed
    );
    assert_eq!(
      aggregate_matrix_verdict(&[LegOutcome::Passed, LegOutcome::Failed]),
      MatrixVerdict::Failed
    );
    assert_eq!(
      aggregate_matrix_verdict(&[LegOutcome::Failed, LegOutcome::NotJudged]),
      MatrixVerdict::Failed
    );
    assert_eq!(
      aggregate_matrix_verdict(&[LegOutcome::Passed, LegOutcome::NotJudged]),
      MatrixVerdict::NotJudged
    );
    assert_eq!(
      aggregate_matrix_verdict(&[LegOutcome::NotJudged, LegOutcome::NotJudged]),
      MatrixVerdict::NotJudged
    );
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

  #[test]
  fn started_slot_ids_collects_all_valid_ids_even_when_first_slot_lacks_id() {
    let slots = vec![
      Some(("chromium".to_owned(), json!({ "status": "running" }))),
      Some(("firefox".to_owned(), json!({ "id": "run-firefox" }))),
      None,
      Some(("webkit".to_owned(), json!({ "id": "run-webkit" }))),
    ];
    assert_eq!(super::started_slot_ids(&slots), vec!["run-firefox", "run-webkit"]);
  }

  #[test]
  fn list_command_args_forwards_only_changed_and_forbid_only() {
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
      #[command(flatten)]
      run: super::RunArgs,
    }

    let bare = Wrapper::parse_from(["run", "--project", "web", "--only-changed", "--forbid-only"]);
    assert_eq!(bare.run.selection.only_changed.as_deref(), Some(""));
    assert!(bare.run.selection.forbid_only);
    let argv = super::list_command_args(&bare.run, super::SuiteMode::Test);
    assert_eq!(
      argv,
      vec![
        "test",
        "--list",
        "--format",
        "json",
        "--no-inherit",
        "--only-changed",
        "--forbid-only"
      ]
    );

    let with_ref = Wrapper::parse_from([
      "run",
      "--project",
      "web",
      "--only-changed",
      "origin/main",
      "--github-check",
      "--gitlab-status",
      "--mr-comment",
      "--",
      "--grep",
      "smoke",
    ]);
    assert_eq!(with_ref.run.selection.only_changed.as_deref(), Some("origin/main"));
    assert!(with_ref.run.github.github_check);
    assert!(with_ref.run.gitlab.gitlab_status);
    assert!(with_ref.run.gitlab.mr_comment);
    let argv = super::list_command_args(&with_ref.run, super::SuiteMode::Test);
    assert_eq!(
      argv,
      vec![
        "test",
        "--list",
        "--format",
        "json",
        "--no-inherit",
        "--only-changed",
        "origin/main",
        "--grep",
        "smoke"
      ]
    );
  }
}
