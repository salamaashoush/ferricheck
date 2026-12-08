//! Visual comparisons: what a job needs to compare its screenshots against
//! baselines ferricheck keeps, and what a worker reports about each
//! `toHaveScreenshot` it saw.
//!
//! ferridriver judges each screenshot and writes a record of it on the
//! test's outcome (`outcome.snapshots`, with the images as attachments).
//! The worker keeps the images in the organization's blob store, by
//! digest, and forwards one [`VisualRecord`] per screenshot beside the
//! event, so the control plane never opens an image to record a result.

use serde::{Deserialize, Serialize};

/// The most masked selectors a check may carry.
pub const MAX_MASKS: usize = 32;
const MAX_SELECTOR: usize = 512;
/// The most rectangular ignore regions a single visual snapshot may carry.
pub const MAX_IGNORE_REGIONS: usize = 32;
const MAX_IGNORE_REASON: usize = 200;

/// A rectangular pixel region ignored during visual diff comparisons, in
/// native image pixel coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IgnoreRegion {
  pub x: u32,
  pub y: u32,
  pub width: u32,
  pub height: u32,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
}

impl IgnoreRegion {
  /// Validates dimensions and normalizes the optional reason text.
  pub fn validate(&mut self, index: usize) -> Result<(), (String, String)> {
    if self.width == 0 || self.height == 0 {
      return Err((
        format!("regions[{index}]"),
        "width and height must both be greater than 0".to_owned(),
      ));
    }
    if let Some(reason) = self.reason.take() {
      let trimmed = reason.trim();
      if !trimmed.is_empty() {
        if trimmed.chars().count() > MAX_IGNORE_REASON {
          return Err((
            format!("regions[{index}].reason"),
            format!("reason must be at most {MAX_IGNORE_REASON} characters"),
          ));
        }
        self.reason = Some(trimmed.to_owned());
      }
    }
    Ok(())
  }
}

/// Validates and normalizes a snapshot's list of pixel ignore regions.
pub fn validate_ignore_regions(regions: &mut [IgnoreRegion]) -> Result<(), (String, String)> {
  if regions.len() > MAX_IGNORE_REGIONS {
    return Err((
      "regions".to_owned(),
      format!("at most {MAX_IGNORE_REGIONS} ignore regions per snapshot"),
    ));
  }
  for (index, region) in regions.iter_mut().enumerate() {
    region.validate(index)?;
  }
  Ok(())
}

/// What a browser check does when a screenshot differs from its baseline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VisualPolicy {
  /// The assertion fails, so the run fails and an incident opens as for
  /// any other failure.
  #[default]
  Alert,
  /// The run passes; the change is recorded for someone to review.
  Record,
}

/// A browser check's defaults for every screenshot its script takes. A
/// call's own options still win over the thresholds; masks add to the
/// call's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VisualOptions {
  #[serde(default)]
  pub policy: VisualPolicy,
  /// Selectors painted over before each screenshot: clocks, ads, avatars.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub mask: Vec<String>,
  /// How different one pixel's colour may be before it counts, 0 to 1
  /// (pixelmatch's YIQ distance). Anti-aliased pixels never count.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub threshold: Option<f64>,
  /// The share of pixels that may differ, 0 to 1.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_diff_pixel_ratio: Option<f64>,
  /// How many pixels may differ.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_diff_pixels: Option<u64>,
}

impl VisualOptions {
  #[must_use]
  pub fn is_default(&self) -> bool {
    *self == Self::default()
  }

  /// Masks trimmed, blank ones dropped; every value in its range.
  pub fn validate(&mut self) -> Result<(), (String, String)> {
    let invalid = |field: &str, message: &str| Err((format!("config.visual.{field}"), message.to_owned()));
    self.mask = self
      .mask
      .iter()
      .map(|selector| selector.trim().to_owned())
      .filter(|selector| !selector.is_empty())
      .collect();
    if self.mask.len() > MAX_MASKS {
      return invalid("mask", &format!("at most {MAX_MASKS} selectors"));
    }
    if self.mask.iter().any(|selector| selector.len() > MAX_SELECTOR) {
      return invalid("mask", &format!("a selector is at most {MAX_SELECTOR} characters"));
    }
    let fraction = |value: Option<f64>| value.is_some_and(|v| !(0.0..=1.0).contains(&v) || !v.is_finite());
    if fraction(self.threshold) {
      return invalid("threshold", "a colour tolerance between 0 and 1, such as 0.2");
    }
    if fraction(self.max_diff_pixel_ratio) {
      return invalid("maxDiffPixelRatio", "a share of pixels between 0 and 1, such as 0.01");
    }
    Ok(())
  }
}

/// ferridriver's `--update-snapshots` mode for a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SnapshotUpdate {
  /// A missing baseline is written and the test passes; a different one fails.
  Missing,
  /// A missing baseline is written and the test fails; a different one fails.
  Default,
  /// A missing or different baseline is written and the test passes.
  Changed,
}

impl SnapshotUpdate {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Missing => "missing",
      Self::Default => "default",
      Self::Changed => "changed",
    }
  }
}

/// How a job compares its screenshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VisualJob {
  /// Baselines come from ferricheck (`GET /runner/v1/jobs/{job}/baselines`);
  /// otherwise the suite's own files hold them.
  pub managed: bool,
  /// Set when baselines are managed: what ferridriver does with a
  /// screenshot no baseline matches.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub update: Option<SnapshotUpdate>,
}

/// A baseline a worker puts in place before the job runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BaselineFile {
  pub stable_id: String,
  pub name: String,
  /// Relative to the job's baseline directory.
  pub path: String,
  pub digest: String,
  pub size: u64,
  /// Saved pixel ignore regions for this snapshot and browser.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub masks: Vec<IgnoreRegion>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BaselineSet {
  pub baselines: Vec<BaselineFile>,
}

