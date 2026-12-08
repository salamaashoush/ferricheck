//! The process groups of the ferridriver processes a runner starts outside
//! a sandbox. Each is the leader of a group of its own, which the browsers
//! it launches join, so stopping a job stops all of them rather than
//! ferridriver alone. Every group is written down under the machine's
//! runtime directory, not the work directory: a runner killed outright
//! leaves its browsers running, and the next runner to start on the
//! machine ends them, whatever work directory either was given.

use std::path::{Path, PathBuf};

/// What a group's leftover members are called when they are ferridriver's:
/// ferridriver itself and the browsers it launches.
const OURS: &[&str] = &[
  "ferridriver",
  "chrom",
  "Chrom",
  "firefox",
  "Firefox",
  "webkit",
  "WebKit",
  "pw_run",
  "lightpanda",
];

/// Where groups are written down: the user's runtime directory, or the
/// temporary one, shared by every runner of this user on the machine.
fn registry() -> PathBuf {
  std::env::var_os("XDG_RUNTIME_DIR")
    .map_or_else(std::env::temp_dir, PathBuf::from)
    .join("ferricheck-runner")
    .join("groups")
}

/// A group written down while its leader runs; the entry goes when this
/// is dropped.
#[derive(Debug)]
pub struct Group {
  leader: u32,
  entry: Option<PathBuf>,
}

impl Group {
  /// Writes down the group `leader` heads, as this runner's.
  #[must_use]
  pub fn track(leader: u32) -> Self {
    Self::track_in(&registry(), leader)
  }

  fn track_in(dir: &Path, leader: u32) -> Self {
    let entry = dir.join(leader.to_string());
    let written = std::fs::create_dir_all(dir)
      .and_then(|()| std::fs::write(&entry, std::process::id().to_string()))
      .map_err(|error| tracing::warn!(%error, leader, "could not write down a process group"));
    Self {
      leader,
      entry: written.ok().map(|()| entry),
    }
  }

  #[must_use]
  pub fn leader(&self) -> u32 {
    self.leader
  }

  /// Asks every process in the group to end.
  pub fn terminate(&self) {
    signal(self.leader, Signal::Terminate);
  }

  /// Ends every process in the group.
  pub fn kill(&self) {
    signal(self.leader, Signal::Kill);
  }
}

impl ferricheck_exec::hooks::ProcessGuard for Group {
  fn terminate(&self) {
    Group::terminate(self);
  }

  fn kill(&self) {
    Group::kill(self);
  }
}

/// [`ferricheck_exec::hooks::ProcessTracker`] backed by OS process groups.
#[derive(Debug, Default, Clone, Copy)]
pub struct GroupTracker;

impl ferricheck_exec::hooks::ProcessTracker for GroupTracker {
  fn track(&self, leader: u32) -> Box<dyn ferricheck_exec::hooks::ProcessGuard> {
    Box::new(Group::track(leader))
  }

  fn terminate_pid(&self, pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
      let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = pid;
  }
}

impl Drop for Group {
  fn drop(&mut self) {
    if let Some(entry) = &self.entry {
      let _ = std::fs::remove_file(entry);
    }
  }
}

#[derive(Debug, Clone, Copy)]
enum Signal {
  Terminate,
  Kill,
}

#[cfg(unix)]
fn signal(leader: u32, signal: Signal) {
  use nix::sys::signal::{Signal as Unix, killpg};
  let Ok(group) = i32::try_from(leader) else { return };
  let signal = match signal {
    Signal::Terminate => Unix::SIGTERM,
    Signal::Kill => Unix::SIGKILL,
  };
  let _ = killpg(nix::unistd::Pid::from_raw(group), signal);
}

#[cfg(not(unix))]
fn signal(_leader: u32, _signal: Signal) {}

/// Ends the groups that runners no longer running wrote down, when their
/// members are still ferridriver's.
pub async fn sweep() {
  sweep_in(&registry(), OURS).await;
}

