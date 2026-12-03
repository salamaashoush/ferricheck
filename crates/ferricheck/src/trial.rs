//! `ferricheck test`: runs the checks a declaration describes once, as
//! tests of unsaved definitions, without deploying them. A CI job runs it
//! before `deploy` so a check that would fail never goes live.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::protocol::{CheckSpec, EnvVar, RunDetail, Task};
use ferricheck_core::{CheckConfig, RunStatus};
use ferricheck_runner::exec::browser::{Extras, RunFacts};
use ferricheck_runner::exec::{Context as RunnerContext, Outcome as RunnerOutcome, Policy, STOP, execute, http, net};
use ferricheck_runner::secrets::Secrets;
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::deploy::{Declaration, Declared, read, read_local};
use crate::output::{Failure, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::{Idempotency, Remote};
use crate::trigger::{LONG_POLL_SECONDS, MIN_POLL};

#[derive(Debug, clap::Args)]
pub struct TestArgs {
  /// Only checks whose `scriptFile` or key matches one of these globs
  /// (`checks/*.test.ts`, `api-*`); `**` crosses directories.
  #[arg(value_name = "PATTERN")]
  patterns: Vec<String>,
  /// The declaration `deploy` takes.
  #[arg(short, long, default_value = "ferricheck.toml")]
  file: PathBuf,
  /// Run checks locally through the embedded runner without connecting to a
  /// control plane, API key or login.
  #[arg(long)]
  local: bool,
  /// Print machine-readable JSON results (shorthand for `--reporter json`).
  #[arg(long)]
  json: bool,
  /// Only checks carrying this tag; repeat it to require several.
  #[arg(long = "tag", value_name = "TAG")]
  tags: Vec<String>,
  /// Only the check with this key; repeat for more.
  #[arg(long = "check", value_name = "KEY")]
  checks: Vec<String>,
  /// Run from this location, by slug, instead of each check's own; repeat
  /// for more.
  #[arg(long = "location", value_name = "SLUG")]
  locations: Vec<String>,
  /// A value for `{{KEY}}` in this run only, over any variable of that
  /// name, redacted like a secret. `KEY` alone takes the value from the
  /// environment variable `KEY`.
  #[arg(long = "env", value_name = "KEY=VALUE", value_parser = env_pair)]
  env: Vec<(String, String)>,
  /// Run as checks in this environment of the project would, over the
  /// file's `environment`: with its variables, and the file's variables
  /// for it over them.
  #[arg(long, value_name = "NAME")]
  environment: Option<String>,
  /// How results are printed; `--output json` replaces it with the result
  /// document.
  #[arg(long, value_enum, default_value_t = Reporter::Human)]
  reporter: Reporter,
  /// How long to wait for every test before giving up.
  #[arg(long, value_name = "SECONDS", default_value_t = 600)]
  timeout: u64,
  /// The `ferridriver` binary for local browser, performance and
  /// accessibility checks (`--local`).
  #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
  ferridriver: PathBuf,
  #[command(flatten)]
  remote: Remote,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  idempotency: Idempotency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Reporter {
  /// A line per test as it finishes.
  Human,
  /// One JSON document once every test has finished.
  Json,
  /// `JUnit` XML, which CI systems show as a test report.
  Junit,
}

fn env_pair(text: &str) -> Result<(String, String), String> {
  match text.split_once('=') {
    Some((key, value)) => Ok((key.to_owned(), value.to_owned())),
    None => std::env::var(text)
      .map(|value| (text.to_owned(), value))
      .map_err(|_| format!("`{text}` has no `=VALUE` and no environment variable of that name")),
  }
}

/// One check at one location.
struct Test {
  key: String,
  name: String,
  kind: String,
  location: String,
  job: Option<String>,
  outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq)]
struct Outcome {
  /// `passed`, `degraded`, `failed`, `error`, `cancelled` or `timed_out`.
  status: String,
  duration_ms: Option<u64>,
  error: Option<String>,
  /// Assertions that did not hold, in words.
  failed_assertions: Vec<String>,
  /// Evaluated assertions, when reported by the runner.
  assertions: Option<Value>,
  /// Web vitals captured by a performance check, when present.
  web_vitals: Option<Value>,
  /// Short machine- and human-readable summary of the run.
  summary: Option<String>,
}

impl Outcome {
  fn not_run(status: &str, error: String) -> Self {
    Self {
      status: status.to_owned(),
      duration_ms: None,
      error: Some(error),
      failed_assertions: Vec::new(),
      assertions: None,
      web_vitals: None,
      summary: None,
    }
  }

  fn passed(&self) -> bool {
    matches!(self.status.as_str(), "passed" | "degraded")
  }

  fn failed(&self) -> bool {
    !self.passed() && self.status != SKIPPED
  }
}

const SKIPPED: &str = "skipped";

const fn effective_reporter(args: &TestArgs) -> Reporter {
  if args.json { Reporter::Json } else { args.reporter }
}

pub async fn run(args: TestArgs, out: Output) -> anyhow::Result<Value> {
  let declaration = if args.local {
    read_local(&args.file)?
  } else {
    let declaration = read(&args.file)?;
    args.project.agrees(&args.file, &declaration.project)?;
    declaration
  };
  let selected: Vec<&Declared> = declaration
    .checks
    .iter()
    .filter(|declared| selects(&args, declared))
    .collect();
  if selected.is_empty() {
    bail!("no check in {} matches", args.file.display());
  }
  let started = Instant::now();
  let tests = if args.local {
    run_local(&args, out, &declaration, &selected).await?
  } else {
    let mut tests = queue(&args, out, &declaration, &selected).await?;
    wait(&args, &declaration.project, out, &mut tests).await?;
    tests
  };

  let elapsed = started.elapsed();
  let reporter = effective_reporter(&args);
  let report = to_json(&tests);
  if out.human() {
    match reporter {
      Reporter::Human => {},
      Reporter::Json => crate::output::print(format_args!("{}\n", serde_json::to_string_pretty(&report)?)),
      Reporter::Junit => crate::output::print(junit(&declaration.project, &tests, elapsed)),
    }
  }
  let count = |wanted: fn(&Outcome) -> bool| {
    tests
      .iter()
      .filter(|test| test.outcome.as_ref().is_some_and(wanted))
      .count()
  };
  let failed = count(Outcome::failed);
  let total = tests.len();
  if failed > 0 {
    let message = format!("{failed} of {total} {} failed", plural(total, "test"));
    return Err(Failure::new("tests_failed", message).with_data(report).into());
  }
  if reporter == Reporter::Human {
    let skipped = count(|o| o.status == SKIPPED);
    let note = if skipped > 0 {
      format!(", {skipped} skipped")
    } else {
      String::new()
    };
    out.line(format!(
      "{} passed{note} in {:.1} s",
      plural_count(total - skipped, "test"),
      elapsed.as_secs_f64()
    ));
  }
  Ok(report)
}

fn show(args: &TestArgs, out: Output, test: &Test) {
  if effective_reporter(args) == Reporter::Human && test.outcome.is_some() {
    out.line(line(test));
  }
}

/// Ensures an explicit `--environment` passed to `test --local` exists in
/// `declaration.environments`, bailing with the declared names otherwise.
fn validate_local_environment(requested: Option<&str>, declaration: &Declaration) -> anyhow::Result<()> {
  let Some(name) = requested else {
    return Ok(());
  };
  let declared = declaration.environments.as_ref().and_then(Value::as_object);
  if declared.is_some_and(|envs| envs.contains_key(name)) {
    return Ok(());
  }
  let mut available: Vec<&str> = declared
    .into_iter()
    .flat_map(|envs| envs.keys().map(String::as_str))
    .collect();
  if available.is_empty() {
    bail!("unknown environment `{name}`; no [environments.<name>] sections are declared in this file");
  }
  available.sort_unstable();
  bail!(
    "unknown environment `{name}`; declared environments: {}",
    available.join(", ")
  );
}

/// Runs each selected check directly through `ferricheck-runner` on this
/// machine, without contacting a control plane.
async fn run_local(
  args: &TestArgs,
  out: Output,
  declaration: &Declaration,
  selected: &[&Declared],
) -> anyhow::Result<Vec<Test>> {
  validate_local_environment(args.environment.as_deref(), declaration)?;
  let work_dir = std::env::temp_dir().join(format!("ferricheck-local-{}", uuid::Uuid::now_v7()));
  tokio::fs::create_dir_all(&work_dir)
    .await
    .with_context(|| format!("creating {}", work_dir.display()))?;
  let ctx = RunnerContext {
    policy: Policy { allow_private: true },
    tls: http::TlsConfigs::new(&[])?,
    proxies: Arc::new(net::Proxies::from_env()),
    ferridriver: args.ferridriver.clone(),
    wlandr: std::path::PathBuf::from("wlandr"),
    work_dir: work_dir.clone(),
    egress: None,
    sandbox: None,
    session_switches: Arc::from([]),
  };
  let environment = args.environment.as_deref().or(declaration.environment.as_deref());
  let from_file = declaration.variables_for(environment);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  let stop = crate::on_signal();
  let mut tests = Vec::with_capacity(selected.len());

  for declared in selected {
    let test = run_one_local(args, &ctx, &from_file, declared, deadline, &stop).await;
    show(args, out, &test);
    tests.push(test);
  }
  let _ = tokio::fs::remove_dir_all(&work_dir).await;
  Ok(tests)
}

async fn run_one_local(
  args: &TestArgs,
  ctx: &RunnerContext,
  from_file: &Map<String, Value>,
  declared: &Declared,
  deadline: tokio::time::Instant,
  stop: &tokio_util::sync::CancellationToken,
) -> Test {
  let check = &declared.check;
  let field = |name: &str| check[name].as_str().unwrap_or_default().to_owned();
  let key = {
    let key = field("key");
    if key.is_empty() { field("name") } else { key }
  };
  let mut test = Test {
    key,
    name: field("name"),
    kind: field("kind"),
    location: "local".to_owned(),
    job: None,
    outcome: None,
  };
  if test.kind == "heartbeat" {
    test.outcome = Some(Outcome::not_run(
      SKIPPED,
      "heartbeat checks are tested by pinging them".to_owned(),
    ));
    return test;
  }
  if stop.is_cancelled() {
    test.outcome = Some(Outcome::not_run("cancelled", "interrupted".to_owned()));
    return test;
  }
  let now = tokio::time::Instant::now();
  if now >= deadline {
    test.outcome = Some(Outcome::not_run(
      "timed_out",
      format!("no result within {} seconds", args.timeout),
    ));
    return test;
  }
  let config = match parse_local_config(check) {
    Ok(config) => config,
    Err(error) => {
      test.outcome = Some(Outcome::not_run("error", format!("{error:#}")));
      return test;
    },
  };
  let secrets = build_local_secrets(from_file, check, &args.env);
  let default_timeout = if config.kind().uses_browser() { 60_000 } else { 10_000 };
  let timeout_ms = check["timeoutMs"]
    .as_u64()
    .and_then(|ms| u32::try_from(ms).ok())
    .unwrap_or(default_timeout)
    .clamp(1_000, 300_000);
  let degraded_ms = check["degradedMs"].as_u64().and_then(|ms| u32::try_from(ms).ok());
  let task = Task::Check {
    spec: Box::new(CheckSpec {
      check_id: None,
      config,
      timeout_ms,
      degraded_ms,
    }),
  };
  let job = uuid::Uuid::now_v7();
  let extras = Extras {
    run: RunFacts {
      check_id: None,
      attempt: 0,
      trial: true,
    },
    capture: CaptureDirective::default(),
    visual: None,
    live: None,
    trace: None,
    files: &[],
  };
  let remaining = deadline.saturating_duration_since(now);
  let executed = tokio::time::timeout(
    remaining,
    STOP.scope(stop.clone(), execute(&task, &secrets, ctx, job, extras)),
  )
  .await;
  test.outcome = Some(match executed {
    Ok(outcome) => local_outcome(&outcome, degraded_ms),
    Err(_) => Outcome::not_run("timed_out", format!("no result within {} seconds", args.timeout)),
  });
  test
}

fn parse_local_config(check: &Value) -> anyhow::Result<CheckConfig> {
  let mut config: CheckConfig = serde_json::from_value(json!({
    "kind": check["kind"],
    "config": check["config"],
  }))
  .context("reading check configuration")?;
  config.validate().map_err(anyhow::Error::msg)?;
  Ok(config)
}

fn build_local_secrets(from_file: &Map<String, Value>, check: &Value, env: &[(String, String)]) -> Secrets {
  let mut merged: BTreeMap<String, (String, bool)> = BTreeMap::new();
  let mut insert_plain = |map: &Map<String, Value>| {
    for (name, value) in map {
      let text = match value {
        Value::String(s) => s.clone(),
        Value::Null => continue,
        other => other.to_string(),
      };
      merged.insert(name.clone(), (text, false));
    }
  };
  insert_plain(from_file);
  if let Some(own) = check["variables"].as_object() {
    insert_plain(own);
  }
  for (name, value) in env {
    merged.insert(name.clone(), (value.clone(), true));
  }
  let vars = merged
    .into_iter()
    .map(|(name, (value, secret))| EnvVar { name, value, secret })
    .collect();
  Secrets::new(vars)
}

fn local_outcome(outcome: &RunnerOutcome, degraded_ms: Option<u32>) -> Outcome {
  let status = match outcome.status {
    RunStatus::Passed if degraded_ms.is_some_and(|limit| outcome.duration_ms > limit) => "degraded",
    other => other.as_str(),
  };
  let assertions = (!outcome.detail.assertions.is_empty())
    .then(|| serde_json::to_value(&outcome.detail.assertions).ok())
    .flatten();
  let failed_assertions = assertions
    .as_ref()
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter(|a| a["passed"] == false)
    .map(describe_assertion)
    .collect();
  let web_vitals = outcome
    .detail
    .web_vitals
    .as_ref()
    .and_then(|vitals| serde_json::to_value(vitals).ok());
  let mut error = outcome.error.clone();
  if let (Some(text), Some(line)) = (&mut error, outcome.detail.verdict.as_ref().and_then(|v| v.line)) {
    let _ = write!(text, " (line {line})");
  }
  Outcome {
    status: status.to_owned(),
    duration_ms: Some(u64::from(outcome.duration_ms)),
    error,
    failed_assertions,
    assertions,
    web_vitals,
    summary: summarize_detail(&outcome.detail),
  }
}

fn summarize_detail(detail: &RunDetail) -> Option<String> {
  if let Some(verdict) = &detail.verdict {
    return Some(verdict.summary.clone());
  }
  if let Some(response) = &detail.response {
    let total = detail.assertions.len();
    let passed = detail.assertions.iter().filter(|a| a.passed).count();
    return Some(if total > 0 {
      format!("HTTP {} ({passed}/{total} assertions passed)", response.status)
    } else {
      format!("HTTP {}", response.status)
    });
  }
  if !detail.api_steps.is_empty() {
    let total = detail.api_steps.len();
    let passed = detail
      .api_steps
      .iter()
      .filter(|step| step.status == RunStatus::Passed)
      .count();
    return Some(format!("{passed}/{total} steps passed"));
  }
  if !detail.tests.is_empty() {
    let total = detail.tests.len();
    let passed = detail.tests.iter().filter(|t| t.status == "passed").count();
    return Some(format!("{passed}/{total} browser tests passed"));
  }
  if let Some(vitals) = &detail.web_vitals {
    let mut parts = Vec::new();
    if let Some(lcp) = vitals.lcp_ms {
      parts.push(format!("LCP {lcp:.0} ms"));
    }
    if let Some(fcp) = vitals.fcp_ms {
      parts.push(format!("FCP {fcp:.0} ms"));
    }
    if let Some(cls) = vitals.cls {
      parts.push(format!("CLS {cls:.3}"));
    }
    if !parts.is_empty() {
      return Some(parts.join(", "));
    }
  }
  if let Some(audit) = &detail.accessibility {
    return Some(format!("{} accessibility violation(s)", audit.violations.len()));
  }
  if let Some(dns) = &detail.dns {
    return Some(format!("{} DNS record(s)", dns.records.len()));
  }
  if let Some(tcp) = &detail.tcp {
    return Some(format!("TCP connected to {}", tcp.address));
  }
  detail
    .certificate
    .as_ref()
    .map(|cert| format!("TLS {} ({})", cert.subject, cert.protocol))
}

/// Queues a test of each selected check at each of its locations, or at
/// `--location`. A check the control plane refuses becomes an error result.
/// The file's variables count over the control plane's, as they will once
/// the file is deployed.
async fn queue(
  args: &TestArgs,
  out: Output,
  declaration: &Declaration,
  selected: &[&Declared],
) -> anyhow::Result<Vec<Test>> {
  let project = declaration.project.as_str();
  let environment = args.environment.as_deref().or(declaration.environment.as_deref());
  let environment_id = match environment {
    Some(name) => environment_id(&args.remote, name, declaration).await?,
    None => Value::Null,
  };
  let from_file = declaration.variables_for(environment);
  let locations = location_ids(&args.remote).await?;
  let invocation = args.idempotency.key();
  let env: Vec<Value> = args
    .env
    .iter()
    .map(|(name, value)| json!({ "name": name, "value": value }))
    .collect();
  let mut tests = Vec::new();
  for declared in selected {
    let check = &declared.check;
    let field = |name: &str| check[name].as_str().unwrap_or_default().to_owned();
    let slugs: Vec<String> = if args.locations.is_empty() {
      strings(&check["locations"])
    } else {
      args.locations.clone()
    };
    if slugs.is_empty() {
      bail!("`{}` declares no locations; pass --location", field("key"));
    }
    for slug in slugs {
      let location = locations
        .get(&slug)
        .with_context(|| format!("there is no location `{slug}`"))?;
      let mut test = Test {
        key: field("key"),
        name: field("name"),
        kind: field("kind"),
        location: slug,
        job: None,
        outcome: None,
      };
      if test.kind == "heartbeat" {
        test.outcome = Some(Outcome::not_run(
          SKIPPED,
          "heartbeat checks are tested by pinging them".to_owned(),
        ));
      } else {
        let mut variables = from_file.clone();
        if let Some(own) = check["variables"].as_object() {
          variables.extend(own.clone());
        }
        let body = json!({
          "kind": check["kind"],
          "config": check["config"],
          "locationId": location,
          "environmentId": environment_id,
          "variables": variables,
          "timeoutMs": check["timeoutMs"],
          "env": env,
          "runnerLabels": check.get("runnerLabels").cloned().unwrap_or_else(|| json!([])),
        });
        let key = format!("{invocation}:{}:{}", test.key, test.location);
        match args
          .remote
          .send_keyed(Method::POST, &projects::path(project, "checks/test"), &body, &key)
          .await
        {
          Ok(queued) => test.job = queued["id"].as_str().map(str::to_owned),
          Err(error) => test.outcome = Some(Outcome::not_run("error", format!("{error:#}"))),
        }
      }
      show(args, out, &test);
      tests.push(test);
    }
  }
  Ok(tests)
}

/// Reads every queued test, then waits on the first still running (the
/// control plane answers the moment it finishes), until all have settled
/// or `--timeout` runs out.
async fn wait(args: &TestArgs, project: &str, out: Output, tests: &mut [Test]) -> anyhow::Result<()> {
  let job_path = |job: &str, rest: &str| projects::path(project, &format!("jobs/{job}{rest}"));
  let deadline = tokio::time::Instant::now() + Duration::from_secs(args.timeout);
  loop {
    for test in tests.iter_mut().filter(|test| test.outcome.is_none()) {
      let Some(job) = &test.job else { continue };
      let view = args.remote.send(Method::GET, &job_path(job, ""), None).await?;
      if let Some(outcome) = settled(&view) {
        test.outcome = Some(outcome);
        show(args, out, test);
      }
    }
    if tests.iter().all(|test| test.outcome.is_some()) {
      return Ok(());
    }
    let now = tokio::time::Instant::now();
    if now < deadline
      && let Some(test) = tests.iter_mut().find(|test| test.outcome.is_none())
      && let Some(job) = test.job.clone()
    {
      let seconds = (deadline - now).as_secs().clamp(1, LONG_POLL_SECONDS);
      let view = args
        .remote
        .send(Method::GET, &job_path(&job, &format!("?waitSeconds={seconds}")), None)
        .await?;
      if let Some(outcome) = settled(&view) {
        test.outcome = Some(outcome);
        show(args, out, test);
      } else if now.elapsed() < MIN_POLL {
        tokio::time::sleep(MIN_POLL).await;
      }
      continue;
    }
    for test in tests.iter_mut().filter(|test| test.outcome.is_none()) {
      if let Some(job) = &test.job {
        // Withdraws a test still queued; one already running finishes unseen.
        args
          .remote
          .send(Method::POST, &job_path(job, "/cancel"), None)
          .await
          .ok();
      }
      test.outcome = Some(Outcome::not_run(
        "timed_out",
        format!("no result within {} seconds", args.timeout),
      ));
      show(args, out, test);
    }
    return Ok(());
  }
}

fn selects(args: &TestArgs, declared: &Declared) -> bool {
  let check = &declared.check;
  let key = check["key"].as_str().unwrap_or_default();
  let tags = strings(&check["tags"]);
  (args.checks.is_empty() || args.checks.iter().any(|wanted| wanted == key))
    && args
      .tags
      .iter()
      .all(|tag| tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
    && (args.patterns.is_empty()
      || args.patterns.iter().any(|pattern| {
        let pattern = pattern.trim_start_matches("./");
        glob(pattern, key)
          || declared
            .script_file
            .as_deref()
            .is_some_and(|path| glob(pattern, path.trim_start_matches("./")))
      }))
}

/// `*` and `?` stay within a path segment; `**` crosses them.
fn glob(pattern: &str, text: &str) -> bool {
  fn matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
      [] => text.is_empty(),
      [b'*', b'*', rest @ ..] => {
        let rest = rest.strip_prefix(b"/").unwrap_or(rest);
        (0..=text.len()).any(|at| matches(rest, &text[at..]))
      },
      [b'*', rest @ ..] => (0..=text.len())
        .take_while(|&at| at == 0 || text[at - 1] != b'/')
        .any(|at| matches(rest, &text[at..])),
      [b'?', rest @ ..] => text.first().is_some_and(|&c| c != b'/') && matches(rest, &text[1..]),
      [c, rest @ ..] => text.first() == Some(c) && matches(rest, &text[1..]),
    }
  }
  matches(pattern.as_bytes(), text.as_bytes())
}

