//! The container a job runs in, as arguments to `docker run` or `podman
//! run`: both take the same ones for everything here.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ferricheck_core::sandbox::PROGRAM;

/// Where the job's processes keep everything that is not their job's
/// directory: a tmpfs, so it is bounded and gone with the container.
pub const SCRATCH: &str = "/tmp";

/// What one job's container may use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
  pub cpus: f64,
  /// Memory and swap together.
  pub memory_mb: u64,
  pub pids: u32,
  /// The scratch tmpfs, and what the job's directory may hold.
  pub disk_mb: u64,
}

impl Limits {
  /// The limits of a job that runs `workers` browsers at once.
  #[must_use]
  pub fn times(self, workers: u32) -> Self {
    let workers = workers.max(1);
    Self {
      cpus: self.cpus * f64::from(workers),
      memory_mb: self.memory_mb * u64::from(workers),
      pids: self.pids.saturating_mul(workers),
      disk_mb: self.disk_mb * u64::from(workers),
    }
  }

  /// Chromium keeps its renderers' shared memory in `/dev/shm`, whose
  /// default 64 MiB a page with large images exhausts.
  pub(super) fn shm_mb(self) -> u64 {
    (self.memory_mb / 4).clamp(64, 1024)
  }
}

/// A directory of the runner's the job sees at the same path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
  pub path: PathBuf,
  pub writable: bool,
}

/// Everything that decides a job's container.
#[derive(Debug, Clone)]
pub struct Spec<'a> {
  pub name: &'a str,
  pub image: &'a str,
  /// `uid:gid`, never root.
  pub user: &'a str,
  pub limits: Limits,
  pub mounts: &'a [Mount],
  /// The loopback port the job's egress proxy is expected on, inside.
  pub listen: u16,
  /// When the container ends whatever it is doing.
  pub deadline: Duration,
  pub labels: &'a [(&'a str, String)],
  /// A seccomp profile in place of the runtime's default one.
  pub seccomp: Option<&'a Path>,
  /// Optional OCI runtime passed as `--runtime <name>` (e.g. `runsc` for gVisor).
  pub docker_runtime: Option<&'a str>,
}

/// Why a spec cannot be run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
  #[error("the sandbox would run as root; give it a uid:gid other than 0")]
  Root,
  #[error("{0} is not a uid:gid pair")]
  User(String),
  #[error("{0} cannot be mounted: a mount needs an absolute path without commas")]
  Path(String),
  #[error("{0} is not a valid container runtime name")]
  Runtime(String),
}

/// The arguments after the runtime's name that start the job's container.
pub fn run_args(spec: &Spec<'_>) -> Result<Vec<OsString>, SpecError> {
  check_user(spec.user)?;
  let limits = spec.limits;
  let mut args: Vec<OsString> = Vec::new();
  let mut push = |items: &[&str]| args.extend(items.iter().map(OsString::from));
  push(&["run", "--rm", "--interactive", "--init", "--pull", "never"]);
  if let Some(runtime) = spec.docker_runtime {
    let runtime = runtime.trim();
    if runtime.is_empty() || runtime.starts_with('-') || runtime.chars().any(|c| c.is_whitespace() || c.is_control()) {
      return Err(SpecError::Runtime(runtime.to_owned()));
    }
    push(&["--runtime", runtime]);
  }
  push(&["--name", spec.name]);
  // The bridge's standard output is the job's traffic: a log driver would
  // keep a copy of all of it on the host.
  push(&["--log-driver", "none"]);
  // No interface but loopback: whatever the job ignores (proxy settings,
  // a raw socket from a script, WebRTC), the only way out is the bridge,
  // and the bridge hands every connection to the job's egress proxy.
  push(&["--network", "none"]);
  push(&["--user", spec.user]);
  push(&[
    "--read-only",
    "--cap-drop",
    "ALL",
    "--security-opt",
    "no-new-privileges",
  ]);
  let seccomp = spec.seccomp.map(|profile| format!("seccomp={}", profile.display()));
  if let Some(seccomp) = &seccomp {
    push(&["--security-opt", seccomp]);
  }
  let (cpus, memory, pids, shm) = (
    format!("{}", limits.cpus),
    format!("{}m", limits.memory_mb),
    limits.pids.to_string(),
    format!("{}m", limits.shm_mb()),
  );
  push(&["--cpus", &cpus, "--memory", &memory, "--memory-swap", &memory]);
  push(&["--pids-limit", &pids, "--shm-size", &shm, "--ulimit", "core=0"]);
  // When the host runs short of memory the kernel takes a job's browser
  // before the runner or anything else on the host: a job lost is one run
  // to retry, the runner lost is every job it holds.
  push(&["--oom-score-adj", "500"]);
  let scratch = format!("{SCRATCH}:rw,nosuid,nodev,size={}m,mode=1777", limits.disk_mb);
  push(&["--tmpfs", &scratch]);
  for (name, value) in [
    ("HOME", SCRATCH.to_owned()),
    ("TMPDIR", SCRATCH.to_owned()),
    ("XDG_CACHE_HOME", format!("{SCRATCH}/.cache")),
    ("XDG_CONFIG_HOME", format!("{SCRATCH}/.config")),
  ] {
    push(&["--env", &format!("{name}={value}")]);
  }
  for (name, value) in spec.labels {
    push(&["--label", &format!("{name}={value}")]);
  }
  for mount in spec.mounts {
    push(&["--mount", &bind(mount)?]);
  }
  let (listen, deadline) = (
    format!("127.0.0.1:{}", spec.listen),
    spec.deadline.as_secs().max(1).to_string(),
  );
  push(&["--entrypoint", PROGRAM, spec.image]);
  push(&["bridge", "--listen", &listen, "--deadline", &deadline]);
  Ok(args)
}

