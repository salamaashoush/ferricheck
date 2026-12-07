//! Accessibility checks: `ferridriver run` loads the page in Chromium, runs
//! axe-core inside it (`page.checkAccessibility()`) and, when asked,
//! Lighthouse's page-quality audits (`page.checkPageQuality()`), and prints
//! what they found as JSON; the check's limits are judged here.
//!
//! axe-core is not part of ferridriver's binary but a download beside the
//! browsers (`ferridriver install axe`). A runner without it cannot judge
//! the page at all, so that is a platform error, retried elsewhere, never a
//! failure of the check.

use std::path::Path;
use std::time::{Duration, Instant};

use ferricheck_core::accessibility::{
  AccessibilityAudit, AccessibilityConfig, AccessibilityNode, AccessibilityReview, AccessibilityViolation, Impact,
  ImpactCounts, MAX_ITEMS_PER_AUDIT, MAX_NODES_PER_RULE, MAX_RULES, MAX_SNIPPET_CHARS, MAX_SUMMARY_CHARS,
  PageQualityAudit, PageQualityItem, PageQualityResult, QualityCategory, sort_violations,
};
use ferricheck_core::capture::{CaptureDirective, Keep};
use ferricheck_core::protocol::{ArtifactKind, RunDetail};
use ferricheck_core::text::clip;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::exec::browser::{allowed_target, command, first_lines, job_dir, run_child};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// axe-core's full verdicts, passes included, for a large page.
const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// Tags kept per violation; axe-core lists a dozen standards per rule.
const MAX_TAGS: usize = 12;
/// How ferridriver says the engine is missing (`accessibility.rs`,
/// `load_axe_source`).
const AXE_MISSING: &str = "axe-core is not installed";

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
const browser = await chromium().launch({ headless: true });
const context = await browser.newContext(use);
if (options.trace) await context.tracing.start({ screenshots: true, snapshots: true });
const page = await context.newPage();
let response;
try {
  response = await page.goto(url, { waitUntil: 'load', timeout: options.timeout });
} catch (error) {
  await browser.close();
  return { loadError: String(error && error.message ? error.message : error) };
}
// Content rendered after load is part of what people use.
await page.waitForLoadState('networkidle', { timeout: 5000 }).catch(() => {});
const a11yOptions = { tags: options.tags };
if (options.include && options.include.length) a11yOptions.include = options.include;
if (options.exclude && options.exclude.length) a11yOptions.exclude = options.exclude;
if (options.disableRules && options.disableRules.length) a11yOptions.disableRules = options.disableRules;
const accessibility = await page.checkAccessibility(a11yOptions);
const quality = options.quality ? await page.checkPageQuality() : null;
const landed = page.url();
await page.screenshot({ path: 'screenshot.jpeg', type: 'jpeg', quality: 70 }).catch(() => {});
if (options.trace) await context.tracing.stop({ path: 'trace.zip' });
await browser.close();
return { status: response ? response.status() : 0, url: landed, accessibility, quality };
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
#[serde(rename_all = "camelCase")]
struct Loaded {
  #[serde(default)]
  load_error: Option<String>,
  #[serde(default)]
  status: u16,
  #[serde(default)]
  url: String,
  #[serde(default)]
  accessibility: Option<RawReport>,
  #[serde(default)]
  quality: Option<RawQuality>,
}

