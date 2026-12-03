//! One OpenTelemetry span per run, sent to the organization's collector
//! over OTLP/HTTP with the JSON encoding. The span is built when the run is
//! recorded and delivered from the outbox, so a collector that is down gets
//! it once it is back.
//! <https://opentelemetry.io/docs/specs/otlp/#otlphttp>

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use chrono::{DateTime, Utc};
use ferricheck_core::TraceContext;
use ferricheck_core::protocol::RunReport;
use rand::RngExt as _;
use serde_json::{Value, json};
use uuid::Uuid;

/// OTLP's `SPAN_KIND_CLIENT`: the run calls the target.
const SPAN_KIND_CLIENT: u8 = 3;
const STATUS_OK: u8 = 1;
const STATUS_ERROR: u8 = 2;

pub struct RunSpan<'a> {
  pub organization: &'a str,
  pub run_id: Uuid,
  pub run_url: String,
  pub check_id: Uuid,
  pub check_name: &'a str,
  pub check_kind: &'a str,
  pub project: &'a str,
  pub location_slug: &'a str,
  pub location_name: &'a str,
  pub status: &'a str,
  pub attempt: u16,
  pub trigger: &'a str,
  pub runner: Option<&'a str>,
  pub report: &'a RunReport,
}

fn string(key: &str, value: &str) -> Value {
  json!({ "key": key, "value": { "stringValue": value } })
}

fn int(key: &str, value: i64) -> Value {
  // int64 travels as a string in OTLP's JSON encoding.
  json!({ "key": key, "value": { "intValue": value.to_string() } })
}

fn nanos(at: DateTime<Utc>) -> String {
  at.timestamp_nanos_opt().unwrap_or_default().to_string()
}

/// The span's ids: the run's own trace context when its requests carried
/// one, so the target's spans hang under it; fresh ids otherwise.
fn ids(trace: Option<&TraceContext>) -> (String, String) {
  if let Some(trace) = trace.filter(|t| t.is_valid()) {
    return (trace.trace_id.clone(), trace.span_id.clone());
  }
  let mut rng = rand::rng();
  let trace: [u8; 16] = rng.random();
  let mut span: [u8; 8] = rng.random();
  span[7] |= 1;
  (hex::encode(trace), hex::encode(span))
}

/// An `ExportTraceServiceRequest` holding the run's span.
#[must_use]
pub fn export_request(span: &RunSpan<'_>) -> Value {
  let report = span.report;
  let (trace_id, span_id) = ids(report.trace.as_ref());
  let end = report.started_at + chrono::Duration::milliseconds(i64::from(report.duration_ms));
  let mut attributes = vec![
    string("ferricheck.run.id", &span.run_id.to_string()),
    string("ferricheck.run.status", span.status),
    string("ferricheck.run.trigger", span.trigger),
    int("ferricheck.run.attempt", i64::from(span.attempt)),
    int("ferricheck.run.duration_ms", i64::from(report.duration_ms)),
    string("ferricheck.run.url", &span.run_url),
    string("ferricheck.check.id", &span.check_id.to_string()),
    string("ferricheck.check.name", span.check_name),
    string("ferricheck.check.kind", span.check_kind),
    string("ferricheck.project", span.project),
    string("ferricheck.location.slug", span.location_slug),
    string("ferricheck.location.name", span.location_name),
  ];
  if let Some(cause) = report
    .cause
    .filter(|_| report.status == ferricheck_core::RunStatus::Error)
  {
    attributes.push(string("ferricheck.run.error_cause", cause.as_str()));
  }
  if let Some(runner) = span.runner {
    attributes.push(string("ferricheck.runner.name", runner));
  }
  if let Some(browser) = &report.browser {
    attributes.push(string("browser.name", browser.name.as_str()));
    attributes.push(string("browser.version", &browser.version));
  }
  if let Some(timings) = &report.detail.timings {
    for (key, value) in [
      ("ferricheck.timing.dns_ms", timings.dns),
      ("ferricheck.timing.connect_ms", timings.connect),
      ("ferricheck.timing.tls_ms", timings.tls),
      ("ferricheck.timing.first_byte_ms", timings.first_byte),
      ("ferricheck.timing.download_ms", timings.download),
      ("ferricheck.timing.total_ms", Some(timings.total)),
    ] {
      if let Some(value) = value {
        attributes.push(int(key, i64::from(value)));
      }
    }
  }
  if let Some(exchange) = &report.detail.exchange {
    attributes.push(string("http.request.method", &exchange.request.method));
    attributes.push(string("url.full", &exchange.request.url));
  }
  if let Some(response) = &report.detail.response {
    attributes.push(int("http.response.status_code", i64::from(response.status)));
  }
  let failed = matches!(span.status, "failed" | "error");
  let mut status = json!({ "code": if failed { STATUS_ERROR } else { STATUS_OK } });
  if let (true, Some(error)) = (failed, &report.error) {
    status["message"] = json!(error);
  }
  json!({
    "resourceSpans": [{
      "resource": { "attributes": [
        string("service.name", "ferricheck"),
        string("ferricheck.organization", span.organization),
      ] },
      "scopeSpans": [{
        "scope": { "name": "ferricheck", "version": env!("CARGO_PKG_VERSION") },
        "spans": [{
          "traceId": trace_id,
          "spanId": span_id,
          "name": span.check_name,
          "kind": SPAN_KIND_CLIENT,
          "startTimeUnixNano": nanos(report.started_at),
          "endTimeUnixNano": nanos(end),
          "attributes": attributes,
          "status": status,
        }],
      }],
    }],
  })
}

