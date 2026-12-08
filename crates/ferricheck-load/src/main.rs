//! Load and soak tests against a real control plane: two `ferricheck-server
//! serve` replicas on one database, real `ferricheck runner` processes and a real
//! tunnel agent, driven over the public API and the CLI as customers drive
//! them. Each scenario signs up an organization of its own, prints what it
//! measured and adds it to a JSON report. `web/src/docs/content/self-hosting/capacity.md`
//! records the numbers and how to reproduce them.

mod api;
mod dispatch;
mod failover;
mod monitors;
mod sessions;
mod stack;
mod stats;
mod suite;
mod traffic;
mod tunnel;

use std::path::PathBuf;

use anyhow::Context as _;
use clap::{Parser, ValueEnum};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Scenario {
  /// A suite of many tests across many workers: listing, packing,
  /// ingestion and the run page's queries.
  Suite,
  /// Concurrent agent sessions: admission, the CDP relay between replicas,
  /// memory.
  Sessions,
  /// A tunnel carrying traffic between replicas for a long while.
  Tunnel,
  /// A replica killed mid-run, and a runner with it.
  Failover,
  /// Monitors keeping their schedule while a CI burst fills the pool.
  Monitors,
  /// Busy browser sessions against an unrelated route's latency and the
  /// replicas' CPU and memory.
  Traffic,
  /// Scheduled HTTP runs at a fixed rate through one public location, from
  /// many organizations: start lag per organization, runs not started,
  /// claim latency and the database's CPU.
  Dispatch,
  All,
}

