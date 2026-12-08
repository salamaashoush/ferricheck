//! `WebMCP` site contract executor: drives `ferridriver run` launching Chromium
//! with `--enable-features=WebMCP`, loads `url`, runs an optional `setupScript`,
//! enumerates `page.webmcp.tools({ allFrames })`, verifies expected tools,
//! `readOnly` / `consequential` annotations, and canonical input-schema SHA-256
//! digests, executes optional read-only tool calls, redacts secrets, and judges
//! the contract deterministically.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use ferricheck_core::assertion::Observed;
use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::mcp_check::{MAX_TOOL_NAME_CHARS, canonical_sha256};
use ferricheck_core::protocol::{ArtifactKind, RunDetail};
use ferricheck_core::text::clip;
use ferricheck_core::webmcp_check::{
  DiscoveredWebmcpTool, MAX_DESCRIPTION_CHARS, MAX_DISCOVERED_TOOLS, MAX_ERROR_CHARS, MAX_OUTPUT_PREVIEW_BYTES,
  WebmcpCallAssertion, WebmcpCallResult, WebmcpCheckConfig, WebmcpCheckSummary,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::exec::browser::{
  FERRIDRIVER_CONFIG, SecretsDirGuard, allowed_target, command, first_lines, job_dir, prepare_bot_auth_config,
  redact_bot_auth, run_child, secrets_dir,
};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::mcp::{extract_tool_result_body, render_json_value};
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// Structured JSON returned by the `QuickJS` `WebMCP` driver script.
const MAX_OUTPUT: usize = 32 * 1024 * 1024;
/// Extra time beyond the check's timeout for Chromium launch.
const STARTUP_GRACE: Duration = Duration::from_secs(30);

pub(crate) const SCRIPT: &str = r"
const [url, raw] = args;
const options = JSON.parse(raw);

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
let runSetup = null;
try {
  if (options.setupScript) {
    runSetup = new AsyncFunction('page', 'context', 'browser', options.setupScript);
  }
} catch (error) {
  return { compileError: String(error && error.message ? error.message : error) };
}

const browser = await chromium().launch({
  headless: true,
  args: ['--enable-features=WebMCP'],
});
let context = null;
let page = null;
const consoleErrors = [];
const pageErrors = [];
try {
  const use = {};
  if (options.proxy) use.proxy = options.proxy;
  context = await browser.newContext(use);
  if (options.trace) {
    await context.tracing.start({ screenshots: true, snapshots: true }).catch(() => {});
  }
  page = await context.newPage();
  if (typeof page.on === 'function') {
    page.on('console', (msg) => {
      if (consoleErrors.length < 50 && msg && typeof msg.type === 'function' && msg.type() === 'error') {
        consoleErrors.push(String(typeof msg.text === 'function' ? msg.text() : msg));
      }
    });
    page.on('pageerror', (err) => {
      if (pageErrors.length < 50) {
        pageErrors.push(String(err && err.message ? err.message : err));
      }
    });
  }

  try {
    await page.goto(url, { waitUntil: 'load', timeout: options.timeout });
  } catch (error) {
    return {
      loadError: String(error && error.message ? error.message : error),
      url: page.url(),
      consoleErrors,
      pageErrors,
    };
  }
  await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});

  if (runSetup) {
    try {
      await runSetup(page, context, browser);
    } catch (error) {
      return {
        scriptError: 'setupScript failed: ' + String(error && error.message ? error.message : error),
        url: page.url(),
        consoleErrors,
        pageErrors,
      };
    }
  }

  if (!page.webmcp || typeof page.webmcp.tools !== 'function') {
    return {
      scriptError: 'page.webmcp.tools() is unavailable in this ferridriver build',
      url: page.url(),
      consoleErrors,
      pageErrors,
    };
  }

  let rawTools;
  try {
    rawTools = await page.webmcp.tools({ allFrames: Boolean(options.allFrames) });
  } catch (error) {
    return {
      scriptError: 'page.webmcp.tools() failed: ' + String(error && error.message ? error.message : error),
      url: page.url(),
      consoleErrors,
      pageErrors,
    };
  }

  const tools = Array.isArray(rawTools)
    ? rawTools.map((tool) => {
        const annotations = (tool && typeof tool.annotations === 'object' && tool.annotations) || {};
        const readOnly =
          typeof tool.readOnly === 'boolean'
            ? tool.readOnly
            : typeof annotations.readOnly === 'boolean'
              ? annotations.readOnly
              : typeof annotations.readOnlyHint === 'boolean'
                ? annotations.readOnlyHint
                : null;
        const consequential =
          typeof tool.consequential === 'boolean'
            ? tool.consequential
            : typeof annotations.consequential === 'boolean'
              ? annotations.consequential
              : typeof annotations.destructiveHint === 'boolean'
                ? annotations.destructiveHint
                : null;
        return {
          name: String((tool && tool.name) || ''),
          description: tool && typeof tool.description === 'string' ? tool.description : null,
          readOnly,
          consequential,
          inputSchema: tool && tool.inputSchema !== undefined ? tool.inputSchema : null,
          frameUrl: tool && typeof tool.frameUrl === 'string' ? tool.frameUrl : null,
        };
      })
    : [];

  const byName = new Map();
  for (const tool of tools) {
    if (tool.name && !byName.has(tool.name)) byName.set(tool.name, tool);
  }

  const callResults = [];
  const calls = Array.isArray(options.toolCalls) ? options.toolCalls : [];
  for (const call of calls) {
    const discovered = byName.get(call.name);
    if (!discovered) {
      callResults.push({
        name: call.name,
        durationMs: 0,
        isError: true,
        error: `tool '${call.name}' was not discovered on the page`,
        result: null,
      });
      continue;
    }
    if (!options.allowConsequential && !(discovered.readOnly === true && discovered.consequential !== true)) {
      callResults.push({
        name: call.name,
        durationMs: 0,
        isError: true,
        error: `refused to invoke non-read-only/consequential WebMCP tool '${call.name}'`,
        result: null,
      });
      continue;
    }

    const startedAt = Date.now();
    try {
      const invoke =
        typeof page.webmcp.call === 'function'
          ? (name, argsObj) => page.webmcp.call(name, argsObj)
          : typeof page.webmcp.callTool === 'function'
            ? (name, argsObj) => page.webmcp.callTool(name, argsObj)
            : null;
      if (!invoke) {
        callResults.push({
          name: call.name,
          durationMs: Date.now() - startedAt,
          isError: true,
          error: 'page.webmcp.call() is unavailable in this ferridriver build',
          result: null,
        });
        continue;
      }
      const res = await invoke(call.name, call.arguments || {});
      const isError = Boolean(res && res.isError === true);
      callResults.push({
        name: call.name,
        durationMs: Date.now() - startedAt,
        isError,
        error: null,
        result: res === undefined ? null : res,
      });
    } catch (error) {
      callResults.push({
        name: call.name,
        durationMs: Date.now() - startedAt,
        isError: true,
        error: String(error && error.message ? error.message : error),
        result: null,
      });
    }
  }

  return {
    url: page.url(),
    tools,
    callResults,
    consoleErrors,
    pageErrors,
  };
} finally {
  if (options.screenshot && page) {
    await page.screenshot({ path: 'screenshot.jpeg', type: 'jpeg', quality: 70 }).catch(() => {});
  }
  if (options.trace && context) {
    await context.tracing.stop({ path: 'trace.zip' }).catch(() => {});
  }
  await browser.close().catch(() => {});
}
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: Option<RawWebmcpResult>,
  #[serde(default)]
  error: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWebmcpResult {
  #[serde(default)]
  compile_error: Option<String>,
  #[serde(default)]
  load_error: Option<String>,
  #[serde(default)]
  script_error: Option<String>,
  #[serde(default)]
  url: String,
  #[serde(default)]
  tools: Vec<RawWebmcpTool>,
  #[serde(default)]
  call_results: Vec<RawWebmcpCall>,
  #[serde(default)]
  console_errors: Vec<String>,
  #[serde(default)]
  page_errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWebmcpTool {
  #[serde(default)]
  name: String,
  #[serde(default)]
  description: Option<String>,
  #[serde(default)]
  read_only: Option<bool>,
  #[serde(default)]
  consequential: Option<bool>,
  #[serde(default)]
  input_schema: Option<Value>,
  #[serde(default)]
  frame_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWebmcpCall {
  #[serde(default)]
  name: String,
  #[serde(default)]
  duration_ms: u32,
  #[serde(default)]
  is_error: bool,
  #[serde(default)]
  error: Option<String>,
  #[serde(default)]
  result: Option<Value>,
}

pub async fn run(
  config: &WebmcpCheckConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  capture: CaptureDirective,
) -> Outcome {
  let started = Instant::now();
  let secrets = redact_bot_auth(secrets, ctx.bot_auth.as_ref());
  let secrets = &secrets;
  let url = secrets.render(&config.url);
  if let Err(error) = allowed_target(&url, ctx).await {
    return Outcome::failed(0, secrets.redact(&error), RunDetail::default());
  }

  let dir = job_dir(ctx, job);
  let secrets_path = secrets_dir(ctx, job);
  let _secrets_guard = SecretsDirGuard::new(secrets_path.clone());
  let files = match async {
    let files = JobFiles::new(&ctx.work_dir, job, &dir).await?;
    tokio::fs::write(dir.join("webmcp.js"), SCRIPT).await?;
    Ok::<_, std::io::Error>(files)
  }
  .await
  {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(0, format!("Could not prepare the run: {error}")),
  };

  let has_bot_auth_cfg = if let Some(bot_auth) = &ctx.bot_auth {
    match prepare_bot_auth_config(&dir, &secrets_path, bot_auth).await {
      Ok(path) => path.is_some(),
      Err(error) => {
        return Outcome::platform_error(
          elapsed_ms(started),
          secrets.redact(&format!("Could not prepare Web Bot Auth config: {error}")),
        );
      },
    }
  } else {
    false
  };

  let options = script_options(config, secrets, timeout, ctx.egress.as_ref(), capture).to_string();
  let mut child = command(ctx, &dir, secrets);
  child.args(["run", "--no-inherit"]);
  if has_bot_auth_cfg {
    child.args(["-c", FERRIDRIVER_CONFIG]);
  }
  child.args(["--json", "webmcp.js", "--", &url, &options]);

  let finished = match run_child(child, timeout + STARTUP_GRACE, MAX_OUTPUT).await {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), secrets.redact(&error)),
  };
  let duration = elapsed_ms(started);

  let loaded = match read_output(&finished.stdout, &finished.stderr) {
    Ok(loaded) => loaded,
    Err(unjudged) => return unjudged.outcome(duration, secrets),
  };

  if let Some(error) = loaded.compile_error {
    return Outcome::error(duration, secrets.redact(&format!("Invalid WebMCP script: {error}")));
  }
  let diagnostics = build_diagnostics(&loaded, &url, secrets);
  if let Some(error) = loaded.load_error {
    let mut outcome = Outcome::failed(
      duration,
      secrets.redact(&format!("Could not load the page: {error}")),
      RunDetail::default(),
    );
    outcome.files = evidence(&files, &dir, capture, true, diagnostics.as_ref()).await;
    return outcome;
  }
  if let Some(error) = loaded.script_error {
    let mut outcome = Outcome::failed(duration, secrets.redact(&error), RunDetail::default());
    outcome.files = evidence(&files, &dir, capture, true, diagnostics.as_ref()).await;
    return outcome;
  }

  let summary = summarize(config, loaded, &url, secrets);
  let judged = config.judge(&summary);
  let detail = RunDetail {
    webmcp: Some(summary),
    ..RunDetail::default()
  };

  let mut outcome = match judged {
    Ok(()) => Outcome::passed(duration, detail),
    Err(reason) => Outcome::failed(duration, secrets.redact(&reason), detail),
  };
  outcome.files = evidence(&files, &dir, capture, outcome.status.is_failure(), diagnostics.as_ref()).await;
  outcome
}

