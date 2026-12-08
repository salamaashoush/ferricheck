//! Streamable-HTTP MCP server synthetic check executor.
//!
//! Performs optional RFC 9728 OAuth protected-resource discovery, then runs
//! JSON-RPC `initialize` -> `notifications/initialized` -> `tools/list` ->
//! optional `tools/call` assertions over Streamable-HTTP (handling both
//! `application/json` and `text/event-stream` SSE responses), computing a
//! canonical SHA-256 schema fingerprint and redacting all secrets.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use ferricheck_core::TlsOptions;
use ferricheck_core::assertion::Observed;
use ferricheck_core::check::Header;
use ferricheck_core::detail::{FailureKind, Verdict};
use ferricheck_core::mcp_check::{
  MAX_ERROR_CHARS, MAX_OUTPUT_PREVIEW_BYTES, MAX_REPORTED_UNEXPECTED_TOOLS, McpCheckConfig, McpCheckSummary,
  McpToolCallCheck, McpToolCallResult, compute_schema_diff, tools_schema_sha256,
};
use ferricheck_core::protocol::RunDetail;
use ferricheck_core::text::clip;
use http::{HeaderMap, HeaderName, HeaderValue};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use serde_json::{Value, json};

use crate::exec::browser::allowed_target;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

const USER_AGENT: &str = concat!("ferricheck/", env!("CARGO_PKG_VERSION"), " (mcp synthetic monitoring)");
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MAX_LIST_PAGES: usize = 10;
const MAX_LIST_TOOLS: usize = 2_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Builds a `reqwest::Client` honoring the job's egress proxy, reachability policy, and TLS options.
pub(crate) fn build_client(
  tls: &TlsOptions,
  secrets: &Secrets,
  ctx: &Context,
  timeout: Duration,
) -> Result<reqwest::Client, String> {
  let mut builder = reqwest::Client::builder()
    .user_agent(USER_AGENT)
    .connect_timeout(timeout.min(Duration::from_secs(15)))
    .redirect(reqwest::redirect::Policy::none());

  if let Some(egress) = &ctx.egress {
    let proxy = reqwest::Proxy::all(egress.url()).map_err(|e| format!("Invalid egress proxy URL: {e}"))?;
    builder = builder.proxy(proxy);
  } else {
    builder = builder.no_proxy();
  }

  if let Some(ca_template) = &tls.ca_bundle {
    let pem = secrets.render(ca_template);
    let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
      .map(|der| {
        let der = der.map_err(|e| format!("Invalid CA certificate PEM: {e}"))?;
        reqwest::Certificate::from_der(&der).map_err(|e| format!("Invalid CA certificate DER: {e}"))
      })
      .collect::<Result<Vec<_>, _>>()?;
    if !certs.is_empty() {
      builder = builder.tls_certs_merge(certs);
    }
  }

  if let (Some(cert_template), Some(key_template)) = (&tls.client_cert, &tls.client_key) {
    let cert_pem = secrets.render(cert_template);
    let key_pem = secrets.render(key_template);
    let mut combined = cert_pem.into_bytes();
    if !combined.ends_with(b"\n") {
      combined.push(b'\n');
    }
    combined.extend_from_slice(key_pem.as_bytes());
    let identity =
      reqwest::Identity::from_pem(&combined).map_err(|e| format!("Invalid client certificate/key: {e}"))?;
    builder = builder.identity(identity);
  }

  builder.build().map_err(|e| format!("Could not build HTTP client: {e}"))
}

pub(crate) fn build_headers(headers: &[Header], secrets: &Secrets) -> Result<HeaderMap, String> {
  let mut map = HeaderMap::new();
  for header in headers {
    let name = HeaderName::from_bytes(header.name.as_bytes())
      .map_err(|e| format!("Invalid header name '{}': {e}", header.name))?;
    let rendered = secrets.render(&header.value);
    let value =
      HeaderValue::from_str(&rendered).map_err(|e| format!("Invalid value for header '{}': {e}", header.name))?;
    map.append(name, value);
  }
  Ok(map)
}

/// Checks SSRF/egress policy for `url` when the runner is not routing through an egress proxy.
pub(crate) async fn check_target(url: &str, ctx: &Context) -> Result<(), String> {
  if ctx.egress.is_some() {
    let parsed = url::Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
      return Err(format!("Unsupported URL scheme '{}'", parsed.scheme()));
    }
    return Ok(());
  }
  allowed_target(url, ctx).await
}

