//! Browser checks run as `ferridriver test` in a child process: a crashed
//! or hung browser takes down one run, never the runner, and the child's
//! environment holds only the secrets this job was given.
//!
//! Run as a process of the runner's, the child can reach any address the
//! runner's network allows unless its egress proxy is on; in a sandbox it
//! reaches nothing but that proxy (see `crate::sandbox`).
//!
//! A check's script runs in one `ferridriver test` invocation with the
//! `stream` reporter: the `run-started` preamble carries the discovered
//! tests with their stable ids (avoiding a separate `--list` process),
//! and the runner follows the stream for live steps, each test's result
//! and the files of each attempt. Each test runs once per attempt: a
//! check's retries are the control plane's, after its backoff and possibly
//! from another location, so ferridriver's own are off.
//!
//! The trace is always recorded, because every step's timing comes from it;
//! what leaves the machine is decided afterwards by the job's capture
//! directive.

mod artifacts;
mod config;
mod process;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferricheck_core::browser::{BrowserFileKind, JobFile};
use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::protocol::{LiveStep, RunDetail, TestOutcome};
use ferricheck_core::suite::{ForwardedEvent, ListedTest, Listing, UnitResults, UnitTest, exit};
use ferricheck_core::{BrowserConfig, ErrorCause, RunStatus, ScriptStyle, TraceContext};
use uuid::Uuid;

use self::artifacts::{assemble, collect, over_budget, prepare};
#[cfg(test)]
use self::config::config_json;
use self::config::{
  BotAuthLaunch, ClientCertLaunch, Launch, RECORDED_HAR, TLS_CA_BUNDLE, TLS_CLIENT_CERT, TLS_CLIENT_KEY,
  WEB_BOT_AUTH_KEY, bot_auth_is_https, check_proxy, client_cert_origins, config_toml, context_extension,
  redact_tls_secrets,
};
pub(crate) use self::config::{
  FERRIDRIVER_CONFIG, SecretsDirGuard, browser_proxy, create_secrets_dir, prepare_bot_auth_config, redact_bot_auth,
  worker_env_and_secrets,
};
pub(crate) use self::process::{
  Ferridriver, Finished, acquire_warm_worker, command, run_child, worker_error_outcome, worker_error_should_fallback,
  worker_stop_token,
};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::live;
use crate::exec::stream::{self, Events, Tail};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

/// Time for the browser to start and the report to be written, beyond the
/// check's own timeout.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
const MAX_LOG: usize = 64 * 1024;
const FOLLOW_EVERY: Duration = Duration::from_millis(100);
/// Where ferridriver streams its events.
const STREAM: &str = "stream.jsonl";
/// Console lines kept in the run row; the rest are in its network log.
const CONSOLE_IN_ROW: usize = 200;

#[must_use]
pub fn job_dir(ctx: &Context, job: Uuid) -> PathBuf {
  if let Some(standby_dir) = ctx.sandbox.as_ref().and_then(|container| container.work_dir()) {
    return standby_dir.join(job.to_string());
  }
  ctx.work_dir.join(job.to_string())
}

/// Private per-job directory for sensitive PEM keys/certs, kept outside
/// [`job_dir`] so untrusted check scripts (`permissions.read = ["."]`) cannot
/// read private key material. Always returned as an absolute path.
#[must_use]
pub fn secrets_dir(ctx: &Context, job: Uuid) -> PathBuf {
  let raw = if let Some(standby_dir) = ctx.sandbox.as_ref().and_then(|container| container.work_dir()) {
    standby_dir.join(format!(".secrets-{job}"))
  } else {
    ctx.work_dir.join(".secrets").join(job.to_string())
  };
  if raw.is_absolute() {
    raw
  } else {
    std::env::current_dir().map_or_else(|_| raw.clone(), |cwd| cwd.join(&raw))
  }
}

/// What `check.run` tells a script about its run.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunFacts {
  pub check_id: Option<Uuid>,
  pub attempt: u16,
  pub trial: bool,
}

/// What a run adds beyond the check itself: what to keep, its baselines,
/// someone watching, the trace context its requests carry.
pub struct Extras<'a> {
  pub run: RunFacts,
  pub capture: CaptureDirective,
  /// The job's baselines, already in place.
  pub visual: Option<&'a crate::exec::visual::Prepared>,
  /// Receives the steps as they run, for someone watching a test.
  pub live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  pub trace: Option<&'a TraceContext>,
  /// The project files the check names, decrypted for this job.
  pub files: &'a [JobFile],
}

/// Why a check cannot run as it is set up here, before anything starts.
fn unrunnable(config: &BrowserConfig, ctx: &Context, files: &[JobFile]) -> Option<Outcome> {
  if config.context.proxy.is_some() && ctx.egress.is_some() {
    return Some(Outcome::error(
      0,
      "this location sends browser traffic through its own proxy (a sandbox, a tunnel or an egress proxy), so the \
       check's proxy cannot apply; run it from a location whose runners start browsers directly"
        .to_owned(),
    ));
  }
  let has = |kind: BrowserFileKind| files.iter().any(|file| file.kind == kind);
  if (config.context.storage_state.is_some() && !has(BrowserFileKind::StorageState))
    || (config.context.har.is_some() && !has(BrowserFileKind::Har))
  {
    return Some(Outcome::platform_error(
      0,
      "The job came without the project files the check names".to_owned(),
    ));
  }
  None
}

/// What the child is started with beyond the definition.
fn launch_for<'a>(
  config: &BrowserConfig,
  ctx: &'a Context,
  secrets: &Secrets,
  secrets_dir: &Path,
  extras: &Extras<'a>,
) -> Launch<'a> {
  let trace = extras
    .trace
    .filter(|_| !config.trace_hosts.is_empty())
    .map(|trace| (trace, config.trace_hosts.as_slice()));
  let proxy = match &config.context.proxy {
    Some(proxy) => Some(check_proxy(proxy, secrets)),
    None => browser_proxy(ctx),
  };
  let tls_ca_path = config
    .tls
    .ca_bundle
    .as_ref()
    .map(|_| secrets_dir.join(TLS_CA_BUNDLE).to_string_lossy().into_owned());
  let tls_client_cert = config
    .tls
    .client_cert
    .as_ref()
    .zip(config.tls.client_key.as_ref())
    .and_then(|_| {
      let origins = client_cert_origins(config, secrets);
      if origins.is_empty() {
        tracing::warn!("browser check sets TLS client certificate without an https:// baseUrl or script origin");
        None
      } else {
        Some(ClientCertLaunch {
          origins,
          cert_path: secrets_dir.join(TLS_CLIENT_CERT).to_string_lossy().into_owned(),
          key_path: secrets_dir.join(TLS_CLIENT_KEY).to_string_lossy().into_owned(),
        })
      }
    });
  let bot_auth = ctx
    .bot_auth
    .as_ref()
    .filter(|cfg| {
      let ok = bot_auth_is_https(cfg);
      if !ok {
        tracing::debug!(
          signature_agent = %cfg.signature_agent,
          "skipping [webBotAuth] in browser ferridriver.toml because signatureAgent is not https://"
        );
      }
      ok
    })
    .map(|cfg| BotAuthLaunch {
      config: cfg,
      key_path: secrets_dir.join(WEB_BOT_AUTH_KEY).to_string_lossy().into_owned(),
    });
  Launch {
    visual: extras.visual,
    video: extras.capture.video != Keep::Never,
    screenshot: extras.capture.screenshot != Keep::Never,
    har: extras.capture.har != Keep::Never,
    extension: context_extension(
      &extras.run,
      trace,
      config.context.har.as_ref(),
      extras.capture.har != Keep::Never,
    ),
    storage_state: extras
      .files
      .iter()
      .find(|file| file.kind == BrowserFileKind::StorageState),
    proxy,
    tls_ca_path,
    tls_client_cert,
    bot_auth,
  }
}

