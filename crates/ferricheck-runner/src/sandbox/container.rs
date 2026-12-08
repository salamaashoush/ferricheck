//! One job's container: started with the bridge as its main process, the
//! bridge's standard input and output (or, in a pod, the runner's TCP
//! connection to it) carrying the job's connections, and destroyed when the
//! job ends, when its deadline passes, or when it writes more than its disk
//! allows.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ferricheck_core::mux::{Control, Handlers, Pipe, Streams, drive, piped, pump};
use ferricheck_core::sandbox::{BRIDGE_PORT, PROGRAM, READY, RUNNER_STREAMS_FROM, encode_env};
use ferricheck_core::tunnel::{OPEN_TIMEOUT, Opened, Refusal, answer, connect, literal, refuse_open};
use parking_lot::Mutex;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Backend, Kube, pod};

/// How long a container has to start and say its bridge listens. The image
/// is on the machine already, so this is the runtime's own start.
const STARTUP: Duration = Duration::from_secs(60);
/// The same for a pod, which the kubelet may still have to pull the image
/// for; one that cannot be scheduled says so at once.
const POD_STARTUP: Duration = Duration::from_mins(5);
const POD_POLL: Duration = Duration::from_millis(250);
/// Connections carried at once, both ways.
const STREAMS: usize = 512;
/// How long past its deadline the runner waits for the bridge to end the
/// container itself before it is killed from outside.
const KILL_AFTER: Duration = Duration::from_secs(5);
const DISK_EVERY: Duration = Duration::from_secs(2);
/// Lines of the runtime's own output kept to say why a container did not start.
const KEPT_LINES: usize = 20;

/// A job's running container.
pub struct Container {
  name: String,
  backend: Backend,
  streams: Arc<Streams>,
  /// Cancelled once the container is destroyed or its bridge is gone.
  stop: CancellationToken,
  child: tokio::sync::Mutex<Option<Child>>,
  /// Kept so the bridge's queue of text messages stays open.
  _texts: mpsc::Sender<String>,
  forwards: Mutex<HashMap<u16, SocketAddr>>,
  egress: Arc<Mutex<Option<SocketAddr>>>,
  listen_port: u16,
  standby_work_dir: Option<PathBuf>,
  destroyed: AtomicBool,
  /// From asking the runtime to the bridge listening.
  startup: std::sync::OnceLock<Duration>,
}

/// How a sandbox is made.
pub(super) enum Launch {
  /// The arguments to the runtime's `run`.
  Run(Vec<OsString>),
  /// A pod's manifest, and the token its bridge waits for.
  Pod { manifest: serde_json::Value, token: String },
}

/// What a container is started with.
pub(super) struct Start {
  pub(super) name: String,
  pub(super) launch: Launch,
  /// Where every connection the job makes is handed: its egress proxy.
  /// Without one, every connection is refused.
  pub(super) egress: Option<SocketAddr>,
  /// The loopback port the container's bridge listens on inside the sandbox.
  pub(super) listen_port: u16,
  /// Host directory mounted into a pre-booted standby container, if any.
  pub(super) standby_work_dir: Option<PathBuf>,
  pub(super) deadline: Duration,
  /// The job's directory and how much it may hold.
  pub(super) disk: Option<(PathBuf, u64)>,
}

