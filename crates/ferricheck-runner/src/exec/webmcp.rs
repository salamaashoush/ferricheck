//! `WebMCP` site contract executor: drives `ferridriver run` launching Chromium
//! with `--enable-features=WebMCP`, loads `url`, runs an optional `setupScript`,
//! enumerates `page.webmcp.tools({ allFrames })`, verifies expected tools,
//! `readOnly` / `consequential` annotations, and canonical input-schema SHA-256
//! digests, executes optional read-only tool calls, redacts secrets, and judges
//! the contract deterministically.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ferricheck_core::assertion::Observed;
use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::mcp_check::{MAX_TOOL_NAME_CHARS, canonical_sha256};
use ferricheck_core::protocol::RunDetail;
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
use crate::exec::{Context, Outcome};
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
try {
  const use = {};
  if (options.proxy) use.proxy = options.proxy;
  const context = await browser.newContext(use);
  const page = await context.newPage();

  try {
    await page.goto(url, { waitUntil: 'load', timeout: options.timeout });
  } catch (error) {
    return { loadError: String(error && error.message ? error.message : error) };
  }
  await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});

  if (runSetup) {
    try {
      await runSetup(page, context, browser);
    } catch (error) {
      return { scriptError: 'setupScript failed: ' + String(error && error.message ? error.message : error) };
    }
  }

  if (!page.webmcp || typeof page.webmcp.tools !== 'function') {
    return { scriptError: 'page.webmcp.tools() is unavailable in this ferridriver build' };
  }

  let rawTools;
  try {
    rawTools = await page.webmcp.tools({ allFrames: Boolean(options.allFrames) });
  } catch (error) {
    return { scriptError: 'page.webmcp.tools() failed: ' + String(error && error.message ? error.message : error) };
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
    if (discovered.consequential === true || discovered.readOnly === false) {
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
  };
} finally {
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
  _capture: CaptureDirective,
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
  let _files = match async {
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

  let options = script_options(config, secrets, timeout, ctx.egress.as_ref()).to_string();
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
  if let Some(error) = loaded.load_error {
    return Outcome::failed(
      duration,
      secrets.redact(&format!("Could not load the page: {error}")),
      RunDetail::default(),
    );
  }
  if let Some(error) = loaded.script_error {
    return Outcome::failed(duration, secrets.redact(&error), RunDetail::default());
  }

  let summary = summarize(config, loaded, &url, secrets);
  let judged = config.judge(&summary);
  let detail = RunDetail {
    webmcp: Some(summary),
    ..RunDetail::default()
  };

  match judged {
    Ok(()) => Outcome::passed(duration, detail),
    Err(reason) => Outcome::failed(duration, secrets.redact(&reason), detail),
  }
}

pub(crate) fn script_options(
  config: &WebmcpCheckConfig,
  secrets: &Secrets,
  timeout: Duration,
  egress: Option<&crate::egress::Settings>,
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
    "setupScript": config.setup_script,
    "toolCalls": rendered_calls,
    "timeout": u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    "proxy": egress.map(crate::egress::Settings::context_proxy),
  })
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
      setup_script: Some("await page.waitForSelector('main');".into()),
      capture: CapturePolicy::default(),
    }
  }

  #[test]
  fn script_enables_webmcp_and_renders_options() {
    assert!(SCRIPT.contains("--enable-features=WebMCP"));
    assert!(SCRIPT.contains("page.webmcp.tools"));
    assert!(SCRIPT.contains("allFrames"));

    let secrets = Secrets::new(vec![EnvVar {
      name: "API_TOKEN".into(),
      value: "s3cr3t-token-99".into(),
      secret: true,
    }]);
    let cfg = sample_config("a".repeat(64));
    let opts = script_options(&cfg, &secrets, Duration::from_secs(20), None);
    assert_eq!(opts["allFrames"], true);
    assert_eq!(opts["timeout"], 20_000);
    assert_eq!(opts["toolCalls"][0]["name"], "search_products");
    assert_eq!(opts["toolCalls"][0]["arguments"]["token"], "s3cr3t-token-99");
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
}