/// `AccessibilityReport` in ferridriver's `index.d.ts`.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawReport {
  #[serde(default)]
  violations: Vec<RawRule>,
  #[serde(default)]
  incomplete: Vec<RawRule>,
  #[serde(default)]
  engine: String,
  #[serde(default)]
  lighthouse_score: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRule {
  id: String,
  #[serde(default)]
  impact: Option<String>,
  #[serde(default)]
  help: String,
  #[serde(default)]
  help_url: String,
  #[serde(default)]
  tags: Vec<String>,
  #[serde(default)]
  nodes: Vec<RawNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawNode {
  #[serde(default)]
  target: Vec<String>,
  #[serde(default)]
  html: String,
  #[serde(default)]
  failure_summary: String,
}

/// `PageQualityReport` in ferridriver's `index.d.ts`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQuality {
  #[serde(default)]
  audits: Vec<RawAudit>,
  #[serde(default)]
  scores: Option<RawQualityScores>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityScores {
  #[serde(default)]
  seo: Option<u8>,
  #[serde(default)]
  best_practices: Option<u8>,
  #[serde(default)]
  security: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAudit {
  id: String,
  category: String,
  #[serde(default)]
  title: String,
  passed: bool,
  #[serde(default)]
  explanation: Option<String>,
  #[serde(default)]
  items: Vec<RawItem>,
  #[serde(default)]
  score_display_mode: Option<String>,
  #[serde(default)]
  help_url: Option<String>,
}

#[derive(Deserialize)]
struct RawItem {
  #[serde(default)]
  selector: String,
  #[serde(default)]
  snippet: String,
  #[serde(default)]
  detail: String,
}

pub async fn run(
  config: &AccessibilityConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  job: Uuid,
  capture: CaptureDirective,
) -> Outcome {
  let started = Instant::now();
  // Only variables reach here: the control plane refuses secrets in a page
  // audit's URL.
  let url = secrets.render(&config.url);
  if let Err(error) = allowed_target(&url, ctx).await {
    return Outcome::failed(0, secrets.redact(&error), RunDetail::default());
  }
  let dir = job_dir(ctx, job);
  let files = match async {
    let files = JobFiles::new(&ctx.work_dir, job, &dir).await?;
    tokio::fs::write(dir.join("accessibility.js"), SCRIPT).await?;
    Ok::<_, std::io::Error>(files)
  }
  .await
  {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(0, format!("Could not prepare the run: {error}")),
  };
  let options = script_options(config, timeout, ctx.egress.as_ref(), capture).to_string();
  let mut child = command(ctx, &dir, secrets);
  child.args([
    "run",
    "--no-inherit",
    "--json",
    "accessibility.js",
    "--",
    &url,
    &options,
  ]);
  let finished = match run_child(child, timeout + Duration::from_secs(30), MAX_OUTPUT).await {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), secrets.redact(&error)),
  };
  let duration = elapsed_ms(started);
  let loaded = match read_output(&finished.stdout, &finished.stderr) {
    Ok(loaded) => loaded,
    Err(unjudged) => return unjudged.outcome(duration, secrets),
  };
  if let Some(error) = loaded.load_error {
    return Outcome::failed(
      duration,
      secrets.redact(&format!("Could not load the page: {error}")),
      RunDetail::default(),
    );
  }
  let audit = audit(
    config,
    loaded.accessibility.unwrap_or_default(),
    loaded.quality,
    &loaded.url,
    secrets,
  );
  let judged = if loaded.status >= 400 {
    Some(format!("The page answered {}", loaded.status))
  } else {
    config.judge(&audit)
  };
  let detail = RunDetail {
    accessibility: Some(audit),
    ..RunDetail::default()
  };
  let mut outcome = match judged {
    Some(error) => Outcome::failed(duration, error, detail),
    None => Outcome::passed(duration, detail),
  };
  outcome.files = evidence(&files, &dir, capture, outcome.status.is_failure()).await;
  outcome
}

fn script_options(
  config: &AccessibilityConfig,
  timeout: Duration,
  egress: Option<&crate::egress::Settings>,
  capture: CaptureDirective,
) -> serde_json::Value {
  json!({
    "device": config.device,
    "viewport": config.viewport,
    "tags": config.tags,
    "include": config.include,
    "exclude": config.exclude,
    "disableRules": config.disable_rules,
    "quality": config.page_quality.is_some(),
    "trace": capture.trace != Keep::Never,
    "timeout": u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
    "proxy": egress.map(crate::egress::Settings::context_proxy),
  })
}

