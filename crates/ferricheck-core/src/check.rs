use serde::{Deserialize, Serialize};

use crate::assertion::{Assertion, Comparison, Source};
use crate::model::CheckKind;
use crate::tls::TlsOptions;

pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", content = "config", rename_all = "snake_case")]
pub enum CheckConfig {
  Http(HttpConfig),
  Tcp(TcpConfig),
  Browser(Box<BrowserConfig>),
  Performance(PerformanceConfig),
  Heartbeat(HeartbeatConfig),
  Dns(DnsConfig),
  Ssl(SslConfig),
  Multistep(MultistepConfig),
  Accessibility(crate::accessibility::AccessibilityConfig),
  Audit(crate::audit::AuditConfig),
  Heap(crate::heap::HeapConfig),
  Mcp(crate::mcp_check::McpCheckConfig),
  Llm(crate::llm_check::LlmCheckConfig),
  Webmcp(crate::webmcp_check::WebmcpCheckConfig),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Header {
  pub name: String,
  pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HttpConfig {
  #[serde(default = "default_method")]
  pub method: String,
  /// May reference secrets as `{{NAME}}`, as may headers and body.
  pub url: String,
  #[serde(default)]
  pub headers: Vec<Header>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub body: Option<String>,
  #[serde(default = "yes")]
  pub follow_redirects: bool,
  #[serde(default = "yes")]
  pub verify_tls: bool,
  #[serde(default = "default_assertions")]
  pub assertions: Vec<Assertion>,
  /// A private CA to trust and a client certificate to present. In a
  /// multistep check, a step's own options win over the check's.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

/// Opens a TCP connection, optionally writes a payload, and judges what the
/// server sends back and how long it all took. Opening the connection is
/// the check; assertions add to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TcpConfig {
  pub host: String,
  pub port: u16,
  /// Written once connected: `PING\r\n`. `{{NAME}}` fills in a secret, and
  /// `\r`, `\n`, `\t`, `\0`, `\\` and `\xHH` stand for those bytes.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub send: Option<String>,
  /// An assertion on the response makes the runner read what the server
  /// sends, until it closes the connection or goes quiet.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<Assertion>,
}

pub const MAX_TCP_PAYLOAD_BYTES: usize = 16 * 1024;

impl TcpConfig {
  /// Whether any assertion reads what the server sent.
  #[must_use]
  pub fn reads_response(&self) -> bool {
    self
      .assertions
      .iter()
      .any(|a| matches!(a.source, Source::Response | Source::ResponseBytes))
  }

  /// The bytes to write, escapes decoded and each `{{NAME}}` replaced by
  /// what `fill` gives for it, or left as written when it gives nothing. A
  /// filled-in value is sent as it is, never unescaped.
  pub fn payload(&self, fill: impl Fn(&str) -> Option<String>) -> Result<Vec<u8>, String> {
    let Some(template) = &self.send else {
      return Ok(Vec::new());
    };
    let mut bytes = Vec::with_capacity(template.len());
    let mut rest = template.as_str();
    while let Some(start) = rest.find("{{") {
      unescape(&rest[..start], &mut bytes)?;
      let after = &rest[start + 2..];
      let Some(end) = after.find("}}") else {
        unescape(&rest[start..], &mut bytes)?;
        rest = "";
        break;
      };
      match fill(after[..end].trim()) {
        Some(value) => bytes.extend_from_slice(value.as_bytes()),
        None => bytes.extend_from_slice(&rest.as_bytes()[start..start + 2 + end + 2]),
      }
      rest = &after[end + 2..];
    }
    unescape(rest, &mut bytes)?;
    Ok(bytes)
  }
}

impl TcpConfig {
  fn validate(&mut self) -> Result<(), ConfigError> {
    self.host = self.host.trim().to_owned();
    if self.host.is_empty() {
      return Err(ConfigError::EmptyHost);
    }
    if self.host.contains(char::is_whitespace) || self.host.contains('/') {
      return Err(ConfigError::Invalid {
        field: "config.host".to_owned(),
        message: "the host is a name or an address, such as db.example.com, without a scheme or path".to_owned(),
      });
    }
    if self.port == 0 {
      return Err(ConfigError::Invalid {
        field: "config.port".to_owned(),
        message: "the port is between 1 and 65535".to_owned(),
      });
    }
    if self.send.as_deref().is_some_and(str::is_empty) {
      self.send = None;
    }
    let payload = self
      .payload(|_| Some(String::new()))
      .map_err(|message| ConfigError::Invalid {
        field: "config.send".to_owned(),
        message,
      })?;
    if payload.len() > MAX_TCP_PAYLOAD_BYTES {
      return Err(ConfigError::Invalid {
        field: "config.send".to_owned(),
        message: format!("the payload is larger than {MAX_TCP_PAYLOAD_BYTES} bytes"),
      });
    }
    check_assertions(&self.assertions, TCP_SOURCES, "config.assertions")
  }
}

/// Appends `text` with its backslash escapes decoded.
fn unescape(text: &str, out: &mut Vec<u8>) -> Result<(), String> {
  let mut chars = text.chars();
  while let Some(c) = chars.next() {
    if c != '\\' {
      let mut buf = [0; 4];
      out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
      continue;
    }
    match chars.next() {
      Some('r') => out.push(b'\r'),
      Some('n') => out.push(b'\n'),
      Some('t') => out.push(b'\t'),
      Some('0') => out.push(0),
      Some('\\') => out.push(b'\\'),
      Some('x') => {
        let hex: String = chars.by_ref().take(2).collect();
        if hex.len() != 2 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
          return Err(format!("\\x{hex} is not a byte; write two hex digits, as \\x0d"));
        }
        out.push(u8::from_str_radix(&hex, 16).map_err(|e| e.to_string())?);
      },
      Some(other) => return Err(format!("\\{other} is not an escape; write \\\\ for a backslash")),
      None => return Err("the payload ends in a lone backslash; write \\\\ for one".to_owned()),
    }
  }
  Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BrowserName {
  #[default]
  Chromium,
  Firefox,
  Webkit,
  Lightpanda,
}

impl BrowserName {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Chromium => "chromium",
      Self::Firefox => "firefox",
      Self::Webkit => "webkit",
      Self::Lightpanda => "lightpanda",
    }
  }

  pub const ALL: [Self; 4] = [Self::Chromium, Self::Firefox, Self::Webkit, Self::Lightpanda];
}

impl std::str::FromStr for BrowserName {
  type Err = crate::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    Self::ALL
      .into_iter()
      .find(|name| name.as_str() == s)
      .ok_or_else(|| crate::model::UnknownVariant {
        kind: "BrowserName",
        value: s.to_owned(),
      })
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserConfig {
  /// A plain script whose top level is the check, or a ferridriver test
  /// file, as `style` says.
  pub script: String,
  /// How `script` is written. Absent is a test file, which every check
  /// saved before plain scripts is.
  #[serde(default, skip_serializing_if = "ScriptStyle::is_test")]
  pub style: ScriptStyle,
  #[serde(default)]
  pub browser: BrowserName,
  /// Runs the script on each of these browsers in one run, every test a
  /// result per browser; the run fails when any of them does. Empty runs on
  /// `browser` alone. Saved with `browser` as the first of them.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub browsers: Vec<BrowserName>,
  #[serde(default)]
  pub capture: crate::capture::CapturePolicy,
  #[serde(default, skip_serializing_if = "BrowserContext::is_empty")]
  pub context: BrowserContext,
  /// A private CA the browser trusts and a client certificate it presents.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
  /// Hosts whose requests carry the run's `traceparent`; `*.example.com`
  /// covers subdomains. Third-party hosts never receive it.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub trace_hosts: Vec<String>,
  /// Defaults for the script's `toHaveScreenshot` calls and what a visual
  /// change does to the run.
  #[serde(default, skip_serializing_if = "crate::visual::VisualOptions::is_default")]
  pub visual: crate::visual::VisualOptions,
  /// Bounds on what the script records with `check.metric`: a run whose
  /// tests passed fails when a value is outside its budget, or a budgeted
  /// name was not recorded.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub metric_budgets: Vec<MetricBudget>,
}

/// The values a `check.metric` name may take.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MetricBudget {
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max: Option<f64>,
}

