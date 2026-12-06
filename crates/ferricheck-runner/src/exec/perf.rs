//! Performance checks: load a page in Chromium under a `DevTools` performance
//! trace, measure it with `ferridriver-perf` (a port of `DevTools`' own trace
//! engine), and judge the result against budgets. The trace is kept, so the
//! run can be opened in the Chrome `DevTools` Performance panel.

use std::collections::HashMap;
use std::io::Write as _;
use std::time::{Duration, Instant};

use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::detail::{NETWORK_LOG, NetworkEntry, NetworkLog, RequestPhases};
use ferricheck_core::protocol::{ArtifactKind, BootupScriptSummary, InsightSummary, RunDetail, WebVitals};
use ferricheck_core::{Device, Metric, PerformanceConfig};
use ferridriver_perf::insights::{Insight, Severity};
use ferridriver_perf::{AnalyzeOptions, CoverageData, CoverageEntrySummary, ScoringPreset, ScoringThrottling};
use serde::Deserialize;
use uuid::Uuid;

use super::whole_ms;
use crate::exec::browser::{allowed_target, command, first_lines, job_dir, run_child};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// A trace of a heavy page runs to tens of megabytes of JSON.
const MAX_TRACE: usize = 512 * 1024 * 1024;
/// Cap script bootup entries kept on `WebVitals` to keep run detail rows compact.
const MAX_BOOTUP_SCRIPTS: usize = 10;
/// Largest integer exactly representable in both IEEE-754 `f64` and JS `Number` (2^53 - 1).
const MAX_SAFE_BYTES: f64 = 9_007_199_254_740_991.0;

const SCRIPT: &str = r"
const [url, device, timeout, proxy] = args;
const mobile = device === 'mobile';
const TRACE_CATEGORIES = [
  '-*',
  'disabled-by-default-lighthouse',
  'loading',
  'v8',
  'v8.execute',
  'blink.user_timing',
  'blink.console',
  'devtools.timeline',
  'disabled-by-default-devtools.timeline',
  'disabled-by-default-devtools.screenshot',
  'disabled-by-default-devtools.timeline.stack',
  'disabled-by-default-devtools.timeline.frame',
  'latencyInfo',
  'disabled-by-default-devtools.target-rundown',
  'disabled-by-default-devtools.v8-source-rundown-sources',
  'disabled-by-default-devtools.v8-source-rundown',
  'blink.webdx_feature_usage',
  'disabled-by-default-blink.debug',
];
const browser = await chromium().launch({ headless: true });
const context = await browser.newContext({
  ...(mobile
    ? { viewport: { width: 412, height: 823 }, deviceScaleFactor: 1.75, isMobile: true, hasTouch: true,
        userAgent: 'Mozilla/5.0 (Linux; Android 11; moto g power (2022)) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36' }
    : { viewport: { width: 1350, height: 940 } }),
  ...(proxy ? { proxy: JSON.parse(proxy) } : {}),
});
const page = await context.newPage();
let cdp = null;
let jsCoverageStarted = false;
let cssCoverageStarted = false;
const styleSheets = {};
try {
  cdp = await context.newCDPSession(page);
  cdp.on('CSS.styleSheetAdded', (params) => {
    const header = params && params.header;
    if (header && header.styleSheetId && header.sourceURL) {
      styleSheets[header.styleSheetId] = {
        url: header.sourceURL,
        length: typeof header.length === 'number' ? header.length : 0,
      };
    }
  });
} catch (_) {
  cdp = null;
}
if (cdp) {
  try {
    await cdp.send('Profiler.enable');
    await cdp.send('Profiler.startPreciseCoverage', { callCount: true, detailed: true });
    jsCoverageStarted = true;
  } catch (_) {}
  try {
    await cdp.send('DOM.enable');
    await cdp.send('CSS.enable');
    await cdp.send('CSS.startRuleUsageTracking');
    cssCoverageStarted = true;
  } catch (_) {}
}
await page.startTracing(TRACE_CATEGORIES).catch(() => page.startTracing());
const response = await page.goto(url, { waitUntil: 'load', timeout: Number(timeout) });
// LCP and layout shifts keep arriving after load; give the page a moment
// to settle without waiting on endless polling.
await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});
// Flush two compositor frames so Chrome reliably commits FCP and LCP paint
// markers into the trace before Tracing.end.
await page.evaluate(() => new Promise((resolve) => {
  let done = false;
  const finish = () => { if (!done) { done = true; resolve(); } };
  setTimeout(finish, 2000);
  requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(finish, 0)));
})).catch(() => {});
const events = await page.stopTracing();
let coverage = null;
if (cdp && (jsCoverageStarted || cssCoverageStarted)) {
  const raw = { js: [], css: [], styleSheets };
  if (jsCoverageStarted) {
    try {
      const taken = await cdp.send('Profiler.takePreciseCoverage');
      if (taken && Array.isArray(taken.result)) raw.js = taken.result;
    } catch (_) {}
    await cdp.send('Profiler.stopPreciseCoverage').catch(() => {});
    await cdp.send('Profiler.disable').catch(() => {});
  }
  if (cssCoverageStarted) {
    try {
      const usage = await cdp.send('CSS.stopRuleUsageTracking');
      if (usage && Array.isArray(usage.ruleUsage)) raw.css = usage.ruleUsage;
    } catch (_) {}
    await cdp.send('CSS.disable').catch(() => {});
    await cdp.send('DOM.disable').catch(() => {});
  }
  await cdp.detach().catch(() => {});
  if (raw.js.length || raw.css.length || Object.keys(styleSheets).length) {
    coverage = raw;
  }
}
await browser.close();
return { status: response ? response.status() : 0, url: page.url(), events, coverage };
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: Option<Loaded>,
  #[serde(default)]
  error: serde_json::Value,
}