#[expect(
  clippy::too_many_lines,
  reason = "browser check execution coordinates setup, run, artifacts, and teardown sequentially"
)]
pub async fn run(
  config: &BrowserConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  extras: Extras<'_>,
) -> Outcome {
  if let Some(outcome) = unrunnable(config, ctx, extras.files) {
    return outcome;
  }
  let secrets = redact_bot_auth(&redact_tls_secrets(secrets, &config.tls), ctx.bot_auth.as_ref());
  let secrets = &secrets;
  let secrets_path = secrets_dir(ctx, job);
  let _secrets_guard = SecretsDirGuard::new(secrets_path.clone());
  let launch = launch_for(config, ctx, secrets, &secrets_path, &extras);
  let Extras {
    capture, live, files, ..
  } = extras;
  let started = Instant::now();
  let dir = job_dir(ctx, job);
  let settings = match config_toml(config, timeout, secrets, &launch) {
    Ok(toml_text) => toml_text,
    Err(error) => {
      return Outcome::platform_error(
        elapsed_ms(started),
        secrets.redact(&format!("Could not render ferridriver.toml: {error}")),
      );
    },
  };
  let job_files = match prepare(
    ctx,
    job,
    &secrets_path,
    config,
    secrets,
    &settings,
    &launch.extension,
    files,
  )
  .await
  {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(elapsed_ms(started), format!("Could not prepare the run: {error}")),
  };
  // Each browser runs the script in turn, each within the check's timeout.
  let browsers = u32::try_from(config.targets().len()).unwrap_or(1);
  let limit = (timeout * browsers + STARTUP_GRACE).saturating_sub(started.elapsed());

  let (streamed, log, duration) = if config.style != ScriptStyle::Bdd
    && let Some(worker_result) =
      try_worker_run_test(ctx, &dir, config, secrets, &job_files, live.clone(), limit, started).await
  {
    match worker_result {
      Ok((streamed, log)) => {
        let duration = elapsed_ms(started);
        if streamed.finished.is_empty() && streamed.errors.is_empty() {
          let mut outcome = if streamed.listing.tests.is_empty() {
            nothing_listed(config.style, duration)
          } else {
            Outcome::platform_error(
              duration,
              format!("ferridriver reported no results\n{}", first_lines(&log, 20)),
            )
          };
          outcome.detail.log = Some(log);
          return outcome;
        }
        (streamed, log, duration)
      },
      Err(outcome) => return *outcome,
    }
  } else {
    match run_cold_test(ctx, &dir, config, secrets, &job_files, live, limit, started).await {
      Ok(parts) => parts,
      Err(outcome) => return *outcome,
    }
  };

  let collected = collect(&streamed.listing, &streamed.finished);
  let tests: Vec<TestOutcome> = collected.iter().map(|test| test.outcome.clone()).collect();
  let (status, error) = judge(&tests, &streamed.errors);
  let mut outcome = Outcome {
    status,
    duration_ms: duration,
    error,
    cause: (status == RunStatus::Error).then_some(ErrorCause::Check),
    detail: RunDetail {
      tests,
      log: Some(log),
      ..RunDetail::default()
    },
    files: Vec::new(),
    results: None,
  };
  assemble(
    &mut outcome,
    &collected,
    config.style,
    capture,
    secrets,
    job_files.private(),
  )
  .await;
  if outcome.status == RunStatus::Passed
    && let Some(breach) = over_budget(&config.metric_budgets, &outcome.detail.metrics)
  {
    outcome.status = RunStatus::Failed;
    outcome.error = Some(breach);
  }
  outcome.results = Some(UnitResults {
    tests: streamed.listing.tests,
    finished: streamed.finished,
  });
  outcome
}

/// The outcome of a run that ended without results to judge: ferridriver
/// stopped by the machine, or nothing reported at all.
fn without_results(
  finished: &Finished,
  streamed: &Streamed,
  style: ScriptStyle,
  duration: u32,
  log: &str,
) -> Option<Outcome> {
  // Interrupted, a browser that would not launch, or killed: the machine's
  // fault, whatever the tests reported before it happened.
  if matches!(finished.code, None | Some(exit::INTERRUPTED | exit::INFRASTRUCTURE)) {
    let code = finished
      .code
      .map_or_else(|| "a signal".to_owned(), |code| format!("exit status {code}"));
    let mut outcome = Outcome::platform_error(
      duration,
      format!("ferridriver was ended by {code}\n{}", first_lines(log, 20)),
    );
    outcome.detail.log = Some(log.to_owned());
    return Some(outcome);
  }
  if streamed.finished.is_empty() && streamed.errors.is_empty() {
    if finished.success && streamed.listing.tests.is_empty() {
      let mut outcome = nothing_listed(style, duration);
      outcome.detail.log = Some(log.to_owned());
      return Some(outcome);
    }
    // A clean exit that ran nothing despite discovering tests is
    // ferridriver's fault; a failed one is most often a script that throws
    // as it loads.
    let (cause, reason) = if finished.success {
      (ErrorCause::Platform, "ferridriver reported no results")
    } else {
      (ErrorCause::Check, "The script could not run")
    };
    let mut outcome = Outcome::error_from(cause, duration, format!("{reason}\n{}", first_lines(log, 20)));
    outcome.detail.log = Some(log.to_owned());
    return Some(outcome);
  }
  None
}

/// A listing with no tests: a test file or feature that declares none is
/// the check's fault, and a plain script, always one test, listed as none
/// means a ferridriver from before plain scripts.
fn nothing_listed(style: ScriptStyle, duration_ms: u32) -> Outcome {
  match style {
    ScriptStyle::Test => Outcome::error(
      duration_ms,
      "the script defines no tests: a test file declares them with test(), and a script of steps alone runs as a \
       plain script (style script)"
        .to_owned(),
    ),
    ScriptStyle::Script => Outcome::platform_error(
      duration_ms,
      "ferridriver listed nothing to run for the plain script, so it predates plain scripts".to_owned(),
    ),
    ScriptStyle::Bdd => Outcome::error(
      duration_ms,
      "the feature defines no scenarios: write a Feature with at least one Scenario".to_owned(),
    ),
  }
}

/// `ferridriver test` (or `ferridriver bdd` for Gherkin features) over the
/// check's script, writing its stream to `stream`.
fn test_command(ctx: &Context, dir: &Path, secrets: &Secrets, stream: &Path, style: ScriptStyle) -> Ferridriver {
  let subcommand = match style {
    ScriptStyle::Bdd => "bdd",
    ScriptStyle::Test | ScriptStyle::Script => "test",
  };
  let mut command = command(ctx, dir, secrets);
  command
    .args([subcommand, "--no-inherit", "-c", FERRIDRIVER_CONFIG, "--reporter"])
    .arg(format!("stream={}", stream.display()))
    .arg("--headless");
  command
}