/// The most metric budgets one check holds.
pub const MAX_METRIC_BUDGETS: usize = 50;

impl MetricBudget {
  /// Why `value` is outside the budget, if it is.
  #[must_use]
  pub fn breach(&self, value: f64, unit: Option<&str>) -> Option<String> {
    let shown = |n: f64| match unit {
      Some(unit) => format!("{n} {unit}"),
      None => n.to_string(),
    };
    if let Some(max) = self.max.filter(|max| value > *max) {
      return Some(format!(
        "check.metric(\"{}\") was {}, over its budget of {}",
        self.name,
        shown(value),
        shown(max)
      ));
    }
    self.min.filter(|min| value < *min).map(|min| {
      format!(
        "check.metric(\"{}\") was {}, under its budget of {}",
        self.name,
        shown(value),
        shown(min)
      )
    })
  }
}

fn validate_metric_budgets(budgets: &mut [MetricBudget]) -> Result<(), ConfigError> {
  let invalid = |message: String| ConfigError::Invalid {
    field: "config.metricBudgets".to_owned(),
    message,
  };
  if budgets.len() > MAX_METRIC_BUDGETS {
    return Err(invalid(format!(
      "a check holds at most {MAX_METRIC_BUDGETS} metric budgets"
    )));
  }
  for budget in budgets.iter_mut() {
    budget.name = budget.name.trim().to_owned();
    if budget.name.is_empty() || budget.name.len() > 100 {
      return Err(invalid(
        "a budget names the metric, in at most 100 characters".to_owned(),
      ));
    }
    let bounds = [budget.min, budget.max];
    if bounds.iter().all(Option::is_none) || bounds.iter().flatten().any(|bound| !bound.is_finite()) {
      return Err(invalid(format!("{} needs a finite min, max or both", budget.name)));
    }
    if let (Some(min), Some(max)) = (budget.min, budget.max)
      && min > max
    {
      return Err(invalid(format!("{} has a min above its max", budget.name)));
    }
  }
  if let Some(twice) = budgets
    .iter()
    .enumerate()
    .find(|(i, budget)| budgets[..*i].iter().any(|other| other.name == budget.name))
  {
    return Err(invalid(format!("{} has two budgets", twice.1.name)));
  }
  Ok(())
}

/// How a browser check's script is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ScriptStyle {
  /// `import { test, expect } from '@ferridriver/test'` and one or more
  /// `test(...)` calls, each a test of the check.
  #[default]
  Test,
  /// Top-level code, `page`, `context`, `browser`, `request`, `expect` and
  /// `test` in scope: one test, whose steps are the script's calls.
  Script,
  /// Gherkin `.feature` scenarios run via `ferridriver bdd`.
  Bdd,
}

impl ScriptStyle {
  #[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
  )]
  #[must_use]
  pub const fn is_test(&self) -> bool {
    matches!(self, Self::Test)
  }

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Test => "test",
      Self::Script => "script",
      Self::Bdd => "bdd",
    }
  }

  /// The file the runner writes the script to.
  #[must_use]
  pub const fn file_name(self) -> &'static str {
    match self {
      Self::Test => "check.test.ts",
      Self::Script => "check.ts",
      Self::Bdd => "check.feature",
    }
  }
}

impl std::str::FromStr for ScriptStyle {
  type Err = crate::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "test" => Ok(Self::Test),
      "script" => Ok(Self::Script),
      "bdd" => Ok(Self::Bdd),
      _ => Err(crate::model::UnknownVariant {
        kind: "ScriptStyle",
        value: s.to_owned(),
      }),
    }
  }
}

impl BrowserConfig {
  /// The browsers a run launches, in a fixed order.
  #[must_use]
  pub fn targets(&self) -> Vec<BrowserName> {
    if self.browsers.is_empty() {
      vec![self.browser]
    } else {
      self.browsers.clone()
    }
  }

  /// `browsers` in a fixed order without repeats, `browser` the first of
  /// them, and a list of one saved as `browser` alone.
  fn normalize_browsers(&mut self) {
    let chosen: Vec<BrowserName> = BrowserName::ALL
      .into_iter()
      .filter(|browser| self.browsers.contains(browser))
      .collect();
    if let Some(first) = chosen.first() {
      self.browser = *first;
    }
    self.browsers = if chosen.len() > 1 { chosen } else { Vec::new() };
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Viewport {
  pub width: u32,
  pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Geolocation {
  pub latitude: f64,
  pub longitude: f64,
  /// Metres.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accuracy: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ColorScheme {
  Light,
  Dark,
}

impl ColorScheme {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Light => "light",
      Self::Dark => "dark",
    }
  }
}

/// The throttling presets Chrome's developer tools offer, with their
/// numbers, so a slow run here is one a developer can reproduce there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum NetworkPreset {
  #[serde(rename = "slow-3g")]
  Slow3g,
  #[serde(rename = "slow-4g")]
  Slow4g,
  #[serde(rename = "fast-4g")]
  Fast4g,
}

impl NetworkPreset {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Slow3g => "slow-3g",
      Self::Slow4g => "slow-4g",
      Self::Fast4g => "fast-4g",
    }
  }
}

/// The network a browser check's page is throttled to: a preset, or added
/// latency and bandwidth caps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Network {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub preset: Option<NetworkPreset>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub latency_ms: Option<u32>,
  /// Kilobits per second.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub download_kbps: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub upload_kbps: Option<u32>,
}

impl Network {
  fn validate(&self) -> Result<(), ConfigError> {
    let invalid = |message: &str| ConfigError::Invalid {
      field: "config.context.network".to_owned(),
      message: message.to_owned(),
    };
    let custom = self.latency_ms.is_some() || self.download_kbps.is_some() || self.upload_kbps.is_some();
    if self.preset.is_some() && custom {
      return Err(invalid("choose a preset or your own numbers, not both"));
    }
    if self.preset.is_none() && !custom {
      return Err(invalid("choose a preset or set a latency or bandwidth"));
    }
    if self.latency_ms.is_some_and(|ms| ms > 10_000) {
      return Err(invalid("latency is at most 10000 ms"));
    }
    if [self.download_kbps, self.upload_kbps]
      .into_iter()
      .flatten()
      .any(|kbps| !(10..=1_000_000).contains(&kbps))
    {
      return Err(invalid("bandwidth is between 10 and 1000000 kbit/s"));
    }
    Ok(())
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
  pub username: String,
  /// Usually `{{SECRET_NAME}}`.
  pub password: String,
}

/// The browser context a browser check's page opens in: Playwright's `use`
/// options. Text fields may reference secrets as `{{NAME}}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserContext {
  /// A name from Playwright's device registry (`GET /api/v1/editor/devices`):
  /// viewport, user agent, touch and scale factor together.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  /// Overrides the device's viewport.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// A BCP 47 tag such as `en-GB`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  /// An IANA zone such as `Europe/Berlin`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone: Option<String>,
  /// Also grants the page the geolocation permission.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geolocation: Option<Geolocation>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<ColorScheme>,
  /// Where `page.goto('/path')` resolves, so one script can watch staging
  /// and production.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
  /// Sent with every request the page makes.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_headers: Vec<Header>,
  /// HTTP authentication the browser answers with.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub http_credentials: Option<Credentials>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub ignore_https_errors: bool,
  /// Chromium only.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub network: Option<Network>,
  /// How many times slower the page's CPU runs, from 2 to 20. Chromium only.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cpu_slowdown: Option<u8>,
  /// `prefers-reduced-motion` as the page sees it. Not on Firefox.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reduced_motion: Option<crate::browser::ReducedMotion>,
  /// Granted to every page without a prompt.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub permissions: Vec<crate::browser::Permission>,
  /// The page has no network: `navigator.onLine` is false and every
  /// request fails, so a check can watch an offline mode.
  #[serde(default, skip_serializing_if = "is_false")]
  pub offline: bool,
  /// Replaces the browser's user agent, and the device's.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  /// The name of one of the project's storage states: the page starts with
  /// its cookies and local storage, signed in without a sign-in step.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub storage_state: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub har: Option<crate::browser::HarReplay>,
  /// Only where the runner sends browser traffic out itself: a sandbox, a
  /// tunnel or an egress proxy carries it instead.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<crate::browser::Proxy>,
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

impl BrowserContext {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }

  fn validate(&mut self) -> Result<(), ConfigError> {
    let blank = |value: &mut Option<String>| {
      if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
        *value = None;
      }
    };
    blank(&mut self.device);
    blank(&mut self.locale);
    blank(&mut self.timezone);
    blank(&mut self.base_url);
    blank(&mut self.user_agent);
    blank(&mut self.storage_state);
    self.extra_headers.retain(|header| !header.name.trim().is_empty());
    if self
      .viewport
      .is_some_and(|v| !(200..=4096).contains(&v.width) || !(200..=4096).contains(&v.height))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.viewport".to_owned(),
        message: "the viewport is between 200 and 4096 pixels each way".to_owned(),
      });
    }
    if let Some(geo) = self.geolocation
      && (!(-90.0..=90.0).contains(&geo.latitude)
        || !(-180.0..=180.0).contains(&geo.longitude)
        || geo.accuracy.is_some_and(|a| !a.is_finite() || a < 0.0))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.geolocation".to_owned(),
        message: "latitude is between -90 and 90, longitude between -180 and 180".to_owned(),
      });
    }
    if let Some(locale) = &self.locale
      && !locale
        .split('-')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.locale".to_owned(),
        message: format!("{locale} is not a locale such as en-GB"),
      });
    }
    if let Some(zone) = &self.timezone
      && (zone.contains(char::is_whitespace) || zone.len() > 64)
    {
      return Err(ConfigError::Invalid {
        field: "config.context.timezone".to_owned(),
        message: format!("{zone} is not a time zone such as Europe/Berlin"),
      });
    }
    if let Some(base) = &self.base_url {
      http_url(base).map_err(|reason| ConfigError::Invalid {
        field: "config.context.baseUrl".to_owned(),
        message: format!("invalid base URL: {reason}"),
      })?;
    }
    if let Some(header) = self.extra_headers.iter().find(|h| !is_token(h.name.trim())) {
      return Err(ConfigError::Invalid {
        field: "config.context.extraHeaders".to_owned(),
        message: format!("{} is not a valid header name", header.name),
      });
    }
    if let Some(network) = &self.network {
      network.validate()?;
    }
    if self.cpu_slowdown.is_some_and(|rate| !(2..=20).contains(&rate)) {
      return Err(ConfigError::Invalid {
        field: "config.context.cpuSlowdown".to_owned(),
        message: "the CPU slowdown is between 2 and 20 times".to_owned(),
      });
    }
    if let Some(agent) = &self.user_agent {
      crate::browser::validate_user_agent(agent)?;
    }
    if let Some(name) = &self.storage_state {
      crate::browser::validate_file_reference(name, "storageState")?;
    }
    if let Some(har) = &mut self.har {
      har.validate()?;
    }
    if let Some(proxy) = &mut self.proxy {
      proxy.validate()?;
    }
    if self.offline
      && self
        .har
        .as_ref()
        .is_some_and(|har| har.not_found == crate::browser::HarNotFound::Fallback)
    {
      return Err(ConfigError::Invalid {
        field: "config.context.har.notFound".to_owned(),
        message: "an offline page cannot fall back to the network".to_owned(),
      });
    }
    Ok(())
  }

  /// What each browser can emulate through ferridriver: throttling needs
  /// Chrome's debugging protocol, Firefox's `WebDriver` `BiDi` has no
  /// command for reduced motion, `WebKit` grants only some permissions, and
  /// Lightpanda has no CSS media-feature or offline emulation.
  fn check_browsers(&mut self, browsers: &[BrowserName]) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: &str| {
      Err(ConfigError::Invalid {
        field: format!("config.context.{field}"),
        message: message.to_owned(),
      })
    };
    if browsers.iter().any(|browser| *browser != BrowserName::Chromium) {
      if self.network.is_some() {
        return invalid("network", "throttling needs Chromium");
      }
      if self.cpu_slowdown.is_some() {
        return invalid("cpuSlowdown", "throttling needs Chromium");
      }
    }
    if browsers.contains(&BrowserName::Lightpanda) {
      if self.color_scheme.is_some() {
        return invalid(
          "colorScheme",
          "Lightpanda cannot emulate color scheme; drop Lightpanda or the setting",
        );
      }
      if self.reduced_motion.is_some() {
        return invalid(
          "reducedMotion",
          "Lightpanda cannot emulate reduced motion; drop Lightpanda or the setting",
        );
      }
      if self.offline {
        return invalid(
          "offline",
          "Lightpanda cannot emulate offline mode; drop Lightpanda or the setting",
        );
      }
    }
    if browsers.contains(&BrowserName::Firefox) && self.reduced_motion.is_some() {
      return invalid(
        "reducedMotion",
        "Firefox cannot emulate reduced motion; drop Firefox or the setting",
      );
    }
    crate::browser::validate_permissions(&mut self.permissions, browsers)
  }
}

/// An HTTP(S) URL once `{{NAME}}` placeholders are filled.
pub(crate) fn http_url(text: &str) -> Result<(), String> {
  // A URL led by a placeholder (`{{BASE_URL}}/health`) takes its scheme and
  // host from a value that may differ per environment; the runner checks
  // the URL it renders.
  if text.trim_start().starts_with("{{") {
    return Ok(());
  }
  let probe = text.replace("{{", "x").replace("}}", "x");
  let url = url::Url::parse(&probe).map_err(|e| e.to_string())?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(format!("scheme {} is not http or https", url.scheme()));
  }
  Ok(())
}

pub(crate) fn is_token(name: &str) -> bool {
  !name.is_empty()
    && name
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// What a page-load audit emulates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Device {
  #[default]
  Desktop,
  Mobile,
}

impl Device {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Desktop => "desktop",
      Self::Mobile => "mobile",
    }
  }
}

/// A page-load measurement a budget can cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Metric {
  /// Largest Contentful Paint, milliseconds.
  Lcp,
  /// First Contentful Paint, milliseconds.
  Fcp,
  /// Cumulative Layout Shift, unitless.
  Cls,
  /// Time to the document's first byte, milliseconds.
  Ttfb,
  /// The load event, milliseconds.
  Load,
  Requests,
  TransferBytes,
}

impl std::fmt::Display for Metric {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::Lcp => "LCP",
      Self::Fcp => "FCP",
      Self::Cls => "CLS",
      Self::Ttfb => "TTFB",
      Self::Load => "load",
      Self::Requests => "requests",
      Self::TransferBytes => "transfer size",
    })
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Budget {
  pub metric: Metric,
  /// The largest acceptable value, in the metric's unit.
  pub max: f64,
}

/// Loads a page in Chromium under a performance trace and judges Core Web
/// Vitals against budgets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PerformanceConfig {
  pub url: String,
  #[serde(default)]
  pub device: Device,
  /// Defaults to Google's "good" thresholds: LCP 2.5 s, CLS 0.1.
  #[serde(default = "default_budgets")]
  pub budgets: Vec<Budget>,
  /// Only `trace` applies: whether the `DevTools` performance trace is kept.
  #[serde(default)]
  pub capture: crate::capture::CapturePolicy,
}

fn default_budgets() -> Vec<Budget> {
  vec![
    Budget {
      metric: Metric::Lcp,
      max: 2500.0,
    },
    Budget {
      metric: Metric::Cls,
      max: 0.1,
    },
  ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatConfig {
  pub period_seconds: u32,
  #[serde(default)]
  pub grace_seconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "UPPERCASE")]
pub enum RecordType {
  #[default]
  A,
  Aaaa,
  Cname,
  Mx,
  Txt,
  Ns,
  Caa,
  Soa,
  Srv,
}

/// Resolves a name and judges the answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsConfig {
  pub name: String,
  #[serde(default)]
  pub record_type: RecordType,
  /// An IP address, optionally with a port, to ask instead of the runner's
  /// own resolver: `1.1.1.1`, `[2606:4700::1111]:53`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub nameserver: Option<String>,
  /// Defaults to at least one record.
  #[serde(default = "default_dns_assertions")]
  pub assertions: Vec<Assertion>,
}