/// What one screenshot comparison found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum VisualStatus {
  /// The screenshot matched its baseline within the thresholds.
  Passed,
  /// It differed from its baseline beyond them.
  Changed,
  /// There was no baseline; the screenshot taken can become one.
  New,
  /// There was no baseline, and no stable screenshot to offer as one.
  Missing,
}

impl VisualStatus {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Passed => "passed",
      Self::Changed => "changed",
      Self::New => "new",
      Self::Missing => "missing",
    }
  }

  /// From the status ferridriver writes on a snapshot record.
  #[must_use]
  pub fn of_ferridriver(status: &str, has_actual: bool) -> Option<Self> {
    Some(match status {
      "passed" => Self::Passed,
      "changed" | "updated" => Self::Changed,
      "written" => Self::New,
      "missing" if has_actual => Self::New,
      "missing" => Self::Missing,
      _ => return None,
    })
  }
}

/// One `toHaveScreenshot` of a finished test attempt, as the worker
/// forwards it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VisualRecord {
  /// The screenshot's name, as the test gave it (`hero.png`).
  pub name: String,
  pub status: VisualStatus,
  /// Where the baseline sits under the job's baseline directory, when
  /// baselines are managed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  /// Where the browser rendered: `linux-x64`, `darwin-arm64`.
  pub platform: String,
  /// The comparison failed its test.
  #[serde(default)]
  pub failed: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub diff_pixels: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub diff_ratio: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub width: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub height: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub threshold: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_diff_pixels: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_diff_pixel_ratio: Option<f64>,
  /// Blob digests of the screenshot taken, the baseline it was compared
  /// with and the image marking their differences.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub actual: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expected: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub diff: Option<String>,
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn options_are_checked_and_masks_trimmed() {
    let mut options = VisualOptions {
      mask: vec![" .clock ".into(), String::new(), "#ad".into()],
      threshold: Some(0.3),
      ..VisualOptions::default()
    };
    options.validate().unwrap();
    assert_eq!(options.mask, [".clock", "#ad"]);
    for bad in [
      VisualOptions {
        threshold: Some(1.5),
        ..VisualOptions::default()
      },
      VisualOptions {
        max_diff_pixel_ratio: Some(-0.1),
        ..VisualOptions::default()
      },
      VisualOptions {
        mask: vec!["x".into(); MAX_MASKS + 1],
        ..VisualOptions::default()
      },
    ] {
      let mut bad = bad;
      assert!(bad.validate().is_err());
    }
    assert!(VisualOptions::default().is_default());
  }

  #[test]
  fn ferridriver_statuses_map_onto_review_statuses() {
    assert_eq!(
      VisualStatus::of_ferridriver("passed", false),
      Some(VisualStatus::Passed)
    );
    assert_eq!(
      VisualStatus::of_ferridriver("updated", true),
      Some(VisualStatus::Changed)
    );
    assert_eq!(VisualStatus::of_ferridriver("written", true), Some(VisualStatus::New));
    assert_eq!(
      VisualStatus::of_ferridriver("missing", false),
      Some(VisualStatus::Missing)
    );
    assert_eq!(VisualStatus::of_ferridriver("other", true), None);
  }

  #[test]
  fn a_record_round_trips_without_its_optional_fields() {
    let record: VisualRecord =
      serde_json::from_value(serde_json::json!({ "name": "hero.png", "status": "new", "platform": "linux-x64" }))
        .unwrap();
    assert_eq!(record.status, VisualStatus::New);
    assert!(!record.failed);
    let back = serde_json::to_value(&record).unwrap();
    assert_eq!(
      back,
      serde_json::json!({ "name": "hero.png", "status": "new", "platform": "linux-x64", "failed": false })
    );
  }

  #[test]
  fn ignore_regions_validate_dimensions_cap_and_reason() {
    let mut regions = vec![IgnoreRegion {
      x: 10,
      y: 20,
      width: 100,
      height: 50,
      reason: Some("  live clock  ".into()),
    }];
    validate_ignore_regions(&mut regions).unwrap();
    assert_eq!(regions[0].reason.as_deref(), Some("live clock"));

    let mut zero_width = vec![IgnoreRegion {
      x: 0,
      y: 0,
      width: 0,
      height: 10,
      reason: None,
    }];
    assert!(validate_ignore_regions(&mut zero_width).is_err());

    let mut zero_height = vec![IgnoreRegion {
      x: 0,
      y: 0,
      width: 10,
      height: 0,
      reason: None,
    }];
    assert!(validate_ignore_regions(&mut zero_height).is_err());

    let mut too_many = vec![
      IgnoreRegion {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
        reason: None,
      };
      MAX_IGNORE_REGIONS + 1
    ];
    assert!(validate_ignore_regions(&mut too_many).is_err());
  }

  #[test]
  fn baseline_file_omits_empty_masks_and_round_trips_regions() {
    let entry = BaselineFile {
      stable_id: "t-1".into(),
      name: "hero.png".into(),
      path: "hero.png".into(),
      digest: "abc".into(),
      size: 42,
      masks: Vec::new(),
    };
    let json_empty = serde_json::to_value(&entry).unwrap();
    assert!(json_empty.get("masks").is_none());

    let mut with_masks = entry;
    with_masks.masks.push(IgnoreRegion {
      x: 12,
      y: 34,
      width: 56,
      height: 78,
      reason: Some("timestamp".into()),
    });
    let json_with = serde_json::to_value(&with_masks).unwrap();
    assert_eq!(json_with["masks"][0]["width"], 56);
    let decoded: BaselineFile = serde_json::from_value(json_with).unwrap();
    assert_eq!(decoded, with_masks);
  }
}
