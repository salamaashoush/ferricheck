//! V8 heap memory-leak regression executor: drives `ferridriver run` with a
//! structured `QuickJS` script that navigates to `url`, runs an optional
//! `setup_script`, forces V8 GC and captures a baseline snapshot via
//! `page.takeHeapSnapshot()`, runs `action_script` for `iterations`, forces GC
//! and captures a final snapshot, computes `after.diffSince(before)`, detached
//! DOM, duplicate strings, and dominators/retaining paths, redacts secrets,
//! saves `heap-report.json`, and judges against [`HeapConfig::budgets`].

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::heap::{
  GrowingClassSummary, HeapConfig, HeapSummary, MAX_CLASS_NAME_CHARS, MAX_DOMINATORS, MAX_GROWING_CLASSES,
  MAX_PATH_CHARS,
};
use ferricheck_core::protocol::{ArtifactKind, RunDetail};
use ferricheck_core::text::clip;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::exec::browser::{
  acquire_warm_worker, allowed_target, command, first_lines, job_dir, run_child, worker_error_outcome,
  worker_error_should_fallback, worker_stop_token,
};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;
use crate::worker::JobHeapCheckArgs;

/// Structured JSON returned by the `QuickJS` heap driver script.
const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// Extra time beyond the check's timeout for Chromium launch and snapshot analysis.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
/// Secret-redacted heap leak analysis report uploaded as an artifact.
const REPORT_FILE: &str = "heap-report.json";
/// Largest integer exactly representable in both IEEE-754 `f64` and JS `Number` (2^53 - 1).
const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;

const SCRIPT: &str = r"
const [url, raw] = args;
const options = JSON.parse(raw);

let use = {};
if (options.device) {
  const { devices } = await import('ferridriver');
  const { defaultBrowserType, ...descriptor } = devices[options.device] ?? {};
  use = descriptor;
}
if (options.viewport) use = { ...use, viewport: options.viewport };
if (options.proxy) use = { ...use, proxy: options.proxy };

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
let runSetup = null;
let runAction = null;
try {
  if (options.setupScript) {
    runSetup = new AsyncFunction('page', 'context', 'browser', options.setupScript);
  }
  runAction = new AsyncFunction('page', 'context', 'browser', 'iteration', options.actionScript);
} catch (error) {
  return { compileError: String(error && error.message ? error.message : error) };
}

