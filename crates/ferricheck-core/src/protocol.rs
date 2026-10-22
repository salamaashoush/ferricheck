//! The runner protocol. A runner authenticates with its bearer token and
//! only ever calls out:
//!
//! - `POST /runner/v1/claim` with [`ClaimRequest`], long-polling for
//!   [`ClaimResponse`]. The same call renews the leases of the jobs it lists
//!   as in flight, so it doubles as the runner's heartbeat.
//! - `PUT /runner/v1/jobs/{job}/artifacts/{name}` with the artifact bytes,
//!   answered with [`Artifact`].
//! - `POST /runner/v1/jobs/{job}/report` with [`RunReport`].
//! - For a [`Task::Record`] job, a WebSocket at
//!   `/runner/v1/recordings/{job}/socket` while it runs, and
//!   `POST /runner/v1/recordings/{job}/finish` with
//!   [`crate::recording::RecordingOutcome`] at the end, instead of a report.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::assertion::AssertionResult;
use crate::capture::CaptureDirective;
use crate::check::{BrowserName, CheckConfig};
use crate::detail::{ConsoleEntry, Counts, HeartbeatMiss, HttpExchange, PageError, Ping, Step, Verdict};
use crate::model::{ErrorCause, JobKind, RunStatus};
use crate::trace::TraceContext;

pub const PROTOCOL_VERSION: u32 = 1;

/// Whether a runner reporting `runner` is older than the control plane at
/// `current`, comparing `major.minor.patch`. A version either side cannot
/// read is never called outdated.
#[must_use]
pub fn is_outdated(runner: &str, current: &str) -> bool {
  fn parts(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.trim().trim_start_matches('v');
    let core = core.split(['-', '+', ' ']).next()?;
    let mut numbers = core.split('.').map(str::parse::<u64>);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?, numbers.next()?.ok()?))
  }
  matches!((parts(runner), parts(current)), (Some(runner), Some(current)) if runner < current)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest {
  /// How many more jobs the runner will take now.
  pub capacity: u32,
  /// How long the control plane may hold the request open when nothing is due.
  pub wait_ms: u32,
  pub version: String,
  #[serde(default)]
  pub in_flight: Vec<Uuid>,
  /// Jobs the runner runs at once, busy or not.
  #[serde(default)]
  pub slots: u32,
  /// What `ferridriver --version` printed, once the runner has asked.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ferridriver: Option<String>,
  /// The browsers ferridriver could launch, with the versions they reported.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub browsers: Vec<BrowserBuild>,
}

