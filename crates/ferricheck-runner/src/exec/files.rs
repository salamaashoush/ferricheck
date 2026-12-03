//! What the runner takes from a job's directory. The job writes that
//! directory, from a sandbox or not, so every path it reports and every
//! entry in it is the job's to choose: a link to one of the runner's own
//! files, a FIFO that never answers, a name that climbs out. The runner reads
//! a job's file only through [`JobFiles`], which checks the descriptor it
//! opened rather than the name it was given, and copies the file into a
//! directory of the runner's own; what the runner derives from a job's
//! files it writes only there.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// The most the runner copies out of a job's file; the control plane takes
/// no artifact larger.
const MAX_FILE: u64 = 1 << 30;

/// A job's directory as the runner reads it, and the runner's own beside it.
#[derive(Debug, Clone)]
pub struct JobFiles {
  /// The job's directory, every link in it resolved.
  root: PathBuf,
  /// Not mounted into any sandbox, and written by the runner alone.
  private: PathBuf,
}

/// The runner's own directory for `job`, which no sandbox mounts.
#[must_use]
pub fn private_dir(work_dir: &Path, job: Uuid) -> PathBuf {
  work_dir.join(".runner").join(job.to_string())
}

impl JobFiles {
  /// For the job whose directory is `root`; creates both directories.
  pub async fn new(work_dir: &Path, job: Uuid, root: &Path) -> std::io::Result<Self> {
    tokio::fs::create_dir_all(root).await?;
    let private = private_dir(work_dir, job);
    tokio::fs::create_dir_all(&private).await?;
    Ok(Self {
      root: tokio::fs::canonicalize(root).await?,
      private,
    })
  }

  /// Where the runner writes what it derives from the job's files.
  #[must_use]
  pub fn private(&self) -> &Path {
    &self.private
  }

  /// A copy of the job's file at `path`, as `name` in the runner's own
  /// directory, in its subdirectory `dir` when one is given.
  pub async fn take(&self, path: &Path, dir: Option<&str>, name: &str) -> std::io::Result<PathBuf> {
    let (root, from) = (self.root.clone(), path.to_path_buf());
    let parent = dir.map_or_else(|| self.private.clone(), |dir| self.private.join(flat(dir)));
    tokio::fs::create_dir_all(&parent).await?;
    let to = parent.join(flat(name));
    let target = to.clone();
    tokio::task::spawn_blocking(move || {
      let mut file = open_beneath(&root, &from)?;
      let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&target)?;
      std::io::copy(&mut (&mut file).take(MAX_FILE), &mut out)?;
      Ok::<_, std::io::Error>(())
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(to)
  }

  /// Copies the files a finished test's `outcome` names into a directory of
  /// the runner's own for that test, `key`, and points the outcome at the
  /// copies; a file that cannot be taken is dropped from it. `siblings` are
  /// files the runner expects beside the attachments, taken with them.
  pub async fn take_attachments(&self, key: &str, outcome: &mut serde_json::Value, siblings: &[&str]) {
    if let Some(attachments) = outcome.get_mut("attachments").and_then(serde_json::Value::as_array_mut) {
      let mut beside: Option<PathBuf> = None;
      for (index, attachment) in attachments.iter_mut().enumerate() {
        let Some(path) = attachment["path"].as_str().map(PathBuf::from) else {
          continue;
        };
        let name = format!(
          "{index}-{}",
          path.file_name().map_or_default(|name| name.to_string_lossy())
        );
        match self.take(&path, Some(key), &name).await {
          Ok(copy) => {
            beside.get_or_insert_with(|| path.parent().map_or_default(Path::to_path_buf));
            attachment["path"] = serde_json::Value::String(copy.to_string_lossy().into_owned());
          },
          Err(error) => {
            tracing::warn!(path = %path.display(), %error, "a job's attachment was not taken");
            if let Some(fields) = attachment.as_object_mut() {
              fields.remove("path");
            }
          },
        }
      }
      if let Some(dir) = beside {
        for sibling in siblings {
          let _ = self.take(&dir.join(sibling), Some(key), sibling).await;
        }
      }
    }
    if let Some(snapshots) = outcome.get_mut("snapshots").and_then(serde_json::Value::as_array_mut) {
      for (index, snapshot) in snapshots.iter_mut().enumerate() {
        if let Some(fields) = snapshot.as_object_mut() {
          // Never trust a container-supplied staged path.
          fields.remove("snapshot_file");
        }
        let Some(path) = snapshot["snapshot_path"]
          .as_str()
          .filter(|path| !path.is_empty())
          .map(PathBuf::from)
        else {
          continue;
        };
        let name = format!(
          "snapshot-{index}-{}",
          path.file_name().map_or_default(|name| name.to_string_lossy())
        );
        match self.take(&path, Some(key), &name).await {
          Ok(copy) => {
            snapshot["snapshot_file"] = serde_json::Value::String(copy.to_string_lossy().into_owned());
          },
          Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A missing baseline does not exist on disk yet; visual::records
            // never reads `snapshot_path` directly, only `snapshot_file`.
          },
          Err(error) => {
            tracing::warn!(path = %path.display(), %error, "a job's snapshot was not taken");
            if let Some(fields) = snapshot.as_object_mut() {
              fields.remove("snapshot_path");
            }
          },
        }
      }
    }
  }

