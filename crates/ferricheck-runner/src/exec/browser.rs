//! Browser checks run as `ferridriver test` in a child process: a crashed
//! or hung browser takes down one run, never the runner, and the child's
//! environment holds only the secrets this job was given.
//!
//! Run as a process of the runner's, the child can reach any address the
//! runner's network allows unless its egress proxy is on; in a sandbox it
//! reaches nothing but that proxy (see `crate::sandbox`).
//!
//! A check's script runs the way a suite unit's tests do: ferridriver lists
//! it for the tests' stable ids, then runs them with its `stream` reporter,
//! which the runner follows for live steps, each test's result and the
//! files of each attempt. Each test runs once per attempt: a check's
//! retries are the control plane's, after its backoff and possibly from
//! another location, so ferridriver's own are off.
//!
//! The trace is always recorded, because every step's timing comes from it;
//! what leaves the machine is decided afterwards by the job's capture
//! directive.

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{ArtifactKind, LiveStep, RunDetail, TestOutcome};
use ferricheck_core::suite::{ForwardedEvent, Listing, TestKey, UnitResults, UnitTest, exit};
use ferricheck_core::{BrowserConfig, BrowserContext, BrowserName, ErrorCause, Network, RunStatus, TraceContext};
use ferridriver_trace::model::{TraceModel, TraceSource};
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

use crate::exec::evidence::{self, TestTrace};
use crate::exec::http::elapsed_ms;
use crate::exec::live;
use crate::exec::stream::{self, Attachment, Events, Tail};
use crate::exec::{Context, LocalFile, Outcome, Owner};
use crate::sandbox::Container;
use crate::secrets::Secrets;

/// Time for the browser to start and the report to be written, beyond the
/// check's own timeout.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
const MAX_LOG: usize = 64 * 1024;
/// A listing is read whole; a script's tests fit far inside this.
const MAX_LISTING: usize = 4 * 1024 * 1024;
const FOLLOW_EVERY: Duration = Duration::from_millis(100);
/// The stable ids the run selects, and where ferridriver streams its events.
const TEST_LIST: &str = "tests.txt";
const STREAM: &str = "stream.jsonl";
/// Console lines kept in the run row; the rest are in its network log.
const CONSOLE_IN_ROW: usize = 200;

#[must_use]
pub fn job_dir(ctx: &Context, job: Uuid) -> PathBuf {
  ctx.work_dir.join(job.to_string())
}

/// The run's ferridriver config. The script's realm reads only its own
/// directory, writes only its output, and sees exactly the secrets and
/// variables the job carries in `process.env`; ferridriver also redacts the
/// secrets from the trace, the report and the error context it writes.
/// Written as JSON so values a check's owner typed (headers, a base URL)
/// arrive escaped.
fn config_json(config: &BrowserConfig, timeout: Duration, secrets: &Secrets, launch: &Launch<'_>) -> serde_json::Value {
  let names: Vec<&str> = secrets.vars().iter().map(|var| var.name.as_str()).collect();
  let redacted: Vec<&str> = secrets
    .vars()
    .iter()
    .filter(|var| var.secret)
    .map(|var| var.name.as_str())
    .collect();
  let mut browser = json!({
    "headless": true,
    "browser": config.browser.as_str(),
  });
  let mut context = context_options(&config.context, secrets);
  if let Some(proxy) = &launch.proxy {
    context.insert("proxy".to_owned(), proxy.clone());
  }
  if !context.is_empty() {
    browser["use"] = serde_json::Value::Object(context);
  }
  let mut test = json!({
    "testMatch": ["check.test.ts"],
    "outputDir": "out",
    "trace": "on",
    "screenshot": "off",
    "timeout": u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    "workers": 1,
    "retries": 0,
    "browser": browser,
  });
  if launch.video {
    test["video"] = json!({ "mode": "on", "width": 1280, "height": 720 });
  }
  if let Some(visual) = launch.visual {
    let screenshot = screenshot_defaults(&config.visual, visual.template());
    if !screenshot.is_empty() {
      test["expect"] = json!({ "toHaveScreenshot": screenshot });
    }
    if let Some(update) = visual.update {
      test["updateSnapshots"] = json!(update.as_str());
    }
  }
  let mut settings = json!({
    "test": test,
    "scripting": {
      "allowEnv": names,
      "permissions": { "read": ["."], "write": ["./out"], "net": true, "sys": false },
    },
    "secrets": { "env": redacted },
  });
  if launch.trace {
    settings["extensions"] = json!({ "paths": [format!("./{TRACE_EXTENSION}")] });
  }
  settings
}