#[derive(Debug, Parser)]
#[command(about = "Load and soak tests against two control plane replicas and real runners")]
pub struct Args {
  /// The database the replicas run on. It must be one of its own: the
  /// scenarios sign up organizations, run work and change plans in it.
  /// Deliberately not `DATABASE_URL`, which a developer's `.env` sets.
  #[arg(long, env = "FERRICHECK_LOAD_DATABASE_URL")]
  database_url: String,
  /// The two replicas' ports.
  #[arg(long, value_delimiter = ',', default_values_t = [8095, 8096])]
  ports: Vec<u16>,
  /// The `ferricheck` CLI binary.
  #[arg(long, default_value = "target/release/ferricheck")]
  ferricheck: PathBuf,
  /// The `ferricheck-runner` binary the runners and tunnel agent run.
  #[arg(long, default_value = "target/release/ferricheck-runner")]
  runner: PathBuf,
  /// The `ferricheck-server` binary the replicas and the gateway run.
  #[arg(long, default_value = "target/release/ferricheck-server")]
  server: PathBuf,
  /// The `ferridriver` binary runners run jobs with and the CLI lists with.
  #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
  ferridriver: PathBuf,
  /// Where logs, suites, artifacts and the report go.
  #[arg(long, default_value = "data/load")]
  work: PathBuf,
  /// Tests in the suite scenario.
  #[arg(long, default_value_t = 5000)]
  tests: usize,
  /// Runner processes for the suite scenario, and browser slots each.
  #[arg(long, default_value_t = 8)]
  suite_runners: usize,
  #[arg(long, default_value_t = 4)]
  suite_browsers: u32,
  /// Sessions open at once, and the runner processes holding them.
  #[arg(long, default_value_t = 200)]
  sessions: usize,
  #[arg(long, default_value_t = 4)]
  session_runners: usize,
  /// How long the tunnel carries traffic.
  #[arg(long, default_value_t = 30)]
  tunnel_minutes: u64,
  /// Connections the tunnel carries at once.
  #[arg(long, default_value_t = 4)]
  tunnel_streams: usize,
  /// Monitors, their interval, and the tests of the CI burst among them.
  #[arg(long, default_value_t = 200)]
  monitors: usize,
  #[arg(long, default_value_t = 10)]
  monitor_interval: u32,
  #[arg(long, default_value_t = 2000)]
  burst_tests: usize,
  /// Busy sessions in the traffic scenario, and how long each phase lasts.
  #[arg(long, default_value_t = 4)]
  traffic_sessions: usize,
  #[arg(long, default_value_t = 20)]
  traffic_seconds: u64,
  /// Starts a session gateway on this port and points the replicas'
  /// session URLs at it.
  #[arg(long)]
  gateway: Option<u16>,
  /// Each replica's API and background database pools, when not the
  /// server's defaults.
  #[arg(long)]
  replica_pool: Option<u32>,
  #[arg(long)]
  replica_background_pool: Option<u32>,
  /// Scheduled runs a minute in the dispatch scenario: as many HTTP checks
  /// every 60 seconds, spread over the minute.
  #[arg(long, default_value_t = 10_000)]
  per_minute: u32,
  /// Organizations sharing them; the first holds `big_share` percent of the
  /// checks and the others split the rest.
  #[arg(long, default_value_t = 10)]
  tenants: u32,
  #[arg(long, default_value_t = 60)]
  big_share: u32,
  /// Stand-in runners speaking the runner protocol, the CPU slots each, and
  /// how long each holds a job as if running it.
  #[arg(long, default_value_t = 16)]
  dispatch_runners: u32,
  #[arg(long, default_value_t = 32)]
  dispatch_slots: u32,
  #[arg(long, default_value_t = 150)]
  exec_ms: u64,
  /// How long the runs keep falling due, then how long the runners stop
  /// claiming (a location gone) before they come back for a minute.
  #[arg(long, default_value_t = 240)]
  dispatch_seconds: u64,
  #[arg(long, default_value_t = 0)]
  outage_seconds: u64,
  #[arg(value_enum, required = true)]
  scenarios: Vec<Scenario>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
  let args = Args::parse();
  anyhow::ensure!(args.ports.len() == 2, "--ports takes two ports, one per replica");
  let mut scenarios = args.scenarios.clone();
  if scenarios.contains(&Scenario::All) {
    scenarios = vec![
      Scenario::Suite,
      Scenario::Sessions,
      Scenario::Monitors,
      Scenario::Failover,
      Scenario::Tunnel,
    ];
  }
  let mut stack = stack::Stack::start(&args).await?;
  let mut report = json!({ "machine": stack::machine(), "scenarios": {} });
  // Interrupted, the processes it started go with it rather than holding
  // the ports for the next run.
  let outcome = tokio::select! {
    outcome = run_all(&args, &mut stack, &scenarios, &mut report) => outcome,
    () = interrupted() => Err(anyhow::anyhow!("interrupted")),
  };
  stack.stop().await;
  let path = args.work.join("report.json");
  std::fs::write(&path, serde_json::to_vec_pretty(&report)?).with_context(|| format!("writing {}", path.display()))?;
  println!("report: {}", path.display());
  outcome
}

async fn interrupted() {
  let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
  tokio::select! {
    _ = tokio::signal::ctrl_c() => {},
    () = async {
      match terminate.as_mut() {
        Some(signal) => { signal.recv().await; },
        None => std::future::pending().await,
      }
    } => {},
  }
}

async fn run_all(
  args: &Args,
  stack: &mut stack::Stack,
  scenarios: &[Scenario],
  report: &mut Value,
) -> anyhow::Result<()> {
  for scenario in scenarios {
    let name = format!("{scenario:?}").to_lowercase();
    println!("== {name}");
    let started = std::time::Instant::now();
    let result = match scenario {
      Scenario::Suite => suite::run(args, stack).await,
      Scenario::Sessions => sessions::run(args, stack).await,
      Scenario::Tunnel => tunnel::run(args, stack).await,
      Scenario::Failover => failover::run(args, stack).await,
      Scenario::Monitors => monitors::run(args, stack).await,
      Scenario::Traffic => traffic::run(args, stack).await,
      Scenario::Dispatch => dispatch::run(args, stack).await,
      Scenario::All => continue,
    };
    let mut measured = result.with_context(|| format!("scenario {name}"))?;
    measured["seconds"] = json!(started.elapsed().as_secs());
    measured["rateLimitedSoFar"] = json!(api::RATE_LIMITED.load(std::sync::atomic::Ordering::Relaxed));
    println!("{}", serde_json::to_string_pretty(&measured)?);
    report["scenarios"][&name] = measured;
  }
  Ok(())
}
