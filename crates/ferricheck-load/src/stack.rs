//! The system under test: two replicas, a TCP balancer in front of them,
//! and the runner and agent processes scenarios start.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};

use crate::Args;

/// A key for this throwaway stack only.
const SECRET_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
pub const PUBLIC_URL: &str = "http://localhost:3015";
/// A public location the replicas declare, as the operator's own pools are,
/// and the key its runners join with; for this throwaway stack only.
pub const PUBLIC_LOCATION: &str = "load-public";
pub const PUBLIC_LOCATION_KEY: &str = "fcl_caG2cv4Vk3irVbco4iRrEmgL4XyVUQzFVhfe7zNEKrc";

pub struct Replica {
  pub port: u16,
  child: Option<Child>,
  alive: Arc<AtomicBool>,
}

impl Replica {
  pub fn url(&self) -> url::Url {
    url_of(&format!("http://127.0.0.1:{}/", self.port))
  }

  /// Where the replica serves `/metrics`: its port plus 1,000.
  pub fn metrics_url(&self) -> String {
    format!("http://127.0.0.1:{}/metrics", self.port.saturating_add(1000))
  }

  pub fn pid(&self) -> Option<u32> {
    self.child.as_ref().and_then(Child::id)
  }
}

pub struct Process {
  child: Child,
}

impl Process {
  pub fn pid(&self) -> Option<u32> {
    self.child.id()
  }

  /// Ends it at once, as a machine losing power would.
  pub async fn kill(&mut self) {
    let _ = self.child.start_kill();
    let _ = self.child.wait().await;
  }

  /// Asks it to stop, as an operator would, and kills it if it has not
  /// within a few seconds.
  async fn stop(&mut self) {
    if let Some(pid) = self.child.id() {
      let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status().await;
    }
    if tokio::time::timeout(Duration::from_secs(15), self.child.wait())
      .await
      .is_err()
    {
      self.kill().await;
    }
  }
}

pub struct Stack {
  pub work: PathBuf,
  pub bin: PathBuf,
  pub runner_bin: PathBuf,
  server: PathBuf,
  pub ferridriver: PathBuf,
  database_url: String,
  /// Each replica's API and background pools, when not the server's own
  /// defaults.
  pools: (Option<u32>, Option<u32>),
  pub replicas: Vec<Replica>,
  balancer: SocketAddr,
  processes: Vec<Process>,
  /// The session gateway's port and process, when the stack runs one.
  gateway: Option<(u16, Child)>,
}

fn url_of(text: &str) -> url::Url {
  url::Url::parse(text).unwrap_or_else(|_| unreachable!("a fixed URL shape: {text}"))
}

impl Stack {
  pub async fn start(args: &Args) -> anyhow::Result<Self> {
    let work = std::path::absolute(&args.work)?;
    std::fs::create_dir_all(work.join("logs"))?;
    let bin = std::path::absolute(&args.ferricheck)?;
    anyhow::ensure!(bin.exists(), "no ferricheck binary at {}", bin.display());
    let runner_bin = std::path::absolute(&args.runner)?;
    anyhow::ensure!(
      runner_bin.exists(),
      "no ferricheck-runner binary at {}",
      runner_bin.display()
    );
    let server = std::path::absolute(&args.server)?;
    anyhow::ensure!(server.exists(), "no ferricheck-server binary at {}", server.display());
    let ferridriver = if args.ferridriver.components().count() > 1 {
      std::path::absolute(&args.ferridriver)?
    } else {
      args.ferridriver.clone()
    };
    let mut stack = Self {
      work,
      bin,
      runner_bin,
      server,
      ferridriver,
      database_url: args.database_url.clone(),
      pools: (args.replica_pool, args.replica_background_pool),
      replicas: args
        .ports
        .iter()
        .map(|&port| Replica {
          port,
          child: None,
          alive: Arc::new(AtomicBool::new(false)),
        })
        .collect(),
      balancer: SocketAddr::from(([127, 0, 0, 1], 0)),
      processes: Vec::new(),
      gateway: None,
    };
    if let Some(port) = args.gateway {
      stack.start_gateway(port).await?;
    }
    for index in 0..stack.replicas.len() {
      stack.start_replica(index).await?;
    }
    stack.balancer = balance(stack.replicas.iter().map(|r| (r.port, r.alive.clone())).collect()).await?;
    Ok(stack)
  }

  /// Where runners, agents and clients that should survive a replica going
  /// away connect: a balancer passing each connection to a live replica.
  pub fn url(&self) -> url::Url {
    url_of(&format!("http://{}/", self.balancer))
  }

