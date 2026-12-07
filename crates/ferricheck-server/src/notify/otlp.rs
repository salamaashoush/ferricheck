//! OpenTelemetry traces and metrics for check runs, sent to the organization's
//! collector over OTLP/HTTP with the JSON encoding. Payloads are built when a
//! run is recorded and delivered from the outbox, so a collector that is down
//! gets them once it is back.
//! <https://opentelemetry.io/docs/specs/otlp/#otlphttp>

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use chrono::{DateTime, Duration, Utc};
use ferricheck_core::TraceContext;
use ferricheck_core::detail::{ApiStepResult, Step, StepCategory, StepStatus};
use ferricheck_core::protocol::{AuditScores, RunReport, TestOutcome, Timings, WebVitals};
use rand::RngExt as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// OTLP's `SPAN_KIND_INTERNAL`: a step or test executed inside a check run.
const SPAN_KIND_INTERNAL: u8 = 1;
/// OTLP's `SPAN_KIND_CLIENT`: the run or API step calls a target over the network.
const SPAN_KIND_CLIENT: u8 = 3;
const STATUS_OK: u8 = 1;
const STATUS_ERROR: u8 = 2;

/// Upper bound on child spans emitted for one run so large scripts stay bounded.
pub const MAX_CHILD_SPANS: usize = 128;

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
  let mut trace: [u8; 16] = rng.random();
  if trace == [0_u8; 16] {
    trace[15] = 1;
  }
  let mut span: [u8; 8] = rng.random();
  span[7] |= 1;
  (hex::encode(trace), hex::encode(span))
}

/// Deterministic, non-zero 16-hex child span ID derived from the run ID and a
/// stable step discriminator, guaranteed distinct from `root_span_id`.
fn child_span_id(run_id: Uuid, namespace: &str, discriminator: &str, root_span_id: &str) -> String {
  let mut hasher = Sha256::new();
  hasher.update(run_id.as_bytes());
  hasher.update(b":");
  hasher.update(namespace.as_bytes());
  hasher.update(b":");
  hasher.update(discriminator.as_bytes());
  let digest = hasher.finalize();
  let mut bytes = [0_u8; 8];
  bytes.copy_from_slice(&digest[..8]);
  if bytes == [0_u8; 8] {
    bytes[7] = 1;
  }
  let encoded = hex::encode(bytes);
  if encoded == root_span_id {
    bytes[7] ^= 1;
    if bytes == [0_u8; 8] {
      bytes[6] ^= 1;
    }
    return hex::encode(bytes);
  }
  encoded
}

fn push_timing_attributes(attributes: &mut Vec<Value>, timings: &Timings) {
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

fn resource_attributes(span: &RunSpan<'_>) -> Vec<Value> {
  vec![
    string("service.name", "ferricheck"),
    string("ferricheck.organization", span.organization),
  ]
}

fn span_status(failed: bool, error: Option<&str>) -> Value {
  let mut status = json!({ "code": if failed { STATUS_ERROR } else { STATUS_OK } });
  if let (true, Some(error)) = (failed, error) {
    status["message"] = json!(error);
  }
  status
}

fn build_root_span(span: &RunSpan<'_>, trace_id: &str, span_id: &str, end: DateTime<Utc>) -> Value {
  let report = span.report;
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
    push_timing_attributes(&mut attributes, timings);
  }
  if let Some(exchange) = &report.detail.exchange {
    attributes.push(string("http.request.method", &exchange.request.method));
    attributes.push(string("url.full", &exchange.request.url));
  }
  if let Some(response) = &report.detail.response {
    attributes.push(int("http.response.status_code", i64::from(response.status)));
  }
  let failed = matches!(span.status, "failed" | "error");
  json!({
    "traceId": trace_id,
    "spanId": span_id,
    "name": span.check_name,
    "kind": SPAN_KIND_CLIENT,
    "startTimeUnixNano": nanos(report.started_at),
    "endTimeUnixNano": nanos(end),
    "attributes": attributes,
    "status": span_status(failed, report.error.as_deref()),
  })
}

fn build_api_step_span(
  step: &ApiStepResult,
  index: usize,
  start: DateTime<Utc>,
  run_id: Uuid,
  trace_id: &str,
  root_span_id: &str,
) -> (Value, DateTime<Utc>) {
  let step_end = start + Duration::milliseconds(i64::from(step.duration_ms));
  let span_id = child_span_id(run_id, "api_step", &format!("{index}:{}", step.name), root_span_id);
  let mut attributes = vec![
    string("ferricheck.step.kind", "api"),
    int("ferricheck.step.index", i64::try_from(index).unwrap_or(i64::MAX)),
    string("ferricheck.step.name", &step.name),
    string("ferricheck.step.status", step.status.as_str()),
    int("ferricheck.step.duration_ms", i64::from(step.duration_ms)),
  ];
  if let Some(exchange) = &step.exchange {
    attributes.push(string("http.request.method", &exchange.request.method));
    attributes.push(string("url.full", &exchange.request.url));
    if let Some(last_hop) = exchange.hops.last() {
      push_timing_attributes(&mut attributes, &last_hop.timings);
    }
  }
  let response_status = step.response.as_ref().map(|response| response.status).or_else(|| {
    step
      .exchange
      .as_ref()
      .and_then(|exchange| exchange.hops.last())
      .and_then(|hop| hop.status)
  });
  if let Some(status_code) = response_status {
    attributes.push(int("http.response.status_code", i64::from(status_code)));
  }
  let name = if step.name.is_empty() {
    format!("step {}", index + 1)
  } else {
    step.name.clone()
  };
  let value = json!({
    "traceId": trace_id,
    "spanId": span_id,
    "parentSpanId": root_span_id,
    "name": name,
    "kind": SPAN_KIND_CLIENT,
    "startTimeUnixNano": nanos(start),
    "endTimeUnixNano": nanos(step_end),
    "attributes": attributes,
    "status": span_status(step.status.is_failure(), step.error.as_deref()),
  });
  (value, step_end)
}

