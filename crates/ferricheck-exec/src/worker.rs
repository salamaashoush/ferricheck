//! Wire data types and trait hook for warm `ferridriver worker` pools.
//!
//! `ferricheck-runner` implements [`WarmWorkerPool`] on its `ProcessWorkerPool`
//! and plugs it into [`crate::exec::Context`]; local CLI runs leave it `None`
//! and invoke `ferridriver` directly.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::secrets::Secrets;

/// Boxed `Send` future alias for [`WarmWorkerPool`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[expect(
  clippy::trivially_copy_pass_by_ref,
  reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
  !*value
}

const fn default_true() -> bool {
  true
}

const fn default_heap_iterations() -> usize {
  1
}

fn default_audit_preset() -> String {
  "mobile".to_owned()
}

/// Proxy configuration passed over the `ferridriver v0.9.0` worker wire protocol.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireProxyConfig {
  pub server: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bypass: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub username: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub password: Option<String>,
}

impl WireProxyConfig {
  /// Builds a [`WireProxyConfig`] from a serialized context-proxy JSON object
  /// (as produced by [`crate::egress::Settings::context_proxy`]).
  #[must_use]
  pub fn from_json(value: &serde_json::Value) -> Option<Self> {
    serde_json::from_value(value.clone()).ok()
  }
}

/// Viewport dimensions passed inside [`WireContextOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireViewport {
  pub width: i64,
  pub height: i64,
}

/// Per-job browser context options matching `ferridriver v0.9.0`'s `WireContextOptions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WireContextOptions {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub viewport: Option<WireViewport>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub no_viewport: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub user_agent: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub locale: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timezone_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub extra_http_headers: Option<BTreeMap<String, String>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ignore_https_errors: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bypass_csp: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_scale_factor: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub is_mobile: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub has_touch: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub java_script_enabled: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub offline: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub permissions: Option<Vec<String>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub storage_state: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color_scheme: Option<String>,
}

impl WireContextOptions {
  /// Whether no context option has been populated.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }
}

/// Optional per-job browser navigation policy passed on `job.run_test` fallback calls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigationPolicy {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allow_navigate: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub deny_navigate: Vec<String>,
  #[serde(default)]
  pub block_private_networks: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub allow_schemes: Vec<String>,
  #[serde(default)]
  pub enforce_subresources: bool,
}

/// Arguments for `job.run_test` (triggers `unknown_verb` fallback on `ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRunTestArgs {
  pub work_dir: PathBuf,
  pub config_path: PathBuf,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source_digest: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_list: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_policy: Option<NavigationPolicy>,
  pub timeout_ms: u64,
}

/// Arguments for `worker.run_script` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRunScriptArgs {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub code: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub script_path: Option<PathBuf>,
  #[serde(default, rename = "isTypeScript", skip_serializing_if = "is_false")]
  pub is_typescript: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub args: Vec<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub work_dir: Option<PathBuf>,
  #[serde(default = "default_true")]
  pub open_page: bool,
}

impl Default for JobRunScriptArgs {
  fn default() -> Self {
    Self {
      code: None,
      script_path: None,
      is_typescript: false,
      args: Vec::new(),
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      secrets: BTreeMap::new(),
      env: BTreeMap::new(),
      timeout_ms: None,
      work_dir: None,
      open_page: true,
    }
  }
}

/// Arguments for `worker.audit` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobAuditArgs {
  pub url: String,
  #[serde(default = "default_audit_preset")]
  pub preset: String,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub categories: Vec<String>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_coverage: bool,
  #[serde(default, skip_serializing_if = "is_false")]
  pub include_selector_stats: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub budget: Option<serde_json::Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub save_trace_path: Option<PathBuf>,
  #[serde(default = "default_true")]
  pub emulate_viewport: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
}

impl Default for JobAuditArgs {
  fn default() -> Self {
    Self {
      url: String::new(),
      preset: default_audit_preset(),
      categories: Vec::new(),
      include_coverage: false,
      include_selector_stats: false,
      budget: None,
      save_trace_path: None,
      emulate_viewport: true,
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      timeout_ms: None,
    }
  }
}

/// Arguments for `worker.heap_check` (`ferridriver v0.9.0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobHeapCheckArgs {
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  pub action_script: String,
  #[serde(default = "default_heap_iterations")]
  pub iterations: usize,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub top_classes: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub min_delta_bytes: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_retaining_paths: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_path_depth: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub browser: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub headless: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub executable_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra_args: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ca_certs: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<WireProxyConfig>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub context_options: Option<WireContextOptions>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub env: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u64>,
}

impl Default for JobHeapCheckArgs {
  fn default() -> Self {
    Self {
      url: String::new(),
      setup_script: None,
      action_script: String::new(),
      iterations: default_heap_iterations(),
      top_classes: None,
      min_delta_bytes: None,
      max_retaining_paths: None,
      max_path_depth: None,
      browser: None,
      headless: None,
      executable_path: None,
      extra_args: Vec::new(),
      ca_certs: Vec::new(),
      proxy: None,
      context_options: None,
      secrets: BTreeMap::new(),
      env: BTreeMap::new(),
      timeout_ms: None,
    }
  }
}

/// Terminal error returned by a [`WarmWorkerPool`] call that should not fall back
/// to cold CLI execution.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WorkerCallError {
  #[error("The browser check did not finish within {} s", deadline.as_secs())]
  Timeout { deadline: Duration },
  #[error("The job was taken away before it finished")]
  Cancelled,
  #[error("{0}")]
  CompileError(String),
  #[error("{0}")]
  ExecutionError(String),
  #[error("{0}")]
  Platform(String),
}

/// Hook for a warm `ferridriver worker` process pool.
///
/// Returning `None` signals that no warm worker is available or that the call
/// hit a fallback-eligible transport/unsupported-verb error, so the executor
/// transparently falls back to cold `ferridriver` CLI execution.
pub trait WarmWorkerPool: Send + Sync {
  fn run_test<'a>(
    &'a self,
    args: JobRunTestArgs,
    secrets: &'a Secrets,
    reporter_tx: mpsc::Sender<serde_json::Value>,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> BoxFuture<'a, Option<Result<serde_json::Value, WorkerCallError>>>;

  fn audit<'a>(
    &'a self,
    args: JobAuditArgs,
    secrets: &'a Secrets,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> BoxFuture<'a, Option<Result<serde_json::Value, WorkerCallError>>>;

  fn heap_check<'a>(
    &'a self,
    args: JobHeapCheckArgs,
    secrets: &'a Secrets,
    timeout: Duration,
    stop: Option<CancellationToken>,
  ) -> BoxFuture<'a, Option<Result<serde_json::Value, WorkerCallError>>>;
}
