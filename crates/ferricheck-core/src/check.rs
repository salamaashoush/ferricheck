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
        // Placeholders can stand anywhere, so check the shape with them filled.
        let probe = config.url.replace("{{", "x").replace("}}", "x");
        let url = url::Url::parse(&probe).map_err(|e| ConfigError::Url(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
          return Err(ConfigError::Url(format!(
            "scheme `{}` is not http or https",
            url.scheme()
          )));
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
      },
      Self::Performance(config) => {
        let url = url::Url::parse(&config.url).map_err(|e| ConfigError::Url(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
          return Err(ConfigError::Url(format!(
            "scheme `{}` is not http or https",
            url.scheme()
          )));
        }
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