#[derive(Deserialize)]
struct Loaded {
  status: u16,
  url: String,
  events: Vec<serde_json::Value>,
  #[serde(default)]
  coverage: Option<RawCoverage>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawCoverage {
  #[serde(default)]
  js: Vec<RawScriptCoverage>,
  #[serde(default)]
  css: Vec<RawRuleUsage>,
  #[serde(default)]
  style_sheets: HashMap<String, RawStyleSheet>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawScriptCoverage {
  #[serde(default)]
  url: String,
  #[serde(default)]
  functions: Vec<RawFunctionCoverage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFunctionCoverage {
  #[serde(default)]
  ranges: Vec<RawCoverageRange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCoverageRange {
  #[serde(default, deserialize_with = "de_u64")]
  start_offset: u64,
  #[serde(default, deserialize_with = "de_u64")]
  end_offset: u64,
  #[serde(default, deserialize_with = "de_u64")]
  count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRuleUsage {
  #[serde(default)]
  style_sheet_id: String,
  #[serde(default, deserialize_with = "de_u64")]
  start_offset: u64,
  #[serde(default, deserialize_with = "de_u64")]
  end_offset: u64,
  #[serde(default)]
  used: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStyleSheet {
  #[serde(default)]
  url: String,
  #[serde(default, deserialize_with = "de_u64")]
  length: u64,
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
        #[expect(
          clippy::cast_possible_truncation,
          clippy::cast_sign_loss,
          reason = "value is checked finite, non-negative, and clamped to MAX_SAFE_BYTES"
        )]
        Ok(f.round().min(MAX_SAFE_BYTES) as u64)
      } else {
        Ok(0)
      }
    },
    _ => Ok(0),
  }
}

pub async fn run(
  config: &PerformanceConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  capture: CaptureDirective,
) -> Outcome {
  let started = Instant::now();
  let url = secrets.render(&config.url);
  if let Err(error) = allowed_target(&url, ctx).await {
    return Outcome::failed(0, error, RunDetail::default());
  }
  let dir = job_dir(ctx, job);
  let files = match async {
    let files = JobFiles::new(&ctx.work_dir, job, &dir).await?;
    tokio::fs::write(dir.join("perf.js"), SCRIPT).await?;
    Ok::<_, std::io::Error>(files)
  }
  .await
  {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(0, format!("Could not prepare the run: {error}")),
  };
  let mut child = command(ctx, &dir, &Secrets::default());
  let timeout_ms = timeout.as_millis().to_string();
  child.args([
    "run",
    "--no-inherit",
    "--json",
    "perf.js",
    "--",
    &url,
    config.device.as_str(),
    &timeout_ms,
  ]);
  if let Some(egress) = &ctx.egress {
    child.arg(egress.context_proxy().to_string());
  }
  let finished = match run_child(child, timeout + Duration::from_secs(30), MAX_TRACE).await {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), error),
  };
  let duration = elapsed_ms(started);
  let loaded = match serde_json::from_str::<RunOutput>(&finished.stdout) {
    Ok(RunOutput {
      status,
      value: Some(loaded),
      ..
    }) if status == "ok" => loaded,
    Ok(output) => {
      let message = output.error["message"]
        .as_str()
        .map_or_else(|| output.error.to_string(), str::to_owned);
      return Outcome::failed(
        duration,
        secrets.redact(&format!("Could not load the page: {message}")),
        RunDetail::default(),
      );
    },
    Err(_) => {
      return Outcome::platform_error(
        duration,
        format!("ferridriver run failed:\n{}", first_lines(&finished.stderr, 20)),
      );
    },
  };

  let coverage = loaded.coverage.as_ref().and_then(build_coverage_data);
  let report = analyze(&loaded.events, config.device, coverage.as_ref());
  let vitals = vitals(&report, &loaded.url, secrets);
  let insights = insights(&report, secrets);
  let detail = RunDetail {
    web_vitals: Some(vitals.clone()),
    insights,
    ..RunDetail::default()
  };
  let mut outcome = if loaded.status >= 400 {
    Outcome::failed(duration, format!("The page answered {}", loaded.status), detail)
  } else {
    match over_budget(config, &vitals) {
      Some(error) => Outcome::failed(duration, error, detail),
      None => Outcome::passed(duration, detail),
    }
  };
  if capture.trace.keeps(outcome.status.is_failure())
    && let Some(file) = save_trace(files.private(), &loaded.events)
  {
    outcome.files.push(file);
  }
  if let Some(file) = save_requests(files.private(), &report, secrets) {
    outcome.files.push(file);
  }
  outcome
}

