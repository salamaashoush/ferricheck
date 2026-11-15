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
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferricheck_core::browser::{BrowserFileKind, JobFile};
use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::check_api::{self, ScriptMetric, ScriptNote};
use ferricheck_core::detail::{ConsoleEntry, ConsoleSource, NETWORK_LOG, NetworkLog};
use ferricheck_core::protocol::{ArtifactKind, LiveStep, RunDetail, TestOutcome};
use ferricheck_core::suite::{ForwardedEvent, Listing, TestKey, UnitResults, UnitTest, exit};
use ferricheck_core::{BrowserConfig, BrowserContext, ErrorCause, Network, RunStatus, ScriptStyle, TraceContext};
use ferridriver_trace::model::{TraceModel, TraceSource};
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

use crate::exec::evidence::{self, TestTrace};
use crate::exec::files::JobFiles;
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
  let targets = config.targets();
  let mut browser = json!({ "headless": true });
  let mut context = context_options(&config.context, secrets);
  if launch.storage_state.is_some() {
    context.insert("storageState".to_owned(), json!(format!("./{STORAGE_STATE}")));
  }
  if let Some(proxy) = &launch.proxy {
    context.insert("proxy".to_owned(), proxy.clone());
  }
  let projects: Vec<serde_json::Value> = match targets.as_slice() {
    [only] => {
      browser["browser"] = json!(only.as_str());
      Vec::new()
    },
    // ferridriver reads a project's `browser` block field by field against
    // its defaults, and headless defaults to false: a block naming only the
    // engine runs headed, which a runner without a display cannot start.
    // `use.browserName` alone runs only the first project, so the block
    // says headless itself.
    several => several
      .iter()
      .map(|name| json!({ "name": name.as_str(), "browser": { "browser": name.as_str(), "headless": true } }))
      .collect(),
  };
  if !context.is_empty() {
    browser["use"] = serde_json::Value::Object(context);
  }
  let file = config.style.file_name();
  let mut test = json!({
    "outputDir": "out",
    "trace": "on",
    "screenshot": if launch.screenshot { "on" } else { "off" },
    "timeout": u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    "workers": 1,
    "retries": 0,
    "browser": browser,
  });
  match config.style {
    ScriptStyle::Test => test["testMatch"] = json!([file]),
    ScriptStyle::Script => test["scriptMatch"] = json!([file]),
  }
  if !projects.is_empty() {
    test["projects"] = serde_json::Value::Array(projects);
  }
  if launch.video {
    // ferridriver pads frames smaller than the video with grey, so the
    // video takes the page's own size when the check sets one.
    let size = config.context.viewport.map_or((1280, 720), |v| (v.width, v.height));
    test["video"] = json!({ "mode": "on", "width": size.0, "height": size.1 });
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
  json!({
    "test": test,
    "scripting": {
      "allowEnv": names,
      "permissions": { "read": ["."], "write": ["./out"], "net": true, "sys": false },
    },
    "secrets": { "env": redacted },
    "extensions": { "paths": [format!("./{CONTEXT_EXTENSION}")] },
  })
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
  /// Whether each test's page is photographed as it ends.
  screenshot: bool,
  /// The extension written beside the script and loaded: the check API,
  /// and the automatic fixtures the run needs.
  extension: String,
  /// The project's storage state, written beside the script.
  storage_state: Option<&'a JobFile>,
  /// The browser context's `proxy` option: the check's own, the job's
  /// egress proxy, or the runner's from its environment.
  proxy: Option<serde_json::Value>,
}

/// The browser context's proxy for a job without one of its own.
pub(crate) fn browser_proxy(ctx: &Context) -> Option<serde_json::Value> {
  match &ctx.egress {
    Some(egress) => Some(egress.context_proxy()),
    None => proxy_from_env(),
  }
}

/// The check's own proxy, its `{{NAME}}` placeholders filled in.
fn check_proxy(proxy: &ferricheck_core::browser::Proxy, secrets: &Secrets) -> serde_json::Value {
  let mut value = json!({ "server": secrets.render(&proxy.server) });
  for (key, field) in [
    ("bypass", &proxy.bypass),
    ("username", &proxy.username),
    ("password", &proxy.password),
  ] {
    if let Some(text) = field {
      value[key] = json!(secrets.render(text));
    }
  }
  value
}