fn strings(value: &Value) -> Vec<String> {
  value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::to_owned)
    .collect()
}

/// The id of the project's environment `name`. One the file declares but
/// the control plane does not have yet has none: its checks run with the
/// file's values for it alone.
async fn environment_id(remote: &Remote, name: &str, declaration: &Declaration) -> anyhow::Result<Value> {
  let environments = remote
    .every(&projects::path(&declaration.project, "environments"))
    .await?;
  let found = environments
    .as_array()
    .into_iter()
    .flatten()
    .find(|environment| environment["name"] == name)
    .map(|environment| environment["id"].clone());
  let declared = declaration
    .environments
    .as_ref()
    .is_some_and(|environments| environments.get(name).is_some());
  match found {
    Some(id) => Ok(id),
    None if declared => Ok(Value::Null),
    None => bail!(
      "project {} has no environment {name}; declare it under [environments.{name}]",
      declaration.project
    ),
  }
}

/// Location ids by slug; the organization's own location shadows a public
/// one of the same slug, as it does for `deploy`.
async fn location_ids(remote: &Remote) -> anyhow::Result<BTreeMap<String, Value>> {
  let locations = remote.every("locations").await?;
  let mut ids = BTreeMap::new();
  let mut private = HashSet::new();
  for location in locations.as_array().into_iter().flatten() {
    let Some(slug) = location["slug"].as_str() else {
      continue;
    };
    let own = location["private"].as_bool().unwrap_or(false);
    if own || !private.contains(slug) {
      ids.insert(slug.to_owned(), location["id"].clone());
    }
    if own {
      private.insert(slug.to_owned());
    }
  }
  Ok(ids)
}

