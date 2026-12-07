//! Managed Android emulator and iOS simulator capability discovery and
//! `ferridriver` TOML instance configuration generation.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use ferricheck_core::mobile::{DeviceCapability, MobilePlatform, MobileTarget, MobileValidationError};
use serde::Deserialize;
use thiserror::Error;
use tokio::process::Command;

/// Default instance name used by [`render_mobile_instance_config`].
pub const DEFAULT_MOBILE_INSTANCE_NAME: &str = "mobile";
/// Default Android AVD model when a target leaves `model` unspecified.
pub const DEFAULT_ANDROID_MODEL: &str = "pixel_7";
/// Default Android API level when a target leaves `os_version` unspecified.
pub const DEFAULT_ANDROID_API_LEVEL: u32 = 35;
/// Default Android browser package used by `ferridriver`.
pub const DEFAULT_ANDROID_PACKAGE: &str = "com.android.chrome";
/// Timeout for non-blocking host SDK/simulator probes.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned while rendering a `ferridriver` mobile instance config.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MobileConfigError {
  #[error("invalid mobile target: {0}")]
  Validation(#[from] MobileValidationError),
  #[error("invalid ferridriver instance name \"{0}\"")]
  InvalidInstanceName(String),
  #[error("invalid Android API level \"{0}\": expected a numeric API level >= 21")]
  InvalidAndroidApiLevel(String),
  #[error("failed to render ferridriver TOML: {0}")]
  Toml(String),
}

/// Non-blocking host capability probe inspecting available Android SDK /
/// emulator installations (`ANDROID_HOME`, `ANDROID_SDK_ROOT`, `ferridriver`
/// cache) and macOS Xcode `xcrun simctl` simulators.
///
/// Always succeeds and returns an empty `Vec` on hosts without mobile SDKs,
/// never failing runner startup.
pub async fn probe_mobile_capabilities() -> Vec<DeviceCapability> {
  let max_slots = std::env::var("FERRICHECK_MOBILE_CONCURRENCY")
    .ok()
    .and_then(|v| v.parse::<u32>().ok())
    .filter(|&n| n > 0)
    .unwrap_or(1);
  probe_mobile_capabilities_with_slots(max_slots).await
}

/// Same as [`probe_mobile_capabilities`], with an explicit per-device slot limit.
pub async fn probe_mobile_capabilities_with_slots(max_slots: u32) -> Vec<DeviceCapability> {
  if max_slots == 0 {
    return Vec::new();
  }
  let (android, ios) = tokio::join!(probe_android_capabilities(max_slots), probe_ios_capabilities(max_slots));
  let mut capabilities = android;
  capabilities.extend(ios);
  capabilities.sort_by(|a, b| {
    a.platform
      .cmp(&b.platform)
      .then_with(|| a.model.cmp(&b.model))
      .then_with(|| a.os_version.cmp(&b.os_version))
  });
  capabilities
}

async fn probe_android_capabilities(max_slots: u32) -> Vec<DeviceCapability> {
  let avd_dir = candidate_android_avd_dir();
  for root in candidate_android_sdk_roots() {
    let caps = discover_android_capabilities(&root, avd_dir.as_deref(), max_slots).await;
    if !caps.is_empty() {
      return caps;
    }
  }
  Vec::new()
}

fn candidate_android_sdk_roots() -> Vec<PathBuf> {
  let mut roots = Vec::new();
  for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
    if let Some(val) = std::env::var_os(var)
      && !val.is_empty()
    {
      roots.push(PathBuf::from(val));
    }
  }
  if let Some(cache) = std::env::var_os("FERRIDRIVER_CACHE_DIR")
    && !cache.is_empty()
  {
    roots.push(PathBuf::from(cache).join("android/sdk"));
  }
  if let Some(home) = home_dir() {
    if cfg!(target_os = "macos") {
      roots.push(home.join("Library/Android/sdk"));
      roots.push(home.join("Library/Caches/ferridriver/android/sdk"));
    } else {
      roots.push(home.join("Android/Sdk"));
      if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
      {
        roots.push(PathBuf::from(xdg).join("ferridriver/android/sdk"));
      }
      roots.push(home.join(".cache/ferridriver/android/sdk"));
    }
  }
  roots
}