const CONTEXT_EXTENSION: &str = "ferricheck-context.ts";
/// The project files a check names, as the job writes them beside its
/// script.
const STORAGE_STATE: &str = "storage-state.json";
const REPLAY: &str = "replay.har";
/// Where each test records its HAR archive, in its own output directory.
const RECORDED_HAR: &str = "network.har";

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

/// The ferridriver extension every browser check loads: the `check` API
/// over what `run` says of the run, and automatic fixtures, so the script
/// needs no change: the run's trace context on requests for the check's
/// trace hosts (third-party requests are left alone), and the HAR archives
/// a check replays and records.
fn context_extension(
  run: &RunFacts,
  trace: Option<(&TraceContext, &[String])>,
  replay: Option<&ferricheck_core::browser::HarReplay>,
  record: bool,
) -> String {
  let facts = json!({ "checkId": run.check_id, "attempt": run.attempt, "trial": run.trial });
  let mut extension = format!(
    "const ferricheckRun = {facts};\n{}",
    ferricheck_core::check_api::RUNTIME
  );
  let mut fixtures = Vec::new();
  if let Some((trace, hosts)) = trace {
    fixtures.push(trace_fixture(trace, hosts));
  }
  if replay.is_some() || record {
    fixtures.push(har_fixture(replay, record));
  }
  if !fixtures.is_empty() {
    let _ = write!(extension, "defineFixtures({{\n{}}});\n", fixtures.concat());
  }
  extension
}

fn trace_fixture(trace: &TraceContext, hosts: &[String]) -> String {
  let mut headers = json!({ "traceparent": trace.traceparent() });
  if let Some(state) = &trace.state {
    headers["tracestate"] = json!(state);
  }
  let patterns: Vec<String> = hosts.iter().map(|host| host_pattern(host)).collect();
  format!(
    r"  ferricheckTrace: [
    async ({{ context }}, use) => {{
      const headers = {headers};
      const hosts = {patterns}.map((source) => new RegExp(source));
      await context.route(
        (url) => hosts.some((host) => host.test(url.toString())),
        (route) => route.continue({{ headers: {{ ...route.request().headers(), ...headers }} }}),
      );
      await use(undefined);
    }},
    {{ auto: true }},
  ],
",
    patterns = serde_json::to_string(&patterns).unwrap_or_else(|_| "[]".to_owned()),
  )
}