impl Container {
  pub(super) async fn start(backend: &Backend, start: Start) -> anyhow::Result<Arc<Self>> {
    let began = Instant::now();
    let (out, outgoing) = mpsc::channel(1024);
    let streams = Streams::numbered_from(out, STREAMS, RUNNER_STREAMS_FROM);
    let (texts, queued) = mpsc::channel(1);
    let stop = CancellationToken::new();
    let (ready, listening) = oneshot::channel();
    let egress = Arc::new(Mutex::new(start.egress));
    let bridge = Bridge {
      streams: streams.clone(),
      egress: egress.clone(),
      stop: stop.clone(),
      ready,
    };
    let said = Arc::new(Mutex::new(Vec::new()));
    let (child, startup) = match (start.launch, backend) {
      (Launch::Run(args), Backend::Container(cli)) => {
        let mut child = cli
          .command()
          .args(&args)
          .stdin(Stdio::piped())
          .stdout(Stdio::piped())
          .stderr(Stdio::piped())
          .kill_on_drop(true)
          .spawn()
          .map_err(|error| anyhow::anyhow!("could not run {}: {error}", cli.path.display()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
          anyhow::bail!("the container runtime's standard streams were not opened");
        };
        tokio::spawn(log_lines(start.name.clone(), stderr, said.clone()));
        spawn_bridge(bridge, piped(stdout, stdin), outgoing, queued);
        (Some(child), STARTUP)
      },
      (Launch::Pod { manifest, token }, Backend::Kubernetes(kube)) => {
        match open_pod(kube, &start.name, &manifest, &token).await {
          Ok(connection) => {
            let (read, write) = connection.into_split();
            spawn_bridge(bridge, piped(read, write), outgoing, queued);
            (None, POD_STARTUP.saturating_sub(began.elapsed()))
          },
          Err(error) => {
            let _ = remove(backend, &start.name).status().await;
            return Err(error);
          },
        }
      },
      _ => anyhow::bail!("this sandbox's launch does not fit its backend"),
    };
    let container = Arc::new(Self {
      name: start.name,
      backend: backend.clone(),
      streams,
      stop: stop.clone(),
      child: tokio::sync::Mutex::new(child),
      _texts: texts,
      forwards: Mutex::new(HashMap::new()),
      egress,
      listen_port: start.listen_port,
      standby_work_dir: start.standby_work_dir,
      destroyed: AtomicBool::new(false),
      startup: std::sync::OnceLock::new(),
    });
    let started = tokio::select! {
      result = listening => result.is_ok(),
      () = stop.cancelled() => false,
      () = tokio::time::sleep(startup) => false,
    };
    if !started {
      container.destroy().await;
      let said = said.lock().join("\n");
      anyhow::bail!("the job's container did not start:\n{said}");
    }
    let _ = container.startup.set(began.elapsed());
    container.watch(start.deadline, start.disk);
    Ok(container)
  }

  #[must_use]
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Binds or clears the host egress proxy address this container's bridge
  /// forwards outbound connections to. Used when handing a pre-booted empty
  /// standby container to a single job.
  pub fn attach_egress(&self, egress: Option<SocketAddr>) {
    *self.egress.lock() = egress;
  }

  /// Loopback port the container's bridge listens on inside the sandbox.
  #[must_use]
  pub const fn proxy_port(&self) -> u16 {
    self.listen_port
  }

  /// Pre-mounted host scratch directory when this container was pre-booted
  /// as an empty standby sandbox; `None` for cold-started containers.
  #[must_use]
  pub fn work_dir(&self) -> Option<&Path> {
    self.standby_work_dir.as_deref()
  }

  /// How long the container took to start: the time a sandbox adds to a job.
  #[must_use]
  pub fn startup(&self) -> Duration {
    self.startup.get().copied().unwrap_or_default()
  }

  /// Ends the container at its deadline, or once its job's directory holds
  /// more than it may, whatever the runner is doing then.
  fn watch(self: &Arc<Self>, deadline: Duration, disk: Option<(PathBuf, u64)>) {
    let (container, stop) = (Arc::downgrade(self), self.stop.clone());
    tokio::spawn(async move {
      tokio::select! {
        () = tokio::time::sleep(deadline + KILL_AFTER) => {
          if let Some(container) = container.upgrade() {
            tracing::warn!(container = container.name, "the job ran past its deadline; killing its container");
            container.destroy().await;
          }
        },
        () = stop.cancelled() => {},
      }
    });
    let Some((dir, limit_mb)) = disk else {
      return;
    };
    let (container, stop) = (Arc::downgrade(self), self.stop.clone());
    tokio::spawn(async move {
      let limit = limit_mb * 1024 * 1024;
      loop {
        tokio::select! {
          () = tokio::time::sleep(DISK_EVERY) => {},
          () = stop.cancelled() => return,
        }
        let measured = dir.clone();
        let used = tokio::task::spawn_blocking(move || size_of(&measured))
          .await
          .unwrap_or(0);
        if used > limit {
          if let Some(container) = container.upgrade() {
            tracing::warn!(
              container = container.name,
              used,
              limit,
              "the job wrote more than its disk allows; killing its container"
            );
            container.destroy().await;
          }
          return;
        }
      }
    });
  }

  /// `program` run in the container from `dir`, with `env` added to the
  /// image's own environment. The values go to the sandbox's `exec` on its
  /// standard input, so neither the command line nor the runtime's own
  /// environment holds them.
  pub fn exec(
    &self,
    dir: &Path,
    env: &[(OsString, OsString)],
    program: &str,
    args: &[OsString],
  ) -> std::io::Result<Command> {
    let (reader, mut writer) = std::io::pipe()?;
    let payload = encode_env(env);
    // A pipe holds less than an environment may: the write finishes as the
    // sandbox reads, or fails once the command is dropped unspawned.
    std::thread::spawn(move || {
      let _ = writer.write_all(&payload);
    });
    let mut command = self.backend.cli().command();
    match &self.backend {
      Backend::Container(_) => {
        command
          .args(["exec", "--interactive", "--workdir"])
          .arg(dir)
          .arg(&self.name)
          .args([PROGRAM, "exec", "--", program]);
      },
      Backend::Kubernetes(kube) => {
        command
          .args([
            "exec",
            "--stdin",
            "--namespace",
            &kube.namespace,
            "--container",
            pod::CONTAINER,
            &self.name,
          ])
          .args(["--", PROGRAM, "exec", "--dir"])
          .arg(dir)
          .args(["--", program]);
      },
    }
    command
      .args(args)
      .stdin(Stdio::from(reader))
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);
    Ok(command)
  }

