//! Extension hooks implemented by `ferricheck-runner` for container sandboxes,
//! Unix process-group tracking, and kernel-hardened job-file opening, while
//! keeping `ferricheck-exec` free of daemon-only and OS-specific dependencies.

use std::ffi::OsString;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use tokio::process::Command;

/// Boxed `Send` future alias for async hook methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Executes a command inside an isolated job sandbox container.
pub trait SandboxExec: Send + Sync {
  fn work_dir(&self) -> Option<&Path>;

  fn exec(
    &self,
    dir: &Path,
    env: &[(OsString, OsString)],
    program: &str,
    args: &[OsString],
  ) -> std::io::Result<Command>;

  fn reach<'a>(&'a self, endpoint: &'a str) -> BoxFuture<'a, anyhow::Result<String>>;

  fn reach_address<'a>(&'a self, address: &'a str) -> BoxFuture<'a, anyhow::Result<String>>;
}

/// Tracks a spawned child's process group so teardown ends descendant browsers.
pub trait ProcessGuard: Send + Sync {
  /// Asks every process in the group to terminate gracefully.
  fn terminate(&self);
  /// Forcefully ends every process in the group.
  fn kill(&self);
}

/// Factory for tracking spawned child process groups and signalling PIDs.
pub trait ProcessTracker: Send + Sync {
  fn track(&self, leader: u32) -> Box<dyn ProcessGuard>;
  fn terminate_pid(&self, pid: u32);
}

/// Opens a job-written file only if it is a regular file beneath `root`.
pub trait FileOpener: Send + Sync + std::fmt::Debug {
  fn open_beneath(&self, root: &Path, path: &Path) -> std::io::Result<std::fs::File>;
}

/// Portable standard-library [`FileOpener`] used for local CLI runs.
///
/// Rejects symlinks, FIFOs, and non-regular files via `symlink_metadata` before
/// opening, and ensures the canonical path stays beneath `root`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdFileOpener;

impl FileOpener for StdFileOpener {
  fn open_beneath(&self, root: &Path, path: &Path) -> std::io::Result<std::fs::File> {
    let refused = |why: &str| {
      std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{}: {why}", path.display()),
      )
    };
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
      return Err(refused("not a regular file"));
    }
    let resolved = std::fs::canonicalize(path)?;
    if !resolved.starts_with(root) {
      return Err(refused("outside the job's directory"));
    }
    let file = std::fs::File::open(&resolved)?;
    if !file.metadata()?.is_file() {
      return Err(refused("not a regular file"));
    }
    Ok(file)
  }
}