/// The outcome of a finished job; `None` while it is queued or running.
fn settled(view: &Value) -> Option<Outcome> {
  if !matches!(view["status"].as_str(), Some("done" | "cancelled")) {
    return None;
  }
  let report = &view["result"];
  let status = match (view["status"].as_str(), report["status"].as_str()) {
    (Some("cancelled"), _) | (_, None) => "cancelled",
    (_, Some(status)) => status,
  };
  let failed_assertions = report["detail"]["assertions"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|a| a["passed"] == false)
    .map(describe_assertion)
    .collect();
  let mut error = report["error"].as_str().map(str::to_owned);
  if let (Some(text), Some(line)) = (&mut error, report["detail"]["verdict"]["line"].as_u64()) {
    let _ = write!(text, " (line {line})");
  }
  let assertions = report["detail"]["assertions"]
    .as_array()
    .filter(|list| !list.is_empty())
    .map(|_| report["detail"]["assertions"].clone());
  let web_vitals = (!report["detail"]["webVitals"].is_null()).then(|| report["detail"]["webVitals"].clone());
  let summary = report["detail"]["verdict"]["summary"].as_str().map(str::to_owned);
  Some(Outcome {
    status: status.to_owned(),
    // A job that never ran carries a placeholder report with no real time.
    duration_ms: report["durationMs"].as_u64().filter(|_| view["status"] == "done"),
    error,
    failed_assertions,
    assertions,
    web_vitals,
    summary,
  })
}