/// Records each test's traffic into its own output directory and answers
/// from the project's archive. Routes added later are tried first, so the
/// archive answers before the recorder sees a request.
fn har_fixture(replay: Option<&ferricheck_core::browser::HarReplay>, record: bool) -> String {
  let mut body = String::new();
  if record {
    let _ = writeln!(
      body,
      "      await context.routeFromHAR(testInfo.outputPath('{RECORDED_HAR}'), {{ update: true, updateContent: 'embed' }});"
    );
  }
  if let Some(replay) = replay {
    let mut options = json!({ "notFound": replay.not_found.as_str() });
    if let Some(url) = &replay.url {
      options["url"] = json!(url);
    }
    let _ = writeln!(body, "      await context.routeFromHAR('./{REPLAY}', {options});");
  }
  format!(
    r"  ferricheckHar: [
    async ({{ context, testInfo }}, use) => {{
{body}      await use(undefined);
    }},
    {{ auto: true }},
  ],
"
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
  let mut permissions: Vec<&str> = context.permissions.iter().map(|p| p.as_str()).collect();
  if let Some(geo) = context.geolocation {
    let mut position = json!({ "latitude": geo.latitude, "longitude": geo.longitude });
    if let Some(accuracy) = geo.accuracy {
      position["accuracy"] = json!(accuracy);
    }
    set("geolocation", position);
    if !permissions.contains(&"geolocation") {
      permissions.push("geolocation");
    }
  }
  if !permissions.is_empty() {
    set("permissions", json!(permissions));
  }
  if let Some(motion) = context.reduced_motion {
    set("reducedMotion", json!(motion.as_str()));
  }
  if context.offline {
    set("offline", json!(true));
  }
  if let Some(agent) = &context.user_agent {
    set("userAgent", json!(secrets.render(agent)));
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
  /// The process's end of the pipe [`Ferridriver::tie`] made, when it did.
  input: Option<std::io::PipeReader>,
}

impl Ferridriver {
  fn new(program: impl Into<PathBuf>, dir: &Path) -> Self {
    Self {
      program: program.into(),
      dir: dir.to_path_buf(),
      args: Vec::new(),
      env: Vec::new(),
      sandbox: None,
      input: None,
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

  /// Ties a long-lived process to the runner: its standard input becomes a
  /// pipe whose other end the runner holds, which the system closes when the
  /// runner exits however it does, and `--exit-with-stdin` ends the process
  /// then, browsers and all. Dropping the returned end ends it on purpose.
  /// In a sandbox nothing is needed, and `None` comes back: the container
  /// ends with the runner, and the sandbox's own input carries the
  /// environment.
  pub(crate) fn tie(&mut self) -> std::io::Result<Option<std::io::PipeWriter>> {
    if self.sandbox.is_some() {
      return Ok(None);
    }
    let (reader, writer) = std::io::pipe()?;
    self.input = Some(reader);
    self.arg("--exit-with-stdin");
    Ok(Some(writer))
  }

  /// The process to spawn, its output piped and its input closed unless
  /// [`Ferridriver::tie`] gave it a pipe.
  pub(crate) fn command(&self) -> std::io::Result<Command> {
    if let Some(container) = &self.sandbox {
      return container.exec(&self.dir, &self.env, "ferridriver", &self.args);
    }
    let mut command = Command::new(&self.program);
    // A group of its own, which the browsers it launches join, so stopping
    // the job stops them too.
    #[cfg(unix)]
    command.process_group(0);
    command
      .current_dir(&self.dir)
      .env_clear()
      .envs(self.env.iter().map(|(key, value)| (key, value)))
      .args(&self.args)
      .stdin(match &self.input {
        Some(input) => Stdio::from(input.try_clone()?),
        None => Stdio::null(),
      })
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
  // Release Firefox takes ferridriver's dummy remote-settings server only
  // with this set; without it Firefox asks Mozilla's through the job's
  // proxy before the BiDi session exists, and the proxy's 407 can hold the
  // session's start for a minute.
  command.env("MOZ_REMOTE_SETTINGS_DEVTOOLS", "1");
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
    .map_err(|e| platform(format!("Could not start ferridriver: {e}")))?;
  let group = ferridriver
    .sandbox
    .is_none()
    .then(|| child.id().map(crate::groups::Group::track))
    .flatten();
  let mut stdout = child.stdout.take().ok_or_else(|| platform("No stdout".to_owned()))?;
  let mut stderr = child.stderr.take().ok_or_else(|| platform("No stderr".to_owned()))?;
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
    Ok((Err(error), _) | (_, Err(error))) => Err(platform(format!("Ferridriver I/O failed: {error}"))),
    Err(cancelled) => {
      stop_child(&mut child, group.as_ref()).await;
      if cancelled {
        Err(platform("The job was taken away before it finished".to_owned()))
      } else {
        Err((
          ErrorCause::Check,
          format!("The browser check did not finish within {} s", limit.as_secs()),
        ))
      }
    },
  }
}

/// SIGTERM, then SIGKILL once [`super::STOP_GRACE`] has passed: to the
/// whole group when there is one, so the browsers go with ferridriver.
async fn stop_child(child: &mut tokio::process::Child, group: Option<&crate::groups::Group>) {
  if let Some(group) = group {
    group.terminate();
    if tokio::time::timeout(super::STOP_GRACE, child.wait()).await.is_err() {
      group.kill();
      let _ = child.kill().await;
    }
    return;
  }
  #[cfg(unix)]
  if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
    let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
    if tokio::time::timeout(super::STOP_GRACE, child.wait()).await.is_ok() {
      return;
    }
  }
  let _ = child.kill().await;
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
fn launch_for<'a>(config: &BrowserConfig, ctx: &Context, secrets: &Secrets, extras: &Extras<'a>) -> Launch<'a> {
  let trace = extras
    .trace
    .filter(|_| !config.trace_hosts.is_empty())
    .map(|trace| (trace, config.trace_hosts.as_slice()));
  let proxy = match &config.context.proxy {
    Some(proxy) => Some(check_proxy(proxy, secrets)),
    None => browser_proxy(ctx),
  };
  Launch {
    visual: extras.visual,
    video: extras.capture.video != Keep::Never,
    screenshot: extras.capture.screenshot != Keep::Never,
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
  }
}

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
  let launch = launch_for(config, ctx, secrets, &extras);
  let Extras {
    capture, live, files, ..
  } = extras;
  let started = Instant::now();
  let dir = job_dir(ctx, job);
  let settings = config_json(config, timeout, secrets, &launch).to_string();
  let job_files = match prepare(ctx, job, config, &settings, &launch.extension, files).await {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(elapsed_ms(started), format!("Could not prepare the run: {error}")),
  };
  let listing = match list(ctx, &dir, secrets).await {
    Ok(listing) => listing,
    Err(outcome) => return *outcome,
  };
  if listing.tests.is_empty() {
    return nothing_listed(config.style, elapsed_ms(started));
  }
  let tests: Vec<UnitTest> = listing.tests.iter().map(UnitTest::from).collect();
  if let Err(error) = write_test_list(&dir, &tests).await {
    return Outcome::platform_error(elapsed_ms(started), format!("Could not prepare the run: {error}"));
  }
  let stream_file = dir.join(STREAM);
  let command = test_command(ctx, &dir, secrets, &stream_file);
  let (done, finished) = tokio::sync::watch::channel(false);
  let events = Events::new(&tests, secrets.clone());
  let follower = tokio::spawn(follow(
    stream_file,
    job_files.clone(),
    events,
    secrets.clone(),
    live,
    finished,
  ));
  // Each browser runs the script in turn, each within the check's timeout.
  let browsers = u32::try_from(config.targets().len()).unwrap_or(1);
  let limit = (timeout * browsers + STARTUP_GRACE).saturating_sub(started.elapsed());
  let ended = run_child(command, limit, MAX_LOG).await;
  let _ = done.send(true);
  let streamed = follower.await.unwrap_or_default();
  let finished = match ended {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  let log = secrets.redact(&format!("{}{}", finished.stdout, finished.stderr));
  if let Some(outcome) = without_results(&finished, &streamed, duration, &log) {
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
    tests: listing.tests,
    finished: streamed.finished,
  });
  outcome
}