pub async fn run(config: &McpCheckConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let started = Instant::now();
  let url = secrets.render(&config.url);
  if let Err(error) = check_target(&url, ctx).await {
    return failed_verdict(0, FailureKind::Dns, &error, McpCheckSummary::default(), secrets);
  }

  let client = match build_client(&config.tls, secrets, ctx, timeout) {
    Ok(client) => client,
    Err(error) => return Outcome::error(elapsed_ms(started), secrets.redact(&error)),
  };
  let base_headers = match build_headers(&config.headers, secrets) {
    Ok(headers) => headers,
    Err(error) => return Outcome::error(elapsed_ms(started), secrets.redact(&error)),
  };

  let mut summary = McpCheckSummary::default();
  let run_result = tokio::time::timeout(
    timeout,
    execute_session(config, &url, &client, &base_headers, secrets, ctx, &mut summary),
  )
  .await;

  let total_ms = elapsed_ms(started);
  match run_result {
    Err(_) => failed_verdict(
      total_ms,
      FailureKind::Timeout,
      &format!("MCP check timed out after {} ms", timeout.as_millis()),
      summary,
      secrets,
    ),
    Ok(Err((kind, message))) => failed_verdict(total_ms, kind, &message, summary, secrets),
    Ok(Ok(())) => {
      let judged = config.judge(&summary, total_ms);
      match judged {
        Ok(()) => Outcome::passed(
          total_ms,
          RunDetail {
            mcp: Some(summary),
            ..RunDetail::default()
          },
        ),
        Err(reason) => failed_verdict(total_ms, FailureKind::Assertion, &reason, summary, secrets),
      }
    },
  }
}

async fn execute_session(
  config: &McpCheckConfig,
  url: &str,
  client: &reqwest::Client,
  base_headers: &HeaderMap,
  secrets: &Secrets,
  ctx: &Context,
  summary: &mut McpCheckSummary,
) -> Result<(), (FailureKind, String)> {
  if config.oauth_discovery {
    let discovered = discover_oauth(url, client, ctx).await;
    summary.oauth_discovered = Some(discovered);
  }

  // 1. JSON-RPC `initialize`
  let init_req = json!({
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {
      "protocolVersion": MCP_PROTOCOL_VERSION,
      "capabilities": {},
      "clientInfo": {
        "name": "ferricheck",
        "version": env!("CARGO_PKG_VERSION"),
      }
    }
  });
  let (init_reply, session_id) = rpc_post(client, url, base_headers, None, &init_req, Some(1)).await?;
  if let Some(error) = init_reply.get("error") {
    return Err((
      FailureKind::Assertion,
      format!("MCP initialize returned JSON-RPC error: {}", format_rpc_error(error)),
    ));
  }
  let init_result = init_reply.get("result").ok_or_else(|| {
    (
      FailureKind::Assertion,
      "MCP initialize response missing 'result' object".to_owned(),
    )
  })?;
  summary.protocol_version = init_result
    .get("protocolVersion")
    .and_then(Value::as_str)
    .map(|s| clip(&secrets.redact(s), 64));
  if let Some(info) = init_result.get("serverInfo") {
    summary.server_name = info
      .get("name")
      .and_then(Value::as_str)
      .map(|s| clip(&secrets.redact(s), 128));
    summary.server_version = info
      .get("version")
      .and_then(Value::as_str)
      .map(|s| clip(&secrets.redact(s), 64));
  }

  // 2. JSON-RPC `notifications/initialized`
  let initialized_notif = json!({
    "jsonrpc": "2.0",
    "method": "notifications/initialized"
  });
  send_notification(client, url, base_headers, session_id.as_deref(), &initialized_notif).await?;

  // 3. Paginated `tools/list`
  let mut rpc_id: u64 = 2;
  let all_tools = list_all_tools(client, url, base_headers, session_id.as_deref(), &mut rpc_id).await?;

  populate_tool_summary(config, &all_tools, secrets, summary);

  // 4. Optional `tools/call` assertions
  for call in &config.tool_calls {
    let result = execute_tool_call(call, rpc_id, client, url, base_headers, session_id.as_deref(), secrets).await;
    rpc_id += 1;
    summary.call_results.push(result);
  }

  // 5. Best-effort session teardown
  if let Some(sid) = session_id {
    let mut req = client.delete(url);
    for (k, v) in base_headers {
      req = req.header(k, v);
    }
    let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, req.header("mcp-session-id", sid).send()).await;
  }

  Ok(())
}