  /// A loopback port of the runner's that reaches `port` on the
  /// container's own loopback, where a session's browser listens.
  pub async fn forward(&self, port: u16) -> std::io::Result<SocketAddr> {
    if let Some(address) = self.forwards.lock().get(&port) {
      return Ok(*address);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    self.forwards.lock().insert(port, address);
    let (streams, stop) = (self.streams.clone(), self.stop.clone());
    tokio::spawn(async move {
      loop {
        let accepted = tokio::select! {
          accepted = listener.accept() => accepted,
          () = stop.cancelled() => return,
        };
        let Ok((connection, _)) = accepted else { return };
        let streams = streams.clone();
        tokio::spawn(async move {
          match connect(&streams, "127.0.0.1", port, (None, None), OPEN_TIMEOUT).await {
            Ok((sender, receiver)) => {
              pump(connection, sender, receiver).await;
            },
            Err(refusal) => tracing::debug!(port, %refusal, "a connection into the sandbox was not opened"),
          }
        });
      }
    });
    Ok(address)
  }

  /// A URL on the container's loopback (`ws://127.0.0.1:9222/...`), as the
  /// runner reaches it through [`Container::forward`].
  pub async fn reach(&self, inside: &str) -> anyhow::Result<String> {
    let mut url = url::Url::parse(inside)?;
    let port = url
      .port()
      .filter(|_| url.host_str().and_then(literal).is_some_and(|ip| ip.is_loopback()))
      .ok_or_else(|| anyhow::anyhow!("{inside} is not on the sandbox's loopback"))?;
    let outside = self.forward(port).await?;
    url
      .set_ip_host(outside.ip())
      .and_then(|()| url.set_port(Some(outside.port())))
      .map_err(|()| anyhow::anyhow!("{inside} cannot be pointed elsewhere"))?;
    Ok(url.into())
  }

  /// `host:port` on the container's loopback, as the runner reaches it.
  pub async fn reach_address(&self, inside: &str) -> anyhow::Result<String> {
    let reached = self.reach(&format!("tcp://{inside}")).await?;
    Ok(reached.trim_start_matches("tcp://").trim_end_matches('/').to_owned())
  }

  /// Removes the container and everything running in it. Waits for the
  /// runtime to say it is gone.
  pub async fn destroy(&self) {
    if self.destroyed.swap(true, Ordering::SeqCst) {
      return;
    }
    let mut remove = remove(&self.backend, &self.name);
    match tokio::time::timeout(Duration::from_secs(30), remove.status()).await {
      Ok(Ok(status)) if status.success() => {},
      outcome => tracing::warn!(container = self.name, ?outcome, "removing a job's container failed"),
    }
    self.stop.cancel();
    if let Some(mut child) = self.child.lock().await.take() {
      let _ = child.kill().await;
    }
  }
}

impl Drop for Container {
  fn drop(&mut self) {
    if self.destroyed.load(Ordering::SeqCst) {
      return;
    }
    self.stop.cancel();
    let mut remove = remove(&self.backend, &self.name);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
      runtime.spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(30), remove.status()).await;
      });
    }
  }
}