/// `expect.toHaveScreenshot` for a check: where its baselines are, and the
/// thresholds and masks its form sets for every screenshot.
fn screenshot_defaults(
  options: &ferricheck_core::visual::VisualOptions,
  template: Option<String>,
) -> serde_json::Map<String, serde_json::Value> {
  let mut screenshot = serde_json::Map::new();
  if let Some(template) = template {
    screenshot.insert("pathTemplate".to_owned(), json!(template));
  }
  if let Some(threshold) = options.threshold {
    screenshot.insert("threshold".to_owned(), json!(threshold));
  }
  if let Some(ratio) = options.max_diff_pixel_ratio {
    screenshot.insert("maxDiffPixelRatio".to_owned(), json!(ratio));
  }
  if let Some(pixels) = options.max_diff_pixels {
    screenshot.insert("maxDiffPixels".to_owned(), json!(pixels));
  }
  if !options.mask.is_empty() {
    screenshot.insert("mask".to_owned(), json!(options.mask));
  }
  screenshot
}

/// How the child runs beyond the check's own definition.
#[derive(Debug, Default)]
struct Launch<'a> {
  /// How its screenshots are compared, when the job compares any.
  visual: Option<&'a crate::exec::visual::Prepared>,
  video: bool,
  /// Whether the trace extension beside the script is loaded.
  trace: bool,
  /// Playwright's `proxy` option: the job's egress proxy, or the runner's
  /// own from its environment.
  proxy: Option<serde_json::Value>,
}

/// The browser context's proxy for a job on `browser`.
pub(crate) fn browser_proxy(ctx: &Context, browser: BrowserName) -> Option<serde_json::Value> {
  match &ctx.egress {
    Some(egress) => Some(egress.browser(browser)),
    None => proxy_from_env(),
  }
}

const TRACE_EXTENSION: &str = "ferricheck-trace.ts";

/// The runner's proxy for the browser's traffic: `HTTPS_PROXY` (or
/// `HTTP_PROXY`), bypassing `NO_PROXY`, as its own requests do.
fn proxy_from_env() -> Option<serde_json::Value> {
  let var = |names: &[&str]| {
    names
      .iter()
      .find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()))
  };
  let server = var(&["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"])?;
  let mut proxy = json!({ "server": server });
  if let Some(bypass) = var(&["NO_PROXY", "no_proxy"]) {
    proxy["bypass"] = json!(bypass);
  }
  Some(proxy)
}

/// A ferridriver extension adding the run's trace context to requests for
/// the check's trace hosts, through an automatic fixture so the script
/// needs no change. Third-party requests are left alone.
fn trace_extension(trace: &TraceContext, hosts: &[String]) -> String {
  let mut headers = json!({ "traceparent": trace.traceparent() });
  if let Some(state) = &trace.state {
    headers["tracestate"] = json!(state);
  }
  let patterns: Vec<String> = hosts.iter().map(|host| host_pattern(host)).collect();
  format!(
    r"const headers = {headers};
const hosts = {patterns}.map((source) => new RegExp(source));
defineFixtures({{
  ferricheckTrace: [
    async ({{ context }}, use) => {{
      await context.route(
        (url) => hosts.some((host) => host.test(url.toString())),
        (route) => route.continue({{ headers: {{ ...route.request().headers(), ...headers }} }}),
      );
      await use(undefined);
    }},
    {{ auto: true }},
  ],
}});
",
    patterns = serde_json::to_string(&patterns).unwrap_or_else(|_| "[]".to_owned()),
  )
}

/// The start of a URL on `host`, at any port; `*.example.com` matches its
/// subdomains and not the bare domain.
fn host_pattern(host: &str) -> String {
  let (subdomains, name) = match host.strip_prefix("*.") {
    Some(name) => ("([a-z0-9-]+\\.)+", name),
    None => ("", host),
  };
  format!("^https?://{subdomains}{}(:\\d+)?(/|$)", name.replace('.', "\\."))
}

/// Playwright's `use` options for the check's browser context, with
/// `{{NAME}}` placeholders filled from the job's secrets.
fn context_options(context: &BrowserContext, secrets: &Secrets) -> serde_json::Map<String, serde_json::Value> {
  let mut options = serde_json::Map::new();
  let mut set = |key: &str, value: serde_json::Value| {
    options.insert(key.to_owned(), value);
  };
  if let Some(device) = &context.device {
    set("device", json!(device));
  }
  if let Some(viewport) = context.viewport {
    set(
      "viewport",
      json!({ "width": viewport.width, "height": viewport.height }),
    );
  }
  if let Some(locale) = &context.locale {
    set("locale", json!(locale));
  }
  if let Some(zone) = &context.timezone {
    set("timezoneId", json!(zone));
  }
  if let Some(geo) = context.geolocation {
    let mut position = json!({ "latitude": geo.latitude, "longitude": geo.longitude });
    if let Some(accuracy) = geo.accuracy {
      position["accuracy"] = json!(accuracy);
    }
    set("geolocation", position);
    set("permissions", json!(["geolocation"]));
  }
  if let Some(scheme) = context.color_scheme {
    set("colorScheme", json!(scheme.as_str()));
  }
  if let Some(base) = &context.base_url {
    set("baseURL", json!(secrets.render(base)));
  }
  if !context.extra_headers.is_empty() {
    let headers: serde_json::Map<String, serde_json::Value> = context
      .extra_headers
      .iter()
      .map(|header| (header.name.trim().to_owned(), json!(secrets.render(&header.value))))
      .collect();
    set("extraHttpHeaders", serde_json::Value::Object(headers));
  }
  if let Some(credentials) = &context.http_credentials {
    set(
      "httpCredentials",
      json!({
        "username": secrets.render(&credentials.username),
        "password": secrets.render(&credentials.password),
      }),
    );
  }
  if context.ignore_https_errors {
    set("ignoreHttpsErrors", json!(true));
  }
  if let Some(network) = context.network {
    set("networkConditions", network_conditions(network));
  }
  if let Some(rate) = context.cpu_slowdown {
    set("cpuThrottling", json!(rate));
  }
  options
}

