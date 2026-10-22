//! What the web app's check editor knows about the ferridriver build the
//! runners execute: the TypeScript declarations scripts are completed and
//! checked against, and the devices a browser check can emulate. Both come
//! from ferridriver-types at the runners' revision, so the editor never
//! offers an API or a device a run would not have.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::Json;
use axum::http::header;
use axum::response::IntoResponse;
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
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TypesFile {
  /// Where the file sits for module resolution, e.g.
  /// `node_modules/@ferridriver/test/index.d.ts`.
  pub path: String,
  pub content: &'static str,
}

/// Declarations for `@ferridriver/test`, which scripts import.
#[utoipa::path(
  get,
  path = "/api/v1/editor/types",
  tag = "editor",
  responses((status = 200, body = EditorTypes)),
)]
async fn types() -> impl IntoResponse {
  let files = ferridriver_types::PACKAGES
    .iter()
    .filter(|package| package.name == "@ferridriver/test")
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
    .collect();
  (
    [(header::CACHE_CONTROL, "public, max-age=3600")],
    Json(EditorTypes {
      version: ferridriver_types::VERSION,
      files,
    }),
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
  pub is_mobile: bool,
  /// The engine the real device uses: `chromium`, `firefox` or `webkit`.
  pub default_browser_type: String,
  #[serde(skip)]
  pub user_agent: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
  viewport: Size,
  #[serde(default)]
  is_mobile: bool,
  default_browser_type: String,
  #[serde(default)]
  user_agent: String,
}

static DEVICES: LazyLock<Vec<DeviceDescriptor>> = LazyLock::new(|| {
  let registry: BTreeMap<String, Descriptor> =
    serde_json::from_str(ferridriver_types::DEVICES_JSON).unwrap_or_default();
  registry
    .into_iter()
    .map(|(name, d)| DeviceDescriptor {
      name,
      viewport: d.viewport,
      is_mobile: d.is_mobile,
      default_browser_type: d.default_browser_type,
      user_agent: d.user_agent,
    })
    .collect()
});

/// Whether `name` is a device a browser check can emulate.
#[must_use]
pub fn is_device(name: &str) -> bool {
  device(name).is_some()
}

#[must_use]
pub fn device(name: &str) -> Option<&'static DeviceDescriptor> {
  DEVICES.iter().find(|device| device.name == name)
}

/// Playwright's device registry, as `context.device` accepts it.
#[utoipa::path(
  get,
  path = "/api/v1/editor/devices",
  tag = "editor",
  responses((status = 200, body = Vec<DeviceDescriptor>)),
)]
async fn devices() -> impl IntoResponse {
  (
    [(header::CACHE_CONTROL, "public, max-age=3600")],
    Json(DEVICES.as_slice()),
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
    assert!(device("iPhone 15").unwrap().user_agent.contains("iPhone"));
  }
}
