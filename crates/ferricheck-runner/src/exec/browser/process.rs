//! Child-process invocation for `ferridriver`: direct or inside a sandbox
//! container, with bounded output capture and process-group teardown.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use ferricheck_core::ErrorCause;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{MAX_LOG, tail};
use crate::exec::{Context, Outcome, STOP, STOP_GRACE};
use crate::sandbox::Container;
use crate::secrets::Secrets;
use crate::worker::{ClientError, WorkerClient, WorkerErrorCode};

const PROXY_VARIABLES: [&str; 6] = [
  "HTTPS_PROXY",
  "https_proxy",
  "HTTP_PROXY",
  "http_proxy",
  "ALL_PROXY",
  "all_proxy",
];

/// ferridriver as a job runs it: a child of the runner's, or, for a job in a
/// sandbox, a process in the job's container started through the runtime.
pub(crate) struct Ferridriver {
  program: PathBuf,
  dir: PathBuf,
  args: Vec<OsString>,
  env: Vec<(OsString, OsString)>,
  env_removed: Vec<OsString>,
  sandbox: Option<Arc<Container>>,
  /// The process's end of the pipe [`Ferridriver::tie`] made, when it did.
  input: Option<std::io::PipeReader>,
}

impl Ferridriver {
  pub(super) fn new(program: impl Into<PathBuf>, dir: &Path) -> Self {
    Self {
      program: program.into(),
      dir: dir.to_path_buf(),
      args: Vec::new(),
      env: Vec::new(),
      env_removed: Vec::new(),
      sandbox: None,
      input: None,
    }
  }

  pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
    self.args.push(arg.as_ref().to_owned());
    self
  }

  pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
  where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
  {
    self.args.extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
    self
  }

  pub(crate) fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
    let key = key.as_ref().to_owned();
    self.env_removed.retain(|name| *name != key);
    self.env.retain(|(name, _)| *name != key);
    self.env.push((key, value.as_ref().to_owned()));
    self
  }

  /// Removes `name` from the child's environment, both for direct processes
  /// and inside a sandbox container (where the image may set it).
  pub(crate) fn env_remove(&mut self, name: &str) -> &mut Self {
    let key = OsString::from(name);
    self.env.retain(|(existing, _)| *existing != key);
    if !self.env_removed.contains(&key) {
      self.env_removed.push(key);
    }
    self
  }

  /// Ties a long-lived process to the runner: its standard input becomes a
  /// pipe whose other end the runner holds, which the system closes when the
  /// runner exits however it does, and `--exit-with-stdin` ends the process
  /// then, browsers and all. Dropping the returned end ends it on purpose.
  /// In a sandbox nothing is needed, and `None` comes back: the container
  /// ends with the runner, and the sandbox's own input carries the
  /// environment.
  pub(crate) fn tie(&mut self) -> std::io::Result<Option<std::io::PipeWriter>> {
    if self.sandbox.is_some() {
      return Ok(None);
    }
    let (reader, writer) = std::io::pipe()?;
    self.input = Some(reader);
    self.arg("--exit-with-stdin");
    Ok(Some(writer))
  }

  /// The process to spawn, its output piped and its input closed unless
  /// [`Ferridriver::tie`] gave it a pipe.
  pub(crate) fn command(&self) -> std::io::Result<Command> {
    if let Some(container) = &self.sandbox {
      if self.env_removed.is_empty() {
        return container.exec(&self.dir, &self.env, "ferridriver", &self.args);
      }
      let mut args = Vec::with_capacity(self.env_removed.len() * 2 + 1 + self.args.len());
      for name in &self.env_removed {
        args.push(OsString::from("-u"));
        args.push(name.clone());
      }
      args.push(OsString::from("ferridriver"));
      args.extend(self.args.iter().cloned());
      return container.exec(&self.dir, &self.env, "env", &args);
    }
    let mut command = Command::new(&self.program);
    // A group of its own, which the browsers it launches join, so stopping
    // the job stops them too.
    #[cfg(unix)]
    command.process_group(0);
    command
      .current_dir(&self.dir)
      .env_clear()
      .envs(self.env.iter().map(|(key, value)| (key, value)))
      .args(&self.args)
      .stdin(match &self.input {
        Some(input) => Stdio::from(input.try_clone()?),
        None => Stdio::null(),
      })
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);
    Ok(command)
  }

  /// The exit status as ferridriver gave it. In a sandbox the runtime
  /// reports its own failures (125 to 127) and a process a signal ended (128
  /// and above) in the status, which a process of the runner's would have
  /// had no status for.
  fn code(&self, status: std::process::ExitStatus) -> Option<i32> {
    status.code().filter(|code| self.sandbox.is_none() || *code < 125)
  }
}