/// The load's requests as a waterfall, beside the run in its network log.
fn save_requests(dir: &std::path::Path, report: &ferridriver_perf::Report, secrets: &Secrets) -> Option<LocalFile> {
  let mut entries: Vec<NetworkEntry> = report
    .requests
    .iter()
    .enumerate()
    .map(|(index, request)| {
      let phase = |value: f64| (value > 0.0).then_some(value);
      NetworkEntry {
        id: format!("req-{index}"),
        method: if request.method.is_empty() {
          "GET".to_owned()
        } else {
          request.method.clone()
        },
        url: secrets.redact(&request.url),
        status: u16::try_from(request.status).unwrap_or(0),
        failure: None,
        mime_type: request.mime_type.clone(),
        size_bytes: u64::try_from(request.transfer_bytes).ok(),
        start_ms: whole_ms(request.start_ms),
        duration_ms: request.duration_ms,
        phases: RequestPhases {
          dns: phase(request.phases.dns),
          connect: phase(request.phases.connect - request.phases.ssl),
          tls: phase(request.phases.ssl),
          wait: phase(request.phases.waiting),
          receive: phase(request.phases.download),
        },
        protocol: (!request.protocol.is_empty()).then(|| request.protocol.clone()),
        server_ip: None,
        step_id: None,
        request_headers: Vec::new(),
        response_headers: Vec::new(),
      }
    })
    .collect();
  entries.sort_by_key(|entry| entry.start_ms);
  let log = NetworkLog {
    entries,
    ..NetworkLog::default()
  };
  let path = dir.join(NETWORK_LOG);
  let file = std::fs::File::create(&path).ok()?;
  let mut encoder = flate2::write::GzEncoder::new(std::io::BufWriter::new(file), flate2::Compression::default());
  serde_json::to_writer(&mut encoder, &log).ok()?;
  encoder.flush().ok()?;
  encoder.finish().ok()?;
  Some(LocalFile {
    name: NETWORK_LOG.to_owned(),
    path,
    content_type: "application/gzip",
    kind: ArtifactKind::Detail,
    owner: None,
  })
}

const fn scoring_preset(device: Device) -> ScoringPreset {
  match device {
    Device::Desktop => ScoringPreset::Desktop,
    Device::Mobile => ScoringPreset::Mobile,
  }
}

fn analyze(events: &[serde_json::Value], device: Device, coverage: Option<&CoverageData>) -> ferridriver_perf::Report {
  let options = AnalyzeOptions {
    preset: scoring_preset(device),
    throttling: ScoringThrottling::Simulated,
    coverage,
  };
  ferridriver_perf::analyze_values_with_options(events, &options)
}

/// Convert raw CDP `Profiler.takePreciseCoverage` and `CSS.stopRuleUsageTracking`
/// payloads into `ferridriver-perf` byte-level summaries.
fn build_coverage_data(raw: &RawCoverage) -> Option<CoverageData> {
  let mut js = Vec::new();
  for script in &raw.js {
    if script.url.is_empty() {
      continue;
    }
    let mut nested = Vec::new();
    for func in &script.functions {
      for range in &func.ranges {
        if range.end_offset > range.start_offset {
          nested.push((range.start_offset, range.end_offset, range.count));
        }
      }
    }
    let total = nested.iter().map(|&(_, end, _)| end).max().unwrap_or(0);
    if total == 0 {
      continue;
    }
    let used = flatten_used_bytes(&nested, total);
    js.push(CoverageEntrySummary::new(script.url.clone(), total, used));
  }

  let mut css_by_sheet: HashMap<&str, Vec<(u64, u64, u64)>> = HashMap::new();
  for rule in &raw.css {
    if rule.style_sheet_id.is_empty() || rule.end_offset <= rule.start_offset {
      continue;
    }
    css_by_sheet.entry(rule.style_sheet_id.as_str()).or_default().push((
      rule.start_offset,
      rule.end_offset,
      u64::from(rule.used),
    ));
  }

  let mut sheet_ids: Vec<&String> = raw.style_sheets.keys().collect();
  sheet_ids.sort_unstable();
  let mut css = Vec::new();
  for sheet_id in sheet_ids {
    let Some(sheet) = raw.style_sheets.get(sheet_id) else {
      continue;
    };
    if sheet.url.is_empty() {
      continue;
    }
    let ranges = css_by_sheet.get(sheet_id.as_str()).map_or_default(Vec::as_slice);
    let max_end = ranges.iter().map(|&(_, end, _)| end).max().unwrap_or(0);
    let total = sheet.length.max(max_end);
    if total == 0 {
      continue;
    }
    let used = flatten_used_bytes(ranges, total);
    css.push(CoverageEntrySummary::new(sheet.url.clone(), total, used));
  }

  if js.is_empty() && css.is_empty() {
    None
  } else {
    Some(CoverageData { js, css })
  }
}

