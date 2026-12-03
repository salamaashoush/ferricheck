//! Ferridriver config generation: project defaults, browser proxy wiring,
//! context options, and injected trace/HAR fixtures.

use std::fmt::Write as _;
use std::time::Duration;

use ferricheck_core::browser::JobFile;
use ferricheck_core::{BrowserConfig, BrowserContext, Network, ScriptStyle, TraceContext};
use serde_json::json;

use super::RunFacts;
use crate::exec::Context;
use crate::secrets::Secrets;

/// The run's ferridriver config. The script's realm reads only its own
/// directory, writes only its output, and sees exactly the secrets and
/// variables the job carries in `process.env`; ferridriver also redacts the
/// secrets from the trace, the report and the error context it writes.
/// Written as JSON so values a check's owner typed (headers, a base URL)
/// arrive escaped.
pub(super) fn config_json(
  config: &BrowserConfig,
  timeout: Duration,
  secrets: &Secrets,
  launch: &Launch<'_>,
) -> serde_json::Value {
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
    ScriptStyle::Bdd => test["features"] = json!([file]),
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
  let needs_extension =
    config.style != ScriptStyle::Bdd || !config.trace_hosts.is_empty() || config.context.har.is_some() || launch.har;
  let mut root = json!({
    "test": test,
    "scripting": {
      "allowEnv": names,
      "permissions": { "read": ["."], "write": ["./out"], "net": true, "sys": false },
    },
    "secrets": { "env": redacted },
  });
  if needs_extension {
    root["extensions"] = json!({ "paths": [format!("./{CONTEXT_EXTENSION}")] });
  }
  root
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
pub(super) struct Launch<'a> {
  /// How its screenshots are compared, when the job compares any.
  pub(super) visual: Option<&'a crate::exec::visual::Prepared>,
  pub(super) video: bool,
  /// Whether each test's page is photographed as it ends.
  pub(super) screenshot: bool,
  /// Whether each test records a HAR archive.
  pub(super) har: bool,
  /// The extension written beside the script and loaded: the check API,
  /// and the automatic fixtures the run needs.
  pub(super) extension: String,
  /// The project's storage state, written beside the script.
  pub(super) storage_state: Option<&'a JobFile>,
  /// The browser context's `proxy` option: the check's own, the job's
  /// egress proxy, or the runner's from its environment.
  pub(super) proxy: Option<serde_json::Value>,
}

/// The browser context's proxy for a job without one of its own.
pub(crate) fn browser_proxy(ctx: &Context) -> Option<serde_json::Value> {
  match &ctx.egress {
    Some(egress) => Some(egress.context_proxy()),
    None => proxy_from_env(),
  }
}

/// The check's own proxy, its `{{NAME}}` placeholders filled in.
pub(super) fn check_proxy(proxy: &ferricheck_core::browser::Proxy, secrets: &Secrets) -> serde_json::Value {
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

pub(super) const CONTEXT_EXTENSION: &str = "ferricheck-context.ts";
/// The project files a check names, as the job writes them beside its
/// script.
pub(super) const STORAGE_STATE: &str = "storage-state.json";
pub(super) const REPLAY: &str = "replay.har";
/// Where each test records its HAR archive, in its own output directory.
pub(super) const RECORDED_HAR: &str = "network.har";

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
pub(super) fn context_extension(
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
pub(super) fn host_pattern(host: &str) -> String {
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
