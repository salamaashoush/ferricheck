//! Check executors (re-exported from `ferricheck-exec`), plus runner-only
//! distributed suite execution, managed visual baseline synchronization, and
//! Unix kernel-hardened job file opening.

pub mod suite;
pub mod visual;

pub use ferricheck_exec::exec::{
  Context, LocalFile, Outcome, Owner, Policy, STOP, STOP_GRACE, accessibility, audit, browser, dns, evidence, execute,
  files, heap, http, live, llm, mcp, multistep, net, perf, ssl, stream, tcp, webmcp,
};

/// Kernel-hardened [`ferricheck_exec::hooks::FileOpener`] used by the runner
/// daemon: opens with `O_NOFOLLOW | O_NONBLOCK` on Unix and verifies the open
/// descriptor's real path stays beneath the job's root directory.
#[derive(Debug, Default, Clone, Copy)]
pub struct NixFileOpener;

impl ferricheck_exec::hooks::FileOpener for NixFileOpener {
  fn open_beneath(&self, root: &std::path::Path, path: &std::path::Path) -> std::io::Result<std::fs::File> {
    open_beneath(root, path)
  }
}

#[cfg(unix)]
fn open_beneath(root: &std::path::Path, path: &std::path::Path) -> std::io::Result<std::fs::File> {
  use std::os::unix::fs::OpenOptionsExt as _;
  let refused = |why: &str| {
    std::io::Error::new(
      std::io::ErrorKind::PermissionDenied,
      format!("{}: {why}", path.display()),
    )
  };
  let flags = (nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits();
  let file = std::fs::OpenOptions::new().read(true).custom_flags(flags).open(path)?;
  if !file.metadata()?.is_file() {
    return Err(refused("not a regular file"));
  }
  if !real_path(&file)?.starts_with(root) {
    return Err(refused("outside the job's directory"));
  }
  Ok(file)
}

#[cfg(not(unix))]
fn open_beneath(root: &std::path::Path, path: &std::path::Path) -> std::io::Result<std::fs::File> {
  ferricheck_exec::hooks::StdFileOpener.open_beneath(root, path)
}

#[cfg(target_os = "linux")]
fn real_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
  use std::os::fd::AsRawFd as _;
  std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_vendor = "apple")]
fn real_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
  let mut path = std::path::PathBuf::new();
  nix::fcntl::fcntl(file, nix::fcntl::FcntlArg::F_GETPATH(&mut path)).map_err(std::io::Error::from)?;
  Ok(path)
}

#[cfg(test)]
pub(crate) mod testing {
  use std::sync::Arc;

  use super::{Context, NixFileOpener, Policy, http, net::Proxies};

  pub fn ctx(allow_private: bool, proxies: Proxies) -> Context {
    Context {
      policy: Policy { allow_private },
      tls: http::TlsConfigs::new(&[]).unwrap(),
      proxies: Arc::new(proxies),
      ferridriver: "ferridriver".into(),
      wlandr: "wlandr".into(),
      work_dir: std::env::temp_dir(),
      egress: None,
      sandbox: None,
      session_switches: Arc::default(),
      worker_pool: None,
      process_tracker: Some(Arc::new(crate::groups::GroupTracker)),
      file_opener: Arc::new(NixFileOpener),
      bot_auth: None,
    }
  }
}

#[cfg(all(test, unix))]
mod tests {
  use std::path::PathBuf;
  use std::sync::Arc;

  use uuid::Uuid;

  use super::{NixFileOpener, files::JobFiles};

  #[tokio::test]
  async fn nix_file_opener_refuses_symlinks_and_fifos_without_waiting() {
    let work = std::env::temp_dir().join(format!("ferricheck-nix-files-{}", Uuid::now_v7()));
    let root = work.join("job");
    let files = JobFiles::with_opener(&work, Uuid::nil(), &root, Arc::new(NixFileOpener))
      .await
      .unwrap();
    let secret = work.join("instance");
    std::fs::write(&secret, b"runner's own").unwrap();
    std::fs::create_dir_all(root.join("out")).unwrap();
    std::os::unix::fs::symlink(&secret, root.join("out/link")).unwrap();
    let refused = files.read(&root.join("out/link")).await.unwrap_err();
    assert!(
      matches!(
        refused.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Other
      ) || refused.raw_os_error() == Some(nix::libc::ELOOP),
      "symlink was read: {refused:?}"
    );
    let fifo = root.join("fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let fifo_err = tokio::time::timeout(std::time::Duration::from_secs(5), files.read(&fifo))
      .await
      .expect("the read returns")
      .unwrap_err();
    assert_eq!(fifo_err.kind(), std::io::ErrorKind::PermissionDenied);
    let _ = std::fs::remove_dir_all(&work);
    let _ = PathBuf::from(&root);
  }
}
