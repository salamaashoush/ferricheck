//! What this runner runs checks with: its ferridriver build and the
//! browsers ferridriver launches, each asked for its own version. Every run
//! carries them, so a result can be told apart from one taken on a
//! different build, and the runner advertises them, so it is offered only
//! browser work it can start. Each browser is launched once at startup to
//! find out, and again hourly, or within seconds when it would not launch.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use ferricheck_core::BrowserName;
use ferricheck_core::protocol::BrowserBuild;
use serde::Deserialize;

use crate::exec::Context;
use crate::exec::browser::{command, run_child};
use crate::secrets::Secrets;

const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const BROWSER_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Environment {
  /// `ferridriver --version` without the program name: `0.5.0 (5235a169a, stable, x86_64-unknown-linux-gnu)`.
  pub ferridriver: Option<String>,
  /// `wlandr` version when `wlandr --version` advertises `profile:session` and `http`.
  pub wlandr: Option<String>,
  pub browsers: Vec<BrowserBuild>,
  /// Every browser has been asked at least once.
  pub probed: bool,
}

impl Environment {
  #[must_use]
  pub fn browser(&self, name: BrowserName) -> Option<&BrowserBuild> {
    self.browsers.iter().find(|build| build.name == name)
  }

  /// Records what a browser reported, or that it could not be launched.
  pub fn set_browser(&mut self, name: BrowserName, version: Option<String>) {
    self.browsers.retain(|build| build.name != name);
    if let Some(version) = version {
      self.browsers.push(BrowserBuild { name, version });
      self.browsers.sort_by_key(|build| build.name.as_str());
    }
  }
}

/// What `ferridriver --version` prints, without the program name; `None`
/// when ferridriver cannot be run. It runs from `dir`, which a sandbox must
/// share.
pub async fn ferridriver_version(ctx: &Context, dir: &Path) -> Option<String> {
  let mut child = command(ctx, dir, &Secrets::default());
  child.arg("--version");
  let finished = run_child(child, VERSION_TIMEOUT, 4096).await.ok()?;
  if !finished.success {
    return None;
  }
  parse_version(&finished.stdout)
}

fn parse_version(stdout: &str) -> Option<String> {
  let line = stdout.lines().find(|line| !line.trim().is_empty())?.trim();
  let version = line.strip_prefix("ferridriver").unwrap_or(line).trim();
  (!version.is_empty()).then(|| version.to_owned())
}

/// Checks whether `wlandr` is available (on Linux hosts or inside a Linux
/// sandbox container) and advertises both `profile:session` and `http`.
pub(crate) async fn wlandr_version(ctx: &Context, dir: &Path) -> Option<String> {
  if ctx.sandbox.is_none() && !cfg!(target_os = "linux") {
    return None;
  }
  let mut command = if let Some(container) = &ctx.sandbox {
    container
      .exec(dir, &[], "wlandr", &[OsString::from("--version")])
      .ok()?
  } else {
    let mut cmd = tokio::process::Command::new(&ctx.wlandr);
    cmd
      .arg("--version")
      .current_dir(dir)
      .stdin(Stdio::null())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);
    cmd
  };
  let child = command.spawn().ok()?;
  let output = tokio::time::timeout(VERSION_TIMEOUT, child.wait_with_output())
    .await
    .ok()?
    .ok()?;
  if !output.status.success() {
    return None;
  }
  parse_wlandr_version(&String::from_utf8_lossy(&output.stdout))
}

/// Parses `wlandr --version` stdout: line 1 must start with `"wlandr "` and
/// carry a non-empty version; line 2 must start with `"features: "` and list
/// both `"profile:session"` and `"http"` as whole space-separated tokens.
pub(crate) fn parse_wlandr_version(stdout: &str) -> Option<String> {
  let mut lines = stdout.lines();
  let first = lines.next()?.trim();
  let version = first.strip_prefix("wlandr ")?.trim();
  if version.is_empty() {
    return None;
  }
  let second = lines.next()?.trim();
  let features = second.strip_prefix("features: ")?;
  let mut has_session = false;
  let mut has_http = false;
  for token in features.split_whitespace() {
    if token == "profile:session" {
      has_session = true;
    } else if token == "http" {
      has_http = true;
    }
  }
  (has_session && has_http).then(|| version.to_owned())
}