/// `status code is less than 400, got 503`, in the API's own words.
fn describe_assertion(assertion: &Value) -> String {
  let text = |field: &str| assertion[field].as_str().unwrap_or_default().replace('_', " ");
  let mut out = text("source");
  if let Some(property) = assertion["property"].as_str() {
    let _ = write!(out, " {property}");
  }
  let comparison = match assertion["comparison"].as_str().unwrap_or_default() {
    "not_equals" => "does not equal".to_owned(),
    "not_contains" => "does not contain".to_owned(),
    "less_than" => "is less than".to_owned(),
    "greater_than" => "is greater than".to_owned(),
    "is_empty" => "is empty".to_owned(),
    "not_empty" => "is not empty".to_owned(),
    other => other.to_owned(),
  };
  let _ = write!(out, " {comparison}");
  if !matches!(assertion["comparison"].as_str(), Some("is_empty" | "not_empty")) {
    let _ = write!(out, " {}", assertion["target"].as_str().unwrap_or_default());
  }
  let actual = assertion["actual"]
    .as_str()
    .filter(|a| !a.is_empty())
    .unwrap_or("nothing");
  let actual: String = actual.chars().take(200).collect();
  let _ = write!(out, ", got {}", actual.replace('\n', ", "));
  out
}

/// `failed    checkout (eu-west) 812 ms: Expected ..., got 503 (job 0192...)`
/// with each failed assertion on a line below.
fn line(test: &Test) -> String {
  let Some(outcome) = &test.outcome else {
    return String::new();
  };
  let duration = outcome.duration_ms.map_or_default(|ms| format!(" {ms} ms"));
  let error = outcome.error.as_deref().map_or_default(|e| format!(": {e}"));
  let job = test
    .job
    .as_deref()
    .filter(|_| !outcome.passed())
    .map_or_default(|id| format!(" (job {id})"));
  let mut out = format!(
    "{:<9} {} ({}){duration}{error}{job}",
    outcome.status.replace('_', " "),
    test.key,
    test.location
  );
  if outcome.failed_assertions.len() > 1 {
    for assertion in &outcome.failed_assertions {
      let _ = write!(out, "\n          {assertion}");
    }
  }
  out
}