/// Flatten nested `(start, end, count)` intervals into total executed/used bytes,
/// handling inner `count == 0` holes inside outer executed blocks and inner executed
/// closures reclaiming bytes inside unexecuted wrappers.
fn flatten_used_bytes(nested: &[(u64, u64, u64)], total: u64) -> u64 {
  if total == 0 || nested.is_empty() {
    return 0;
  }
  // (offset, is_end, length, count)
  let mut points: Vec<(u64, bool, u64, u64)> = Vec::with_capacity(nested.len() * 2);
  for &(start, end, count) in nested {
    if end <= start {
      continue;
    }
    let length = end - start;
    points.push((start, false, length, count));
    points.push((end, true, length, count));
  }
  points.sort_by(|a, b| {
    a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)).then_with(|| {
      if a.1 {
        a.2.cmp(&b.2).then_with(|| b.3.cmp(&a.3))
      } else {
        b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3))
      }
    })
  });
  let mut stack: Vec<u64> = Vec::new();
  let mut used: u64 = 0;
  let mut last: u64 = 0;
  for (offset, is_end, _, count) in points {
    if stack.last().is_some_and(|top| *top > 0) && last < offset {
      let clamped_start = last.min(total);
      let clamped_end = offset.min(total);
      used = used.saturating_add(clamped_end.saturating_sub(clamped_start));
    }
    last = offset;
    if is_end {
      stack.pop();
    } else {
      stack.push(count);
    }
  }
  used.min(total)
}

fn vitals(report: &ferridriver_perf::Report, url: &str, secrets: &Secrets) -> WebVitals {
  // The trace may spell the document's URL differently from the address
  // bar (a trailing slash, a fragment), so compare them normalised.
  fn key(address: &str) -> &str {
    address.split('#').next().unwrap_or(address).trim_end_matches('/')
  }
  let metrics = &report.metrics;
  let target = key(url);
  let document = report.requests.iter().find(|request| key(&request.url) == target);
  let has_main_thread =
    !report.main_thread_breakdown.is_empty() || !report.long_tasks.is_empty() || metrics.total_blocking_time.is_some();
  let long_tasks_count = has_main_thread.then(|| u32::try_from(report.long_tasks.len()).unwrap_or(u32::MAX));
  let main_thread_ms = (!report.main_thread_breakdown.is_empty())
    .then(|| report.main_thread_breakdown.iter().map(|c| c.duration_ms).sum());
  let bootup_scripts = report
    .bootup_time
    .iter()
    .take(MAX_BOOTUP_SCRIPTS)
    .map(|script| BootupScriptSummary {
      url: secrets.redact(&script.url),
      total_ms: script.total_ms,
      scripting_ms: script.scripting_ms,
      script_parse_compile_ms: script.script_parse_compile_ms,
    })
    .collect();
  WebVitals {
    lcp_ms: metrics.largest_contentful_paint,
    fcp_ms: metrics.first_contentful_paint,
    cls: Some(metrics.cumulative_layout_shift),
    ttfb_ms: metrics
      .time_to_first_byte
      .or_else(|| document.map(|request| request.server_response_ms)),
    load_ms: metrics.load,
    requests: u32::try_from(metrics.total_requests).unwrap_or(u32::MAX),
    transfer_bytes: u32::try_from(metrics.total_transfer_bytes.max(0)).unwrap_or(u32::MAX),
    score: report
      .score
      .as_ref()
      .or(report.observed_score.as_ref())
      .map(|s| u32::from(s.overall)),
    observed_score: report.observed_score.as_ref().map(|s| u32::from(s.overall)),
    tbt_ms: metrics.total_blocking_time,
    inp_ms: metrics.interaction_to_next_paint,
    tti_ms: metrics.time_to_interactive,
    speed_index_ms: None,
    simulated_fcp_ms: report.simulated.as_ref().and_then(|s| s.fcp_ms),
    simulated_lcp_ms: report.simulated.as_ref().and_then(|s| s.lcp_ms),
    simulated_tbt_ms: report.simulated.as_ref().and_then(|s| s.tbt_ms),
    simulated_tti_ms: None,
    long_tasks_count,
    main_thread_ms,
    bootup_scripts,
  }
}

fn insight_metric(insight: &Insight, name: &str) -> Option<f64> {
  insight
    .metrics
    .iter()
    .find_map(|(key, value)| (key == name && value.is_finite() && *value > 0.0).then_some(*value))
}

fn whole_bytes(value: f64) -> Option<u64> {
  if !value.is_finite() || value <= 0.0 {
    return None;
  }
  #[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is checked finite, positive, and clamped to MAX_SAFE_BYTES"
  )]
  let bytes = value.round().min(MAX_SAFE_BYTES) as u64;
  (bytes > 0).then_some(bytes)
}

