//! Sandbox isolation: every job that runs a browser gets a fresh container
//! made for it and removed after it. ferridriver, the browser and the job's
//! code run inside; the runner stays outside with the control plane
//! connection and every credential, and the container is handed none of
//! them, not even the job's token: files and events leave through the
//! runner exactly as they do for a job run as a process.
//!
//! Containers are made through the runtime's command line, `docker` or
//! `podman`, which take the same arguments for everything used here, so one
//! code path serves both, and a runtime on another machine (`DOCKER_HOST`,
//! a Podman connection) works as it does for the operator's own commands.
//!
//! The container has no network, only loopback. Its main process, the
//! sandbox's bridge, listens there on the port of the job's egress proxy and
//! carries each connection over its standard input and output to the
//! runner, which hands it to the proxy: the job's tunnel, or the direct
//! upstream that refuses private addresses. A job that ignores its proxy
//! settings has no interface to leave by. The job's directory is shared at
//! the same path, so the executors read what ferridriver writes as they do
//! without a sandbox.

mod container;
pub mod spec;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use ferricheck_core::CheckConfig;
use ferricheck_core::protocol::Task;
use uuid::Uuid;

pub use container::Container;
pub use spec::{Limits, Mount};

/// The container runtime whose command line makes the sandboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum RuntimeKind {
  Docker,
  Podman,
}

impl RuntimeKind {
  const fn program(self) -> &'static str {
    match self {
      Self::Docker => "docker",
      Self::Podman => "podman",
    }
  }
}

#[derive(Debug, Clone, clap::Args)]
pub struct SandboxConfig {
  /// Run every browser job in a fresh container of `--sandbox-image`, made
  /// through this runtime: `docker` or `podman`. The runner then advertises
  /// `sandbox` isolation, which public pools require for work that runs
  /// customer code. Without it, jobs run as processes of the runner.
  #[arg(long = "sandbox", env = "FERRICHECK_SANDBOX", value_enum)]
  pub runtime: Option<RuntimeKind>,

  /// The runtime's command, when it is not `docker` or `podman` on `PATH`.
  #[arg(long = "sandbox-cli", env = "FERRICHECK_SANDBOX_CLI")]
  pub cli: Option<PathBuf>,

  /// The job image, pinned by digest: `registry.example.com/ferricheck-job@sha256:…`.
  /// It must already be on the machine or pullable; jobs never pull it.
  #[arg(long = "sandbox-image", env = "FERRICHECK_SANDBOX_IMAGE")]
  pub image: Option<String>,

  /// CPUs per job; a suite unit with several workers gets this many each.
  #[arg(long = "sandbox-cpus", env = "FERRICHECK_SANDBOX_CPUS", default_value_t = 2.0)]
  pub cpus: f64,

  /// Memory per job in MiB, swap included.
  #[arg(
    long = "sandbox-memory-mb",
    env = "FERRICHECK_SANDBOX_MEMORY_MB",
    default_value_t = 2048
  )]
  pub memory_mb: u64,

  /// Processes and threads per job.
  #[arg(long = "sandbox-pids", env = "FERRICHECK_SANDBOX_PIDS", default_value_t = 1024)]
  pub pids: u32,

  /// Disk per job in MiB: the size of the container's scratch space, and
  /// what the job may write to its directory before its container is
  /// killed.
  #[arg(long = "sandbox-disk-mb", env = "FERRICHECK_SANDBOX_DISK_MB", default_value_t = 2048)]
  pub disk_mb: u64,

  /// Seconds a job may run past its own time limit (the check's timeout,
  /// the unit's, the session's) before its container is killed. ferridriver
  /// starting and listing the tests come out of it.
  #[arg(long = "sandbox-grace", env = "FERRICHECK_SANDBOX_GRACE", default_value_t = 60)]
  pub grace_secs: u64,

  /// A seccomp profile to use instead of the runtime's default one.
  #[arg(long = "sandbox-seccomp", env = "FERRICHECK_SANDBOX_SECCOMP")]
  pub seccomp: Option<PathBuf>,

  /// The `uid:gid` jobs run as. The runner's own by default, so the job's
  /// directory is writable from both sides; never root.
  #[arg(long = "sandbox-user", env = "FERRICHECK_SANDBOX_USER")]
  pub user: Option<String>,
}