/// The outcome of a run that ended without results to judge: ferridriver
/// stopped by the machine, or nothing reported at all.
fn without_results(finished: &Finished, streamed: &Streamed, duration: u32, log: &str) -> Option<Outcome> {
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
    // A clean exit that ran nothing is ferridriver's fault; a failed one is
    // most often a script that throws as it loads.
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

/// The tests to run, by stable id, where `ferridriver test --test-list`
/// reads them.
async fn write_test_list(dir: &Path, tests: &[UnitTest]) -> std::io::Result<()> {
  let ids: Vec<&str> = tests.iter().map(|test| test.stable_id.as_str()).collect();
  tokio::fs::write(dir.join(TEST_LIST), format!("{}\n", ids.join("\n"))).await
}

/// A listing with no tests: a test file that declares none is the check's
/// fault, and a plain script, always one test, listed as none means a
/// ferridriver from before plain scripts.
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
  }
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
      Err(failed(ErrorCause::Check, "The script could not run"))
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
  files: JobFiles,
  mut events: Events,
  secrets: Secrets,
  live: Option<tokio::sync::watch::Sender<Vec<LiveStep>>>,
  mut done: tokio::sync::watch::Receiver<bool>,
) -> Streamed {
  let mut tail = Tail::new(path, files.clone());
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
        "test-finished" => {
          let mut event = event;
          let key = streamed.finished.len().to_string();
          files
            .take_attachments(&key, &mut event.event["outcome"], &[RECORDED_HAR])
            .await;
          streamed.finished.push(event);
        },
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
  style: ScriptStyle,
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
      plain: style == ScriptStyle::Script,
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
    keep_each(collected, "video", Kept::Video, &mut outcome.files);
  }
  let photographed =
    capture.screenshot.keeps(failed) && keep_each(collected, SCREENSHOT, Kept::Screenshot, &mut outcome.files) > 0;
  if capture.har.keeps(failed) {
    keep_hars(collected, secrets, out, &mut outcome.files).await;
  }
  if failed && evidence.frames.is_empty() && !photographed && capture.screenshot != Keep::Never {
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
  (outcome.detail.metrics, outcome.detail.notes) = recorded(collected, secrets);
  outcome.detail.steps = evidence.steps;
  outcome.detail.page_errors = evidence.page_errors;
  outcome.detail.counts = Some(evidence.counts);
}