pub(crate) fn script_options(
  config: &WebmcpCheckConfig,
  secrets: &Secrets,
  timeout: Duration,
  egress: Option<&crate::egress::Settings>,
  capture: CaptureDirective,
) -> Value {
  let rendered_calls: Vec<Value> = config
    .tool_calls
    .iter()
    .map(|call| {
      json!({
        "name": call.name,
        "arguments": render_json_value(&call.arguments, secrets),
      })
    })
    .collect();
  json!({
    "allFrames": config.all_frames,
    "allowConsequential": config.allow_consequential,
    "setupScript": config.setup_script,
    "toolCalls": rendered_calls,
    "trace": capture.trace != Keep::Never,
    "screenshot": capture.screenshot != Keep::Never,
    "timeout": u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    "proxy": egress.map(crate::egress::Settings::context_proxy),
  })
}

fn build_diagnostics(raw: &RawWebmcpResult, fallback_url: &str, secrets: &Secrets) -> Option<Value> {
  if raw.console_errors.is_empty()
    && raw.page_errors.is_empty()
    && raw.load_error.is_none()
    && raw.script_error.is_none()
  {
    return None;
  }
  let landed = if raw.url.is_empty() { fallback_url } else { &raw.url };
  let console_errors: Vec<String> = raw
    .console_errors
    .iter()
    .take(50)
    .map(|e| clip(&secrets.redact(e), 500))
    .collect();
  let page_errors: Vec<String> = raw
    .page_errors
    .iter()
    .take(50)
    .map(|e| clip(&secrets.redact(e), 500))
    .collect();
  Some(json!({
    "url": secrets.redact(landed),
    "loadError": raw.load_error.as_deref().map(|e| clip(&secrets.redact(e), 500)),
    "scriptError": raw.script_error.as_deref().map(|e| clip(&secrets.redact(e), 500)),
    "consoleErrors": console_errors,
    "pageErrors": page_errors,
  }))
}

