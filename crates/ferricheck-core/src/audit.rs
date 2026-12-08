//! Unified Lighthouse and security-header audit checks: load a page in
//! Chromium, run `ferridriver audit` across selected categories (Performance,
//! Accessibility, Best Practices, SEO, and Security headers), capture a
//! bounded [`AuditSummary`] plus `audit-report.json`, and judge against
//! [`AuditBudgets`].

use serde::{Deserialize, Serialize};

use crate::capture::CapturePolicy;
use crate::check::{ConfigError, Device, Header, Viewport, http_url, is_token};
pub use crate::protocol::{AuditFailureSummary, AuditScores, AuditSummary, AuditVitals, SecurityHeaderVerdict};

/// Maximum number of failing audits kept in [`AuditSummary::top_failures`].
pub const MAX_TOP_FAILURES: usize = 25;
/// Maximum number of required security headers in [`AuditBudgets::require_security_headers`].
pub const MAX_REQUIRED_SECURITY_HEADERS: usize = 20;
/// Maximum number of extra HTTP headers on an audit check.
pub const MAX_EXTRA_HEADERS: usize = 50;
/// Maximum characters kept in an audit failure or security header explanation.
pub const MAX_EXPLANATION_CHARS: usize = 400;
/// Maximum characters kept in an audit title.
pub const MAX_TITLE_CHARS: usize = 200;

/// Canonical security-header audit IDs and their HTTP header names.
pub const SECURITY_HEADER_ALIASES: [(&str, &str); 5] = [
  ("csp-xss", "Content-Security-Policy"),
  ("has-hsts", "Strict-Transport-Security"),
  ("origin-isolation", "Cross-Origin-Opener-Policy"),
  ("clickjacking-mitigation", "X-Frame-Options"),
  ("trusted-types-xss", "Trusted-Types"),
];

/// Top-level category evaluated by a unified audit check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AuditCategory {
  Performance,
  Accessibility,
  #[serde(alias = "best-practices")]
  BestPractices,
  Seo,
  Security,
}

impl AuditCategory {
  pub const ALL: [Self; 5] = [
    Self::Performance,
    Self::Accessibility,
    Self::BestPractices,
    Self::Seo,
    Self::Security,
  ];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Performance => "performance",
      Self::Accessibility => "accessibility",
      Self::BestPractices => "best_practices",
      Self::Seo => "seo",
      Self::Security => "security",
    }
  }

  /// CLI token accepted by `ferridriver audit --categories`.
  ///
  /// Security-header audits are evaluated inside `ferridriver-audits`'
  /// `best-practices` pass.
  #[must_use]
  pub const fn cli_category(self) -> &'static str {
    match self {
      Self::Performance => "performance",
      Self::Accessibility => "accessibility",
      Self::BestPractices | Self::Security => "best-practices",
      Self::Seo => "seo",
    }
  }
}

/// Thresholds that fail a unified audit check when breached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditBudgets {
  /// Minimum 0–100 Lighthouse Performance score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub performance: Option<u8>,
  /// Minimum 0–100 Lighthouse Accessibility score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessibility: Option<u8>,
  /// Minimum 0–100 Lighthouse Best Practices score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  /// Minimum 0–100 Lighthouse SEO score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  /// Minimum 0–100 advisory Security headers score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
  /// Maximum Largest Contentful Paint in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lcp_ms: Option<f64>,
  /// Maximum First Contentful Paint in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fcp_ms: Option<f64>,
  /// Maximum Cumulative Layout Shift (unitless).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cls: Option<f64>,
  /// Maximum Total Blocking Time in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt_ms: Option<f64>,
  /// Maximum number of critical accessibility violations.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_critical_a11y: Option<u32>,
  /// Maximum number of serious accessibility violations.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_serious_a11y: Option<u32>,
  /// Security-header audit IDs (e.g. `csp-xss`, `has-hsts`) or header names
  /// (e.g. `content-security-policy`, `strict-transport-security`) that must
  /// pass regardless of aggregate security score.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub require_security_headers: Vec<String>,
}