fn to_json(tests: &[Test]) -> Value {
  let results: Vec<Value> = tests
    .iter()
    .map(|test| {
      let outcome = test
        .outcome
        .clone()
        .unwrap_or_else(|| Outcome::not_run("timed_out", String::new()));
      let mut item = json!({
        "key": test.key,
        "name": test.name,
        "kind": test.kind,
        "location": test.location,
        "status": outcome.status,
        "durationMs": outcome.duration_ms,
        "error": outcome.error,
        "failedAssertions": outcome.failed_assertions,
        "jobId": test.job,
      });
      if let Some(obj) = item.as_object_mut() {
        if let Some(assertions) = outcome.assertions {
          obj.insert("assertions".to_owned(), assertions);
        }
        if let Some(web_vitals) = outcome.web_vitals {
          obj.insert("webVitals".to_owned(), web_vitals);
        }
        if let Some(summary) = outcome.summary {
          obj.insert("summary".to_owned(), Value::String(summary));
        }
      }
      item
    })
    .collect();
  let count = |wanted: fn(&Outcome) -> bool| {
    tests
      .iter()
      .filter(|test| test.outcome.as_ref().is_some_and(wanted))
      .count()
  };
  json!({
    "passed": count(Outcome::passed),
    "failed": count(Outcome::failed),
    "skipped": count(|o| o.status == SKIPPED),
    "results": results,
  })
}

