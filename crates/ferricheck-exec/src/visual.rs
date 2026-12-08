//! Visual screenshot baseline metadata passed to browser executors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ferricheck_core::suite::valid_path;
use ferricheck_core::visual::{IgnoreRegion, SnapshotUpdate};

use crate::exec::Context;

/// Where the browser renders, which a baseline is only valid for: the
/// operating system ferridriver runs on (Linux inside a sandbox, whatever
/// the host) and the machine's architecture, in Node's spelling.
#[must_use]
pub fn platform(ctx: &Context) -> String {
  platform_of(ctx.sandbox.is_some())
}

/// [`platform`] for a job whose sandbox, if it has one, is not started yet.
#[must_use]
pub fn platform_of(sandboxed: bool) -> String {
  let os = if sandboxed {
    "linux"
  } else {
    match std::env::consts::OS {
      "macos" => "darwin",
      "windows" => "win32",
      other => other,
    }
  };
  let arch = match std::env::consts::ARCH {
    "x86_64" => "x64",
    "aarch64" => "arm64",
    other => other,
  };
  format!("{os}-{arch}")
}

/// How a job's screenshots are compared on this worker.
#[derive(Debug, Clone)]
pub struct Prepared {
  /// Where managed baselines are put, absolute.
  pub base: PathBuf,
  pub platform: String,
  pub managed: bool,
  pub update: Option<SnapshotUpdate>,
  /// Saved pixel ignore regions keyed by baseline relative path.
  pub masks: BTreeMap<String, Vec<IgnoreRegion>>,
}

impl Prepared {
  /// ferridriver's `expect.toHaveScreenshot.pathTemplate` for the run, when
  /// baselines are ferricheck's.
  #[must_use]
  pub fn template(&self) -> Option<String> {
    self.managed.then(|| {
      format!(
        "{}/{{testFilePath}}/{{arg}}{{-projectName}}{{ext}}",
        self.base.display()
      )
    })
  }

  /// Where ferridriver wrote a baseline, relative to [`Self::base`]. Either
  /// side may have come back with symbolic links resolved (`/var` is
  /// `/private/var` on macOS), so both spellings are tried.
  #[must_use]
  pub fn place(&self, snapshot_path: &str) -> Option<String> {
    let given = Path::new(snapshot_path);
    let resolved = std::fs::canonicalize(given).ok();
    let base = std::fs::canonicalize(&self.base).ok();
    let relative = [Some(given), resolved.as_deref()]
      .into_iter()
      .flatten()
      .find_map(|path| {
        [Some(self.base.as_path()), base.as_deref()]
          .into_iter()
          .flatten()
          .find_map(|base| path.strip_prefix(base).ok())
      })?;
    let joined = relative
      .components()
      .map(|part| part.as_os_str().to_string_lossy().into_owned())
      .collect::<Vec<_>>()
      .join("/");
    valid_path(&joined).then_some(joined)
  }
}