const browser = await chromium().launch({ headless: true });
let cdp = null;
try {
  const context = await browser.newContext(use);
  const page = await context.newPage();

  let response;
  try {
    response = await page.goto(url, { waitUntil: 'load', timeout: options.timeout });
  } catch (error) {
    return { loadError: String(error && error.message ? error.message : error) };
  }
  await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});

  try {
    cdp = await context.newCDPSession(page);
    await cdp.send('HeapProfiler.enable');
  } catch (_) {
    cdp = null;
  }

  const collectGc = async () => {
    if (cdp) {
      await cdp.send('HeapProfiler.collectGarbage').catch(() => {});
      await cdp.send('HeapProfiler.collectGarbage').catch(() => {});
    }
  };

  if (runSetup) {
    try {
      await runSetup(page, context, browser);
    } catch (error) {
      return { scriptError: 'setupScript failed: ' + String(error && error.message ? error.message : error) };
    }
  }

  await collectGc();
  const before = await page.takeHeapSnapshot();
  if (typeof before.dropRawJson === 'function') before.dropRawJson();
  const baselineBytes = Number(before.totalSize()) || 0;

  for (let i = 0; i < options.iterations; i++) {
    try {
      await runAction(page, context, browser, i);
    } catch (error) {
      return {
        scriptError: `actionScript failed on iteration ${i + 1}: ` + String(error && error.message ? error.message : error),
      };
    }
  }

  await collectGc();
  const after = await page.takeHeapSnapshot();
  if (typeof after.dropRawJson === 'function') after.dropRawJson();
  const finalBytes = Number(after.totalSize()) || 0;

  const diffMap = after.diffSince(before) || {};
  let leakReport = null;
  if (typeof after.detectLeaks === 'function') {
    leakReport = after.detectLeaks(before, {
      topClasses: options.maxClasses,
      minDeltaBytes: 1,
      maxRetainingPaths: 2,
      maxPathDepth: 12,
    });
  }

  const dupStrings = typeof after.duplicateStrings === 'function' ? after.duplicateStrings() : [];
  let duplicateStringBytes = 0;
  for (const group of dupStrings || []) {
    duplicateStringBytes += Number(group && group.totalSelfSize) || 0;
  }

  let detachedDomCount = 0;
  let detachedDomBytes = 0;
  if (leakReport && leakReport.detachedDom) {
    detachedDomCount = Number(leakReport.detachedDom.count) || 0;
    detachedDomBytes = Number(leakReport.detachedDom.retainedBytes) || 0;
  } else if (typeof after.query === 'function') {
    const detached = after.query({ isDetached: true }) || [];
    detachedDomCount = detached.length;
    for (const node of detached) {
      detachedDomBytes += Number(node && node.selfSize) || 0;
    }
  }

  const leakByName = new Map();
  if (leakReport && Array.isArray(leakReport.growingClasses)) {
    for (const item of leakReport.growingClasses) {
      if (item && item.name && !leakByName.has(item.name)) {
        leakByName.set(item.name, item);
      }
    }
  }

  const forbidden = new Set(Array.isArray(options.forbiddenClasses) ? options.forbiddenClasses : []);
  const diffEntries = Object.values(diffMap)
    .filter((entry) => entry && ((Number(entry.sizeDelta) || 0) > 0 || (Number(entry.countDelta) || 0) > 0))
    .sort((a, b) => {
      const ds = (Number(b.sizeDelta) || 0) - (Number(a.sizeDelta) || 0);
      if (ds !== 0) return ds;
      const dc = (Number(b.countDelta) || 0) - (Number(a.countDelta) || 0);
      if (dc !== 0) return dc;
      return String(a.name || '').localeCompare(String(b.name || ''));
    });

  const selected = [];
  const selectedNames = new Set();
  for (const entry of diffEntries) {
    if (selected.length < options.maxClasses) {
      selected.push(entry);
      selectedNames.add(entry.name);
    }
  }
  for (const entry of diffEntries) {
    if (forbidden.has(entry.name) && !selectedNames.has(entry.name)) {
      selected.push(entry);
      selectedNames.add(entry.name);
    }
  }

  const formatPath = (pathsResult, targetLabel) => {
    const paths = pathsResult && Array.isArray(pathsResult.paths) ? pathsResult.paths : [];
    if (!paths.length) return null;
    const chain = paths[0];
    if (!Array.isArray(chain) || !chain.length) return null;
    const parts = chain.map((edge) => {
      const from = edge && edge.node && edge.node.name ? edge.node.name : '?';
      const edgeName = edge && edge.name ? '.' + edge.name : '';
      return from + edgeName;
    });
    parts.push(targetLabel);
    return parts.join(' -> ');
  };

  const growingClasses = selected.map((entry) => {
    const leak = leakByName.get(entry.name);
    let sampleRetainingPath =
      leak && Array.isArray(leak.retainingPaths) && leak.retainingPaths.length ? leak.retainingPaths[0] : null;
    let dominators = leak && Array.isArray(leak.dominatorChain) ? leak.dominatorChain : [];

    if (!sampleRetainingPath && !dominators.length && Array.isArray(entry.addedIds) && entry.addedIds.length) {
      const sampleId = entry.addedIds[0];
      try {
        const doms = after.dominators(sampleId);
        if (Array.isArray(doms)) {
          dominators = doms.slice(0, 12).map((step) => `${step.nodeName} @${step.nodeId} (${step.retainedSize} B)`);
        }
      } catch (_) {}
      try {
        const rp = after.retainingPaths(sampleId, { maxDepth: 12, maxNodes: 1000, maxSiblings: 20 });
        sampleRetainingPath = formatPath(rp, `${entry.name} @${sampleId}`);
      } catch (_) {}
    }

    return {
      name: String(entry.name || ''),
      countDelta: Number(entry.countDelta) || 0,
      sizeDeltaBytes: Number(entry.sizeDelta) || 0,
      addedCount: Number(entry.addedCount) || 0,
      sampleRetainingPath,
      dominators,
    };
  });

  return {
    status: response ? response.status() : 0,
    url: page.url(),
    iterations: options.iterations,
    baselineBytes,
    finalBytes,
    growthBytes: finalBytes - baselineBytes,
    detachedDomCount,
    detachedDomBytes,
    duplicateStringBytes,
    growingClasses,
  };
} finally {
  if (cdp) await cdp.detach().catch(() => {});
  await browser.close().catch(() => {});
}
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: Option<RawHeapResult>,
  #[serde(default)]
  error: serde_json::Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHeapResult {
  #[serde(default)]
  compile_error: Option<String>,
  #[serde(default)]
  load_error: Option<String>,
  #[serde(default)]
  script_error: Option<String>,
  #[serde(default)]
  status: u16,
  #[serde(default)]
  url: String,
  #[serde(default)]
  iterations: u32,
  #[serde(default, deserialize_with = "de_u64")]
  baseline_bytes: u64,
  #[serde(default, deserialize_with = "de_u64")]
  final_bytes: u64,
  #[serde(default, deserialize_with = "de_i64")]
  growth_bytes: i64,
  #[serde(default)]
  detached_dom_count: u32,
  #[serde(default, deserialize_with = "de_u64")]
  detached_dom_bytes: u64,
  #[serde(default, deserialize_with = "de_u64")]
  duplicate_string_bytes: u64,
  #[serde(default)]
  growing_classes: Vec<RawGrowingClass>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGrowingClass {
  #[serde(default)]
  name: String,
  #[serde(default, deserialize_with = "de_i64")]
  count_delta: i64,
  #[serde(default, deserialize_with = "de_i64")]
  size_delta_bytes: i64,
  #[serde(default)]
  added_count: u32,
  #[serde(default)]
  sample_retaining_path: Option<String>,
  #[serde(default)]
  dominators: Vec<String>,
}

fn de_u64<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
  let value = serde_json::Value::deserialize(deserializer)?;
  match value {
    serde_json::Value::Number(n) => {
      if let Some(u) = n.as_u64() {
        Ok(u)
      } else if let Some(f) = n.as_f64()
        && f.is_finite()
        && f >= 0.0
      {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(f.round().min(MAX_SAFE_INT) as u64)
      } else {
        Ok(0)
      }
    },
    _ => Ok(0),
  }
}