/// Every budget the recorded metrics break, or name and nobody recorded,
/// in one sentence each.
fn over_budget(budgets: &[ferricheck_core::MetricBudget], metrics: &[ScriptMetric]) -> Option<String> {
  let breaches: Vec<String> = budgets
    .iter()
    .flat_map(|budget| {
      let recorded: Vec<&ScriptMetric> = metrics.iter().filter(|m| m.name == budget.name).collect();
      if recorded.is_empty() {
        return vec![format!(
          "check.metric(\"{}\") was not recorded, and a budget names it",
          budget.name
        )];
      }
      recorded
        .into_iter()
        .filter_map(|metric| {
          let breach = budget.breach(metric.value, metric.unit.as_deref())?;
          Some(match &metric.test {
            Some(test) => format!("{test}: {breach}"),
            None => breach,
          })
        })
        .collect()
    })
    .collect();
  (!breaches.is_empty()).then(|| breaches.join("; "))
}

/// What the tests recorded through the check API, each named by its test
/// when the run has several. Names and values were redacted with the rest
/// of the event, but as JSON inside a string, whose escapes can hide a
/// secret from that pass, so they are redacted again once parsed.
fn recorded(collected: &[Collected], secrets: &Secrets) -> (Vec<ScriptMetric>, Vec<ScriptNote>) {
  let several = collected.len() > 1;
  let (mut metrics, mut notes) = (Vec::new(), Vec::new());
  for test in collected {
    let title = several.then_some(test.outcome.title.as_str());
    let (test_metrics, test_notes) = check_api::recorded(&test.annotations, title);
    metrics.extend(test_metrics.into_iter().map(|metric| ScriptMetric {
      name: secrets.redact(&metric.name),
      unit: metric.unit.map(|unit| secrets.redact(&unit)),
      ..metric
    }));
    notes.extend(test_notes.into_iter().map(|note| ScriptNote {
      name: secrets.redact(&note.name),
      value: secrets.redact(&note.value),
      ..note
    }));
  }
  (metrics, notes)
}

/// ferridriver's name for the screenshot it takes as a test ends, whatever
/// the test's outcome.
const SCREENSHOT: &str = "screenshot-on-failure";

/// What [`keep_each`] keeps of a test's attachments.
#[derive(Clone, Copy)]
enum Kept {
  Video,
  Screenshot,
}

impl Kept {
  const fn stem(self) -> &'static str {
    match self {
      Self::Video => "video",
      Self::Screenshot => "screenshot",
    }
  }

  const fn default_ext(self) -> &'static str {
    match self {
      Self::Video => "webm",
      Self::Screenshot => "png",
    }
  }

  fn content_type(self, ext: &str) -> &'static str {
    match (self, ext) {
      (Self::Video, "mp4") => "video/mp4",
      (Self::Video, _) => "video/webm",
      (Self::Screenshot, "jpeg" | "jpg") => "image/jpeg",
      (Self::Screenshot, _) => "image/png",
    }
  }

  const fn kind(self) -> ArtifactKind {
    match self {
      Self::Video => ArtifactKind::Video,
      Self::Screenshot => ArtifactKind::Screenshot,
    }
  }
}