const fn default_preset() -> Device {
  Device::Mobile
}

fn default_categories() -> Vec<AuditCategory> {
  AuditCategory::ALL.to_vec()
}

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

/// Loads a page in Chromium and runs a unified Lighthouse + security-header audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuditConfig {
  /// Target HTTP(S) URL; may reference variables/secrets as `{{NAME}}`.
  pub url: String,
  /// Lighthouse scoring and throttling preset (`mobile` or `desktop`).
  #[serde(default = "default_preset")]
  pub preset: Device,
  /// Categories to evaluate; empty evaluates all five.
  #[serde(default = "default_categories")]
  pub categories: Vec<AuditCategory>,
  /// Collect V8 JS and Blink CSS coverage for unused-code insights.
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_coverage: bool,
  /// Collect Blink CSS selector stats for slow-selector insights.
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_selector_stats: bool,
  /// Budgets evaluated deterministically against the run's [`AuditSummary`].
  #[serde(default)]
  pub budgets: AuditBudgets,
  /// Optional viewport override.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// Optional device name from Playwright's device registry.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  /// Optional extra HTTP headers (may contain `{{NAME}}` placeholders).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_headers: Vec<Header>,
  /// Artifact retention policy.
  #[serde(default)]
  pub capture: CapturePolicy,
}

/// Canonical security-header name for a known `ferridriver-audits` security ID.
#[must_use]
pub fn security_header_name(id: &str) -> &str {
  SECURITY_HEADER_ALIASES
    .iter()
    .find(|(audit_id, _)| audit_id.eq_ignore_ascii_case(id))
    .map_or(id, |(_, header)| *header)
}

/// Whether `required` (either a Lighthouse security audit ID or an HTTP header
/// name) refers to the same security check as `verdict`.
#[must_use]
fn matches_security_header(required: &str, verdict: &SecurityHeaderVerdict) -> bool {
  if verdict.id.eq_ignore_ascii_case(required) || verdict.header.eq_ignore_ascii_case(required) {
    return true;
  }
  for (audit_id, header_name) in SECURITY_HEADER_ALIASES {
    let req_matches = required.eq_ignore_ascii_case(audit_id) || required.eq_ignore_ascii_case(header_name);
    let verdict_matches = verdict.id.eq_ignore_ascii_case(audit_id) || verdict.header.eq_ignore_ascii_case(header_name);
    if req_matches && verdict_matches {
      return true;
    }
  }
  false
}