  /// `ferricheck-server gateway` on `port`, which session URLs then name: every
  /// session's runner socket and client meet there, not on a replica.
  async fn start_gateway(&mut self, port: u16) -> anyhow::Result<()> {
    let log = std::fs::File::create(self.work.join(format!("logs/gateway-{port}.log")))?;
    let mut command = Command::new(&self.server);
    command.arg("gateway");
    self.server_env(&mut command, port);
    let child = command
      .stdin(Stdio::null())
      .stdout(log.try_clone()?)
      .stderr(log)
      .kill_on_drop(true)
      .spawn()
      .with_context(|| format!("starting the gateway from {}", self.server.display()))?;
    self.gateway = Some((port, child));
    wait_ready(port).await
  }

  pub fn gateway_port(&self) -> Option<u16> {
    self.gateway.as_ref().map(|(port, _)| *port)
  }

  pub fn gateway_pid(&self) -> Option<u32> {
    self.gateway.as_ref().and_then(|(_, child)| child.id())
  }

  /// What every control-plane process of the stack is started with.
  fn server_env(&self, command: &mut Command, port: u16) {
    command
      .env_clear()
      .env("PATH", std::env::var("PATH").unwrap_or_default())
      .env("HOME", std::env::var("HOME").unwrap_or_default())
      .env("DATABASE_URL", &self.database_url)
      .env("FERRICHECK_BIND", format!("127.0.0.1:{port}"))
      .env("FERRICHECK_INTERNAL_URL", format!("http://127.0.0.1:{port}"))
      .env(
        "FERRICHECK_METRICS_BIND",
        format!("127.0.0.1:{}", port.saturating_add(1000)),
      )
      .env("FERRICHECK_SECRET_KEY", SECRET_KEY)
      .env("FERRICHECK_PUBLIC_URL", PUBLIC_URL)
      .env(
        "FERRICHECK_STORAGE",
        format!("file://{}", self.work.join("artifacts").display()),
      )
      .env("FERRICHECK_ALLOW_PRIVATE_EGRESS", "true")
      .env("FERRICHECK_AUTH_ATTEMPTS", "1000000")
      .env("FERRICHECK_EMAIL", "off")
      .env(
        "FERRICHECK_PUBLIC_LOCATIONS",
        format!("{PUBLIC_LOCATION}={PUBLIC_LOCATION_KEY}"),
      )
      .env("RUST_LOG", "warn");
    if let Some(gateway) = self.gateway_port() {
      command.env("FERRICHECK_SESSION_URL", format!("http://127.0.0.1:{gateway}"));
    }
    if let Some(pool) = self.pools.0 {
      command.env("FERRICHECK_DATABASE_POOL", pool.to_string());
    }
    if let Some(pool) = self.pools.1 {
      command.env("FERRICHECK_DATABASE_BACKGROUND_POOL", pool.to_string());
    }
  }

  pub async fn start_replica(&mut self, index: usize) -> anyhow::Result<()> {
    let ports: Vec<u16> = self.replicas.iter().map(|r| r.port).collect();
    let port = ports[index];
    let log = std::fs::File::create(self.work.join(format!("logs/replica-{port}.log")))?;
    let mut command = Command::new(&self.server);
    command.arg("serve");
    self.server_env(&mut command, port);
    let child = command
      .stdin(Stdio::null())
      .stdout(log.try_clone()?)
      .stderr(log)
      .kill_on_drop(true)
      .spawn()
      .with_context(|| format!("starting {}", self.server.display()))?;
    self.replicas[index].child = Some(child);
    wait_ready(port).await?;
    self.replicas[index].alive.store(true, Ordering::SeqCst);
    Ok(())
  }

  /// Kills a replica outright: no shutdown, no goodbye to its sockets.
  pub async fn kill_replica(&mut self, index: usize) {
    let replica = &mut self.replicas[index];
    replica.alive.store(false, Ordering::SeqCst);
    if let Some(mut child) = replica.child.take() {
      let _ = child.start_kill();
      let _ = child.wait().await;
    }
  }

