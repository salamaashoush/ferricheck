//! Unified Lighthouse and security-header audit executor: invokes
//! `ferridriver audit <url> --format json --preset <mobile|desktop> ...`,
//! parses the combined report into a bounded [`AuditSummary`], saves a
//! secret-redacted `audit-report.json` artifact, and judges against
//! [`AuditConfig::budgets`].

use std::time::{Duration, Instant};

use ferricheck_core::accessibility::{Impact, ImpactCounts, SECURITY_AUDIT_IDS};
use ferricheck_core::audit::{
  AuditCategory, AuditConfig, AuditFailureSummary, AuditScores, AuditSummary, AuditVitals, MAX_EXPLANATION_CHARS,
  MAX_TITLE_CHARS, MAX_TOP_FAILURES, SecurityHeaderVerdict, security_header_name,
};
use ferricheck_core::capture::CaptureDirective;
use ferricheck_core::protocol::{ArtifactKind, RunDetail};
use ferricheck_core::text::clip;
use serde::Deserialize;
use uuid::Uuid;

use crate::exec::browser::{allowed_target, command, first_lines, job_dir, run_child};
use crate::exec::files::JobFiles;
use crate::exec::http::elapsed_ms;
use crate::exec::{Context, LocalFile, Outcome};
use crate::secrets::Secrets;