/// The command that removes the sandbox `name` and waits until it is gone.
fn remove(backend: &Backend, name: &str) -> Command {
  let mut command = backend.cli().command();
  match backend {
    Backend::Container(_) => command.args(["rm", "--force", name]),
    Backend::Kubernetes(kube) => command.args([
      "delete",
      "pod",
      name,
      "--namespace",
      &kube.namespace,
      "--ignore-not-found",
      "--grace-period=1",
    ]),
  };
  command
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
  command
}

/// Makes the job's pod, waits for it to run, and opens the bridge's pipe:
/// a connection to the pod that starts with the token its bridge waits for.
async fn open_pod(kube: &Kube, name: &str, manifest: &serde_json::Value, token: &str) -> anyhow::Result<TcpStream> {
  let began = Instant::now();
  let mut create = kube.cli.command();
  create
    .args(["create", "--namespace", &kube.namespace, "--filename", "-"])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
  let mut child = create
    .spawn()
    .map_err(|error| anyhow::anyhow!("could not run {}: {error}", kube.cli.path.display()))?;
  if let Some(mut stdin) = child.stdin.take() {
    stdin.write_all(&serde_json::to_vec(manifest)?).await?;
  }
  let created = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
    .await
    .map_err(|_| anyhow::anyhow!("kubectl create did not finish"))??;
  if !created.status.success() {
    anyhow::bail!(
      "the job's pod was not made: {}",
      String::from_utf8_lossy(&created.stderr).trim()
    );
  }
  let address = loop {
    if began.elapsed() > POD_STARTUP {
      anyhow::bail!("the job's pod did not start within {} seconds", POD_STARTUP.as_secs());
    }
    let status = kube
      .cli
      .output(&["get", "pod", name, "--namespace", &kube.namespace, "--output", "json"])
      .await?;
    if status.status.success() {
      let status: serde_json::Value = serde_json::from_slice(&status.stdout)?;
      match pod::started(&status) {
        pod::Started::Running(ip) => break ip,
        pod::Started::Failed(reason) => anyhow::bail!("the job's pod did not start: {reason}"),
        pod::Started::Waiting => {},
      }
    }
    tokio::time::sleep(POD_POLL).await;
  };
  let ip: std::net::IpAddr = address
    .parse()
    .map_err(|_| anyhow::anyhow!("the job's pod has the address {address}"))?;
  loop {
    match TcpStream::connect((ip, BRIDGE_PORT)).await {
      Ok(mut connection) => {
        connection.set_nodelay(true)?;
        connection.write_all(format!("{token}\n").as_bytes()).await?;
        return Ok(connection);
      },
      Err(error) if began.elapsed() > POD_STARTUP => {
        anyhow::bail!("the job's pod at {ip} does not answer on {BRIDGE_PORT}: {error}");
      },
      Err(_) => tokio::time::sleep(POD_POLL).await,
    }
  }
}

/// The runner's end of a container's bridge.
struct Bridge {
  streams: Arc<Streams>,
  egress: Arc<Mutex<Option<SocketAddr>>>,
  stop: CancellationToken,
  ready: oneshot::Sender<()>,
}

