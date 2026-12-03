//! Performance checks: load a page in Chromium under a `DevTools` performance
//! trace, measure it with `ferridriver-perf` (a port of `DevTools`' own trace
//! engine), and judge the result against budgets. The trace is kept, so the
//! run can be opened in the Chrome `DevTools` Performance panel.

use std::io::Write as _;
use std::time::{Duration, Instant};

use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::detail::{NETWORK_LOG, NetworkEntry, NetworkLog, RequestPhases};
use ferricheck_core::protocol::{ArtifactKind, BootupScriptSummary, InsightSummary, RunDetail, WebVitals};
use ferricheck_core::{Device, Metric, PerformanceConfig};
use ferridriver_perf::insights::Severity;
use ferridriver_perf::{AnalyzeOptions, ScoringPreset, ScoringThrottling};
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

const SCRIPT: &str = r"
const [url, device, timeout, proxy] = args;
const mobile = device === 'mobile';
const browser = await chromium().launch({ headless: true });
const context = await browser.newContext({
  ...(mobile
    ? { viewport: { width: 412, height: 823 }, deviceScaleFactor: 1.75, isMobile: true, hasTouch: true,
        userAgent: 'Mozilla/5.0 (Linux; Android 11; moto g power (2022)) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36' }
    : { viewport: { width: 1350, height: 940 } }),
  ...(proxy ? { proxy: JSON.parse(proxy) } : {}),
});
const page = await context.newPage();
await page.startTracing();
const response = await page.goto(url, { waitUntil: 'load', timeout: Number(timeout) });
// LCP and layout shifts keep arriving after load; give the page a moment
// to settle without waiting on endless polling.
await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});
const events = await page.stopTracing();
await browser.close();
return { status: response ? response.status() : 0, url: page.url(), events };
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

  let report = analyze(&loaded.events, config.device);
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

fn analyze(events: &[serde_json::Value], device: Device) -> ferridriver_perf::Report {
  let options = AnalyzeOptions {
    preset: scoring_preset(device),
    throttling: ScoringThrottling::Simulated,
    coverage: None,
  };
  ferridriver_perf::analyze_values_with_options(events, &options)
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

/// Failing insights first; passing ones are noise on a run page.
fn insights(report: &ferridriver_perf::Report, secrets: &Secrets) -> Vec<InsightSummary> {
  let mut found: Vec<InsightSummary> = report
    .insights
    .iter()
    .filter(|insight| insight.severity != Severity::Pass)
    .map(|insight| InsightSummary {
      key: insight.key.clone(),
      title: secrets.redact(&insight.title),
      severity: match insight.severity {
        Severity::Fail => "fail",
        Severity::Informative => "informative",
        Severity::Pass => "pass",
      }
      .to_owned(),
      description: secrets.redact(&insight.description),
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
  use ferridriver_perf::{CoverageData, CoverageEntrySummary};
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

    let desktop_report = analyze(&events, Device::Desktop);
    let mobile_report = analyze(&events, Device::Mobile);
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
    assert!(
      found
        .iter()
        .any(|i| i.key == "UnusedJavaScript" && i.severity == "fail")
    );
    assert!(found.iter().any(|i| i.key == "UnusedCSS" && i.severity == "fail"));
    // Every surfaced insight must have redacted descriptions and fail-before-informative ordering.
    assert!(found.iter().all(|i| !i.description.contains("s3cr3t-api-key")));
    let first_non_fail = found.iter().position(|i| i.severity != "fail");
    if let Some(idx) = first_non_fail {
      assert!(found[idx..].iter().all(|i| i.severity != "fail"));
    }
  }
}