async fn evidence(
  files: &JobFiles,
  dir: &Path,
  capture: CaptureDirective,
  failed: bool,
  diagnostics: Option<&Value>,
) -> Vec<LocalFile> {
  let mut attached = Vec::new();
  if capture.trace.keeps(failed)
    && let Ok(trace) = files.take(&dir.join("trace.zip"), None, "trace.zip").await
  {
    attached.push(LocalFile {
      name: "trace.zip".to_owned(),
      path: trace,
      content_type: "application/zip",
      kind: ArtifactKind::Trace,
      owner: None,
    });
  }
  if capture.screenshot.keeps(failed)
    && let Ok(screenshot) = files.take(&dir.join("screenshot.jpeg"), None, "screenshot.jpeg").await
  {
    attached.push(LocalFile {
      name: "screenshot.jpeg".to_owned(),
      path: screenshot,
      content_type: "image/jpeg",
      kind: ArtifactKind::Screenshot,
      owner: None,
    });
  }
  if failed
    && let Some(diag) = diagnostics
    && let Ok(bytes) = serde_json::to_vec_pretty(diag)
  {
    let diag_path = dir.join("webmcp-diagnostics.json");
    if tokio::fs::write(&diag_path, bytes).await.is_ok()
      && let Ok(taken) = files.take(&diag_path, None, "webmcp-diagnostics.json").await
    {
      attached.push(LocalFile {
        name: "webmcp-diagnostics.json".to_owned(),
        path: taken,
        content_type: "application/json",
        kind: ArtifactKind::Log,
        owner: None,
      });
    }
  }
  attached
}