/// ferridriver's `networkConditions`: a preset by name, or latency and
/// bytes per second.
fn network_conditions(network: Network) -> serde_json::Value {
  if let Some(preset) = network.preset {
    return json!(preset.as_str());
  }
  let bytes_per_second = |kbps: Option<u32>| kbps.map(|kbps| u64::from(kbps) * 1000 / 8);
  json!({
    "latency": network.latency_ms.unwrap_or(0),
    "downloadThroughput": bytes_per_second(network.download_kbps),
    "uploadThroughput": bytes_per_second(network.upload_kbps),
  })
}

const PROXY_VARIABLES: [&str; 6] = [
  "HTTPS_PROXY",
  "https_proxy",
  "HTTP_PROXY",
  "http_proxy",
  "ALL_PROXY",
  "all_proxy",
];

/// ferridriver as a job runs it: a child of the runner's, or, for a job in a
/// sandbox, a process in the job's container started through the runtime.
pub(crate) struct Ferridriver {
  program: PathBuf,
  dir: PathBuf,
  args: Vec<OsString>,
  env: Vec<(OsString, OsString)>,
  sandbox: Option<Arc<Container>>,
}

impl Ferridriver {
  fn new(program: impl Into<PathBuf>, dir: &Path) -> Self {
    Self {
      program: program.into(),
      dir: dir.to_path_buf(),
      args: Vec::new(),
      env: Vec::new(),
      sandbox: None,
    }
  }

  pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
    self.args.push(arg.as_ref().to_owned());
    self
  }

  pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
  where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
  {
    self.args.extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
    self
  }

  pub(crate) fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
    let key = key.as_ref().to_owned();
    self.env.retain(|(name, _)| *name != key);
    self.env.push((key, value.as_ref().to_owned()));
    self
  }

  /// The process to spawn, its output piped and its input closed.
  pub(crate) fn command(&self) -> std::io::Result<Command> {
    if let Some(container) = &self.sandbox {
      return container.exec(&self.dir, &self.env, "ferridriver", &self.args);
    }
    let mut command = Command::new(&self.program);
    command
      .current_dir(&self.dir)
      .env_clear()
      .envs(self.env.iter().map(|(key, value)| (key, value)))
      .args(&self.args)
      .stdin(Stdio::null())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);
    Ok(command)
  }

  /// The exit status as ferridriver gave it. In a sandbox the runtime
  /// reports its own failures (125 to 127) and a process a signal ended (128
  /// and above) in the status, which a process of the runner's would have
  /// had no status for.
  fn code(&self, status: std::process::ExitStatus) -> Option<i32> {
    status.code().filter(|code| self.sandbox.is_none() || *code < 125)
  }
}

pub(crate) fn command(ctx: &Context, dir: &Path, secrets: &Secrets) -> Ferridriver {
  let mut command = Ferridriver::new(&ctx.ferridriver, dir);
  command.sandbox.clone_from(&ctx.sandbox);
  command.env("NO_COLOR", "1").env("FERRIDRIVER_NO_INHERIT", "1");
  // What the browser itself needs to start; nothing else of the runner's.
  // A sandbox's image supplies its own.
  if ctx.sandbox.is_none() {
    for key in [
      "PATH",
      "HOME",
      "TMPDIR",
      "LANG",
      "XDG_CACHE_HOME",
      "PLAYWRIGHT_BROWSERS_PATH",
      "FERRIDRIVER_BROWSERS_PATH",
      "DISPLAY",
    ] {
      if let Some(value) = std::env::var_os(key) {
        command.env(key, value);
      }
    }
  }
  // A script's own requests go where the job's connections go: through its
  // egress proxy, loopback included, or else where the runner's do.
  match &ctx.egress {
    Some(egress) => {
      let url = egress.url();
      for key in PROXY_VARIABLES {
        command.env(key, &url);
      }
    },
    None => {
      for key in PROXY_VARIABLES.iter().chain(&["NO_PROXY", "no_proxy"]) {
        if let Some(value) = std::env::var_os(key) {
          command.env(key, value);
        }
      }
    },
  }
  // The control plane refuses these names; a runner does not trust that,
  // since a value under one would replace what the child loads with.
  for var in secrets.vars() {
    if ferricheck_core::protocol::reserved_env_name(&var.name) {
      tracing::warn!(name = %var.name, "ignoring a job value under a name the runner reserves");
      continue;
    }
    command.env(&var.name, &var.value);
  }
  command
}

