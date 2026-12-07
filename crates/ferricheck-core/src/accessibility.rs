//! Accessibility checks: one page audited by axe-core in the runner's
//! browser, judged on how many rules it violates at each impact, and
//! optionally on the share of Lighthouse's SEO and best-practices audits it
//! passes. What a run reports is bounded, because a page with thousands of
//! failing elements would otherwise carry megabytes of HTML into every run
//! row.

use serde::{Deserialize, Serialize};

use crate::capture::CapturePolicy;
use crate::check::{ConfigError, Viewport, http_url};

/// The WCAG 2.1 A and AA rules, which is what accessibility law and most
/// procurement rules ask for.
pub const DEFAULT_TAGS: &[&str] = &["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];
const MAX_TAGS: usize = 20;
const MAX_IGNORED: usize = 100;
const MAX_SELECTORS: usize = 50;
const MAX_SELECTOR_LEN: usize = 512;

/// Lighthouse Trust-and-Safety advisory header audit ids (`ferridriver-audits`).
pub const SECURITY_AUDIT_IDS: [&str; 5] = [
  "csp-xss",
  "has-hsts",
  "origin-isolation",
  "clickjacking-mitigation",
  "trusted-types-xss",
];

/// Rules kept in a run; axe-core has about a hundred, so this cuts nothing
/// in practice and still bounds a misbehaving page.
pub const MAX_RULES: usize = 100;
/// Elements kept per rule; the rest are counted.
pub const MAX_NODES_PER_RULE: usize = 20;
/// Elements kept per page-quality audit; the rest are counted.
pub const MAX_ITEMS_PER_AUDIT: usize = 20;
/// Characters kept of an element's HTML or selector.
pub const MAX_SNIPPET_CHARS: usize = 400;
/// Characters kept of axe-core's explanation of what to fix, which lists
/// every way the element could pass and runs longer than its HTML.
pub const MAX_SUMMARY_CHARS: usize = 1200;

/// How badly a violation keeps people from using the page, in axe-core's
/// four levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Impact {
  Critical,
  Serious,
  Moderate,
  Minor,
}

impl Impact {
  pub const ALL: [Self; 4] = [Self::Critical, Self::Serious, Self::Moderate, Self::Minor];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Critical => "critical",
      Self::Serious => "serious",
      Self::Moderate => "moderate",
      Self::Minor => "minor",
    }
  }

  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|impact| impact.as_str() == text)
  }
}

/// The most violated rules a run may have at each impact; an impact left
/// out has no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ImpactLimits {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub critical: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub serious: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub moderate: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub minor: Option<u32>,
}

impl ImpactLimits {
  #[must_use]
  pub const fn get(&self, impact: Impact) -> Option<u32> {
    match impact {
      Impact::Critical => self.critical,
      Impact::Serious => self.serious,
      Impact::Moderate => self.moderate,
      Impact::Minor => self.minor,
    }
  }
}

fn default_limits() -> ImpactLimits {
  ImpactLimits {
    critical: Some(0),
    serious: Some(0),
    ..ImpactLimits::default()
  }
}

fn default_tags() -> Vec<String> {
  DEFAULT_TAGS.iter().map(|tag| (*tag).to_owned()).collect()
}

/// The lowest page-quality scores a run may have (0–100 per Lighthouse category
/// and the advisory security header score). One left out is reported, not judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageQualityMinimums {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  /// Minimum advisory 0–100 score across the five Trust-and-Safety security header audits.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
}

/// Loads a page in Chromium and audits it with axe-core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityConfig {
  pub url: String,
  /// A name from Playwright's device registry (`GET /api/v1/editor/devices`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device: Option<String>,
  /// Overrides the device's viewport.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<Viewport>,
  /// The axe-core rule tags to run, such as `wcag2aa` or `best-practice`.
  /// Defaults to WCAG 2.1 A and AA; empty runs every rule axe-core has.
  #[serde(default = "default_tags")]
  pub tags: Vec<String>,
  /// Rule ids whose violations are reported as ignored and never judged.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ignore_rules: Vec<String>,
  /// CSS selectors to restrict the audit to; empty audits the whole document.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub include: Vec<String>,
  /// CSS selectors of subtrees to leave out of the audit.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub exclude: Vec<String>,
  /// Specific axe-core rule ids disabled before running the audit.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub disable_rules: Vec<String>,
  /// Defaults to no critical and no serious violations.
  #[serde(default = "default_limits")]
  pub max_violations: ImpactLimits,
  /// Runs Lighthouse's SEO and best-practices audits too; absent leaves
  /// them out.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_quality: Option<PageQualityMinimums>,
  /// Only `trace` applies: whether the page's Playwright trace is kept. A
  /// failure whose trace is not kept keeps a screenshot.
  #[serde(default)]
  pub capture: CapturePolicy,
}

