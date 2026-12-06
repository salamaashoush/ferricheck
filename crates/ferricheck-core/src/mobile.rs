//! Managed mobile runner capabilities and target routing types for Android
//! emulators and iOS simulators driven by `ferridriver`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_MODEL_LEN: usize = 128;
const MAX_OS_VERSION_LEN: usize = 64;

/// Mobile operating system supported by managed `ferridriver` runners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MobilePlatform {
  Android,
  Ios,
}

impl MobilePlatform {
  /// Wire representation of the mobile platform.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Android => "android",
      Self::Ios => "ios",
    }
  }
}

/// Mobile device capability advertised by a runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeviceCapability {
  pub platform: MobilePlatform,
  /// Device / AVD / simulator model name (e.g. `"pixel_7"`, `"iPhone 16"`).
  pub model: String,
  /// OS version or Android API level (e.g. `"35"`, `"18.2"`).
  pub os_version: String,
  /// Maximum concurrent device slots this runner supports for this capability.
  pub max_slots: u32,
  /// Currently free device slots available to claim new work.
  pub available_slots: u32,
  /// `true` for managed emulators/simulators, `false` for physical devices.
  pub emulator: bool,
}

impl DeviceCapability {
  /// Validates field lengths, character sets, and slot bounds.
  pub fn validate(&self) -> Result<(), MobileValidationError> {
    validate_model(&self.model)?;
    validate_os_version(&self.os_version)?;
    if self.max_slots == 0 {
      return Err(MobileValidationError::Slots("max_slots must be at least 1".to_owned()));
    }
    if self.available_slots > self.max_slots {
      return Err(MobileValidationError::Slots(format!(
        "available_slots ({}) cannot exceed max_slots ({})",
        self.available_slots, self.max_slots
      )));
    }
    Ok(())
  }
}

/// Mobile device requirement declared by a check or browser session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MobileTarget {
  pub platform: MobilePlatform,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub os_version: Option<String>,
}

impl MobileTarget {
  /// Validates optional model and OS version selectors.
  pub fn validate(&self) -> Result<(), MobileValidationError> {
    if let Some(model) = &self.model {
      validate_model(model)?;
    }
    if let Some(version) = &self.os_version {
      validate_os_version(version)?;
    }
    Ok(())
  }
}

/// Validation errors for mobile capabilities and targets.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MobileValidationError {
  #[error("invalid mobile model: {0}")]
  Model(String),
  #[error("invalid mobile os_version: {0}")]
  OsVersion(String),
  #[error("invalid mobile slot configuration: {0}")]
  Slots(String),
}

/// Returns `true` iff at least one advertised `DeviceCapability` can satisfy
/// `target` right now with a free slot.
#[must_use]
pub fn matches_target(capabilities: &[DeviceCapability], target: &MobileTarget) -> bool {
  select_capability(capabilities, target).is_some()
}

/// Deterministically selects the best available [`DeviceCapability`] matching
/// `target`, breaking ties by highest `available_slots` and then
/// lexicographically smallest `(model, os_version)`.
#[must_use]
pub fn select_capability<'a>(
  capabilities: &'a [DeviceCapability],
  target: &MobileTarget,
) -> Option<&'a DeviceCapability> {
  if target.validate().is_err() {
    return None;
  }
  capabilities
    .iter()
    .filter(|cap| capability_matches(cap, target))
    .min_by(|a, b| {
      b.available_slots
        .cmp(&a.available_slots)
        .then_with(|| a.model.to_ascii_lowercase().cmp(&b.model.to_ascii_lowercase()))
        .then_with(|| a.os_version.cmp(&b.os_version))
    })
}

fn capability_matches(cap: &DeviceCapability, target: &MobileTarget) -> bool {
  if cap.validate().is_err() {
    return false;
  }
  if cap.platform != target.platform || cap.available_slots == 0 {
    return false;
  }
  if let Some(requested_model) = &target.model {
    let req = requested_model.trim();
    if !cap.model.trim().eq_ignore_ascii_case(req) {
      return false;
    }
  }
  if let Some(requested_version) = &target.os_version
    && !os_version_matches(cap.os_version.trim(), requested_version.trim())
  {
    return false;
  }
  true
}

/// Matches an advertised `os_version` against a requested `target_version`:
/// either an exact match (case-insensitive) or a dot-boundary prefix match
/// (e.g. target `"18"` matches `"18.2"`, while `"18"` does not match `"180"`
/// and `"18.1"` does not match `"18.2"`).
fn os_version_matches(available: &str, requested: &str) -> bool {
  if available.eq_ignore_ascii_case(requested) {
    return true;
  }
  if available.len() > requested.len()
    && available.as_bytes()[requested.len()] == b'.'
    && available[..requested.len()].eq_ignore_ascii_case(requested)
  {
    return true;
  }
  false
}

fn validate_model(model: &str) -> Result<(), MobileValidationError> {
  let trimmed = model.trim();
  if trimmed.is_empty() {
    return Err(MobileValidationError::Model("model must not be empty".to_owned()));
  }
  if trimmed.len() > MAX_MODEL_LEN {
    return Err(MobileValidationError::Model(format!(
      "model exceeds {MAX_MODEL_LEN} characters"
    )));
  }
  if !trimmed.chars().all(|c| matches!(c, '\x20'..='\x7E')) {
    return Err(MobileValidationError::Model(
      "model must contain only printable ASCII characters".to_owned(),
    ));
  }
  Ok(())
}

