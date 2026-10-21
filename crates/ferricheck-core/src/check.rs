use serde::{Deserialize, Serialize};

use crate::assertion::{Assertion, AssertionError, Comparison, Source};
use crate::model::CheckKind;

pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", content = "config", rename_all = "snake_case")]
pub enum CheckConfig {
  Http(HttpConfig),
  Tcp(TcpConfig),
  Browser(BrowserConfig),
  Performance(PerformanceConfig),
  Heartbeat(HeartbeatConfig),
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TcpConfig {
  pub host: String,
  pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BrowserName {
  #[default]
  Chromium,
  Firefox,
  Webkit,
}

impl BrowserName {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Chromium => "chromium",
      Self::Firefox => "firefox",
      Self::Webkit => "webkit",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserConfig {
  /// A ferridriver test file: `import { test, expect } from '@ferridriver/test'`.
  pub script: String,
  #[serde(default)]
  pub browser: BrowserName,
  #[serde(default)]
  pub capture: crate::capture::CapturePolicy,
  #[serde(default, skip_serializing_if = "BrowserContext::is_empty")]
  pub context: BrowserContext,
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
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if passes a reference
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
    self.extra_headers.retain(|header| !header.name.trim().is_empty());
    if self
      .viewport
      .is_some_and(|v| !(200..=4096).contains(&v.width) || !(200..=4096).contains(&v.height))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.viewport",
        message: "the viewport is between 200 and 4096 pixels each way".to_owned(),
      });
    }
    if let Some(geo) = self.geolocation
      && (!(-90.0..=90.0).contains(&geo.latitude)
        || !(-180.0..=180.0).contains(&geo.longitude)
        || geo.accuracy.is_some_and(|a| !a.is_finite() || a < 0.0))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.geolocation",
        message: "latitude is between -90 and 90, longitude between -180 and 180".to_owned(),
      });
    }
    if let Some(locale) = &self.locale
      && !locale
        .split('-')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
    {
      return Err(ConfigError::Invalid {
        field: "config.context.locale",
        message: format!("`{locale}` is not a locale such as en-GB"),
      });
    }
    if let Some(zone) = &self.timezone
      && (zone.contains(char::is_whitespace) || zone.len() > 64)
    {
      return Err(ConfigError::Invalid {
        field: "config.context.timezone",
        message: format!("`{zone}` is not a time zone such as Europe/Berlin"),
      });
    }
    if let Some(base) = &self.base_url {
      http_url(base).map_err(|reason| ConfigError::Invalid {
        field: "config.context.baseUrl",
        message: format!("invalid base URL: {reason}"),
      })?;
    }
    if let Some(header) = self.extra_headers.iter().find(|h| !is_token(h.name.trim())) {
      return Err(ConfigError::Invalid {
        field: "config.context.extraHeaders",
        message: format!("`{}` is not a valid header name", header.name),
      });
    }
    Ok(())
  }
}

/// An HTTP(S) URL once `{{NAME}}` placeholders are filled.
fn http_url(text: &str) -> Result<url::Url, String> {
  let probe = text.replace("{{", "x").replace("}}", "x");
  let url = url::Url::parse(&probe).map_err(|e| e.to_string())?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(format!("scheme `{}` is not http or https", url.scheme()));
  }
  Ok(url)
}