/// Failing insights first; passing ones are noise on a run page.
fn insights(report: &ferridriver_perf::Report, secrets: &Secrets) -> Vec<InsightSummary> {
  let mut found: Vec<InsightSummary> = report
    .insights
    .iter()
    .filter(|insight| insight.severity != Severity::Pass)
    .map(|insight| {
      let first_paint_savings_ms = insight_metric(insight, "estimatedSavingsFcpMs");
      let largest_paint_savings_ms = insight_metric(insight, "estimatedSavingsLcpMs");
      let wasted_ms = insight_metric(insight, "wastedMs");
      let items_wasted_ms = {
        let sum: f64 = insight
          .items
          .iter()
          .filter_map(|item| item.wasted_ms.filter(|v| v.is_finite() && *v > 0.0))
          .sum();
        (sum > 0.0).then_some(sum)
      };
      let estimated_savings_ms = [first_paint_savings_ms, largest_paint_savings_ms, wasted_ms]
        .into_iter()
        .flatten()
        .reduce(f64::max)
        .or(items_wasted_ms);
      let estimated_savings_bytes = ["wastedBytes", "estimatedWastedBytes", "uncompressedResponseBytes"]
        .into_iter()
        .find_map(|key| insight_metric(insight, key))
        .and_then(whole_bytes);
      InsightSummary {
        key: insight.key.clone(),
        title: secrets.redact(&insight.title),
        severity: match insight.severity {
          Severity::Fail => "fail",
          Severity::Informative => "informative",
          Severity::Pass => "pass",
        }
        .to_owned(),
        description: secrets.redact(&insight.description),
        estimated_savings_ms,
        estimated_savings_fcp_ms: first_paint_savings_ms,
        estimated_savings_lcp_ms: largest_paint_savings_ms,
        estimated_savings_bytes,
      }
    })
    .collect();
  found.sort_by_key(|insight| insight.severity != "fail");
  found
}

fn over_budget(config: &PerformanceConfig, vitals: &WebVitals) -> Option<String> {
  let broken: Vec<String> = config
    .budgets
    .iter()
    .filter_map(|budget| match vitals.get(budget.metric) {
      // A budgeted paint that never happened is the worst result, not a pass.
      None => Some(format!("{} was never reported", budget.metric)),
      Some(value) => (value > budget.max).then(|| {
        format!(
          "{} {} over its budget of {}",
          budget.metric,
          show(budget.metric, value),
          show(budget.metric, budget.max)
        )
      }),
    })
    .collect();
  (!broken.is_empty()).then(|| broken.join("; "))
}

fn show(metric: Metric, value: f64) -> String {
  match metric {
    Metric::Cls => format!("{value:.3}"),
    Metric::Requests => format!("{value:.0}"),
    Metric::TransferBytes => format!("{:.0} KB", value / 1024.0),
    Metric::Lcp | Metric::Fcp | Metric::Ttfb | Metric::Load => format!("{value:.0} ms"),
  }
}