async fn list_all_tools(
  client: &reqwest::Client,
  url: &str,
  base_headers: &HeaderMap,
  session_id: Option<&str>,
  rpc_id: &mut u64,
) -> Result<Vec<Value>, (FailureKind, String)> {
  let mut all_tools: Vec<Value> = Vec::new();
  let mut cursor: Option<String> = None;
  for _ in 0..MAX_LIST_PAGES {
    let params = match &cursor {
      Some(next) => json!({ "cursor": next }),
      None => json!({}),
    };
    let id = *rpc_id;
    *rpc_id += 1;
    let req = json!({
      "jsonrpc": "2.0",
      "id": id,
      "method": "tools/list",
      "params": params
    });
    let (reply, _) = rpc_post(client, url, base_headers, session_id, &req, Some(id)).await?;
    if let Some(error) = reply.get("error") {
      return Err((
        FailureKind::Assertion,
        format!("MCP tools/list returned JSON-RPC error: {}", format_rpc_error(error)),
      ));
    }
    let result = reply.get("result").ok_or_else(|| {
      (
        FailureKind::Assertion,
        "MCP tools/list response missing 'result' object".to_owned(),
      )
    })?;
    if let Some(tools) = result.get("tools").and_then(Value::as_array) {
      let remaining = MAX_LIST_TOOLS.saturating_sub(all_tools.len());
      all_tools.extend(tools.iter().take(remaining).cloned());
    }
    cursor = result
      .get("nextCursor")
      .and_then(Value::as_str)
      .filter(|c| !c.is_empty())
      .map(str::to_owned);
    if cursor.is_none() || all_tools.len() >= MAX_LIST_TOOLS {
      break;
    }
  }
  Ok(all_tools)
}

fn populate_tool_summary(
  config: &McpCheckConfig,
  all_tools: &[Value],
  secrets: &Secrets,
  summary: &mut McpCheckSummary,
) {
  summary.tool_count = u32::try_from(all_tools.len()).unwrap_or(u32::MAX);
  summary.schema_sha256 = tools_schema_sha256(all_tools);
  if let Some(expected_sha) = &config.expected_schema_sha256 {
    summary.schema_drifted = summary.schema_sha256 != *expected_sha;
  }

  let mut schema_diff = compute_schema_diff(
    &config.expected_tools,
    config.expected_tools_snapshot.as_ref(),
    all_tools,
  );
  if let Some(diff) = &mut schema_diff {
    for name in &mut diff.added {
      *name = secrets.redact(name);
    }
    for name in &mut diff.changed {
      *name = secrets.redact(name);
    }
    if config.expected_tools_snapshot.is_some() && !diff.is_empty() {
      summary.schema_drifted = true;
    }
  }
  summary.schema_diff = schema_diff;

  let discovered_names: HashSet<&str> = all_tools
    .iter()
    .filter_map(|tool| tool.get("name").and_then(Value::as_str))
    .collect();
  for expected in &config.expected_tools {
    if !discovered_names.contains(expected.as_str()) {
      summary.missing_tools.push(expected.clone());
    }
  }
  if !config.expected_tools.is_empty() {
    let expected_set: HashSet<&str> = config.expected_tools.iter().map(String::as_str).collect();
    let mut unexpected: Vec<String> = discovered_names
      .iter()
      .filter(|name| !expected_set.contains(**name))
      .map(|name| secrets.redact(name))
      .collect();
    unexpected.sort_unstable();
    unexpected.truncate(MAX_REPORTED_UNEXPECTED_TOOLS);
    summary.unexpected_tools = unexpected;
  }
}