impl Default for SandboxConfig {
  fn default() -> Self {
    Self {
      runtime: None,
      cli: None,
      image: None,
      cpus: 2.0,
      memory_mb: 2048,
      pids: 1024,
      disk_mb: 2048,
      grace_secs: 60,
      seccomp: None,
      user: None,
    }
  }
}

/// How a job's sandbox is made. A container runtime's command line today; a
/// microVM backend (Firecracker) would be another variant answering the
/// same three questions: how to start one from a [`Plan`], how to run a
/// process in it, and how to destroy it.
#[derive(Debug, Clone)]
pub enum Backend {
  Container(Cli),
}

/// A container runtime's command line.
#[derive(Debug, Clone)]
pub struct Cli {
  pub kind: RuntimeKind,
  pub path: PathBuf,
}

/// What the runtime's command needs from the runner's environment to find
/// its daemon or its machine; nothing else of the runner's reaches it.
const RUNTIME_ENV: &[&str] = &[
  "PATH",
  "HOME",
  "USER",
  "TMPDIR",
  "DOCKER_HOST",
  "DOCKER_CONTEXT",
  "DOCKER_CONFIG",
  "DOCKER_CERT_PATH",
  "DOCKER_TLS_VERIFY",
  "DOCKER_API_VERSION",
  "CONTAINER_HOST",
  "CONTAINER_CONNECTION",
  "CONTAINER_SSHKEY",
  "CONTAINERS_CONF",
  "CONTAINERS_STORAGE_CONF",
  "XDG_RUNTIME_DIR",
  "XDG_CONFIG_HOME",
  "XDG_DATA_HOME",
];

impl Cli {
  fn command(&self) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(&self.path);
    command.env_clear();
    for key in RUNTIME_ENV {
      if let Some(value) = std::env::var_os(key) {
        command.env(key, value);
      }
    }
    command
  }

  async fn output(&self, args: &[&str]) -> anyhow::Result<std::process::Output> {
    let mut command = self.command();
    command.args(args).stdin(Stdio::null());
    let output = tokio::time::timeout(Duration::from_mins(10), command.output())
      .await
      .with_context(|| format!("{} {} did not finish", self.path.display(), args.join(" ")))?
      .with_context(|| format!("could not run {}", self.path.display()))?;
    Ok(output)
  }
}

/// The label naming the runner whose containers they are, so a runner that
/// starts again removes what a crash of it left.
const OWNER_LABEL: &str = "ferricheck.sandbox";
const NO_PROXY_PORT: u16 = 9;
const JOB_LABEL: &str = "ferricheck.job";

/// What every sandbox of this runner is made with.
#[derive(Debug)]
pub struct Runtime {
  backend: Backend,
  image: String,
  user: String,
  limits: Limits,
  grace: Duration,
  seccomp: Option<PathBuf>,
  owner: String,
}

impl Runtime {
  /// The runner's sandbox runtime, checked and ready, or `None` when jobs
  /// run as processes. Fails when the runtime cannot be reached or the
  /// image is not there and cannot be pulled.
  pub async fn new(config: &SandboxConfig, work_dir: &Path) -> anyhow::Result<Option<Arc<Self>>> {
    let Some(kind) = config.runtime else {
      return Ok(None);
    };
    let image = config
      .image
      .clone()
      .filter(|image| !image.trim().is_empty())
      .context("a sandboxed runner needs FERRICHECK_SANDBOX_IMAGE, the job image")?;
    if !image.contains("@sha256:") {
      tracing::warn!(
        image,
        "the job image is not pinned by digest; a tag can be moved under the runner"
      );
    }
    let user = match &config.user {
      Some(user) => user.clone(),
      None => own_user()?,
    };
    let runtime = Self {
      backend: Backend::Container(Cli {
        kind,
        path: config.cli.clone().unwrap_or_else(|| kind.program().into()),
      }),
      image,
      user,
      limits: Limits {
        cpus: config.cpus,
        memory_mb: config.memory_mb,
        pids: config.pids,
        disk_mb: config.disk_mb,
      },
      grace: Duration::from_secs(config.grace_secs),
      seccomp: config.seccomp.clone(),
      owner: ferricheck_core::suite::sha256_hex(work_dir.as_os_str().as_encoded_bytes())[..16].to_owned(),
    };
    spec::run_args(&runtime.spec("check", &[], 1, Duration::from_secs(1), runtime.limits))
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    runtime.prepare().await?;
    Ok(Some(Arc::new(runtime)))
  }