/// Where spans go: an endpoint ending in `/v1/traces` as given, any other
/// as the base `OTEL_EXPORTER_OTLP_ENDPOINT` would be.
#[must_use]
pub fn traces_url(endpoint: &str) -> String {
  let endpoint = endpoint.trim();
  if endpoint.trim_end_matches('/').ends_with("/v1/traces") {
    endpoint.to_owned()
  } else {
    format!("{}/v1/traces", endpoint.trim_end_matches('/'))
  }
}

/// A collector's refusal that a retry cannot fix.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Rejected(pub String);

/// Posts one export request. A 4xx other than 408 and 429 is final, as the
/// OTLP specification says; anything else is retried from the outbox.
pub async fn send(
  http: &crate::egress::Egress,
  endpoint: &str,
  headers: &BTreeMap<String, String>,
  body: &Value,
) -> anyhow::Result<()> {
  let mut request = http.post(traces_url(endpoint)).json(body);
  for (name, value) in headers {
    request = request.header(name, value);
  }
  let response = request.send().await.context("sending the span")?;
  let status = response.status();
  if status.is_success() {
    return Ok(());
  }
  let text = crate::egress::Egress::read_limited_lossy_utf8(response, 16 * 1024)
    .await
    .map_or_default(|(text, _)| text);
  let message = format!(
    "the collector answered {status}: {}",
    text.chars().take(300).collect::<String>()
  );
  if status.is_client_error() && status.as_u16() != 408 && status.as_u16() != 429 {
    return Err(Rejected(message).into());
  }
  bail!(message)
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::protocol::{RunDetail, Timings};

  #[test]
  fn spans_follow_the_runs_trace() {
    let report = RunReport {
      status: ferricheck_core::RunStatus::Failed,
      started_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
      duration_ms: 250,
      error: Some("Expected status code equals 200, got 503".into()),
      cause: None,
      detail: RunDetail {
        timings: Some(Timings {
          dns: Some(3),
          connect: Some(10),
          tls: None,
          first_byte: Some(200),
          download: Some(37),
          total: 250,
        }),
        ..RunDetail::default()
      },
      artifacts: Vec::new(),
      trace: Some(TraceContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
        span_id: "00f067aa0ba902b7".into(),
        state: None,
      }),
      browser: None,
      results: None,
    };
    let body = export_request(&RunSpan {
      organization: "acme",
      run_id: Uuid::nil(),
      run_url: "https://ferricheck.example.com/acme/runs/x".into(),
      check_id: Uuid::nil(),
      check_name: "API health",
      check_kind: "http",
      project: "default",
      location_slug: "office",
      location_name: "Office",
      status: "failed",
      attempt: 0,
      trigger: "schedule",
      runner: Some("runner-1"),
      report: &report,
    });
    let span = &body["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
    assert_eq!(span["traceId"], "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(span["spanId"], "00f067aa0ba902b7");
    assert_eq!(span["startTimeUnixNano"], "1700000000000000000");
    assert_eq!(span["endTimeUnixNano"], "1700000000250000000");
    assert_eq!(span["status"]["code"], 2);
    let attributes = span["attributes"].as_array().unwrap();
    assert!(attributes.contains(&int("ferricheck.timing.first_byte_ms", 200)));
    assert!(attributes.contains(&string("ferricheck.location.slug", "office")));
    assert_eq!(
      traces_url("https://otel.example.com/"),
      "https://otel.example.com/v1/traces"
    );
    assert_eq!(
      traces_url("https://otel.example.com/v1/traces"),
      "https://otel.example.com/v1/traces"
    );
  }
}