async fn sweep_in(dir: &Path, ours: &[&str]) -> usize {
  let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
    return 0;
  };
  let mut ended = 0;
  while let Ok(Some(entry)) = entries.next_entry().await {
    let Some(leader) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
      continue;
    };
    let owner = tokio::fs::read_to_string(entry.path())
      .await
      .ok()
      .and_then(|owner| owner.trim().parse::<u32>().ok());
    if owner.is_some_and(|owner| owner == std::process::id() || alive(owner)) {
      continue;
    }
    // A group exists while any member does, so its id cannot name another
    // group meanwhile; the names guard a group long gone whose number
    // came back.
    if members(leader)
      .await
      .iter()
      .any(|name| ours.iter().any(|ours| name.contains(ours)))
    {
      tracing::info!(
        group = leader,
        "ending the processes a runner that is no longer running left"
      );
      signal(leader, Signal::Kill);
      ended += 1;
    }
    let _ = tokio::fs::remove_file(entry.path()).await;
  }
  ended
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
  i32::try_from(pid).is_ok_and(|pid| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok())
}

#[cfg(not(unix))]
fn alive(_pid: u32) -> bool {
  true
}

/// The command names of the processes in group `leader`.
async fn members(leader: u32) -> Vec<String> {
  let Ok(listed) = tokio::process::Command::new("ps")
    .args(["-A", "-o", "pgid=,comm="])
    .output()
    .await
  else {
    return Vec::new();
  };
  String::from_utf8_lossy(&listed.stdout)
    .lines()
    .filter_map(|line| {
      let (group, name) = line.trim_start().split_once(char::is_whitespace)?;
      (group.parse::<u32>().ok()? == leader).then(|| name.trim().to_owned())
    })
    .collect()
}

#[cfg(all(test, unix))]
mod tests {
  use std::time::Duration;

  use super::*;

  fn group_of_sleepers() -> std::io::Result<tokio::process::Child> {
    tokio::process::Command::new("sh")
      .args(["-c", "sleep 300 & sleep 300 & wait"])
      .process_group(0)
      .kill_on_drop(true)
      .spawn()
  }

  async fn running(leader: u32) -> usize {
    members(leader)
      .await
      .iter()
      .filter(|name| name.contains("sleep"))
      .count()
  }

  async fn settled(leader: u32, wanted: usize) -> usize {
    for _ in 0..50 {
      if running(leader).await == wanted {
        break;
      }
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
    running(leader).await
  }

  #[tokio::test]
  async fn a_dead_runner_s_groups_are_ended_and_a_live_one_s_kept() {
    let dir = std::env::temp_dir().join(format!("ferricheck-groups-{}", uuid::Uuid::now_v7()));
    let mut orphaned = group_of_sleepers().unwrap();
    let orphan = orphaned.id().unwrap();
    let mut kept = group_of_sleepers().unwrap();
    let live = kept.id().unwrap();
    assert_eq!(settled(orphan, 2).await, 2);
    assert_eq!(settled(live, 2).await, 2);

    let tracked = Group::track_in(&dir, live);
    // A runner that was killed outright: its pid names no process.
    std::fs::write(dir.join(orphan.to_string()), u32::MAX.to_string()).unwrap();
    assert_eq!(sweep_in(&dir, &["sleep"]).await, 1);
    assert_eq!(settled(orphan, 0).await, 0, "the dead runner's browsers are gone");
    assert_eq!(running(live).await, 2, "this runner's own are left alone");
    assert!(!dir.join(orphan.to_string()).exists());

    tracked.kill();
    assert_eq!(settled(live, 0).await, 0, "stopping a job ends the whole group");
    drop(tracked);
    assert!(!dir.join(live.to_string()).exists());
    let _ = orphaned.wait().await;
    let _ = kept.wait().await;
    let _ = std::fs::remove_dir_all(&dir);
  }
}