fn is_name(text: &str, extra: &[u8]) -> bool {
  !text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

fn normalize(list: &mut Vec<String>) {
  for item in list.iter_mut() {
    *item = item.trim().to_owned();
  }
  let mut seen = std::collections::HashSet::new();
  list.retain(|item| !item.is_empty() && seen.insert(item.clone()));
}

impl AccessibilityConfig {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("config.{field}"),
      message,
    };
    // Whether a placeholder names a variable rather than a secret, which
    // the page's trace would expose, is for the control plane to decide.
    http_url(&self.url).map_err(ConfigError::Url)?;
    if self.device.as_deref().is_some_and(|d| d.trim().is_empty()) {
      self.device = None;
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
    normalize(&mut self.tags);
    if self.tags.len() > MAX_TAGS {
      return Err(invalid("tags", format!("at most {MAX_TAGS} tags")));
    }
    if let Some(bad) = self.tags.iter().find(|tag| !is_name(tag, b"-_.")) {
      return Err(invalid(
        "tags",
        format!("{bad} is not an axe-core tag such as wcag2aa or best-practice"),
      ));
    }
    normalize(&mut self.ignore_rules);
    if self.ignore_rules.len() > MAX_IGNORED {
      return Err(invalid("ignoreRules", format!("at most {MAX_IGNORED} rules")));
    }
    if let Some(bad) = self
      .ignore_rules
      .iter()
      .find(|rule| !is_name(rule, b"-") || rule.bytes().any(|b| b.is_ascii_uppercase()))
    {
      return Err(invalid(
        "ignoreRules",
        format!("{bad} is not an axe-core rule id such as color-contrast"),
      ));
    }
    for (field, selectors) in [("include", &mut self.include), ("exclude", &mut self.exclude)] {
      normalize(selectors);
      if selectors.len() > MAX_SELECTORS {
        return Err(invalid(field, format!("at most {MAX_SELECTORS} selectors")));
      }
      if selectors
        .iter()
        .any(|selector| selector.len() > MAX_SELECTOR_LEN || selector.chars().any(char::is_control))
      {
        return Err(invalid(
          field,
          format!("a CSS selector is one line of at most {MAX_SELECTOR_LEN} characters"),
        ));
      }
    }
    normalize(&mut self.disable_rules);
    if self.disable_rules.len() > MAX_IGNORED {
      return Err(invalid("disableRules", format!("at most {MAX_IGNORED} rules")));
    }
    if let Some(bad) = self
      .disable_rules
      .iter()
      .find(|rule| !is_name(rule, b"-") || rule.bytes().any(|b| b.is_ascii_uppercase()))
    {
      return Err(invalid(
        "disableRules",
        format!("{bad} is not an axe-core rule id such as color-contrast"),
      ));
    }
    if let Some(minimums) = self.page_quality
      && [minimums.seo, minimums.best_practices, minimums.security]
        .into_iter()
        .flatten()
        .any(|score| score > 100)
    {
      return Err(invalid(
        "pageQuality",
        "a minimum score is between 0 and 100".to_owned(),
      ));
    }
    Ok(())
  }

  /// Why `audit` fails this check, or `None` when it passes.
  #[must_use]
  pub fn judge(&self, audit: &AccessibilityAudit) -> Option<String> {
    let mut broken: Vec<String> = Impact::ALL
      .into_iter()
      .filter_map(|impact| {
        let max = self.max_violations.get(impact)?;
        let count = audit.counts.get(impact);
        (count > max).then(|| {
          let noun = if count == 1 { "violation" } else { "violations" };
          format!("{count} {} {noun}, over the limit of {max}", impact.as_str())
        })
      })
      .collect();
    if let (Some(minimums), Some(quality)) = (self.page_quality, &audit.page_quality) {
      for (label, minimum, score) in [
        ("SEO", minimums.seo, quality.seo),
        ("best practices", minimums.best_practices, quality.best_practices),
        ("security", minimums.security, quality.security),
      ] {
        if let (Some(minimum), Some(score)) = (minimum, score)
          && score < minimum
        {
          broken.push(format!("{label} score {score} under the minimum of {minimum}"));
        }
      }
    }
    (!broken.is_empty()).then(|| broken.join("; "))
  }
}