fn spawn_bridge<S>(
  bridge: Bridge,
  pipe: S,
  outgoing: mpsc::Receiver<ferricheck_core::mux::Outgoing>,
  queued: mpsc::Receiver<String>,
) where
  S: futures::Stream<Item = Result<ferricheck_core::mux::Piped, std::io::Error>>
    + futures::Sink<ferricheck_core::mux::Piped>
    + Send
    + Unpin
    + 'static,
{
  let Bridge {
    streams,
    egress,
    stop,
    ready,
  } = bridge;
  let opener = streams.clone();
  let mut ready = Some(ready);
  let handlers = Handlers {
    open: move |control: Control| outward(&opener, &control, *egress.lock()),
    text: move |text: String| {
      if text == READY
        && let Some(ready) = ready.take()
      {
        let _ = ready.send(());
      }
    },
  };
  tokio::spawn(async move {
    drive(Pipe, pipe, streams, outgoing, queued, handlers, stop.clone()).await;
    stop.cancel();
  });
}

/// A connection the job opened: whatever it names, it goes to the job's
/// egress proxy, which is where the reachability policy or the tunnel
/// applies. The bridge runs code the job could have replaced, so nothing it
/// says chooses the destination.
fn outward(streams: &Arc<Streams>, control: &Control, egress: Option<SocketAddr>) {
  let &Control::StreamConnect { stream, .. } = control else {
    refuse_open(streams, control);
    return;
  };
  let Some(halves) = streams.open(stream) else {
    streams.refuse(stream, "the job is carrying as many connections as it can");
    return;
  };
  tokio::spawn(async move {
    let Some(egress) = egress else {
      let refusal = Refusal::new(Opened::Refused, "this sandbox has no network");
      answer(&halves, Some(&refusal)).await;
      return;
    };
    match TcpStream::connect(egress).await {
      Ok(connection) => {
        if answer(&halves, None).await {
          let (sender, receiver) = halves;
          pump(connection, sender, receiver).await;
        }
      },
      Err(error) => {
        let refusal = Refusal::new(Opened::Unreachable, format!("the job's egress proxy: {error}"));
        answer(&halves, Some(&refusal)).await;
      },
    }
  });
}

async fn log_lines(name: String, stderr: tokio::process::ChildStderr, said: Arc<Mutex<Vec<String>>>) {
  let mut lines = BufReader::new(stderr).lines();
  while let Ok(Some(line)) = lines.next_line().await {
    tracing::debug!(container = name, line, "sandbox");
    let mut said = said.lock();
    if said.len() < KEPT_LINES {
      said.push(line);
    }
  }
}

/// Bytes under `dir`, links not followed.
fn size_of(dir: &Path) -> u64 {
  let mut total = 0;
  let mut pending = vec![dir.to_path_buf()];
  while let Some(dir) = pending.pop() {
    let Ok(entries) = std::fs::read_dir(&dir) else { continue };
    for entry in entries.flatten() {
      let Ok(meta) = entry.metadata() else { continue };
      if meta.is_dir() {
        pending.push(entry.path());
      } else {
        total += meta.len();
      }
    }
  }
  total
}

impl ferricheck_exec::hooks::SandboxExec for Container {
  fn work_dir(&self) -> Option<&Path> {
    Self::work_dir(self)
  }

  fn exec(
    &self,
    dir: &Path,
    env: &[(OsString, OsString)],
    program: &str,
    args: &[OsString],
  ) -> std::io::Result<Command> {
    Self::exec(self, dir, env, program, args)
  }

  fn reach<'a>(&'a self, endpoint: &'a str) -> ferricheck_exec::hooks::BoxFuture<'a, anyhow::Result<String>> {
    Box::pin(Self::reach(self, endpoint))
  }

  fn reach_address<'a>(&'a self, address: &'a str) -> ferricheck_exec::hooks::BoxFuture<'a, anyhow::Result<String>> {
    Box::pin(Self::reach_address(self, address))
  }
}