#[derive(Debug)]
enum Unjudged {
  Platform(String),
  Failed(String),
}

impl Unjudged {
  fn outcome(self, duration_ms: u32, secrets: &Secrets) -> Outcome {
    match self {
      Self::Platform(error) => Outcome::platform_error(duration_ms, secrets.redact(&error)),
      Self::Failed(error) => Outcome::failed(duration_ms, secrets.redact(&error), RunDetail::default()),
    }
  }
}

fn read_output(stdout: &str, stderr: &str) -> Result<RawWebmcpResult, Unjudged> {
  match serde_json::from_str::<RunOutput>(stdout) {
    Ok(RunOutput {
      status,
      value: Some(loaded),
      ..
    }) if status == "ok" => Ok(loaded),
    Ok(output) => {
      let message = output.error["message"]
        .as_str()
        .map_or_else(|| output.error.to_string(), str::to_owned);
      Err(Unjudged::Failed(format!(
        "the WebMCP check did not complete: {message}"
      )))
    },
    Err(_) => Err(Unjudged::Platform(format!(
      "ferridriver run failed:\n{}",
      first_lines(stderr, 20)
    ))),
  }
}

fn summarize(
  config: &WebmcpCheckConfig,
  raw: RawWebmcpResult,
  fallback_url: &str,
  secrets: &Secrets,
) -> WebmcpCheckSummary {
  let landed_url = if raw.url.is_empty() { fallback_url } else { &raw.url };
  let discovered_tools: Vec<DiscoveredWebmcpTool> = raw
    .tools
    .into_iter()
    .filter(|tool| !tool.name.trim().is_empty())
    .take(MAX_DISCOVERED_TOOLS)
    .map(|tool| DiscoveredWebmcpTool {
      name: clip(&secrets.redact(tool.name.trim()), MAX_TOOL_NAME_CHARS),
      description: tool
        .description
        .as_deref()
        .map(|d| clip(&secrets.redact(d), MAX_DESCRIPTION_CHARS))
        .filter(|d| !d.is_empty()),
      read_only: tool.read_only,
      consequential: tool.consequential,
      input_schema_sha256: tool
        .input_schema
        .as_ref()
        .filter(|s| !s.is_null())
        .map(canonical_sha256),
      frame_url: tool
        .frame_url
        .as_deref()
        .map(|u| clip(&secrets.redact(u), 512))
        .filter(|u| !u.is_empty()),
    })
    .collect();

  let eval = config.evaluate_contract(&discovered_tools);
  let call_specs: HashMap<&str, &WebmcpCallAssertion> = config
    .tool_calls
    .iter()
    .map(|call| (call.name.as_str(), call))
    .collect();

  let call_results: Vec<WebmcpCallResult> = raw
    .call_results
    .iter()
    .map(|raw_call| {
      let spec = call_specs.get(raw_call.name.as_str()).copied();
      evaluate_call_result(raw_call, spec, secrets)
    })
    .collect();

  WebmcpCheckSummary {
    url: secrets.redact(landed_url),
    discovered_tools,
    missing_tools: eval.missing_tools,
    annotation_mismatches: eval.annotation_mismatches,
    schema_drifts: eval.schema_drifts,
    call_results,
  }
}