fn append_api_step_spans(spans: &mut Vec<Value>, span: &RunSpan<'_>, trace_id: &str, root_span_id: &str) {
  let mut cursor = span.report.started_at;
  for (index, step) in span.report.detail.api_steps.iter().enumerate() {
    if spans.len() > MAX_CHILD_SPANS {
      break;
    }
    let (child, next_cursor) = build_api_step_span(step, index, cursor, span.run_id, trace_id, root_span_id);
    spans.push(child);
    cursor = next_cursor;
  }
}

const fn step_category_str(category: StepCategory) -> &'static str {
  match category {
    StepCategory::Step => "step",
    StepCategory::Hook => "hook",
    StepCategory::Action => "action",
    StepCategory::Expect => "expect",
  }
}

const fn step_status_str(status: StepStatus) -> &'static str {
  match status {
    StepStatus::Passed => "passed",
    StepStatus::Failed => "failed",
    StepStatus::Interrupted => "interrupted",
  }
}

fn append_browser_step_spans(
  spans: &mut Vec<Value>,
  steps: &[Step],
  run_id: Uuid,
  started_at: DateTime<Utc>,
  trace_id: &str,
  parent_span_id: &str,
  root_span_id: &str,
) {
  for (index, step) in steps.iter().enumerate() {
    if spans.len() > MAX_CHILD_SPANS {
      break;
    }
    let span_id = child_span_id(
      run_id,
      "browser_step",
      &format!("{parent_span_id}:{index}:{}", step.id),
      root_span_id,
    );
    let step_start = started_at + Duration::milliseconds(i64::from(step.start_ms));
    let step_end = step_start + Duration::milliseconds(i64::from(step.duration_ms));
    let mut attributes = vec![
      string("ferricheck.step.kind", "browser_step"),
      string("ferricheck.step.id", &step.id),
      string("ferricheck.step.category", step_category_str(step.category)),
      string("ferricheck.step.status", step_status_str(step.status)),
      int("ferricheck.step.duration_ms", i64::from(step.duration_ms)),
    ];
    if let Some(line) = step.line {
      attributes.push(int("code.lineno", i64::from(line)));
    }
    let failed = step.status != StepStatus::Passed;
    let error = step.error.as_ref().map(|err| err.message.as_str());
    spans.push(json!({
      "traceId": trace_id,
      "spanId": span_id,
      "parentSpanId": parent_span_id,
      "name": step.title,
      "kind": SPAN_KIND_INTERNAL,
      "startTimeUnixNano": nanos(step_start),
      "endTimeUnixNano": nanos(step_end),
      "attributes": attributes,
      "status": span_status(failed, error),
    }));
    if !step.children.is_empty() {
      append_browser_step_spans(
        spans,
        &step.children,
        run_id,
        started_at,
        trace_id,
        &span_id,
        root_span_id,
      );
    }
  }
}

/// Splits a multi-browser test title like `"[firefox] checkout › pays"` into
/// `(Some("firefox"), "checkout › pays")`.
fn parse_browser_title(title: &str) -> (Option<&str>, &str) {
  if let Some(rest) = title.strip_prefix('[')
    && let Some((browser, name)) = rest.split_once("] ")
    && !browser.is_empty()
  {
    return (Some(browser), name);
  }
  (None, title)
}

fn test_attempt_and_start(span: &RunSpan<'_>, index: usize, fallback_start: DateTime<Utc>) -> (i64, DateTime<Utc>) {
  let outcome = span
    .report
    .results
    .as_ref()
    .and_then(|results| results.finished.get(index))
    .map(|event| &event.event["outcome"]);
  let attempt = outcome
    .and_then(|out| out["retry"].as_u64().or_else(|| out["attempt"].as_u64()))
    .and_then(|value| i64::try_from(value).ok())
    .unwrap_or_else(|| i64::from(span.attempt));
  let started_at = outcome
    .and_then(|out| out["start_time_ms"].as_i64())
    .filter(|ms| *ms > 0)
    .and_then(DateTime::from_timestamp_millis)
    .unwrap_or(fallback_start);
  (attempt, started_at)
}