/// Each test's attachment called `attachment`, named `video.webm` when only
/// one test has one and `video-2.webm` among several, for the attempt it
/// came from. Returns how many it kept.
fn keep_each(collected: &[Collected], attachment: &str, kept: Kept, files: &mut Vec<LocalFile>) -> usize {
  let found: Vec<(usize, &Collected, &Attachment)> = collected
    .iter()
    .enumerate()
    .filter_map(|(index, test)| test.attachment(attachment).map(|file| (index, test, file)))
    .collect();
  let several = found.len() > 1;
  for (index, test, file) in &found {
    let ext = file
      .path
      .extension()
      .and_then(|e| e.to_str())
      .map_or_else(|| kept.default_ext().to_owned(), str::to_ascii_lowercase);
    files.push(LocalFile {
      name: if several {
        format!("{}-{}.{ext}", kept.stem(), index + 1)
      } else {
        format!("{}.{ext}", kept.stem())
      },
      path: file.path.clone(),
      content_type: kept.content_type(&ext),
      kind: kept.kind(),
      owner: Some(test.owner(Some(file))),
    });
  }
  found.len()
}

/// Each test's recorded HAR archive, with the job's secrets and every
/// credential header and cookie taken out of every request and response it
/// holds. An archive that is not JSON cannot be checked, and is not kept.
async fn keep_hars(collected: &[Collected], secrets: &Secrets, out: &Path, files: &mut Vec<LocalFile>) {
  let mut archives = Vec::new();
  for (index, test) in collected.iter().enumerate() {
    let Some(dir) = test.attachments.iter().find_map(|a| a.path.parent()) else {
      continue;
    };
    if let Ok(text) = tokio::fs::read_to_string(dir.join(RECORDED_HAR)).await {
      archives.push((index, test, text));
    }
  }
  let several = archives.len() > 1;
  for (index, test, text) in archives {
    let name = if several {
      format!("network-{}.har", index + 1)
    } else {
      "network.har".to_owned()
    };
    let Ok(mut har) = serde_json::from_str::<serde_json::Value>(&text) else {
      tracing::warn!(file = name, "a recorded HAR archive is not JSON; not keeping it");
      continue;
    };
    ferridriver_trace::redact::redact_har(&mut har, secrets.redactor());
    let target = out.join(&name);
    if tokio::fs::write(&target, har.to_string()).await.is_ok() {
      files.push(LocalFile {
        name,
        path: target,
        content_type: "application/json",
        kind: ArtifactKind::Har,
        owner: Some(test.owner(None)),
      });
    }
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

async fn prepare(
  ctx: &Context,
  job: Uuid,
  check: &BrowserConfig,
  config: &str,
  extension: &str,
  files: &[JobFile],
) -> std::io::Result<JobFiles> {
  let dir = &job_dir(ctx, job);
  tokio::fs::create_dir_all(dir).await?;
  tokio::fs::write(dir.join(check.style.file_name()), &check.script).await?;
  tokio::fs::write(dir.join(CONTEXT_EXTENSION), extension).await?;
  for file in files {
    let name = match file.kind {
      BrowserFileKind::StorageState => STORAGE_STATE,
      BrowserFileKind::Har => REPLAY,
    };
    tokio::fs::write(dir.join(name), &file.content).await?;
  }
  tokio::fs::write(dir.join("ferridriver.json"), config).await?;
  JobFiles::new(&ctx.work_dir, job, dir).await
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
  /// What the script recorded through the check API, among the rest.
  annotations: Vec<serde_json::Value>,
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
      let listed = finished
        .stable_id
        .as_ref()
        .and_then(|id| listing.tests.iter().find(|test| &test.stable_id == id));
      let titles: Vec<String> = listed
        .map(|test| test.title_path.iter().skip(1).cloned().collect())
        .or_else(|| TestKey::of_event(&outcome["test_id"], "").map(|key| key.titles))
        .unwrap_or_default();
      // A check on several browsers runs each test once per browser.
      let title = match listed.map(|test| test.project.as_str()).filter(|p| !p.is_empty()) {
        Some(browser) => format!("[{browser}] {}", titles.join(" › ")),
        None => titles.join(" › "),
      };
      let error = outcome["error"]["message"].as_str().map(str::to_owned);
      Collected {
        event,
        outcome: TestOutcome {
          title,
          status: outcome["status"].as_str().unwrap_or("failed").to_owned(),
          duration_ms: outcome["duration_ms"]
            .as_u64()
            .map_or(0, |ms| u32::try_from(ms).unwrap_or(u32::MAX)),
          error: error.clone(),
        },
        error,
        annotations: outcome["annotations"].as_array().cloned().unwrap_or_default(),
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
  use super::*;
  use ferricheck_core::BrowserName;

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
}
