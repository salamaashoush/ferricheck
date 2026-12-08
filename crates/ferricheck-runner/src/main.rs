//! `ferricheck-runner`: the operator runner daemon, tunnel agent, and health
//! probe binary.
#![deny(clippy::print_stdout)]

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use ferricheck_runner::RunnerConfig;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
  name = "ferricheck-runner",
  version,
  about = "Synthetic check runner daemon and private-network tunnel agent"
)]
struct Cli {
  #[command(flatten)]
  global: ferricheck_cli_common::Global,

  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Run checks, suites, and sessions for a location, claiming work from the control plane.
  #[command(after_help = "Examples:
  FERRICHECK_URL=https://ferricheck.example.com FERRICHECK_LOCATION_KEY=fcl_... ferricheck-runner run
  ferricheck-runner run --concurrency 16 --browsers 4 --listen 0.0.0.0:9465")]
  Run {
    #[command(flatten)]
    runner: Box<RunnerConfig>,
  },
  /// Run a private-network tunnel agent: open connections inside this machine's
  /// network for jobs that name the tunnel, connecting out to the control plane only.
  #[command(after_help = "Examples:
  FERRICHECK_TUNNEL_KEY=fct_... ferricheck-runner tunnel
  ferricheck-runner tunnel --name office --allow '*.corp.example.com:443 10.0.0.0/8:5432'
  ferricheck-runner tunnel --health-addr 127.0.0.1:9090")]
  Tunnel {
    #[command(flatten)]
    tunnel: ferricheck_tunnel::TunnelConfig,
  },
  /// Probe a running runner's HTTP health endpoint; exits 0 on 2xx, 1 otherwise.
  #[command(after_help = "Examples:
  ferricheck-runner healthcheck
  ferricheck-runner healthcheck --url http://127.0.0.1:9465/healthz")]
  Healthcheck {
    /// Health endpoint URL to probe.
    #[arg(long, default_value = "http://127.0.0.1:9465/readyz")]
    url: url::Url,
    /// Timeout in seconds.
    #[arg(long, default_value_t = 5)]
    timeout: u64,
  },
}

fn on_signal() -> CancellationToken {
  let shutdown = CancellationToken::new();
  let signal = shutdown.clone();
  tokio::spawn(async move {
    ferricheck_core::shutdown::signal().await;
    signal.cancel();
  });
  shutdown
}

#[tokio::main]
async fn main() -> ExitCode {
  let cli = Cli::parse();
  let (_telemetry, out) = cli.global.start();
  out.finish(&execute(cli.command).await, |_| None)
}

async fn execute(command: Command) -> anyhow::Result<Value> {
  match command {
    Command::Run { runner } => {
      ferricheck_runner::run(*runner, on_signal()).await?;
      Ok(Value::Null)
    },
    Command::Tunnel { tunnel } => {
      ferricheck_tunnel::run(tunnel, on_signal()).await?;
      Ok(Value::Null)
    },
    Command::Healthcheck { url, timeout } => {
      let status = ferricheck_runner::healthcheck(&url, Duration::from_secs(timeout)).await?;
      Ok(json!({ "url": url.as_str(), "status": status }))
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_run_tunnel_and_healthcheck_subcommands() {
    let run_cli = Cli::try_parse_from([
      "ferricheck-runner",
      "run",
      "--url",
      "https://ferricheck.example.com",
      "--location-key",
      "fcl_test",
      "--concurrency",
      "8",
    ])
    .unwrap();
    assert!(matches!(run_cli.command, Command::Run { .. }));

    let tunnel_cli = Cli::try_parse_from([
      "ferricheck-runner",
      "tunnel",
      "--url",
      "https://ferricheck.example.com",
      "--key",
      "fct_test",
    ])
    .unwrap();
    assert!(matches!(tunnel_cli.command, Command::Tunnel { .. }));

    let hc_cli = Cli::try_parse_from(["ferricheck-runner", "healthcheck"]).unwrap();
    let Command::Healthcheck { url, timeout } = hc_cli.command else {
      panic!("expected healthcheck subcommand");
    };
    assert_eq!(url.as_str(), "http://127.0.0.1:9465/readyz");
    assert_eq!(timeout, 5);
  }
}
