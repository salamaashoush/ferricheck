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
//! On Kubernetes a job is a pod of its own made through `kubectl`, in a
//! gVisor or Kata `RuntimeClass`, on the runner's node (`pod`).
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
pub mod pod;
pub mod spec;
pub mod standby;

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
pub use standby::{
  RuntimeStandbySandbox, StandbyConfig, StandbyLease, StandbyPool, StandbySandbox, StandbySpawner, StandbyStats,
};

/// The container runtime whose command line makes the sandboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum RuntimeKind {
  Docker,
  Podman,
  Kubernetes,
}

impl RuntimeKind {
  const fn program(self) -> &'static str {
    match self {
      Self::Docker => "docker",
      Self::Podman => "podman",
      Self::Kubernetes => "kubectl",
    }
  }
}

#[derive(Debug, Clone, clap::Args)]
pub struct SandboxConfig {
  /// Run every browser job in a fresh container of `--sandbox-image`, made
  /// through this runtime: `docker`, `podman`, or `kubernetes` for a pod
  /// per job made through `kubectl`. The runner then advertises
  /// `sandbox` isolation, which public pools require for work that runs
  /// customer code. Without it, jobs run as processes of the runner.
  #[arg(long = "sandbox", env = "FERRICHECK_SANDBOX", value_enum)]
  pub runtime: Option<RuntimeKind>,

  /// The runtime's command, when it is not `docker`, `podman` or `kubectl`
  /// on `PATH`.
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

  /// A seccomp profile to use instead of the runtime's default one. On
  /// Kubernetes, a path under the kubelet's seccomp directory.
  #[arg(long = "sandbox-seccomp", env = "FERRICHECK_SANDBOX_SECCOMP")]
  pub seccomp: Option<PathBuf>,

  /// OCI runtime passed as `--runtime <name>` to `docker run` / `podman run`
  /// (for example `runsc` for gVisor or `kata-runtime` for Kata Containers).
  #[arg(long = "sandbox-docker-runtime", env = "FERRICHECK_SANDBOX_DOCKER_RUNTIME")]
  pub docker_runtime: Option<String>,

  #[command(flatten)]
  pub kubernetes: KubernetesConfig,

  /// The `uid:gid` jobs run as. The runner's own by default, so the job's
  /// directory is writable from both sides; never root.
  #[arg(long = "sandbox-user", env = "FERRICHECK_SANDBOX_USER")]
  pub user: Option<String>,

  #[command(flatten)]
  pub standby: StandbyConfig,
}

/// Where and how job pods are made, for `--sandbox kubernetes`. The Helm
/// chart sets every one of these.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct KubernetesConfig {
  /// The namespace job pods are made in; the runner's own by default.
  #[arg(long = "sandbox-namespace", env = "FERRICHECK_SANDBOX_NAMESPACE")]
  pub namespace: Option<String>,

  /// The `RuntimeClass` job pods run in: `gvisor`, `kata`, or whatever the
  /// cluster calls its sandboxed runtime. Required: it is the isolation.
  #[arg(long = "sandbox-runtime-class", env = "FERRICHECK_SANDBOX_RUNTIME_CLASS")]
  pub runtime_class: Option<String>,

  /// The node this runner runs on (`spec.nodeName`), where job pods run
  /// so they can share its work directory.
  #[arg(long = "sandbox-node", env = "FERRICHECK_SANDBOX_NODE")]
  pub node: Option<String>,

  /// This runner's pod (`metadata.name`), which owns its job pods.
  #[arg(long = "sandbox-owner-pod", env = "FERRICHECK_SANDBOX_OWNER_POD")]
  pub owner_pod: Option<String>,

  /// This runner's pod's `metadata.uid`.
  #[arg(long = "sandbox-owner-uid", env = "FERRICHECK_SANDBOX_OWNER_UID")]
  pub owner_uid: Option<String>,

  /// The network policy that must shut job pods in before any is made.
  #[arg(
    long = "sandbox-network-policy",
    env = "FERRICHECK_SANDBOX_NETWORK_POLICY",
    default_value = "ferricheck-sandbox-jobs"
  )]
  pub network_policy: String,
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
      docker_runtime: None,
      user: None,
      kubernetes: KubernetesConfig {
        network_policy: "ferricheck-sandbox-jobs".to_owned(),
        ..KubernetesConfig::default()
      },
      standby: StandbyConfig::default(),
    }
  }
}