fn candidate_android_avd_dir() -> Option<PathBuf> {
  if let Some(val) = std::env::var_os("ANDROID_AVD_HOME")
    && !val.is_empty()
  {
    return Some(PathBuf::from(val));
  }
  home_dir().map(|home| home.join(".android/avd"))
}

fn home_dir() -> Option<PathBuf> {
  std::env::var_os("HOME")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .or_else(|| {
      std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    })
}

/// Discovers Android emulator capabilities from an SDK root and optional AVD
/// directory using non-blocking async filesystem inspection.
pub async fn discover_android_capabilities(
  sdk_root: &Path,
  avd_dir: Option<&Path>,
  max_slots: u32,
) -> Vec<DeviceCapability> {
  if max_slots == 0 || !has_android_emulator(sdk_root).await {
    return Vec::new();
  }

  let mut discovered: BTreeSet<(String, String)> = BTreeSet::new();

  if let Some(avd_root) = avd_dir {
    for pair in read_avd_definitions(avd_root).await {
      discovered.insert(pair);
    }
  }

  for api_level in read_installed_android_api_levels(sdk_root).await {
    let already_has_api = discovered.iter().any(|(_, ver)| ver == &api_level);
    if !already_has_api {
      discovered.insert((DEFAULT_ANDROID_MODEL.to_owned(), api_level));
    }
  }

  discovered
    .into_iter()
    .map(|(model, os_version)| DeviceCapability {
      platform: MobilePlatform::Android,
      model,
      os_version,
      max_slots,
      available_slots: max_slots,
      emulator: true,
    })
    .filter(|cap| cap.validate().is_ok())
    .collect()
}

async fn has_android_emulator(sdk_root: &Path) -> bool {
  let unix_bin = sdk_root.join("emulator/emulator");
  if tokio::fs::metadata(&unix_bin).await.is_ok_and(|m| m.is_file()) {
    return true;
  }
  let win_bin = sdk_root.join("emulator/emulator.exe");
  tokio::fs::metadata(&win_bin).await.is_ok_and(|m| m.is_file())
}

async fn read_installed_android_api_levels(sdk_root: &Path) -> Vec<String> {
  let images_dir = sdk_root.join("system-images");
  let Ok(mut entries) = tokio::fs::read_dir(&images_dir).await else {
    return Vec::new();
  };
  let mut levels = Vec::new();
  while let Ok(Some(entry)) = entries.next_entry().await {
    let Ok(file_type) = entry.file_type().await else {
      continue;
    };
    if !file_type.is_dir() {
      continue;
    }
    let name = entry.file_name();
    if let Some(level) = name.to_str().and_then(|s| s.strip_prefix("android-"))
      && !level.is_empty()
      && level.chars().all(|c| c.is_ascii_digit())
    {
      levels.push(level.to_owned());
    }
  }
  levels.sort();
  levels.dedup();
  levels
}

async fn read_avd_definitions(avd_root: &Path) -> Vec<(String, String)> {
  let Ok(mut entries) = tokio::fs::read_dir(avd_root).await else {
    return Vec::new();
  };
  let mut pairs = Vec::new();
  while let Ok(Some(entry)) = entries.next_entry().await {
    let path = entry.path();
    let is_avd_dir =
      path.extension().and_then(|e| e.to_str()) == Some("avd") && entry.file_type().await.is_ok_and(|t| t.is_dir());
    if !is_avd_dir {
      continue;
    }
    let Ok(config) = tokio::fs::read_to_string(path.join("config.ini")).await else {
      continue;
    };
    let mut model = path
      .file_stem()
      .and_then(|s| s.to_str())
      .map_or_else(|| DEFAULT_ANDROID_MODEL.to_owned(), str::to_owned);
    let mut api_level: Option<String> = None;
    for line in config.lines() {
      let Some((key, val)) = line.split_once('=') else {
        continue;
      };
      let key = key.trim();
      let val = val.trim();
      if key == "hw.device.name" && !val.is_empty() {
        val.clone_into(&mut model);
      } else if key == "image.sysdir.1" {
        api_level = extract_api_level_from_sysdir(val);
      }
    }
    if let Some(level) = api_level {
      pairs.push((model, level));
    }
  }
  pairs
}