fn build_browser_test_span(
  test: &TestOutcome,
  index: usize,
  start: DateTime<Utc>,
  attempt: i64,
  span: &RunSpan<'_>,
  trace_id: &str,
  root_span_id: &str,
) -> (Value, DateTime<Utc>) {
  let test_end = start + Duration::milliseconds(i64::from(test.duration_ms));
  let (browser_from_title, clean_name) = parse_browser_title(&test.title);
  let test_name = if clean_name.is_empty() {
    test.title.as_str()
  } else {
    clean_name
  };
  let browser = browser_from_title.or_else(|| span.report.browser.as_ref().map(|b| b.name.as_str()));
  let span_id = child_span_id(
    span.run_id,
    "browser_test",
    &format!("{index}:{attempt}:{}", test.title),
    root_span_id,
  );
  let mut attributes = vec![
    string("ferricheck.step.kind", "browser_test"),
    int("ferricheck.test.index", i64::try_from(index).unwrap_or(i64::MAX)),
    string("ferricheck.test.name", test_name),
    string("ferricheck.test.status", &test.status),
    int("ferricheck.test.attempt", attempt),
    int("ferricheck.test.duration_ms", i64::from(test.duration_ms)),
  ];
  if let Some(browser_name) = browser {
    attributes.push(string("browser.name", browser_name));
    if let Some(report_browser) = &span.report.browser
      && report_browser.name.as_str() == browser_name
    {
      attributes.push(string("browser.version", &report_browser.version));
    }
  }
  let failed = !matches!(test.status.as_str(), "passed" | "expected" | "skipped");
  let value = json!({
    "traceId": trace_id,
    "spanId": span_id,
    "parentSpanId": root_span_id,
    "name": test_name,
    "kind": SPAN_KIND_INTERNAL,
    "startTimeUnixNano": nanos(start),
    "endTimeUnixNano": nanos(test_end),
    "attributes": attributes,
    "status": span_status(failed, test.error.as_deref()),
  });
  (value, test_end)
}

fn append_browser_test_spans(spans: &mut Vec<Value>, span: &RunSpan<'_>, trace_id: &str, root_span_id: &str) {
  let mut cursor = span.report.started_at;
  for (index, test) in span.report.detail.tests.iter().enumerate() {
    if spans.len() > MAX_CHILD_SPANS {
      break;
    }
    let (attempt, start) = test_attempt_and_start(span, index, cursor);
    let (child, test_end) = build_browser_test_span(test, index, start, attempt, span, trace_id, root_span_id);
    spans.push(child);
    cursor = test_end;
  }
}

/// An `ExportTraceServiceRequest` holding the run's root span and any correlated
/// step-level child spans (multistep API steps, browser steps, and browser tests).
#[must_use]
pub fn export_request(span: &RunSpan<'_>) -> Value {
  let report = span.report;
  let (trace_id, root_span_id) = ids(report.trace.as_ref());
  let end = report.started_at + Duration::milliseconds(i64::from(report.duration_ms));
  let mut spans = vec![build_root_span(span, &trace_id, &root_span_id, end)];

  append_api_step_spans(&mut spans, span, &trace_id, &root_span_id);
  append_browser_step_spans(
    &mut spans,
    &report.detail.steps,
    span.run_id,
    report.started_at,
    &trace_id,
    &root_span_id,
    &root_span_id,
  );
  append_browser_test_spans(&mut spans, span, &trace_id, &root_span_id);

  json!({
    "resourceSpans": [{
      "resource": { "attributes": resource_attributes(span) },
      "scopeSpans": [{
        "scope": { "name": "ferricheck", "version": env!("CARGO_PKG_VERSION") },
        "spans": spans,
      }],
    }],
  })
}

fn base_metric_attributes(span: &RunSpan<'_>) -> Vec<Value> {
  vec![
    string("ferricheck.check.id", &span.check_id.to_string()),
    string("ferricheck.check.name", span.check_name),
    string("ferricheck.check.kind", span.check_kind),
    string("ferricheck.project", span.project),
    string("ferricheck.location.slug", span.location_slug),
    string("ferricheck.location.name", span.location_name),
    string("ferricheck.run.status", span.status),
    string("ferricheck.run.trigger", span.trigger),
  ]
}

fn gauge_int_point(start_nanos: &str, time_nanos: &str, value: i64, attributes: &[Value]) -> Value {
  json!({
    "attributes": attributes,
    "startTimeUnixNano": start_nanos,
    "timeUnixNano": time_nanos,
    "asInt": value.to_string(),
  })
}

fn gauge_double_point(start_nanos: &str, time_nanos: &str, value: f64, attributes: &[Value]) -> Value {
  json!({
    "attributes": attributes,
    "startTimeUnixNano": start_nanos,
    "timeUnixNano": time_nanos,
    "asDouble": value,
  })
}

fn gauge_metric(name: &str, unit: &str, data_points: &[Value]) -> Value {
  json!({
    "name": name,
    "unit": unit,
    "gauge": {
      "dataPoints": data_points,
    },
  })
}

/// Normalizes a user-defined `check.metric` name into a collector-safe `OTel`
/// metric suffix (`[a-z0-9._]`, no leading/trailing separators, max 64 chars).
fn sanitize_metric_name(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len().min(64));
  let mut prev_sep = true;
  for ch in raw.chars() {
    if out.len() >= 64 {
      break;
    }
    if ch.is_ascii_alphanumeric() {
      out.push(ch.to_ascii_lowercase());
      prev_sep = false;
    } else if ch == '.' {
      if !prev_sep {
        out.push('.');
        prev_sep = true;
      }
    } else if !prev_sep {
      out.push('_');
      prev_sep = true;
    }
  }
  while out.ends_with(['_', '.']) {
    out.pop();
  }
  if out.is_empty() { "unnamed".to_owned() } else { out }
}

