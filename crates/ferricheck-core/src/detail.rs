//! The evidence a run carries for its page: what failed and why, the steps
//! of a browser run, the HTTP exchange, the network log. Every string in
//! here has had the job's secrets replaced before it left the runner.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// A deterministic reading of the evidence: the sentence a person reads
/// first, and where in the run it points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
  pub kind: FailureKind,
  pub summary: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub step_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub action_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub request_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expected: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub received: Option<String>,
  /// Line in the check's script.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  /// What the page showed instead: its first heading when the step failed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub observed: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
  Dns,
  Connect,
  Tls,
  Timeout,
  HttpStatus,
  Assertion,
  ElementNotFound,
  Navigation,
  ScriptError,
  PageCrash,
  Budget,
  HeartbeatMissed,
  Runner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum StepCategory {
  /// A `test.step`, or the whole test when it declares none.
  Step,
  Hook,
  /// A browser call: navigation, click, fill.
  Action,
  Expect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
  Passed,
  Failed,
  /// Started and never finished: the run timed out or crashed inside it.
  Interrupted,
}

/// A step of a browser run, or an action inside one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Step {
  pub id: String,
  pub title: String,
  pub category: StepCategory,
  pub status: StepStatus,
  /// From the run's start.
  pub start_ms: u32,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<StepError>,
  /// Film-strip frames nearest the start and the end; present when the
  /// run's trace was kept.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub frame_before: Option<Frame>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub frame_after: Option<Frame>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  #[cfg_attr(feature = "openapi", schema(no_recursion))]
  pub children: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StepError {
  pub message: String,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub call_log: Vec<String>,
  /// The page's accessibility tree when an `expect` failed in this step.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_snapshot: Option<String>,
}

/// One frame of the run's film strip: a JPEG inside one of its trace
/// artifacts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Frame {
  /// The artifact's name, `trace.zip`.
  pub trace: String,
  /// The entry inside it, `resources/<page>-<ms>.jpeg`.
  pub entry: String,
  pub at_ms: u32,
  pub width: u32,
  pub height: u32,
}

/// An HTTP check's request and every response it led to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HttpExchange {
  pub request: HttpRequest,
  /// One per request sent: the first, then each redirect followed.
  pub hops: Vec<HttpHop>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tls: Option<TlsDetails>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HttpRequest {
  pub method: String,
  pub url: String,
  pub headers: Vec<(String, String)>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HttpHop {
  pub url: String,
  /// `None` when the hop failed before a response.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status: Option<u16>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub http_version: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub remote_address: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub location: Option<String>,
  pub timings: crate::protocol::Timings,
  #[serde(default)]
  pub headers: Vec<(String, String)>,
  /// The phase that failed and why.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TlsDetails {
  pub protocol: String,
  pub cipher: String,
  pub subject: String,
  pub issuer: String,
  pub names: Vec<String>,
  pub valid_from: DateTime<Utc>,
  pub valid_to: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsRecord {
  pub record_type: String,
  pub value: String,
  pub ttl: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsAnswer {
  /// The server asked; absent when the runner's own resolver answered.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub nameserver: Option<String>,
  pub records: Vec<DnsRecord>,
}

/// What a TCP check wrote and read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TcpExchange {
  /// The address connected to.
  pub address: String,
  pub sent_bytes: u32,
  /// Whether the runner read a response; it does only when an assertion
  /// needs one.
  pub read: bool,
  /// The first bytes received, as text with control bytes written as
  /// escapes (`\r\n`, `\x00`).
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub received: String,
  pub received_bytes: u32,
  /// The server closed the connection, rather than going quiet.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub closed: bool,
}

/// One request of a multistep check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ApiStepResult {
  pub name: String,
  pub status: crate::model::RunStatus,
  pub duration_ms: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<crate::assertion::AssertionResult>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exchange: Option<HttpExchange>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response: Option<crate::protocol::ResponseSummary>,
  /// The values this step set for later ones, by name; the values
  /// themselves are redacted from everything reported.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extracted: Vec<String>,
}

/// Where a console line came from: the page, or the check's own script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleSource {
  Page,
  #[default]
  Script,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", from = "ConsoleWire")]
pub struct ConsoleEntry {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub at_ms: Option<u32>,
  #[serde(default)]
  pub source: ConsoleSource,
  /// `log`, `info`, `warning`, `error`, `debug`.
  pub level: String,
  pub text: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub location: Option<String>,
}

/// Runs recorded before console lines had structure stored bare strings.
#[derive(Deserialize)]
#[serde(untagged)]
enum ConsoleWire {
  Text(String),
  #[serde(rename_all = "camelCase")]
  Entry {
    #[serde(default)]
    at_ms: Option<u32>,
    #[serde(default)]
    source: ConsoleSource,
    level: String,
    text: String,
    #[serde(default)]
    location: Option<String>,
  },
}

impl From<ConsoleWire> for ConsoleEntry {
  fn from(wire: ConsoleWire) -> Self {
    match wire {
      ConsoleWire::Text(text) => Self {
        at_ms: None,
        source: ConsoleSource::Script,
        level: "log".to_owned(),
        text,
        location: None,
      },
      ConsoleWire::Entry {
        at_ms,
        source,
        level,
        text,
        location,
      } => Self {
        at_ms,
        source,
        level,
        text,
        location,
      },
    }
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageError {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub at_ms: Option<u32>,
  pub message: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub stack: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Counts {
  pub requests: u32,
  pub failed_requests: u32,
  pub console_errors: u32,
  pub page_errors: u32,
}

/// What a missed heartbeat expected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatMiss {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last_ping_at: Option<DateTime<Utc>>,
  pub period_seconds: u32,
  pub grace_seconds: u32,
  pub overdue_since: DateTime<Utc>,
}

/// Who sent a heartbeat ping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Ping {
  pub method: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub address: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
}

/// Request phases in milliseconds; `None` where the browser reported none.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RequestPhases {
  #[serde(rename = "dnsMs", default, skip_serializing_if = "Option::is_none")]
  pub dns: Option<f64>,
  #[serde(rename = "connectMs", default, skip_serializing_if = "Option::is_none")]
  pub connect: Option<f64>,
  #[serde(rename = "tlsMs", default, skip_serializing_if = "Option::is_none")]
  pub tls: Option<f64>,
  #[serde(rename = "waitMs", default, skip_serializing_if = "Option::is_none")]
  pub wait: Option<f64>,
  #[serde(rename = "receiveMs", default, skip_serializing_if = "Option::is_none")]
  pub receive: Option<f64>,
}

/// One request a browser made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NetworkEntry {
  pub id: String,
  pub method: String,
  pub url: String,
  /// 0 when no response arrived.
  pub status: u16,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub failure: Option<String>,
  #[serde(default)]
  pub mime_type: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size_bytes: Option<u64>,
  pub start_ms: u32,
  pub duration_ms: f64,
  #[serde(default)]
  pub phases: RequestPhases,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub server_ip: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub step_id: Option<String>,
  #[serde(default)]
  pub request_headers: Vec<(String, String)>,
  #[serde(default)]
  pub response_headers: Vec<(String, String)>,
}