/// How a job's sandbox is made. Each variant answers the same three
/// questions: how to start one from a [`Plan`], how to run a process in it,
/// and how to destroy it.
#[derive(Debug, Clone)]
pub enum Backend {
  /// A container runtime's command line.
  Container(Cli),
  /// A pod per job, through `kubectl`.
  Kubernetes(Kube),
}

/// Where job pods are made.
#[derive(Debug, Clone)]
pub struct Kube {
  pub cli: Cli,
  pub namespace: String,
  pub runtime_class: String,
  pub node: String,
  pub owner: Option<pod::Owner>,
  pub network_policy: String,
}

impl Backend {
  fn cli(&self) -> &Cli {
    match self {
      Self::Container(cli) => cli,
      Self::Kubernetes(kube) => &kube.cli,
    }
  }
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
  "KUBECONFIG",
  "KUBERNETES_SERVICE_HOST",
  "KUBERNETES_SERVICE_PORT",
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
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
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
/// Non-privileged loopback port that pre-booted empty standby containers listen
/// on inside their isolated network namespace; outbound connections are refused
/// until a job binds its egress proxy via [`Container::attach_egress`].
const STANDBY_PROXY_PORT: u16 = 18_080;
/// Maximum check or session execution lifetime reserved beyond a standby
/// container's idle TTL so a container claimed right before idle expiry still
/// completes its job.
pub const STANDBY_MAX_JOB_DURATION: Duration = Duration::from_secs(300);
const JOB_LABEL: &str = "ferricheck.job";
const STANDBY_LABEL: &str = "ferricheck.standby";

/// What every sandbox of this runner is made with.
#[derive(Debug)]
pub struct Runtime {
  backend: Backend,
  image: String,
  user: String,
  limits: Limits,
  grace: Duration,
  seccomp: Option<PathBuf>,
  oci_engine: Option<String>,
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
    let cli = Cli {
      kind,
      path: config.cli.clone().unwrap_or_else(|| kind.program().into()),
    };
    let work_dir_owner = ferricheck_core::suite::sha256_hex(work_dir.as_os_str().as_encoded_bytes())[..16].to_owned();
    let (backend, owner) = match kind {
      RuntimeKind::Docker | RuntimeKind::Podman => (Backend::Container(cli), work_dir_owner),
      RuntimeKind::Kubernetes => {
        let kube = kube(&config.kubernetes, cli)?;
        let owner = kube.owner.as_ref().map_or(work_dir_owner, |owner| owner.name.clone());
        (Backend::Kubernetes(kube), owner)
      },
    };
    let runtime = Self {
      backend,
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
      oci_engine: config
        .docker_runtime
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned),
      owner,
    };
    runtime
      .launch("check", &[], 1, Duration::from_secs(1), runtime.limits, &[])
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    runtime.prepare().await?;
    Ok(Some(Arc::new(runtime)))
  }

  /// Makes sure the runtime answers and has the image, and removes the
  /// containers an earlier run of this runner left.
  async fn prepare(&self) -> anyhow::Result<()> {
    let cli = match &self.backend {
      Backend::Container(cli) => cli,
      Backend::Kubernetes(kube) => return self.prepare_kubernetes(kube).await,
    };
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

  /// Checks that the runner may make pods and exec into them, that the
  /// network policy shuts job pods in, and removes the pods an earlier
  /// run of this runner left. The image is the kubelet's to pull.
  async fn prepare_kubernetes(&self, kube: &Kube) -> anyhow::Result<()> {
    let ns = kube.namespace.as_str();
    for (verb, resource) in [
      ("create", "pods"),
      ("delete", "pods"),
      ("create", "pods/exec"),
      ("get", "networkpolicies"),
    ] {
      let can = kube.cli.output(&["auth", "can-i", verb, resource, "-n", ns]).await?;
      if String::from_utf8_lossy(&can.stdout).trim() != "yes" {
        anyhow::bail!(
          "the runner may not {verb} {resource} in the namespace {ns}: {}",
          String::from_utf8_lossy(&can.stderr).trim()
        );
      }
    }
    let policy = kube
      .cli
      .output(&["get", "networkpolicy", &kube.network_policy, "-n", ns, "-o", "json"])
      .await?;
    if !policy.status.success() {
      anyhow::bail!(
        "no network policy {} in the namespace {ns} shuts job pods in, so none is started: {}",
        kube.network_policy,
        String::from_utf8_lossy(&policy.stderr).trim()
      );
    }
    let policy: serde_json::Value = serde_json::from_slice(&policy.stdout).context("reading the network policy")?;
    pod::isolates(&policy).map_err(|reason| {
      anyhow::anyhow!(
        "the network policy {} does not shut job pods in: {reason}",
        kube.network_policy
      )
    })?;
    let selector = format!("{OWNER_LABEL}={}", self.owner);
    let removed = kube
      .cli
      .output(&[
        "delete",
        "pods",
        "-n",
        ns,
        "-l",
        &selector,
        "--ignore-not-found",
        "--wait=false",
      ])
      .await?;
    if !removed.status.success() {
      anyhow::bail!(
        "removing the pods an earlier run left failed: {}",
        String::from_utf8_lossy(&removed.stderr).trim()
      );
    }
    tracing::info!(namespace = ns, runtime_class = kube.runtime_class, node = kube.node, image = self.image, user = self.user, limits = ?self.limits, "sandbox isolation in Kubernetes pods");
    Ok(())
  }

  /// How the sandbox `name` is started, checked.
  fn launch(
    &self,
    name: &str,
    mounts: &[Mount],
    listen: u16,
    deadline: Duration,
    limits: Limits,
    labels: &[(&str, String)],
  ) -> Result<container::Launch, spec::SpecError> {
    match &self.backend {
      Backend::Container(_) => spec::run_args(&spec::Spec {
        name,
        image: &self.image,
        user: &self.user,
        limits,
        mounts,
        listen,
        deadline,
        labels,
        seccomp: self.seccomp.as_deref(),
        docker_runtime: self.oci_engine.as_deref(),
      })
      .map(container::Launch::Run),
      Backend::Kubernetes(kube) => {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let manifest = pod::manifest(&pod::PodSpec {
          name,
          namespace: &kube.namespace,
          image: &self.image,
          user: &self.user,
          limits,
          mounts,
          listen,
          deadline,
          labels,
          runtime_class: &kube.runtime_class,
          node: &kube.node,
          owner: kube.owner.as_ref(),
          seccomp: self.seccomp.as_deref(),
          token: &token,
        })?;
        Ok(container::Launch::Pod { manifest, token })
      },
    }
  }

  /// The image jobs run in, as configured.
  #[must_use]
  pub fn image(&self) -> &str {
    &self.image
  }

  /// Starts one empty single-use standby container with zero tenant files,
  /// zero secrets, and no egress attached.
  pub(crate) async fn start_standby(&self, work_dir: &Path, idle_ttl: Duration) -> anyhow::Result<Arc<Container>> {
    let name = standby_container_name();
    let deadline = idle_ttl + STANDBY_MAX_JOB_DURATION + self.grace;
    let limits = self.limits;
    let labels = [(OWNER_LABEL, self.owner.clone()), (STANDBY_LABEL, "true".to_owned())];
    let mounts = [Mount {
      path: work_dir.to_path_buf(),
      writable: true,
    }];
    let launch = self
      .launch(&name, &mounts, STANDBY_PROXY_PORT, deadline, limits, &labels)
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    let container = Container::start(
      &self.backend,
      container::Start {
        name,
        launch,
        egress: None,
        listen_port: STANDBY_PROXY_PORT,
        standby_work_dir: Some(work_dir.to_path_buf()),
        deadline,
        disk: Some((work_dir.to_path_buf(), limits.disk_mb)),
      },
    )
    .await?;
    tracing::debug!(
      container = container.name(),
      startup_ms = container.startup().as_millis(),
      "standby sandbox started"
    );
    Ok(container)
  }
}