  fn cli(&self) -> &Cli {
    match &self.backend {
      Backend::Container(cli) => cli,
    }
  }

  /// Makes sure the runtime answers and has the image, and removes the
  /// containers an earlier run of this runner left.
  async fn prepare(&self) -> anyhow::Result<()> {
    let cli = self.cli();
    let version = cli.output(&["version"]).await?;
    if !version.status.success() {
      anyhow::bail!(
        "{} does not answer: {}",
        cli.path.display(),
        String::from_utf8_lossy(&version.stderr).trim()
      );
    }
    if !cli.output(&["image", "inspect", &self.image]).await?.status.success() {
      tracing::info!(image = self.image, "pulling the job image");
      let pulled = cli.output(&["pull", &self.image]).await?;
      if !pulled.status.success() {
        anyhow::bail!(
          "the job image {} is not on this machine and could not be pulled: {}",
          self.image,
          String::from_utf8_lossy(&pulled.stderr).trim()
        );
      }
    }
    let filter = format!("label={OWNER_LABEL}={}", self.owner);
    let left = cli.output(&["ps", "--all", "--quiet", "--filter", &filter]).await?;
    let ids: Vec<String> = String::from_utf8_lossy(&left.stdout)
      .split_whitespace()
      .map(str::to_owned)
      .collect();
    if !ids.is_empty() {
      tracing::info!(containers = ids.len(), "removing the sandboxes an earlier run left");
      let mut args = vec!["rm", "--force"];
      args.extend(ids.iter().map(String::as_str));
      cli.output(&args).await?;
    }
    tracing::info!(runtime = ?cli.kind, image = self.image, user = self.user, limits = ?self.limits, "sandbox isolation");
    Ok(())
  }

  fn spec<'a>(
    &'a self,
    name: &'a str,
    mounts: &'a [Mount],
    listen: u16,
    deadline: Duration,
    limits: Limits,
  ) -> spec::Spec<'a> {
    spec::Spec {
      name,
      image: &self.image,
      user: &self.user,
      limits,
      mounts,
      listen,
      deadline,
      labels: &[],
      seccomp: self.seccomp.as_deref(),
    }
  }

  /// The image jobs run in, as configured.
  #[must_use]
  pub fn image(&self) -> &str {
    &self.image
  }
}

/// The runner's own `uid:gid`, which jobs run as unless told otherwise.
#[cfg(unix)]
fn own_user() -> anyhow::Result<String> {
  let (uid, gid) = (nix::unistd::getuid().as_raw(), nix::unistd::getgid().as_raw());
  if uid == 0 {
    anyhow::bail!(
      "the runner runs as root, and its jobs never may: set FERRICHECK_SANDBOX_USER to a uid:gid that can write the work directory"
    );
  }
  Ok(format!("{uid}:{gid}"))
}

#[cfg(not(unix))]
fn own_user() -> anyhow::Result<String> {
  anyhow::bail!("set FERRICHECK_SANDBOX_USER to the uid:gid jobs run as")
}