#[derive(Deserialize)]
struct Ran {
  status: String,
  value: Option<serde_json::Value>,
}

/// Launches the browser once from `dir` and reads the version it reports;
/// `None` when it is not installed or will not start.
pub async fn browser_version(ctx: &Context, dir: &Path, name: BrowserName) -> Option<String> {
  let script = format!(
    "const browser = await {}().launch({{ headless: true }}); const version = browser.version(); await browser.close(); return version",
    name.as_str()
  );
  let mut child = command(ctx, dir, &Secrets::default());
  child.args(["run", "--no-inherit", "--json", "-e", &script]);
  let finished = run_child(child, BROWSER_TIMEOUT, 64 * 1024).await.ok()?;
  if !finished.success {
    tracing::debug!(
      browser = name.as_str(),
      stderr = finished.stderr,
      "browser not available"
    );
    return None;
  }
  let ran: Ran = serde_json::from_str(finished.stdout.trim()).ok()?;
  if ran.status != "ok" {
    return None;
  }
  ran
    .value
    .as_ref()
    .and_then(serde_json::Value::as_str)
    .and_then(browser_build)
}

/// ferridriver reports a browser as `product/version`: `Chrome/155.0.8059.85`,
/// `firefox/158.0.1`, `webkit-playwright/2380`.
fn browser_build(reported: &str) -> Option<String> {
  let version = reported.split_once('/').map_or(reported, |(_, version)| version).trim();
  (!version.is_empty()).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_what_ferridriver_prints() {
    assert_eq!(
      parse_version("ferridriver 0.5.0 (5235a169a-dirty, stable, aarch64-apple-darwin)\n").as_deref(),
      Some("0.5.0 (5235a169a-dirty, stable, aarch64-apple-darwin)")
    );
    assert_eq!(parse_version("\n"), None);
    assert_eq!(browser_build("Chrome/155.0.8059.85").as_deref(), Some("155.0.8059.85"));
    assert_eq!(browser_build("firefox/158.0.1").as_deref(), Some("158.0.1"));
    assert_eq!(browser_build("17.4").as_deref(), Some("17.4"));
  }

  #[test]
  fn parses_wlandr_version_and_required_features() {
    assert_eq!(
      parse_wlandr_version("wlandr 0.1.0-261125-0023837\nfeatures: http profile:session xwayland\n").as_deref(),
      Some("0.1.0-261125-0023837")
    );
    assert_eq!(
      parse_wlandr_version("wlandr 0.2.0\nfeatures: profile:session   http\n").as_deref(),
      Some("0.2.0")
    );
    // Missing either required feature token.
    assert_eq!(parse_wlandr_version("wlandr 0.1.0\nfeatures: http\n"), None);
    assert_eq!(parse_wlandr_version("wlandr 0.1.0\nfeatures: profile:session\n"), None);
    // Partial substring tokens must not match whole tokens.
    assert_eq!(
      parse_wlandr_version("wlandr 0.1.0\nfeatures: https profile:session-extra\n"),
      None
    );
    // Malformed lines or empty version.
    assert_eq!(
      parse_wlandr_version("wlandr   \nfeatures: http profile:session\n"),
      None
    );
    assert_eq!(parse_wlandr_version("wlandr 0.1.0\n"), None);
    assert_eq!(
      parse_wlandr_version("other 0.1.0\nfeatures: http profile:session\n"),
      None
    );
    assert_eq!(parse_wlandr_version("wlandr 0.1.0\ncaps: http profile:session\n"), None);
  }
}