fn is_token(name: &str) -> bool {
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

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
  #[error("invalid URL: {0}")]
  Url(String),
  #[error("unsupported HTTP method `{0}`")]
  Method(String),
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
  #[error("assertion {index}: {source}")]
  Assertion { index: usize, source: AssertionError },
  #[error("config does not match kind `{kind}`: {reason}")]
  Shape { kind: CheckKind, reason: String },
  #[error("{message}")]
  Invalid { field: &'static str, message: String },
}

impl ConfigError {
  /// The input field at fault, as a dotted path into the check input
  /// (`config.assertions.2`), when one field is.
  #[must_use]
  pub fn field(&self) -> Option<String> {
    Some(match self {
      Self::Url(_) => "config.url".to_owned(),
      Self::Method(_) => "config.method".to_owned(),
      Self::EmptyHost => "config.host".to_owned(),
      Self::EmptyScript | Self::ScriptTooLarge => "config.script".to_owned(),
      Self::Period => "config.periodSeconds".to_owned(),
      Self::Budget => "config.budgets".to_owned(),
      Self::Assertion { index, .. } => format!("config.assertions.{index}"),
      Self::Invalid { field, .. } => (*field).to_owned(),
      Self::Shape { .. } => return None,
    })
  }
}

const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

impl CheckConfig {
  #[must_use]
  pub const fn kind(&self) -> CheckKind {
    match self {
      Self::Http(_) => CheckKind::Http,
      Self::Tcp(_) => CheckKind::Tcp,
      Self::Browser(_) => CheckKind::Browser,
      Self::Performance(_) => CheckKind::Performance,
      Self::Heartbeat(_) => CheckKind::Heartbeat,
    }
  }

  /// What the check keeps beyond its summary; `None` for kinds with no
  /// artifacts.
  #[must_use]
  pub const fn capture(&self) -> Option<crate::capture::CapturePolicy> {
    match self {
      Self::Browser(config) => Some(config.capture),
      Self::Performance(config) => Some(crate::capture::CapturePolicy {
        trace: config.capture.trace,
        video: crate::capture::CaptureMode::Never,
      }),
      Self::Http(_) | Self::Tcp(_) | Self::Heartbeat(_) => None,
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
    };
    value.unwrap_or(serde_json::Value::Null)
  }

  pub fn validate(&mut self) -> Result<(), ConfigError> {
    match self {
      Self::Http(config) => {
        config.method = config.method.to_ascii_uppercase();
        if !METHODS.contains(&config.method.as_str()) {
          return Err(ConfigError::Method(config.method.clone()));
        }
        // Placeholders can stand anywhere, so the shape is checked with them filled.
        http_url(&config.url).map_err(ConfigError::Url)?;
        // A body typed under POST and left behind after switching to GET
        // would otherwise still be sent.
        if matches!(config.method.as_str(), "GET" | "HEAD") || config.body.as_deref().is_some_and(str::is_empty) {
          config.body = None;
        }
        for (index, assertion) in config.assertions.iter().enumerate() {
          assertion
            .validate()
            .map_err(|source| ConfigError::Assertion { index, source })?;
        }
      },
      Self::Tcp(config) => {
        if config.host.trim().is_empty() {
          return Err(ConfigError::EmptyHost);
        }
      },
      Self::Browser(config) => {
        if config.script.trim().is_empty() {
          return Err(ConfigError::EmptyScript);
        }
        if config.script.len() > MAX_SCRIPT_BYTES {
          return Err(ConfigError::ScriptTooLarge);
        }
        config.context.validate()?;
      },
      Self::Performance(config) => {
        if config.url.contains("{{") {
          return Err(ConfigError::Url(
            "a performance check's page cannot use secrets".to_owned(),
          ));
        }
        http_url(&config.url).map_err(ConfigError::Url)?;
        if config
          .budgets
          .iter()
          .any(|budget| !budget.max.is_finite() || budget.max < 0.0)
        {
          return Err(ConfigError::Budget);
        }
      },
      Self::Heartbeat(config) => {
        if !(30..=31 * 24 * 3600).contains(&config.period_seconds) {
          return Err(ConfigError::Period);
        }
      },
    }
    Ok(())
  }
}

impl CheckConfig {
  /// The secret names the definition uses: `{{NAME}}` anywhere in its
  /// text, and `process.env.NAME` in a browser script. Only literal
  /// references are found; `process.env[name]` is not.
  #[must_use]
  pub fn secret_references(&self) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    // A script's own `{{` is JavaScript, not a placeholder; only its
    // context options are templates.
    let text = match self {
      Self::Browser(config) => serde_json::to_string(&config.context),
      _ => serde_json::to_string(&self.body()),
    }
    .unwrap_or_default();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("{{") {
      let after = &rest[start + 2..];
      let Some(end) = after.find("}}") else { break };
      let name = after[..end].trim();
      if is_identifier(name) {
        names.insert(name.to_owned());
      }
      rest = &after[end + 2..];
    }
    if let Self::Browser(config) = self {
      for (at, _) in config.script.match_indices("process.env") {
        let after = &config.script[at + "process.env".len()..];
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
      }
    }
    names
  }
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
  fn finds_secret_references() {
    let http: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "http", "config": {
      "url": "https://example.com/{{ PATH }}",
      "headers": [{ "name": "Authorization", "value": "Bearer {{API_TOKEN}}" }],
      "body": "{{not a name}}"
    } }))
    .unwrap();
    assert_eq!(
      http.secret_references().into_iter().collect::<Vec<_>>(),
      ["API_TOKEN", "PATH"]
    );
    let browser: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "browser", "config": {
      "script": "const a = process.env.APP_PASSWORD; const b = process.env['USER_NAME']; const c = process.env[key]; const t = `{{NOT_A_SECRET}}`;",
      "context": { "httpCredentials": { "username": "salama", "password": "{{BASIC_PASSWORD}}" } }
    } }))
    .unwrap();
    assert_eq!(
      browser.secret_references().into_iter().collect::<Vec<_>>(),
      ["APP_PASSWORD", "BASIC_PASSWORD", "USER_NAME"]
    );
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
      "context": { "device": "iPhone 15", "locale": "en-GB", "timezone": "Europe/Berlin", "baseUrl": "https://{{HOST}}/" }
    } }))
    .unwrap();
    config.validate().unwrap();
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
}