fn extract_api_level_from_sysdir(sysdir: &str) -> Option<String> {
  for segment in sysdir.split(['/', '\\']) {
    if let Some(level) = segment.strip_prefix("android-")
      && !level.is_empty()
      && level.chars().all(|c| c.is_ascii_digit())
    {
      return Some(level.to_owned());
    }
  }
  None
}

async fn probe_ios_capabilities(max_slots: u32) -> Vec<DeviceCapability> {
  if !cfg!(target_os = "macos") {
    return Vec::new();
  }
  let mut cmd = Command::new("xcrun");
  cmd
    .args(["simctl", "list", "devices", "available", "-j"])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
  let Ok(child) = cmd.spawn() else {
    return Vec::new();
  };
  let Ok(Ok(output)) = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output()).await else {
    return Vec::new();
  };
  if !output.status.success() {
    return Vec::new();
  }
  parse_simctl_devices_json(&String::from_utf8_lossy(&output.stdout), max_slots)
}

#[derive(Deserialize)]
struct SimctlList {
  #[serde(default)]
  devices: std::collections::BTreeMap<String, Vec<SimctlDevice>>,
}

#[derive(Deserialize)]
struct SimctlDevice {
  name: String,
  #[serde(rename = "isAvailable", default)]
  is_available: bool,
}

/// Parses `xcrun simctl list devices available -j` JSON output into iOS
/// [`DeviceCapability`] records, ignoring non-iOS runtimes and unavailable
/// simulators.
#[must_use]
pub fn parse_simctl_devices_json(json: &str, max_slots: u32) -> Vec<DeviceCapability> {
  if max_slots == 0 {
    return Vec::new();
  }
  let Ok(list) = serde_json::from_str::<SimctlList>(json) else {
    return Vec::new();
  };
  let mut discovered: BTreeSet<(String, String)> = BTreeSet::new();
  for (runtime, devices) in list.devices {
    let Some(version) = parse_ios_runtime_version(&runtime) else {
      continue;
    };
    for device in devices {
      if device.is_available {
        let model = device.name.trim();
        if !model.is_empty() {
          discovered.insert((model.to_owned(), version.clone()));
        }
      }
    }
  }
  discovered
    .into_iter()
    .map(|(model, os_version)| DeviceCapability {
      platform: MobilePlatform::Ios,
      model,
      os_version,
      max_slots,
      available_slots: max_slots,
      emulator: true,
    })
    .filter(|cap| cap.validate().is_ok())
    .collect()
}

fn parse_ios_runtime_version(runtime: &str) -> Option<String> {
  let raw = runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")?;
  let version = raw.replace('-', ".");
  if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
    return None;
  }
  Some(version)
}

/// Renders a valid `ferridriver` TOML `[browser.instances.mobile.device]`
/// configuration block for `target`.
pub fn render_mobile_instance_config(target: &MobileTarget) -> Result<String, MobileConfigError> {
  render_named_mobile_instance_config(DEFAULT_MOBILE_INSTANCE_NAME, target)
}