pub(crate) struct Finished {
  pub(crate) success: bool,
  /// The exit status; absent when a signal ended the child.
  pub(crate) code: Option<i32>,
  pub(crate) stdout: String,
  pub(crate) stderr: String,
}

/// Runs ferridriver to the end. A failure to start it or read from it is the
/// runner's; one that outlives its time limit is the check's, which set it.
/// A child that overruns, or whose job the control plane takes away, is
/// asked to stop and killed if it has not within [`super::STOP_GRACE`].
pub(crate) async fn run_child(
  ferridriver: Ferridriver,
  limit: Duration,
  max_stdout: usize,
) -> Result<Finished, (ErrorCause, String)> {
  let platform = |message: String| (ErrorCause::Platform, message);
  let mut child = ferridriver
    .command()
    .and_then(|mut command| command.spawn())
    .map_err(|e| platform(format!("could not start ferridriver: {e}")))?;
  let mut stdout = child.stdout.take().ok_or_else(|| platform("no stdout".to_owned()))?;
  let mut stderr = child.stderr.take().ok_or_else(|| platform("no stderr".to_owned()))?;
  let stop = super::STOP.try_with(Clone::clone).ok();
  let ended = {
    let read = async {
      let (mut out, mut err) = (Vec::new(), Vec::new());
      let (a, b) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
      a.and(b).map(|_| (out, err))
    };
    let work = async { tokio::join!(read, child.wait()) };
    let stopped = async {
      match &stop {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
      }
    };
    tokio::select! {
      (output, status) = work => Ok((output, status)),
      () = tokio::time::sleep(limit) => Err(false),
      () = stopped => Err(true),
    }
  };
  match ended {
    Ok((Ok((out, err)), Ok(status))) => Ok(Finished {
      success: status.success(),
      code: ferridriver.code(status),
      stdout: tail(&String::from_utf8_lossy(&out), max_stdout),
      stderr: tail(&String::from_utf8_lossy(&err), MAX_LOG),
    }),
    Ok((Err(error), _) | (_, Err(error))) => Err(platform(format!("ferridriver I/O failed: {error}"))),
    Err(cancelled) => {
      stop_child(&mut child).await;
      if cancelled {
        Err(platform("the job was taken away before it finished".to_owned()))
      } else {
        Err((
          ErrorCause::Check,
          format!("the browser check did not finish within {} s", limit.as_secs()),
        ))
      }
    },
  }
}

/// SIGTERM, then SIGKILL once [`super::STOP_GRACE`] has passed.
async fn stop_child(child: &mut tokio::process::Child) {
  #[cfg(unix)]
  if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
    let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
    if tokio::time::timeout(super::STOP_GRACE, child.wait()).await.is_ok() {
      return;
    }
  }
  let _ = child.kill().await;
}

/// What a run adds beyond the check itself: what to keep, its baselines,
/// someone watching, the trace context its requests carry.
pub struct Extras<'a> {
  pub capture: CaptureDirective,
  /// The job's baselines, already in place.
  pub visual: Option<&'a crate::exec::visual::Prepared>,
  /// Receives the steps as they run, for someone watching a test.
  pub live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  pub trace: Option<&'a TraceContext>,
}