fn push_web_vitals_metrics(
  metrics: &mut Vec<Value>,
  vitals: &WebVitals,
  start_nanos: &str,
  time_nanos: &str,
  base_attrs: &[Value],
) {
  let series = [
    ("ferricheck.web_vitals.lcp_ms", "ms", vitals.lcp_ms),
    ("ferricheck.web_vitals.fcp_ms", "ms", vitals.fcp_ms),
    ("ferricheck.web_vitals.cls", "1", vitals.cls),
    ("ferricheck.web_vitals.ttfb_ms", "ms", vitals.ttfb_ms),
    ("ferricheck.web_vitals.tbt_ms", "ms", vitals.tbt_ms),
    ("ferricheck.web_vitals.inp_ms", "ms", vitals.inp_ms),
    ("ferricheck.web_vitals.score", "1", vitals.score.map(f64::from)),
  ];
  for (name, unit, value) in series {
    if let Some(value) = value.filter(|v| v.is_finite()) {
      metrics.push(gauge_metric(
        name,
        unit,
        &[gauge_double_point(start_nanos, time_nanos, value, base_attrs)],
      ));
    }
  }
}

fn push_custom_metrics(
  metrics: &mut Vec<Value>,
  report: &RunReport,
  start_nanos: &str,
  time_nanos: &str,
  base_attrs: &[Value],
) {
  let mut grouped: Vec<(String, String, Vec<Value>)> = Vec::new();
  for metric in &report.detail.metrics {
    if !metric.value.is_finite() {
      continue;
    }
    let otel_name = format!("ferricheck.custom.{}", sanitize_metric_name(&metric.name));
    let unit = metric
      .unit
      .as_deref()
      .map(str::trim)
      .filter(|u| !u.is_empty())
      .unwrap_or("1");
    let mut attrs = base_attrs.to_vec();
    attrs.push(string("ferricheck.metric.name", &metric.name));
    attrs.push(string("unit", unit));
    if let Some(test) = &metric.test {
      attrs.push(string("ferricheck.test.name", test));
    }
    let point = gauge_double_point(start_nanos, time_nanos, metric.value, &attrs);
    if let Some((_, _, points)) = grouped.iter_mut().find(|(name, _, _)| *name == otel_name) {
      points.push(point);
    } else {
      grouped.push((otel_name, unit.to_owned(), vec![point]));
    }
  }
  for (name, unit, points) in grouped {
    metrics.push(gauge_metric(&name, &unit, &points));
  }
}

fn push_audit_score_metrics(
  metrics: &mut Vec<Value>,
  scores: AuditScores,
  start_nanos: &str,
  time_nanos: &str,
  base_attrs: &[Value],
) {
  let categories = [
    ("performance", scores.performance),
    ("accessibility", scores.accessibility),
    ("best_practices", scores.best_practices),
    ("seo", scores.seo),
    ("security", scores.security),
  ];
  let mut points = Vec::new();
  for (category, score) in categories {
    if let Some(score) = score {
      let mut attrs = base_attrs.to_vec();
      attrs.push(string("category", category));
      points.push(gauge_double_point(start_nanos, time_nanos, f64::from(score), &attrs));
    }
  }
  if !points.is_empty() {
    metrics.push(gauge_metric("ferricheck.audit.score", "1", &points));
  }
}