fn default_dns_assertions() -> Vec<Assertion> {
  vec![Assertion {
    source: Source::RecordCount,
    property: None,
    comparison: Comparison::GreaterThan,
    target: "0".into(),
  }]
}

/// Opens a TLS connection and judges the certificate the server presents.
/// A certificate that does not verify for the host fails the check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SslConfig {
  pub host: String,
  #[serde(default = "https_port")]
  pub port: u16,
  /// The name to verify, when it differs from the host (SNI).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub server_name: Option<String>,
  /// Defaults to two weeks' warning before expiry.
  #[serde(default = "default_ssl_assertions")]
  pub assertions: Vec<Assertion>,
  /// A private CA the certificate is verified against, and a client
  /// certificate for servers that ask for one.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

const fn https_port() -> u16 {
  443
}

fn default_ssl_assertions() -> Vec<Assertion> {
  vec![Assertion {
    source: Source::CertExpiryDays,
    property: None,
    comparison: Comparison::GreaterThan,
    target: "14".into(),
  }]
}

/// Takes a value from a step's response for later steps to use as
/// `{{name}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Extract {
  pub name: String,
  /// `json_body`, `header`, `status_code` or `body`.
  pub source: Source,
  /// The `JSONPath` or header name.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub property: Option<String>,
  /// Redacted from the run's results like a secret: what a sign-in step
  /// hands on, such as a token. `false` for an id or a slug, shown as
  /// taken.
  #[serde(default = "yes")]
  pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ApiStep {
  pub name: String,
  #[serde(flatten)]
  pub request: HttpConfig,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extract: Vec<Extract>,
}

/// HTTP requests in order, each able to use values earlier ones returned:
/// sign in, then call the API with the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MultistepConfig {
  pub steps: Vec<ApiStep>,
  /// Applies to every step that sets none of its own.
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

pub const MAX_STEPS: usize = 20;

const HTTP_SOURCES: &[Source] = &[
  Source::StatusCode,
  Source::ResponseTime,
  Source::TimingDns,
  Source::TimingConnect,
  Source::TimingTls,
  Source::TimingTtfb,
  Source::Header,
  Source::Body,
  Source::JsonBody,
  Source::CertExpiryDays,
];
const DNS_SOURCES: &[Source] = &[Source::Records, Source::RecordCount, Source::ResponseTime];
const TCP_SOURCES: &[Source] = &[
  Source::Response,
  Source::ResponseBytes,
  Source::ConnectTime,
  Source::ResponseTime,
];
const SSL_SOURCES: &[Source] = &[
  Source::CertExpiryDays,
  Source::CertIssuer,
  Source::CertSubject,
  Source::CertNames,
  Source::TlsProtocol,
  Source::ResponseTime,
];

/// Validates assertions that may only read from `allowed`, reporting the
/// first bad one under `field`.
pub(crate) fn check_assertions(assertions: &[Assertion], allowed: &[Source], field: &str) -> Result<(), ConfigError> {
  for (index, assertion) in assertions.iter().enumerate() {
    if !allowed.contains(&assertion.source) {
      return Err(ConfigError::Invalid {
        field: format!("{field}.{index}"),
        message: format!("this kind of check has no {}", assertion.source),
      });
    }
    assertion.validate().map_err(|source| ConfigError::Invalid {
      field: format!("{field}.{index}"),
      message: format!("assertion {}: {source}", index + 1),
    })?;
  }
  Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
  #[error("invalid URL: {0}")]
  Url(String),
  #[error("the host must not be empty")]
  EmptyHost,
  #[error("the script must not be empty")]
  EmptyScript,
  #[error("the script is larger than {MAX_SCRIPT_BYTES} bytes")]
  ScriptTooLarge,
  #[error("a heartbeat period must be between 30 seconds and 31 days")]
  Period,
  #[error("a budget's maximum must be a finite number of zero or more")]
  Budget,
  #[error("config does not match kind {kind}: {reason}")]
  Shape { kind: CheckKind, reason: String },
  #[error("{message}")]
  Invalid { field: String, message: String },
}

impl ConfigError {
  /// The input field at fault, as a dotted path into the check input
  /// (`config.assertions.2`), when one field is.
  #[must_use]
  pub fn field(&self) -> Option<String> {
    Some(match self {
      Self::Url(_) => "config.url".to_owned(),
      Self::EmptyHost => "config.host".to_owned(),
      Self::EmptyScript | Self::ScriptTooLarge => "config.script".to_owned(),
      Self::Period => "config.periodSeconds".to_owned(),
      Self::Budget => "config.budgets".to_owned(),
      Self::Invalid { field, .. } => field.clone(),
      Self::Shape { .. } => return None,
    })
  }
}

const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// Normalizes and checks one HTTP request, naming fields under `prefix`.
fn validate_request(config: &mut HttpConfig, prefix: &str) -> Result<(), ConfigError> {
  config.method = config.method.to_ascii_uppercase();
  if !METHODS.contains(&config.method.as_str()) {
    return Err(ConfigError::Invalid {
      field: format!("{prefix}.method"),
      message: format!("unsupported HTTP method {}", config.method),
    });
  }
  // Placeholders can stand anywhere, so the shape is checked with them filled.
  http_url(&config.url).map_err(|reason| ConfigError::Invalid {
    field: format!("{prefix}.url"),
    message: format!("invalid URL: {reason}"),
  })?;
  // A body typed under POST and left behind after switching to GET would
  // otherwise still be sent.
  if matches!(config.method.as_str(), "GET" | "HEAD") || config.body.as_deref().is_some_and(str::is_empty) {
    config.body = None;
  }
  check_assertions(&config.assertions, HTTP_SOURCES, &format!("{prefix}.assertions"))?;
  config.tls.validate(&format!("{prefix}.tls"))
}

impl CheckConfig {
  #[must_use]
  pub const fn kind(&self) -> CheckKind {
    match self {
      Self::Http(_) => CheckKind::Http,
      Self::Tcp(_) => CheckKind::Tcp,
      Self::Browser(_) => CheckKind::Browser,
      Self::Performance(_) => CheckKind::Performance,
      Self::Heartbeat(_) => CheckKind::Heartbeat,
      Self::Dns(_) => CheckKind::Dns,
      Self::Ssl(_) => CheckKind::Ssl,
      Self::Multistep(_) => CheckKind::Multistep,
      Self::Accessibility(_) => CheckKind::Accessibility,
      Self::Audit(_) => CheckKind::Audit,
      Self::Heap(_) => CheckKind::Heap,
      Self::Mcp(_) => CheckKind::Mcp,
      Self::Llm(_) => CheckKind::Llm,
      Self::Webmcp(_) => CheckKind::Webmcp,
    }
  }

  /// What the check keeps beyond its summary; `None` for kinds with no
  /// artifacts.
  #[must_use]
  pub const fn capture(&self) -> Option<crate::capture::CapturePolicy> {
    match self {
      Self::Browser(config) => Some(config.capture),
      Self::Performance(config) => Some(crate::capture::CapturePolicy::trace_only(config.capture.trace)),
      Self::Accessibility(config) => Some(crate::capture::CapturePolicy::trace_only(config.capture.trace)),
      Self::Audit(config) => Some(crate::capture::CapturePolicy::trace_only(config.capture.trace)),
      Self::Heap(config) => Some(crate::capture::CapturePolicy::trace_only(config.capture.trace)),
      Self::Webmcp(config) => Some(crate::capture::CapturePolicy::trace_only(config.capture.trace)),
      Self::Http(_)
      | Self::Tcp(_)
      | Self::Heartbeat(_)
      | Self::Dns(_)
      | Self::Ssl(_)
      | Self::Multistep(_)
      | Self::Mcp(_)
      | Self::Llm(_) => None,
    }
  }