/// Violated rules at each impact, ignored rules left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ImpactCounts {
  pub critical: u32,
  pub serious: u32,
  pub moderate: u32,
  pub minor: u32,
}

impl ImpactCounts {
  #[must_use]
  pub const fn get(&self, impact: Impact) -> u32 {
    match impact {
      Impact::Critical => self.critical,
      Impact::Serious => self.serious,
      Impact::Moderate => self.moderate,
      Impact::Minor => self.minor,
    }
  }

  #[must_use]
  pub fn of(violations: &[AccessibilityViolation]) -> Self {
    let mut counts = Self::default();
    for impact in violations.iter().filter_map(|v| v.impact) {
      let slot = match impact {
        Impact::Critical => &mut counts.critical,
        Impact::Serious => &mut counts.serious,
        Impact::Moderate => &mut counts.moderate,
        Impact::Minor => &mut counts.minor,
      };
      *slot += 1;
    }
    counts
  }
}

/// One element a rule failed on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityNode {
  /// CSS selectors locating the element, outermost frame first.
  pub target: Vec<String>,
  /// The element's HTML, cut to its first characters.
  pub html: String,
  /// What to fix, in axe-core's words.
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub failure_summary: String,
}

/// A rule the page violates, with the elements behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityViolation {
  pub id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub impact: Option<Impact>,
  pub help: String,
  pub help_url: String,
  /// The standards the rule belongs to (`wcag2a`, `best-practice`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tags: Vec<String>,
  /// Every element that failed, of which `nodes` holds the first.
  pub node_count: u32,
  pub nodes: Vec<AccessibilityNode>,
}

/// A rule axe-core could not settle without a person looking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityReview {
  pub id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub impact: Option<Impact>,
  pub help: String,
  pub help_url: String,
  pub node_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum QualityCategory {
  Seo,
  BestPractices,
}

/// One element a page-quality audit objected to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageQualityItem {
  pub selector: String,
  /// The element's opening tag.
  pub snippet: String,
  /// The offending link text, the two aspect ratios, the size it should
  /// have been.
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub detail: String,
}

/// One of Lighthouse's SEO or best-practices audits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageQualityAudit {
  /// Lighthouse's own id, such as `meta-description`.
  pub id: String,
  pub category: QualityCategory,
  /// Lighthouse's title for the state the audit is in.
  pub title: String,
  pub passed: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub explanation: Option<String>,
  pub item_count: u32,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub items: Vec<PageQualityItem>,
  /// Lighthouse display mode (`binary`, `informative`, `not-applicable`, or `manual`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub score_display_mode: Option<String>,
  /// Documentation URL explaining how to resolve failures.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub help_url: Option<String>,
}

impl PageQualityAudit {
  /// Whether this audit belongs in the binary category score denominator.
  ///
  /// `informative`, `not-applicable` / `notApplicable`, and `manual` audits are
  /// excluded so advisory or non-applicable Lighthouse audits never skew scores.
  #[must_use]
  pub fn is_scored(&self) -> bool {
    !self.score_display_mode.as_deref().is_some_and(|mode| {
      mode.eq_ignore_ascii_case("informative")
        || mode.eq_ignore_ascii_case("not-applicable")
        || mode.eq_ignore_ascii_case("notApplicable")
        || mode.eq_ignore_ascii_case("manual")
    })
  }

  /// Whether this audit is advisory (`informative`).
  #[must_use]
  pub fn is_informative(&self) -> bool {
    self
      .score_display_mode
      .as_deref()
      .is_some_and(|mode| mode.eq_ignore_ascii_case("informative"))
  }

  /// Whether this audit is one of Lighthouse's five Trust-and-Safety security header checks.
  #[must_use]
  pub fn is_security_audit(&self) -> bool {
    SECURITY_AUDIT_IDS.contains(&self.id.as_str())
  }
}

/// The page-quality audits and 0–100 Lighthouse category scores.
///
/// Preserves ferridriver's official weighted category scores when present, and
/// falls back to computing unweighted scores over binary audits otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageQualityResult {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub seo: Option<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub best_practices: Option<u8>,
  /// Advisory 0–100 score across the five security header checks.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub security: Option<u8>,
  pub audits: Vec<PageQualityAudit>,
}