fn de_i64<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
  let value = serde_json::Value::deserialize(deserializer)?;
  match value {
    serde_json::Value::Number(n) => {
      if let Some(i) = n.as_i64() {
        Ok(i)
      } else if let Some(u) = n.as_u64() {
        Ok(i64::try_from(u).unwrap_or(i64::MAX))
      } else if let Some(f) = n.as_f64()
        && f.is_finite()
      {
        #[allow(clippy::cast_possible_truncation)]
        Ok(f.round().clamp(-MAX_SAFE_INT, MAX_SAFE_INT) as i64)
      } else {
        Ok(0)
      }
    },
    _ => Ok(0),
  }
}

pub async fn run(
  config: &HeapConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  _capture: CaptureDirective,
) -> Outcome {
  let started = Instant::now();
  let url = secrets.render(&config.url);
  if let Err(error) = allowed_target(&url, ctx).await {
    return Outcome::failed(0, secrets.redact(&error), RunDetail::default());
  }

  let dir = job_dir(ctx, job);
  let files = match async {
    let files = JobFiles::new(&ctx.work_dir, job, &dir).await?;
    tokio::fs::write(dir.join("heap.js"), SCRIPT).await?;
    Ok::<_, std::io::Error>(files)
  }
  .await
  {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(0, format!("Could not prepare the run: {error}")),
  };

  let (loaded, duration) =
    if let Some(worker_result) = try_worker_heap(config, &url, secrets, timeout, ctx, &dir, started).await {
      match worker_result {
        Ok(loaded) => (loaded, elapsed_ms(started)),
        Err(outcome) => return *outcome,
      }
    } else {
      let options = script_options(config, timeout, ctx.egress.as_ref()).to_string();
      let mut child = command(ctx, &dir, secrets);
      child.args(["run", "--no-inherit", "--json", "heap.js", "--", &url, &options]);

      let finished = match run_child(child, timeout + STARTUP_GRACE, MAX_OUTPUT).await {
        Ok(finished) => finished,
        Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), secrets.redact(&error)),
      };
      let duration = elapsed_ms(started);

      let loaded = match read_output(&finished.stdout, &finished.stderr) {
        Ok(loaded) => loaded,
        Err(unjudged) => return unjudged.outcome(duration, secrets),
      };
      (loaded, duration)
    };

  if let Some(error) = loaded.compile_error {
    return Outcome::error(duration, secrets.redact(&format!("Invalid heap script: {error}")));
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
  let judged = if summary.iterations == 0 {
    Err("Heap check did not complete any iterations".to_owned())
  } else {
    config.judge(&summary)
  };
  let report_json = serde_json::to_string_pretty(&summary).ok();
  let detail = RunDetail {
    heap: Some(summary),
    ..RunDetail::default()
  };

  let mut outcome = match judged {
    Ok(()) => Outcome::passed(duration, detail),
    Err(reason) => Outcome::failed(duration, secrets.redact(&reason), detail),
  };

  if let Some(json_text) = report_json
    && let Some(report_file) = save_report_artifact(&files, &json_text, secrets).await
  {
    outcome.files.push(report_file);
  }

  outcome
}