/// Why a run has nothing to judge.
#[derive(Debug)]
enum Unjudged {
  /// The runner could not audit: ferridriver crashed, axe-core is missing.
  Platform(String),
  /// The page broke the audit.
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

/// What ferridriver printed, or why there is nothing to judge.
fn read_output(stdout: &str, stderr: &str) -> Result<Loaded, Unjudged> {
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
      if message.contains(AXE_MISSING) {
        return Err(Unjudged::Platform(format!(
          "this runner cannot audit accessibility until ferridriver install axe runs on it: {message}"
        )));
      }
      Err(Unjudged::Failed(format!(
        "the accessibility audit did not run: {message}"
      )))
    },
    Err(_) => Err(Unjudged::Platform(format!(
      "ferridriver run failed:\n{}",
      first_lines(stderr, 20)
    ))),
  }
}

fn audit(
  config: &AccessibilityConfig,
  report: RawReport,
  quality: Option<RawQuality>,
  url: &str,
  secrets: &Secrets,
) -> AccessibilityAudit {
  let ignored = |id: &str| config.ignore_rules.iter().any(|rule| rule == id);
  let mut skipped = Vec::new();
  let mut violations: Vec<AccessibilityViolation> = Vec::new();
  for rule in report.violations {
    if ignored(&rule.id) {
      skipped.push(rule.id);
    } else if violations.len() < MAX_RULES {
      violations.push(violation(rule, secrets));
    }
  }
  sort_violations(&mut violations);
  let needs_review = report
    .incomplete
    .into_iter()
    .filter(|rule| !ignored(&rule.id))
    .take(MAX_RULES)
    .map(|rule| AccessibilityReview {
      impact: rule.impact.as_deref().and_then(Impact::parse),
      node_count: count(rule.nodes.len()),
      id: rule.id,
      help: secrets.redact(&rule.help),
      help_url: secrets.redact(&rule.help_url),
    })
    .collect();
  AccessibilityAudit {
    engine: report.engine,
    url: secrets.redact(url),
    tags: config.tags.clone(),
    counts: ImpactCounts::of(&violations),
    violations,
    ignored: skipped,
    needs_review,
    page_quality: quality.map(|quality| {
      let audits: Vec<PageQualityAudit> = quality
        .audits
        .into_iter()
        .map(|entry| page_audit(entry, secrets))
        .collect();
      match quality.scores {
        Some(scores) => PageQualityResult::with_scores(audits, scores.seo, scores.best_practices, scores.security),
        None => PageQualityResult::scored(audits),
      }
    }),
    lighthouse_score: report.lighthouse_score,
  }
}

fn count(len: usize) -> u32 {
  u32::try_from(len).unwrap_or(u32::MAX)
}

fn violation(rule: RawRule, secrets: &Secrets) -> AccessibilityViolation {
  AccessibilityViolation {
    impact: rule.impact.as_deref().and_then(Impact::parse),
    node_count: count(rule.nodes.len()),
    nodes: rule
      .nodes
      .into_iter()
      .take(MAX_NODES_PER_RULE)
      .map(|node| AccessibilityNode {
        target: node
          .target
          .iter()
          .map(|selector| clip(&secrets.redact_cow(selector), MAX_SNIPPET_CHARS))
          .collect(),
        html: clip(&secrets.redact_cow(&node.html), MAX_SNIPPET_CHARS),
        failure_summary: clip(&secrets.redact_cow(&node.failure_summary), MAX_SUMMARY_CHARS),
      })
      .collect(),
    tags: rule
      .tags
      .into_iter()
      .filter(|tag| !tag.starts_with("cat."))
      .take(MAX_TAGS)
      .collect(),
    id: rule.id,
    help: secrets.redact(&rule.help),
    help_url: secrets.redact(&rule.help_url),
  }
}