/// Renders a valid `ferridriver` TOML `[browser.instances.<name>.device]`
/// configuration block for `target` under the given `instance_name`.
pub fn render_named_mobile_instance_config(
  instance_name: &str,
  target: &MobileTarget,
) -> Result<String, MobileConfigError> {
  target.validate()?;
  if instance_name.is_empty()
    || !instance_name
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
  {
    return Err(MobileConfigError::InvalidInstanceName(instance_name.to_owned()));
  }

  let mut device = toml::Table::new();
  let browser_name = match target.platform {
    MobilePlatform::Android => {
      let model = target.model.as_deref().map_or(DEFAULT_ANDROID_MODEL, str::trim);
      let api_level = match target.os_version.as_deref() {
        Some(raw) => parse_android_api_level(raw)?,
        None => DEFAULT_ANDROID_API_LEVEL,
      };
      device.insert("platform".to_owned(), toml::Value::String("android".to_owned()));
      device.insert("model".to_owned(), toml::Value::String(model.to_owned()));
      device.insert("apiLevel".to_owned(), toml::Value::Integer(i64::from(api_level)));
      device.insert(
        "pkg".to_owned(),
        toml::Value::String(DEFAULT_ANDROID_PACKAGE.to_owned()),
      );
      "chromium"
    },
    MobilePlatform::Ios => {
      device.insert("platform".to_owned(), toml::Value::String("ios".to_owned()));
      if let Some(model) = target.model.as_deref().map(str::trim) {
        device.insert("model".to_owned(), toml::Value::String(model.to_owned()));
      }
      if let Some(version) = target.os_version.as_deref().map(str::trim) {
        device.insert("version".to_owned(), toml::Value::String(version.to_owned()));
      }
      "safari"
    },
  };

  let mut instance = toml::Table::new();
  instance.insert("browser".to_owned(), toml::Value::String(browser_name.to_owned()));
  instance.insert("device".to_owned(), toml::Value::Table(device));

  let mut instances = toml::Table::new();
  instances.insert(instance_name.to_owned(), toml::Value::Table(instance));

  let mut browser = toml::Table::new();
  browser.insert("instances".to_owned(), toml::Value::Table(instances));

  let mut root = toml::Table::new();
  root.insert("browser".to_owned(), toml::Value::Table(browser));

  toml::to_string_pretty(&root).map_err(|e| MobileConfigError::Toml(e.to_string()))
}

fn parse_android_api_level(raw: &str) -> Result<u32, MobileConfigError> {
  let trimmed = raw.trim();
  let numeric = trimmed.strip_prefix("android-").unwrap_or(trimmed);
  let level = numeric
    .parse::<u32>()
    .map_err(|_| MobileConfigError::InvalidAndroidApiLevel(raw.to_owned()))?;
  if level < 21 {
    return Err(MobileConfigError::InvalidAndroidApiLevel(raw.to_owned()));
  }
  Ok(level)
}

#[cfg(test)]
mod tests {
  use ferricheck_core::mobile::{MobilePlatform, MobileTarget, matches_target};

  use super::*;

  #[test]
  fn renders_valid_toml_for_android_default_and_custom_targets() {
    let default_android = MobileTarget {
      platform: MobilePlatform::Android,
      model: None,
      os_version: None,
    };
    let rendered = render_mobile_instance_config(&default_android).unwrap();
    assert!(rendered.contains("[browser.instances.mobile.device]"), "{rendered}");

    let parsed: toml::Value = toml::from_str(&rendered).unwrap();
    let instance = &parsed["browser"]["instances"]["mobile"];
    assert_eq!(instance["browser"].as_str(), Some("chromium"));
    let device = &instance["device"];
    assert_eq!(device["platform"].as_str(), Some("android"));
    assert_eq!(device["model"].as_str(), Some("pixel_7"));
    assert_eq!(device["apiLevel"].as_integer(), Some(35));
    assert_eq!(device["pkg"].as_str(), Some("com.android.chrome"));

    let custom_android = MobileTarget {
      platform: MobilePlatform::Android,
      model: Some("pixel_8_pro".to_owned()),
      os_version: Some("34".to_owned()),
    };
    let rendered_custom = render_named_mobile_instance_config("android-ci", &custom_android).unwrap();
    let parsed_custom: toml::Value = toml::from_str(&rendered_custom).unwrap();
    let custom_device = &parsed_custom["browser"]["instances"]["android-ci"]["device"];
    assert_eq!(custom_device["model"].as_str(), Some("pixel_8_pro"));
    assert_eq!(custom_device["apiLevel"].as_integer(), Some(34));

    let bad_api = MobileTarget {
      platform: MobilePlatform::Android,
      model: Some("pixel_7".to_owned()),
      os_version: Some("not-an-api".to_owned()),
    };
    assert!(matches!(
      render_mobile_instance_config(&bad_api),
      Err(MobileConfigError::InvalidAndroidApiLevel(_))
    ));
  }