/// Reconstructs the [`Listing`] from a `run-started` event's `preamble.suite`
/// tree (stream schema 4+), avoiding a separate `ferridriver test --list`
/// process on every check run.
fn listing_from_preamble(event: &serde_json::Value) -> Listing {
  fn walk(suite: &serde_json::Value, out: &mut Vec<ListedTest>) {
    if let Some(tests) = suite["tests"].as_array() {
      for case in tests {
        let Some(stable_id) = case["id"].as_str() else { continue };
        let location = &case["location"];
        let file = location["file"].as_str().unwrap_or_default().to_owned();
        let line = location["line"]
          .as_u64()
          .and_then(|n| u32::try_from(n).ok())
          .filter(|&n| n > 0);
        let column = location["column"]
          .as_u64()
          .and_then(|n| u32::try_from(n).ok())
          .filter(|&n| n > 0);
        // Playwright's TestCase.titlePath() starts with ["", projectName, file, ...].
        // ListedTest.title_path starts at [file, ...describes, title].
        let mut title_path: Vec<String> = case["titlePath"]
          .as_array()
          .into_iter()
          .flatten()
          .skip(2)
          .filter_map(|v| v.as_str().map(str::to_owned))
          .collect();
        if let Some(first) = title_path.first_mut() {
          if !file.is_empty() {
            first.clone_from(&file);
          }
        } else if let Some(title) = case["title"].as_str() {
          if !file.is_empty() {
            title_path.push(file.clone());
          }
          title_path.push(title.to_owned());
        }
        let tags = case["tags"]
          .as_array()
          .into_iter()
          .flatten()
          .filter_map(|v| v.as_str().map(str::to_owned))
          .collect();
        let annotations = case["annotations"].as_array().cloned().unwrap_or_default();
        let retries = case["retries"]
          .as_u64()
          .and_then(|n| u32::try_from(n).ok())
          .unwrap_or(0);
        let timeout = case["timeout"].as_u64().unwrap_or(0);
        let repeat_each_index = case["repeatEachIndex"]
          .as_u64()
          .and_then(|n| u32::try_from(n).ok())
          .unwrap_or(0);
        let project = case["projectName"].as_str().unwrap_or_default().to_owned();
        out.push(ListedTest {
          stable_id: stable_id.to_owned(),
          project,
          file,
          line,
          column,
          title_path,
          tags,
          annotations,
          retries,
          timeout,
          group_key: None,
          repeat_each_index,
        });
      }
    }
    if let Some(children) = suite["suites"].as_array() {
      for child in children {
        let start = out.len();
        walk(child, out);
        if child["type"].as_str() == Some("project") {
          out[start..]
            .sort_by(|a, b| (&a.file, a.line, a.repeat_each_index).cmp(&(&b.file, b.line, b.repeat_each_index)));
        }
      }
    }
  }
  let mut tests = Vec::new();
  if let Some(suite) = event.get("preamble").and_then(|p| p.get("suite")) {
    walk(suite, &mut tests);
  }
  Listing {
    schema: 1,
    tests,
    errors: Vec::new(),
  }
}

/// What the stream said by the time ferridriver exited.
#[derive(Default)]
struct Streamed {
  /// Every test discovered by the run, parsed from `run-started`'s preamble.
  listing: Listing,
  /// Every `test-finished` event, matched and redacted.
  finished: Vec<ForwardedEvent>,
  /// Errors that belong to no test: a config failure, a global setup that
  /// threw.
  errors: Vec<String>,
}

/// Attempts to execute a browser test via the warm `ProcessWorkerPool`.
/// Returns `None` when the worker pool is disabled, unsupported, sandboxed, or
/// fails with a fallback-eligible transport error so the caller falls back
/// transparently to cold `ferridriver test` CLI execution.
#[expect(
  clippy::too_many_arguments,
  reason = "browser run helper forwards the distinct job and sandbox parameters directly"
)]
async fn try_worker_run_test(
  ctx: &Context,
  dir: &Path,
  config: &BrowserConfig,
  secrets: &Secrets,
  files: &JobFiles,
  live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  limit: Duration,
  started: Instant,
) -> Option<Result<(Streamed, String), Box<Outcome>>> {
  let worker = acquire_warm_worker(ctx).await?;
  let (env, secret_vars) = worker_env_and_secrets(secrets);
  let args = crate::worker::JobRunTestArgs {
    work_dir: dir.to_path_buf(),
    config_path: dir.join(FERRIDRIVER_CONFIG),
    source_digest: Some(ferricheck_core::suite::sha256_hex(config.script.as_bytes())),
    test_list: None,
    env,
    secrets: secret_vars,
    navigation_policy: None,
    timeout_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
  };
  let (event_tx, mut event_rx) = tokio::sync::mpsc::channel::<crate::worker::WorkerEvent>(256);
  let event_files = files.clone();
  let event_secrets = secrets.clone();
  let collector = tokio::spawn(async move {
    let mut events = Events::new(&[], event_secrets.clone());
    let mut steps = live::Steps::default();
    let mut streamed = Streamed::default();
    let has_live = live.is_some();
    while let Some(event) = event_rx.recv().await {
      if let crate::worker::WorkerEventPayload::Reporter { data } = event.payload
        && let Ok(line) = serde_json::to_vec(&data)
        && apply_stream_line(
          &line,
          &event_files,
          &mut events,
          &event_secrets,
          &mut steps,
          has_live,
          &mut streamed,
        )
        .await
        && let Some(sender) = &live
      {
        sender.send_replace(steps.shown().to_vec());
      }
    }
    streamed
  });

  let call_result = worker
    .run_test(
      &args,
      Arc::new(secrets.clone()),
      Some(event_tx),
      limit,
      worker_stop_token(),
    )
    .await;
  let streamed = collector.await.unwrap_or_default();

  match call_result {
    Ok(value) => {
      let log = value
        .get("log")
        .and_then(serde_json::Value::as_str)
        .map_or_default(|text| secrets.redact(text));
      Some(Ok((streamed, log)))
    },
    Err(err) if worker_error_should_fallback(&err) => {
      tracing::debug!(error = %err, "warm worker run_test failed; falling back to cold CLI");
      None
    },
    Err(err) => Some(Err(Box::new(worker_error_outcome(err, elapsed_ms(started), secrets)))),
  }
}

#[expect(
  clippy::too_many_arguments,
  reason = "browser run helper forwards the distinct job and sandbox parameters directly"
)]
async fn run_cold_test(
  ctx: &Context,
  dir: &Path,
  config: &BrowserConfig,
  secrets: &Secrets,
  job_files: &JobFiles,
  live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  limit: Duration,
  started: Instant,
) -> Result<(Streamed, String, u32), Box<Outcome>> {
  let stream_file = dir.join(STREAM);
  let command = test_command(ctx, dir, secrets, &stream_file, config.style);
  let (done, finished) = tokio::sync::watch::channel(false);
  let events = Events::new(&[], secrets.clone());
  let follower = tokio::spawn(follow(
    stream_file,
    job_files.clone(),
    events,
    secrets.clone(),
    live,
    finished,
  ));
  let ended = run_child(command, limit, MAX_LOG).await;
  let _ = done.send(true);
  let streamed = follower.await.unwrap_or_default();
  let finished = ended.map_err(|(cause, error)| Box::new(Outcome::error_from(cause, elapsed_ms(started), error)))?;
  let duration = elapsed_ms(started);
  let log = secrets.redact(&format!("{}{}", finished.stdout, finished.stderr));
  if let Some(outcome) = without_results(&finished, &streamed, config.style, duration, &log) {
    return Err(Box::new(outcome));
  }
  Ok((streamed, log, duration))
}

async fn apply_stream_line(
  line: &[u8],
  files: &JobFiles,
  events: &mut Events,
  secrets: &Secrets,
  steps: &mut live::Steps,
  has_live: bool,
  streamed: &mut Streamed,
) -> bool {
  let Some(event) = events.take(line) else {
    return false;
  };
  match stream::kind(&event.event) {
    "run-started" if streamed.listing.tests.is_empty() => {
      let listing = listing_from_preamble(&event.event);
      if !listing.tests.is_empty() {
        let unit_tests: Vec<UnitTest> = listing.tests.iter().map(UnitTest::from).collect();
        events.load_tests(&unit_tests);
        streamed.listing = listing;
      }
      false
    },
    "test-finished" => {
      let mut event = event;
      let key = streamed.finished.len().to_string();
      files
        .take_attachments(&key, &mut event.event["outcome"], &[RECORDED_HAR])
        .await;
      streamed.finished.push(event);
      false
    },
    "run-error" => {
      streamed.errors.push(
        event.event["error"]["message"]
          .as_str()
          .unwrap_or("ferridriver reported an error")
          .to_owned(),
      );
      false
    },
    "step-started" | "step-finished" if has_live => steps.apply(&event.event, secrets),
    _ => false,
  }
}