  /// Rebuilds a config from the kind and JSON stored apart in the database.
  pub fn from_parts(kind: CheckKind, config: serde_json::Value) -> Result<Self, ConfigError> {
    let shape = |e: serde_json::Error| ConfigError::Shape {
      kind,
      reason: e.to_string(),
    };
    Ok(match kind {
      CheckKind::Http => Self::Http(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Tcp => Self::Tcp(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Browser => Self::Browser(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Performance => Self::Performance(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Heartbeat => Self::Heartbeat(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Dns => Self::Dns(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Ssl => Self::Ssl(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Multistep => Self::Multistep(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Accessibility => Self::Accessibility(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Audit => Self::Audit(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Heap => Self::Heap(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Mcp => Self::Mcp(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Llm => Self::Llm(serde_json::from_value(config).map_err(shape)?),
      CheckKind::Webmcp => Self::Webmcp(serde_json::from_value(config).map_err(shape)?),
    })
  }

  /// The JSON stored in `checks.config`, without the kind tag.
  #[must_use]
  pub fn body(&self) -> serde_json::Value {
    let value = match self {
      Self::Http(config) => serde_json::to_value(config),
      Self::Tcp(config) => serde_json::to_value(config),
      Self::Browser(config) => serde_json::to_value(config),
      Self::Performance(config) => serde_json::to_value(config),
      Self::Heartbeat(config) => serde_json::to_value(config),
      Self::Dns(config) => serde_json::to_value(config),
      Self::Ssl(config) => serde_json::to_value(config),
      Self::Multistep(config) => serde_json::to_value(config),
      Self::Accessibility(config) => serde_json::to_value(config),
      Self::Audit(config) => serde_json::to_value(config),
      Self::Heap(config) => serde_json::to_value(config),
      Self::Mcp(config) => serde_json::to_value(config),
      Self::Llm(config) => serde_json::to_value(config),
      Self::Webmcp(config) => serde_json::to_value(config),
    };
    value.unwrap_or(serde_json::Value::Null)
  }

  pub fn validate(&mut self) -> Result<(), ConfigError> {
    match self {
      Self::Http(config) => validate_request(config, "config")?,
      Self::Dns(config) => {
        config.name = config.name.trim().trim_end_matches('.').to_owned();
        if config.name.is_empty() || config.name.contains(char::is_whitespace) {
          return Err(ConfigError::Invalid {
            field: "config.name".to_owned(),
            message: "the name to resolve must be a host name such as example.com".to_owned(),
          });
        }
        if let Some(server) = &config.nameserver
          && crate::net::nameserver(server).is_none()
        {
          return Err(ConfigError::Invalid {
            field: "config.nameserver".to_owned(),
            message: format!("{server} is not an IP address, with or without a port"),
          });
        }
        check_assertions(&config.assertions, DNS_SOURCES, "config.assertions")?;
      },
      Self::Ssl(config) => {
        config.host = config.host.trim().to_owned();
        if config.host.is_empty() {
          return Err(ConfigError::EmptyHost);
        }
        check_assertions(&config.assertions, SSL_SOURCES, "config.assertions")?;
        config.tls.validate("config.tls")?;
      },
      Self::Multistep(config) => validate_multistep(config)?,
      Self::Tcp(config) => config.validate()?,
      Self::Browser(config) => {
        if config.script.trim().is_empty() {
          return Err(ConfigError::EmptyScript);
        }
        if config.script.len() > MAX_SCRIPT_BYTES {
          return Err(ConfigError::ScriptTooLarge);
        }
        config.normalize_browsers();
        config.context.validate()?;
        let targets = config.targets();
        config.context.check_browsers(&targets)?;
        config.tls.validate("config.tls")?;
        validate_trace_hosts(&mut config.trace_hosts)?;
        validate_metric_budgets(&mut config.metric_budgets)?;
        config
          .visual
          .validate()
          .map_err(|(field, message)| ConfigError::Invalid { field, message })?;
      },
      Self::Performance(config) => {
        // Whether a placeholder names a variable rather than a secret, which
        // its trace would expose, is for the control plane to decide.
        http_url(&config.url).map_err(ConfigError::Url)?;
        if config
          .budgets
          .iter()
          .any(|budget| !budget.max.is_finite() || budget.max < 0.0)
        {
          return Err(ConfigError::Budget);
        }
      },
      Self::Accessibility(config) => config.validate()?,
      Self::Audit(config) => config.validate()?,
      Self::Heap(config) => config.validate()?,
      Self::Mcp(config) => config.validate()?,
      Self::Llm(config) => config.validate()?,
      Self::Webmcp(config) => config.validate()?,
      Self::Heartbeat(config) => {
        if !(30..=31 * 24 * 3600).contains(&config.period_seconds) {
          return Err(ConfigError::Period);
        }
      },
    }
    Ok(())
  }
}

/// Host names, optionally led by `*.`, lowercased and without duplicates.
fn validate_multistep(config: &mut MultistepConfig) -> Result<(), ConfigError> {
  if config.steps.is_empty() || config.steps.len() > MAX_STEPS {
    return Err(ConfigError::Invalid {
      field: "config.steps".to_owned(),
      message: format!("between 1 and {MAX_STEPS} steps"),
    });
  }
  config.tls.validate("config.tls")?;
  let mut names = std::collections::BTreeSet::new();
  for (index, step) in config.steps.iter_mut().enumerate() {
    let prefix = format!("config.steps.{index}");
    validate_request(&mut step.request, &prefix)?;
    for extract in &step.extract {
      let bad = !is_identifier(&extract.name)
        || !matches!(
          extract.source,
          Source::JsonBody | Source::Header | Source::StatusCode | Source::Body
        )
        || (matches!(extract.source, Source::JsonBody | Source::Header)
          && extract.property.as_deref().is_none_or(str::is_empty));
      if bad || !names.insert(extract.name.clone()) {
        return Err(ConfigError::Invalid {
          field: format!("{prefix}.extract"),
          message: format!(
            "{} must be a new name like TOKEN, taken from a JSON path, a header, the body or the status",
            extract.name
          ),
        });
      }
    }
  }
  Ok(())
}

/// Host names, optionally led by `*.`, lowercased and without duplicates.
fn validate_trace_hosts(hosts: &mut Vec<String>) -> Result<(), ConfigError> {
  for host in hosts.iter_mut() {
    *host = host.trim().trim_end_matches('.').to_ascii_lowercase();
  }
  hosts.retain(|host| !host.is_empty());
  hosts.sort();
  hosts.dedup();
  if let Some(bad) = hosts.iter().find(|host| {
    let name = host.strip_prefix("*.").unwrap_or(host);
    name.is_empty()
      || !name
        .split('.')
        .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
  }) {
    return Err(ConfigError::Invalid {
      field: "config.traceHosts".to_owned(),
      message: format!("{bad} is not a host name such as app.example.com or *.example.com"),
    });
  }
  Ok(())
}

impl CheckConfig {
  /// The TLS options a private location's defaults fill in, for the kinds
  /// that make TLS connections a location's network may need them for.
  pub fn tls_mut(&mut self) -> Option<&mut TlsOptions> {
    match self {
      Self::Http(config) => Some(&mut config.tls),
      Self::Ssl(config) => Some(&mut config.tls),
      Self::Multistep(config) => Some(&mut config.tls),
      Self::Browser(config) => Some(&mut config.tls),
      Self::Mcp(config) => Some(&mut config.tls),
      Self::Llm(config) => Some(&mut config.tls),
      Self::Tcp(_)
      | Self::Performance(_)
      | Self::Heartbeat(_)
      | Self::Dns(_)
      | Self::Accessibility(_)
      | Self::Audit(_)
      | Self::Heap(_)
      | Self::Webmcp(_) => None,
    }
  }

  /// Whether a run's requests can carry its trace context.
  #[must_use]
  pub const fn propagates_trace(&self) -> bool {
    matches!(self, Self::Http(_) | Self::Multistep(_) | Self::Browser(_))
  }
}

impl CheckConfig {
  /// The secret and variable names the definition reads: `{{NAME}}`
  /// anywhere in its text, and in a browser script `process.env.NAME`,
  /// `process.env["NAME"]` and `const { NAME } = process.env`. It is the
  /// one rule for what a check reads: its runner receives exactly these,
  /// and a variable is used by the checks whose list names it. A name
  /// built at run time (`process.env[name]`) is not found.
  #[must_use]
  pub fn references(&self) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    // A TS/JS script's own `{{` is JavaScript, not a placeholder; only its
    // context options are templates. BDD `.feature` files have no JS runtime
    // and use `{{NAME}}` placeholders directly in steps.
    let text = match self {
      Self::Browser(config) => serde_json::to_string(&(&config.context, &config.tls)),
      Self::Heap(config) => serde_json::to_string(&config.url),
      Self::Webmcp(config) => serde_json::to_string(&(&config.url, &config.tool_calls)),
      _ => serde_json::to_string(&self.body()),
    }
    .unwrap_or_default();
    collect_placeholders(&text, &mut names);
    if let Self::Browser(config) = self
      && config.style == ScriptStyle::Bdd
    {
      collect_placeholders(&config.script, &mut names);
    }
    // A multistep check's own extracted values are filled in as it runs.
    if let Self::Multistep(config) = self {
      for extract in config.steps.iter().flat_map(|step| &step.extract) {
        names.remove(&extract.name);
      }
    }
    if let Self::Browser(config) = self {
      collect_env_references(&config.script, &mut names);
    }
    if let Self::Heap(config) = self {
      if let Some(setup) = &config.setup_script {
        collect_env_references(setup, &mut names);
      }
      collect_env_references(&config.action_script, &mut names);
    }
    if let Self::Webmcp(config) = self
      && let Some(setup) = &config.setup_script
    {
      collect_env_references(setup, &mut names);
    }
    names
  }
}

fn collect_env_references(script: &str, names: &mut std::collections::BTreeSet<String>) {
  for (at, _) in script.match_indices("process.env") {
    let after = &script[at + "process.env".len()..];
    let name = if let Some(dotted) = after.strip_prefix('.') {
      dotted.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next()
    } else if let Some(indexed) = after.strip_prefix('[') {
      let indexed = indexed.trim_start();
      let quote = indexed.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'));
      quote.and_then(|q| indexed[1..].split(q).next())
    } else {
      None
    };
    if let Some(name) = name.filter(|name| is_identifier(name)) {
      names.insert(name.to_owned());
    }
    if !after.starts_with(['.', '[']) {
      names.extend(destructured(&script[..at]));
    }
  }
}

pub(crate) fn collect_placeholders(mut rest: &str, names: &mut std::collections::BTreeSet<String>) {
  while let Some(start) = rest.find("{{") {
    let after = &rest[start + 2..];
    let Some(end) = after.find("}}") else { break };
    let name = after[..end].trim();
    if is_identifier(name) {
      names.insert(name.to_owned());
    }
    rest = &after[end + 2..];
  }
}

/// The names `const { A, B: b, C = "x" } =` takes from what follows it,
/// given the script up to that point.
fn destructured(before: &str) -> Vec<String> {
  let Some(pattern) = before
    .trim_end()
    .strip_suffix('=')
    .filter(|rest| !rest.ends_with(['=', '!', '<', '>']))
    .map(str::trim_end)
    .and_then(|rest| rest.strip_suffix('}'))
  else {
    return Vec::new();
  };
  let Some(open) = pattern.rfind('{') else {
    return Vec::new();
  };
  pattern[open + 1..]
    .split(',')
    .filter_map(|part| {
      // `...rest` takes whatever is left, which names nothing.
      let part = part.trim();
      if part.starts_with("...") {
        return None;
      }
      let name = part.split([':', '=']).next().unwrap_or_default().trim();
      is_identifier(name).then(|| name.to_owned())
    })
    .collect()
}

fn is_identifier(name: &str) -> bool {
  let mut chars = name.chars();
  chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn default_method() -> String {
  "GET".to_owned()
}

const fn yes() -> bool {
  true
}

fn default_assertions() -> Vec<Assertion> {
  vec![
    Assertion {
      source: Source::StatusCode,
      property: None,
      comparison: Comparison::LessThan,
      target: "400".into(),
    },
    // Two weeks' warning before a certificate lapses; plain HTTP passes.
    Assertion {
      source: Source::CertExpiryDays,
      property: None,
      comparison: Comparison::GreaterThan,
      target: "14".into(),
    },
  ]
}
#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn http_defaults_fill_in() {
    let mut config: CheckConfig = serde_json::from_value(
      serde_json::json!({ "kind": "http", "config": { "url": "https://example.com/{{PATH}}", "method": "get" } }),
    )
    .unwrap();
    config.validate().unwrap();
    let CheckConfig::Http(http) = &config else {
      panic!("not http")
    };
    assert_eq!(http.method, "GET");
    assert!(http.follow_redirects);
    assert_eq!(http.assertions.len(), 2);
    let round = CheckConfig::from_parts(CheckKind::Http, config.body()).unwrap();
    assert_eq!(round, config);
  }

  #[test]
  fn finds_references() {
    let http: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "http", "config": {
      "url": "https://example.com/{{ PATH }}",
      "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }],
      "body": "{{not a name}}"
    } }))
    .unwrap();
    assert_eq!(http.references().into_iter().collect::<Vec<_>>(), ["API_TOKEN", "PATH"]);
    let browser: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "browser", "config": {
      "script": "const a = process.env.APP_PASSWORD; const b = process.env['USER_NAME']; const c = process.env[key]; const t = `{{NOT_A_SECRET}}`;",
      "context": { "httpCredentials": { "username": "salama", "password": "{{BASIC_PASSWORD}}" } }
    } }))
    .unwrap();
    assert_eq!(
      browser.references().into_iter().collect::<Vec<_>>(),
      ["APP_PASSWORD", "BASIC_PASSWORD", "USER_NAME"]
    );
  }

  #[test]
  fn secret_names_match_whole_identifiers() {
    let reads = |config: serde_json::Value| {
      serde_json::from_value::<CheckConfig>(config)
        .unwrap()
        .references()
        .contains("TOKEN")
    };
    assert!(reads(
      serde_json::json!({ "kind": "http", "config": { "url": "https://x/{{TOKEN}}" } })
    ));
    assert!(reads(
      serde_json::json!({ "kind": "browser", "config": { "script": "f(process.env.TOKEN)" } })
    ));
    assert!(!reads(
      serde_json::json!({ "kind": "browser", "config": { "script": "f(process.env.API_TOKEN_2)" } })
    ));
    assert!(!reads(
      serde_json::json!({ "kind": "browser", "config": { "script": "const TOKENS = 1;" } })
    ));
  }

  #[test]
  fn finds_destructured_names_and_nothing_a_comment_mentions() {
    let browser: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "browser", "config": {
      "script": "// API_TOKEN is read below\nconst { BASE_URL, USER: user, PASSWORD = '', ...rest } = process.env;\nif (a === process.env) {}\nconst x = { y } = other;"
    } }))
    .unwrap();
    assert_eq!(
      browser.references().into_iter().collect::<Vec<_>>(),
      ["BASE_URL", "PASSWORD", "USER"]
    );
  }

  #[test]
  fn urls_may_start_with_a_placeholder() {
    for case in [
      serde_json::json!({ "kind": "http", "config": { "url": "{{BASE_URL}}/health" } }),
      serde_json::json!({ "kind": "performance", "config": { "url": "{{BASE_URL}}/" } }),
      serde_json::json!({ "kind": "browser", "config": { "script": "x", "context": { "baseUrl": "{{BASE_URL}}" } } }),
    ] {
      let mut config: CheckConfig = serde_json::from_value(case.clone()).unwrap();
      config.validate().unwrap_or_else(|e| panic!("{case}: {e}"));
      assert_eq!(config.references().into_iter().collect::<Vec<_>>(), ["BASE_URL"]);
    }
    let mut ftp: CheckConfig =
      serde_json::from_value(serde_json::json!({ "kind": "http", "config": { "url": "ftp://{{HOST}}/" } })).unwrap();
    assert_eq!(ftp.validate().unwrap_err().field().as_deref(), Some("config.url"));
  }

  #[test]
  fn metric_budgets_need_a_name_and_a_sound_bound() {
    let check = |budgets: serde_json::Value| {
      let mut config: CheckConfig = serde_json::from_value(serde_json::json!({
        "kind": "browser", "config": { "script": "x", "style": "script", "metricBudgets": budgets }
      }))
      .unwrap();
      config.validate().map(|()| config)
    };
    let fine =
      check(serde_json::json!([{ "name": " checkout ", "max": 1000 }, { "name": "results", "min": 1, "max": 9 }]))
        .unwrap();
    let CheckConfig::Browser(browser) = fine else {
      unreachable!()
    };
    assert_eq!(browser.metric_budgets[0].name, "checkout");
    for bad in [
      serde_json::json!([{ "name": "checkout" }]),
      serde_json::json!([{ "name": "", "max": 1 }]),
      serde_json::json!([{ "name": "n", "min": 5, "max": 1 }]),
      serde_json::json!([{ "name": "n", "max": 1 }, { "name": "n", "min": 0 }]),
    ] {
      let error = check(bad.clone()).unwrap_err();
      assert_eq!(error.field().as_deref(), Some("config.metricBudgets"), "{bad}");
    }
  }

  #[test]
  fn drops_the_body_of_bodiless_methods() {
    let mut config: CheckConfig = serde_json::from_value(
      serde_json::json!({ "kind": "http", "config": { "url": "https://example.com", "method": "get", "body": "{}" } }),
    )
    .unwrap();
    config.validate().unwrap();
    let CheckConfig::Http(http) = config else {
      panic!("not http")
    };
    assert_eq!(http.body, None);
  }

  #[test]
  fn validates_the_browser_context() {
    let bad = [
      serde_json::json!({ "viewport": { "width": 10, "height": 800 } }),
      serde_json::json!({ "geolocation": { "latitude": 91.0, "longitude": 0.0 } }),
      serde_json::json!({ "locale": "en GB" }),
      serde_json::json!({ "baseUrl": "ftp://example.com" }),
      serde_json::json!({ "extraHeaders": [{ "name": "bad header", "value": "x" }] }),
      serde_json::json!({ "network": {} }),
      serde_json::json!({ "network": { "preset": "slow-4g", "latencyMs": 100 } }),
      serde_json::json!({ "network": { "downloadKbps": 1 } }),
      serde_json::json!({ "cpuSlowdown": 1 }),
    ];
    for context in bad {
      let mut config: CheckConfig = serde_json::from_value(
        serde_json::json!({ "kind": "browser", "config": { "script": "x", "context": context.clone() } }),
      )
      .unwrap();
      let error = config.validate().unwrap_err();
      assert!(
        error.field().is_some_and(|f| f.starts_with("config.context.")),
        "{context}"
      );
    }
    let mut config: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "browser", "config": {
      "script": "x",
      "context": { "device": "iPhone 15", "locale": "en-GB", "timezone": "Europe/Berlin", "baseUrl": "https://{{HOST}}/",
                   "network": { "preset": "slow-4g" }, "cpuSlowdown": 4 }
    } }))
    .unwrap();
    config.validate().unwrap();
  }

  fn browser_config(config: &serde_json::Value) -> CheckConfig {
    serde_json::from_value(serde_json::json!({ "kind": "browser", "config": config })).unwrap()
  }

  #[test]
  fn validates_what_the_page_may_do_and_where_it_starts() {
    let mut config = browser_config(&serde_json::json!({
      "script": "x",
      "context": { "reducedMotion": "reduce", "permissions": ["notifications", "clipboard-read", "notifications"],
                   "offline": true, "userAgent": "AcmeBot/1.0", "storageState": "signed-in",
                   "har": { "archive": "checkout.har", "url": "**/api/**" },
                   "proxy": { "server": "http://proxy.example.com:3128", "username": "acme", "password": "{{PROXY_PASSWORD}}" } }
    }));
    config.validate().unwrap();
    let CheckConfig::Browser(browser) = &config else {
      panic!("not a browser check")
    };
    assert_eq!(
      browser.context.permissions,
      [
        crate::browser::Permission::Notifications,
        crate::browser::Permission::ClipboardRead
      ]
    );
    assert_eq!(config.references().into_iter().collect::<Vec<_>>(), ["PROXY_PASSWORD"]);
    let round = CheckConfig::from_parts(CheckKind::Browser, config.body()).unwrap();
    assert_eq!(round, config);

    let bad = [
      (serde_json::json!({ "permissions": ["bluetooth"] }), None),
      (
        serde_json::json!({ "userAgent": "two\nlines" }),
        Some("config.context.userAgent"),
      ),
      (
        serde_json::json!({ "storageState": "a b" }),
        Some("config.context.storageState"),
      ),
      (
        serde_json::json!({ "har": { "archive": "" } }),
        Some("config.context.har.archive"),
      ),
      (
        serde_json::json!({ "offline": true, "har": { "archive": "x.har", "notFound": "fallback" } }),
        Some("config.context.har.notFound"),
      ),
      (
        serde_json::json!({ "proxy": { "server": "ftp://p" } }),
        Some("config.context.proxy.server"),
      ),
    ];
    for (context, field) in bad {
      let parsed = serde_json::from_value::<CheckConfig>(
        serde_json::json!({ "kind": "browser", "config": { "script": "x", "context": context.clone() } }),
      );
      match (parsed, field) {
        (Err(_), None) => {},
        (Ok(mut config), Some(field)) => {
          assert_eq!(
            config.validate().unwrap_err().field().as_deref(),
            Some(field),
            "{context}"
          );
        },
        (parsed, field) => panic!("{context}: {parsed:?} {field:?}"),
      }
    }
  }

  #[test]
  fn browsers_are_saved_in_order_with_the_first_as_browser() {
    let mut config = browser_config(&serde_json::json!({
      "script": "x", "browser": "firefox", "browsers": ["webkit", "chromium", "webkit"]
    }));
    config.validate().unwrap();
    let CheckConfig::Browser(browser) = &config else {
      panic!("not a browser check")
    };
    assert_eq!(browser.browser, BrowserName::Chromium);
    assert_eq!(browser.browsers, [BrowserName::Chromium, BrowserName::Webkit]);
    assert_eq!(browser.targets(), browser.browsers);

    let mut one = browser_config(&serde_json::json!({ "script": "x", "browsers": ["webkit"] }));
    one.validate().unwrap();
    assert_eq!(
      one.body(),
      serde_json::json!({ "script": "x", "browser": "webkit", "capture": one.capture().unwrap() }),
      "a list of one is saved as the browser"
    );
  }

  #[test]
  fn each_browser_is_held_to_what_ferridriver_emulates_on_it() {
    let cases = [
      (
        serde_json::json!(["chromium", "webkit"]),
        serde_json::json!({ "network": { "preset": "fast-4g" } }),
        "config.context.network",
      ),
      (
        serde_json::json!(["chromium", "firefox"]),
        serde_json::json!({ "reducedMotion": "reduce" }),
        "config.context.reducedMotion",
      ),
      (
        serde_json::json!(["webkit"]),
        serde_json::json!({ "permissions": ["midi"] }),
        "config.context.permissions",
      ),
      (
        serde_json::json!(["lightpanda"]),
        serde_json::json!({ "colorScheme": "dark" }),
        "config.context.colorScheme",
      ),
      (
        serde_json::json!(["lightpanda"]),
        serde_json::json!({ "reducedMotion": "reduce" }),
        "config.context.reducedMotion",
      ),
      (
        serde_json::json!(["lightpanda"]),
        serde_json::json!({ "offline": true }),
        "config.context.offline",
      ),
      (
        serde_json::json!(["lightpanda"]),
        serde_json::json!({ "cpuSlowdown": 4 }),
        "config.context.cpuSlowdown",
      ),
    ];
    for (browsers, context, field) in cases {
      let mut config = browser_config(&serde_json::json!({ "script": "x", "browsers": browsers, "context": context }));
      assert_eq!(
        config.validate().unwrap_err().field().as_deref(),
        Some(field),
        "{context}"
      );
    }
    let mut chromium = browser_config(&serde_json::json!({
      "script": "x", "context": { "colorScheme": "dark", "reducedMotion": "reduce", "permissions": ["midi"], "cpuSlowdown": 4 }
    }));
    chromium.validate().unwrap();
    // ferridriver supports prefers-color-scheme on Firefox BiDi,
    // ignoreHttpsErrors on WebKit, and basic context options on Lightpanda.
    let mut firefox_dark = browser_config(&serde_json::json!({
      "script": "x", "browsers": ["firefox"], "context": { "colorScheme": "dark" }
    }));
    firefox_dark.validate().unwrap();
    let mut webkit_https = browser_config(&serde_json::json!({
      "script": "x", "browsers": ["webkit"], "context": { "ignoreHttpsErrors": true }
    }));
    webkit_https.validate().unwrap();
    let mut lightpanda_ok = browser_config(&serde_json::json!({
      "script": "x", "browsers": ["lightpanda"], "context": { "viewport": { "width": 1280, "height": 720 }, "ignoreHttpsErrors": true }
    }));
    lightpanda_ok.validate().unwrap();
  }

  #[test]
  fn throttling_needs_chromium() {
    let mut config: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "browser", "config": {
      "script": "x", "browser": "firefox", "context": { "network": { "latencyMs": 300 } }
    } }))
    .unwrap();
    let error = config.validate().unwrap_err();
    assert_eq!(error.field().as_deref(), Some("config.context.network"));
  }

  #[test]
  fn validates_the_new_kinds() {
    let ok = [
      serde_json::json!({ "kind": "dns", "config": { "name": "example.com.", "recordType": "MX", "nameserver": "1.1.1.1" } }),
      serde_json::json!({ "kind": "ssl", "config": { "host": "example.com" } }),
      serde_json::json!({ "kind": "multistep", "config": { "steps": [
        { "name": "Sign in", "method": "POST", "url": "https://example.com/login", "body": "{}",
          "extract": [{ "name": "TOKEN", "source": "json_body", "property": "$.token" }] },
        { "name": "Profile", "url": "https://example.com/me", "headers": [{ "name": "Authorization", "value": "Bearer {{TOKEN}}" }] }
      ] } }),
      serde_json::json!({ "kind": "tcp", "config": { "host": " redis.example.com ", "port": 6379, "send": "PING\\r\\n",
        "assertions": [{ "source": "response", "comparison": "contains", "target": "+PONG" },
                       { "source": "connect_time", "comparison": "less_than", "target": "200" }] } }),
    ];
    for case in ok {
      let mut config: CheckConfig = serde_json::from_value(case.clone()).unwrap();
      config.validate().unwrap_or_else(|e| panic!("{case}: {e}"));
      assert!(config.references().is_empty(), "extracted values are not secrets");
    }
    let bad = [
      (
        serde_json::json!({ "kind": "dns", "config": { "name": "example.com", "nameserver": "dns.example.com" } }),
        "config.nameserver",
      ),
      (
        serde_json::json!({ "kind": "dns", "config": { "name": "example.com",
        "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200" }] } }),
        "config.assertions.0",
      ),
      (
        serde_json::json!({ "kind": "ssl", "config": { "host": "example.com",
        "assertions": [{ "source": "records", "comparison": "contains", "target": "x" }] } }),
        "config.assertions.0",
      ),
      (
        serde_json::json!({ "kind": "multistep", "config": { "steps": [] } }),
        "config.steps",
      ),
      (
        serde_json::json!({ "kind": "tcp", "config": { "host": "example.com", "port": 25, "send": "HELO \\q" } }),
        "config.send",
      ),
      (
        serde_json::json!({ "kind": "tcp", "config": { "host": "tcp://example.com", "port": 25 } }),
        "config.host",
      ),
      (
        serde_json::json!({ "kind": "tcp", "config": { "host": "example.com", "port": 25,
        "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200" }] } }),
        "config.assertions.0",
      ),
      (
        serde_json::json!({ "kind": "multistep", "config": { "steps": [{ "name": "x", "url": "ftp://example.com" }] } }),
        "config.steps.0.url",
      ),
      (
        serde_json::json!({ "kind": "multistep", "config": { "steps": [{ "name": "x", "url": "https://example.com",
        "extract": [{ "name": "a b", "source": "json_body", "property": "$.x" }] }] } }),
        "config.steps.0.extract",
      ),
    ];
    for (case, field) in bad {
      let mut config: CheckConfig = serde_json::from_value(case.clone()).unwrap();
      assert_eq!(config.validate().unwrap_err().field().as_deref(), Some(field), "{case}");
    }
  }

  #[test]
  fn decodes_tcp_payloads() {
    let config = TcpConfig {
      host: "example.com".to_owned(),
      port: 6379,
      send: Some("AUTH {{PASS}}\\r\\n\\x00{{UNKNOWN}}\\\\".to_owned()),
      assertions: Vec::new(),
    };
    let secret = |name: &str| (name == "PASS").then(|| "a\\rb".to_owned());
    assert_eq!(
      config.payload(secret).unwrap(),
      b"AUTH a\\rb\r\n\x00{{UNKNOWN}}\\".to_vec(),
      "a secret's own backslashes are sent as they are"
    );
    assert!(!config.reads_response());
    let unterminated = TcpConfig {
      send: Some("x {{OPEN\\n".to_owned()),
      ..config
    };
    assert_eq!(unterminated.payload(|_| None).unwrap(), b"x {{OPEN\n".to_vec());
  }

  #[test]
  fn tcp_checks_written_before_payloads_read_the_same() {
    let old = serde_json::json!({ "host": "db.example.com", "port": 5432 });
    let config = CheckConfig::from_parts(CheckKind::Tcp, old.clone()).unwrap();
    assert_eq!(config.body(), old, "no new keys, so saved definitions do not change");
  }

  #[test]
  fn rejects_invalid_configs() {
    let cases = [
      serde_json::json!({ "kind": "http", "config": { "url": "ftp://example.com" } }),
      serde_json::json!({ "kind": "http", "config": { "url": "https://example.com", "method": "BREW" } }),
      serde_json::json!({ "kind": "tcp", "config": { "host": " ", "port": 443 } }),
      serde_json::json!({ "kind": "browser", "config": { "script": "" } }),
      serde_json::json!({ "kind": "heartbeat", "config": { "periodSeconds": 5 } }),
      serde_json::json!({ "kind": "performance", "config": { "url": "file:///etc/passwd" } }),
    ];
    for case in cases {
      let mut config: CheckConfig = serde_json::from_value(case.clone()).unwrap();
      assert!(config.validate().is_err(), "{case}");
    }
  }

  #[test]
  fn bdd_script_style_round_trips_and_extracts_placeholders() {
    assert_eq!(ScriptStyle::Bdd.as_str(), "bdd");
    assert_eq!(ScriptStyle::Bdd.file_name(), "check.feature");
    assert_eq!("test".parse::<ScriptStyle>().unwrap(), ScriptStyle::Test);
    assert_eq!("script".parse::<ScriptStyle>().unwrap(), ScriptStyle::Script);
    assert_eq!("bdd".parse::<ScriptStyle>().unwrap(), ScriptStyle::Bdd);
    assert!("gherkin".parse::<ScriptStyle>().is_err());

    let mut config = browser_config(&serde_json::json!({
      "style": "bdd",
      "script": "Feature: Login\n  Scenario: User signs in\n    Given I navigate to \"{{BASE_URL}}/login\"\n    When I fill \"Password\" with \"{{SECRET}}\"\n    Then I should see \"{{not a name}}\"\n",
    }));
    config.validate().unwrap();
    let body = config.body();
    assert_eq!(body["style"], "bdd");
    let round = CheckConfig::from_parts(CheckKind::Browser, body).unwrap();
    assert_eq!(round, config);
    assert_eq!(
      config.references().into_iter().collect::<Vec<_>>(),
      ["BASE_URL", "SECRET"]
    );

    for style in ["test", "script"] {
      let non_bdd = browser_config(&serde_json::json!({
        "style": style,
        "script": "const url = `{{BASE_URL}}/login`; const pw = `{{SECRET}}`;",
      }));
      assert!(
        non_bdd.references().is_empty(),
        "style {style} must ignore {{...}} in JS/TS scripts"
      );
    }
  }
}