/// A browser and the version it reported when launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserBuild {
  pub name: BrowserName,
  pub version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClaimResponse {
  pub jobs: Vec<Job>,
  /// Jobs listed as in flight whose lease is gone (cancelled, check deleted):
  /// the runner should stop them.
  #[serde(default)]
  pub cancelled: Vec<Uuid>,
  /// Jobs due at the runner's location that no runner has taken yet.
  #[serde(default)]
  pub queued: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Job {
  pub id: Uuid,
  pub kind: JobKind,
  pub attempt: u16,
  pub task: Task,
  /// The secrets and variables the check references, secrets decrypted
  /// for this job only.
  #[serde(default)]
  pub env: Vec<EnvVar>,
  pub lease_ms: u32,
  #[serde(default)]
  pub capture: CaptureDirective,
  /// Sent as `traceparent` with the check's requests; absent when the
  /// organization turned trace propagation off.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub trace: Option<TraceContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Task {
  Check {
    #[serde(flatten)]
    spec: Box<CheckSpec>,
  },
  /// Open a page and report what is on it, for the AI author.
  Explore { url: String, browser: BrowserName },
  /// Open a page for a person to record a check on, relayed through the
  /// control plane (see [`crate::recording`]).
  Record(crate::recording::RecordTask),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CheckSpec {
  pub check_id: Option<Uuid>,
  #[serde(flatten)]
  pub config: CheckConfig,
  pub timeout_ms: u32,
  pub degraded_ms: Option<u32>,
}

/// Names a job's values may not take, because the runner's child process
/// reads them as its own: where binaries and libraries load from, where the
/// browser and its caches live, how traffic leaves the machine. A value
/// under one of them would replace the runner's, which on a shared runner
/// is a way around ferridriver's sandbox.
#[must_use]
pub fn reserved_env_name(name: &str) -> bool {
  const EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LANGUAGE",
    "TZ",
    "DISPLAY",
    "SHELL",
    "USER",
    "LOGNAME",
    "PWD",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "NO_COLOR",
    "IFS",
    "ENV",
    "BASH_ENV",
  ];
  const PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "LC_",
    "XDG_",
    "FERRIDRIVER_",
    "FERRICHECK_",
    "PLAYWRIGHT_",
    "NODE_",
    "BUN_",
    "DENO_",
    "RUST_",
    "CARGO_",
    "SSL_",
    "OPENSSL_",
    "CURL_",
    "GIT_",
    "CHROME_",
    "GOOGLE_",
    "MOZ_",
    "WEBKIT_",
    "GTK_",
    "GIO_",
    "DBUS_",
  ];
  EXACT.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EnvVar {
  pub name: String,
  pub value: String,
  /// Redacted from everything the runner reports. A variable (`false`) is
  /// shown as it is. A control plane that predates variables sends no
  /// flag, and its values are all secrets.
  #[serde(default = "secret")]
  pub secret: bool,
}

const fn secret() -> bool {
  true
}

impl std::fmt::Debug for EnvVar {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let value: &dyn std::fmt::Debug = if self.secret { &"<redacted>" } else { &self.value };
    f.debug_struct("EnvVar")
      .field("name", &self.name)
      .field("value", value)
      .field("secret", &self.secret)
      .finish()
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LiveStatus {
  Running,
  Passed,
  Failed,
}

/// A step of a test as it runs, for someone watching it from the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LiveStep {
  pub title: String,
  /// Playwright's step category: `test.step`, `pw:api` or `expect`.
  pub category: String,
  /// How many shown steps enclose it.
  pub depth: u8,
  pub status: LiveStatus,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub duration_ms: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// The most steps one progress update carries; a script past this is
/// shown up to it until its result arrives.
pub const MAX_LIVE_STEPS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
  pub status: RunStatus,
  pub started_at: DateTime<Utc>,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// Why an `error` run could not be judged. Absent means the check.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cause: Option<ErrorCause>,
  #[serde(default)]
  pub detail: RunDetail,
  #[serde(default)]
  pub artifacts: Vec<Artifact>,
  /// The trace context the run's requests carried, when any did.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub trace: Option<TraceContext>,
  /// The browser that ran the check, for the kinds that use one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<BrowserBuild>,
}

impl RunReport {
  /// The platform, not the check, kept this run from being judged.
  #[must_use]
  pub fn is_platform_error(&self) -> bool {
    self.status == RunStatus::Error && self.cause == Some(ErrorCause::Platform)
  }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<AssertionResult>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timings: Option<Timings>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response: Option<ResponseSummary>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tests: Vec<TestOutcome>,
  /// The first lines; the rest are in the run's network log.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub console: Vec<ConsoleEntry>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub web_vitals: Option<WebVitals>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub insights: Vec<InsightSummary>,
  /// Explore jobs: the page's accessibility snapshot.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub snapshot: Option<String>,
  /// Executor output, trimmed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub log: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub verdict: Option<Verdict>,
  /// A browser run's steps, each holding its actions.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub steps: Vec<Step>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exchange: Option<HttpExchange>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub page_errors: Vec<PageError>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub counts: Option<Counts>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub heartbeat: Option<HeartbeatMiss>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ping: Option<Ping>,
  /// Why evidence a person might expect is missing (not kept by the
  /// capture policy, or skipped during an outage).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub capture_note: Option<String>,
  /// DNS checks: what the resolver answered.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dns: Option<crate::detail::DnsAnswer>,
  /// TCP checks: the connection and what crossed it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tcp: Option<crate::detail::TcpExchange>,
  /// SSL checks: the certificate the server presented.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub certificate: Option<crate::detail::TlsDetails>,
  /// Multistep checks: each request in order, up to the one that failed.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub api_steps: Vec<crate::detail::ApiStepResult>,
  /// Accessibility checks: what axe-core and the page-quality audits found.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<crate::accessibility::AccessibilityAudit>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
/// Milliseconds per phase of an HTTP request.
pub struct Timings {
  #[serde(rename = "dnsMs")]
  pub dns: Option<u32>,
  #[serde(rename = "connectMs")]
  pub connect: Option<u32>,
  #[serde(rename = "tlsMs")]
  pub tls: Option<u32>,
  #[serde(rename = "firstByteMs")]
  pub first_byte: Option<u32>,
  #[serde(rename = "downloadMs", default, skip_serializing_if = "Option::is_none")]
  pub download: Option<u32>,
  #[serde(rename = "totalMs")]
  pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResponseSummary {
  pub status: u16,
  pub headers: Vec<(String, String)>,
  /// The first bytes of the body, for the run page.
  pub body_preview: String,
  pub body_bytes: u64,
  pub cert_expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TestOutcome {
  pub title: String,
  pub status: String,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebVitals {
  pub lcp_ms: Option<f64>,
  pub fcp_ms: Option<f64>,
  pub cls: Option<f64>,
  pub ttfb_ms: Option<f64>,
  pub load_ms: Option<f64>,
  pub requests: u32,
  /// Saturates at 4 GiB, far past any page.
  pub transfer_bytes: u32,
}

impl WebVitals {
  /// The value a budget on `metric` is judged against.
  #[must_use]
  pub fn get(&self, metric: crate::Metric) -> Option<f64> {
    use crate::Metric;
    match metric {
      Metric::Lcp => self.lcp_ms,
      Metric::Fcp => self.fcp_ms,
      Metric::Cls => self.cls,
      Metric::Ttfb => self.ttfb_ms,
      Metric::Load => self.load_ms,
      Metric::Requests => Some(f64::from(self.requests)),
      Metric::TransferBytes => Some(f64::from(self.transfer_bytes)),
    }
  }
}

/// One `DevTools` insight about the page load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InsightSummary {
  pub key: String,
  pub title: String,
  /// `pass`, `informative` or `fail`.
  pub severity: String,
  pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
  pub name: String,
  pub key: String,
  pub content_type: String,
  pub size: u64,
  /// Absent on runs recorded before artifacts had kinds; inferred from the
  /// content type then.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<ArtifactKind>,
  /// When the object is deleted; the run keeps its summary after that.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
  Trace,
  Video,
  Screenshot,
  PerfTrace,
  /// The run's network log, console and film strip (`detail.json.gz`).
  Detail,
  ErrorContext,
  Log,
}

impl Artifact {
  /// The kind, inferred from the content type for runs recorded before
  /// artifacts carried one.
  #[must_use]
  pub fn kind(&self) -> ArtifactKind {
    self.kind.unwrap_or_else(|| match self.content_type.as_str() {
      "application/zip" => ArtifactKind::Trace,
      t if t.starts_with("video/") => ArtifactKind::Video,
      t if t.starts_with("image/") => ArtifactKind::Screenshot,
      "application/gzip" if self.name == crate::detail::NETWORK_LOG => ArtifactKind::Detail,
      "application/gzip" => ArtifactKind::PerfTrace,
      "text/markdown" => ArtifactKind::ErrorContext,
      _ => ArtifactKind::Log,
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::check::TcpConfig;

  #[test]
  fn names_the_child_reads_are_reserved() {
    for name in [
      "PATH",
      "LD_PRELOAD",
      "DYLD_INSERT_LIBRARIES",
      "NODE_OPTIONS",
      "FERRIDRIVER_NO_INHERIT",
      "HTTPS_PROXY",
    ] {
      assert!(reserved_env_name(name), "{name}");
    }
    for name in ["API_TOKEN", "BASE_URL", "PATHNAME", "HOMEPAGE_URL", "MFA_SECRET"] {
      assert!(!reserved_env_name(name), "{name}");
    }
  }

  #[test]
  fn job_wire_shape_is_flat() {
    let job = Job {
      id: Uuid::nil(),
      kind: JobKind::Run,
      attempt: 0,
      task: Task::Check {
        spec: Box::new(CheckSpec {
          check_id: None,
          config: CheckConfig::Tcp(TcpConfig {
            host: "example.com".into(),
            port: 443,
            send: None,
            assertions: Vec::new(),
          }),
          timeout_ms: 5000,
          degraded_ms: None,
        }),
      },
      env: vec![EnvVar {
        name: "TOKEN".into(),
        value: "s3cr3t-token".into(),
        secret: true,
      }],
      lease_ms: 60_000,
      capture: CaptureDirective::default(),
      trace: None,
    };
    let value = serde_json::to_value(&job).unwrap();
    assert_eq!(value["task"]["type"], "check");
    assert_eq!(value["task"]["kind"], "tcp");
    assert_eq!(value["task"]["config"]["port"], 443);
    let back: Job = serde_json::from_value(value).unwrap();
    assert!(matches!(back.task, Task::Check { .. }));
    assert!(!format!("{job:?}").contains("s3cr3t-token"));
  }

  #[test]
  fn values_without_a_flag_are_secrets() {
    let old: EnvVar = serde_json::from_str(r#"{ "name": "TOKEN", "value": "s3cr3t" }"#).unwrap();
    assert!(old.secret, "a control plane that predates variables sends only secrets");
    let variable: EnvVar = serde_json::from_str(r#"{ "name": "BASE_URL", "value": "x", "secret": false }"#).unwrap();
    assert!(!variable.secret);
  }

  #[test]
  fn older_runners_are_outdated() {
    assert!(is_outdated("0.1.0", "0.2.0"));
    assert!(is_outdated("0.9.9", "1.0.0"));
    assert!(!is_outdated("0.2.0", "0.2.0"));
    assert!(!is_outdated("0.3.0-dev", "0.2.0"));
    assert!(!is_outdated("unknown", "0.2.0"));
  }
}