async fn execute_tool_call(
  call: &McpToolCallCheck,
  rpc_id: u64,
  client: &reqwest::Client,
  url: &str,
  base_headers: &HeaderMap,
  session_id: Option<&str>,
  secrets: &Secrets,
) -> McpToolCallResult {
  let call_started = Instant::now();
  let rendered_args = render_json_value(&call.arguments, secrets);
  let req = json!({
    "jsonrpc": "2.0",
    "id": rpc_id,
    "method": "tools/call",
    "params": {
      "name": call.name,
      "arguments": rendered_args,
    }
  });

  let reply = match rpc_post(client, url, base_headers, session_id, &req, Some(rpc_id)).await {
    Ok((reply, _)) => reply,
    Err((_, error)) => {
      return McpToolCallResult {
        name: call.name.clone(),
        duration_ms: elapsed_ms(call_started),
        is_error: true,
        passed: false,
        error: Some(clip(&secrets.redact(&error), MAX_ERROR_CHARS)),
        output_preview: None,
        assertions: Vec::new(),
      };
    },
  };
  let duration_ms = elapsed_ms(call_started);

  let (is_error, raw_body, rpc_err) = if let Some(error) = reply.get("error") {
    let text = format_rpc_error(error);
    (true, error.to_string(), Some(text))
  } else if let Some(result) = reply.get("result") {
    let is_err = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
    let body = extract_tool_result_body(result);
    (is_err, body, None)
  } else {
    (
      true,
      reply.to_string(),
      Some("tools/call response missing 'result' and 'error'".to_owned()),
    )
  };

  let observed = Observed::new(200, u64::from(duration_ms), &[], &raw_body, None);
  let rendered_assertions = secrets.render_assertions(&call.assertions);
  let assertion_results: Vec<_> = rendered_assertions
    .iter()
    .map(|a| secrets.reported(a.evaluate(&observed)))
    .collect();

  let mut errors = Vec::new();
  if is_error != call.expect_error {
    if call.expect_error {
      errors.push("expected tool call to return an error, but it succeeded".to_owned());
    } else if let Some(err) = rpc_err {
      errors.push(format!("unexpected JSON-RPC error: {err}"));
    } else {
      errors.push(format!(
        "tool returned isError=true: {}",
        secrets.redact_prefix(&raw_body, 200)
      ));
    }
  }
  for failed in assertion_results.iter().filter(|r| !r.passed) {
    let got = failed
      .actual
      .as_deref()
      .map_or_else(|| "nothing".to_owned(), |v| secrets.redact_prefix(v, 200));
    errors.push(format!("expected {}, got {got}", failed.assertion));
  }

  let passed = errors.is_empty();
  let error = if passed {
    None
  } else {
    Some(clip(&secrets.redact(&errors.join("; ")), MAX_ERROR_CHARS))
  };
  let output_preview = if raw_body.is_empty() {
    None
  } else {
    Some(secrets.redact_prefix(&raw_body, MAX_OUTPUT_PREVIEW_BYTES))
  };

  McpToolCallResult {
    name: call.name.clone(),
    duration_ms,
    is_error,
    passed,
    error,
    output_preview,
    assertions: assertion_results,
  }
}

/// Extracts text or canonical JSON from an MCP `tools/call` `result` object for
/// assertion evaluation (`structuredContent` preferred, else `content` text blocks,
/// else full `result` JSON).
pub(crate) fn extract_tool_result_body(result: &Value) -> String {
  if let Some(structured) = result.get("structuredContent")
    && !structured.is_null()
  {
    return structured.to_string();
  }
  if let Some(items) = result.get("content").and_then(Value::as_array) {
    let texts: Vec<&str> = items
      .iter()
      .filter_map(|item| item.get("text").and_then(Value::as_str))
      .collect();
    if !texts.is_empty() {
      return texts.join("\n");
    }
  }
  result.to_string()
}

/// Recursively renders `{{NAME}}` templates inside JSON string values.
pub(crate) fn render_json_value(value: &Value, secrets: &Secrets) -> Value {
  match value {
    Value::String(s) => Value::String(secrets.render(s)),
    Value::Array(items) => Value::Array(items.iter().map(|v| render_json_value(v, secrets)).collect()),
    Value::Object(map) => Value::Object(
      map
        .iter()
        .map(|(k, v)| (k.clone(), render_json_value(v, secrets)))
        .collect(),
    ),
    other => other.clone(),
  }
}