impl NetworkEntry {
  /// A request that did not succeed. A missing `/favicon.ico` is not one:
  /// browsers ask for it unprompted, so on a site without one it would
  /// fail every run without the page ever requesting it.
  #[must_use]
  pub fn failed(&self) -> bool {
    let unprompted_favicon =
      self.status == 404 && url::Url::parse(&self.url).is_ok_and(|url| url.path() == "/favicon.ico");
    (self.status == 0 || self.status >= 400) && !unprompted_favicon
  }
}

/// The run's network and console in full, stored beside the run as
/// `detail.json.gz` and read only by the run page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NetworkLog {
  #[serde(default)]
  pub entries: Vec<NetworkEntry>,
  #[serde(default)]
  pub console: Vec<ConsoleEntry>,
  /// The film strip, for a run whose trace was kept.
  #[serde(default)]
  pub frames: Vec<Frame>,
}

/// Name of the artifact a [`NetworkLog`] is stored as.
pub const NETWORK_LOG: &str = "detail.json.gz";

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_missing_favicon_is_not_a_failed_request() {
    let entry = |url: &str, status: u16| -> NetworkEntry {
      serde_json::from_value(serde_json::json!({
        "id": "1", "method": "GET", "url": url, "status": status, "mimeType": "", "startMs": 0, "durationMs": 1.0
      }))
      .unwrap()
    };
    assert!(!entry("https://example.com/favicon.ico", 404).failed());
    assert!(entry("https://example.com/favicon.ico", 500).failed());
    assert!(entry("https://example.com/api/cart", 404).failed());
    assert!(entry("https://example.com/", 0).failed());
  }

  #[test]
  fn console_reads_old_bare_strings() {
    let entries: Vec<ConsoleEntry> = serde_json::from_value(
      serde_json::json!(["hello", { "level": "error", "text": "boom", "source": "page", "atMs": 12 }]),
    )
    .unwrap();
    assert_eq!(entries[0].text, "hello");
    assert_eq!(entries[0].source, ConsoleSource::Script);
    assert_eq!(entries[1].at_ms, Some(12));
    assert_eq!(entries[1].source, ConsoleSource::Page);
    let back = serde_json::to_value(&entries[0]).unwrap();
    assert_eq!(
      back,
      serde_json::json!({ "source": "script", "level": "log", "text": "hello" })
    );
  }

  #[test]
  fn steps_nest_and_round_trip() {
    let step = Step {
      id: "test.step@0".into(),
      title: "log in".into(),
      category: StepCategory::Step,
      status: StepStatus::Failed,
      start_ms: 0,
      duration_ms: 10,
      line: Some(4),
      error: None,
      frame_before: None,
      frame_after: Some(Frame {
        trace: "trace.zip".into(),
        entry: "resources/page@1-1.jpeg".into(),
        at_ms: 3,
        width: 800,
        height: 450,
      }),
      children: vec![Step {
        id: "call@2".into(),
        title: "Click getByRole('button')".into(),
        category: StepCategory::Action,
        status: StepStatus::Failed,
        start_ms: 1,
        duration_ms: 5,
        line: Some(5),
        error: Some(StepError {
          message: "Timeout".into(),
          call_log: vec!["waiting".into()],
          page_snapshot: None,
        }),
        frame_before: None,
        frame_after: None,
        children: vec![],
      }],
    };
    let value = serde_json::to_value(&step).unwrap();
    assert_eq!(value["children"][0]["error"]["callLog"][0], "waiting");
    assert_eq!(serde_json::from_value::<Step>(value).unwrap(), step);
  }
}