/// Follows the run's stream until ferridriver is `done`, keeping each
/// finished test and passing its steps to anyone watching.
async fn follow(
  path: PathBuf,
  files: JobFiles,
  mut events: Events,
  secrets: Secrets,
  live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  mut done: tokio::sync::watch::Receiver<bool>,
) -> Streamed {
  let mut tail = Tail::new(path, files.clone());
  let mut steps = live::Steps::default();
  let mut streamed = Streamed::default();
  let has_live = live.is_some();
  loop {
    // Read after noting whether the child is done, so the last read after
    // it exits takes everything it wrote.
    let finished = *done.borrow();
    let mut changed = false;
    loop {
      for line in tail.lines(finished).await {
        changed |= apply_stream_line(
          &line,
          &files,
          &mut events,
          &secrets,
          &mut steps,
          has_live,
          &mut streamed,
        )
        .await;
      }
      if !finished || !tail.has_more() {
        break;
      }
    }
    if changed && let Some(sender) = &live {
      sender.send_replace(steps.shown().to_vec());
    }
    if finished {
      return streamed;
    }
    tokio::select! {
      () = tokio::time::sleep(FOLLOW_EVERY) => {},
      _ = done.changed() => {},
    }
  }
}

/// The run's status and error, from the tests and the errors that belong
/// to none of them.
fn judge(tests: &[TestOutcome], errors: &[String]) -> (RunStatus, Option<String>) {
  let failure = tests.iter().find(|t| t.status != "passed" && t.status != "skipped");
  match (tests.is_empty(), failure, errors.first()) {
    (_, _, Some(top)) => (RunStatus::Error, Some(top.clone())),
    (true, _, None) => (RunStatus::Error, Some("the script defines no tests".to_owned())),
    (false, Some(test), None) => (
      RunStatus::Failed,
      Some(format!("{}: {}", test.title, test.error.as_deref().unwrap_or("failed"))),
    ),
    (false, None, None) => (RunStatus::Passed, None),
  }
}

pub(crate) async fn allowed_target(url: &str, ctx: &Context) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
  let host = parsed
    .host_str()
    .ok_or("URL has no host")?
    .trim_matches(['[', ']'])
    .to_owned();
  let port = parsed.port_or_known_default().unwrap_or(443);
  let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
    .await
    .map_err(|e| format!("DNS lookup failed for {host}: {e}"))?
    .collect();
  if addresses.iter().any(|addr| ctx.policy.allows(addr.ip())) {
    Ok(())
  } else {
    Err(format!("{host} resolves only to addresses this runner may not reach"))
  }
}

fn tail(text: &str, max: usize) -> String {
  if text.len() <= max {
    return text.to_owned();
  }
  let mut start = text.len() - max;
  while !text.is_char_boundary(start) {
    start += 1;
  }
  format!("…{}", &text[start..])
}

pub(crate) fn first_lines(text: &str, lines: usize) -> String {
  text
    .lines()
    .filter(|line| !line.trim().is_empty())
    .take(lines)
    .collect::<Vec<_>>()
    .join("\n")
}

#[cfg(test)]
mod tests {
  use super::config::host_pattern;
  use super::*;
  use crate::exec::Owner;
  use ferricheck_core::BrowserName;
  use ferricheck_core::check_api::ScriptMetric;
  use serde_json::json;

  #[tokio::test]
  async fn blames_the_runner_for_ferridriver_it_cannot_start_and_the_check_for_its_time() {
    let here = std::env::temp_dir();
    let missing = Ferridriver::new("/nonexistent/ferridriver", &here);
    let Err((cause, _)) = run_child(missing, Duration::from_secs(5), MAX_LOG).await else {
      panic!("a missing binary cannot run");
    };
    assert_eq!(cause, ErrorCause::Platform);

    let mut slow = Ferridriver::new("sleep", &here);
    slow.arg("5");
    let Err((cause, message)) = run_child(slow, Duration::from_millis(100), MAX_LOG).await else {
      panic!("it outlives its limit");
    };
    assert_eq!(cause, ErrorCause::Check, "{message}");
  }

  #[test]
  fn judges_a_script_without_tests_as_the_checks_error() {
    assert_eq!(
      judge(&[], &[]),
      (RunStatus::Error, Some("the script defines no tests".to_owned()))
    );
  }