  /// The job's file at `path`, read whole.
  pub async fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
    let (root, from) = (self.root.clone(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
      let file = open_beneath(&root, &from)?;
      let mut bytes = Vec::new();
      file.take(MAX_FILE).read_to_end(&mut bytes)?;
      Ok(bytes)
    })
    .await
    .map_err(std::io::Error::other)?
  }

  /// The job's file at `path`, read whole as text.
  pub async fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
    String::from_utf8(self.read(path).await?).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
  }

  /// The job's file at `path`, opened for reading from where a reader left
  /// off.
  pub fn open(&self, path: &Path) -> std::io::Result<std::fs::File> {
    open_beneath(&self.root, path)
  }
}

/// A name with nothing in it that could make it a path.
fn flat(name: &str) -> String {
  name
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
        c
      } else {
        '_'
      }
    })
    .collect::<String>()
    .trim_start_matches('.')
    .to_owned()
}

/// Opens `path` if it is a regular file beneath `root`. The check is made on
/// the descriptor, after opening: a name checked first could be swapped for
/// a link before the open. A link as the last component is refused outright,
/// and an open that would block (a FIFO) returns at once.
fn open_beneath(root: &Path, path: &Path) -> std::io::Result<std::fs::File> {
  use std::os::unix::fs::OpenOptionsExt as _;
  let refused = |why: &str| {
    std::io::Error::new(
      std::io::ErrorKind::PermissionDenied,
      format!("{}: {why}", path.display()),
    )
  };
  let file = std::fs::OpenOptions::new()
    .read(true)
    .custom_flags(libc_flags())
    .open(path)?;
  if !file.metadata()?.is_file() {
    return Err(refused("not a regular file"));
  }
  if !real_path(&file)?.starts_with(root) {
    return Err(refused("outside the job's directory"));
  }
  Ok(file)
}

fn libc_flags() -> i32 {
  (nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits()
}

/// Where the open file actually is, links resolved by the kernel.
#[cfg(target_os = "linux")]
fn real_path(file: &std::fs::File) -> std::io::Result<PathBuf> {
  use std::os::fd::AsRawFd as _;
  std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_vendor = "apple")]