/// One job's sandbox, before it starts.
pub struct Plan {
  pub runtime: Arc<Runtime>,
  pub job: Uuid,
  /// The job's egress proxy, where every connection it makes is handed;
  /// without one the sandbox reaches nothing.
  pub egress: Option<SocketAddr>,
  /// The job's own time limit; its container is killed `grace` after it.
  pub limit: Duration,
  /// Browsers the job runs at once; its limits are multiplied by it.
  pub workers: u32,
}

impl Plan {
  /// Starts the job's container with `mounts` shared into it, the first
  /// writable one being the job's directory whose size is watched.
  pub async fn start(&self, mounts: &[Mount]) -> anyhow::Result<Arc<Container>> {
    let runtime = &self.runtime;
    let name = format!("ferricheck-job-{}", self.job.simple());
    let deadline = self.limit + runtime.grace;
    let limits = runtime.limits.times(self.workers);
    let labels = [(OWNER_LABEL, runtime.owner.clone()), (JOB_LABEL, self.job.to_string())];
    // Without a proxy the bridge still listens, on a port nothing is told of.
    let listen = self.egress.map_or(NO_PROXY_PORT, |egress| egress.port());
    let spec = spec::Spec {
      labels: &labels,
      ..runtime.spec(&name, mounts, listen, deadline, limits)
    };
    let args = spec::run_args(&spec).map_err(|error| anyhow::anyhow!("{error}"))?;
    let disk = mounts
      .iter()
      .find(|mount| mount.writable)
      .map(|mount| (mount.path.clone(), limits.disk_mb));
    let container = Container::start(
      runtime.cli(),
      container::Start {
        name,
        args,
        egress: self.egress,
        deadline,
        disk,
      },
    )
    .await?;
    tracing::info!(job = %self.job, container = container.name(), startup_ms = container.startup().as_millis(), "sandbox started");
    Ok(container)
  }
}

/// How long a job may run by its own limits, before the runtime's grace.
#[must_use]
pub fn job_limit(task: &Task) -> Duration {
  match task {
    Task::Check { spec } => {
      let timeout = Duration::from_millis(u64::from(spec.timeout_ms));
      match spec.config {
        // Audits load the page once more after their own timeout to read
        // what it left.
        CheckConfig::Performance(_) | CheckConfig::Accessibility(_) => timeout + Duration::from_secs(30),
        // Each browser runs the script in turn.
        CheckConfig::Browser(ref browser) => timeout * u32::try_from(browser.targets().len()).unwrap_or(1),
        _ => timeout,
      }
    },
    Task::Suite(task) => Duration::from_millis(task.timeout_ms.max(60_000)),
    Task::Listing(_) => crate::exec::suite::LISTING_LIMIT,
    // A session may be extended while it runs, up to the plan's longest.
    Task::Session(task) => Duration::from_secs(u64::from(task.max_seconds.max(task.extendable_to))),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_job_s_limit_is_its_own_time() {
    let check: Task = serde_json::from_value(serde_json::json!({
      "type": "check", "checkId": null, "kind": "browser", "config": { "script": "x" },
      "timeoutMs": 30000, "degradedMs": null,
    }))
    .unwrap();
    assert_eq!(job_limit(&check), Duration::from_secs(30));
    let audit: Task = serde_json::from_value(serde_json::json!({
      "type": "check", "checkId": null, "kind": "accessibility", "config": { "url": "https://example.com" },
      "timeoutMs": 30000, "degradedMs": null,
    }))
    .unwrap();
    assert_eq!(job_limit(&audit), Duration::from_secs(60));
    let explore: Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "ferridriver", "url": "https://example.com",
      "maxSeconds": 60, "idleSeconds": 30, "explore": true,
    }))
    .unwrap();
    assert_eq!(job_limit(&explore), Duration::from_secs(60));
    let extendable: Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": uuid::Uuid::nil(), "kind": "cdp", "maxSeconds": 600, "idleSeconds": 300,
      "extendableTo": 3600,
    }))
    .unwrap();
    assert_eq!(
      job_limit(&extendable),
      Duration::from_secs(3600),
      "it may be extended while it runs"
    );
  }
}