pub(super) fn check_user(user: &str) -> Result<(u32, u32), SpecError> {
  let parsed = user
    .split_once(':')
    .and_then(|(uid, gid)| Some((uid.parse::<u32>().ok()?, gid.parse::<u32>().ok()?)));
  match parsed {
    Some((0, _)) => Err(SpecError::Root),
    Some(ids) => Ok(ids),
    None => Err(SpecError::User(user.to_owned())),
  }
}

pub(super) fn mount_path(mount: &Mount) -> Result<&str, SpecError> {
  mount
    .path
    .to_str()
    .filter(|path| mount.path.is_absolute() && !path.contains(','))
    .ok_or_else(|| SpecError::Path(mount.path.display().to_string()))
}

fn bind(mount: &Mount) -> Result<String, SpecError> {
  let path = mount_path(mount)?;
  let mut bind = format!("type=bind,source={path},target={path}");
  if !mount.writable {
    bind.push_str(",readonly");
  }
  Ok(bind)
}

#[cfg(test)]
mod tests {
  use super::*;

  const LIMITS: Limits = Limits {
    cpus: 1.5,
    memory_mb: 2048,
    pids: 512,
    disk_mb: 1024,
  };

  fn spec<'a>(mounts: &'a [Mount], labels: &'a [(&'a str, String)]) -> Spec<'a> {
    Spec {
      name: "ferricheck-job-1",
      image: "registry.example.com/ferricheck-job@sha256:0123",
      user: "1000:1000",
      limits: LIMITS,
      mounts,
      listen: 41_234,
      deadline: Duration::from_secs(95),
      labels,
      seccomp: None,
      docker_runtime: None,
    }
  }

  fn args(spec: &Spec<'_>) -> Vec<String> {
    run_args(spec)
      .unwrap()
      .into_iter()
      .map(|arg| arg.into_string().unwrap())
      .collect()
  }

  /// The value following `flag`, every time it appears.
  fn values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
    args
      .windows(2)
      .filter(|pair| pair[0] == flag)
      .map(|pair| pair[1].as_str())
      .collect()
  }

  #[test]
  fn the_container_has_no_network_and_no_privilege() {
    let args = args(&spec(&[], &[]));
    assert_eq!(values(&args, "--network"), ["none"]);
    assert_eq!(values(&args, "--user"), ["1000:1000"]);
    assert_eq!(values(&args, "--cap-drop"), ["ALL"]);
    assert_eq!(values(&args, "--security-opt"), ["no-new-privileges"]);
    for flag in ["--read-only", "--rm", "--init", "--interactive"] {
      assert!(args.iter().any(|arg| arg == flag), "{flag} in {args:?}");
    }
    assert_eq!(values(&args, "--log-driver"), ["none"]);
    assert_eq!(values(&args, "--pull"), ["never"]);
    assert!(
      !args
        .iter()
        .any(|arg| arg.contains("unconfined") || arg == "--privileged"),
      "{args:?}"
    );
  }

  #[test]
  fn a_seccomp_profile_replaces_the_default_and_nothing_else() {
    let profile = PathBuf::from("/etc/ferricheck/seccomp.json");
    let spec = Spec {
      seccomp: Some(&profile),
      ..spec(&[], &[])
    };
    let args = args(&spec);
    assert_eq!(
      values(&args, "--security-opt"),
      ["no-new-privileges", "seccomp=/etc/ferricheck/seccomp.json"]
    );
  }

  #[test]
  fn docker_runtime_passes_runtime_flag_and_rejects_malformed_names() {
    let default_args = args(&spec(&[], &[]));
    let empty: [&str; 0] = [];
    assert_eq!(values(&default_args, "--runtime"), empty);

    let gvisor = Spec {
      docker_runtime: Some("runsc"),
      ..spec(&[], &[])
    };
    assert_eq!(values(&args(&gvisor), "--runtime"), ["runsc"]);

    for bad in ["", "   ", "--privileged", "run sc"] {
      let invalid = Spec {
        docker_runtime: Some(bad),
        ..spec(&[], &[])
      };
      assert!(matches!(run_args(&invalid), Err(SpecError::Runtime(_))), "{bad:?}");
    }
  }

  #[test]
  fn limits_bound_cpu_memory_processes_and_scratch() {
    let args = args(&spec(&[], &[]));
    assert_eq!(values(&args, "--cpus"), ["1.5"]);
    assert_eq!(values(&args, "--memory"), ["2048m"]);
    assert_eq!(values(&args, "--memory-swap"), ["2048m"], "no swap beyond the memory");
    assert_eq!(values(&args, "--pids-limit"), ["512"]);
    assert_eq!(values(&args, "--shm-size"), ["512m"]);
    assert_eq!(values(&args, "--ulimit"), ["core=0"]);
    assert_eq!(values(&args, "--oom-score-adj"), ["500"], "the first the kernel stops");
    assert_eq!(values(&args, "--tmpfs"), ["/tmp:rw,nosuid,nodev,size=1024m,mode=1777"]);
    assert!(values(&args, "--env").contains(&"HOME=/tmp"));
    let doubled = LIMITS.times(2);
    assert_eq!((doubled.cpus, doubled.memory_mb, doubled.pids), (3.0, 4096, 1024));
    assert_eq!(LIMITS.times(0), LIMITS, "a job runs at least one browser");
  }

  #[test]
  fn mounts_keep_their_paths_and_only_writable_ones_are_writable() {
    let mounts = [
      Mount {
        path: "/var/lib/ferricheck/0192".into(),
        writable: true,
      },
      Mount {
        path: "/var/lib/ferricheck/suites/trees/ab12".into(),
        writable: false,
      },
    ];
    let args = args(&spec(&mounts, &[]));
    assert_eq!(
      values(&args, "--mount"),
      [
        "type=bind,source=/var/lib/ferricheck/0192,target=/var/lib/ferricheck/0192",
        "type=bind,source=/var/lib/ferricheck/suites/trees/ab12,target=/var/lib/ferricheck/suites/trees/ab12,readonly",
      ]
    );
    for bad in ["relative/dir", "/var/lib/a,b"] {
      let mounts = [Mount {
        path: bad.into(),
        writable: true,
      }];
      assert!(
        matches!(run_args(&spec(&mounts, &[])), Err(SpecError::Path(_))),
        "{bad}"
      );
    }
  }

  #[test]
  fn the_bridge_listens_where_the_proxy_is_expected_until_the_deadline() {
    let labels = [("ferricheck.job", "0192".to_owned())];
    let args = args(&spec(&[], &labels));
    assert_eq!(values(&args, "--label"), ["ferricheck.job=0192"]);
    assert_eq!(values(&args, "--name"), ["ferricheck-job-1"]);
    let tail: Vec<&str> = args.iter().rev().take(6).rev().map(String::as_str).collect();
    assert_eq!(
      tail,
      [
        "registry.example.com/ferricheck-job@sha256:0123",
        "bridge",
        "--listen",
        "127.0.0.1:41234",
        "--deadline",
        "95",
      ]
    );
    assert_eq!(values(&args, "--entrypoint"), [PROGRAM]);
  }

  #[test]
  fn root_and_malformed_users_are_refused() {
    for (user, refused) in [
      ("0:0", SpecError::Root),
      ("0:1000", SpecError::Root),
      ("ferricheck", SpecError::User("ferricheck".into())),
      ("1000", SpecError::User("1000".into())),
    ] {
      let spec = Spec { user, ..spec(&[], &[]) };
      assert_eq!(run_args(&spec).unwrap_err(), refused, "{user}");
    }
  }
}
