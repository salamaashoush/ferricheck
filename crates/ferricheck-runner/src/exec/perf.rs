//! Performance checks: load a page in Chromium under a `DevTools` performance
//! trace, measure it with `ferridriver-perf` (a port of `DevTools`' own trace
//! engine), and judge the result against budgets. The trace is kept, so the
//! run can be opened in the Chrome `DevTools` Performance panel.

use std::io::Write as _;
use std::time::{Duration, Instant};

use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::detail::{NETWORK_LOG, NetworkEntry, NetworkLog, RequestPhases};
use ferricheck_core::protocol::{ArtifactKind, InsightSummary, RunDetail, WebVitals};
use ferricheck_core::{Metric, PerformanceConfig};
use ferridriver_perf::insights::Severity;
use serde::Deserialize;
use uuid::Uuid;

use crate::exec::browser::{allowed_target, command, first_lines, job_dir, run_child};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// A trace of a heavy page runs to tens of megabytes of JSON.
const MAX_TRACE: usize = 512 * 1024 * 1024;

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

  let report = ferridriver_perf::analyze_values(&loaded.events);
  let vitals = vitals(&report, &loaded.url);
  let insights = insights(&report);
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
  let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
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

// Clamped to u32's range before the cast, so nothing truncates or wraps.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_ms(value: f64) -> u32 {
  value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn vitals(report: &ferridriver_perf::Report, url: &str) -> WebVitals {
  let metrics = &report.metrics;
  // The trace may spell the document's URL differently from the address
  // bar (a trailing slash, a fragment), so compare them normalised.
  let key = |address: &str| {
    address
      .split('#')
      .next()
      .unwrap_or(address)
      .trim_end_matches('/')
      .to_owned()
  };
  let document = report.requests.iter().find(|request| key(&request.url) == key(url));
  WebVitals {
    lcp_ms: metrics.largest_contentful_paint,
    fcp_ms: metrics.first_contentful_paint,
    cls: Some(metrics.cumulative_layout_shift),
    ttfb_ms: document.map(|request| request.server_response_ms),
    load_ms: metrics.load,
    requests: u32::try_from(metrics.total_requests).unwrap_or(u32::MAX),
    transfer_bytes: u32::try_from(metrics.total_transfer_bytes.max(0)).unwrap_or(u32::MAX),
  }
}

/// Failing insights first; passing ones are noise on a run page.
fn insights(report: &ferridriver_perf::Report) -> Vec<InsightSummary> {
  let mut found: Vec<InsightSummary> = report
    .insights
    .iter()
    .filter(|insight| insight.severity != Severity::Pass)
    .map(|insight| InsightSummary {
      key: insight.key.clone(),
      title: insight.title.clone(),
      severity: match insight.severity {
        Severity::Fail => "fail",
        Severity::Informative => "informative",
        Severity::Pass => "pass",
      }
      .to_owned(),
      description: insight.description.clone(),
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
  let path = dir.join("trace.json.gz");
  let file = std::fs::File::create(&path).ok()?;
  let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
  serde_json::to_writer(&mut encoder, &serde_json::json!({ "traceEvents": events })).ok()?;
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
  use ferricheck_core::{Budget, Device};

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
}