/// Verifies RFC 9728 OAuth protected-resource metadata discovery.
async fn discover_oauth(endpoint_url: &str, client: &reqwest::Client, ctx: &Context) -> bool {
  let Ok(parsed) = url::Url::parse(endpoint_url) else {
    return false;
  };
  let origin = parsed.origin().ascii_serialization();
  if origin == "null" {
    return false;
  }
  let mut candidates = Vec::new();
  let path = parsed.path().trim_end_matches('/');
  if !path.is_empty() && path != "/" {
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
  }
  candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));

  for candidate in candidates {
    if check_target(&candidate, ctx).await.is_err() {
      continue;
    }
    let Ok(resp) = client.get(&candidate).header("accept", "application/json").send().await else {
      continue;
    };
    if !resp.status().is_success() {
      continue;
    }
    let Ok(bytes) = read_bounded_body(resp, 256 * 1024).await else {
      continue;
    };
    if let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
      && doc.get("resource").and_then(Value::as_str).is_some()
    {
      return true;
    }
  }
  false
}

async fn send_notification(
  client: &reqwest::Client,
  url: &str,
  base_headers: &HeaderMap,
  session_id: Option<&str>,
  payload: &Value,
) -> Result<(), (FailureKind, String)> {
  let mut req = client
    .post(url)
    .header("accept", "application/json, text/event-stream")
    .header("content-type", "application/json")
    .json(payload);
  for (k, v) in base_headers {
    req = req.header(k, v);
  }
  if let Some(sid) = session_id {
    req = req.header("mcp-session-id", sid);
  }
  let resp = req
    .send()
    .await
    .map_err(|e| (FailureKind::Connect, format!("MCP notification failed: {e}")))?;
  if !resp.status().is_success() {
    return Err((
      FailureKind::HttpStatus,
      format!("MCP notifications/initialized returned HTTP {}", resp.status().as_u16()),
    ));
  }
  Ok(())
}

async fn rpc_post(
  client: &reqwest::Client,
  url: &str,
  base_headers: &HeaderMap,
  session_id: Option<&str>,
  payload: &Value,
  expected_id: Option<u64>,
) -> Result<(Value, Option<String>), (FailureKind, String)> {
  let mut req = client
    .post(url)
    .header("accept", "application/json, text/event-stream")
    .header("content-type", "application/json")
    .json(payload);
  for (k, v) in base_headers {
    req = req.header(k, v);
  }
  if let Some(sid) = session_id {
    req = req.header("mcp-session-id", sid);
  }
  let resp = req
    .send()
    .await
    .map_err(|e| (FailureKind::Connect, format!("MCP HTTP request failed: {e}")))?;
  let status = resp.status();
  let returned_sid = resp
    .headers()
    .get("mcp-session-id")
    .and_then(|v| v.to_str().ok())
    .map(str::to_owned);
  let content_type = resp
    .headers()
    .get("content-type")
    .and_then(|v| v.to_str().ok())
    .unwrap_or("")
    .to_ascii_lowercase();
  let bytes = read_bounded_body(resp, MAX_RESPONSE_BYTES).await?;
  if !status.is_success() {
    let preview = String::from_utf8_lossy(&bytes);
    return Err((
      FailureKind::HttpStatus,
      format!(
        "MCP server returned HTTP {}: {}",
        status.as_u16(),
        clip(preview.trim(), 200)
      ),
    ));
  }

  let parsed = if content_type.contains("text/event-stream") {
    parse_sse_jsonrpc(&String::from_utf8_lossy(&bytes), expected_id)?
  } else {
    serde_json::from_slice::<Value>(&bytes)
      .map_err(|e| (FailureKind::Assertion, format!("MCP server returned invalid JSON: {e}")))?
  };
  Ok((parsed, returned_sid))
}

async fn read_bounded_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, (FailureKind, String)> {
  let mut out = Vec::new();
  while let Some(chunk) = resp
    .chunk()
    .await
    .map_err(|e| (FailureKind::Connect, format!("Failed reading MCP response body: {e}")))?
  {
    if out.len().saturating_add(chunk.len()) > max_bytes {
      return Err((
        FailureKind::Assertion,
        format!("MCP response exceeded {max_bytes} bytes"),
      ));
    }
    out.extend_from_slice(&chunk);
  }
  Ok(out)
}