fn evaluate_call_result(
  raw: &RawWebmcpCall,
  spec: Option<&WebmcpCallAssertion>,
  secrets: &Secrets,
) -> WebmcpCallResult {
  let expect_error = spec.is_some_and(|s| s.expect_error);
  let raw_body = raw
    .result
    .as_ref()
    .map(extract_tool_result_body)
    .or_else(|| raw.error.clone())
    .unwrap_or_default();

  let assertion_results = spec.map_or_else(Vec::new, |call| {
    let observed = Observed::new(200, u64::from(raw.duration_ms), &[], &raw_body, None);
    secrets
      .render_assertions(&call.assertions)
      .iter()
      .map(|a| secrets.reported(a.evaluate(&observed)))
      .collect()
  });

  let mut errors = Vec::new();
  if raw.is_error != expect_error {
    if expect_error {
      errors.push("expected tool call to return an error, but it succeeded".to_owned());
    } else if let Some(err) = &raw.error {
      errors.push(err.clone());
    } else {
      errors.push(format!(
        "tool returned error: {}",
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

  WebmcpCallResult {
    name: clip(&secrets.redact(&raw.name), MAX_TOOL_NAME_CHARS),
    duration_ms: raw.duration_ms,
    is_error: raw.is_error,
    passed,
    error,
    output_preview,
    assertions: assertion_results,
  }
}

#[cfg(test)]
mod tests {
  use ferricheck_core::capture::CapturePolicy;
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::webmcp_check::{ExpectedWebmcpTool, WebmcpCallAssertion, WebmcpCheckConfig};
  use ferricheck_core::{Assertion, Comparison, Source};

  use super::*;

  fn sample_config(expected_sha: String) -> WebmcpCheckConfig {
    WebmcpCheckConfig {
      url: "https://shop.example.com/?token={{API_TOKEN}}".into(),
      all_frames: true,
      expected_tools: vec![
        ExpectedWebmcpTool {
          name: "search_products".into(),
          required_read_only: Some(true),
          required_consequential: Some(false),
          expected_input_schema_sha256: Some(expected_sha),
        },
        ExpectedWebmcpTool {
          name: "checkout_order".into(),
          required_read_only: Some(false),
          required_consequential: Some(true),
          expected_input_schema_sha256: None,
        },
      ],
      forbid_unlisted_tools: true,
      tool_calls: vec![WebmcpCallAssertion {
        name: "search_products".into(),
        arguments: json!({ "q": "shoes", "token": "{{API_TOKEN}}" }),
        expect_error: false,
        assertions: vec![Assertion {
          source: Source::JsonBody,
          property: Some("$.count".into()),
          comparison: Comparison::GreaterThan,
          target: "0".into(),
        }],
      }],
      allow_consequential: false,
      setup_script: Some("await page.waitForSelector('main');".into()),
      capture: CapturePolicy::default(),
    }
  }

  #[test]
  fn script_enables_webmcp_and_renders_options() {
    assert!(SCRIPT.contains("--enable-features=WebMCP"));
    assert!(SCRIPT.contains("page.webmcp.tools"));
    assert!(SCRIPT.contains("allFrames"));
    assert!(SCRIPT.contains("options.allowConsequential"));
    assert!(SCRIPT.contains("!(discovered.readOnly === true && discovered.consequential !== true)"));
    assert!(SCRIPT.contains("if (options.screenshot && page)"));
    assert!(SCRIPT.contains("screenshot.jpeg"));

    let secrets = Secrets::new(vec![EnvVar {
      name: "API_TOKEN".into(),
      value: "s3cr3t-token-99".into(),
      secret: true,
    }]);
    let mut cfg = sample_config("a".repeat(64));
    let capture = CaptureDirective {
      trace: Keep::OnFailure,
      screenshot: Keep::OnFailure,
      ..CaptureDirective::default()
    };
    let opts = script_options(&cfg, &secrets, Duration::from_secs(20), None, capture);
    assert_eq!(opts["allFrames"], true);
    assert_eq!(opts["allowConsequential"], false);
    assert_eq!(opts["trace"], true);
    assert_eq!(opts["screenshot"], true);
    assert_eq!(opts["timeout"], 20_000);
    assert_eq!(opts["toolCalls"][0]["name"], "search_products");
    assert_eq!(opts["toolCalls"][0]["arguments"]["token"], "s3cr3t-token-99");

    cfg.allow_consequential = true;
    let staging_opts = script_options(
      &cfg,
      &secrets,
      Duration::from_secs(20),
      None,
      CaptureDirective {
        trace: Keep::Never,
        screenshot: Keep::Never,
        ..CaptureDirective::default()
      },
    );
    assert_eq!(staging_opts["allowConsequential"], true);
    assert_eq!(staging_opts["trace"], false);
    assert_eq!(staging_opts["screenshot"], false);
  }

  #[tokio::test]
  async fn evidence_respects_keep_never_screenshot_even_on_failure() {
    let work = std::env::temp_dir().join(format!("ferricheck-webmcp-ev-{}", Uuid::now_v7()));
    let dir = work.join("job");
    let files = JobFiles::new(&work, Uuid::nil(), &dir).await.unwrap();
    std::fs::write(dir.join("screenshot.jpeg"), b"\xff\xd8\xffdemo").unwrap();

    let never = CaptureDirective {
      screenshot: Keep::Never,
      trace: Keep::Never,
      ..CaptureDirective::default()
    };
    let attached = evidence(&files, &dir, never, true, None).await;
    assert!(
      attached.iter().all(|f| f.kind != ArtifactKind::Screenshot),
      "Keep::Never must suppress screenshot upload even on failure"
    );

    let on_fail = CaptureDirective {
      screenshot: Keep::OnFailure,
      trace: Keep::Never,
      ..CaptureDirective::default()
    };
    let attached_on_fail = evidence(&files, &dir, on_fail, true, None).await;
    assert!(attached_on_fail.iter().any(|f| f.kind == ArtifactKind::Screenshot));

    std::fs::remove_dir_all(&work).unwrap();
  }

  #[test]
  fn summarizes_passing_contract_and_redacts_secrets() {
    let schema = json!({
      "type": "object",
      "properties": { "q": { "type": "string" } }
    });
    // Reordered keys must yield the exact same canonical SHA-256.
    let reordered_schema = json!({
      "properties": { "q": { "type": "string" } },
      "type": "object"
    });
    let expected_sha = canonical_sha256(&schema);
    let cfg = sample_config(expected_sha.clone());
    let secrets = Secrets::new(vec![EnvVar {
      name: "API_TOKEN".into(),
      value: "s3cr3t-token-99".into(),
      secret: true,
    }]);

    let raw = RawWebmcpResult {
      compile_error: None,
      load_error: None,
      script_error: None,
      url: "https://shop.example.com/?token=s3cr3t-token-99".into(),
      tools: vec![
        RawWebmcpTool {
          name: "search_products".into(),
          description: Some("Search catalog with s3cr3t-token-99".into()),
          read_only: Some(true),
          consequential: Some(false),
          input_schema: Some(reordered_schema),
          frame_url: Some("https://shop.example.com/".into()),
        },
        RawWebmcpTool {
          name: "checkout_order".into(),
          description: Some("Place order".into()),
          read_only: Some(false),
          consequential: Some(true),
          input_schema: None,
          frame_url: Some("https://shop.example.com/".into()),
        },
      ],
      call_results: vec![RawWebmcpCall {
        name: "search_products".into(),
        duration_ms: 42,
        is_error: false,
        error: None,
        result: Some(json!({
          "structuredContent": { "count": 3, "echo": "s3cr3t-token-99" }
        })),
      }],
      console_errors: vec![],
      page_errors: vec![],
    };

    let summary = summarize(&cfg, raw, "https://shop.example.com/", &secrets);
    assert_eq!(cfg.judge(&summary), Ok(()));
    assert!(!summary.url.contains("s3cr3t-token-99"));
    assert!(summary.url.contains("<secret>API_TOKEN</secret>"));
    assert_eq!(summary.discovered_tools.len(), 2);
    assert_eq!(
      summary.discovered_tools[0].input_schema_sha256.as_deref(),
      Some(expected_sha.as_str())
    );
    assert!(
      !summary.discovered_tools[0]
        .description
        .as_deref()
        .unwrap_or("")
        .contains("s3cr3t-token-99")
    );
    assert!(summary.call_results[0].passed);
    let preview = summary.call_results[0].output_preview.as_deref().unwrap_or("");
    assert!(!preview.contains("s3cr3t-token-99"));
    assert!(preview.contains("<secret>API_TOKEN</secret>"));
  }

  #[test]
  fn detects_flipped_annotations_missing_tools_schema_drift_and_call_failure() {
    let cfg = sample_config("0".repeat(64));
    let raw = RawWebmcpResult {
      url: "https://shop.example.com/".into(),
      tools: vec![
        RawWebmcpTool {
          name: "search_products".into(),
          description: Some("Search".into()),
          read_only: Some(false),    // flipped from true
          consequential: Some(true), // flipped from false
          input_schema: Some(json!({ "type": "object", "properties": { "q": { "type": "number" } } })),
          frame_url: None,
        },
        RawWebmcpTool {
          name: "unlisted_admin_tool".into(),
          description: None,
          read_only: None,
          consequential: None,
          input_schema: None,
          frame_url: None,
        },
      ],
      call_results: vec![RawWebmcpCall {
        name: "search_products".into(),
        duration_ms: 10,
        is_error: true,
        error: Some("refused to invoke non-read-only/consequential WebMCP tool 'search_products'".into()),
        result: None,
      }],
      ..RawWebmcpResult::default()
    };

    let summary = summarize(&cfg, raw, "https://shop.example.com/", &Secrets::default());
    assert_eq!(summary.missing_tools, vec!["checkout_order"]);
    assert_eq!(summary.annotation_mismatches.len(), 2);
    assert_eq!(summary.schema_drifts.len(), 1);
    assert!(!summary.call_results[0].passed);

    let err = cfg.judge(&summary).unwrap_err();
    assert!(err.contains("missing expected WebMCP tools: checkout_order"), "{err}");
    assert!(
      err.contains("unlisted WebMCP tools found: unlisted_admin_tool"),
      "{err}"
    );
    assert!(err.contains("annotation readOnly expected true, got false"), "{err}");
    assert!(
      err.contains("annotation consequential expected false, got true"),
      "{err}"
    );
    assert!(err.contains("input schema drifted"), "{err}");
    assert!(err.contains("WebMCP tool call 'search_products' failed"), "{err}");
  }

  #[test]
  fn parses_ferridriver_run_output() {
    let ok_json = r#"{"status":"ok","value":{"url":"https://example.com/","tools":[],"callResults":[]}}"#;
    let parsed = read_output(ok_json, "").unwrap();
    assert_eq!(parsed.url, "https://example.com/");

    let err_json = r#"{"status":"error","error":{"message":"navigation failed"}}"#;
    let err = read_output(err_json, "").unwrap_err();
    assert!(matches!(err, Unjudged::Failed(_)));

    let crash = read_output("not json", "segfault").unwrap_err();
    assert!(matches!(crash, Unjudged::Platform(_)));
  }

  #[tokio::test]
  async fn failure_capture_attaches_screenshot_trace_and_redacted_diagnostics() {
    let work = std::env::temp_dir().join(format!("ferricheck-webmcp-test-{}", Uuid::now_v7()));
    let job = Uuid::now_v7();
    let dir = work.join("job");
    let files = JobFiles::new(&work, job, &dir).await.unwrap();
    tokio::fs::write(dir.join("screenshot.jpeg"), b"fake-jpeg")
      .await
      .unwrap();
    tokio::fs::write(dir.join("trace.zip"), b"fake-zip").await.unwrap();

    let secrets = Secrets::new(vec![EnvVar {
      name: "API_TOKEN".into(),
      value: "top-secret-42".into(),
      secret: true,
    }]);
    let raw = RawWebmcpResult {
      url: "https://shop.example.com/?t=top-secret-42".into(),
      console_errors: vec!["TypeError with top-secret-42".into()],
      page_errors: vec!["Uncaught ReferenceError".into()],
      ..RawWebmcpResult::default()
    };
    let diag = build_diagnostics(&raw, "https://shop.example.com/", &secrets).unwrap();
    assert!(!diag.to_string().contains("top-secret-42"), "{diag}");

    let capture = CaptureDirective {
      trace: Keep::OnFailure,
      screenshot: Keep::OnFailure,
      ..CaptureDirective::default()
    };
    let passed_files = evidence(&files, &dir, capture, false, Some(&diag)).await;
    assert!(
      passed_files.is_empty(),
      "passing run should not attach failure-only artifacts"
    );

    let failed_files = evidence(&files, &dir, capture, true, Some(&diag)).await;
    let names: Vec<&str> = failed_files.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"trace.zip"), "{names:?}");
    assert!(names.contains(&"screenshot.jpeg"), "{names:?}");
    assert!(names.contains(&"webmcp-diagnostics.json"), "{names:?}");
    drop(files);
    let _ = tokio::fs::remove_dir_all(&work).await;
  }
}