/// Gzipped, the way `DevTools` saves and opens traces.
fn save_trace(dir: &std::path::Path, events: &[serde_json::Value]) -> Option<LocalFile> {
  #[derive(serde::Serialize)]
  struct TraceFile<'a> {
    #[serde(rename = "traceEvents")]
    trace_events: &'a [serde_json::Value],
  }
  let path = dir.join("trace.json.gz");
  let file = std::fs::File::create(&path).ok()?;
  let mut encoder = flate2::write::GzEncoder::new(std::io::BufWriter::new(file), flate2::Compression::fast());
  serde_json::to_writer(&mut encoder, &TraceFile { trace_events: events }).ok()?;
  encoder.flush().ok()?;
  encoder.finish().ok()?;
  Some(LocalFile {
    name: "trace.json.gz".to_owned(),
    path,
    content_type: "application/gzip",
    kind: ArtifactKind::PerfTrace,
    owner: None,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::protocol::EnvVar;
  use ferricheck_core::{Budget, Device};
  use serde_json::json;

  fn sample_trace_events(extra_scripts: u32) -> Vec<serde_json::Value> {
    let mut events = vec![
      json!({"name":"thread_name","ph":"M","ts":0,"pid":1,"tid":1,"args":{"name":"CrRendererMain"}}),
      json!({"name":"TracingStartedInBrowser","ph":"I","ts":1000,"pid":1,"tid":1,
             "args":{"data":{"frames":[{"frame":"F1","url":"about:blank","isInPrimaryMainFrame":true,"isOutermostMainFrame":true}]}}}),
      json!({"name":"navigationStart","ph":"I","ts":2000,"pid":1,"tid":1,
             "args":{"frame":"F1","data":{"navigationId":"N1","documentLoaderURL":"https://site.example/","frame":"F1"}}}),
      json!({"name":"ResourceSendRequest","ph":"I","ts":3000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"1","url":"https://site.example/","requestMethod":"GET","priority":"VeryHigh",
                             "frame":"F1","renderBlocking":"blocking","resourceType":"Document"}}}),
      json!({"name":"ResourceReceiveResponse","ph":"I","ts":13_000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"1","statusCode":200,"mimeType":"text/html","protocol":"h2","encodedDataLength":2000,
                             "timing":{"requestTime":0.003,"sendStart":0.0,"sendEnd":1.0,"receiveHeadersStart":41.0,"receiveHeadersEnd":45.0}}}}),
      json!({"name":"ResourceFinish","ph":"I","ts":60_000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"1","finishTime":0.060,"encodedDataLength":2000,"decodedBodyLength":2000,"didFail":false}}}),
      json!({"name":"ResourceSendRequest","ph":"I","ts":20_000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"2","url":"https://site.example/app.js?token=s3cr3t-api-key","requestMethod":"GET","priority":"High",
                             "frame":"F1","renderBlocking":"blocking","resourceType":"Script",
                             "initiator":{"type":"parser","url":"https://site.example/"}}}}),
      json!({"name":"ResourceReceiveResponse","ph":"I","ts":40_000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"2","statusCode":200,"mimeType":"text/javascript","protocol":"h2","encodedDataLength":120_000,
                             "timing":{"requestTime":0.020,"sendStart":0.0,"sendEnd":1.0,"receiveHeadersStart":20.0,"receiveHeadersEnd":25.0}}}}),
      json!({"name":"ResourceFinish","ph":"I","ts":90_000,"pid":1,"tid":1,
             "args":{"data":{"requestId":"2","finishTime":0.090,"encodedDataLength":120_000,"decodedBodyLength":120_000,"didFail":false}}}),
      json!({"name":"firstContentfulPaint","ph":"I","ts":102_000,"pid":1,"tid":1,"args":{"frame":"F1","data":{"frame":"F1"}}}),
      json!({"name":"largestContentfulPaint::Candidate","ph":"I","ts":202_000,"pid":1,"tid":1,
             "args":{"frame":"F1","data":{"frame":"F1","type":"text","size":5000}}}),
      json!({"name":"RunTask","ph":"X","ts":110_000,"dur":120_000,"pid":1,"tid":1,"args":{}}),
      json!({"name":"v8.compile","ph":"X","ts":111_000,"dur":20_000,"pid":1,"tid":1,
             "args":{"data":{"url":"https://site.example/app.js?token=s3cr3t-api-key"}}}),
      json!({"name":"EvaluateScript","ph":"X","ts":131_000,"dur":90_000,"pid":1,"tid":1,
             "args":{"data":{"url":"https://site.example/app.js?token=s3cr3t-api-key"}}}),
    ];
    for idx in 0..extra_scripts {
      let ts = 240_000_i64 + i64::from(idx) * 20_000;
      let url = format!("https://site.example/chunk-{idx}.js");
      events.push(json!({"name":"RunTask","ph":"X","ts":ts,"dur":10_000,"pid":1,"tid":1,"args":{}}));
      events.push(
        json!({"name":"EvaluateScript","ph":"X","ts":ts + 1000,"dur":8000,"pid":1,"tid":1,
                         "args":{"data":{"url":url}}}),
      );
    }
    events.push(json!({"name":"MarkLoad","ph":"I","ts":600_000,"pid":1,"tid":1,"args":{"data":{"frame":"F1"}}}));
    events
  }

  #[test]
  fn budgets_name_what_broke() {
    let config = PerformanceConfig {
      url: "https://example.com".into(),
      device: Device::Desktop,
      capture: ferricheck_core::capture::CapturePolicy::default(),
      budgets: vec![
        Budget {
          metric: Metric::Lcp,
          max: 2500.0,
        },
        Budget {
          metric: Metric::Cls,
          max: 0.1,
        },
      ],
    };
    let mut vitals = WebVitals {
      lcp_ms: Some(3120.0),
      cls: Some(0.02),
      ..WebVitals::default()
    };
    assert_eq!(
      over_budget(&config, &vitals).unwrap(),
      "LCP 3120 ms over its budget of 2500 ms"
    );
    vitals.lcp_ms = Some(1800.0);
    assert!(over_budget(&config, &vitals).is_none());
    vitals.lcp_ms = None;
    assert_eq!(over_budget(&config, &vitals).unwrap(), "LCP was never reported");
  }

  #[test]
  fn desktop_and_mobile_presets_populate_vitals_and_redact_bootup_urls() {
    let events = sample_trace_events(12);
    let secrets = Secrets::new(vec![EnvVar {
      name: "API_KEY".into(),
      value: "s3cr3t-api-key".into(),
      secret: true,
    }]);

    let desktop_report = analyze(&events, Device::Desktop, None);
    let mobile_report = analyze(&events, Device::Mobile, None);
    assert_eq!(
      desktop_report.score.as_ref().map(|s| s.preset),
      Some(ScoringPreset::Desktop)
    );
    assert_eq!(
      mobile_report.score.as_ref().map(|s| s.preset),
      Some(ScoringPreset::Mobile)
    );
    assert_eq!(
      desktop_report.simulated.as_ref().map(|s| s.preset.as_str()),
      Some("desktop-dense-4g")
    );
    assert_eq!(
      mobile_report.simulated.as_ref().map(|s| s.preset.as_str()),
      Some("mobile-slow-4g")
    );

    let desktop_vitals = vitals(&desktop_report, "https://site.example/", &secrets);
    let mobile_vitals = vitals(&mobile_report, "https://site.example/", &secrets);

    assert!(desktop_vitals.score.is_some());
    assert!(desktop_vitals.observed_score.is_some());
    assert!(mobile_vitals.score.is_some());
    // Mobile Slow 4G Lantern projects slower FCP/LCP than Desktop Dense 4G.
    assert!(mobile_vitals.simulated_lcp_ms.unwrap() > desktop_vitals.simulated_lcp_ms.unwrap());
    assert!(desktop_vitals.simulated_fcp_ms.is_some());
    assert!(desktop_vitals.simulated_tbt_ms.is_some());
    assert_eq!(desktop_vitals.tbt_ms, Some(70.0));
    assert!(desktop_vitals.tti_ms.is_some());
    assert_eq!(desktop_vitals.long_tasks_count, Some(1));
    assert!(desktop_vitals.main_thread_ms.is_some_and(|ms| ms >= 120.0));

    // Bootup scripts are bounded to top 10 and secret query tokens are redacted.
    assert_eq!(desktop_vitals.bootup_scripts.len(), MAX_BOOTUP_SCRIPTS);
    let top = &desktop_vitals.bootup_scripts[0];
    assert!(!top.url.contains("s3cr3t-api-key"), "secret leaked in {}", top.url);
    assert!(top.url.contains("<secret>API_KEY</secret>"), "got {}", top.url);
    assert!((top.scripting_ms - 90.0).abs() < 1e-6);
    assert!((top.script_parse_compile_ms - 20.0).abs() < 1e-6);
    assert!((top.total_ms - 110.0).abs() < 1e-6);
  }

  #[test]
  fn insights_surface_unused_code_and_keep_failures_first() {
    let events = sample_trace_events(0);
    let secrets = Secrets::new(vec![EnvVar {
      name: "API_KEY".into(),
      value: "s3cr3t-api-key".into(),
      secret: true,
    }]);
    let coverage = CoverageData {
      js: vec![CoverageEntrySummary::new(
        "https://site.example/app.js?token=s3cr3t-api-key",
        120_000,
        20_000,
      )],
      css: vec![CoverageEntrySummary::new(
        "https://site.example/main.css",
        30_000,
        5_000,
      )],
    };
    let options = AnalyzeOptions {
      preset: ScoringPreset::Desktop,
      throttling: ScoringThrottling::Simulated,
      coverage: Some(&coverage),
    };
    let report = ferridriver_perf::analyze_values_with_options(&events, &options);
    let found = insights(&report, &secrets);
    let unused_js = found
      .iter()
      .find(|i| i.key == "UnusedJavaScript" && i.severity == "fail")
      .unwrap();
    assert_eq!(unused_js.estimated_savings_bytes, Some(100_000));
    assert!(unused_js.estimated_savings_ms.is_some_and(|ms| ms > 0.0));
    let unused_css = found
      .iter()
      .find(|i| i.key == "UnusedCSS" && i.severity == "fail")
      .unwrap();
    assert_eq!(unused_css.estimated_savings_bytes, Some(25_000));
    assert!(unused_css.estimated_savings_ms.is_some_and(|ms| ms > 0.0));
    let render_blocking = found
      .iter()
      .find(|i| i.key == "RenderBlocking" && i.severity == "fail")
      .unwrap();
    assert!(render_blocking.estimated_savings_ms.is_some_and(|ms| ms > 0.0));
    // Every surfaced insight must have redacted descriptions and fail-before-informative ordering.
    assert!(found.iter().all(|i| !i.description.contains("s3cr3t-api-key")));
    let first_non_fail = found.iter().position(|i| i.severity != "fail");
    if let Some(idx) = first_non_fail {
      assert!(found[idx..].iter().all(|i| i.severity != "fail"));
    }
  }

  #[test]
  fn script_includes_raf_settle_cdp_coverage_and_selector_stats_category() {
    assert!(SCRIPT.contains("requestAnimationFrame(() => requestAnimationFrame("));
    assert!(SCRIPT.contains("disabled-by-default-blink.debug"));
    assert!(SCRIPT.contains("Profiler.enable"));
    assert!(SCRIPT.contains("Profiler.startPreciseCoverage"));
    assert!(SCRIPT.contains("Profiler.takePreciseCoverage"));
    assert!(SCRIPT.contains("CSS.enable"));
    assert!(SCRIPT.contains("CSS.startRuleUsageTracking"));
    assert!(SCRIPT.contains("CSS.stopRuleUsageTracking"));
    assert!(SCRIPT.contains("CSS.styleSheetAdded"));
  }

  #[test]
  fn cdp_coverage_wiring_populates_unused_js_css_insights_and_handles_nested_ranges() {
    let raw_output = json!({
      "status": "ok",
      "value": {
        "status": 200,
        "url": "https://site.example/",
        "events": sample_trace_events(0),
        "coverage": {
          "js": [
            {
              "scriptId": "1",
              "url": "https://site.example/app.js?token=s3cr3t-api-key",
              "functions": [
                {
                  "functionName": "",
                  "ranges": [{ "startOffset": 0, "endOffset": 120_000, "count": 1 }]
                },
                {
                  "functionName": "unusedBlock",
                  "ranges": [
                    { "startOffset": 20_000, "endOffset": 120_000, "count": 0 },
                    { "startOffset": 30_000, "endOffset": 40_000, "count": 2 }
                  ]
                }
              ]
            },
            {
              "scriptId": "2",
              "url": "",
              "functions": [{ "ranges": [{ "startOffset": 0, "endOffset": 50_000, "count": 0 }] }]
            }
          ],
          "styleSheets": {
            "ss-1": { "url": "https://site.example/main.css?token=s3cr3t-api-key", "length": 30_000 },
            "ss-unused": { "url": "https://site.example/unused.css", "length": 10_000 }
          },
          "css": [
            { "styleSheetId": "ss-1", "startOffset": 0, "endOffset": 5_000, "used": true },
            { "styleSheetId": "ss-1", "startOffset": 5_000, "endOffset": 30_000, "used": false }
          ]
        }
      }
    })
    .to_string();

    let parsed: RunOutput = serde_json::from_str(&raw_output).unwrap();
    let loaded = parsed.value.unwrap();
    let coverage = loaded.coverage.as_ref().and_then(build_coverage_data).unwrap();
    // Anonymous script dropped; nested closure [30_000, 40_000) reclaims 10_000 bytes -> 30_000 used, 90_000 unused.
    assert_eq!(coverage.js.len(), 1);
    assert_eq!(coverage.js[0].total_bytes, 120_000);
    assert_eq!(coverage.js[0].used_bytes, 30_000);
    assert_eq!(coverage.js[0].unused_bytes, 90_000);
    // Both stylesheets captured: ss-1 has 25_000 unused; ss-unused with 0 ruleUsage has 10_000 unused.
    assert_eq!(coverage.css.len(), 2);
    let main_css = coverage.css.iter().find(|c| c.url.contains("main.css")).unwrap();
    assert_eq!(
      (main_css.total_bytes, main_css.used_bytes, main_css.unused_bytes),
      (30_000, 5_000, 25_000)
    );
    let unused_sheet = coverage.css.iter().find(|c| c.url.contains("unused.css")).unwrap();
    assert_eq!(
      (
        unused_sheet.total_bytes,
        unused_sheet.used_bytes,
        unused_sheet.unused_bytes
      ),
      (10_000, 0, 10_000)
    );

    let secrets = Secrets::new(vec![EnvVar {
      name: "API_KEY".into(),
      value: "s3cr3t-api-key".into(),
      secret: true,
    }]);
    let report = analyze(&loaded.events, Device::Desktop, Some(&coverage));
    let found = insights(&report, &secrets);
    let unused_js = found
      .iter()
      .find(|i| i.key == "UnusedJavaScript" && i.severity == "fail")
      .unwrap();
    assert_eq!(unused_js.estimated_savings_bytes, Some(90_000));
    assert!(unused_js.estimated_savings_ms.is_some_and(|ms| ms > 0.0));
    let unused_css = found
      .iter()
      .find(|i| i.key == "UnusedCSS" && i.severity == "fail")
      .unwrap();
    assert_eq!(unused_css.estimated_savings_bytes, Some(35_000));
    assert!(
      found
        .iter()
        .all(|i| !i.title.contains("s3cr3t-api-key") && !i.description.contains("s3cr3t-api-key"))
    );

    // Null / empty coverage gracefully produces None and still analyzes cleanly.
    assert!(build_coverage_data(&RawCoverage::default()).is_none());
  }

  #[test]
  fn slow_css_selector_trace_events_are_measured_and_insights_redact_secrets() {
    let mut events = sample_trace_events(0);
    events.push(json!({
      "name": "SelectorStats",
      "ph": "I",
      "ts": 150_000,
      "pid": 1,
      "tid": 1,
      "args": {
        "selector_stats": {
          "selector_timings": [
            { "selector": ".card > div * + span", "elapsed (us)": 1800, "match_attempts": 1200, "match_count": 40 }
          ]
        }
      }
    }));
    let report = analyze(&events, Device::Desktop, None);
    let slow = report.insight("SlowCSSSelector").unwrap();
    assert_eq!(slow.items.len(), 1);
    assert!(slow.checks[0].detail.contains("1 selectors over"));

    // Verify `insights()` surfaces quantified savings for RenderBlocking / DocumentLatency and redacts secrets.
    let secrets = Secrets::new(vec![EnvVar {
      name: "API_KEY".into(),
      value: "s3cr3t-api-key".into(),
      secret: true,
    }]);
    let mut synthetic = report.clone();
    synthetic.insights.push(Insight {
      key: "SyntheticSavings".into(),
      title: "Leak https://site.example/?k=s3cr3t-api-key".into(),
      description: "Token s3cr3t-api-key in description".into(),
      severity: Severity::Fail,
      checks: Vec::new(),
      metrics: vec![
        ("estimatedSavingsFcpMs".into(), 120.0),
        ("estimatedSavingsLcpMs".into(), 340.0),
        ("estimatedWastedBytes".into(), 48_000.0),
      ],
      items: Vec::new(),
    });
    let found = insights(&synthetic, &secrets);
    let synth = found.iter().find(|i| i.key == "SyntheticSavings").unwrap();
    assert_eq!(synth.estimated_savings_fcp_ms, Some(120.0));
    assert_eq!(synth.estimated_savings_lcp_ms, Some(340.0));
    assert_eq!(synth.estimated_savings_ms, Some(340.0));
    assert_eq!(synth.estimated_savings_bytes, Some(48_000));
    assert!(!synth.title.contains("s3cr3t-api-key"));
    assert!(synth.title.contains("<secret>API_KEY</secret>"));
    assert!(!synth.description.contains("s3cr3t-api-key"));
    assert!(synth.description.contains("<secret>API_KEY</secret>"));
  }
}