/// Parses an MCP Streamable-HTTP `text/event-stream` reply and extracts the
/// JSON-RPC message matching `expected_id` (or the last JSON-RPC object with
/// `result`/`error`).
pub(crate) fn parse_sse_jsonrpc(body: &str, expected_id: Option<u64>) -> Result<Value, (FailureKind, String)> {
  let mut data_lines: Vec<&str> = Vec::new();
  let mut messages: Vec<Value> = Vec::new();

  let flush = |lines: &mut Vec<&str>, out: &mut Vec<Value>| {
    if lines.is_empty() {
      return;
    }
    let joined = lines.join("\n");
    lines.clear();
    let trimmed = joined.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
      return;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
      out.push(val);
    }
  };

  for raw_line in body.lines() {
    let line = raw_line.trim_end_matches('\r');
    if line.is_empty() {
      flush(&mut data_lines, &mut messages);
    } else if let Some(rest) = line.strip_prefix("data:") {
      data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
    }
  }
  flush(&mut data_lines, &mut messages);

  if let Some(id) = expected_id
    && let Some(found) = messages
      .iter()
      .find(|msg| msg.get("id").and_then(Value::as_u64) == Some(id))
  {
    return Ok(found.clone());
  }

  messages
    .into_iter()
    .rev()
    .find(|msg| msg.get("result").is_some() || msg.get("error").is_some())
    .ok_or_else(|| {
      (
        FailureKind::Assertion,
        "MCP SSE stream contained no JSON-RPC response message".to_owned(),
      )
    })
}

fn format_rpc_error(error: &Value) -> String {
  let code = error.get("code").and_then(Value::as_i64);
  let message = error.get("message").and_then(Value::as_str);
  match (code, message) {
    (Some(c), Some(m)) => format!("{m} (code {c})"),
    (None, Some(m)) => m.to_owned(),
    _ => error.to_string(),
  }
}