async fn try_worker_heap(
  config: &HeapConfig,
  url: &str,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  dir: &Path,
  started: Instant,
) -> Option<Result<RawHeapResult, Box<Outcome>>> {
  let worker = acquire_warm_worker(ctx).await?;
  let args = JobHeapCheckArgs {
    url: Some(url.to_owned()),
    setup_script: config.setup_script.clone(),
    action_script: config.action_script.clone(),
    iterations: u8::try_from(config.iterations).unwrap_or(u8::MAX),
    gc_before_snapshot: true,
    leak_options: Some(json!({
      "maxClasses": MAX_GROWING_CLASSES,
      "forbiddenClasses": config.budgets.forbidden_growing_classes,
      "device": config.device,
      "viewport": config.viewport,
    })),
    proxy: ctx.egress.as_ref().map(crate::egress::Settings::context_proxy),
    navigation_policy: None,
    output_dir: Some(dir.to_path_buf()),
    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
  };
  match worker
    .heap_check(
      &args,
      Arc::new(secrets.clone()),
      None,
      timeout + STARTUP_GRACE,
      worker_stop_token(),
    )
    .await
  {
    Ok(value) => {
      let duration = elapsed_ms(started);
      if value.get("status").and_then(serde_json::Value::as_str).is_some()
        && let Ok(text) = serde_json::to_string(&value)
      {
        return Some(read_output(&text, "").map_err(|unjudged| Box::new(unjudged.outcome(duration, secrets))));
      }
      match serde_json::from_value::<RawHeapResult>(value) {
        Ok(parsed) => Some(Ok(parsed)),
        Err(error) => Some(Err(Box::new(Outcome::platform_error(
          duration,
          secrets.redact(&format!(
            "ferridriver worker heap_leak produced unreadable JSON: {error}"
          )),
        )))),
      }
    },
    Err(err) if worker_error_should_fallback(&err) => {
      tracing::debug!(error = %err, "warm worker heap_leak failed; falling back to cold CLI");
      None
    },
    Err(err) => Some(Err(Box::new(worker_error_outcome(err, elapsed_ms(started), secrets)))),
  }
}

