//! Browser checks run as `ferridriver test` in a child process: a crashed
//! or hung browser takes down one run, never the runner, and the child's
//! environment holds only the secrets this job was given.
//!
//! The child can reach any address the runner's network allows, so a
//! public runner must sit in a network that cannot reach anything private.
//!
//! The trace is always recorded, because every step's timing comes from it;
//! what leaves the machine is decided afterwards by the job's capture
//! directive.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{ArtifactKind, LiveStep, RunDetail, TestOutcome};
use ferricheck_core::{BrowserConfig, BrowserContext, BrowserName, ErrorCause, Network, RunStatus, TraceContext};
use ferridriver_trace::model::{TraceModel, TraceSource};
use ferridriver_trace::redact::{RewriteOptions, rewrite_zip};
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::exec::evidence::{self, TestTrace};
use crate::exec::http::elapsed_ms;
use crate::exec::live;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// Time for the browser to start and the report to be written, beyond the
/// check's own timeout.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
const MAX_LOG: usize = 64 * 1024;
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
fn config_json(config: &BrowserConfig, timeout: Duration, secrets: &Secrets, launch: &Launch) -> serde_json::Value {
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

/// How the child runs beyond the check's own definition.
#[derive(Debug, Default)]
struct Launch {
  video: bool,
  /// Whether the trace extension beside the script is loaded.
  trace: bool,
  /// Playwright's `proxy` option, from the runner's own environment.
  proxy: Option<serde_json::Value>,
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

pub(crate) fn command(ctx: &Context, dir: &Path, secrets: &Secrets) -> Command {
  let mut command = Command::new(&ctx.ferridriver);
  command
    .current_dir(dir)
    .env_clear()
    .env("NO_COLOR", "1")
    .env("FERRIDRIVER_NO_INHERIT", "1")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
  // What the browser itself needs to start; nothing else of the runner's.
  for key in [
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "XDG_CACHE_HOME",
    "PLAYWRIGHT_BROWSERS_PATH",
    "FERRIDRIVER_BROWSERS_PATH",
    "DISPLAY",
    // A script's own requests go where the runner's do.
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
  ] {
    if let Some(value) = std::env::var_os(key) {
      command.env(key, value);
    }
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
  mut command: Command,
  limit: Duration,
  max_stdout: usize,
) -> Result<Finished, (ErrorCause, String)> {
  let platform = |message: String| (ErrorCause::Platform, message);
  let mut child = command
    .spawn()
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
      code: status.code(),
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

/// What a browser run adds beyond the check itself.
pub struct Extras<'a> {
  pub capture: CaptureDirective,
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
  let Extras { capture, live, trace } = extras;
  let started = Instant::now();
  let dir = job_dir(ctx, job);
  let trace = trace.filter(|_| !config.trace_hosts.is_empty());
  let launch = Launch {
    video: capture.video != Keep::Never,
    trace: trace.is_some(),
    proxy: proxy_from_env(),
  };
  let settings = config_json(config, timeout, secrets, &launch);
  let extension = trace.map(|trace| trace_extension(trace, &config.trace_hosts));
  if let Err(error) = prepare(&dir, &config.script, &settings.to_string(), extension.as_deref()).await {
    return Outcome::platform_error(elapsed_ms(started), format!("could not prepare the run: {error}"));
  }
  let mut command = command(ctx, &dir, secrets);
  command.args([
    "test",
    "--no-inherit",
    "-c",
    "ferridriver.json",
    "--reporter",
    "json",
    "--headless",
  ]);
  let stop = CancellationToken::new();
  if let Some(sender) = live
    && live::write_reporter(&dir).await.is_ok()
  {
    command.args(["--reporter", &format!("./{}", live::REPORTER)]);
    tokio::spawn(live::follow(dir.clone(), secrets.clone(), sender, stop.clone()));
  }
  let finished = run_child(command, timeout + STARTUP_GRACE, MAX_LOG).await;
  stop.cancel();
  let finished = match finished {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  let log = secrets.redact(&format!("{}{}", finished.stdout, finished.stderr));

  let out = dir.join("out");
  let report = match tokio::fs::read(out.join("results.json")).await {
    Ok(bytes) => serde_json::from_slice::<Report>(&bytes).map_err(|e| e.to_string()),
    Err(error) => Err(error.to_string()),
  };
  let Ok(report) = report else {
    // A clean exit with no report is ferridriver's fault; a failed one is
    // most often a script that does not compile.
    let (cause, reason) = if finished.success {
      (ErrorCause::Platform, "ferridriver wrote no report")
    } else {
      (ErrorCause::Check, "the script could not run")
    };
    let mut outcome = Outcome::error_from(cause, duration, format!("{reason}\n{}", first_lines(&log, 20)));
    outcome.detail.log = Some(log);
    return outcome;
  };

  let mut collected = Vec::new();
  for suite in &report.suites {
    collect(suite, "", secrets, &mut collected);
  }
  let tests: Vec<TestOutcome> = collected.iter().map(|test| test.outcome.clone()).collect();
  let (status, error) = judge(&tests, &report, secrets);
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
  };
  assemble(&mut outcome, &collected, capture, secrets, &out).await;
  outcome
}

/// The run's status and error, from the report alone.
fn judge(tests: &[TestOutcome], report: &Report, secrets: &Secrets) -> (RunStatus, Option<String>) {
  let failure = tests.iter().find(|t| t.status != "passed" && t.status != "skipped");
  match (tests.is_empty(), failure, report.errors.first()) {
    (_, _, Some(top)) => (RunStatus::Error, Some(secrets.redact(&top.message))),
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
/// directive says to keep, and writes the network log beside the run.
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

  if capture.video.keeps(failed)
    && let Some(video) = collected.iter().find_map(|test| test.attachment("video"))
  {
    let ext = video.extension().and_then(|e| e.to_str()).unwrap_or("webm").to_owned();
    outcome.files.push(LocalFile {
      name: format!("video.{ext}"),
      path: video.to_path_buf(),
      content_type: if ext == "mp4" { "video/mp4" } else { "video/webm" },
      kind: ArtifactKind::Video,
    });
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
      && test
        .attachment("trace")
        .is_some_and(|source| keep_rewritten(source, &out.join(&name), secrets, files, &name));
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
    let Some(path) = test.attachment("trace").map(Path::to_path_buf) else {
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

/// Rewrites the trace for upload: secrets redacted a second time (the
/// runner's own pass, whatever ferridriver did), password inputs blanked,
/// and media bodies and the duplicate failure screenshot left out.
fn keep_rewritten(source: &Path, target: &Path, secrets: &Secrets, files: &mut Vec<LocalFile>, name: &str) -> bool {
  let options = RewriteOptions {
    drop_media_bodies: true,
    drop_image_attachments: true,
  };
  match rewrite_zip(source, target, secrets.redactor(), options) {
    Ok(_) => {
      files.push(LocalFile {
        name: name.to_owned(),
        path: target.to_path_buf(),
        content_type: "application/zip",
        kind: ArtifactKind::Trace,
      });
      true
    },
    Err(error) => {
      tracing::warn!(error, "could not rewrite the trace; not keeping it");
      false
    },
  }
}

/// The page snapshot `error-context.md` holds for a failed test.
fn page_snapshot(test: &Collected) -> Option<String> {
  let markdown = std::fs::read_to_string(test.attachment("error-context")?).ok()?;
  let (_, rest) = markdown.split_once("# Page snapshot")?;
  let (_, rest) = rest.split_once("```yaml\n")?;
  let (snapshot, _) = rest.split_once("```")?;
  Some(snapshot.trim_end().to_owned())
}

/// The last frame the browser painted, as the failure's screenshot when the
/// trace itself is not kept.
async fn last_frame(tests: &[Collected], traces: &[(PathBuf, Option<TraceModel>)], out: &Path) -> Option<LocalFile> {
  let (path, model) = traces
    .iter()
    .zip(tests)
    .find(|(_, test)| test.outcome.status != "passed")
    .map(|((path, model), _)| (path, model))?;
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
  })
}

#[derive(Deserialize)]
struct Report {
  #[serde(default)]
  suites: Vec<Suite>,
  #[serde(default)]
  errors: Vec<ReportError>,
}

#[derive(Deserialize)]
struct Suite {
  title: String,
  #[serde(default)]
  suites: Vec<Suite>,
  #[serde(default)]
  specs: Vec<Spec>,
}

#[derive(Deserialize)]
struct Spec {
  title: String,
  #[serde(default)]
  tests: Vec<SpecTest>,
}

#[derive(Deserialize)]
struct SpecTest {
  #[serde(default)]
  results: Vec<SpecResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpecResult {
  status: String,
  #[serde(default)]
  duration: u64,
  error: Option<ReportError>,
  #[serde(default)]
  stdout: Vec<serde_json::Value>,
  #[serde(default)]
  start_time: Option<chrono::DateTime<chrono::Utc>>,
  #[serde(default)]
  attachments: Vec<ReportAttachment>,
}

#[derive(Deserialize)]
struct ReportError {
  #[serde(default)]
  message: String,
}

#[derive(Deserialize)]
struct ReportAttachment {
  name: String,
  #[serde(default)]
  path: Option<PathBuf>,
}

/// One test's last attempt, as the run uses it.
struct Collected {
  outcome: TestOutcome,
  /// The full error: the outcome's carries the same text, kept here
  /// unflattened for the trace's failing step.
  error: Option<String>,
  stdout: Vec<String>,
  started_at: Option<chrono::DateTime<chrono::Utc>>,
  attachments: Vec<(String, PathBuf)>,
}

impl Collected {
  fn attachment(&self, name: &str) -> Option<&Path> {
    self
      .attachments
      .iter()
      .find(|(n, _)| n == name)
      .map(|(_, path)| path.as_path())
  }
}

fn collect(suite: &Suite, prefix: &str, secrets: &Secrets, tests: &mut Vec<Collected>) {
  // The top suite is the file name, which says nothing to the user.
  let is_file = Path::new(&suite.title)
    .extension()
    .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"));
  let path = if prefix.is_empty() && is_file {
    String::new()
  } else {
    join(prefix, &suite.title)
  };
  for spec in &suite.specs {
    for test in &spec.tests {
      let Some(result) = test.results.last() else { continue };
      let error = result.error.as_ref().map(|e| secrets.redact(&e.message));
      tests.push(Collected {
        outcome: TestOutcome {
          title: join(&path, &spec.title),
          status: result.status.clone(),
          duration_ms: u32::try_from(result.duration).unwrap_or(u32::MAX),
          error: error.clone(),
        },
        error,
        stdout: result
          .stdout
          .iter()
          .filter_map(|line| line["text"].as_str().or_else(|| line.as_str()))
          .map(|text| secrets.redact(text.trim_end()))
          .collect(),
        started_at: result.start_time,
        attachments: result
          .attachments
          .iter()
          .filter_map(|a| a.path.clone().map(|path| (a.name.clone(), path)))
          .collect(),
      });
    }
  }
  for child in &suite.suites {
    collect(child, &path, secrets, tests);
  }
}

fn join(prefix: &str, title: &str) -> String {
  if prefix.is_empty() {
    title.to_owned()
  } else {
    format!("{prefix} › {title}")
  }
}

const EXPLORE: &str = r"
const browser = await BROWSER().launch({ headless: true });
const page = await browser.newPage();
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
    let missing = Command::new("/nonexistent/ferridriver");
    let Err((cause, _)) = run_child(missing, Duration::from_secs(5), MAX_LOG).await else {
      panic!("a missing binary cannot run");
    };
    assert_eq!(cause, ErrorCause::Platform);

    let mut slow = Command::new("sleep");
    slow.arg("5").stdout(Stdio::piped()).stderr(Stdio::piped());
    let Err((cause, message)) = run_child(slow, Duration::from_millis(100), MAX_LOG).await else {
      panic!("it outlives its limit");
    };
    assert_eq!(cause, ErrorCause::Check, "{message}");
  }

  #[test]
  fn judges_a_script_without_tests_as_the_checks_error() {
    let report: Report = serde_json::from_value(serde_json::json!({ "suites": [] })).unwrap();
    assert_eq!(
      judge(&[], &report, &Secrets::default()),
      (RunStatus::Error, Some("the script defines no tests".to_owned()))
    );
  }

  #[test]
  fn reads_a_playwright_json_report() {
    let report: Report = serde_json::from_value(serde_json::json!({
      "suites": [{
        "title": "check.test.ts",
        "specs": [
          { "title": "home loads", "tests": [{ "results": [{ "status": "passed", "duration": 120, "stdout": [{ "text": "hello s3cr3t-value\n" }],
            "startTime": "2026-10-17T20:11:20.367Z", "attachments": [{ "name": "trace", "contentType": "application/zip", "path": "/out/a.trace.zip" }] }] }] },
        ],
        "suites": [{
          "title": "checkout",
          "specs": [{ "title": "pays", "tests": [{ "results": [{ "status": "failed", "duration": 900, "error": { "message": "boom" } }] }] }]
        }]
      }],
      "errors": []
    }))
    .unwrap();
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "T".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }]);
    let mut tests = Vec::new();
    collect(&report.suites[0], "", &secrets, &mut tests);
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0].outcome.title, "home loads");
    assert_eq!(tests[1].outcome.title, "checkout › pays");
    assert_eq!(tests[1].outcome.error.as_deref(), Some("boom"));
    assert_eq!(tests[0].stdout, vec!["hello <secret>T</secret>"]);
    assert_eq!(tests[0].attachment("trace"), Some(Path::new("/out/a.trace.zip")));
    assert!(tests[0].started_at.is_some());
  }

  fn video(video: bool) -> Launch {
    Launch {
      video,
      ..Launch::default()
    }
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