fn failed_verdict(
  duration_ms: u32,
  kind: FailureKind,
  message: &str,
  summary: McpCheckSummary,
  secrets: &Secrets,
) -> Outcome {
  let redacted = secrets.redact(message);
  let detail = RunDetail {
    verdict: Some(Verdict {
      kind,
      summary: redacted.clone(),
      step_id: None,
      action_id: None,
      request_id: None,
      expected: None,
      received: None,
      line: None,
      observed: None,
    }),
    mcp: Some(summary),
    ..RunDetail::default()
  };
  Outcome::failed(duration_ms, redacted, detail)
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, Ordering};

  use axum::extract::State;
  use axum::http::{HeaderMap as AxumHeaderMap, StatusCode};
  use axum::response::{IntoResponse, Response};
  use axum::routing::{get, post};
  use axum::{Json, Router};
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::{Assertion, Comparison, RunStatus, Source};
  use tokio::net::TcpListener;

  use super::*;
  use crate::exec::net::Proxies;
  use crate::exec::testing;

  #[derive(Clone)]
  struct MockMcpState {
    use_sse: bool,
    tools: Arc<Vec<Value>>,
    deleted: Arc<AtomicBool>,
    expected_auth: Option<String>,
  }

  async fn mcp_post(State(state): State<MockMcpState>, headers: AxumHeaderMap, Json(body): Json<Value>) -> Response {
    if let Some(expected) = &state.expected_auth {
      let actual = headers.get("authorization").and_then(|v| v.to_str().ok());
      if actual != Some(expected.as_str()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
      }
    }
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let id = body.get("id").cloned().unwrap_or(Value::Null);

    let reply = match method {
      "initialize" => json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
          "protocolVersion": "2025-03-26",
          "capabilities": { "tools": {} },
          "serverInfo": { "name": "mock-mcp", "version": "1.2.3" }
        }
      }),
      "notifications/initialized" => {
        return StatusCode::ACCEPTED.into_response();
      },
      "tools/list" => json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
          "tools": *state.tools
        }
      }),
      "tools/call" => {
        let name = body["params"]["name"].as_str().unwrap_or("");
        let arg_echo = body["params"]["arguments"]["secret"].as_str().unwrap_or("ok");
        if name == "fail_tool" {
          json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
              "isError": true,
              "content": [{ "type": "text", "text": "tool exploded" }]
            }
          })
        } else {
          json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
              "isError": false,
              "structuredContent": { "status": "ok", "echo": arg_echo },
              "content": [{ "type": "text", "text": format!("echo={arg_echo}") }]
            }
          })
        }
      },
      _ => json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32601, "message": "method not found" }
      }),
    };

    if state.use_sse {
      let sse = format!(
        "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
        json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progress": 1 } }),
        reply
      );
      (
        StatusCode::OK,
        [("content-type", "text/event-stream"), ("mcp-session-id", "sess-sse-1")],
        sse,
      )
        .into_response()
    } else {
      (
        StatusCode::OK,
        [("content-type", "application/json"), ("mcp-session-id", "sess-json-1")],
        reply.to_string(),
      )
        .into_response()
    }
  }

  async fn mcp_delete(State(state): State<MockMcpState>) -> StatusCode {
    state.deleted.store(true, Ordering::SeqCst);
    StatusCode::NO_CONTENT
  }

  async fn oauth_metadata() -> Json<Value> {
    Json(json!({
      "resource": "http://127.0.0.1/mcp",
      "authorization_servers": ["https://auth.example.com"]
    }))
  }

  async fn start_mock_mcp(state: MockMcpState) -> String {
    let app = Router::new()
      .route("/mcp", post(mcp_post).delete(mcp_delete))
      .route("/.well-known/oauth-protected-resource", get(oauth_metadata))
      .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/mcp")
  }

  fn sample_tools() -> Vec<Value> {
    vec![
      json!({
        "name": "ping",
        "description": "Ping tool",
        "inputSchema": { "type": "object", "properties": { "secret": { "type": "string" } } }
      }),
      json!({
        "name": "fail_tool",
        "description": "Always errors",
        "inputSchema": { "type": "object", "properties": {} }
      }),
    ]
  }

  #[tokio::test]
  async fn json_mcp_handshake_oauth_schema_hash_and_tool_calls_pass() {
    let tools = sample_tools();
    let expected_sha = tools_schema_sha256(&tools);
    let deleted = Arc::new(AtomicBool::new(false));
    let url = start_mock_mcp(MockMcpState {
      use_sse: false,
      tools: Arc::new(tools),
      deleted: deleted.clone(),
      expected_auth: Some("Bearer super-secret-token".into()),
    })
    .await;

    let config = McpCheckConfig {
      url,
      headers: vec![Header {
        name: "Authorization".into(),
        value: "Bearer {{MCP_TOKEN}}".into(),
      }],
      oauth_discovery: true,
      expected_tools: vec!["ping".into()],
      expected_schema_sha256: Some(expected_sha.clone()),
      expected_tools_snapshot: None,
      tool_calls: vec![
        McpToolCallCheck {
          name: "ping".into(),
          arguments: json!({ "secret": "{{MCP_TOKEN}}" }),
          expect_error: false,
          assertions: vec![Assertion {
            source: Source::JsonBody,
            property: Some("$.status".into()),
            comparison: Comparison::Equals,
            target: "ok".into(),
          }],
        },
        McpToolCallCheck {
          name: "fail_tool".into(),
          arguments: json!({}),
          expect_error: true,
          assertions: vec![Assertion {
            source: Source::Body,
            property: None,
            comparison: Comparison::Contains,
            target: "exploded".into(),
          }],
        },
      ],
      max_latency_ms: Some(5000),
      tls: TlsOptions::default(),
    };
    let secrets = Secrets::new(vec![EnvVar {
      name: "MCP_TOKEN".into(),
      value: "super-secret-token".into(),
      secret: true,
    }]);
    let ctx = testing::ctx(true, Proxies::none());

    let outcome = run(&config, &secrets, Duration::from_secs(5), &ctx).await;
    assert_eq!(outcome.status, RunStatus::Passed, "error: {:?}", outcome.error);
    let summary = outcome.detail.mcp.expect("mcp summary");
    assert_eq!(summary.server_name.as_deref(), Some("mock-mcp"));
    assert_eq!(summary.server_version.as_deref(), Some("1.2.3"));
    assert_eq!(summary.protocol_version.as_deref(), Some("2025-03-26"));
    assert_eq!(summary.tool_count, 2);
    assert_eq!(summary.schema_sha256, expected_sha);
    assert!(!summary.schema_drifted);
    assert_eq!(summary.missing_tools, Vec::<String>::new());
    assert_eq!(summary.unexpected_tools, vec!["fail_tool"]);
    assert_eq!(summary.oauth_discovered, Some(true));
    assert_eq!(summary.call_results.len(), 2);
    assert!(summary.call_results[0].passed);
    let preview = summary.call_results[0].output_preview.as_deref().unwrap_or("");
    assert!(!preview.contains("super-secret-token"), "secret leaked: {preview}");
    assert!(preview.contains("<secret>MCP_TOKEN</secret>"), "preview: {preview}");
    assert!(deleted.load(Ordering::SeqCst), "session teardown DELETE was sent");
  }

  #[tokio::test]
  async fn sse_mcp_detects_schema_drift_and_missing_tools() {
    let url = start_mock_mcp(MockMcpState {
      use_sse: true,
      tools: Arc::new(sample_tools()),
      deleted: Arc::new(AtomicBool::new(false)),
      expected_auth: None,
    })
    .await;

    let config = McpCheckConfig {
      url,
      headers: vec![],
      oauth_discovery: false,
      expected_tools: vec!["ping".into(), "removed_tool".into()],
      expected_schema_sha256: Some("0".repeat(64)),
      expected_tools_snapshot: None,
      tool_calls: vec![],
      max_latency_ms: None,
      tls: TlsOptions::default(),
    };
    let ctx = testing::ctx(true, Proxies::none());
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx).await;

    assert_eq!(outcome.status, RunStatus::Failed);
    let err = outcome.error.as_deref().unwrap_or("");
    assert!(err.contains("missing expected tools: removed_tool"), "{err}");
    assert!(err.contains("schema drifted"), "{err}");
    let summary = outcome.detail.mcp.expect("mcp summary");
    assert!(summary.schema_drifted);
    assert_eq!(summary.missing_tools, vec!["removed_tool"]);
    assert_eq!(summary.tool_count, 2);
  }

  #[tokio::test]
  async fn refuses_private_addresses_when_policy_disallows() {
    let config = McpCheckConfig {
      url: "http://127.0.0.1:1/mcp".into(),
      headers: vec![],
      oauth_discovery: false,
      expected_tools: vec![],
      expected_schema_sha256: None,
      expected_tools_snapshot: None,
      tool_calls: vec![],
      max_latency_ms: None,
      tls: TlsOptions::default(),
    };
    let ctx = testing::ctx(false, Proxies::none());
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx).await;
    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(
      outcome.error.as_deref().unwrap_or("").contains("may not reach"),
      "{:?}",
      outcome.error
    );
  }

  #[tokio::test]
  async fn snapshot_baseline_reports_structured_schema_diff_on_drift() {
    let url = start_mock_mcp(MockMcpState {
      use_sse: false,
      tools: Arc::new(sample_tools()),
      deleted: Arc::new(AtomicBool::new(false)),
      expected_auth: None,
    })
    .await;

    // Baseline expects: `ping` (modified description -> changed), `gone_tool` (missing -> removed);
    // server also exposes `fail_tool` (-> added).
    let baseline = json!([
      {
        "name": "ping",
        "description": "Old ping description",
        "inputSchema": { "type": "object", "properties": { "secret": { "type": "string" } } }
      },
      {
        "name": "gone_tool",
        "description": "No longer present",
        "inputSchema": { "type": "object" }
      }
    ]);

    let config = McpCheckConfig {
      url,
      headers: vec![],
      oauth_discovery: false,
      expected_tools: vec![],
      expected_schema_sha256: None,
      expected_tools_snapshot: Some(baseline),
      tool_calls: vec![],
      max_latency_ms: None,
      tls: TlsOptions::default(),
    };
    let ctx = testing::ctx(true, Proxies::none());
    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx).await;

    assert_eq!(outcome.status, RunStatus::Failed);
    let err = outcome.error.as_deref().unwrap_or("");
    assert!(err.contains("schema drifted"), "{err}");
    assert!(err.contains("added=[fail_tool]"), "{err}");
    assert!(err.contains("removed=[gone_tool]"), "{err}");
    assert!(err.contains("changed=[ping]"), "{err}");

    let summary = outcome.detail.mcp.expect("mcp summary");
    assert!(summary.schema_drifted);
    let diff = summary.schema_diff.expect("schema diff");
    assert_eq!(diff.added, vec!["fail_tool"]);
    assert_eq!(diff.removed, vec!["gone_tool"]);
    assert_eq!(diff.changed, vec!["ping"]);
  }
}