impl PageQualityResult {
  /// Preserve official weighted category scores reported by ferridriver.
  ///
  /// When `security` is absent from `scores` but informative security header
  /// audits are present, computes the advisory security score as a fallback.
  #[must_use]
  pub fn with_scores(
    audits: Vec<PageQualityAudit>,
    seo: Option<u8>,
    best_practices: Option<u8>,
    security: Option<u8>,
  ) -> Self {
    let security = security.or_else(|| compute_security_score(&audits));
    Self {
      seo: seo.map(|s| s.min(100)),
      best_practices: best_practices.map(|s| s.min(100)),
      security: security.map(|s| s.min(100)),
      audits,
    }
  }

  /// Fallback category scoring when ferridriver does not emit explicit `scores`.
  ///
  /// Excludes `informative`, `not-applicable` / `notApplicable`, and `manual`
  /// audits from the SEO and best-practices denominators.
  #[must_use]
  pub fn scored(audits: Vec<PageQualityAudit>) -> Self {
    let score = |category: QualityCategory| {
      let ran: Vec<&PageQualityAudit> = audits
        .iter()
        .filter(|a| a.category == category && a.is_scored())
        .collect();
      if ran.is_empty() {
        return None;
      }
      let passed = ran.iter().filter(|a| a.passed).count();
      u8::try_from((passed * 100 + ran.len() / 2) / ran.len()).ok()
    };
    let security = compute_security_score(&audits);
    Self {
      seo: score(QualityCategory::Seo),
      best_practices: score(QualityCategory::BestPractices),
      security,
      audits,
    }
  }
}

fn compute_security_score(audits: &[PageQualityAudit]) -> Option<u8> {
  let security_audits: Vec<&PageQualityAudit> = audits
    .iter()
    .filter(|a| a.is_informative() && a.is_security_audit())
    .collect();
  if security_audits.is_empty() {
    return None;
  }
  let passed = security_audits.iter().filter(|a| a.passed).count();
  u8::try_from((passed * 100 + security_audits.len() / 2) / security_audits.len()).ok()
}

/// What an accessibility run found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityAudit {
  /// The engine and its version, such as `axe-core/4.12.1`.
  pub engine: String,
  /// Where the page ended up, after redirects.
  pub url: String,
  /// The tags the audit ran; empty when it ran every rule.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tags: Vec<String>,
  pub counts: ImpactCounts,
  /// Worst first, then by how many elements failed.
  pub violations: Vec<AccessibilityViolation>,
  /// Rules the check ignores that the page violates.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ignored: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub needs_review: Vec<AccessibilityReview>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_quality: Option<PageQualityResult>,
  /// Weighted 0–100 Lighthouse 13.7.0 accessibility category score.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lighthouse_score: Option<u8>,
}

/// Rule order for a report: worst impact first, then most elements.
pub fn sort_violations(violations: &mut [AccessibilityViolation]) {
  violations.sort_by_key(|v| (v.impact.unwrap_or(Impact::Minor), std::cmp::Reverse(v.node_count)));
}

/// One element of one rule, as the run page marks it new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityNodeRef {
  pub rule: String,
  pub target: Vec<String>,
}

/// What changed in the audit since the last pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityDiff {
  /// Rules violated now that the last pass did not violate.
  pub new_rules: Vec<String>,
  /// Rules the last pass violated that this run does not.
  pub fixed_rules: Vec<String>,
  /// Elements failing a rule both runs violate that the last pass did not
  /// list. Only rules whose every element the last pass kept are compared,
  /// so an element cut from its list is never mistaken for a new one.
  pub new_nodes: Vec<AccessibilityNodeRef>,
}

