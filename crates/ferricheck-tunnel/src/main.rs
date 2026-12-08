//! `ferricheck-tunnel`: outbound private-network tunnel agent.
#![deny(clippy::print_stdout)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use ferricheck_tunnel::TunnelConfig;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
  name = "ferricheck-tunnel",
  version,
  about = "Outbound private-network tunnel agent for ferricheck",
  args_conflicts_with_subcommands = true,
  after_help = "Examples:
  FERRICHECK_TUNNEL_KEY=fct_... ferricheck-tunnel
  ferricheck-tunnel --name office --allow '*.corp.example.com:443 10.0.0.0/8:5432'
  ferricheck-tunnel --health-addr 127.0.0.1:9090
  ferricheck-tunnel healthcheck --url http://127.0.0.1:9090/readyz"
)]
struct Cli {
  #[command(flatten)]
  global: ferricheck_cli_common::Global,

  #[command(subcommand)]
  command: Option<Command>,

  #[command(flatten)]
  tunnel: TopLevelTunnelArgs,
}

#[derive(Debug, Clone, clap::Args)]
struct TopLevelTunnelArgs {
  /// The control plane's base URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  url: url::Url,

  /// One of the tunnel's keys (`fct_…`), shown once when it was created.
  #[arg(long, env = "FERRICHECK_TUNNEL_KEY", hide_env_values = true)]
  key: Option<String>,

  /// What to call this agent's tunnel in its logs and beside it in the web app.
  #[arg(long, env = "FERRICHECK_TUNNEL_NAME")]
  name: Option<String>,

  /// Sockets kept to the control plane; the tunnel's traffic is spread across them.
  #[arg(long, env = "FERRICHECK_TUNNEL_CONNECTIONS", default_value_t = 3,
        value_parser = clap::value_parser!(u8).range(1..=8))]
  connections: u8,

  /// What this agent reaches whatever the control plane says, as allowlist entries.
  #[arg(long = "allow", env = "FERRICHECK_TUNNEL_ALLOW", value_delimiter = ' ')]
  allow: Vec<String>,

  /// PEM certificates trusted beside the public roots for the connection to the control plane.
  #[arg(long, env = "FERRICHECK_CA_FILE")]
  ca_file: Option<PathBuf>,

  /// Where to answer health probes (`/healthz` and `/readyz`).
  #[arg(long, env = "FERRICHECK_TUNNEL_HEALTH_ADDR")]
  health_addr: Option<SocketAddr>,
}

impl TopLevelTunnelArgs {
  fn into_config(self) -> anyhow::Result<TunnelConfig> {
    let key = self
      .key
      .filter(|value| !value.trim().is_empty())
      .ok_or_else(|| anyhow::anyhow!("give a tunnel key with --key or FERRICHECK_TUNNEL_KEY"))?;
    Ok(TunnelConfig {
      url: self.url,
      key,
      name: self.name,
      connections: self.connections,
      allow: self.allow,
      ca_file: self.ca_file,
      health_addr: self.health_addr,
    })
  }
}

#[derive(Subcommand)]
enum Command {
  /// Run the outbound tunnel agent (same as invoking `ferricheck-tunnel` directly).
  Run {
    #[command(flatten)]
    tunnel: TunnelConfig,
  },
  /// Probe a running tunnel agent's HTTP health endpoint; exits 0 on 2xx, 1 otherwise.
  Healthcheck {
    /// Health endpoint URL to probe.
    #[arg(long, default_value = "http://127.0.0.1:9090/readyz")]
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
  out.finish(&execute(cli).await, |_| None)
}

async fn execute(cli: Cli) -> anyhow::Result<Value> {
  match cli.command {
    Some(Command::Run { tunnel }) => {
      ferricheck_tunnel::run(tunnel, on_signal()).await?;
      Ok(Value::Null)
    },
    Some(Command::Healthcheck { url, timeout }) => {
      let status = ferricheck_tunnel::healthcheck(&url, Duration::from_secs(timeout)).await?;
      Ok(json!({ "url": url.as_str(), "status": status }))
    },
    None => {
      let config = cli.tunnel.into_config()?;
      ferricheck_tunnel::run(config, on_signal()).await?;
      Ok(Value::Null)
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_top_level_tunnel_flags() {
    let cli = Cli::try_parse_from([
      "ferricheck-tunnel",
      "--url",
      "https://ferricheck.example.com",
      "--key",
      "fct_test_key",
      "--name",
      "office",
      "--allow",
      "localhost:3000",
    ])
    .unwrap();
    assert!(cli.command.is_none());
    let config = cli.tunnel.into_config().unwrap();
    assert_eq!(config.key, "fct_test_key");
    assert_eq!(config.name.as_deref(), Some("office"));
    assert_eq!(config.allow, vec!["localhost:3000"]);
  }

  #[test]
  fn parses_healthcheck_without_tunnel_key() {
    let cli = Cli::try_parse_from([
      "ferricheck-tunnel",
      "healthcheck",
      "--url",
      "http://127.0.0.1:9090/healthz",
    ])
    .unwrap();
    let Some(Command::Healthcheck { url, timeout }) = cli.command else {
      panic!("expected healthcheck subcommand");
    };
    assert_eq!(url.as_str(), "http://127.0.0.1:9090/healthz");
    assert_eq!(timeout, 5);
  }
}
