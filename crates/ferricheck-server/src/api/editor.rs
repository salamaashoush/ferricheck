//! What the web app's check editor knows about the ferridriver build the
//! runners execute: the TypeScript declarations scripts are completed and
//! checked against, and the devices a browser check can emulate. Both come
//! from ferridriver-types at the runners' revision, so the editor never
//! offers an API or a device a run would not have.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::http::header;
use axum::response::IntoResponse;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(types)).routes(routes!(devices))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EditorTypes {
  /// The ferridriver version the declarations describe.
  pub version: &'static str,
  pub files: Vec<TypesFile>,
  /// The files among `files` declaring the globals each script style
  /// sees, which the editor loads as part of the script.
  pub globals: EditorGlobals,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct EditorGlobals {
  /// A test file: the check API.
  pub test: Vec<String>,
  /// A plain script: the check API, and the page and the rest of a test's
  /// fixtures.
  pub script: Vec<String>,
}

/// Where the check API's declarations sit among the files.
const CHECK_API: &str = "node_modules/@ferricheck/check/index.d.ts";
const SCRIPT_GLOBALS: &str = "node_modules/@ferridriver/test/script.d.ts";
const FERRIDRIVER_ALIAS: &str = "node_modules/ferridriver/index.d.ts";
const FERRIDRIVER_REEXPORT: &str = "export * from '@ferridriver/test';\n";

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TypesFile {
  /// Where the file sits for module resolution, e.g.
  /// `node_modules/@ferridriver/test/index.d.ts`.
  pub path: String,
  pub content: &'static str,
}

fn editor_types() -> EditorTypes {
  let mut files = ferridriver_types::PACKAGES
    .iter()
    .flat_map(|package| {
      let dir = format!("node_modules/{}", package.name);
      std::iter::once(TypesFile {
        path: format!("{dir}/index.d.ts"),
        content: package.declaration,
      })
      .chain(package.additional.iter().map(move |(name, content)| TypesFile {
        path: format!("node_modules/{}/{name}", package.name),
        content,
      }))
    })
    .collect::<Vec<_>>();
  if !files.iter().any(|file| file.path == FERRIDRIVER_ALIAS) {
    files.push(TypesFile {
      path: FERRIDRIVER_ALIAS.to_owned(),
      content: FERRIDRIVER_REEXPORT,
    });
  }
  files.push(TypesFile {
    path: CHECK_API.to_owned(),
    content: ferricheck_core::check_api::DECLARATIONS,
  });
  let script = [SCRIPT_GLOBALS, CHECK_API]
    .into_iter()
    .filter(|path| files.iter().any(|file| file.path == *path))
    .map(str::to_owned)
    .collect();
  EditorTypes {
    version: ferridriver_types::VERSION,
    files,
    globals: EditorGlobals {
      test: vec![CHECK_API.to_owned()],
      script,
    },
  }
}

static TYPES_JSON: LazyLock<Bytes> = LazyLock::new(|| {
  let body = editor_types();
  Bytes::from(serde_json::to_vec(&body).unwrap_or_default())
});

/// Get the script editor's types.
///
/// Declarations for `@ferridriver/test`, `ferridriver`, `@cucumber/cucumber`,
/// `playwright-bdd`, and the rest of `ferridriver_types::PACKAGES`, plus the
/// globals a check's script sees.
#[utoipa::path(
  get,
  path = "/api/v1/editor/types",
  tag = "editor",
  responses((status = 200, body = EditorTypes)),
)]
async fn types() -> impl IntoResponse {
  (
    [
      (header::CONTENT_TYPE, "application/json"),
      (header::CACHE_CONTROL, "public, max-age=3600"),
    ],
    TYPES_JSON.clone(),
  )
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Size {
  pub width: u32,
  pub height: u32,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescriptor {
  pub name: String,
  pub viewport: Size,
  /// Device pixels per CSS pixel.
  pub device_scale_factor: f64,
  pub is_mobile: bool,
  pub has_touch: bool,
  /// The engine the real device uses: `chromium`, `firefox` or `webkit`.
  pub default_browser_type: String,
  #[serde(skip)]
  pub user_agent: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
  viewport: Size,
  #[serde(default = "one")]
  device_scale_factor: f64,
  #[serde(default)]
  is_mobile: bool,
  #[serde(default)]
  has_touch: bool,
  default_browser_type: String,
  #[serde(default)]
  user_agent: String,
}

const fn one() -> f64 {
  1.0
}

static DEVICES: LazyLock<Vec<DeviceDescriptor>> = LazyLock::new(|| {
  let registry: BTreeMap<String, Descriptor> =
    serde_json::from_str(ferridriver_types::DEVICES_JSON).unwrap_or_default();
  registry
    .into_iter()
    .map(|(name, d)| DeviceDescriptor {
      name,
      viewport: d.viewport,
      device_scale_factor: d.device_scale_factor,
      is_mobile: d.is_mobile,
      has_touch: d.has_touch,
      default_browser_type: d.default_browser_type,
      user_agent: d.user_agent,
    })
    .collect()
});

static DEVICES_JSON: LazyLock<Bytes> = LazyLock::new(|| {
  let body = crate::api::types::Page::all(DEVICES.iter().collect());
  Bytes::from(serde_json::to_vec(&body).unwrap_or_default())
});

/// Whether `name` is a device a browser check can emulate.
#[must_use]
pub fn is_device(name: &str) -> bool {
  device(name).is_some()
}

#[must_use]
pub fn device(name: &str) -> Option<&'static DeviceDescriptor> {
  // `DEVICES` is built from a `BTreeMap`, so it is sorted by `name`.
  DEVICES
    .binary_search_by(|device| device.name.as_str().cmp(name))
    .ok()
    .map(|index| &DEVICES[index])
}

/// List emulated devices.
///
/// Playwright's device registry, as `context.device` accepts it.
#[utoipa::path(
  get,
  path = "/api/v1/editor/devices",
  tag = "editor",
  responses((status = 200, body = crate::api::types::Page<DeviceDescriptor>)),
)]
async fn devices() -> impl IntoResponse {
  (
    [
      (header::CONTENT_TYPE, "application/json"),
      (header::CACHE_CONTROL, "public, max-age=3600"),
    ],
    DEVICES_JSON.clone(),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_device_registry_parses() {
    assert!(DEVICES.len() > 100);
    assert!(is_device("iPhone 15"));
    assert!(!is_device("iPhone 99"));
    let phone = device("iPhone 15").unwrap();
    assert!(phone.user_agent.contains("iPhone"));
    assert!(phone.is_mobile && phone.has_touch && phone.device_scale_factor >= 2.0);
  }

  #[test]
  fn editor_types_exposes_all_ferridriver_packages_including_bdd_and_aliases() {
    let types = editor_types();
    let find = |path: &str| {
      types
        .files
        .iter()
        .find(|file| file.path == path)
        .map(|file| file.content)
    };

    for pkg in ferridriver_types::PACKAGES {
      let index = format!("node_modules/{}/index.d.ts", pkg.name);
      assert!(find(&index).is_some(), "missing {index}");
      for (additional, _) in pkg.additional {
        let extra = format!("node_modules/{}/{additional}", pkg.name);
        assert!(find(&extra).is_some(), "missing {extra}");
      }
    }

    let test_dts = find("node_modules/@ferridriver/test/index.d.ts").unwrap();
    assert!(test_dts.contains("audit("));
    assert!(test_dts.contains("totp("));
    assert!(test_dts.contains("VirtualCredential"));
    assert!(test_dts.contains("clock:"));

    let cucumber_dts = find("node_modules/@cucumber/cucumber/index.d.ts").unwrap();
    assert!(cucumber_dts.contains("Given"));
    assert!(cucumber_dts.contains("World"));

    let pw_bdd_dts = find("node_modules/playwright-bdd/index.d.ts").unwrap();
    assert!(pw_bdd_dts.contains("createBdd"));
    assert!(pw_bdd_dts.contains("defineBddConfig"));

    assert!(find("node_modules/cucumber/index.d.ts").is_some());
    assert!(find("node_modules/ferridriver/index.d.ts").is_some());
    assert!(find(CHECK_API).is_some());
    assert_eq!(types.globals.test, [CHECK_API]);
    assert_eq!(types.globals.script, [SCRIPT_GLOBALS, CHECK_API]);

    // Pre-serialized payload parses back as valid JSON with all files intact.
    let parsed: serde_json::Value = serde_json::from_slice(&TYPES_JSON).unwrap();
    assert_eq!(parsed["files"].as_array().unwrap().len(), types.files.len());
  }
}