fn page_audit(audit: RawAudit, secrets: &Secrets) -> PageQualityAudit {
  PageQualityAudit {
    category: if audit.category.eq_ignore_ascii_case("seo") {
      QualityCategory::Seo
    } else {
      QualityCategory::BestPractices
    },
    item_count: count(audit.items.len()),
    items: audit
      .items
      .into_iter()
      .take(MAX_ITEMS_PER_AUDIT)
      .map(|item| PageQualityItem {
        selector: clip(&secrets.redact_cow(&item.selector), MAX_SNIPPET_CHARS),
        snippet: clip(&secrets.redact_cow(&item.snippet), MAX_SNIPPET_CHARS),
        detail: clip(&secrets.redact_cow(&item.detail), MAX_SNIPPET_CHARS),
      })
      .collect(),
    id: audit.id,
    title: secrets.redact(&audit.title),
    passed: audit.passed,
    explanation: audit
      .explanation
      .filter(|text| !text.is_empty())
      .map(|text| secrets.redact(&text)),
    score_display_mode: audit.score_display_mode.filter(|mode| !mode.is_empty()),
    help_url: audit
      .help_url
      .filter(|url| !url.is_empty())
      .map(|url| secrets.redact(&url)),
  }
}

/// The trace when the directive keeps it; otherwise, for a failure, the
/// screenshot, as a browser check keeps its last frame.
async fn evidence(files: &JobFiles, dir: &Path, capture: CaptureDirective, failed: bool) -> Vec<LocalFile> {
  if capture.trace.keeps(failed)
    && let Ok(trace) = files.take(&dir.join("trace.zip"), None, "trace.zip").await
  {
    return vec![LocalFile {
      name: "trace.zip".to_owned(),
      path: trace,
      content_type: "application/zip",
      kind: ArtifactKind::Trace,
      owner: None,
    }];
  }
  if failed && let Ok(screenshot) = files.take(&dir.join("screenshot.jpeg"), None, "screenshot.jpeg").await {
    return vec![LocalFile {
      name: "screenshot.jpeg".to_owned(),
      path: screenshot,
      content_type: "image/jpeg",
      kind: ArtifactKind::Screenshot,
      owner: None,
    }];
  }
  Vec::new()
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferricheck_core::{CheckConfig, ErrorCause, RunStatus};

  fn config(value: &serde_json::Value) -> AccessibilityConfig {
    let mut config: CheckConfig = serde_json::from_value(json!({ "kind": "accessibility", "config": value })).unwrap();
    config.validate().unwrap();
    let CheckConfig::Accessibility(config) = config else {
      unreachable!()
    };
    config
  }

  fn audit_plain(config: &AccessibilityConfig, loaded: Loaded) -> AccessibilityAudit {
    audit(
      config,
      loaded.accessibility.unwrap(),
      loaded.quality,
      &loaded.url,
      &Secrets::default(),
    )
  }

  fn unjudged(stdout: &str, stderr: &str) -> Outcome {
    match read_output(stdout, stderr) {
      Ok(_) => panic!("nothing to judge"),
      Err(unjudged) => unjudged.outcome(0, &Secrets::default()),
    }
  }

  #[test]
  fn a_missing_engine_is_the_runners_problem_not_the_pages() {
    let stdout = json!({
      "status": "error",
      "error": { "kind": "runtime", "name": "FerriError",
        "message": "unsupported operation: axe-core is not installed (No such file or directory (os error 2)). Run `ferridriver install axe` to fetch it into /cache/axe-core-4.12.1/axe.min.js" },
    })
    .to_string();
    let outcome = unjudged(&stdout, "");
    assert_eq!(outcome.status, RunStatus::Error);
    assert_eq!(outcome.cause, Some(ErrorCause::Platform));
    assert!(outcome.error.unwrap().contains("ferridriver install axe"));

    let outcome = unjudged("", "thread 'main' panicked");
    assert_eq!(outcome.cause, Some(ErrorCause::Platform));

    let broken = json!({ "status": "error", "error": { "message": "axe-core failed: boom" } }).to_string();
    let outcome = unjudged(&broken, "");
    assert_eq!(outcome.status, RunStatus::Failed);
  }

  #[test]
  fn keeps_the_findings_bounded_ignored_rules_apart_and_worst_first() {
    let config = config(&json!({ "url": "https://example.com/", "ignoreRules": ["region"], "pageQuality": {} }));
    let output = json!({
      "status": "ok",
      "value": {
        "status": 200,
        "url": "https://example.com/",
        "accessibility": {
          "engine": "axe-core/4.12.1",
          "violations": [
            { "id": "color-contrast", "impact": "serious", "help": "Contrast", "helpUrl": "https://dequeuniversity.com/rules/axe/4.12/color-contrast",
              "tags": ["cat.color", "wcag2aa", "wcag143"],
              "nodes": (0..30).map(|i| json!({ "target": [format!("p:nth-child({i})")], "html": "<p>".repeat(300), "failureSummary": "Fix any of the following" })).collect::<Vec<_>>() },
            { "id": "region", "impact": "moderate", "help": "Landmarks", "helpUrl": "", "tags": [], "nodes": [{ "target": ["p"], "html": "<p>" }] },
            { "id": "image-alt", "impact": "critical", "help": "Images must have alternate text", "helpUrl": "", "tags": ["wcag2a"],
              "nodes": [{ "target": ["img"], "html": "<img src=\"x.png\">", "failureSummary": "Element has no alt attribute" }] }
          ],
          "incomplete": [{ "id": "video-caption", "impact": "critical", "help": "Captions", "helpUrl": "", "nodes": [{ "target": ["video"] }] }],
          "passes": [], "inapplicable": []
        },
        "quality": { "audits": [
          { "id": "meta-description", "category": "seo", "title": "Document does not have a meta description", "passed": false, "explanation": null, "items": [] },
          { "id": "canonical", "category": "seo", "title": "Document has a valid rel=canonical", "passed": true, "items": [] },
          { "id": "doctype", "category": "best-practices", "title": "Page has the HTML doctype", "passed": true, "items": [] }
        ] }
      }
    })
    .to_string();
    let loaded = read_output(&output, "").unwrap();
    let found = audit_plain(&config, loaded);
    let ids: Vec<&str> = found.violations.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["image-alt", "color-contrast"]);
    assert_eq!(found.ignored, ["region"]);
    assert_eq!(
      (found.counts.critical, found.counts.serious, found.counts.moderate),
      (1, 1, 0)
    );
    let contrast = &found.violations[1];
    assert_eq!(contrast.node_count, 30);
    assert_eq!(contrast.nodes.len(), MAX_NODES_PER_RULE);
    assert!(contrast.nodes[0].html.chars().count() <= MAX_SNIPPET_CHARS + 1);
    assert_eq!(contrast.tags, ["wcag2aa", "wcag143"]);
    assert_eq!(found.needs_review[0].id, "video-caption");
    let quality = found.page_quality.as_ref().unwrap();
    assert_eq!((quality.seo, quality.best_practices), (Some(50), Some(100)));
    assert_eq!(
      config.judge(&found).unwrap(),
      "1 critical violation, over the limit of 0; 1 serious violation, over the limit of 0"
    );
  }

  #[test]
  fn preserves_pr31_24_audit_scores_metadata_and_lighthouse_score() {
    let config = config(&json!({
      "url": "https://example.com/",
      "include": ["#main"],
      "exclude": [".ads"],
      "disableRules": ["region"],
      "pageQuality": { "seo": 80, "bestPractices": 90 }
    }));
    // Full 24-audit Lighthouse 13.7.0 payload matching ferridriver PR #31:
    // 11 SEO (10 binary with weighted `is-crawlable` failed -> official score 69, plus 1 informative `structured-data`),
    // 8 binary Best Practices (all passed -> 100), plus 5 informative security headers (3 passed -> 60).
    let audits = vec![
      json!({ "id": "doctype", "category": "best-practices", "title": "Page has doctype", "passed": true, "scoreDisplayMode": "binary", "helpUrl": "https://developer.chrome.com/docs/lighthouse/best-practices/doctype/" }),
      json!({ "id": "charset", "category": "best-practices", "title": "Charset declared", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "viewport", "category": "best-practices", "title": "Has viewport", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "document-title", "category": "seo", "title": "Has title", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "meta-description", "category": "seo", "title": "Has description", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "canonical", "category": "seo", "title": "Valid canonical", "passed": true, "scoreDisplayMode": "not-applicable" }),
      json!({ "id": "hreflang", "category": "seo", "title": "Valid hreflang", "passed": true, "scoreDisplayMode": "not-applicable" }),
      json!({ "id": "crawlable-anchors", "category": "seo", "title": "Links crawlable", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "link-text", "category": "seo", "title": "Descriptive link text", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "image-alt", "category": "seo", "title": "Images have alt", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "image-aspect-ratio", "category": "best-practices", "title": "Aspect ratio", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "image-size-responsive", "category": "best-practices", "title": "Responsive images", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "paste-preventing-inputs", "category": "best-practices", "title": "Allows pasting", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "is-on-https", "category": "best-practices", "title": "Uses HTTPS", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "errors-in-console", "category": "best-practices", "title": "No console errors", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "structured-data", "category": "seo", "title": "Structured data", "passed": false, "scoreDisplayMode": "informative", "helpUrl": "https://developer.chrome.com/docs/lighthouse/seo/structured-data/" }),
      json!({ "id": "http-status-code", "category": "seo", "title": "HTTP 200", "passed": true, "scoreDisplayMode": "binary" }),
      json!({ "id": "is-crawlable", "category": "seo", "title": "Blocked from indexing", "passed": false, "scoreDisplayMode": "binary", "helpUrl": "https://developer.chrome.com/docs/lighthouse/seo/is-crawlable/" }),
      json!({ "id": "robots-txt", "category": "seo", "title": "Valid robots.txt", "passed": true, "scoreDisplayMode": "not-applicable" }),
      json!({ "id": "csp-xss", "category": "best-practices", "title": "CSP", "passed": true, "scoreDisplayMode": "informative" }),
      json!({ "id": "has-hsts", "category": "best-practices", "title": "HSTS", "passed": true, "scoreDisplayMode": "informative" }),
      json!({ "id": "origin-isolation", "category": "best-practices", "title": "COOP", "passed": true, "scoreDisplayMode": "informative" }),
      json!({ "id": "clickjacking-mitigation", "category": "best-practices", "title": "XFO/CSP", "passed": false, "scoreDisplayMode": "informative" }),
      json!({ "id": "trusted-types-xss", "category": "best-practices", "title": "Trusted Types", "passed": false, "scoreDisplayMode": "informative" }),
    ];
    assert_eq!(audits.len(), 24);
    let output = json!({
      "status": "ok",
      "value": {
        "status": 200,
        "url": "https://example.com/",
        "accessibility": {
          "engine": "axe-core/4.12.1",
          "lighthouseScore": 94,
          "violations": [],
          "incomplete": [],
          "passes": [],
          "inapplicable": []
        },
        "quality": {
          "audits": audits,
          "scores": { "seo": 60, "bestPractices": 100, "security": 60 },
          "summary": { "passed": 14, "failed": 1, "informative": 6, "notApplicable": 3 }
        }
      }
    })
    .to_string();

    let loaded = read_output(&output, "").unwrap();
    let found = audit_plain(&config, loaded);
    assert_eq!(found.lighthouse_score, Some(94));

    let pq = found.page_quality.as_ref().unwrap();
    assert_eq!(pq.audits.len(), 24);
    // Weighted official SEO score (60) is preserved instead of unweighted 6/7 = 86%.
    assert_eq!(
      (pq.seo, pq.best_practices, pq.security),
      (Some(60), Some(100), Some(60))
    );
    let crawlable = pq.audits.iter().find(|a| a.id == "is-crawlable").unwrap();
    assert_eq!(crawlable.score_display_mode.as_deref(), Some("binary"));
    assert_eq!(
      crawlable.help_url.as_deref(),
      Some("https://developer.chrome.com/docs/lighthouse/seo/is-crawlable/")
    );
    assert_eq!(config.judge(&found).unwrap(), "SEO score 60 under the minimum of 80");

    // Without explicit `scores`, fallback excludes informative + not-applicable audits cleanly.
    let fallback_output = json!({
      "status": "ok",
      "value": {
        "status": 200,
        "url": "https://example.com/",
        "accessibility": { "engine": "axe-core/4.12.1", "violations": [] },
        "quality": { "audits": audits }
      }
    })
    .to_string();
    let loaded_fallback = read_output(&fallback_output, "").unwrap();
    let found_fallback = audit_plain(&config, loaded_fallback);
    assert_eq!(found_fallback.lighthouse_score, None);
    let pq_fallback = found_fallback.page_quality.as_ref().unwrap();
    // 6 of 7 binary SEO audits passed -> 86; 8 of 8 binary BP audits passed -> 100; 3 of 5 security -> 60.
    assert_eq!(
      (pq_fallback.seo, pq_fallback.best_practices, pq_fallback.security),
      (Some(86), Some(100), Some(60))
    );
  }

  #[test]
  fn forwards_include_exclude_and_disable_rules_to_script_options() {
    let config = config(&json!({
      "url": "https://example.com/",
      "include": ["#main", "article"],
      "exclude": [".cookie-banner"],
      "disableRules": ["color-contrast"]
    }));
    let opts = script_options(&config, Duration::from_secs(30), None, CaptureDirective::default());
    assert_eq!(opts["include"], json!(["#main", "article"]));
    assert_eq!(opts["exclude"], json!([".cookie-banner"]));
    assert_eq!(opts["disableRules"], json!(["color-contrast"]));
    assert!(SCRIPT.contains("a11yOptions.include"));
    assert!(SCRIPT.contains("a11yOptions.exclude"));
    assert!(SCRIPT.contains("a11yOptions.disableRules"));
  }

  #[test]
  fn redacts_secrets_in_audit_url_and_unjudged_errors() {
    use ferricheck_core::protocol::EnvVar;
    let secrets = Secrets::new(vec![EnvVar {
      name: "ACCESS_TOKEN".into(),
      value: "s3cr3t-token-xyz".into(),
      secret: true,
    }]);
    let config = config(&json!({ "url": "https://example.com/?token={{ACCESS_TOKEN}}" }));
    let found = audit(
      &config,
      RawReport {
        violations: vec![RawRule {
          id: "image-alt".into(),
          impact: Some("critical".into()),
          help: "alt".into(),
          help_url: String::new(),
          tags: vec![],
          nodes: vec![RawNode {
            target: vec!["img".into()],
            html: "<img src=\"/p?t=s3cr3t-token-xyz\">".into(),
            failure_summary: "failed with s3cr3t-token-xyz".into(),
          }],
        }],
        ..RawReport::default()
      },
      None,
      "https://example.com/?token=s3cr3t-token-xyz",
      &secrets,
    );
    assert!(!found.url.contains("s3cr3t-token-xyz"), "{}", found.url);
    assert!(found.url.contains("<secret>ACCESS_TOKEN</secret>"), "{}", found.url);
    assert!(!found.violations[0].nodes[0].html.contains("s3cr3t-token-xyz"));
    assert!(
      !found.violations[0].nodes[0]
        .failure_summary
        .contains("s3cr3t-token-xyz")
    );

    let failed = Unjudged::Failed("navigation failed for https://example.com/?t=s3cr3t-token-xyz".to_owned())
      .outcome(10, &secrets);
    let err = failed.error.unwrap();
    assert!(!err.contains("s3cr3t-token-xyz"), "{err}");
    assert!(err.contains("<secret>ACCESS_TOKEN</secret>"), "{err}");
  }

  #[test]
  fn security_header_audits_are_preserved_redacted_and_enforced_by_minimum() {
    use ferricheck_core::accessibility::SECURITY_AUDIT_IDS;
    use ferricheck_core::protocol::EnvVar;

    let secrets = Secrets::new(vec![EnvVar {
      name: "CSP_REPORT_TOKEN".into(),
      value: "s3cr3t-csp-token".into(),
      secret: true,
    }]);
    let config = config(&json!({
      "url": "https://example.com/",
      "pageQuality": { "seo": 80, "bestPractices": 90, "security": 80 }
    }));
    let sec_audit = |id: &str, title: &str, passed: bool| {
      json!({
        "id": id,
        "category": "best-practices",
        "title": title,
        "passed": passed,
        "scoreDisplayMode": "informative",
        "helpUrl": format!("https://developer.chrome.com/docs/lighthouse/best-practices/{id}/"),
      })
    };
    let output = json!({
      "status": "ok",
      "value": {
        "status": 200,
        "url": "https://example.com/",
        "accessibility": { "engine": "axe-core/4.12.1", "violations": [] },
        "quality": {
          "scores": { "seo": 92, "bestPractices": 100, "security": 60 },
          "audits": [
            {
              "id": "csp-xss",
              "category": "best-practices",
              "title": "Ensure CSP is effective against XSS attacks (s3cr3t-csp-token)",
              "passed": false,
              "explanation": "report-uri https://collector.example/?t=s3cr3t-csp-token allows unsafe-inline",
              "scoreDisplayMode": "informative",
              "helpUrl": "https://developer.chrome.com/docs/lighthouse/best-practices/csp-xss/?k=s3cr3t-csp-token",
              "items": [{
                "selector": "",
                "snippet": "Content-Security-Policy: script-src 'unsafe-inline'; report-uri https://collector.example/?t=s3cr3t-csp-token",
                "detail": "Effective script-src allows unsafe directive(s): 'unsafe-inline' (s3cr3t-csp-token)"
              }]
            },
            sec_audit("has-hsts", "Has a strong HSTS policy", true),
            sec_audit("origin-isolation", "Proper origin isolation with COOP", true),
            sec_audit("clickjacking-mitigation", "Mitigate clickjacking with XFO or CSP", true),
            sec_audit("trusted-types-xss", "Mitigate DOM XSS with Trusted Types", false),
          ]
        }
      }
    })
    .to_string();

    let loaded = read_output(&output, "").unwrap();
    let found = audit(
      &config,
      loaded.accessibility.unwrap(),
      loaded.quality,
      &loaded.url,
      &secrets,
    );
    let pq = found.page_quality.as_ref().unwrap();
    assert_eq!(
      (pq.seo, pq.best_practices, pq.security),
      (Some(92), Some(100), Some(60))
    );
    for id in SECURITY_AUDIT_IDS {
      let entry = pq.audits.iter().find(|a| a.id == id).unwrap();
      assert!(entry.is_security_audit());
      assert_eq!(entry.score_display_mode.as_deref(), Some("informative"));
      assert!(entry.help_url.is_some());
    }
    let csp = pq.audits.iter().find(|a| a.id == "csp-xss").unwrap();
    assert!(!csp.title.contains("s3cr3t-csp-token"));
    assert!(csp.title.contains("<secret>CSP_REPORT_TOKEN</secret>"));
    assert!(!csp.explanation.as_deref().unwrap().contains("s3cr3t-csp-token"));
    assert!(!csp.help_url.as_deref().unwrap().contains("s3cr3t-csp-token"));
    assert!(!csp.items[0].snippet.contains("s3cr3t-csp-token"));
    assert!(csp.items[0].snippet.contains("<secret>CSP_REPORT_TOKEN</secret>"));
    assert!(!csp.items[0].detail.contains("s3cr3t-csp-token"));

    assert_eq!(
      config.judge(&found).unwrap(),
      "security score 60 under the minimum of 80"
    );
  }
}