fn junit(project: &str, tests: &[Test], elapsed: Duration) -> String {
  let failures = tests
    .iter()
    .filter(|t| t.outcome.as_ref().is_some_and(|o| o.status == "failed"))
    .count();
  let errors = tests
    .iter()
    .filter(|t| {
      t.outcome
        .as_ref()
        .is_some_and(|o| matches!(o.status.as_str(), "error" | "cancelled" | "timed_out"))
    })
    .count();
  let skipped = tests
    .iter()
    .filter(|t| t.outcome.as_ref().is_some_and(|o| o.status == SKIPPED))
    .count();
  let header = format!(
    r#"tests="{}" failures="{failures}" errors="{errors}" skipped="{skipped}" time="{:.3}""#,
    tests.len(),
    elapsed.as_secs_f64()
  );
  let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
  let _ = writeln!(out, r#"<testsuites name="ferricheck" {header}>"#);
  let _ = writeln!(out, r#"  <testsuite name="{}" {header}>"#, xml(project));
  for test in tests {
    let Some(outcome) = &test.outcome else { continue };
    let time = Duration::from_millis(outcome.duration_ms.unwrap_or(0)).as_secs_f64();
    let _ = write!(
      out,
      r#"    <testcase classname="{}.{}" name="{} ({})" time="{time:.3}""#,
      xml(project),
      xml(&test.kind),
      xml(&test.key),
      xml(&test.location)
    );
    let mut body = outcome.failed_assertions.join("\n");
    if let Some(job) = &test.job {
      let _ = write!(body, "{}job {job}", if body.is_empty() { "" } else { "\n" });
    }
    let message = outcome.error.as_deref().unwrap_or(&outcome.status);
    let element = match outcome.status.as_str() {
      "passed" | "degraded" => None,
      "skipped" => Some("skipped"),
      "failed" => Some("failure"),
      _ => Some("error"),
    };
    match element {
      None => out.push_str(" />\n"),
      Some(element) => {
        let _ = write!(
          out,
          ">\n      <{element} message=\"{}\" type=\"{}\">{}</{element}>\n    </testcase>\n",
          xml(message),
          xml(&outcome.status),
          xml(&body)
        );
      },
    }
  }
  out.push_str("  </testsuite>\n</testsuites>\n");
  out
}

/// Escaped for XML text and attributes; characters XML 1.0 cannot hold
/// at all are dropped.
fn xml(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for c in text.chars() {
    match c {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&apos;"),
      '\n' => out.push_str("&#10;"),
      '\t' | '\r' => out.push(c),
      c if c < ' ' => {},
      c => out.push(c),
    }
  }
  out
}

fn plural(n: usize, word: &str) -> String {
  if n == 1 { word.to_owned() } else { format!("{word}s") }
}

fn plural_count(n: usize, word: &str) -> String {
  format!("{n} {}", plural(n, word))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn globs_match_paths_and_keys() {
    assert!(glob("checks/*.test.ts", "checks/login.test.ts"));
    assert!(!glob("checks/*.test.ts", "checks/flows/login.test.ts"));
    assert!(glob("checks/**/*.test.ts", "checks/flows/login.test.ts"));
    assert!(glob("checks/**/*.test.ts", "checks/login.test.ts"));
    assert!(glob("api-*", "api-health"));
    assert!(glob("api-?ealth", "api-health"));
    assert!(!glob("api-*", "web-home"));
  }

  #[test]
  fn reads_a_finished_test() {
    let view = json!({ "status": "done", "result": { "status": "failed", "durationMs": 812,
      "error": "Expected status code is less than 400, got 503",
      "detail": { "assertions": [
        { "source": "status_code", "comparison": "less_than", "target": "400", "actual": "503", "passed": false },
        { "source": "header", "property": "content-type", "comparison": "contains", "target": "json", "actual": "text/html", "passed": false },
        { "source": "response_time", "comparison": "less_than", "target": "2000", "actual": "812", "passed": true }
      ] } } });
    let outcome = settled(&view).unwrap();
    assert_eq!(outcome.status, "failed");
    assert_eq!(
      outcome.failed_assertions,
      [
        "status code is less than 400, got 503",
        "header content-type contains json, got text/html"
      ]
    );
    assert_eq!(settled(&json!({ "status": "leased" })), None);
    let never_ran = settled(&json!({ "status": "cancelled", "result": { "status": "error", "error": "No runner" } }));
    assert_eq!(never_ran.unwrap().status, "cancelled");
  }

  #[test]
  fn junit_names_each_failure() {
    let test = |key: &str, status: &str, error: Option<&str>| Test {
      key: key.to_owned(),
      name: key.to_owned(),
      kind: "http".to_owned(),
      location: "local".to_owned(),
      job: Some("0192".to_owned()),
      outcome: Some(Outcome {
        status: status.to_owned(),
        duration_ms: Some(1500),
        error: error.map(str::to_owned),
        failed_assertions: Vec::new(),
        assertions: None,
        web_vitals: None,
        summary: None,
      }),
    };
    let report = junit(
      "web",
      &[
        test("home", "passed", None),
        test("api", "failed", Some("Expected <200>, got \"503\"")),
      ],
      Duration::from_millis(2500),
    );
    assert!(
      report.contains(r#"<testsuites name="ferricheck" tests="2" failures="1" errors="0" skipped="0" time="2.500">"#),
      "{report}"
    );
    assert!(
      report.contains(r#"<testcase classname="web.http" name="home (local)" time="1.500" />"#),
      "{report}"
    );
    assert!(
      report
        .contains(r#"<failure message="Expected &lt;200&gt;, got &quot;503&quot;" type="failed">job 0192</failure>"#),
      "{report}"
    );
  }

  #[test]
  fn env_values_come_from_the_flag_or_the_environment() {
    assert_eq!(env_pair("A=b=c").unwrap(), ("A".to_owned(), "b=c".to_owned()));
    assert!(env_pair("FERRICHECK_TEST_SURELY_UNSET").is_err());
  }

  #[test]
  fn parses_local_and_json_flags() {
    use clap::Parser as _;
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "test",
      "--local",
      "--json",
      "--check",
      "health",
      "--env",
      "TOKEN=secret123",
    ])
    .unwrap();
    let crate::Command::Test(args) = cli.command else {
      panic!("expected Test command");
    };
    assert!(args.local);
    assert!(args.json);
    assert_eq!(effective_reporter(&args), Reporter::Json);
    assert_eq!(args.checks, ["health"]);
    assert_eq!(args.env, [("TOKEN".to_owned(), "secret123".to_owned())]);
  }

  async fn spawn_local_test_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;

    let app = Router::new()
      .route(
        "/ok",
        get(|headers: HeaderMap| async move {
          let token = headers.get("x-token").and_then(|v| v.to_str().ok()).unwrap_or_default();
          if token == "s3cr3t-local" {
            (StatusCode::OK, r#"{"ok":true}"#)
          } else {
            (StatusCode::UNAUTHORIZED, r#"{"ok":false}"#)
          }
        }),
      )
      .route("/fail", get(|| async { (StatusCode::SERVICE_UNAVAILABLE, "down") }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
  }

  #[tokio::test]
  async fn local_mode_executes_http_checks_against_loopback() {
    use clap::Parser as _;
    use ferricheck_cli_common::output::Format;

    let (addr, server) = spawn_local_test_server().await;
    let dir = std::env::temp_dir().join(format!("ferricheck-local-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ferricheck.toml");
    std::fs::write(
      &file,
      format!(
        r#"
[variables]
BASE_URL = "http://{addr}"

[[check]]
key = "health"
name = "Local health"
kind = "http"
tags = ["smoke"]
[check.config]
url = "{{{{BASE_URL}}}}/ok"
headers = [{{ name = "x-token", value = "{{{{API_TOKEN}}}}" }}]
assertions = [
  {{ source = "status_code", comparison = "equals", target = "200" }},
  {{ source = "json_body", property = "$.ok", comparison = "equals", target = "true" }},
]

[[check]]
key = "broken"
name = "Broken endpoint"
kind = "http"
[check.config]
url = "{{{{BASE_URL}}}}/fail"
assertions = [
  {{ source = "status_code", comparison = "equals", target = "200" }},
]
"#
      ),
    )
    .unwrap();

    let parse = |argv: &[&str]| {
      let cli = crate::Cli::try_parse_from(argv).unwrap();
      let crate::Command::Test(args) = cli.command else {
        panic!("expected Test command");
      };
      args
    };

    let report = run(
      parse(&[
        "ferricheck",
        "test",
        "--local",
        "--file",
        file.to_str().unwrap(),
        "--check",
        "health",
        "--env",
        "API_TOKEN=s3cr3t-local",
      ]),
      Output::new(Format::Json),
    )
    .await
    .unwrap();
    assert_eq!(report["passed"], 1);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["results"][0]["key"], "health");
    assert_eq!(report["results"][0]["status"], "passed");
    assert_eq!(report["results"][0]["location"], "local");
    assert!(report["results"][0]["assertions"].is_array());
    assert!(report["results"][0]["summary"].as_str().unwrap().contains("HTTP 200"));
    assert!(!report.to_string().contains("s3cr3t-local"));

    let err = run(
      parse(&[
        "ferricheck",
        "test",
        "--local",
        "--file",
        file.to_str().unwrap(),
        "--check",
        "broken",
      ]),
      Output::new(Format::Json),
    )
    .await
    .unwrap_err();
    let failure = err.downcast_ref::<Failure>().unwrap();
    assert_eq!(failure.code, "tests_failed");
    assert_eq!(failure.exit, 1);
    assert_eq!(failure.data.as_ref().unwrap()["failed"], 1);
    assert_eq!(failure.data.as_ref().unwrap()["results"][0]["status"], "failed");

    server.abort();
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[tokio::test]
  async fn local_mode_rejects_unknown_environment() {
    use clap::Parser as _;
    use ferricheck_cli_common::output::Format;

    let parse = |argv: &[&str]| {
      let cli = crate::Cli::try_parse_from(argv).unwrap();
      let crate::Command::Test(args) = cli.command else {
        panic!("expected Test command");
      };
      args
    };

    let dir = std::env::temp_dir().join(format!("ferricheck-local-env-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();

    let no_envs = dir.join("no-envs.toml");
    std::fs::write(
      &no_envs,
      r#"
[[check]]
key = "health"
name = "Local health"
kind = "http"
[check.config]
url = "http://127.0.0.1:9/ok"
"#,
    )
    .unwrap();
    let err = run(
      parse(&[
        "ferricheck",
        "test",
        "--local",
        "--file",
        no_envs.to_str().unwrap(),
        "--environment",
        "staging",
      ]),
      Output::new(Format::Json),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("unknown environment `staging`"), "{err}");

    let with_envs = dir.join("with-envs.toml");
    std::fs::write(
      &with_envs,
      r#"
[environments.staging.variables]
BASE_URL = "http://127.0.0.1:9"

[environments.prod.variables]
BASE_URL = "http://127.0.0.1:9"

[[check]]
key = "health"
name = "Local health"
kind = "http"
[check.config]
url = "{{BASE_URL}}/ok"
"#,
    )
    .unwrap();
    let typo = run(
      parse(&[
        "ferricheck",
        "test",
        "--local",
        "--file",
        with_envs.to_str().unwrap(),
        "--environment",
        "stagng",
      ]),
      Output::new(Format::Json),
    )
    .await
    .unwrap_err();
    let msg = typo.to_string();
    assert!(msg.contains("unknown environment `stagng`"), "{msg}");
    assert!(msg.contains("prod, staging"), "{msg}");

    std::fs::remove_dir_all(&dir).unwrap();
  }
}