#[must_use]
pub fn diff(now: &AccessibilityAudit, before: &AccessibilityAudit) -> AccessibilityDiff {
  let find = |audit: &AccessibilityAudit, id: &str| audit.violations.iter().find(|v| v.id == id).cloned();
  let mut result = AccessibilityDiff::default();
  for rule in &now.violations {
    let Some(previous) = find(before, &rule.id) else {
      result.new_rules.push(rule.id.clone());
      continue;
    };
    if usize::try_from(previous.node_count).is_ok_and(|count| count > previous.nodes.len()) {
      continue;
    }
    for node in &rule.nodes {
      if !previous.nodes.iter().any(|old| old.target == node.target) {
        result.new_nodes.push(AccessibilityNodeRef {
          rule: rule.id.clone(),
          target: node.target.clone(),
        });
      }
    }
  }
  result.fixed_rules = before
    .violations
    .iter()
    .filter(|old| find(now, &old.id).is_none())
    .map(|old| old.id.clone())
    .collect();
  result
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::check::CheckConfig;
  use crate::text::clip;

  fn violation(id: &str, impact: Impact, targets: &[&str], node_count: u32) -> AccessibilityViolation {
    AccessibilityViolation {
      id: id.into(),
      impact: Some(impact),
      help: String::new(),
      help_url: String::new(),
      tags: vec![],
      node_count,
      nodes: targets
        .iter()
        .map(|t| AccessibilityNode {
          target: vec![(*t).into()],
          html: String::new(),
          failure_summary: String::new(),
        })
        .collect(),
    }
  }

  fn audit(violations: Vec<AccessibilityViolation>) -> AccessibilityAudit {
    AccessibilityAudit {
      counts: ImpactCounts::of(&violations),
      violations,
      ..AccessibilityAudit::default()
    }
  }

  fn config(value: &serde_json::Value) -> Result<CheckConfig, ConfigError> {
    let mut config: CheckConfig =
      serde_json::from_value(serde_json::json!({ "kind": "accessibility", "config": value })).unwrap();
    config.validate().map(|()| config)
  }

  fn a11y(config: &CheckConfig) -> &AccessibilityConfig {
    let CheckConfig::Accessibility(config) = config else {
      panic!("not an accessibility check")
    };
    config
  }

  #[test]
  fn defaults_to_wcag_21_aa_with_no_critical_or_serious_violations() {
    let checked = config(&serde_json::json!({ "url": "https://example.com/" })).unwrap();
    let defaults = a11y(&checked);
    assert_eq!(defaults.tags, ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]);
    assert_eq!(defaults.max_violations.critical, Some(0));
    assert_eq!(defaults.max_violations.serious, Some(0));
    assert_eq!(defaults.max_violations.moderate, None);
    assert!(defaults.page_quality.is_none());
    let round = CheckConfig::from_parts(crate::CheckKind::Accessibility, checked.body()).unwrap();
    assert_eq!(round, checked);
    assert!(checked.references().is_empty());
  }

  #[test]
  fn normalizes_tags_and_ignored_rules() {
    let checked = config(&serde_json::json!({
      "url": "https://example.com/", "device": " ", "tags": ["best-practice", " wcag2aa ", "wcag2aa", ""],
      "ignoreRules": ["color-contrast", "color-contrast"], "pageQuality": { "seo": 90 }
    }))
    .unwrap();
    let normalized = a11y(&checked);
    assert_eq!(normalized.tags, ["best-practice", "wcag2aa"]);
    assert_eq!(normalized.ignore_rules, ["color-contrast"]);
    assert_eq!(normalized.device, None);
  }

  #[test]
  fn refuses_what_cannot_run() {
    let bad = [
      (serde_json::json!({ "url": "ftp://example.com/" }), "config.url"),
      (
        serde_json::json!({ "url": "https://example.com/", "viewport": { "width": 10, "height": 800 } }),
        "config.viewport",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "tags": ["wcag 2aa"] }),
        "config.tags",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "ignoreRules": ["Color-Contrast"] }),
        "config.ignoreRules",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "pageQuality": { "bestPractices": 101 } }),
        "config.pageQuality",
      ),
      (
        serde_json::json!({ "url": "https://example.com/", "pageQuality": { "security": 101 } }),
        "config.pageQuality",
      ),
    ];
    for (value, field) in bad {
      let error = config(&value).unwrap_err();
      assert_eq!(error.field().as_deref(), Some(field), "{value}: {error}");
    }
  }

  #[test]
  fn judges_violations_by_impact_and_scores_by_minimum() {
    let checked = config(&serde_json::json!({
      "url": "https://example.com/", "maxViolations": { "critical": 0, "moderate": 1 },
      "pageQuality": { "seo": 90 }
    }))
    .unwrap();
    let rules = a11y(&checked);
    let mut found = audit(vec![
      violation("image-alt", Impact::Critical, &["img"], 1),
      violation("button-name", Impact::Critical, &["button"], 1),
      violation("region", Impact::Moderate, &["p"], 1),
      violation("color-contrast", Impact::Serious, &["a"], 1),
    ]);
    assert_eq!(
      rules.judge(&found).unwrap(),
      "2 critical violations, over the limit of 0",
      "serious has no limit here and one moderate is allowed"
    );
    found.violations.retain(|v| v.impact != Some(Impact::Critical));
    found.counts = ImpactCounts::of(&found.violations);
    assert_eq!(rules.judge(&found), None);
    found.page_quality = Some(PageQualityResult {
      seo: Some(75),
      best_practices: Some(40),
      security: None,
      audits: vec![],
    });
    assert_eq!(
      rules.judge(&found).unwrap(),
      "SEO score 75 under the minimum of 90",
      "a category without a minimum is reported, not judged"
    );

    // Enforcing minimum security score alongside SEO and best practices.
    let strict = config(&serde_json::json!({
      "url": "https://example.com/",
      "pageQuality": { "seo": 80, "bestPractices": 90, "security": 80 }
    }))
    .unwrap();
    let strict_rules = a11y(&strict);
    let mut clean = audit(vec![]);
    clean.page_quality = Some(PageQualityResult {
      seo: Some(85),
      best_practices: Some(95),
      security: Some(60),
      audits: vec![],
    });
    assert_eq!(
      strict_rules.judge(&clean).unwrap(),
      "security score 60 under the minimum of 80"
    );
    clean.page_quality.as_mut().unwrap().security = Some(80);
    assert_eq!(strict_rules.judge(&clean), None);
  }

  #[test]
  fn scores_count_the_audits_that_applied() {
    let audit = |id: &str, category, passed, mode: Option<&str>| PageQualityAudit {
      id: id.into(),
      category,
      title: String::new(),
      passed,
      explanation: None,
      item_count: 0,
      items: vec![],
      score_display_mode: mode.map(str::to_owned),
      help_url: None,
    };
    let result = PageQualityResult::scored(vec![
      audit("meta-description", QualityCategory::Seo, false, None),
      audit("canonical", QualityCategory::Seo, true, Some("binary")),
      audit("link-text", QualityCategory::Seo, true, Some("binary")),
      audit("structured-data", QualityCategory::Seo, false, Some("informative")),
      audit("hreflang", QualityCategory::Seo, true, Some("not-applicable")),
      audit("robots-txt", QualityCategory::Seo, true, Some("notApplicable")),
      audit("manual-check", QualityCategory::Seo, false, Some("manual")),
      audit("doctype", QualityCategory::BestPractices, true, Some("binary")),
      audit("csp-xss", QualityCategory::BestPractices, false, Some("informative")),
      audit("has-hsts", QualityCategory::BestPractices, true, Some("informative")),
    ]);
    // 2 of 3 binary SEO audits passed -> 67; informative/N/A/manual excluded.
    assert_eq!(result.seo, Some(67));
    // Only binary `doctype` counts for Best Practices -> 100; security advisories excluded.
    assert_eq!(result.best_practices, Some(100));
    // 1 of 2 informative security header audits passed -> 50.
    assert_eq!(result.security, Some(50));
  }

  #[test]
  fn with_scores_preserves_official_weighted_scores_and_legacy_json_deserializes() {
    let audit = PageQualityAudit {
      id: "is-crawlable".into(),
      category: QualityCategory::Seo,
      title: "Page isn't blocked from indexing".into(),
      passed: false,
      explanation: Some("Blocked by robots meta".into()),
      item_count: 0,
      items: vec![],
      score_display_mode: Some("binary".into()),
      help_url: Some("https://developer.chrome.com/docs/lighthouse/seo/is-crawlable/".into()),
    };
    let result = PageQualityResult::with_scores(vec![audit], Some(58), Some(92), Some(80));
    assert_eq!(
      (result.seo, result.best_practices, result.security),
      (Some(58), Some(92), Some(80))
    );
    assert_eq!(
      result.audits[0].help_url.as_deref(),
      Some("https://developer.chrome.com/docs/lighthouse/seo/is-crawlable/")
    );

    // Persisted pre-PR #31 JSON without scoreDisplayMode, helpUrl, security, or lighthouseScore still deserializes.
    let legacy_json = serde_json::json!({
      "engine": "axe-core/4.12.1",
      "url": "https://example.com/",
      "counts": { "critical": 0, "serious": 0, "moderate": 0, "minor": 0 },
      "violations": [],
      "pageQuality": {
        "seo": 100,
        "bestPractices": 100,
        "audits": [
          { "id": "doctype", "category": "best_practices", "title": "Doctype", "passed": true, "itemCount": 0 }
        ]
      }
    });
    let parsed: AccessibilityAudit = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(parsed.lighthouse_score, None);
    let pq = parsed.page_quality.unwrap();
    assert_eq!((pq.seo, pq.best_practices, pq.security), (Some(100), Some(100), None));
    assert_eq!(pq.audits[0].score_display_mode, None);
    assert_eq!(pq.audits[0].help_url, None);

    // When explicit `scores` omits `security`, `with_scores` derives it from the informative security audits.
    let security_audits: Vec<PageQualityAudit> = SECURITY_AUDIT_IDS
      .iter()
      .enumerate()
      .map(|(idx, id)| PageQualityAudit {
        id: (*id).into(),
        category: QualityCategory::BestPractices,
        title: (*id).into(),
        passed: idx < 4,
        explanation: None,
        item_count: 0,
        items: vec![],
        score_display_mode: Some("informative".into()),
        help_url: None,
      })
      .collect();
    let derived = PageQualityResult::with_scores(security_audits, Some(92), Some(100), None);
    assert_eq!(
      (derived.seo, derived.best_practices, derived.security),
      (Some(92), Some(100), Some(80))
    );
  }

  #[test]
  fn validates_include_exclude_and_disable_rules() {
    let checked = config(&serde_json::json!({
      "url": "https://example.com/",
      "include": [" main ", "#app", "main", ""],
      "exclude": [".ads ", ".ads"],
      "disableRules": ["color-contrast", " color-contrast "]
    }))
    .unwrap();
    let cfg = a11y(&checked);
    assert_eq!(cfg.include, ["main", "#app"]);
    assert_eq!(cfg.exclude, [".ads"]);
    assert_eq!(cfg.disable_rules, ["color-contrast"]);

    let bad_disable = config(&serde_json::json!({
      "url": "https://example.com/",
      "disableRules": ["Color-Contrast"]
    }))
    .unwrap_err();
    assert_eq!(bad_disable.field().as_deref(), Some("config.disableRules"));

    let bad_include = config(&serde_json::json!({
      "url": "https://example.com/",
      "include": ["main\n#app"]
    }))
    .unwrap_err();
    assert_eq!(bad_include.field().as_deref(), Some("config.include"));

    let bad_exclude = config(&serde_json::json!({
      "url": "https://example.com/",
      "exclude": [".ads\t.banner"]
    }))
    .unwrap_err();
    assert_eq!(bad_exclude.field().as_deref(), Some("config.exclude"));
  }

  #[test]
  fn sorts_worst_first_and_clips_long_html() {
    let mut rules = vec![
      violation("minor", Impact::Minor, &[], 9),
      violation("serious-few", Impact::Serious, &[], 1),
      violation("critical", Impact::Critical, &[], 1),
      violation("serious-many", Impact::Serious, &[], 4),
    ];
    sort_violations(&mut rules);
    let order: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(order, ["critical", "serious-many", "serious-few", "minor"]);
    let long = "é".repeat(MAX_SNIPPET_CHARS + 10);
    assert_eq!(clip(&long, MAX_SNIPPET_CHARS).chars().count(), MAX_SNIPPET_CHARS + 1);
    assert_eq!(clip("<img>", MAX_SNIPPET_CHARS), "<img>");
  }

  #[test]
  fn names_new_rules_and_new_elements_since_the_last_pass() {
    let before = audit(vec![
      violation("color-contrast", Impact::Serious, &["a.one"], 1),
      violation("region", Impact::Moderate, &["p"], 1),
      violation("link-name", Impact::Serious, &["a.x"], 30),
    ]);
    let now = audit(vec![
      violation("image-alt", Impact::Critical, &["img"], 1),
      violation("color-contrast", Impact::Serious, &["a.one", "a.two"], 2),
      violation("link-name", Impact::Serious, &["a.y"], 30),
    ]);
    let changes = diff(&now, &before);
    assert_eq!(changes.new_rules, ["image-alt"]);
    assert_eq!(changes.fixed_rules, ["region"]);
    assert_eq!(
      changes.new_nodes,
      [AccessibilityNodeRef {
        rule: "color-contrast".into(),
        target: vec!["a.two".into()],
      }],
      "link-name's list was cut, so its elements are not compared"
    );
  }
}