fn is_valid_security_requirement(value: &str) -> bool {
  !value.is_empty()
    && value.len() <= 64
    && value
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl AuditConfig {
  /// Effective categories to evaluate (empty means all five).
  #[must_use]
  pub fn effective_categories(&self) -> &[AuditCategory] {
    if self.categories.is_empty() {
      &AuditCategory::ALL
    } else {
      &self.categories
    }
  }

  /// Whether `category` is selected for this check.
  #[must_use]
  pub fn includes(&self, category: AuditCategory) -> bool {
    self.effective_categories().contains(&category)
  }

  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };

    http_url(&self.url).map_err(ConfigError::Url)?;

    if self.device.as_deref().is_some_and(|d| d.trim().is_empty()) {
      self.device = None;
    }
    if let Some(device) = &mut self.device {
      *device = device.trim().to_owned();
    }

    if self
      .viewport
      .is_some_and(|v| !(200..=4096).contains(&v.width) || !(200..=4096).contains(&v.height))
    {
      return Err(invalid(
        "viewport",
        "the viewport is between 200 and 4096 pixels each way".to_owned(),
      ));
    }

    // Deduplicate categories while preserving order.
    let mut seen_categories = Vec::with_capacity(self.categories.len());
    self.categories.retain(|cat| {
      if seen_categories.contains(cat) {
        false
      } else {
        seen_categories.push(*cat);
        true
      }
    });

    // Normalize and validate extra HTTP headers.
    self.extra_headers.retain(|h| !h.name.trim().is_empty());
    if self.extra_headers.len() > MAX_EXTRA_HEADERS {
      return Err(invalid(
        "extraHeaders",
        format!("at most {MAX_EXTRA_HEADERS} extra headers"),
      ));
    }
    for header in &mut self.extra_headers {
      header.name = header.name.trim().to_owned();
      if !is_token(&header.name) {
        return Err(invalid(
          "extraHeaders",
          format!("{} is not a valid header name", header.name),
        ));
      }
    }

    // Validate 0..=100 score budgets.
    for (field, score) in [
      ("budgets.performance", self.budgets.performance),
      ("budgets.accessibility", self.budgets.accessibility),
      ("budgets.bestPractices", self.budgets.best_practices),
      ("budgets.seo", self.budgets.seo),
      ("budgets.security", self.budgets.security),
    ] {
      if score.is_some_and(|value| value > 100) {
        return Err(invalid(field, "a minimum score is between 0 and 100".to_owned()));
      }
    }

    // Validate non-negative finite Web Vital budgets.
    for (field, value) in [
      ("budgets.lcpMs", self.budgets.lcp_ms),
      ("budgets.fcpMs", self.budgets.fcp_ms),
      ("budgets.cls", self.budgets.cls),
      ("budgets.tbtMs", self.budgets.tbt_ms),
    ] {
      if value.is_some_and(|v| !v.is_finite() || v < 0.0) {
        return Err(invalid(
          field,
          "a metric budget must be a finite number of zero or more".to_owned(),
        ));
      }
    }

    // Normalize and validate required security headers.
    let mut seen_headers = std::collections::HashSet::new();
    for entry in &mut self.budgets.require_security_headers {
      *entry = entry.trim().to_ascii_lowercase();
    }
    self
      .budgets
      .require_security_headers
      .retain(|entry| !entry.is_empty() && seen_headers.insert(entry.clone()));
    if self.budgets.require_security_headers.len() > MAX_REQUIRED_SECURITY_HEADERS {
      return Err(invalid(
        "budgets.requireSecurityHeaders",
        format!("at most {MAX_REQUIRED_SECURITY_HEADERS} required security headers"),
      ));
    }
    if let Some(bad) = self
      .budgets
      .require_security_headers
      .iter()
      .find(|entry| !is_valid_security_requirement(entry))
    {
      return Err(invalid(
        "budgets.requireSecurityHeaders",
        format!("{bad} is not a valid security audit id or header name"),
      ));
    }

    Ok(())
  }

  /// Deterministically judges `summary` against [`AuditConfig::budgets`].
  ///
  /// Returns `Ok(())` when every configured threshold passes, or `Err(reason)`
  /// describing every breached budget in a stable order.
  pub fn judge(&self, summary: &AuditSummary) -> Result<(), String> {
    let mut violations = Vec::new();

    for (label, minimum, actual) in [
      ("performance", self.budgets.performance, summary.scores.performance),
      (
        "accessibility",
        self.budgets.accessibility,
        summary.scores.accessibility,
      ),
      (
        "best practices",
        self.budgets.best_practices,
        summary.scores.best_practices,
      ),
      ("SEO", self.budgets.seo, summary.scores.seo),
      ("security", self.budgets.security, summary.scores.security),
    ] {
      if let (Some(minimum), Some(actual)) = (minimum, actual)
        && actual < minimum
      {
        violations.push(format!("{label} score {actual} under minimum {minimum}"));
      }
    }

    for (label, max, actual) in [
      ("LCP", self.budgets.lcp_ms, summary.vitals.lcp_ms),
      ("FCP", self.budgets.fcp_ms, summary.vitals.fcp_ms),
      ("TBT", self.budgets.tbt_ms, summary.vitals.tbt_ms),
    ] {
      if let (Some(max), Some(actual)) = (max, actual)
        && actual > max
      {
        violations.push(format!("{label} {actual:.0} ms over budget {max:.0} ms"));
      }
    }

    if let (Some(max), Some(actual)) = (self.budgets.cls, summary.vitals.cls)
      && actual > max
    {
      violations.push(format!("CLS {actual:.3} over budget {max:.3}"));
    }

    if let Some(counts) = summary.a11y_counts {
      if let Some(max) = self.budgets.max_critical_a11y
        && counts.critical > max
      {
        let noun = if counts.critical == 1 {
          "violation"
        } else {
          "violations"
        };
        violations.push(format!("{} critical a11y {noun}, over limit {max}", counts.critical));
      }
      if let Some(max) = self.budgets.max_serious_a11y
        && counts.serious > max
      {
        let noun = if counts.serious == 1 { "violation" } else { "violations" };
        violations.push(format!("{} serious a11y {noun}, over limit {max}", counts.serious));
      }
    }

    for required in &self.budgets.require_security_headers {
      match summary
        .security_headers
        .iter()
        .find(|verdict| matches_security_header(required, verdict))
      {
        Some(verdict) if verdict.passed => {},
        Some(verdict) => {
          let detail = verdict
            .explanation
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&verdict.title);
          if detail.is_empty() {
            violations.push(format!("required security header {required} failed"));
          } else {
            violations.push(format!("required security header {required} failed: {detail}"));
          }
        },
        None => {
          violations.push(format!("required security header {required} missing"));
        },
      }
    }

    if violations.is_empty() {
      Ok(())
    } else {
      Err(violations.join("; "))
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::accessibility::ImpactCounts;
  use crate::check::CheckConfig;

  fn parse_config(value: &serde_json::Value) -> Result<CheckConfig, ConfigError> {
    let mut cfg: CheckConfig = serde_json::from_value(serde_json::json!({ "kind": "audit", "config": value })).unwrap();
    cfg.validate().map(|()| cfg)
  }

  fn audit_cfg(cfg: &CheckConfig) -> &AuditConfig {
    let CheckConfig::Audit(cfg) = cfg else {
      panic!("expected audit config");
    };
    cfg
  }

  #[test]
  fn defaults_and_round_trip() {
    let checked = parse_config(&serde_json::json!({ "url": "https://example.com/" })).unwrap();
    let cfg = audit_cfg(&checked);
    assert_eq!(cfg.preset, Device::Mobile);
    assert_eq!(cfg.categories, AuditCategory::ALL);
    assert!(!cfg.include_coverage);
    assert!(!cfg.include_selector_stats);
    let round = CheckConfig::from_parts(crate::CheckKind::Audit, checked.body()).unwrap();
    assert_eq!(round, checked);
    assert!(checked.references().is_empty());
  }

  #[test]
  fn normalizes_categories_headers_and_required_security() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://example.com/{{PATH}}",
      "preset": "desktop",
      "categories": ["performance", "best-practices", "best_practices", "security"],
      "device": "  ",
      "extraHeaders": [
        { "name": " X-Api-Key ", "value": "{{API_KEY}}" },
        { "name": "   ", "value": "ignored" }
      ],
      "budgets": {
        "performance": 90,
        "security": 100,
        "requireSecurityHeaders": [" CSP-XSS ", "has-hsts", "csp-xss"]
      }
    }))
    .unwrap();
    let cfg = audit_cfg(&checked);
    assert_eq!(cfg.preset, Device::Desktop);
    assert_eq!(
      cfg.categories,
      vec![
        AuditCategory::Performance,
        AuditCategory::BestPractices,
        AuditCategory::Security
      ]
    );
    assert_eq!(cfg.device, None);
    assert_eq!(cfg.extra_headers.len(), 1);
    assert_eq!(cfg.extra_headers[0].name, "X-Api-Key");
    assert_eq!(cfg.budgets.require_security_headers, vec!["csp-xss", "has-hsts"]);
    assert_eq!(
      checked.references().into_iter().collect::<Vec<_>>(),
      ["API_KEY", "PATH"]
    );
  }

  #[test]
  fn validates_bounds_and_inputs() {
    let bad = [
      (serde_json::json!({ "url": "ftp://example.com/" }), "config.url"),
      (
        serde_json::json!({ "url": "https://example.com/", "viewport": { "width": 50, "height": 800 } }),
        "config.viewport",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "extraHeaders": [{ "name": "bad header", "value": "x" }] }),
        "config.extraHeaders",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "budgets": { "performance": 101 } }),
        "config.budgets.performance",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "budgets": { "security": 105 } }),
        "config.budgets.security",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "budgets": { "lcpMs": -1.0 } }),
        "config.budgets.lcpMs",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "budgets": { "cls": -0.1 } }),
        "config.budgets.cls",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "budgets": { "requireSecurityHeaders": ["bad header!"] } }),
        "config.budgets.requireSecurityHeaders",
      ),
    ];
    for (input, expected_field) in bad {
      let err = parse_config(&input).unwrap_err();
      assert_eq!(err.field().as_deref(), Some(expected_field), "{input}: {err}");
    }
  }

  #[test]
  fn judge_enforces_scores_vitals_a11y_and_security_headers() {
    let checked = parse_config(&serde_json::json!({
      "url": "https://example.com/",
      "budgets": {
        "performance": 90,
        "accessibility": 95,
        "bestPractices": 90,
        "seo": 85,
        "security": 80,
        "lcpMs": 2500.0,
        "fcpMs": 1800.0,
        "cls": 0.1,
        "tbtMs": 200.0,
        "maxCriticalA11y": 0,
        "maxSeriousA11y": 1,
        "requireSecurityHeaders": ["content-security-policy", "has-hsts"]
      }
    }))
    .unwrap();
    let cfg = audit_cfg(&checked);

    let passing = AuditSummary {
      url: "https://example.com/".into(),
      preset: Device::Mobile,
      scores: AuditScores {
        performance: Some(92),
        accessibility: Some(96),
        best_practices: Some(95),
        seo: Some(90),
        security: Some(100),
      },
      vitals: AuditVitals {
        lcp_ms: Some(1800.0),
        fcp_ms: Some(900.0),
        cls: Some(0.02),
        tbt_ms: Some(50.0),
        ..AuditVitals::default()
      },
      security_headers: vec![
        SecurityHeaderVerdict {
          id: "csp-xss".into(),
          header: "Content-Security-Policy".into(),
          title: "CSP is effective".into(),
          passed: true,
          explanation: None,
        },
        SecurityHeaderVerdict {
          id: "has-hsts".into(),
          header: "Strict-Transport-Security".into(),
          title: "HSTS is strong".into(),
          passed: true,
          explanation: None,
        },
      ],
      top_failures: vec![],
      a11y_counts: Some(ImpactCounts {
        critical: 0,
        serious: 1,
        moderate: 3,
        minor: 0,
      }),
      total_a11y_violations: Some(4),
    };
    assert_eq!(cfg.judge(&passing), Ok(()));

    let mut failing = passing;
    failing.scores.performance = Some(72);
    failing.vitals.lcp_ms = Some(3200.0);
    failing.vitals.cls = Some(0.25);
    failing.a11y_counts = Some(ImpactCounts {
      critical: 2,
      serious: 2,
      moderate: 0,
      minor: 0,
    });
    failing.security_headers[0].passed = false;
    failing.security_headers[0].explanation = Some("No CSP found".into());
    failing.security_headers.remove(1);

    let err = cfg.judge(&failing).unwrap_err();
    assert_eq!(
      err,
      "performance score 72 under minimum 90; LCP 3200 ms over budget 2500 ms; CLS 0.250 over budget 0.100; 2 critical a11y violations, over limit 0; 2 serious a11y violations, over limit 1; required security header content-security-policy failed: No CSP found; required security header has-hsts missing"
    );
  }
}