/// Full `UnifiedAuditReport` JSON output cap.
const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// Extra time beyond the check's timeout for browser launch and report writing.
const STARTUP_GRACE: Duration = Duration::from_secs(30);
/// Marker emitted by ferridriver when axe-core has not been installed on a runner.
const AXE_MISSING: &str = "axe-core is not installed";
/// Unredacted report written by `ferridriver audit -o ...` before redaction.
const RAW_REPORT_FILE: &str = "audit-report.raw.json";
/// Secret-redacted report uploaded as an artifact.
const REPORT_FILE: &str = "audit-report.json";
/// Maximum characters kept for a failure help URL.
const MAX_URL_CHARS: usize = 300;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUnifiedAuditReport {
  #[serde(default)]
  url: String,
  #[serde(default)]
  scores: RawAuditScores,
  #[serde(default)]
  metrics: Option<RawAuditMetrics>,
  #[serde(default)]
  performance: Option<RawPerformanceReport>,
  #[serde(default)]
  accessibility: Option<RawAccessibilityReport>,
  #[serde(default)]
  accessibility_error: Option<String>,
  #[serde(default)]
  page_quality: Option<RawPageQualityReport>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAuditScores {
  #[serde(default)]
  performance: Option<u8>,
  #[serde(default)]
  accessibility: Option<u8>,
  #[serde(default)]
  best_practices: Option<u8>,
  #[serde(default)]
  seo: Option<u8>,
  #[serde(default)]
  security: Option<u8>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAuditMetrics {
  #[serde(default)]
  lcp_ms: Option<f64>,
  #[serde(default)]
  fcp_ms: Option<f64>,
  #[serde(default)]
  tbt_ms: Option<f64>,
  #[serde(default)]
  cls: Option<f64>,
  #[serde(default)]
  a11y_violations: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPerformanceReport {
  #[serde(default)]
  metrics: RawPerfMetrics,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPerfMetrics {
  #[serde(default)]
  lcp_ms: Option<f64>,
  #[serde(default)]
  fcp_ms: Option<f64>,
  #[serde(default)]
  cls: Option<f64>,
  #[serde(default)]
  tbt_ms: Option<f64>,
  #[serde(default)]
  ttfb_ms: Option<f64>,
  #[serde(default)]
  speed_index_ms: Option<f64>,
  #[serde(default)]
  tti_ms: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAccessibilityReport {
  #[serde(default)]
  violations: Vec<RawA11yViolation>,
  #[serde(default)]
  lighthouse_score: Option<u8>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawA11yViolation {
  id: String,
  #[serde(default)]
  impact: Option<String>,
  #[serde(default)]
  help: String,
  #[serde(default)]
  help_url: String,
  #[serde(default)]
  nodes: Vec<serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPageQualityReport {
  #[serde(default)]
  audits: Vec<RawQualityAudit>,
  #[serde(default)]
  scores: RawQualityScores,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityScores {
  #[serde(default)]
  seo: Option<u8>,
  #[serde(default)]
  best_practices: Option<u8>,
  #[serde(default)]
  security: Option<u8>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQualityAudit {
  id: String,
  #[serde(default)]
  category: String,
  #[serde(default)]
  title: String,
  #[serde(default)]
  passed: bool,
  #[serde(default)]
  explanation: Option<String>,
  #[serde(default)]
  items: Vec<serde_json::Value>,
  #[serde(default)]
  score_display_mode: Option<String>,
  #[serde(default)]
  help_url: Option<String>,
}

pub async fn run(
  config: &AuditConfig,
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
  let files = match JobFiles::new(&ctx.work_dir, job, &dir).await {
    Ok(files) => files,
    Err(error) => return Outcome::platform_error(0, format!("Could not prepare the run: {error}")),
  };

  let mut child = command(ctx, &dir, secrets);
  let args = build_audit_args(config, &url, RAW_REPORT_FILE);
  child.args(&args);

  let finished = match run_child(child, timeout + STARTUP_GRACE, MAX_OUTPUT).await {
    Ok(finished) => finished,
    Err((cause, error)) => return Outcome::error_from(cause, elapsed_ms(started), secrets.redact(&error)),
  };
  let duration = elapsed_ms(started);

  let raw_path = dir.join(RAW_REPORT_FILE);
  let raw_json = match files.take(&raw_path, None, RAW_REPORT_FILE).await {
    Ok(copied) => {
      let content = tokio::fs::read_to_string(&copied).await.unwrap_or_default();
      let _ = tokio::fs::remove_file(&copied).await;
      content
    },
    Err(_) => String::new(),
  };
  let raw_json = if raw_json.trim().is_empty() {
    if finished.stdout.trim().is_empty() {
      if finished.stderr.contains(AXE_MISSING) {
        return Outcome::platform_error(
          duration,
          secrets.redact(&format!(
            "this runner cannot audit accessibility until ferridriver install axe runs on it:\n{}",
            first_lines(&finished.stderr, 10)
          )),
        );
      }
      return Outcome::platform_error(
        duration,
        secrets.redact(&format!(
          "ferridriver audit failed:\n{}",
          first_lines(&finished.stderr, 20)
        )),
      );
    }
    finished.stdout
  } else {
    raw_json
  };

  let raw: RawUnifiedAuditReport = match serde_json::from_str(&raw_json) {
    Ok(report) => report,
    Err(error) => {
      return Outcome::platform_error(
        duration,
        secrets.redact(&format!(
          "ferridriver audit produced unreadable JSON ({error}):\n{}",
          first_lines(&finished.stderr, 20)
        )),
      );
    },
  };

  if config.includes(AuditCategory::Accessibility)
    && let Some(a11y_err) = &raw.accessibility_error
    && a11y_err.contains(AXE_MISSING)
  {
    return Outcome::platform_error(
      duration,
      secrets.redact(&format!(
        "this runner cannot audit accessibility until ferridriver install axe runs on it: {a11y_err}"
      )),
    );
  }

  let summary = summarize(config, raw, &url, secrets);
  let verdict = config.judge(&summary);
  let detail = RunDetail {
    audit: Some(summary),
    ..RunDetail::default()
  };

  let mut outcome = match verdict {
    Ok(()) => Outcome::passed(duration, detail),
    Err(reason) => Outcome::failed(duration, secrets.redact(&reason), detail),
  };

  if let Some(report_file) = save_report_artifact(&files, &raw_json, secrets).await {
    outcome.files.push(report_file);
  }

  outcome
}

fn build_audit_args(config: &AuditConfig, url: &str, out_file: &str) -> Vec<String> {
  let mut args = vec![
    "audit".to_owned(),
    "--no-inherit".to_owned(),
    url.to_owned(),
    "--format".to_owned(),
    "json".to_owned(),
    "--preset".to_owned(),
    config.preset.as_str().to_owned(),
    "--browser".to_owned(),
    "chromium".to_owned(),
    "-o".to_owned(),
    out_file.to_owned(),
  ];
  if let Some(categories) = cli_categories(&config.categories) {
    args.push("--categories".to_owned());
    args.push(categories);
  }
  if config.include_coverage {
    args.push("--coverage".to_owned());
  }
  if config.include_selector_stats {
    args.push("--selector-stats".to_owned());
  }
  args
}

/// Maps configured [`AuditCategory`] entries into the comma-separated
/// `--categories` argument accepted by `ferridriver audit`.
fn cli_categories(categories: &[AuditCategory]) -> Option<String> {
  if categories.is_empty() {
    return None;
  }
  let mut mapped: Vec<&'static str> = Vec::with_capacity(4);
  for category in categories {
    let token = category.cli_category();
    if !mapped.contains(&token) {
      mapped.push(token);
    }
  }
  Some(mapped.join(","))
}

fn is_not_applicable_or_manual(mode: Option<&str>) -> bool {
  mode.is_some_and(|m| {
    m.eq_ignore_ascii_case("not-applicable")
      || m.eq_ignore_ascii_case("notApplicable")
      || m.eq_ignore_ascii_case("manual")
  })
}

fn is_informative(mode: Option<&str>) -> bool {
  mode.is_some_and(|m| m.eq_ignore_ascii_case("informative"))
}

fn is_security_audit(id: &str) -> bool {
  SECURITY_AUDIT_IDS.contains(&id)
}

fn parse_quality_category(raw: &str, id: &str) -> AuditCategory {
  if is_security_audit(id) {
    return AuditCategory::Security;
  }
  match raw.to_ascii_lowercase().as_str() {
    "seo" => AuditCategory::Seo,
    "performance" => AuditCategory::Performance,
    "accessibility" => AuditCategory::Accessibility,
    _ => AuditCategory::BestPractices,
  }
}

fn summarize(config: &AuditConfig, raw: RawUnifiedAuditReport, fallback_url: &str, secrets: &Secrets) -> AuditSummary {
  let landed_url = if raw.url.is_empty() { fallback_url } else { &raw.url };
  let mut security_headers = Vec::new();
  let mut top_failures = Vec::new();

  let quality_scores = raw.page_quality.as_ref().map(|q| q.scores);
  if let Some(quality) = raw.page_quality {
    extract_quality_findings(quality, secrets, &mut security_headers, &mut top_failures);
  }

  let (a11y_counts, total_a11y_violations, a11y_score_fallback) =
    extract_a11y_findings(raw.accessibility, raw.metrics.as_ref(), secrets, &mut top_failures);

  let scores = extract_scores(raw.scores, quality_scores, a11y_score_fallback, &security_headers);
  let vitals = extract_vitals(raw.metrics.as_ref(), raw.performance.as_ref().map(|p| &p.metrics));

  AuditSummary {
    url: secrets.redact(landed_url),
    preset: config.preset,
    scores,
    vitals,
    security_headers,
    top_failures,
    a11y_counts,
    total_a11y_violations,
  }
}

fn extract_quality_findings(
  quality: RawPageQualityReport,
  secrets: &Secrets,
  security_headers: &mut Vec<SecurityHeaderVerdict>,
  top_failures: &mut Vec<AuditFailureSummary>,
) {
  for audit in quality.audits {
    let security = is_security_audit(&audit.id);
    if security {
      let title = clip(&secrets.redact(&audit.title), MAX_TITLE_CHARS);
      let explanation = audit
        .explanation
        .as_deref()
        .map(|e| clip(&secrets.redact(e), MAX_EXPLANATION_CHARS))
        .filter(|e| !e.is_empty());
      security_headers.push(SecurityHeaderVerdict {
        header: security_header_name(&audit.id).to_owned(),
        id: audit.id.clone(),
        title: title.clone(),
        passed: audit.passed,
        explanation: explanation.clone(),
      });
      if !audit.passed && top_failures.len() < MAX_TOP_FAILURES {
        top_failures.push(AuditFailureSummary {
          id: audit.id,
          category: AuditCategory::Security,
          title,
          explanation,
          item_count: u32::try_from(audit.items.len()).unwrap_or(u32::MAX),
          help_url: audit
            .help_url
            .as_deref()
            .map(|u| clip(&secrets.redact(u), MAX_URL_CHARS)),
        });
      }
      continue;
    }

    if audit.passed
      || is_not_applicable_or_manual(audit.score_display_mode.as_deref())
      || is_informative(audit.score_display_mode.as_deref())
    {
      continue;
    }

    if top_failures.len() < MAX_TOP_FAILURES {
      top_failures.push(AuditFailureSummary {
        category: parse_quality_category(&audit.category, &audit.id),
        id: audit.id,
        title: clip(&secrets.redact(&audit.title), MAX_TITLE_CHARS),
        explanation: audit
          .explanation
          .as_deref()
          .map(|e| clip(&secrets.redact(e), MAX_EXPLANATION_CHARS))
          .filter(|e| !e.is_empty()),
        item_count: u32::try_from(audit.items.len()).unwrap_or(u32::MAX),
        help_url: audit
          .help_url
          .as_deref()
          .map(|u| clip(&secrets.redact(u), MAX_URL_CHARS)),
      });
    }
  }
}

fn extract_a11y_findings(
  accessibility: Option<RawAccessibilityReport>,
  metrics: Option<&RawAuditMetrics>,
  secrets: &Secrets,
  top_failures: &mut Vec<AuditFailureSummary>,
) -> (Option<ImpactCounts>, Option<u32>, Option<u8>) {
  match accessibility {
    Some(a11y) => {
      let mut counts = ImpactCounts::default();
      let total = u32::try_from(a11y.violations.len()).unwrap_or(u32::MAX);
      for violation in a11y.violations {
        if let Some(impact) = violation.impact.as_deref().and_then(Impact::parse) {
          match impact {
            Impact::Critical => counts.critical += 1,
            Impact::Serious => counts.serious += 1,
            Impact::Moderate => counts.moderate += 1,
            Impact::Minor => counts.minor += 1,
          }
        }
        if top_failures.len() < MAX_TOP_FAILURES {
          top_failures.push(AuditFailureSummary {
            id: violation.id,
            category: AuditCategory::Accessibility,
            title: clip(&secrets.redact(&violation.help), MAX_TITLE_CHARS),
            explanation: violation.impact.map(|imp| format!("impact: {imp}")),
            item_count: u32::try_from(violation.nodes.len()).unwrap_or(u32::MAX),
            help_url: (!violation.help_url.is_empty())
              .then(|| clip(&secrets.redact(&violation.help_url), MAX_URL_CHARS)),
          });
        }
      }
      (Some(counts), Some(total), a11y.lighthouse_score)
    },
    None => (None, metrics.and_then(|m| m.a11y_violations), None),
  }
}

fn extract_scores(
  raw: RawAuditScores,
  quality_scores: Option<RawQualityScores>,
  a11y_score_fallback: Option<u8>,
  security_headers: &[SecurityHeaderVerdict],
) -> AuditScores {
  let security_fallback = if security_headers.is_empty() {
    None
  } else {
    let passed = security_headers.iter().filter(|h| h.passed).count();
    let total = security_headers.len();
    u8::try_from((passed * 100 + total / 2) / total).ok()
  };

  AuditScores {
    performance: raw.performance.map(|s| s.min(100)),
    accessibility: raw.accessibility.or(a11y_score_fallback).map(|s| s.min(100)),
    best_practices: raw
      .best_practices
      .or_else(|| quality_scores.and_then(|q| q.best_practices))
      .map(|s| s.min(100)),
    seo: raw
      .seo
      .or_else(|| quality_scores.and_then(|q| q.seo))
      .map(|s| s.min(100)),
    security: raw
      .security
      .or_else(|| quality_scores.and_then(|q| q.security))
      .or(security_fallback)
      .map(|s| s.min(100)),
  }
}

fn extract_vitals(top_metrics: Option<&RawAuditMetrics>, perf_metrics: Option<&RawPerfMetrics>) -> AuditVitals {
  AuditVitals {
    lcp_ms: top_metrics
      .and_then(|m| m.lcp_ms)
      .or_else(|| perf_metrics.and_then(|m| m.lcp_ms)),
    fcp_ms: top_metrics
      .and_then(|m| m.fcp_ms)
      .or_else(|| perf_metrics.and_then(|m| m.fcp_ms)),
    cls: top_metrics
      .and_then(|m| m.cls)
      .or_else(|| perf_metrics.and_then(|m| m.cls)),
    tbt_ms: top_metrics
      .and_then(|m| m.tbt_ms)
      .or_else(|| perf_metrics.and_then(|m| m.tbt_ms)),
    ttfb_ms: perf_metrics.and_then(|m| m.ttfb_ms),
    speed_index_ms: perf_metrics.and_then(|m| m.speed_index_ms),
    tti_ms: perf_metrics.and_then(|m| m.tti_ms),
  }
}

async fn save_report_artifact(files: &JobFiles, raw_json: &str, secrets: &Secrets) -> Option<LocalFile> {
  let redacted = secrets.redact(raw_json);
  let path = files.private().join(REPORT_FILE);
  tokio::fs::write(&path, redacted.as_bytes()).await.ok()?;
  Some(LocalFile {
    name: REPORT_FILE.to_owned(),
    path,
    content_type: "application/json",
    kind: ArtifactKind::AuditJson,
    owner: None,
  })
}

#[cfg(test)]
mod tests {
  use ferricheck_core::audit::{AuditBudgets, AuditCategory, AuditConfig};
  use ferricheck_core::capture::CapturePolicy;
  use ferricheck_core::check::Device;
  use ferricheck_core::protocol::EnvVar;

  use super::*;

  fn sample_config() -> AuditConfig {
    AuditConfig {
      url: "https://example.com/".into(),
      preset: Device::Desktop,
      categories: vec![
        AuditCategory::Performance,
        AuditCategory::Accessibility,
        AuditCategory::BestPractices,
        AuditCategory::Seo,
        AuditCategory::Security,
      ],
      include_coverage: true,
      include_selector_stats: true,
      budgets: AuditBudgets {
        performance: Some(85),
        accessibility: Some(90),
        security: Some(80),
        lcp_ms: Some(2500.0),
        max_critical_a11y: Some(0),
        require_security_headers: vec!["csp-xss".into(), "has-hsts".into()],
        ..AuditBudgets::default()
      },
      viewport: None,
      device: None,
      extra_headers: vec![],
      capture: CapturePolicy::default(),
    }
  }

  #[test]
  fn builds_expected_cli_args_with_mapped_categories() {
    let cfg = sample_config();
    let args = build_audit_args(&cfg, "https://example.com/", RAW_REPORT_FILE);
    assert_eq!(
      args,
      vec![
        "audit",
        "--no-inherit",
        "https://example.com/",
        "--format",
        "json",
        "--preset",
        "desktop",
        "--browser",
        "chromium",
        "-o",
        RAW_REPORT_FILE,
        "--categories",
        "performance,accessibility,best-practices,seo",
        "--coverage",
        "--selector-stats",
      ]
    );
  }

  fn sample_raw_report() -> serde_json::Value {
    serde_json::json!({
      "url": "https://example.com/?token=super-secret-value",
      "preset": "desktop",
      "scores": { "performance": 92, "accessibility": 95, "bestPractices": 100, "seo": 90, "security": 60 },
      "metrics": { "lcpMs": 1400.0, "fcpMs": 700.0, "tbtMs": 25.0, "cls": 0.01, "a11yViolations": 1 },
      "performance": { "metrics": { "ttfbMs": 120.0, "speedIndexMs": 1100.0, "ttiMs": 1600.0 } },
      "accessibility": {
        "violations": [{
          "id": "color-contrast",
          "impact": "serious",
          "help": "Elements must meet minimum contrast ratio near super-secret-value",
          "helpUrl": "https://dequeuniversity.com/rules/axe/4.10/color-contrast",
          "nodes": [{}]
        }],
        "lighthouseScore": 95
      },
      "pageQuality": {
        "audits": [
          {
            "id": "csp-xss",
            "category": "best-practices",
            "title": "Ensure CSP is effective",
            "passed": false,
            "explanation": "Missing CSP on https://example.com/?token=super-secret-value",
            "items": [],
            "scoreDisplayMode": "informative"
          },
          {
            "id": "has-hsts",
            "category": "best-practices",
            "title": "Use a strong HSTS policy",
            "passed": true,
            "explanation": null,
            "items": [],
            "scoreDisplayMode": "informative"
          },
          {
            "id": "meta-description",
            "category": "seo",
            "title": "Document does not have a meta description",
            "passed": false,
            "explanation": "Add a meta description",
            "items": [{}],
            "scoreDisplayMode": "binary"
          }
        ],
        "scores": { "seo": 90, "bestPractices": 100, "security": 60 }
      }
    })
  }

  #[test]
  fn summarizes_unified_report_redacts_secrets_and_judges_budgets() {
    let cfg = sample_config();
    let secrets = Secrets::new(vec![EnvVar {
      name: "TOKEN".into(),
      value: "super-secret-value".into(),
      secret: true,
    }]);

    let raw: RawUnifiedAuditReport = serde_json::from_value(sample_raw_report()).unwrap();
    let summary = summarize(&cfg, raw, "https://example.com/", &secrets);

    assert!(!summary.url.contains("super-secret-value"));
    assert_eq!(summary.scores.performance, Some(92));
    assert_eq!(summary.scores.security, Some(60));
    assert_eq!(summary.vitals.lcp_ms, Some(1400.0));
    assert_eq!(summary.vitals.ttfb_ms, Some(120.0));
    assert_eq!(summary.security_headers.len(), 2);
    assert_eq!(summary.security_headers[0].header, "Content-Security-Policy");
    assert!(!summary.security_headers[0].passed);
    assert!(
      !summary.security_headers[0]
        .explanation
        .as_deref()
        .unwrap_or_default()
        .contains("super-secret-value")
    );
    assert_eq!(summary.a11y_counts.unwrap().serious, 1);
    assert_eq!(summary.a11y_counts.unwrap().critical, 0);
    assert_eq!(summary.top_failures.len(), 3);
    assert!(
      summary
        .top_failures
        .iter()
        .all(|f| !f.title.contains("super-secret-value"))
    );

    let err = cfg.judge(&summary).unwrap_err();
    assert!(err.contains("security score 60 under minimum 80"), "{err}");
    assert!(err.contains("required security header csp-xss failed"), "{err}");
    assert!(!err.contains("super-secret-value"), "{err}");
  }
}