fn script_options(
  config: &HeapConfig,
  timeout: Duration,
  egress: Option<&crate::egress::Settings>,
) -> serde_json::Value {
  json!({
    "device": config.device,
    "viewport": config.viewport,
    "setupScript": config.setup_script,
    "actionScript": config.action_script,
    "iterations": config.iterations,
    "maxClasses": MAX_GROWING_CLASSES,
    "forbiddenClasses": config.budgets.forbidden_growing_classes,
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

fn read_output(stdout: &str, stderr: &str) -> Result<RawHeapResult, Unjudged> {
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
      Err(Unjudged::Failed(format!("the heap check did not complete: {message}")))
    },
    Err(_) => Err(Unjudged::Platform(format!(
      "ferridriver run failed:\n{}",
      first_lines(stderr, 20)
    ))),
  }
}

fn summarize(config: &HeapConfig, raw: RawHeapResult, fallback_url: &str, secrets: &Secrets) -> HeapSummary {
  let landed_url = if raw.url.is_empty() { fallback_url } else { &raw.url };
  let limit = MAX_GROWING_CLASSES + config.budgets.forbidden_growing_classes.len();
  let top_growing_classes = raw
    .growing_classes
    .into_iter()
    .take(limit)
    .map(|cls| GrowingClassSummary {
      name: clip(&secrets.redact(&cls.name), MAX_CLASS_NAME_CHARS),
      count_delta: cls.count_delta,
      size_delta_bytes: cls.size_delta_bytes,
      added_count: cls.added_count,
      sample_retaining_path: cls
        .sample_retaining_path
        .as_deref()
        .map(|p| clip(&secrets.redact(p), MAX_PATH_CHARS))
        .filter(|p| !p.is_empty()),
      dominators: cls
        .dominators
        .into_iter()
        .take(MAX_DOMINATORS)
        .map(|d| clip(&secrets.redact(&d), MAX_CLASS_NAME_CHARS))
        .collect(),
    })
    .collect();

  // Prefer the exact signed delta computed from baseline and final if raw.growth_bytes is 0 while totals differ.
  let growth_bytes = if raw.growth_bytes == 0 && raw.final_bytes != raw.baseline_bytes {
    if raw.final_bytes >= raw.baseline_bytes {
      i64::try_from(raw.final_bytes - raw.baseline_bytes).unwrap_or(i64::MAX)
    } else {
      -i64::try_from(raw.baseline_bytes - raw.final_bytes).unwrap_or(i64::MAX)
    }
  } else {
    raw.growth_bytes
  };

  let _ = raw.status;
  HeapSummary {
    url: secrets.redact(landed_url),
    iterations: if raw.iterations == 0 {
      config.iterations
    } else {
      raw.iterations
    },
    baseline_bytes: raw.baseline_bytes,
    final_bytes: raw.final_bytes,
    growth_bytes,
    detached_dom_count: raw.detached_dom_count,
    detached_dom_bytes: raw.detached_dom_bytes,
    duplicate_string_bytes: raw.duplicate_string_bytes,
    top_growing_classes,
  }
}

async fn save_report_artifact(files: &JobFiles, json_text: &str, secrets: &Secrets) -> Option<LocalFile> {
  let redacted = secrets.redact(json_text);
  let path = files.private().join(REPORT_FILE);
  tokio::fs::write(&path, redacted.as_bytes()).await.ok()?;
  Some(LocalFile {
    name: REPORT_FILE.to_owned(),
    path,
    content_type: "application/json",
    kind: ArtifactKind::HeapReport,
    owner: None,
  })
}

#[cfg(test)]
mod tests {
  use ferricheck_core::capture::CapturePolicy;
  use ferricheck_core::check::Viewport;
  use ferricheck_core::heap::{HeapBudgets, HeapConfig};
  use ferricheck_core::protocol::EnvVar;

  use super::*;

  fn sample_config() -> HeapConfig {
    HeapConfig {
      url: "https://example.com/app".into(),
      setup_script: Some("await page.click('#sign-in');".into()),
      action_script: "await page.click('#open-modal'); await page.click('#close-modal');".into(),
      iterations: 5,
      budgets: HeapBudgets {
        max_retained_growth_bytes: Some(500_000),
        max_detached_dom_nodes: Some(0),
        max_duplicate_string_bytes: Some(32_768),
        forbidden_growing_classes: vec!["Detached HTMLDivElement".into(), "ModalCache".into()],
      },
      viewport: Some(Viewport {
        width: 1280,
        height: 720,
      }),
      device: None,
      capture: CapturePolicy::default(),
    }
  }

  #[test]
  fn script_options_include_iterations_scripts_and_forbidden_classes() {
    let cfg = sample_config();
    let opts = script_options(&cfg, Duration::from_secs(30), None);
    assert_eq!(opts["iterations"], 5);
    assert_eq!(opts["setupScript"], "await page.click('#sign-in');");
    assert_eq!(opts["forbiddenClasses"][1], "ModalCache");
    assert_eq!(opts["viewport"]["width"], 1280);
    assert_eq!(opts["timeout"], 30_000);
  }

  #[test]
  fn reads_output_and_classifies_errors() {
    let ok = r#"{"status":"ok","value":{"status":200,"url":"https://example.com/","iterations":5,"baselineBytes":1000,"finalBytes":1200,"growthBytes":200,"detachedDomCount":0,"detachedDomBytes":0,"duplicateStringBytes":64,"growingClasses":[]}}"#;
    let parsed = read_output(ok, "").unwrap();
    assert_eq!(parsed.baseline_bytes, 1000);
    assert_eq!(parsed.growth_bytes, 200);

    let err = read_output(r#"{"status":"error","error":{"message":"page closed"}}"#, "").unwrap_err();
    assert!(matches!(err, Unjudged::Failed(msg) if msg.contains("page closed")));

    let crash = read_output("not json", "segmentation fault").unwrap_err();
    assert!(matches!(crash, Unjudged::Platform(msg) if msg.contains("segmentation fault")));
  }

  #[test]
  fn summarizes_redacts_secrets_and_judges_leaks() {
    let cfg = sample_config();
    let secrets = Secrets::new(vec![EnvVar {
      name: "SESSION".into(),
      value: "s3cr3t-session-token".into(),
      secret: true,
    }]);

    let raw: RawHeapResult = serde_json::from_value(json!({
      "status": 200,
      "url": "https://example.com/app?sid=s3cr3t-session-token",
      "iterations": 5,
      "baselineBytes": 10_000_000,
      "finalBytes": 11_200_000,
      "growthBytes": 1_200_000,
      "detachedDomCount": 3,
      "detachedDomBytes": 24_576,
      "duplicateStringBytes": 65_536,
      "growingClasses": [
        {
          "name": "ModalCache",
          "countDelta": 5,
          "sizeDeltaBytes": 400_000,
          "addedCount": 5,
          "sampleRetainingPath": "Window -> __cache['s3cr3t-session-token'] -> ModalCache",
          "dominators": ["Window @1 (11.2 MB)", "CacheEntry(s3cr3t-session-token) @42 (400 KB)"]
        }
      ]
    }))
    .unwrap();

    let summary = summarize(&cfg, raw, "https://example.com/app", &secrets);
    assert!(!summary.url.contains("s3cr3t-session-token"));
    assert_eq!(summary.growth_bytes, 1_200_000);
    assert_eq!(summary.detached_dom_count, 3);
    assert_eq!(summary.duplicate_string_bytes, 65_536);
    assert_eq!(summary.top_growing_classes.len(), 1);
    assert!(
      !summary.top_growing_classes[0]
        .sample_retaining_path
        .as_deref()
        .unwrap_or_default()
        .contains("s3cr3t-session-token")
    );
    assert!(
      summary.top_growing_classes[0]
        .dominators
        .iter()
        .all(|d| !d.contains("s3cr3t-session-token"))
    );

    let err = cfg.judge(&summary).unwrap_err();
    assert!(err.contains("retained heap grew by 1200000 bytes"), "{err}");
    assert!(err.contains("3 detached DOM nodes"), "{err}");
    assert!(err.contains("duplicate strings retained 65536 bytes"), "{err}");
    assert!(err.contains("forbidden class ModalCache grew"), "{err}");
    assert!(!err.contains("s3cr3t-session-token"), "{err}");
  }

  #[derive(Clone, Copy, PartialEq, Eq)]
  enum MockHeapMode {
    OkResult,
    DropTransport,
    Draining,
  }

  fn mock_heap_pool(supported: bool, mode: MockHeapMode) -> Arc<crate::worker::ProcessWorkerPool> {
    use tokio::io::{AsyncWriteExt as _, BufReader};

    use crate::worker::client::{
      MAX_FRAME_BYTES, WorkerClient, WorkerCommand, WorkerError, WorkerErrorCode, WorkerFrame, WorkerResponse,
      WorkerVerb, encode_nul_frame, read_nul_frame,
    };
    use crate::worker::pool::{BoxFuture, WorkerFactory, WorkerPoolConfig};

    struct MockFactory {
      supported: bool,
      mode: MockHeapMode,
    }

    impl WorkerFactory for MockFactory {
      fn probe_support(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.supported })
      }
      fn spawn(&self, _slot: usize) -> BoxFuture<'_, Result<Arc<WorkerClient>, crate::worker::ClientError>> {
        let mode = self.mode;
        Box::pin(async move {
          let (client_io, server_io) = tokio::io::duplex(64 * 1024);
          let (client_read, client_write) = tokio::io::split(client_io);
          let (server_read, mut server_write) = tokio::io::split(server_io);
          tokio::spawn(async move {
            let mut reader = BufReader::new(server_read);
            while let Ok(Some(bytes)) = read_nul_frame(&mut reader, MAX_FRAME_BYTES).await {
              let cmd: WorkerCommand = serde_json::from_slice(&bytes).unwrap();
              if cmd.verb == WorkerVerb::HeapLeak && mode == MockHeapMode::DropTransport {
                break;
              }
              let resp = match (cmd.verb, mode) {
                (WorkerVerb::HeapLeak, MockHeapMode::OkResult) => WorkerResponse {
                  id: cmd.id,
                  ok: true,
                  result: Some(json!({
                    "status": 200,
                    "url": "http://127.0.0.1/app",
                    "iterations": 5,
                    "baselineBytes": 1_000_000,
                    "finalBytes": 1_050_000,
                    "growthBytes": 50_000,
                    "detachedDomCount": 0,
                    "detachedDomBytes": 0,
                    "duplicateStringBytes": 1024,
                    "growingClasses": []
                  })),
                  error: None,
                },
                (WorkerVerb::HeapLeak, MockHeapMode::Draining) => WorkerResponse {
                  id: cmd.id,
                  ok: false,
                  result: None,
                  error: Some(WorkerError {
                    code: WorkerErrorCode::Draining,
                    message: "worker draining".to_owned(),
                  }),
                },
                _ => WorkerResponse {
                  id: cmd.id,
                  ok: true,
                  result: Some(json!({ "ok": true })),
                  error: None,
                },
              };
              let frame = encode_nul_frame(&WorkerFrame::Response(resp), MAX_FRAME_BYTES).unwrap();
              if server_write.write_all(&frame).await.is_err() {
                break;
              }
            }
          });
          Ok(WorkerClient::from_streams(client_read, client_write, MAX_FRAME_BYTES))
        })
      }
    }

    crate::worker::ProcessWorkerPool::with_factory(
      WorkerPoolConfig {
        size: 1,
        health_check_interval: Duration::from_secs(60),
        ..WorkerPoolConfig::default()
      },
      Arc::new(MockFactory { supported, mode }),
    )
  }

  #[tokio::test]
  async fn worker_pool_executes_heap_check_without_spawning_cold_cli() {
    let pool = mock_heap_pool(true, MockHeapMode::OkResult);
    assert!(pool.start().await);

    let work = std::env::temp_dir().join(format!("ferricheck-heap-worker-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&work).unwrap();
    let mut ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
    ctx.work_dir = work.clone();
    ctx.ferridriver = "/nonexistent/ferridriver-must-not-run".into();
    ctx.worker_pool = Some(pool.clone());

    let mut cfg = sample_config();
    cfg.url = "http://127.0.0.1/app".into();

    let outcome = run(
      &cfg,
      &Secrets::default(),
      Duration::from_secs(10),
      &ctx,
      Uuid::now_v7(),
      CaptureDirective::default(),
    )
    .await;
    assert_eq!(
      outcome.status,
      ferricheck_core::RunStatus::Passed,
      "{:?}",
      outcome.error
    );
    let summary = outcome.detail.heap.expect("heap summary");
    assert_eq!(summary.growth_bytes, 50_000);
    assert_eq!(summary.iterations, 5);
    assert_eq!(outcome.files.len(), 1);
    assert_eq!(outcome.files[0].name, REPORT_FILE);

    pool.shutdown().await;
    let _ = std::fs::remove_dir_all(&work);
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn heap_check_falls_back_to_cold_cli_when_worker_unsupported_or_draining_or_dropped() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = std::env::temp_dir().join(format!("ferricheck-heap-fallback-{}", Uuid::now_v7()));
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let stub = root.join("ferridriver");
    std::fs::write(
      &stub,
      r#"#!/bin/sh
echo '{"status":"ok","value":{"status":200,"url":"http://127.0.0.1/app","iterations":5,"baselineBytes":2000000,"finalBytes":2010000,"growthBytes":10000,"detachedDomCount":0,"detachedDomBytes":0,"duplicateStringBytes":512,"growingClasses":[]}}'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut cfg = sample_config();
    cfg.url = "http://127.0.0.1/app".into();

    for (supported, mode) in [
      (false, MockHeapMode::OkResult),
      (true, MockHeapMode::Draining),
      (true, MockHeapMode::DropTransport),
    ] {
      let pool = mock_heap_pool(supported, mode);
      let _ = pool.start().await;
      let mut ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
      ctx.work_dir = work.clone();
      ctx.ferridriver = stub.clone();
      ctx.worker_pool = Some(pool.clone());

      let outcome = run(
        &cfg,
        &Secrets::default(),
        Duration::from_secs(10),
        &ctx,
        Uuid::now_v7(),
        CaptureDirective::default(),
      )
      .await;
      assert_eq!(
        outcome.status,
        ferricheck_core::RunStatus::Passed,
        "{:?}",
        outcome.error
      );
      assert_eq!(outcome.detail.heap.as_ref().unwrap().growth_bytes, 10_000);
      pool.shutdown().await;
    }

    let _ = std::fs::remove_dir_all(&root);
  }
}