pub(crate) fn command(ctx: &Context, dir: &Path, secrets: &Secrets) -> Ferridriver {
  let mut command = Ferridriver::new(&ctx.ferridriver, dir);
  command.sandbox.clone_from(&ctx.sandbox);
  command.env("NO_COLOR", "1").env("FERRIDRIVER_NO_INHERIT", "1");
  // Release Firefox takes ferridriver's dummy remote-settings server only
  // with this set; without it Firefox asks Mozilla's through the job's
  // proxy before the BiDi session exists, and the proxy's 407 can hold the
  // session's start for a minute.
  command.env("MOZ_REMOTE_SETTINGS_DEVTOOLS", "1");
  // What the browser itself needs to start; nothing else of the runner's.
  // A sandbox's image supplies its own.
  if ctx.sandbox.is_none() {
    for key in [
      "PATH",
      "HOME",
      "TMPDIR",
      "LANG",
      "XDG_CACHE_HOME",
      "PLAYWRIGHT_BROWSERS_PATH",
      "FERRIDRIVER_BROWSERS_PATH",
      "DISPLAY",
    ] {
      if let Some(value) = std::env::var_os(key) {
        command.env(key, value);
      }
    }
  }
  // A script's own requests go where the job's connections go: through its
  // egress proxy, loopback included, or else where the runner's do.
  match &ctx.egress {
    Some(egress) => {
      let url = egress.url();
      for key in PROXY_VARIABLES {
        command.env(key, &url);
      }
    },
    None => {
      for key in PROXY_VARIABLES.iter().chain(&["NO_PROXY", "no_proxy"]) {
        if let Some(value) = std::env::var_os(key) {
          command.env(key, value);
        }
      }
    },
  }
  // The control plane refuses these names; a runner does not trust that,
  // since a value under one would replace what the child loads with.
  for var in secrets.vars() {
    if ferricheck_core::protocol::reserved_env_name(&var.name) {
      tracing::warn!(name = %var.name, "ignoring a job value under a name the runner reserves");
      continue;
    }
    command.env(&var.name, &var.value);
  }
  command
}

pub(crate) struct Finished {
  pub(crate) success: bool,
  /// The exit status; absent when a signal ended the child.
  pub(crate) code: Option<i32>,
  pub(crate) stdout: String,
  pub(crate) stderr: String,
}

/// Runs ferridriver to the end. A failure to start it or read from it is the
/// runner's; one that outlives its time limit is the check's, which set it.
/// A child that overruns, or whose job the control plane takes away, is
/// asked to stop and killed if it has not within [`STOP_GRACE`].
pub(crate) async fn run_child(
  ferridriver: Ferridriver,
  limit: Duration,
  max_stdout: usize,
) -> Result<Finished, (ErrorCause, String)> {
  let platform = |message: String| (ErrorCause::Platform, message);
  let mut child = ferridriver
    .command()
    .and_then(|mut command| command.spawn())
    .map_err(|e| platform(format!("Could not start ferridriver: {e}")))?;
  let group = ferridriver
    .sandbox
    .is_none()
    .then(|| child.id().map(crate::groups::Group::track))
    .flatten();
  let mut stdout = child.stdout.take().ok_or_else(|| platform("No stdout".to_owned()))?;
  let mut stderr = child.stderr.take().ok_or_else(|| platform("No stderr".to_owned()))?;
  let stop = STOP.try_with(Clone::clone).ok();
  let ended = {
    let read = async {
      let (mut out, mut err) = (Vec::new(), Vec::new());
      let (a, b) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
      a.and(b).map(|_| (out, err))
    };
    let work = async { tokio::join!(read, child.wait()) };
    let stopped = async {
      match &stop {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
      }
    };
    tokio::select! {
      (output, status) = work => Ok((output, status)),
      () = tokio::time::sleep(limit) => Err(false),
      () = stopped => Err(true),
    }
  };
  match ended {
    Ok((Ok((out, err)), Ok(status))) => Ok(Finished {
      success: status.success(),
      code: ferridriver.code(status),
      stdout: tail(&String::from_utf8_lossy(&out), max_stdout),
      stderr: tail(&String::from_utf8_lossy(&err), MAX_LOG),
    }),
    Ok((Err(error), _) | (_, Err(error))) => Err(platform(format!("Ferridriver I/O failed: {error}"))),
    Err(cancelled) => {
      stop_child(&mut child, group.as_ref()).await;
      if cancelled {
        Err(platform("The job was taken away before it finished".to_owned()))
      } else {
        Err((
          ErrorCause::Check,
          format!("The browser check did not finish within {} s", limit.as_secs()),
        ))
      }
    },
  }
}