/// Where job pods are made, from the runner's settings.
fn kube(config: &KubernetesConfig, cli: Cli) -> anyhow::Result<Kube> {
  let given = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
  let runtime_class = given(&config.runtime_class).context(
    "a Kubernetes sandbox needs FERRICHECK_SANDBOX_RUNTIME_CLASS, the gVisor or Kata RuntimeClass jobs run in",
  )?;
  let node = given(&config.node)
    .context("a Kubernetes sandbox needs FERRICHECK_SANDBOX_NODE, the runner's node (spec.nodeName)")?;
  let namespace = match given(&config.namespace) {
    Some(namespace) => namespace,
    None => std::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/namespace")
      .map(|namespace| namespace.trim().to_owned())
      .context("set FERRICHECK_SANDBOX_NAMESPACE: the runner is not in a pod that knows its namespace")?,
  };
  let owner = match (given(&config.owner_pod), given(&config.owner_uid)) {
    (Some(name), Some(uid)) => Some(pod::Owner { name, uid }),
    (None, None) => None,
    _ => anyhow::bail!("FERRICHECK_SANDBOX_OWNER_POD and FERRICHECK_SANDBOX_OWNER_UID go together"),
  };
  Ok(Kube {
    cli,
    namespace,
    runtime_class,
    node,
    owner,
    network_policy: config.network_policy.clone(),
  })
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

/// A container/pod name unique to this attempt of `job`, with an 8-character
/// random hex suffix so a redelivered job never collides with a terminating
/// sandbox while staying within Kubernetes' 63-character DNS-1123 limit.
fn container_name(job: Uuid) -> String {
  let bytes = *Uuid::new_v4().as_bytes();
  let suffix = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
  format!("ferricheck-job-{}-{suffix:08x}", job.simple())
}

/// A unique DNS-1123 container/pod name for an empty standby sandbox.
fn standby_container_name() -> String {
  format!("ferricheck-standby-{}", Uuid::new_v4().simple())
}

impl Plan {
  /// Starts the job's container with `mounts` shared into it, the first
  /// writable one being the job's directory whose size is watched.
  pub async fn start(&self, mounts: &[Mount]) -> anyhow::Result<Arc<Container>> {
    let runtime = &self.runtime;
    let name = container_name(self.job);
    let deadline = self.limit + runtime.grace;
    let limits = runtime.limits.times(self.workers);
    let labels = [(OWNER_LABEL, runtime.owner.clone()), (JOB_LABEL, self.job.to_string())];
    // Without a proxy the bridge still listens, on a port nothing is told of.
    let listen = self.egress.map_or(NO_PROXY_PORT, |egress| egress.port());
    let launch = runtime
      .launch(&name, mounts, listen, deadline, limits, &labels)
      .map_err(|error| anyhow::anyhow!("{error}"))?;
    let disk = mounts
      .iter()
      .find(|mount| mount.writable)
      .map(|mount| (mount.path.clone(), limits.disk_mb));
    let container = Container::start(
      &runtime.backend,
      container::Start {
        name,
        launch,
        egress: self.egress,
        listen_port: listen,
        standby_work_dir: None,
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
    let fixed: Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": Uuid::nil(), "kind": "ferridriver", "url": "https://example.com",
      "maxSeconds": 60, "idleSeconds": 30,
    }))
    .unwrap();
    assert_eq!(job_limit(&fixed), Duration::from_secs(60));
    let extendable: Task = serde_json::from_value(serde_json::json!({
      "type": "session", "sessionId": Uuid::nil(), "kind": "cdp", "maxSeconds": 600, "idleSeconds": 300,
      "extendableTo": 3600,
    }))
    .unwrap();
    assert_eq!(
      job_limit(&extendable),
      Duration::from_secs(3600),
      "it may be extended while it runs"
    );
  }

  #[test]
  fn container_names_are_valid_dns_labels_and_unique_across_redeliveries() {
    let job = Uuid::now_v7();
    let first = container_name(job);
    let second = container_name(job);
    let prefix = format!("ferricheck-job-{}-", job.simple());
    assert!(first.starts_with(&prefix), "{first}");
    assert!(second.starts_with(&prefix), "{second}");
    assert_eq!(first.len(), 56);
    assert!(first.len() <= 63);
    assert!(
      first
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
      "{first}"
    );
    assert_ne!(first, second);
  }

  #[test]
  fn standby_container_names_are_valid_dns_labels_and_unique() {
    let first = standby_container_name();
    let second = standby_container_name();
    assert!(first.starts_with("ferricheck-standby-"), "{first}");
    assert!(first.len() <= 63, "len={}", first.len());
    assert!(
      first
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
      "{first}"
    );
    assert_ne!(first, second);
  }
}