fn validate_os_version(version: &str) -> Result<(), MobileValidationError> {
  let trimmed = version.trim();
  if trimmed.is_empty() {
    return Err(MobileValidationError::OsVersion(
      "os_version must not be empty".to_owned(),
    ));
  }
  if trimmed.len() > MAX_OS_VERSION_LEN {
    return Err(MobileValidationError::OsVersion(format!(
      "os_version exceeds {MAX_OS_VERSION_LEN} characters"
    )));
  }
  if !trimmed
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
  {
    return Err(MobileValidationError::OsVersion(
      "os_version must contain only ASCII alphanumeric, '.', '-', or '_'".to_owned(),
    ));
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn android_pixel(version: &str, max_slots: u32, available_slots: u32) -> DeviceCapability {
    DeviceCapability {
      platform: MobilePlatform::Android,
      model: "pixel_7".to_owned(),
      os_version: version.to_owned(),
      max_slots,
      available_slots,
      emulator: true,
    }
  }

  fn ios_iphone(model: &str, version: &str, max_slots: u32, available_slots: u32) -> DeviceCapability {
    DeviceCapability {
      platform: MobilePlatform::Ios,
      model: model.to_owned(),
      os_version: version.to_owned(),
      max_slots,
      available_slots,
      emulator: true,
    }
  }

  #[test]
  fn matches_exact_model_and_os_version() {
    let caps = vec![android_pixel("35", 2, 1), ios_iphone("iPhone 16", "18.2", 2, 2)];

    let exact_android = MobileTarget {
      platform: MobilePlatform::Android,
      model: Some("Pixel_7".to_owned()),
      os_version: Some("35".to_owned()),
    };
    assert!(matches_target(&caps, &exact_android));

    let exact_ios = MobileTarget {
      platform: MobilePlatform::Ios,
      model: Some("iPhone 16".to_owned()),
      os_version: Some("18.2".to_owned()),
    };
    assert!(matches_target(&caps, &exact_ios));

    let major_ios = MobileTarget {
      platform: MobilePlatform::Ios,
      model: Some("iPhone 16".to_owned()),
      os_version: Some("18".to_owned()),
    };
    assert!(matches_target(&caps, &major_ios));
  }

  #[test]
  fn rejects_platform_model_and_os_version_mismatches() {
    let caps = vec![android_pixel("35", 2, 2), ios_iphone("iPhone 16", "18.2", 2, 2)];

    assert!(!matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Android,
        model: Some("pixel_8".to_owned()),
        os_version: Some("35".to_owned()),
      }
    ));
    assert!(!matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Android,
        model: Some("pixel_7".to_owned()),
        os_version: Some("34".to_owned()),
      }
    ));
    assert!(!matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Ios,
        model: Some("iPhone 16".to_owned()),
        os_version: Some("18.1".to_owned()),
      }
    ));
    assert!(!matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Ios,
        model: Some("pixel_7".to_owned()),
        os_version: None,
      }
    ));
    // Prefix must respect dot boundary ("1" must not match "18.2").
    assert!(!matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Ios,
        model: None,
        os_version: Some("1".to_owned()),
      }
    ));
  }

  #[test]
  fn rejects_zero_available_slots_and_invalid_capabilities() {
    let exhausted = vec![android_pixel("35", 2, 0)];
    let target = MobileTarget {
      platform: MobilePlatform::Android,
      model: Some("pixel_7".to_owned()),
      os_version: Some("35".to_owned()),
    };
    assert!(!matches_target(&exhausted, &target));

    let invalid_slots = vec![android_pixel("35", 1, 3)];
    assert!(invalid_slots[0].validate().is_err());
    assert!(!matches_target(&invalid_slots, &target));
  }

  #[test]
  fn selects_capability_deterministically_by_free_slots_then_model() {
    let caps = vec![
      ios_iphone("iPhone 16 Pro", "18.2", 4, 2),
      ios_iphone("iPhone 15", "18.2", 4, 2),
      ios_iphone("iPhone 16", "18.2", 4, 3),
    ];
    let any_ios = MobileTarget {
      platform: MobilePlatform::Ios,
      model: None,
      os_version: Some("18".to_owned()),
    };
    let picked = select_capability(&caps, &any_ios).unwrap();
    assert_eq!(picked.model, "iPhone 16");

    let tied = vec![
      ios_iphone("iPhone 16 Pro", "18.2", 4, 2),
      ios_iphone("iPhone 15", "18.2", 4, 2),
    ];
    assert_eq!(select_capability(&tied, &any_ios).unwrap().model, "iPhone 15");
  }

  #[test]
  fn validates_target_and_capability_fields() {
    let empty_model = MobileTarget {
      platform: MobilePlatform::Android,
      model: Some("   ".to_owned()),
      os_version: None,
    };
    assert!(matches!(empty_model.validate(), Err(MobileValidationError::Model(_))));

    let bad_version = MobileTarget {
      platform: MobilePlatform::Ios,
      model: Some("iPhone 16".to_owned()),
      os_version: Some("18.2\nmalicious".to_owned()),
    };
    assert!(matches!(
      bad_version.validate(),
      Err(MobileValidationError::OsVersion(_))
    ));
  }
}