  pub fn spawn_runner(&mut self, name: &str, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<usize> {
    let log = std::fs::File::create(self.work.join(format!("logs/{name}.log")))?;
    let child = Command::new(&self.runner_bin)
      .args(args)
      .env_clear()
      .env("PATH", std::env::var("PATH").unwrap_or_default())
      .env("HOME", std::env::var("HOME").unwrap_or_default())
      .env("RUST_LOG", "warn")
      .envs(env.iter().copied())
      .stdin(Stdio::null())
      .stdout(log.try_clone()?)
      .stderr(log)
      .kill_on_drop(true)
      .spawn()
      .with_context(|| format!("starting {name}"))?;
    self.processes.push(Process { child });
    Ok(self.processes.len() - 1)
  }

  /// A runner process joining a location with its key, through the
  /// balancer; its work directory keeps it the same runner across restarts.
  pub fn runner(&mut self, name: &str, key: &str, concurrency: u32, browsers: u32) -> anyhow::Result<usize> {
    let dir = self.work.join("runners").join(name);
    std::fs::create_dir_all(&dir)?;
    let url = self.url().to_string();
    let ferridriver = self.ferridriver.display().to_string();
    let (concurrency, browsers, dir) = (concurrency.to_string(), browsers.to_string(), dir.display().to_string());
    self.spawn_runner(
      name,
      &["run"],
      &[
        ("FERRICHECK_URL", &url),
        ("FERRICHECK_LOCATION_KEY", key),
        ("FERRICHECK_RUNNER_NAME", name),
        ("FERRICHECK_RUNNER_CONCURRENCY", &concurrency),
        ("FERRICHECK_RUNNER_BROWSERS", &browsers),
        ("FERRICHECK_RUNNER_WORK_DIR", &dir),
        ("FERRICHECK_FERRIDRIVER", &ferridriver),
        ("FERRICHECK_ALLOW_PRIVATE_TARGETS", "true"),
      ],
    )
  }

  pub fn process(&mut self, index: usize) -> &mut Process {
    &mut self.processes[index]
  }

  /// Stops the processes a scenario started, leaving the replicas, and
  /// the browsers of sessions whose runner was killed outright: a runner
  /// ends those only when one starts again on its work directory, which
  /// these never do.
  pub async fn stop_processes(&mut self) {
    for process in &mut self.processes {
      process.stop().await;
    }
    self.processes.clear();
    reap_sessions(&self.work.join("runners")).await;
  }

  pub async fn stop(&mut self) {
    self.stop_processes().await;
    for replica in &mut self.replicas {
      replica.alive.store(false, Ordering::SeqCst);
      if let Some(child) = replica.child.as_mut() {
        if let Some(pid) = child.id() {
          let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status().await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(20), child.wait()).await;
        let _ = child.start_kill();
      }
    }
    if let Some((_, child)) = self.gateway.as_mut() {
      if let Some(pid) = child.id() {
        let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status().await;
      }
      let _ = tokio::time::timeout(Duration::from_secs(20), child.wait()).await;
      let _ = child.start_kill();
    }
  }

  pub fn database_url(&self) -> &str {
    &self.database_url
  }

  pub fn path(&self, relative: &str) -> PathBuf {
    self.work.join(relative)
  }

  /// Resident memory of the replicas and the processes started so far, MiB.
  pub async fn memory(&self) -> Value {
    let mut replicas = serde_json::Map::new();
    for replica in &self.replicas {
      if let Some(pid) = replica.pid() {
        replicas.insert(replica.port.to_string(), json!(rss_mib(pid).await));
      }
    }
    let mut runners = 0.0;
    for process in &self.processes {
      if let Some(pid) = process.pid() {
        runners += tree_rss_mib(pid).await.unwrap_or(0.0);
      }
    }
    json!({ "replicasMiB": replicas, "processesAndChildrenMiB": runners.round(), "systemUsedGiB": system_used_gib().await })
  }
}

/// Ends what each runner's session registry (`<work dir>/sessions/<job>/
/// children.pid`) says it started and is still a ferridriver process.
async fn reap_sessions(runners: &Path) {
  let Ok(dirs) = std::fs::read_dir(runners) else {
    return;
  };
  for runner in dirs.flatten() {
    let Ok(sessions) = std::fs::read_dir(runner.path().join("sessions")) else {
      continue;
    };
    for session in sessions.flatten() {
      let pids = std::fs::read_to_string(session.path().join("children.pid")).unwrap_or_default();
      for pid in pids.split_whitespace() {
        let named = Command::new("ps").args(["-p", pid, "-o", "comm="]).output().await;
        if named.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("ferridriver")) {
          let _ = Command::new("kill").arg("-TERM").arg(pid).status().await;
        }
      }
    }
  }
}

