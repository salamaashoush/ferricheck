//! Ties a session's processes to the runner's life. A process the runner
//! starts outlives it when the runner is killed outright, and a browser
//! left running holds its memory and whatever it was signed in to until a
//! runner starts again on the same work directory. Each process therefore
//! gets a watchman: a shell reading a pipe from the runner, which every
//! death of the runner closes, ending the process, and the group it leads
//! with the browsers in it, when it does.

use std::process::Stdio;

use tokio::process::{Child, Command};

/// Ends the process it watches when the runner goes. Dropped, it goes
/// quietly: the process was ended already or is about to be.
pub(crate) struct Tether {
  /// Held for its pipe: the watchman reads it until the runner goes.
  watchman: Option<Child>,
}

impl Drop for Tether {
  // The process was ended on purpose; the watchman goes without a word,
  // rather than signal a number some other process may have taken since.
  fn drop(&mut self) {
    if let Some(watchman) = &mut self.watchman {
      let _ = watchman.start_kill();
    }
  }
}

/// Watches `pid`, a process this runner started outside any sandbox (a
/// sandbox's container already ends with the runner).
#[cfg(unix)]
pub(crate) fn watch(pid: u32) -> Tether {
  // `read` returns false at the end of its input, which only comes when
  // the runner's end of the pipe closes.
  let watchman = Command::new("sh")
    .args([
      "-c",
      r#"while read -r _; do :; done; kill -TERM -- "-$1" 2>/dev/null || kill -TERM "$1" 2>/dev/null"#,
      "ferricheck-tether",
      &pid.to_string(),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .spawn();
  match watchman {
    Ok(watchman) => Tether {
      watchman: Some(watchman),
    },
    Err(error) => {
      tracing::warn!(pid, %error, "could not tie a session's process to the runner");
      Tether { watchman: None }
    },
  }
}

#[cfg(not(unix))]
pub(crate) fn watch(_pid: u32) -> Tether {
  Tether { watchman: None }
}

#[cfg(all(test, unix))]
mod tests {
  use super::*;

  fn running(pid: u32) -> bool {
    std::process::Command::new("kill")
      .args(["-0", &pid.to_string()])
      .stderr(Stdio::null())
      .status()
      .is_ok_and(|status| status.success())
  }

  #[tokio::test]
  async fn a_process_ends_when_the_runner_s_pipe_closes() {
    let mut sleeper = Command::new("sleep").arg("300").kill_on_drop(true).spawn().unwrap();
    let pid = sleeper.id().unwrap();
    let mut tether = watch(pid);
    let watchman = tether.watchman.as_mut().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(running(pid), "the process runs while the runner does");
    // What a runner killed outright leaves: its end of the pipe closed,
    // the watchman itself untouched.
    drop(watchman.stdin.take());
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), sleeper.wait())
      .await
      .expect("the process ends with the runner")
      .unwrap();
    assert!(!ended.success());
    assert!(!running(pid));
  }
}