pub async fn run(
  config: &BrowserConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  extras: Extras<'_>,
) -> Outcome {
  let Extras {
    capture,
    visual,
    live,
    trace,
  } = extras;
  let started = Instant::now();
  let dir = job_dir(ctx, job);
  let trace = trace.filter(|_| !config.trace_hosts.is_empty());
  let launch = Launch {
    visual,
    video: capture.video != Keep::Never,
    trace: trace.is_some(),
    proxy: browser_proxy(ctx, config.browser),
  };
  let settings = config_json(config, timeout, secrets, &launch);
  let extension = trace.map(|trace| trace_extension(trace, &config.trace_hosts));
  if let Err(error) = prepare(&dir, &config.script, &settings.to_string(), extension.as_deref()).await {
    return Outcome::platform_error(elapsed_ms(started), format!("could not prepare the run: {error}"));
  }
  let listing = match list(ctx, &dir, secrets).await {
    Ok(listing) => listing,
    Err(outcome) => return *outcome,
  };
  if listing.tests.is_empty() {
    return Outcome::error(elapsed_ms(started), "the script defines no tests".to_owned());
  }
  let tests: Vec<UnitTest> = listing.tests.iter().map(UnitTest::from).collect();
  let ids: Vec<&str> = tests.iter().map(|test| test.stable_id.as_str()).collect();
  if let Err(error) = tokio::fs::write(dir.join(TEST_LIST), format!("{}\n", ids.join("\n"))).await {
    return Outcome::platform_error(elapsed_ms(started), format!("could not prepare the run: {error}"));
  }
  let stream_file = dir.join(STREAM);
  let command = test_command(ctx, &dir, secrets, &stream_file);
  let (done, finished) = tokio::sync::watch::channel(false);
  let events = Events::new(&tests, secrets.clone());
  let follower = tokio::spawn(follow(stream_file, events, secrets.clone(), live, finished));
  let limit = (timeout + STARTUP_GRACE).saturating_sub(started.elapsed());
  let ended = run_child(command, limit, MAX_LOG).await;
  let _ = done.send(true);
  let streamed = follower.await.unwrap_or_default();
  let finished = match ended {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  let log = secrets.redact(&format!("{}{}", finished.stdout, finished.stderr));
  // Interrupted, a browser that would not launch, or killed: the machine's
  // fault, whatever the tests reported before it happened.
  if matches!(finished.code, None | Some(exit::INTERRUPTED | exit::INFRASTRUCTURE)) {
    let code = finished
      .code
      .map_or_else(|| "a signal".to_owned(), |code| format!("exit status {code}"));
    let mut outcome = Outcome::platform_error(
      duration,
      format!("ferridriver was ended by {code}\n{}", first_lines(&log, 20)),
    );
    outcome.detail.log = Some(log);
    return outcome;
  }
  if streamed.finished.is_empty() && streamed.errors.is_empty() {
    // A clean exit that ran nothing is ferridriver's fault; a failed one is
    // most often a script that throws as it loads.
    let (cause, reason) = if finished.success {
      (ErrorCause::Platform, "ferridriver reported no results")
    } else {
      (ErrorCause::Check, "the script could not run")
    };
    let mut outcome = Outcome::error_from(cause, duration, format!("{reason}\n{}", first_lines(&log, 20)));
    outcome.detail.log = Some(log);
    return outcome;
  }

  let collected = collect(&listing, &streamed.finished);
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
  assemble(&mut outcome, &collected, capture, secrets, &dir.join("out")).await;
  outcome.results = Some(UnitResults {
    tests: listing.tests,
    finished: streamed.finished,
  });
  outcome
}

/// `ferridriver test` over the listed tests, writing its stream to `stream`.
fn test_command(ctx: &Context, dir: &Path, secrets: &Secrets, stream: &Path) -> Ferridriver {
  let mut command = command(ctx, dir, secrets);
  command
    .args([
      "test",
      "--no-inherit",
      "-c",
      "ferridriver.json",
      "--test-list",
      TEST_LIST,
      "--reporter",
    ])
    .arg(format!("stream={}", stream.display()))
    .arg("--headless");
  command
}

/// The script's tests as ferridriver lists them, under the identities a
/// suite's tests get. Nothing runs and no browser starts. A script that
/// does not compile is the check's error; ferridriver failing otherwise is
/// the runner's.
async fn list(ctx: &Context, dir: &Path, secrets: &Secrets) -> Result<Listing, Box<Outcome>> {
  let started = Instant::now();
  let mut command = command(ctx, dir, secrets);
  command.args([
    "test",
    "--no-inherit",
    "-c",
    "ferridriver.json",
    "--list",
    "--format",
    "json",
  ]);
  let finished = run_child(command, STARTUP_GRACE, MAX_LISTING)
    .await
    .map_err(|(cause, error)| Box::new(Outcome::error_from(cause, elapsed_ms(started), error)))?;
  let failed = |cause: ErrorCause, reason: &str| {
    let log = secrets.redact(&format!("{}{}", finished.stderr, finished.stdout));
    let mut outcome = Outcome::error_from(
      cause,
      elapsed_ms(started),
      format!("{reason}\n{}", first_lines(&log, 20)),
    );
    outcome.detail.log = Some(log);
    Box::new(outcome)
  };
  match serde_json::from_str::<Listing>(&finished.stdout) {
    Ok(listing) if listing.errors.is_empty() => Ok(listing),
    Ok(listing) => Err(Box::new(Outcome::error(
      elapsed_ms(started),
      secrets.redact(&format!("the script could not run\n{}", listing.problems().join("\n"))),
    ))),
    Err(_) if matches!(finished.code, Some(exit::FAILED | exit::USAGE)) => {
      Err(failed(ErrorCause::Check, "the script could not run"))
    },
    Err(_) => Err(failed(
      ErrorCause::Platform,
      "ferridriver could not list the script's tests",
    )),
  }
}

/// What the stream said by the time ferridriver exited.
#[derive(Default)]
struct Streamed {
  /// Every `test-finished` event, matched and redacted.
  finished: Vec<ForwardedEvent>,
  /// Errors that belong to no test: a config failure, a global setup that
  /// threw.
  errors: Vec<String>,
}

/// Follows the run's stream until ferridriver is `done`, keeping each
/// finished test and passing its steps to anyone watching.
async fn follow(
  path: PathBuf,
  mut events: Events,
  secrets: Secrets,
  live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  mut done: tokio::sync::watch::Receiver<bool>,
) -> Streamed {
  let mut tail = Tail::new(path);
  let mut steps = live::Steps::default();
  let mut streamed = Streamed::default();
  loop {
    // Read after noting whether the child is done, so the last read after
    // it exits takes everything it wrote.
    let finished = *done.borrow();
    let mut changed = false;
    for line in tail.lines(finished).await {
      let Some(event) = events.take(&line) else { continue };
      match stream::kind(&event.event) {
        "test-finished" => streamed.finished.push(event),
        "run-error" => streamed.errors.push(
          event.event["error"]["message"]
            .as_str()
            .unwrap_or("ferridriver reported an error")
            .to_owned(),
        ),
        "step-started" | "step-finished" if live.is_some() => changed |= steps.apply(&event.event, &secrets),
        _ => {},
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

/// One test's trace as the run uses it.
struct View<'a> {
  test: &'a Collected,
  model: &'a TraceModel,
  /// The kept trace's artifact name, for frames to point into.
  artifact: Option<String>,
  offset_ms: f64,
  snapshot: Option<String>,
}

/// Reads every test's trace into the run's evidence, keeps what the
/// directive says to keep, each file for the test attempt it came from,
/// and writes the network log beside the run.
async fn assemble(
  outcome: &mut Outcome,
  collected: &[Collected],
  capture: CaptureDirective,
  secrets: &Secrets,
  out: &Path,
) {
  let failed = outcome.status != RunStatus::Passed;
  let traces = load_traces(collected).await;
  let views = keep_traces(
    collected,
    &traces,
    capture.trace.keeps(failed),
    secrets,
    out,
    &mut outcome.files,
  );
  let test_traces: Vec<TestTrace<'_>> = views
    .iter()
    .map(|view| TestTrace {
      title: &view.test.outcome.title,
      model: view.model,
      artifact: view.artifact.as_deref(),
      offset_ms: view.offset_ms,
      error: view.test.error.as_deref(),
      page_snapshot: view.snapshot.as_deref(),
    })
    .collect();
  let evidence = evidence::read(&test_traces, secrets);

  if let Some(failing) = views.iter().find(|view| view.test.outcome.status != "passed") {
    let message = failing.test.error.clone().unwrap_or_default();
    let snapshot = views.iter().find_map(|view| view.snapshot.as_deref());
    let verdict = evidence::verdict(&evidence.steps, &message, snapshot);
    if !evidence.steps.is_empty() {
      outcome.error = Some(verdict.summary.clone());
    }
    outcome.detail.verdict = Some(verdict);
  }

  if capture.video.keeps(failed) {
    keep_videos(collected, &mut outcome.files);
  }
  if failed && evidence.frames.is_empty() {
    if let Some(shot) = last_frame(collected, &traces, out).await {
      outcome.files.push(shot);
    }
    outcome.detail.capture_note =
      Some("The trace of this run was not kept, so only its last screenshot is.".to_owned());
  }

  let mut console = script_console(collected);
  console.extend(evidence.console.iter().cloned());
  let network_log = NetworkLog {
    entries: evidence.network,
    console: console.clone(),
    frames: evidence.frames,
  };
  if let Some(file) = write_network_log(out, &network_log) {
    outcome.files.push(file);
  }
  console.truncate(CONSOLE_IN_ROW);
  outcome.detail.console = console;
  outcome.detail.steps = evidence.steps;
  outcome.detail.page_errors = evidence.page_errors;
  outcome.detail.counts = Some(evidence.counts);
}

/// Every test's video, `video.webm` when only one test has one.
fn keep_videos(collected: &[Collected], files: &mut Vec<LocalFile>) {
  let videos: Vec<(usize, &Collected, &Attachment)> = collected
    .iter()
    .enumerate()
    .filter_map(|(index, test)| test.attachment("video").map(|video| (index, test, video)))
    .collect();
  let several = videos.len() > 1;
  for (index, test, video) in videos {
    let ext = video
      .path
      .extension()
      .and_then(|e| e.to_str())
      .unwrap_or("webm")
      .to_owned();
    files.push(LocalFile {
      name: if several {
        format!("video-{}.{ext}", index + 1)
      } else {
        format!("video.{ext}")
      },
      path: video.path.clone(),
      content_type: if ext == "mp4" { "video/mp4" } else { "video/webm" },
      kind: ArtifactKind::Video,
      owner: Some(test.owner(Some(video))),
    });
  }
}

/// Every test with a readable trace, its kept copy when `keep`, and where
/// it started relative to the first test.
fn keep_traces<'a>(
  collected: &'a [Collected],
  traces: &'a [(PathBuf, Option<TraceModel>)],
  keep: bool,
  secrets: &Secrets,
  out: &Path,
  files: &mut Vec<LocalFile>,
) -> Vec<View<'a>> {
  let first = collected.iter().filter_map(|test| test.started_at).min();
  let several = traces.iter().filter(|(_, model)| model.is_some()).count() > 1;
  let mut views = Vec::new();
  for (index, (test, (_, model))) in collected.iter().zip(traces).enumerate() {
    let Some(model) = model else { continue };
    let name = if several {
      format!("trace-{}.zip", index + 1)
    } else {
      "trace.zip".to_owned()
    };
    let kept = keep
      && test.attachment("trace").is_some_and(|source| {
        let target = out.join(&name);
        let rewritten = stream::rewrite_trace(&source.path, &target, secrets);
        if rewritten {
          files.push(LocalFile {
            name: name.clone(),
            path: target,
            content_type: "application/zip",
            kind: ArtifactKind::Trace,
            owner: Some(test.owner(Some(source))),
          });
        }
        rewritten
      });
    let offset = match (first, test.started_at) {
      (Some(first), Some(this)) => i32::try_from((this - first).num_milliseconds()).unwrap_or(0),
      _ => 0,
    };
    views.push(View {
      test,
      model,
      artifact: kept.then_some(name),
      offset_ms: f64::from(offset),
      snapshot: page_snapshot(test),
    });
  }
  views
}

/// What the check's own script printed, as console lines.
fn script_console(collected: &[Collected]) -> Vec<ConsoleEntry> {
  collected
    .iter()
    .flat_map(|test| test.stdout.iter())
    .map(|text| ConsoleEntry {
      at_ms: None,
      source: ConsoleSource::Script,
      level: "log".to_owned(),
      text: text.clone(),
      location: None,
    })
    .collect()
}

async fn prepare(dir: &Path, script: &str, config: &str, extension: Option<&str>) -> std::io::Result<()> {
  tokio::fs::create_dir_all(dir).await?;
  tokio::fs::write(dir.join("check.test.ts"), script).await?;
  if let Some(extension) = extension {
    tokio::fs::write(dir.join(TRACE_EXTENSION), extension).await?;
  }
  tokio::fs::write(dir.join("ferridriver.json"), config).await
}

async fn load_traces(tests: &[Collected]) -> Vec<(PathBuf, Option<TraceModel>)> {
  let mut traces = Vec::new();
  for test in tests {
    let Some(path) = test.attachment("trace").map(|trace| trace.path.clone()) else {
      traces.push((PathBuf::new(), None));
      continue;
    };
    let read = path.clone();
    let model = tokio::task::spawn_blocking(move || TraceModel::load(&TraceSource::open(&read)?))
      .await
      .ok()
      .and_then(|model| model.map_err(|e| tracing::warn!(error = e, "unreadable trace")).ok());
    traces.push((path, model));
  }
  traces
}

/// The page snapshot `error-context.md` holds for a failed test.
fn page_snapshot(test: &Collected) -> Option<String> {
  let markdown = std::fs::read_to_string(&test.attachment("error-context")?.path).ok()?;
  let (_, rest) = markdown.split_once("# Page snapshot")?;
  let (_, rest) = rest.split_once("```yaml\n")?;
  let (snapshot, _) = rest.split_once("```")?;
  Some(snapshot.trim_end().to_owned())
}

/// The last frame the browser painted, as the failure's screenshot when the
/// trace itself is not kept.
async fn last_frame(tests: &[Collected], traces: &[(PathBuf, Option<TraceModel>)], out: &Path) -> Option<LocalFile> {
  let ((path, model), test) = traces
    .iter()
    .zip(tests)
    .find(|(_, test)| test.outcome.status != "passed")?;
  let frame = model
    .as_ref()?
    .contexts
    .iter()
    .flat_map(|c| c.screencast_frames.iter())
    .max_by(|a, b| a.timestamp.total_cmp(&b.timestamp))?
    .entry
    .clone();
  let source = path.clone();
  let bytes = tokio::task::spawn_blocking(move || TraceSource::open(&source).and_then(|s| s.read(&frame)))
    .await
    .ok()?
    .ok()??;
  let target = out.join("screenshot.jpeg");
  tokio::fs::write(&target, bytes).await.ok()?;
  Some(LocalFile {
    name: "screenshot.jpeg".to_owned(),
    path: target,
    content_type: "image/jpeg",
    kind: ArtifactKind::Screenshot,
    owner: Some(test.owner(None)),
  })
}

fn write_network_log(out: &Path, log: &NetworkLog) -> Option<LocalFile> {
  let path = out.join(NETWORK_LOG);
  let file = std::fs::File::create(&path).ok()?;
  let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
  serde_json::to_writer(&mut encoder, log).ok()?;
  encoder.flush().ok()?;
  encoder.finish().ok()?;
  Some(LocalFile {
    name: NETWORK_LOG.to_owned(),
    path,
    content_type: "application/gzip",
    kind: ArtifactKind::Detail,
    owner: None,
  })
}

/// One test's attempt, as the run uses it.
struct Collected {
  /// Its finished event's index in the run's results.
  event: usize,
  outcome: TestOutcome,
  /// The full error: the outcome's carries the same text, kept here
  /// unflattened for the trace's failing step.
  error: Option<String>,
  stdout: Vec<String>,
  started_at: Option<chrono::DateTime<chrono::Utc>>,
  attachments: Vec<Attachment>,
}

impl Collected {
  fn attachment(&self, name: &str) -> Option<&Attachment> {
    self.attachments.iter().find(|attachment| attachment.name == name)
  }

  fn owner(&self, attachment: Option<&Attachment>) -> Owner {
    Owner {
      event: self.event,
      attachment: attachment.map(|attachment| attachment.index),
    }
  }
}

/// Each finished attempt as the run uses it, titled by its listed title
/// path without the file, which says nothing to the user. The events are
/// already redacted.
fn collect(listing: &Listing, finished: &[ForwardedEvent]) -> Vec<Collected> {
  finished
    .iter()
    .enumerate()
    .map(|(event, finished)| {
      let outcome = &finished.event["outcome"];
      let titles: Vec<String> = finished
        .stable_id
        .as_ref()
        .and_then(|id| listing.tests.iter().find(|test| &test.stable_id == id))
        .map(|test| test.title_path.iter().skip(1).cloned().collect())
        .or_else(|| TestKey::of_event(&outcome["test_id"], "").map(|key| key.titles))
        .unwrap_or_default();
      let error = outcome["error"]["message"].as_str().map(str::to_owned);
      Collected {
        event,
        outcome: TestOutcome {
          title: titles.join(" › "),
          status: outcome["status"].as_str().unwrap_or("failed").to_owned(),
          duration_ms: outcome["duration_ms"]
            .as_u64()
            .map_or(0, |ms| u32::try_from(ms).unwrap_or(u32::MAX)),
          error: error.clone(),
        },
        error,
        stdout: outcome["stdout"]
          .as_str()
          .unwrap_or_default()
          .lines()
          .map(str::trim_end)
          .filter(|line| !line.is_empty())
          .map(str::to_owned)
          .collect(),
        started_at: outcome["start_time_ms"]
          .as_i64()
          .filter(|ms| *ms > 0)
          .and_then(chrono::DateTime::from_timestamp_millis),
        attachments: stream::attachments(outcome),
      }
    })
    .collect()
}

const EXPLORE: &str = r"
const browser = await BROWSER().launch({ headless: true });
const page = await browser.newPage(args[1] ? { proxy: JSON.parse(args[1]) } : {});
await page.goto(args[0], { waitUntil: 'load' });
const snapshot = await page.locator('body').ariaSnapshot();
const result = { title: await page.title(), url: page.url(), snapshot };
await browser.close();
return result;
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: serde_json::Value,
  #[serde(default)]
  error: serde_json::Value,
}

/// Opens `url` and reports its title and accessibility snapshot, which is
/// what the AI author writes a check from.
pub async fn explore(url: &str, browser: BrowserName, ctx: &Context, job: Uuid) -> Outcome {
  let started = Instant::now();
  if let Err(error) = allowed_target(url, ctx).await {
    return Outcome::failed(0, error, RunDetail::default());
  }
  let dir = job_dir(ctx, job);
  let script = EXPLORE.replace("BROWSER", browser.as_str());
  if let Err(error) = async {
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join("explore.js"), script).await
  }
  .await
  {
    return Outcome::platform_error(0, format!("could not prepare the run: {error}"));
  }
  let mut command = command(ctx, &dir, &Secrets::default());
  command.args(["run", "--no-inherit", "--json", "explore.js", "--", url]);
  if let Some(egress) = &ctx.egress {
    command.arg(egress.browser(browser).to_string());
  }
  let finished = match run_child(command, Duration::from_secs(60), MAX_LOG).await {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  match serde_json::from_str::<RunOutput>(&finished.stdout) {
    Ok(output) if output.status == "ok" => {
      let snapshot = format!(
        "Title: {}\nURL: {}\n\n{}",
        output.value["title"].as_str().unwrap_or(""),
        output.value["url"].as_str().unwrap_or(url),
        output.value["snapshot"].as_str().unwrap_or("")
      );
      Outcome::passed(
        duration,
        RunDetail {
          snapshot: Some(snapshot),
          ..RunDetail::default()
        },
      )
    },
    Ok(output) => Outcome::failed(
      duration,
      format!("could not open the page: {}", output.error),
      RunDetail::default(),
    ),
    Err(_) => Outcome::platform_error(
      duration,
      format!("ferridriver run failed:\n{}", first_lines(&finished.stderr, 20)),
    ),
  }
}

pub(crate) async fn allowed_target(url: &str, ctx: &Context) -> Result<(), String> {
  let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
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
  use super::*;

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
      base: std::path::PathBuf::from("/work/job/baselines"),
      platform: "linux-x64".into(),
      managed: true,
      update: Some(ferricheck_core::visual::SnapshotUpdate::Changed),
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
      trace: true,
      proxy: Some(json!({ "server": "http://proxy.internal:3128" })),
      ..Launch::default()
    };
    let settings = config_json(&config, Duration::from_secs(30), &secrets, &launch);
    assert_eq!(settings["extensions"]["paths"], json!(["./ferricheck-trace.ts"]));
    assert_eq!(
      settings["test"]["browser"]["use"]["proxy"]["server"],
      "http://proxy.internal:3128"
    );
    let source = trace_extension(
      &TraceContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
        span_id: "00f067aa0ba902b7".into(),
        state: None,
      },
      &["api.example.com".to_owned()],
    );
    assert!(
      source.contains("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
      "{source}"
    );
    assert!(source.contains("auto: true"));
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
    assert!(without["test"].get("video").is_none());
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
}