  #[test]
  fn renders_valid_toml_for_ios_targets() {
    let ios_target = MobileTarget {
      platform: MobilePlatform::Ios,
      model: Some("iPhone 16".to_owned()),
      os_version: Some("18.2".to_owned()),
    };
    let rendered = render_mobile_instance_config(&ios_target).unwrap();
    assert!(rendered.contains("[browser.instances.mobile.device]"), "{rendered}");

    let parsed: toml::Value = toml::from_str(&rendered).unwrap();
    let instance = &parsed["browser"]["instances"]["mobile"];
    assert_eq!(instance["browser"].as_str(), Some("safari"));
    let device = &instance["device"];
    assert_eq!(device["platform"].as_str(), Some("ios"));
    assert_eq!(device["model"].as_str(), Some("iPhone 16"));
    assert_eq!(device["version"].as_str(), Some("18.2"));

    let minimal_ios = MobileTarget {
      platform: MobilePlatform::Ios,
      model: None,
      os_version: None,
    };
    let parsed_min: toml::Value = toml::from_str(&render_mobile_instance_config(&minimal_ios).unwrap()).unwrap();
    let min_device = &parsed_min["browser"]["instances"]["mobile"]["device"];
    assert_eq!(min_device["platform"].as_str(), Some("ios"));
    assert!(min_device.get("model").is_none());
    assert!(min_device.get("version").is_none());
  }

  #[test]
  fn parses_simctl_json_and_handles_malformed_input_safely() {
    let fixture = r#"{
      "devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
          { "name": "iPhone 16", "isAvailable": true },
          { "name": "iPhone 16", "isAvailable": true },
          { "name": "iPhone 14", "isAvailable": false }
        ],
        "com.apple.CoreSimulator.SimRuntime.watchOS-11-2": [
          { "name": "Apple Watch Series 10", "isAvailable": true }
        ]
      }
    }"#;
    let caps = parse_simctl_devices_json(fixture, 2);
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].platform, MobilePlatform::Ios);
    assert_eq!(caps[0].model, "iPhone 16");
    assert_eq!(caps[0].os_version, "18.2");
    assert_eq!(caps[0].max_slots, 2);
    assert_eq!(caps[0].available_slots, 2);
    assert!(caps[0].emulator);
    assert!(matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Ios,
        model: Some("iPhone 16".to_owned()),
        os_version: Some("18.2".to_owned()),
      }
    ));

    assert_eq!(parse_simctl_devices_json("not valid json", 2), Vec::new());
    assert_eq!(parse_simctl_devices_json(fixture, 0), Vec::new());
  }

  #[tokio::test]
  async fn discovers_android_sdk_and_falls_back_safely_when_missing() {
    let missing = std::env::temp_dir().join(format!("ferricheck-no-sdk-{}", uuid::Uuid::new_v4()));
    assert_eq!(discover_android_capabilities(&missing, None, 2).await, Vec::new());

    let root = std::env::temp_dir().join(format!("ferricheck-android-sdk-{}", uuid::Uuid::new_v4()));
    let avd_dir = root.join("avds");
    tokio::fs::create_dir_all(root.join("emulator")).await.unwrap();
    tokio::fs::write(root.join("emulator/emulator"), b"#!/bin/sh\n")
      .await
      .unwrap();
    tokio::fs::create_dir_all(root.join("system-images/android-35/google_apis/arm64-v8a"))
      .await
      .unwrap();
    tokio::fs::create_dir_all(avd_dir.join("pixel8.avd")).await.unwrap();
    tokio::fs::write(
      avd_dir.join("pixel8.avd/config.ini"),
      "hw.device.name=pixel_8\nimage.sysdir.1=system-images/android-34/google_apis/arm64-v8a/\n",
    )
    .await
    .unwrap();

    let caps = discover_android_capabilities(&root, Some(&avd_dir), 3).await;
    let _ = tokio::fs::remove_dir_all(&root).await;

    assert_eq!(caps.len(), 2);
    assert!(matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Android,
        model: Some("pixel_8".to_owned()),
        os_version: Some("34".to_owned()),
      }
    ));
    assert!(matches_target(
      &caps,
      &MobileTarget {
        platform: MobilePlatform::Android,
        model: Some("pixel_7".to_owned()),
        os_version: Some("35".to_owned()),
      }
    ));
  }

  #[tokio::test]
  async fn probe_mobile_capabilities_never_panics_or_fails() {
    let caps = probe_mobile_capabilities().await;
    for cap in &caps {
      assert!(cap.validate().is_ok());
    }
    assert_eq!(probe_mobile_capabilities_with_slots(0).await, Vec::new());
  }
}