fn real_path(file: &std::fs::File) -> std::io::Result<PathBuf> {
  let mut path = PathBuf::new();
  nix::fcntl::fcntl(file, nix::fcntl::FcntlArg::F_GETPATH(&mut path)).map_err(std::io::Error::from)?;
  Ok(path)
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Work(PathBuf);

  impl Work {
    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for Work {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  async fn files() -> (Work, JobFiles, PathBuf) {
    let work = Work(std::env::temp_dir().join(format!("ferricheck-files-{}", Uuid::now_v7())));
    let root = work.path().join("job");
    let files = JobFiles::new(work.path(), Uuid::nil(), &root).await.unwrap();
    (work, files, root)
  }

  #[tokio::test]
  async fn a_job_s_own_file_is_copied_out() {
    let (_work, files, root) = files().await;
    std::fs::create_dir_all(root.join("out")).unwrap();
    std::fs::write(root.join("out/trace.zip"), b"trace").unwrap();
    let copy = files
      .take(&root.join("out/trace.zip"), None, "1-trace.zip")
      .await
      .unwrap();
    assert!(copy.starts_with(files.private()));
    assert_eq!(std::fs::read(copy).unwrap(), b"trace");
  }

  #[tokio::test]
  async fn a_link_or_a_path_out_of_the_job_is_refused() {
    let (work, files, root) = files().await;
    let secret = work.path().join("instance");
    std::fs::write(&secret, b"runner's own").unwrap();
    std::fs::create_dir_all(root.join("out")).unwrap();
    std::os::unix::fs::symlink(&secret, root.join("out/link")).unwrap();
    std::os::unix::fs::symlink(work.path(), root.join("up")).unwrap();
    for path in [
      root.join("out/link"),
      root.join("up/instance"),
      root.join("../instance"),
      secret.clone(),
      PathBuf::from("/etc/hosts"),
    ] {
      let refused = files.read(&path).await.unwrap_err();
      assert!(
        matches!(
          refused.kind(),
          std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Other
        ) || refused.raw_os_error() == Some(nix::libc::ELOOP),
        "{} was read: {refused:?}",
        path.display()
      );
    }
  }

  #[tokio::test]
  async fn a_fifo_is_refused_without_waiting() {
    let (_work, files, root) = files().await;
    let fifo = root.join("fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let refused = tokio::time::timeout(std::time::Duration::from_secs(5), files.read(&fifo))
      .await
      .expect("the read returns")
      .unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
  }

  #[tokio::test]
  async fn an_outcome_points_at_copies_and_loses_what_it_may_not_name() {
    let (work, files, root) = files().await;
    std::fs::create_dir_all(root.join("out/t1")).unwrap();
    std::fs::write(root.join("out/t1/trace.zip"), b"trace").unwrap();
    std::fs::write(root.join("out/t1/network.har"), b"{}").unwrap();
    let mut outcome = serde_json::json!({ "attachments": [
      { "name": "trace", "path": root.join("out/t1/trace.zip") },
      { "name": "x", "path": work.path().join("instance") },
      { "name": "note", "body": "inline" },
    ] });
    files.take_attachments("7", &mut outcome, &["network.har"]).await;
    let taken = PathBuf::from(outcome["attachments"][0]["path"].as_str().unwrap());
    assert!(taken.starts_with(files.private().join("7")), "{}", taken.display());
    assert_eq!(std::fs::read(&taken).unwrap(), b"trace");
    assert!(taken.parent().unwrap().join("network.har").is_file());
    assert!(outcome["attachments"][1].get("path").is_none());
    assert_eq!(outcome["attachments"][2]["body"], "inline");
  }

  #[tokio::test]
  async fn snapshots_are_copied_out_and_unsafe_snapshot_paths_are_dropped() {
    let (work, files, root) = files().await;
    let secret = work.path().join("host-secret");
    std::fs::write(&secret, b"secret-host-data").unwrap();
    std::fs::create_dir_all(root.join("baselines/a.spec.ts")).unwrap();
    std::fs::write(root.join("baselines/a.spec.ts/hero.png"), b"\x89PNG\r\n\x1a\nok").unwrap();
    let link = root.join("baselines/a.spec.ts/escape.png");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let mut outcome = serde_json::json!({
      "snapshots": [
        {
          "kind": "screenshot",
          "status": "passed",
          "snapshot_path": root.join("baselines/a.spec.ts/hero.png"),
          "snapshot_file": secret,
        },
        {
          "kind": "screenshot",
          "status": "passed",
          "snapshot_path": secret,
          "snapshot_file": secret,
        },
        {
          "kind": "screenshot",
          "status": "passed",
          "snapshot_path": link,
        },
        {
          "kind": "screenshot",
          "status": "passed",
          "snapshot_path": "/etc/hosts",
        },
      ]
    });
    files.take_attachments("9", &mut outcome, &[]).await;
    let staged = PathBuf::from(outcome["snapshots"][0]["snapshot_file"].as_str().unwrap());
    assert!(staged.starts_with(files.private().join("9")), "{}", staged.display());
    assert_eq!(std::fs::read(&staged).unwrap(), b"\x89PNG\r\n\x1a\nok");
    for idx in [1, 2, 3] {
      assert!(outcome["snapshots"][idx].get("snapshot_file").is_none(), "index {idx}");
      assert!(outcome["snapshots"][idx].get("snapshot_path").is_none(), "index {idx}");
    }
  }

  #[test]
  fn a_name_stays_in_its_directory() {
    assert_eq!(flat("../../etc/passwd"), "_.._etc_passwd");
    assert_eq!(flat("1-trace.zip"), "1-trace.zip");
  }
}