/// An `ExportMetricsServiceRequest` holding gauge series for the check run:
/// availability (`ferricheck.check.up`), latency (`ferricheck.check.duration_ms`),
/// Core Web Vitals, custom script metrics, and audit category scores.
#[must_use]
pub fn export_metrics_request(span: &RunSpan<'_>) -> Value {
  let report = span.report;
  let end = report.started_at + Duration::milliseconds(i64::from(report.duration_ms));
  let start_nanos = nanos(report.started_at);
  let end_nanos = nanos(end);
  let base_attrs = base_metric_attributes(span);

  let up = i64::from(matches!(span.status, "passed" | "degraded"));
  let mut metrics = vec![
    gauge_metric(
      "ferricheck.check.up",
      "1",
      &[gauge_int_point(&start_nanos, &end_nanos, up, &base_attrs)],
    ),
    gauge_metric(
      "ferricheck.check.duration_ms",
      "ms",
      &[gauge_double_point(
        &start_nanos,
        &end_nanos,
        f64::from(report.duration_ms),
        &base_attrs,
      )],
    ),
  ];

  if let Some(vitals) = &report.detail.web_vitals {
    push_web_vitals_metrics(&mut metrics, vitals, &start_nanos, &end_nanos, &base_attrs);
  }
  if !report.detail.metrics.is_empty() {
    push_custom_metrics(&mut metrics, report, &start_nanos, &end_nanos, &base_attrs);
  }
  if let Some(audit) = &report.detail.audit {
    push_audit_score_metrics(&mut metrics, audit.scores, &start_nanos, &end_nanos, &base_attrs);
  }

  json!({
    "resourceMetrics": [{
      "resource": { "attributes": resource_attributes(span) },
      "scopeMetrics": [{
        "scope": { "name": "ferricheck", "version": env!("CARGO_PKG_VERSION") },
        "metrics": metrics,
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

/// Where metrics go: maps a base `OTEL_EXPORTER_OTLP_ENDPOINT` or a `/v1/traces`
/// collector URL to `/v1/metrics`, leaving an explicit `/v1/metrics` URL intact.
#[must_use]
pub fn metrics_url(endpoint: &str) -> String {
  let trimmed = endpoint.trim().trim_end_matches('/');
  if trimmed.ends_with("/v1/metrics") {
    trimmed.to_owned()
  } else if let Some(base) = trimmed.strip_suffix("/v1/traces") {
    format!("{base}/v1/metrics")
  } else {
    format!("{trimmed}/v1/metrics")
  }
}

/// A collector's refusal that a retry cannot fix.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Rejected(pub String);

async fn send_to(
  http: &crate::egress::Egress,
  url: String,
  headers: &BTreeMap<String, String>,
  body: &Value,
  context_label: &str,
) -> anyhow::Result<()> {
  let mut request = http.post(url).json(body);
  for (name, value) in headers {
    request = request.header(name, value);
  }
  let response = request
    .send()
    .await
    .with_context(|| format!("sending {context_label}"))?;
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

/// Posts one trace export request. A 4xx other than 408 and 429 is final, as the
/// OTLP specification says; anything else is retried from the outbox.
pub async fn send(
  http: &crate::egress::Egress,
  endpoint: &str,
  headers: &BTreeMap<String, String>,
  body: &Value,
) -> anyhow::Result<()> {
  send_to(http, traces_url(endpoint), headers, body, "the span").await
}

/// Posts one metrics export request to [`metrics_url`], applying the same OTLP
/// retry and rejection semantics as [`send`].
pub async fn send_metrics(
  http: &crate::egress::Egress,
  endpoint: &str,
  headers: &BTreeMap<String, String>,
  body: &Value,
) -> anyhow::Result<()> {
  send_to(http, metrics_url(endpoint), headers, body, "metrics").await
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::RunStatus;
  use ferricheck_core::check::BrowserName;
  use ferricheck_core::check_api::ScriptMetric;
  use ferricheck_core::detail::{HttpExchange, HttpHop, HttpRequest, StepError};
  use ferricheck_core::protocol::{AuditSummary, BrowserBuild, ResponseSummary, RunDetail};
  use ferricheck_core::suite::{ForwardedEvent, UnitResults};

  fn sample_span<'a>(report: &'a RunReport, check_kind: &'a str, status: &'a str) -> RunSpan<'a> {
    RunSpan {
      organization: "acme",
      run_id: Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0042),
      run_url: "https://ferricheck.example.com/acme/runs/x".into(),
      check_id: Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001),
      check_name: "API health",
      check_kind,
      project: "default",
      location_slug: "office",
      location_name: "Office",
      status,
      attempt: 0,
      trigger: "schedule",
      runner: Some("runner-1"),
      report,
    }
  }

  fn is_valid_non_zero_span_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) && id != "0000000000000000"
  }

  fn find_attr<'a>(attrs: &'a [Value], key: &str) -> Option<&'a Value> {
    attrs
      .iter()
      .find(|entry| entry["key"] == key)
      .map(|entry| &entry["value"])
  }

  #[test]
  fn spans_follow_the_runs_trace() {
    let report = RunReport {
      status: RunStatus::Failed,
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
    let body = export_request(&sample_span(&report, "http", "failed"));
    let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 1);
    let span = &spans[0];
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

  fn sample_multistep_report() -> RunReport {
    RunReport {
      status: RunStatus::Failed,
      started_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
      duration_ms: 350,
      error: Some("step 2 failed: 500".into()),
      cause: None,
      detail: RunDetail {
        api_steps: vec![
          ApiStepResult {
            name: "Create session".into(),
            status: RunStatus::Passed,
            duration_ms: 120,
            error: None,
            assertions: vec![],
            exchange: Some(HttpExchange {
              request: HttpRequest {
                method: "POST".into(),
                url: "https://api.example.com/sessions".into(),
                headers: vec![],
                body: None,
              },
              hops: vec![HttpHop {
                url: "https://api.example.com/sessions".into(),
                status: Some(201),
                http_version: Some("HTTP/2".into()),
                remote_address: None,
                location: None,
                timings: Timings {
                  dns: Some(5),
                  connect: Some(15),
                  tls: Some(20),
                  first_byte: Some(70),
                  download: Some(10),
                  total: 120,
                },
                headers: vec![],
                error: None,
              }],
              tls: None,
            }),
            response: Some(ResponseSummary {
              status: 201,
              headers: vec![],
              body_preview: String::new(),
              body_bytes: 42,
              cert_expires_at: None,
            }),
            extracted: vec!["token".into()],
          },
          ApiStepResult {
            name: "Fetch profile".into(),
            status: RunStatus::Failed,
            duration_ms: 230,
            error: Some("Expected 200, got 500".into()),
            assertions: vec![],
            exchange: Some(HttpExchange {
              request: HttpRequest {
                method: "GET".into(),
                url: "https://api.example.com/me".into(),
                headers: vec![],
                body: None,
              },
              hops: vec![HttpHop {
                url: "https://api.example.com/me".into(),
                status: Some(500),
                http_version: None,
                remote_address: None,
                location: None,
                timings: Timings {
                  first_byte: Some(210),
                  total: 230,
                  ..Timings::default()
                },
                headers: vec![],
                error: None,
              }],
              tls: None,
            }),
            response: None,
            extracted: vec![],
          },
        ],
        ..RunDetail::default()
      },
      artifacts: vec![],
      trace: Some(TraceContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
        span_id: "00f067aa0ba902b7".into(),
        state: None,
      }),
      browser: None,
      results: None,
    }
  }

  #[test]
  fn multistep_api_steps_emit_correlated_child_spans() {
    let report = sample_multistep_report();
    let run_span = sample_span(&report, "multistep", "failed");
    let first = export_request(&run_span);
    let second = export_request(&run_span);
    assert_eq!(first, second, "child span IDs must be deterministic across calls");

    let spans = first["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 3);
    let root_id = spans[0]["spanId"].as_str().unwrap();
    assert_eq!(root_id, "00f067aa0ba902b7");

    let step1 = &spans[1];
    assert_eq!(step1["traceId"], "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(step1["parentSpanId"], root_id);
    assert!(is_valid_non_zero_span_id(step1["spanId"].as_str().unwrap()));
    assert_ne!(step1["spanId"], root_id);
    assert_eq!(step1["name"], "Create session");
    assert_eq!(step1["kind"], SPAN_KIND_CLIENT);
    assert_eq!(step1["startTimeUnixNano"], "1700000000000000000");
    assert_eq!(step1["endTimeUnixNano"], "1700000000120000000");
    assert_eq!(step1["status"]["code"], STATUS_OK);
    let attrs1 = step1["attributes"].as_array().unwrap();
    assert_eq!(find_attr(attrs1, "http.request.method").unwrap()["stringValue"], "POST");
    assert_eq!(
      find_attr(attrs1, "url.full").unwrap()["stringValue"],
      "https://api.example.com/sessions"
    );
    assert_eq!(
      find_attr(attrs1, "http.response.status_code").unwrap()["intValue"],
      "201"
    );
    assert_eq!(
      find_attr(attrs1, "ferricheck.timing.first_byte_ms").unwrap()["intValue"],
      "70"
    );

    let step2 = &spans[2];
    assert_eq!(step2["parentSpanId"], root_id);
    assert!(is_valid_non_zero_span_id(step2["spanId"].as_str().unwrap()));
    assert_ne!(step2["spanId"], step1["spanId"]);
    assert_eq!(step2["startTimeUnixNano"], "1700000000120000000");
    assert_eq!(step2["endTimeUnixNano"], "1700000000350000000");
    assert_eq!(step2["status"]["code"], STATUS_ERROR);
    assert_eq!(step2["status"]["message"], "Expected 200, got 500");
    let attrs2 = step2["attributes"].as_array().unwrap();
    assert_eq!(find_attr(attrs2, "http.request.method").unwrap()["stringValue"], "GET");
    assert_eq!(
      find_attr(attrs2, "http.response.status_code").unwrap()["intValue"],
      "500"
    );
  }

  fn sample_browser_report() -> RunReport {
    RunReport {
      status: RunStatus::Failed,
      started_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
      duration_ms: 900,
      error: Some("locator timeout".into()),
      cause: None,
      detail: RunDetail {
        steps: vec![Step {
          id: "test.step@0".into(),
          title: "Sign in".into(),
          category: StepCategory::Step,
          status: StepStatus::Failed,
          start_ms: 10,
          duration_ms: 400,
          line: Some(12),
          error: None,
          frame_before: None,
          frame_after: None,
          children: vec![Step {
            id: "call@1".into(),
            title: "Click Submit".into(),
            category: StepCategory::Action,
            status: StepStatus::Failed,
            start_ms: 50,
            duration_ms: 300,
            line: Some(15),
            error: Some(StepError {
              message: "Element not found".into(),
              call_log: vec![],
              page_snapshot: None,
            }),
            frame_before: None,
            frame_after: None,
            children: vec![],
          }],
        }],
        tests: vec![
          TestOutcome {
            title: "[firefox] checkout › add to cart".into(),
            status: "passed".into(),
            duration_ms: 300,
            error: None,
          },
          TestOutcome {
            title: "checkout › pay".into(),
            status: "failed".into(),
            duration_ms: 600,
            error: Some("locator timeout".into()),
          },
        ],
        ..RunDetail::default()
      },
      artifacts: vec![],
      trace: Some(TraceContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
        span_id: "00f067aa0ba902b7".into(),
        state: None,
      }),
      browser: Some(BrowserBuild {
        name: BrowserName::Chromium,
        version: "130.0".into(),
      }),
      results: Some(UnitResults {
        tests: vec![],
        finished: vec![
          ForwardedEvent {
            seq: 1,
            stable_id: None,
            event: json!({ "outcome": { "retry": 0, "start_time_ms": 1_700_000_000_000_i64 } }),
            artifacts: vec![],
            visual: vec![],
          },
          ForwardedEvent {
            seq: 2,
            stable_id: None,
            event: json!({ "outcome": { "retry": 2, "start_time_ms": 1_700_000_000_300_i64 } }),
            artifacts: vec![],
            visual: vec![],
          },
        ],
      }),
    }
  }

  #[test]
  fn browser_steps_and_tests_emit_nested_and_correlated_child_spans() {
    let report = sample_browser_report();
    let body = export_request(&sample_span(&report, "browser", "failed"));
    let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().unwrap();
    // root + 2 nested browser steps + 2 browser test outcomes
    assert_eq!(spans.len(), 5);
    let root_id = spans[0]["spanId"].as_str().unwrap();

    // Top-level browser step attaches to root; nested action attaches to parent step.
    let parent_step = &spans[1];
    let child_action = &spans[2];
    assert_eq!(parent_step["parentSpanId"], root_id);
    assert_eq!(child_action["parentSpanId"], parent_step["spanId"]);
    assert!(is_valid_non_zero_span_id(parent_step["spanId"].as_str().unwrap()));
    assert!(is_valid_non_zero_span_id(child_action["spanId"].as_str().unwrap()));
    assert_eq!(child_action["status"]["code"], STATUS_ERROR);
    assert_eq!(child_action["status"]["message"], "Element not found");
    assert_eq!(
      find_attr(child_action["attributes"].as_array().unwrap(), "code.lineno").unwrap()["intValue"],
      "15"
    );

    // Browser test spans correlate to root and carry browser + attempt + status.
    let test1 = &spans[3];
    assert_eq!(test1["parentSpanId"], root_id);
    assert_eq!(test1["name"], "checkout › add to cart");
    assert_eq!(test1["status"]["code"], STATUS_OK);
    let test1_attrs = test1["attributes"].as_array().unwrap();
    assert_eq!(
      find_attr(test1_attrs, "browser.name").unwrap()["stringValue"],
      "firefox"
    );
    assert_eq!(
      find_attr(test1_attrs, "ferricheck.test.attempt").unwrap()["intValue"],
      "0"
    );

    let test2 = &spans[4];
    assert_eq!(test2["parentSpanId"], root_id);
    assert_eq!(test2["name"], "checkout › pay");
    assert_eq!(test2["status"]["code"], STATUS_ERROR);
    assert_eq!(test2["status"]["message"], "locator timeout");
    let test2_attrs = test2["attributes"].as_array().unwrap();
    assert_eq!(
      find_attr(test2_attrs, "browser.name").unwrap()["stringValue"],
      "chromium"
    );
    assert_eq!(
      find_attr(test2_attrs, "browser.version").unwrap()["stringValue"],
      "130.0"
    );
    assert_eq!(
      find_attr(test2_attrs, "ferricheck.test.attempt").unwrap()["intValue"],
      "2"
    );
  }

  #[test]
  fn child_spans_respect_max_cap() {
    let api_steps: Vec<ApiStepResult> = (0..150)
      .map(|i| ApiStepResult {
        name: format!("step-{i}"),
        status: RunStatus::Passed,
        duration_ms: 5,
        error: None,
        assertions: vec![],
        exchange: None,
        response: None,
        extracted: vec![],
      })
      .collect();
    let report = RunReport {
      status: RunStatus::Passed,
      started_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
      duration_ms: 750,
      error: None,
      cause: None,
      detail: RunDetail {
        api_steps,
        ..RunDetail::default()
      },
      artifacts: vec![],
      trace: None,
      browser: None,
      results: None,
    };
    let body = export_request(&sample_span(&report, "multistep", "passed"));
    let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 1 + MAX_CHILD_SPANS);
  }

  #[test]
  fn metrics_url_maps_base_and_traces_endpoints() {
    assert_eq!(
      metrics_url("https://otel.example.com"),
      "https://otel.example.com/v1/metrics"
    );
    assert_eq!(
      metrics_url("https://otel.example.com/"),
      "https://otel.example.com/v1/metrics"
    );
    assert_eq!(
      metrics_url("https://otel.example.com/v1/traces"),
      "https://otel.example.com/v1/metrics"
    );
    assert_eq!(
      metrics_url("https://otel.example.com/v1/traces/"),
      "https://otel.example.com/v1/metrics"
    );
    assert_eq!(
      metrics_url("https://otel.example.com/otlp/v1/traces"),
      "https://otel.example.com/otlp/v1/metrics"
    );
    assert_eq!(
      metrics_url("https://otel.example.com/v1/metrics"),
      "https://otel.example.com/v1/metrics"
    );
    assert_eq!(
      metrics_url("  https://otel.example.com/v1/metrics/  "),
      "https://otel.example.com/v1/metrics"
    );
  }

  fn sample_metrics_report() -> RunReport {
    RunReport {
      status: RunStatus::Degraded,
      started_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
      duration_ms: 1_420,
      error: None,
      cause: None,
      detail: RunDetail {
        web_vitals: Some(WebVitals {
          lcp_ms: Some(1_850.5),
          fcp_ms: Some(620.0),
          cls: Some(0.04),
          ttfb_ms: Some(180.0),
          tbt_ms: Some(45.0),
          score: Some(92),
          ..WebVitals::default()
        }),
        metrics: vec![
          ScriptMetric {
            name: "Checkout Latency!".into(),
            value: 312.5,
            unit: Some("ms".into()),
            test: Some("checkout".into()),
          },
          ScriptMetric {
            name: "items_in_cart".into(),
            value: 3.0,
            unit: None,
            test: None,
          },
          ScriptMetric {
            name: "non_finite".into(),
            value: f64::NAN,
            unit: None,
            test: None,
          },
        ],
        audit: Some(AuditSummary {
          scores: AuditScores {
            performance: Some(91),
            accessibility: Some(96),
            best_practices: Some(100),
            seo: Some(88),
            security: Some(75),
          },
          ..AuditSummary::default()
        }),
        ..RunDetail::default()
      },
      artifacts: vec![],
      trace: None,
      browser: None,
      results: None,
    }
  }

  #[test]
  fn export_metrics_emits_up_duration_web_vitals_custom_and_audit_series() {
    let report = sample_metrics_report();
    let body = export_metrics_request(&sample_span(&report, "audit", "degraded"));
    let resource_attrs = body["resourceMetrics"][0]["resource"]["attributes"].as_array().unwrap();
    assert_eq!(
      find_attr(resource_attrs, "service.name").unwrap()["stringValue"],
      "ferricheck"
    );
    assert_eq!(
      find_attr(resource_attrs, "ferricheck.organization").unwrap()["stringValue"],
      "acme"
    );

    let metrics = body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
      .as_array()
      .unwrap();
    let by_name = |name: &str| metrics.iter().find(|m| m["name"] == name);
    let gauge_double = |name: &str| by_name(name).unwrap()["gauge"]["dataPoints"][0]["asDouble"].as_f64();

    // Check up (degraded counts as up = 1) and duration_ms.
    let up = by_name("ferricheck.check.up").unwrap();
    assert_eq!(up["gauge"]["dataPoints"][0]["asInt"], "1");
    assert_eq!(up["gauge"]["dataPoints"][0]["timeUnixNano"], "1700000001420000000");
    assert_eq!(by_name("ferricheck.check.duration_ms").unwrap()["unit"], "ms");
    assert_eq!(gauge_double("ferricheck.check.duration_ms"), Some(1420.0));

    // Core Web Vitals.
    for (name, expected) in [
      ("ferricheck.web_vitals.lcp_ms", 1850.5),
      ("ferricheck.web_vitals.fcp_ms", 620.0),
      ("ferricheck.web_vitals.cls", 0.04),
      ("ferricheck.web_vitals.ttfb_ms", 180.0),
      ("ferricheck.web_vitals.tbt_ms", 45.0),
      ("ferricheck.web_vitals.score", 92.0),
    ] {
      assert_eq!(gauge_double(name), Some(expected), "{name}");
    }

    // Custom script metrics (sanitized name + original metric name & unit attributes; NaN skipped).
    let custom_checkout = by_name("ferricheck.custom.checkout_latency").unwrap();
    assert_eq!(custom_checkout["unit"], "ms");
    let checkout_dp = &custom_checkout["gauge"]["dataPoints"][0];
    assert_eq!(checkout_dp["asDouble"], 312.5);
    let checkout_attrs = checkout_dp["attributes"].as_array().unwrap();
    assert_eq!(
      find_attr(checkout_attrs, "ferricheck.metric.name").unwrap()["stringValue"],
      "Checkout Latency!"
    );
    assert_eq!(find_attr(checkout_attrs, "unit").unwrap()["stringValue"], "ms");
    assert_eq!(
      find_attr(checkout_attrs, "ferricheck.test.name").unwrap()["stringValue"],
      "checkout"
    );

    let custom_items = by_name("ferricheck.custom.items_in_cart").unwrap();
    assert_eq!(custom_items["unit"], "1");
    let items_attrs = custom_items["gauge"]["dataPoints"][0]["attributes"].as_array().unwrap();
    assert_eq!(find_attr(items_attrs, "unit").unwrap()["stringValue"], "1");
    assert!(by_name("ferricheck.custom.non_finite").is_none());

    // Audit category scores.
    let audit_points = by_name("ferricheck.audit.score").unwrap()["gauge"]["dataPoints"]
      .as_array()
      .unwrap();
    assert_eq!(audit_points.len(), 5);
    let category_score = |cat: &str| {
      audit_points
        .iter()
        .find(|dp| find_attr(dp["attributes"].as_array().unwrap(), "category").unwrap()["stringValue"] == cat)
        .unwrap()["asDouble"]
        .as_f64()
    };
    assert_eq!(category_score("performance"), Some(91.0));
    assert_eq!(category_score("security"), Some(75.0));

    // Failed check emits up = 0.
    let failed_body = export_metrics_request(&sample_span(&report, "http", "failed"));
    let failed_metrics = failed_body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
      .as_array()
      .unwrap();
    let failed_up = failed_metrics
      .iter()
      .find(|m| m["name"] == "ferricheck.check.up")
      .unwrap();
    assert_eq!(failed_up["gauge"]["dataPoints"][0]["asInt"], "0");
  }
}