  #[test]
  fn reads_finished_tests_from_the_stream() {
    let listing: Listing = serde_json::from_value(serde_json::json!({
      "schema": 1,
      "tests": [
        { "stableId": "a-1", "file": "check.test.ts", "titlePath": ["check.test.ts", "home loads"] },
        { "stableId": "a-2", "file": "check.test.ts", "titlePath": ["check.test.ts", "checkout", "pays"] },
      ],
    }))
    .unwrap();
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "T".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }]);
    let tests: Vec<UnitTest> = listing.tests.iter().map(UnitTest::from).collect();
    let mut events = Events::new(&tests, secrets);
    let lines = [
      serde_json::json!({ "kind": "test-finished", "outcome": {
        "test_id": { "file": "check.test.ts", "suite": "check.test.ts", "name": "home loads", "root_path": "check.test.ts" },
        "status": "passed", "duration_ms": 120, "attempt": 1, "max_attempts": 1, "stdout": "hello s3cr3t-value\n",
        "start_time_ms": 1_792_688_855_023_i64,
        "attachments": [{ "name": "trace", "content_type": "application/zip", "path": "/out/a.trace.zip" }] } }),
      serde_json::json!({ "kind": "test-finished", "outcome": {
        "test_id": { "file": "check.test.ts", "suite": "check.test.ts::checkout", "name": "pays", "root_path": "check.test.ts" },
        "status": "failed", "duration_ms": 900, "attempt": 1, "max_attempts": 1, "error": { "message": "boom" } } }),
    ];
    let finished: Vec<ForwardedEvent> = lines
      .iter()
      .filter_map(|line| events.take(line.to_string().as_bytes()))
      .collect();
    let tests = collect(&listing, &finished);
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0].outcome.title, "home loads");
    assert_eq!(tests[1].outcome.title, "checkout › pays");
    assert_eq!(finished[1].stable_id.as_deref(), Some("a-2"));
    assert_eq!(tests[1].outcome.error.as_deref(), Some("boom"));
    assert_eq!(tests[0].stdout, vec!["hello <secret>T</secret>"]);
    assert_eq!(
      tests[0].attachment("trace").map(|trace| trace.path.as_path()),
      Some(Path::new("/out/a.trace.zip"))
    );
    assert_eq!(
      tests[0].owner(tests[0].attachment("trace")),
      Owner {
        event: 0,
        attachment: Some(0)
      }
    );
    assert!(tests[0].started_at.is_some());
  }

  fn video(video: bool) -> Launch<'static> {
    Launch {
      video,
      ..Launch::default()
    }
  }

  #[test]
  fn screenshots_compare_against_the_jobs_baselines_with_the_checks_options() {
    let secrets = Secrets::default();
    let mut config = browser(&json!({}));
    config.visual = ferricheck_core::visual::VisualOptions {
      policy: ferricheck_core::visual::VisualPolicy::Record,
      mask: vec![".clock".into()],
      threshold: Some(0.3),
      max_diff_pixel_ratio: Some(0.02),
      max_diff_pixels: None,
    };
    let prepared = crate::exec::visual::Prepared {
      base: PathBuf::from("/work/job/baselines"),
      platform: "linux-x64".into(),
      managed: true,
      update: Some(ferricheck_core::visual::SnapshotUpdate::Changed),
      masks: std::collections::BTreeMap::new(),
    };
    let launch = Launch {
      visual: Some(&prepared),
      ..Launch::default()
    };
    let settings = config_json(&config, Duration::from_secs(30), &secrets, &launch);
    let screenshot = &settings["test"]["expect"]["toHaveScreenshot"];
    assert_eq!(
      screenshot["pathTemplate"],
      "/work/job/baselines/{testFilePath}/{arg}{-projectName}{ext}"
    );
    assert_eq!(screenshot["mask"], json!([".clock"]));
    assert_eq!(screenshot["threshold"], 0.3);
    assert_eq!(screenshot["maxDiffPixelRatio"], 0.02);
    assert!(screenshot.get("maxDiffPixels").is_none());
    assert_eq!(settings["test"]["updateSnapshots"], "changed");
    let plain = config_json(&browser(&json!({})), Duration::from_secs(30), &secrets, &video(false));
    assert!(plain["test"].get("expect").is_none());
    assert!(plain["test"].get("updateSnapshots").is_none());
  }

  #[test]
  fn trace_hosts_match_their_urls_and_nothing_else() {
    let matches = |host: &str, url: &str| regex::Regex::new(&host_pattern(host)).unwrap().is_match(url);
    assert!(matches("api.example.com", "https://api.example.com/v1/cart"));
    assert!(matches("api.example.com", "http://api.example.com:8443/"));
    assert!(!matches("api.example.com", "https://api.example.com.evil.test/"));
    assert!(!matches(
      "api.example.com",
      "https://cdn.example.net/?u=https://api.example.com/"
    ));
    assert!(matches("*.example.com", "https://shop.eu.example.com/"));
    assert!(!matches("*.example.com", "https://example.com/"));
  }

  #[test]
  fn a_trace_loads_the_extension_and_a_proxy_reaches_the_context() {
    let secrets = Secrets::default();
    let config = browser(&json!({}));
    let launch = Launch {
      video: false,
      extension: String::new(),
      proxy: Some(json!({ "server": "http://proxy.internal:3128" })),
      ..Launch::default()
    };
    let settings = config_json(&config, Duration::from_secs(30), &secrets, &launch);
    assert_eq!(settings["extensions"]["paths"], json!(["./ferricheck-context.ts"]));
    assert_eq!(
      settings["test"]["browser"]["use"]["proxy"]["server"],
      "http://proxy.internal:3128"
    );
    let trace = TraceContext {
      trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
      span_id: "00f067aa0ba902b7".into(),
      state: None,
    };
    let source = context_extension(
      &RunFacts::default(),
      Some((&trace, &["api.example.com".to_owned()])),
      None,
      false,
    );
    assert!(
      source.contains("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
      "{source}"
    );
    assert!(source.contains("auto: true"));
    assert!(!source.contains("routeFromHAR"));
  }

  #[test]
  fn a_metric_outside_its_budget_or_missing_fails_the_run() {
    let metric = |name: &str, value: f64| ScriptMetric {
      name: name.into(),
      value,
      unit: Some("ms".into()),
      test: None,
    };
    let budgets: Vec<ferricheck_core::MetricBudget> = serde_json::from_value(json!([
      { "name": "checkout", "max": 1000 },
      { "name": "results", "min": 1 },
    ]))
    .unwrap();
    assert_eq!(
      over_budget(&budgets, &[metric("checkout", 800.0), metric("results", 3.0)]),
      None
    );
    assert_eq!(
      over_budget(&budgets, &[metric("checkout", 1200.0), metric("results", 0.0)]).as_deref(),
      Some(
        "check.metric(\"checkout\") was 1200 ms, over its budget of 1000 ms; \
         check.metric(\"results\") was 0 ms, under its budget of 1 ms"
      )
    );
    assert_eq!(
      over_budget(&budgets[..1], &[]).as_deref(),
      Some("check.metric(\"checkout\") was not recorded, and a budget names it")
    );
  }

  #[test]
  fn every_run_loads_the_check_api_over_its_own_facts() {
    let run = RunFacts {
      check_id: Some(Uuid::nil()),
      attempt: 2,
      trial: true,
    };
    let source = context_extension(&run, None, None, false);
    assert!(
      source.starts_with(
        r#"const ferricheckRun = {"attempt":2,"checkId":"00000000-0000-0000-0000-000000000000","trial":true};"#
      ),
      "{source}"
    );
    assert!(source.contains("globalThis.check = Object.freeze("));
    assert!(!source.contains("ferricheckTrace"));
    assert!(!source.contains("ferricheckHar"));
  }

  #[test]
  fn archives_are_replayed_before_the_recorder_sees_a_request() {
    let replay = ferricheck_core::browser::HarReplay {
      archive: "checkout.har".into(),
      not_found: ferricheck_core::browser::HarNotFound::Fallback,
      url: Some("**/api/'quoted'/**".into()),
    };
    let source = context_extension(&RunFacts::default(), None, Some(&replay), true);
    let record = source.find("update: true").unwrap();
    let answer = source.find("'./replay.har'").unwrap();
    assert!(
      record < answer,
      "the archive's route is added last, so it is tried first: {source}"
    );
    assert!(
      source.contains(r#"{"notFound":"fallback","url":"**/api/'quoted'/**"}"#),
      "{source}"
    );
    assert!(source.contains("testInfo.outputPath('network.har')"));
    let only = context_extension(&RunFacts::default(), None, Some(&replay), false);
    assert!(!only.contains("update: true"));
  }

  #[test]
  fn several_browsers_run_as_projects_sharing_the_context_and_its_proxy() {
    let secrets = Secrets::default();
    let mut config = browser(&json!({ "locale": "de-DE" }));
    config.browsers = vec![BrowserName::Chromium, BrowserName::Firefox, BrowserName::Webkit];
    let launch = Launch {
      proxy: Some(json!({ "server": "http://127.0.0.1:1" })),
      ..Launch::default()
    };
    let settings = config_json(&config, Duration::from_secs(30), &secrets, &launch);
    let test = &settings["test"];
    assert!(test["browser"].get("browser").is_none(), "each project names its own");
    assert_eq!(
      test["browser"]["use"]["locale"], "de-DE",
      "every project shares the context"
    );
    assert_eq!(test["browser"]["use"]["proxy"]["server"], "http://127.0.0.1:1");
    let projects = test["projects"].as_array().unwrap();
    let names: Vec<&str> = projects.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["chromium", "firefox", "webkit"]);
    assert_eq!(projects[1]["browser"]["browser"], "firefox");
    assert!(
      projects.iter().all(|project| project["browser"]["headless"] == true),
      "a project browser block without headless runs headed"
    );
  }

  #[test]
  fn the_page_may_do_what_the_check_grants_and_starts_from_its_state() {
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "BOT".into(),
      value: "AcmeBot/2.0".into(),
      secret: false,
    }]);
    let config = browser(&json!({
      "permissions": ["notifications", "clipboard-read"],
      "geolocation": { "latitude": 52.52, "longitude": 13.4 },
      "reducedMotion": "reduce",
      "offline": true,
      "userAgent": "{{BOT}}",
    }));
    let state = JobFile {
      kind: BrowserFileKind::StorageState,
      name: "signed-in".into(),
      content: r#"{"cookies":[],"origins":[]}"#.into(),
    };
    let launch = Launch {
      storage_state: Some(&state),
      screenshot: true,
      ..Launch::default()
    };
    let settings = config_json(&config, Duration::from_secs(30), &secrets, &launch);
    let options = &settings["test"]["browser"]["use"];
    assert_eq!(
      options["permissions"],
      json!(["notifications", "clipboard-read", "geolocation"])
    );
    assert_eq!(options["reducedMotion"], "reduce");
    assert_eq!(options["offline"], true);
    assert_eq!(options["userAgent"], "AcmeBot/2.0");
    assert_eq!(options["storageState"], "./storage-state.json");
    assert_eq!(settings["test"]["screenshot"], "on");
    let plain = config_json(&browser(&json!({})), Duration::from_secs(30), &secrets, &video(false));
    assert_eq!(plain["test"]["screenshot"], "off");
  }

  #[test]
  fn a_checks_proxy_fills_in_its_secrets() {
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "PROXY_PASSWORD".into(),
      value: "hunter2-long".into(),
      secret: true,
    }]);
    let proxy = ferricheck_core::browser::Proxy {
      server: "http://proxy.example.com:3128".into(),
      bypass: Some("localhost".into()),
      username: Some("acme".into()),
      password: Some("{{PROXY_PASSWORD}}".into()),
    };
    assert_eq!(
      check_proxy(&proxy, &secrets),
      json!({ "server": "http://proxy.example.com:3128", "bypass": "localhost", "username": "acme",
              "password": "hunter2-long" })
    );
  }

  fn browser(context: &serde_json::Value) -> BrowserConfig {
    serde_json::from_value(json!({ "script": "x", "context": context })).unwrap()
  }

  #[test]
  fn video_is_recorded_only_when_it_may_be_kept() {
    let secrets = Secrets::default();
    let config = browser(&json!({}));
    let with = config_json(&config, Duration::from_secs(30), &secrets, &video(true));
    let without = config_json(&config, Duration::from_secs(30), &secrets, &video(false));
    assert_eq!(with["test"]["video"]["mode"], "on");
    assert_eq!(
      (
        with["test"]["video"]["width"].as_u64(),
        with["test"]["video"]["height"].as_u64()
      ),
      (Some(1280), Some(720))
    );
    assert!(without["test"].get("video").is_none());
    let sized = browser(&json!({ "viewport": { "width": 800, "height": 600 } }));
    let sized = config_json(&sized, Duration::from_secs(30), &secrets, &video(true));
    assert_eq!(
      (
        sized["test"]["video"]["width"].as_u64(),
        sized["test"]["video"]["height"].as_u64()
      ),
      (Some(800), Some(600)),
      "a video the page's own size has no padding"
    );
    assert_eq!(with["test"]["trace"], "on");
    assert!(with["test"]["browser"].get("use").is_none());
  }

  #[test]
  fn the_browser_context_becomes_use_options() {
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "BASIC_PASSWORD".into(),
      value: "hunter2-long".into(),
      secret: true,
    }]);
    let config = browser(&json!({
      "device": "iPhone 15",
      "locale": "en-GB",
      "timezone": "Europe/Berlin",
      "geolocation": { "latitude": 52.52, "longitude": 13.4 },
      "colorScheme": "dark",
      "baseUrl": "https://staging.example.com",
      "extraHeaders": [{ "name": "X-Synthetic", "value": "ferricheck \"quoted\"" }],
      "httpCredentials": { "username": "salama", "password": "{{BASIC_PASSWORD}}" },
    }));
    let options = &config_json(&config, Duration::from_secs(30), &secrets, &video(false))["test"]["browser"]["use"];
    assert_eq!(options["device"], "iPhone 15");
    assert_eq!(options["timezoneId"], "Europe/Berlin");
    assert_eq!(options["permissions"], json!(["geolocation"]));
    assert_eq!(options["colorScheme"], "dark");
    assert_eq!(options["baseURL"], "https://staging.example.com");
    assert_eq!(options["extraHttpHeaders"]["X-Synthetic"], "ferricheck \"quoted\"");
    assert_eq!(options["httpCredentials"]["password"], "hunter2-long");
  }

  #[test]
  fn throttling_becomes_network_conditions_in_bytes() {
    let secrets = Secrets::default();
    let preset = browser(&json!({ "network": { "preset": "slow-4g" }, "cpuSlowdown": 4 }));
    let options = &config_json(&preset, Duration::from_secs(30), &secrets, &video(false))["test"]["browser"]["use"];
    assert_eq!(options["networkConditions"], "slow-4g");
    assert_eq!(options["cpuThrottling"], 4);
    let custom = browser(&json!({ "network": { "latencyMs": 300, "downloadKbps": 1600 } }));
    let options = &config_json(&custom, Duration::from_secs(30), &secrets, &video(false))["test"]["browser"]["use"];
    assert_eq!(
      options["networkConditions"],
      json!({ "latency": 300, "downloadThroughput": 200_000, "uploadThroughput": null })
    );
  }

  #[test]
  fn tails_on_char_boundaries() {
    assert_eq!(tail("héllo", 3), "…llo");
    assert_eq!(tail("abc", 10), "abc");
  }

  #[test]
  fn reconstructs_listing_from_stream_preamble() {
    let run_started = json!({
      "kind": "run-started",
      "total_tests": 2,
      "num_workers": 1,
      "preamble": {
        "suite": {
          "title": "",
          "type": "root",
          "suites": [
            {
              "title": "chromium",
              "type": "project",
              "suites": [
                {
                  "title": "check.test.ts",
                  "type": "file",
                  "tests": [
                    {
                      "id": "id-home",
                      "title": "home loads",
                      "titlePath": ["", "chromium", "check.test.ts", "home loads"],
                      "location": { "file": "check.test.ts", "line": 3, "column": 1 },
                      "tags": ["@smoke"],
                      "annotations": [],
                      "retries": 0,
                      "timeout": 30000,
                      "repeatEachIndex": 0,
                      "projectName": "chromium"
                    }
                  ],
                  "suites": [
                    {
                      "title": "checkout",
                      "type": "describe",
                      "tests": [
                        {
                          "id": "id-pay",
                          "title": "pays",
                          "titlePath": ["", "chromium", "check.test.ts", "checkout", "pays"],
                          "location": { "file": "check.test.ts", "line": 10, "column": 3 },
                          "tags": [],
                          "annotations": [],
                          "retries": 1,
                          "timeout": 15000,
                          "repeatEachIndex": 0,
                          "projectName": "chromium"
                        }
                      ]
                    }
                  ]
                }
              ]
            }
          ]
        }
      }
    });
    let listing = listing_from_preamble(&run_started);
    assert_eq!(listing.tests.len(), 2);
    assert_eq!(listing.tests[0].stable_id, "id-home");
    assert_eq!(listing.tests[0].project, "chromium");
    assert_eq!(listing.tests[0].title_path, ["check.test.ts", "home loads"]);
    assert_eq!(listing.tests[0].line, Some(3));
    assert_eq!(listing.tests[0].tags, ["@smoke"]);
    assert_eq!(listing.tests[1].stable_id, "id-pay");
    assert_eq!(listing.tests[1].title_path, ["check.test.ts", "checkout", "pays"]);

    let unit_tests: Vec<UnitTest> = listing.tests.iter().map(UnitTest::from).collect();
    let mut events = Events::new(&[], Secrets::default());
    events.load_tests(&unit_tests);
    let started = json!({
      "kind": "test-started",
      "project": "chromium",
      "worker_id": 0,
      "test_id": { "file": "check.test.ts", "suite": "check.test.ts::checkout", "name": "pays", "root_path": "check.test.ts" }
    });
    let ev = events.take(started.to_string().as_bytes()).unwrap();
    assert_eq!(ev.stable_id.as_deref(), Some("id-pay"));
  }

  #[test]
  fn bdd_config_sets_features_and_omits_extensions_unless_trace_or_har() {
    let secrets = Secrets::default();
    let bdd: BrowserConfig = serde_json::from_value(json!({
      "style": "bdd",
      "script": "Feature: Home\n  Scenario: Loads\n    Given I navigate to \"https://example.com\"\n",
    }))
    .unwrap();
    let plain = config_json(&bdd, Duration::from_secs(30), &secrets, &Launch::default());
    assert_eq!(plain["test"]["features"], json!(["check.feature"]));
    assert!(plain["test"].get("testMatch").is_none());
    assert!(plain["test"].get("scriptMatch").is_none());
    assert!(
      plain.get("extensions").is_none(),
      "pure-Rust BDD path omits extensions when neither trace_hosts nor HAR is set"
    );

    let mut with_trace = bdd.clone();
    with_trace.trace_hosts = vec!["api.example.com".into()];
    let traced = config_json(&with_trace, Duration::from_secs(30), &secrets, &Launch::default());
    assert_eq!(traced["extensions"]["paths"], json!(["./ferricheck-context.ts"]));

    let mut with_har_replay = bdd.clone();
    with_har_replay.context.har = Some(ferricheck_core::browser::HarReplay {
      archive: "checkout.har".into(),
      not_found: ferricheck_core::browser::HarNotFound::Abort,
      url: None,
    });
    let replayed = config_json(&with_har_replay, Duration::from_secs(30), &secrets, &Launch::default());
    assert_eq!(replayed["extensions"]["paths"], json!(["./ferricheck-context.ts"]));

    let recorded = config_json(
      &bdd,
      Duration::from_secs(30),
      &secrets,
      &Launch {
        har: true,
        ..Launch::default()
      },
    );
    assert_eq!(recorded["extensions"]["paths"], json!(["./ferricheck-context.ts"]));
  }

  #[test]
  fn bdd_command_and_nothing_listed_handle_gherkin_features() {
    let ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
    let dir = std::env::temp_dir();
    let stream = dir.join(STREAM);
    let secrets = Secrets::default();

    let bdd_cmd = test_command(&ctx, &dir, &secrets, &stream, ScriptStyle::Bdd)
      .command()
      .unwrap();
    let bdd_args: Vec<String> = bdd_cmd
      .as_std()
      .get_args()
      .map(|a| a.to_string_lossy().into_owned())
      .collect();
    assert_eq!(bdd_args[0], "bdd");
    assert!(bdd_args.contains(&"--headless".to_owned()));

    let test_cmd = test_command(&ctx, &dir, &secrets, &stream, ScriptStyle::Test)
      .command()
      .unwrap();
    let test_args: Vec<String> = test_cmd
      .as_std()
      .get_args()
      .map(|a| a.to_string_lossy().into_owned())
      .collect();
    assert_eq!(test_args[0], "test");

    let empty = nothing_listed(ScriptStyle::Bdd, 42);
    assert_eq!(empty.status, RunStatus::Error);
    assert_eq!(empty.cause, Some(ErrorCause::Check));
    assert_eq!(
      empty.error.as_deref(),
      Some("the feature defines no scenarios: write a Feature with at least one Scenario")
    );
  }

  #[tokio::test]
  async fn prepare_renders_placeholders_for_bdd_only() {
    let mut ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
    ctx.work_dir = std::env::temp_dir().join(format!("ferricheck-bdd-prepare-{}", Uuid::now_v7()));
    let secrets = Secrets::new(vec![
      ferricheck_core::protocol::EnvVar {
        name: "BASE_URL".into(),
        value: "https://staging.example.com".into(),
        secret: false,
      },
      ferricheck_core::protocol::EnvVar {
        name: "APP_PASSWORD".into(),
        value: "s3cr3t-pass".into(),
        secret: true,
      },
    ]);
    let bdd_job = Uuid::now_v7();
    let bdd: BrowserConfig = serde_json::from_value(json!({
      "style": "bdd",
      "script": "Feature: Login\n  Scenario: Signs in\n    Given I navigate to \"{{BASE_URL}}/login\"\n    When I fill \"Password\" with \"{{APP_PASSWORD}}\"\n",
    }))
    .unwrap();
    let _bdd_files = prepare(
      &ctx,
      bdd_job,
      &secrets_dir(&ctx, bdd_job),
      &bdd,
      &secrets,
      "{}",
      "",
      &[],
    )
    .await
    .unwrap();
    let written = tokio::fs::read_to_string(job_dir(&ctx, bdd_job).join("check.feature"))
      .await
      .unwrap();
    assert!(written.contains("https://staging.example.com/login"), "{written}");
    assert!(written.contains("s3cr3t-pass"), "{written}");

    let ts_job = Uuid::now_v7();
    let ts: BrowserConfig = serde_json::from_value(json!({
      "style": "test",
      "script": "const x = '{{BASE_URL}}';",
    }))
    .unwrap();
    let _ts_files = prepare(&ctx, ts_job, &secrets_dir(&ctx, ts_job), &ts, &secrets, "{}", "", &[])
      .await
      .unwrap();
    let ts_written = tokio::fs::read_to_string(job_dir(&ctx, ts_job).join("check.test.ts"))
      .await
      .unwrap();
    assert_eq!(ts_written, "const x = '{{BASE_URL}}';");

    let _ = tokio::fs::remove_dir_all(&ctx.work_dir).await;
  }

  #[derive(Clone, Copy)]
  enum MockBrowserWorkerMode {
    Pass,
    Draining,
    UnknownVerb,
  }

  fn mock_browser_frames(
    cmd: &crate::worker::client::WorkerCommand,
    mode: MockBrowserWorkerMode,
  ) -> Vec<crate::worker::client::WorkerFrame> {
    use crate::worker::client::{
      WorkerError, WorkerErrorCode, WorkerEvent, WorkerEventPayload, WorkerFrame, WorkerResponse, WorkerVerb,
    };

    match (cmd.verb, mode) {
      (WorkerVerb::RunTest, MockBrowserWorkerMode::Pass) => vec![
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Reporter {
            data: json!({
              "kind": "run-started",
              "preamble": { "suite": { "type": "project", "tests": [{
                "id": "t1", "title": "loads home", "projectName": "chromium",
                "location": { "file": "check.test.ts", "line": 1, "column": 1 },
                "titlePath": ["", "chromium", "check.test.ts", "loads home"],
                "tags": [], "annotations": [], "retries": 0, "timeout": 30000, "repeatEachIndex": 0
              }] } }
            }),
          },
        }),
        WorkerFrame::Event(WorkerEvent {
          id: cmd.id,
          payload: WorkerEventPayload::Reporter {
            data: json!({
              "kind": "test-finished",
              "outcome": {
                "test_id": { "file": "check.test.ts", "suite": "check.test.ts", "name": "loads home", "root_path": "check.test.ts" },
                "status": "passed", "duration_ms": 42, "attempt": 1, "max_attempts": 1, "attachments": []
              }
            }),
          },
        }),
        WorkerFrame::Response(WorkerResponse {
          id: cmd.id,
          ok: true,
          result: Some(json!({ "log": "worker ok" })),
          error: None,
        }),
      ],
      (WorkerVerb::RunTest, MockBrowserWorkerMode::Draining) => vec![WorkerFrame::Response(WorkerResponse {
        id: cmd.id,
        ok: false,
        result: None,
        error: Some(WorkerError {
          code: WorkerErrorCode::Draining,
          message: "draining".to_owned(),
        }),
      })],
      (WorkerVerb::RunTest, MockBrowserWorkerMode::UnknownVerb) => vec![WorkerFrame::Response(WorkerResponse {
        id: cmd.id,
        ok: false,
        result: None,
        error: Some(WorkerError {
          code: WorkerErrorCode::UnknownVerb,
          message: "unknown verb \"job.run_test\"".to_owned(),
        }),
      })],
      _ => vec![WorkerFrame::Response(WorkerResponse {
        id: cmd.id,
        ok: true,
        result: Some(json!({ "ok": true })),
        error: None,
      })],
    }
  }

  fn mock_browser_worker_pool(mode: MockBrowserWorkerMode) -> Arc<crate::worker::ProcessWorkerPool> {
    use tokio::io::{AsyncWriteExt as _, BufReader};

    use crate::worker::client::{MAX_FRAME_BYTES, WorkerClient, WorkerCommand, encode_nul_frame, read_nul_frame};
    use crate::worker::pool::{BoxFuture, ProcessWorkerPool, WorkerFactory, WorkerPoolConfig};

    struct MockFactory(MockBrowserWorkerMode);
    impl WorkerFactory for MockFactory {
      fn probe_support(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
      }
      fn spawn(&self, _slot: usize) -> BoxFuture<'_, Result<Arc<WorkerClient>, crate::worker::ClientError>> {
        let mode = self.0;
        Box::pin(async move {
          let (client_io, server_io) = tokio::io::duplex(64 * 1024);
          let (client_read, client_write) = tokio::io::split(client_io);
          let (server_read, mut server_write) = tokio::io::split(server_io);
          tokio::spawn(async move {
            let mut reader = BufReader::new(server_read);
            while let Ok(Some(bytes)) = read_nul_frame(&mut reader, MAX_FRAME_BYTES).await {
              let cmd: WorkerCommand = serde_json::from_slice(&bytes).unwrap();
              for frame in mock_browser_frames(&cmd, mode) {
                let encoded = encode_nul_frame(&frame, MAX_FRAME_BYTES).unwrap();
                if server_write.write_all(&encoded).await.is_err() {
                  return;
                }
              }
            }
          });
          Ok(WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES))
        })
      }
    }

    ProcessWorkerPool::with_factory(
      WorkerPoolConfig {
        size: 1,
        health_check_interval: Duration::from_secs(60),
        ..WorkerPoolConfig::default()
      },
      Arc::new(MockFactory(mode)),
    )
  }

  #[tokio::test]
  async fn worker_pool_runs_browser_test_and_falls_back_on_transport_error() {
    let config: BrowserConfig = serde_json::from_value(json!({
      "style": "test",
      "script": "test('loads home', async () => {});",
    }))
    .unwrap();
    let work = std::env::temp_dir().join(format!("ferricheck-browser-worker-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&work).unwrap();

    // 1. Warm worker path succeeds without touching cold CLI.
    let pool = mock_browser_worker_pool(MockBrowserWorkerMode::Pass);
    assert!(pool.start().await);
    let mut ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
    ctx.work_dir = work.clone();
    ctx.ferridriver = "/nonexistent/ferridriver-must-not-run".into();
    ctx.worker_pool = Some(pool.clone());

    let outcome = run(
      &config,
      &Secrets::default(),
      Duration::from_secs(10),
      &ctx,
      Uuid::now_v7(),
      Extras {
        run: RunFacts::default(),
        capture: CaptureDirective::default(),
        visual: None,
        live: None,
        trace: None,
        files: &[],
      },
    )
    .await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert_eq!(outcome.detail.tests.len(), 1);
    assert_eq!(outcome.detail.tests[0].title, "[chromium] loads home");
    pool.shutdown().await;

    // 2. Draining and UnknownVerb (ferridriver v0.9.0) return None so caller falls back to cold CLI.
    for mode in [MockBrowserWorkerMode::Draining, MockBrowserWorkerMode::UnknownVerb] {
      let fallback_pool = mock_browser_worker_pool(mode);
      assert!(fallback_pool.start().await);
      ctx.worker_pool = Some(fallback_pool.clone());
      let job = Uuid::now_v7();
      let files = prepare(
        &ctx,
        job,
        &secrets_dir(&ctx, job),
        &config,
        &Secrets::default(),
        "",
        "",
        &[],
      )
      .await
      .unwrap();
      let fallback = try_worker_run_test(
        &ctx,
        &job_dir(&ctx, job),
        &config,
        &Secrets::default(),
        &files,
        None,
        Duration::from_secs(10),
        Instant::now(),
      )
      .await;
      assert!(
        fallback.is_none(),
        "unsupported/draining worker triggers cold CLI fallback"
      );
      fallback_pool.shutdown().await;
    }

    let _ = std::fs::remove_dir_all(&work);
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn prepare_writes_mode_0600_tls_and_web_bot_auth_files() {
    use std::os::unix::fs::PermissionsExt as _;

    let work = std::env::temp_dir().join(format!("ferricheck-tls-bot-auth-{}", Uuid::now_v7()));
    let (bot_auth, _jwk) = ferricheck_core::bot_auth::BotAuthSignerConfig::generate(
      "https://agent.example.com/.well-known/http-message-signatures-directory",
      vec!["https://mtls.internal:8443".into()],
    );
    let mut ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none()).with_bot_auth(Some(bot_auth));
    ctx.work_dir = work.clone();

    let secrets = Secrets::new(vec![
      ferricheck_core::protocol::EnvVar {
        name: "CORP_CA".into(),
        value: "-----BEGIN CERTIFICATE-----\nCA-CERT\n-----END CERTIFICATE-----\n".into(),
        secret: false,
      },
      ferricheck_core::protocol::EnvVar {
        name: "CLIENT_CERT".into(),
        value: "-----BEGIN CERTIFICATE-----\nCLIENT-CERT\n-----END CERTIFICATE-----\n".into(),
        secret: false,
      },
      ferricheck_core::protocol::EnvVar {
        name: "CLIENT_KEY".into(),
        value: "-----BEGIN PRIVATE KEY-----\nCLIENT-KEY\n-----END PRIVATE KEY-----\n".into(),
        secret: true,
      },
    ]);
    let config: BrowserConfig = serde_json::from_value(json!({
      "script": "test('mtls', async () => {});",
      "context": {
        "baseUrl": "https://mtls.internal:8443/app",
        "ignoreHttpsErrors": true,
      },
      "tls": {
        "caBundle": "{{CORP_CA}}",
        "clientCert": "{{CLIENT_CERT}}",
        "clientKey": "{{CLIENT_KEY}}",
      },
    }))
    .unwrap();

    let extras = Extras {
      run: RunFacts::default(),
      capture: CaptureDirective::default(),
      visual: None,
      live: None,
      trace: None,
      files: &[],
    };
    let job = Uuid::now_v7();
    let sec_dir = secrets_dir(&ctx, job);
    let launch = launch_for(&config, &ctx, &secrets, &sec_dir, &extras);
    let toml_text = config_toml(&config, Duration::from_secs(30), &secrets, &launch).unwrap();
    let _files = prepare(
      &ctx,
      job,
      &sec_dir,
      &config,
      &secrets,
      &toml_text,
      &launch.extension,
      &[],
    )
    .await
    .unwrap();

    let dir = job_dir(&ctx, job);
    assert!(!sec_dir.starts_with(&dir), "secrets dir must live outside job_dir");
    let sec_dir_mode = std::fs::metadata(&sec_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(sec_dir_mode, 0o700, "secrets dir must have mode 0700");

    for file in [TLS_CA_BUNDLE, TLS_CLIENT_CERT, TLS_CLIENT_KEY, WEB_BOT_AUTH_KEY] {
      assert!(
        !dir.join(file).exists(),
        "{file} must NOT be written inside script-readable job_dir"
      );
      let path = sec_dir.join(file);
      assert!(!path.starts_with(&dir), "{file} path must be outside job_dir");
      let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
      assert_eq!(mode, 0o600, "{file} must have mode 0600");
    }
    let key_pem = std::fs::read_to_string(sec_dir.join(WEB_BOT_AUTH_KEY)).unwrap();
    assert!(key_pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));

    let written_toml: toml::Value =
      toml::from_str(&std::fs::read_to_string(dir.join(FERRIDRIVER_CONFIG)).unwrap()).unwrap();
    let use_opts = &written_toml["test"]["browser"]["use"];
    assert_eq!(
      use_opts["caCerts"][0].as_str(),
      Some(sec_dir.join(TLS_CA_BUNDLE).to_string_lossy().as_ref())
    );
    let client_cert = &use_opts["clientCertificates"][0];
    assert_eq!(client_cert["origin"].as_str(), Some("https://mtls.internal:8443"));
    assert_eq!(
      client_cert["certPath"].as_str(),
      Some(sec_dir.join(TLS_CLIENT_CERT).to_string_lossy().as_ref())
    );
    assert_eq!(
      client_cert["keyPath"].as_str(),
      Some(sec_dir.join(TLS_CLIENT_KEY).to_string_lossy().as_ref())
    );
    assert_eq!(
      written_toml["webBotAuth"]["privateKeyPath"].as_str(),
      Some(sec_dir.join(WEB_BOT_AUTH_KEY).to_string_lossy().as_ref())
    );

    let _ = std::fs::remove_dir_all(&work);
  }
}