async fn wait_ready(port: u16) -> anyhow::Result<()> {
  let client = reqwest::Client::new();
  let deadline = tokio::time::Instant::now() + Duration::from_mins(2);
  loop {
    if let Ok(response) = client.get(format!("http://127.0.0.1:{port}/readyz")).send().await
      && response.status().is_success()
    {
      return Ok(());
    }
    anyhow::ensure!(
      tokio::time::Instant::now() < deadline,
      "the replica on {port} never became ready; see its log"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// A TCP balancer on a free loopback port, passing each connection to the
/// next live replica, as a load balancer in front of a deployment would.
async fn balance(replicas: Vec<(u16, Arc<AtomicBool>)>) -> anyhow::Result<SocketAddr> {
  let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
  let address = listener.local_addr()?;
  let next = Arc::new(AtomicUsize::new(0));
  let replicas = Arc::new(replicas);
  tokio::spawn(async move {
    while let Ok((mut client, _)) = listener.accept().await {
      let (replicas, next) = (replicas.clone(), next.clone());
      tokio::spawn(async move {
        for _ in 0..replicas.len() {
          let (port, alive) = &replicas[next.fetch_add(1, Ordering::Relaxed) % replicas.len()];
          if !alive.load(Ordering::SeqCst) {
            continue;
          }
          if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", *port)).await {
            let _ = upstream.set_nodelay(true);
            let _ = client.set_nodelay(true);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            return;
          }
        }
      });
    }
  });
  Ok(address)
}

async fn rss_mib(pid: u32) -> Option<f64> {
  let output = Command::new("ps")
    .args(["-o", "rss=", "-p", &pid.to_string()])
    .output()
    .await
    .ok()?;
  let kib: f64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
  Some((kib / 1024.0).round())
}

/// Memory the whole machine has in use (active, wired and compressed), in
/// GiB: summing resident sizes counts the pages a browser's processes
/// share once per process, so a difference of this is the fairer cost.
async fn system_used_gib() -> Option<f64> {
  let output = Command::new("vm_stat").output().await.ok()?;
  let text = String::from_utf8_lossy(&output.stdout);
  let page: f64 = text
    .lines()
    .next()?
    .split("page size of ")
    .nth(1)?
    .split_whitespace()
    .next()?
    .parse()
    .ok()?;
  let pages = |label: &str| -> f64 {
    text
      .lines()
      .find(|line| line.starts_with(label))
      .and_then(|line| line.rsplit(':').next())
      .and_then(|value| value.trim().trim_end_matches('.').parse().ok())
      .unwrap_or(0.0)
  };
  let used = pages("Pages active") + pages("Pages wired down") + pages("Pages occupied by compressor");
  Some((used * page / 1_073_741_824.0 * 10.0).round() / 10.0)
}

/// A process and every descendant, such as a runner's ferridriver and
/// browsers.
async fn tree_rss_mib(pid: u32) -> Option<f64> {
  let output = Command::new("ps")
    .args(["-A", "-o", "pid=,ppid=,rss="])
    .output()
    .await
    .ok()?;
  let rows: Vec<(u32, u32, f64)> = String::from_utf8_lossy(&output.stdout)
    .lines()
    .filter_map(|line| {
      let mut fields = line.split_whitespace();
      Some((
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
      ))
    })
    .collect();
  let mut tree = vec![pid];
  let mut total = 0.0;
  while let Some(parent) = tree.pop() {
    for (child, ppid, rss) in &rows {
      if *child == parent {
        total += rss;
      }
      if *ppid == parent {
        tree.push(*child);
      }
    }
  }
  Some((total / 1024.0).round())
}

/// The hardware the numbers were measured on.
pub fn machine() -> Value {
  let sysctl = |name: &str| {
    std::process::Command::new("sysctl")
      .args(["-n", name])
      .output()
      .ok()
      .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
      .filter(|value| !value.is_empty())
  };
  let memory_gib = sysctl("hw.memsize")
    .and_then(|bytes| bytes.parse::<u64>().ok())
    .map(|bytes| bytes / (1 << 30));
  let os = std::process::Command::new("uname")
    .args(["-srm"])
    .output()
    .ok()
    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
  json!({
    "cpu": sysctl("machdep.cpu.brand_string"),
    "cores": std::thread::available_parallelism().map(std::num::NonZero::get).ok(),
    "memoryGiB": memory_gib,
    "os": os,
  })
}

pub fn write_file(path: &Path, contents: &str) -> anyhow::Result<()> {
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent)?;
  }
  std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))
}