/// SIGTERM, then SIGKILL once [`STOP_GRACE`] has passed: to the
/// whole group when there is one, so the browsers go with ferridriver.
async fn stop_child(child: &mut tokio::process::Child, group: Option<&crate::groups::Group>) {
  if let Some(group) = group {
    group.terminate();
    if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_err() {
      group.kill();
      let _ = child.kill().await;
    }
    return;
  }
  #[cfg(unix)]
  if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
    let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM);
    if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_ok() {
      return;
    }
  }
  let _ = child.kill().await;
}

/// Acquires a warm `ferridriver worker` client when running outside a sandbox
/// and `ctx.worker_pool` is enabled, supported, and has a live worker slot.
pub(crate) async fn acquire_warm_worker(ctx: &Context) -> Option<Arc<WorkerClient>> {
  if ctx.sandbox.is_some() {
    return None;
  }
  let pool = ctx.worker_pool.as_ref()?;
  if !pool.supports_worker().await {
    return None;
  }
  pool.acquire()
}

/// Returns `true` when `err` is a transport, protocol, or draining error that
/// should transparently fall back to cold `ferridriver` CLI execution rather
/// than failing the check.
pub(crate) fn worker_error_should_fallback(err: &ClientError) -> bool {
  matches!(
    err,
    ClientError::Spawn(_)
      | ClientError::Protocol(_)
      | ClientError::WorkerExited(_)
      | ClientError::Remote {
        code: WorkerErrorCode::UnsupportedProtocol | WorkerErrorCode::Draining,
        ..
      }
  )
}

/// Reads the current job's cancellation token, when executing inside `STOP`.
pub(crate) fn worker_stop_token() -> Option<tokio_util::sync::CancellationToken> {
  STOP.try_with(Clone::clone).ok()
}

/// Maps a terminal (non-fallback) worker error into an executor [`Outcome`].
pub(crate) fn worker_error_outcome(err: ClientError, duration_ms: u32, secrets: &Secrets) -> Outcome {
  match err {
    ClientError::Timeout { deadline, .. } => Outcome::error(
      duration_ms,
      format!("The browser check did not finish within {} s", deadline.as_secs()),
    ),
    ClientError::Cancelled { .. }
    | ClientError::Remote {
      code: WorkerErrorCode::Cancelled,
      ..
    } => Outcome::platform_error(duration_ms, "The job was taken away before it finished".to_owned()),
    ClientError::Remote {
      code: WorkerErrorCode::CompileError,
      message,
      ..
    } => Outcome::error(duration_ms, secrets.redact(&message)),
    ClientError::Remote {
      code: WorkerErrorCode::ExecutionError,
      message,
      ..
    } => Outcome::failed(
      duration_ms,
      secrets.redact(&message),
      ferricheck_core::protocol::RunDetail::default(),
    ),
    other => Outcome::platform_error(duration_ms, secrets.redact(&other.to_string())),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn env_remove_clears_existing_entry_and_tracks_removal() {
    let mut cmd = Ferridriver::new("ferridriver", Path::new("/tmp"));
    cmd.env("DISPLAY", ":0").env("WAYLAND_DISPLAY", "wayland-0");
    cmd.env_remove("DISPLAY");
    assert!(!cmd.env.iter().any(|(key, _)| key == "DISPLAY"));
    assert!(
      cmd
        .env
        .iter()
        .any(|(key, value)| key == "WAYLAND_DISPLAY" && value == "wayland-0")
    );
    assert_eq!(cmd.env_removed, vec![OsString::from("DISPLAY")]);
    // Re-setting a removed variable clears it from `env_removed`.
    cmd.env("DISPLAY", ":1");
    assert_eq!(cmd.env_removed, Vec::<OsString>::new());
    assert!(cmd.env.iter().any(|(key, value)| key == "DISPLAY" && value == ":1"));
  }
}
