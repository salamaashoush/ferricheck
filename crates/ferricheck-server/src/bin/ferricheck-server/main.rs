//! `ferricheck-server`: what an operator runs. The control plane (with a
//! runner in its process for a small install), the session gateway, the
//! migrations, and the commands that need the control plane's database
//! and keys. Customers drive it with the `ferricheck` CLI.
// Every line for stdout goes through `output::print`, which ends quietly
// when the reader goes away; `println!` panics there.
#![deny(clippy::print_stdout)]

mod embedded;
mod keys;
mod operator;
mod reference;

use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, Parser, Subcommand};
use ferricheck_cli_common::output::{self, Output};
use ferricheck_runner::RunnerConfig;
use ferricheck_server::ServerConfig;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(
  name = "ferricheck-server",
  version,
  about = "The ferricheck control plane, for operators"
)]
struct Cli {
  #[command(flatten)]
  global: ferricheck_cli_common::Global,

  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Run the control plane (API, scheduler, notifier).
  #[command(after_help = "Examples:
  ferricheck-server serve
  ferricheck-server serve --embedded-runner")]
  Serve(Box<ServeArgs>),
  /// Serve browser session traffic alone: live views, CDP and MCP
  /// endpoints and runners' session sockets. Point the replicas'
  /// `FERRICHECK_SESSION_URL` at it; without one, `serve` carries sessions
  /// itself.
  #[command(after_help = "Examples:
  FERRICHECK_BIND=0.0.0.0:8081 ferricheck-server gateway")]
  Gateway {
    #[command(flatten)]
    server: Box<ServerConfig>,
    #[command(flatten)]
    egress: ferricheck_server::config::EgressConfig,
  },
  /// Apply database migrations, then the data migrations that need the
  /// encryption key, and exit.
  #[command(after_help = "Examples:
  ferricheck-server migrate")]
  Migrate {
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,
    #[arg(long, env = "FERRICHECK_SECRET_KEY", hide_env_values = true)]
    secret_key: String,
    #[arg(
      long,
      env = "FERRICHECK_SECRET_KEYS_PREVIOUS",
      default_value = "",
      hide_env_values = true
    )]
    secret_keys_previous: String,
  },
  /// What the operator keys and the organizations' data keys hold, while a
  /// rotation moves values to the current keys. Run where the control
  /// plane's database and keys are.
  #[command(after_help = "Examples:
  ferricheck-server keys status
  ferricheck-server keys status --output json")]
  Keys(keys::KeysArgs),
  /// Grant or revoke staff and roles in the operator's organization. Runs
  /// where the control plane's database is; no account can do it.
  #[command(after_help = "Examples:
  ferricheck-server operator grant ops@example.com --staff --role owner
  ferricheck-server operator list")]
  Operator(operator::OperatorArgs),
  /// Print the API's `OpenAPI` document.
  #[command(after_help = "Examples:
  ferricheck-server openapi > openapi.json")]
  Openapi,
  /// Print the commands or the MCP tools as JSON, for the docs' references.
  #[command(hide = true)]
  Reference(reference::ReferenceArgs),
}

#[derive(clap::Args)]
struct ServeArgs {
  #[command(flatten)]
  server: ServerConfig,
  #[command(flatten)]
  egress: ferricheck_server::config::EgressConfig,
  /// Also run a runner in this process, registered as the public location
  /// `local`: one binary for a small self-hosted install.
  #[arg(long, env = "FERRICHECK_EMBEDDED_RUNNER", default_value_t = false)]
  embedded_runner: bool,
  #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
  ferridriver: std::path::PathBuf,
  /// Jobs the embedded runner executes at once.
  #[arg(long, env = "FERRICHECK_RUNNER_CONCURRENCY", default_value_t = 16)]
  runner_concurrency: u32,
  /// Browser jobs the embedded runner executes at once.
  #[arg(long, env = "FERRICHECK_RUNNER_BROWSERS", default_value_t = 2)]
  runner_browsers: u32,
  /// Allow the embedded runner to reach private, loopback, and link-local
  /// addresses (defaults to `true` for self-hosted installs).
  #[arg(
    long,
    env = "FERRICHECK_ALLOW_PRIVATE_TARGETS",
    default_value_t = true,
    action = clap::ArgAction::Set,
    num_args = 0..=1,
    default_missing_value = "true"
  )]
  allow_private_targets: bool,
  /// The embedded runner's sandbox. Without one, `local` runs every
  /// organization's browser jobs in this process: an install for
  /// organizations its operator trusts.
  #[command(flatten)]
  sandbox: ferricheck_runner::sandbox::SandboxConfig,
  #[command(flatten)]
  sessions: ferricheck_runner::session::SessionConfig,
}

#[tokio::main]
async fn main() -> ExitCode {
  let cli = Cli::parse();
  let (_telemetry, out) = cli.global.start();
  out.finish(&run(cli.command, out).await, |_| None)
}

async fn serve(args: ServeArgs) -> anyhow::Result<Value> {
  let ServeArgs {
    mut server,
    egress,
    embedded_runner,
    ferridriver,
    runner_concurrency,
    runner_browsers,
    allow_private_targets,
    sandbox,
    sessions,
  } = args;
  server.sandbox_image.clone_from(&sandbox.image);
  server.runs_jobs = embedded_runner && sandbox.runtime.is_none();
  ferricheck_server::egress::set_runtime_policy(egress.policy(server.allow_private_egress));
  let metrics = ferricheck_server::api::health::recorder()
    .context("configuring the metrics recorder")?
    .install_recorder()
    .context("installing the metrics recorder")?;
  if embedded_runner {
    let isolation = if sandbox.runtime.is_some() {
      ferricheck_core::Isolation::Sandbox
    } else {
      ferricheck_core::Isolation::Process
    };
    let token = embedded::register(&server, isolation).await?;
    let runner = RunnerConfig {
      url: url::Url::parse(&format!("http://127.0.0.1:{}", server.bind.port()))?,
      location_key: None,
      token: Some(token),
      name: None,
      concurrency: runner_concurrency,
      browsers: runner_browsers,
      ferridriver,
      work_dir: None,
      allow_private_targets,
      ca_file: None,
      listen: None,
      labels: Vec::new(),
      egress_proxy: false,
      sessions,
      sandbox,
    };
    let shutdown = CancellationToken::new();
    let runner_shutdown = shutdown.clone();
    let (listening, ready) = tokio::sync::oneshot::channel();
    // A runner that starts before the port is open backs off, and its
    // location reads offline for that long.
    let runner_task = tokio::spawn(async move {
      if ready.await.is_err() {
        return Ok(());
      }
      ferricheck_runner::run(runner, runner_shutdown).await
    });
    let outcome = ferricheck_server::serve(server, Some(metrics), Some(listening)).await;
    shutdown.cancel();
    runner_task.await??;
    outcome?;
  } else {
    ferricheck_server::serve(server, Some(metrics), None).await?;
  }
  Ok(Value::Null)
}

async fn run(command: Command, out: Output) -> anyhow::Result<Value> {
  match command {
    Command::Serve(args) => serve(*args).await,
    Command::Gateway { server, egress } => {
      ferricheck_server::egress::set_runtime_policy(egress.policy(server.allow_private_egress));
      ferricheck_server::gateway(*server, None).await?;
      Ok(Value::Null)
    },
    Command::Migrate {
      database_url,
      secret_key,
      secret_keys_previous,
    } => {
      let pool = sqlx::PgPool::connect(&database_url)
        .await
        .context("connecting to Postgres")?;
      ferricheck_server::migrate(&pool).await?;
      let crypto = ferricheck_server::crypto::Crypto::new(&secret_key, &secret_keys_previous)?;
      ferricheck_server::data_migrations::run(&pool, &crypto).await?;
      tracing::info!("migrations applied");
      let version = ferricheck_server::MIGRATOR.iter().map(|m| m.version).max();
      Ok(json!({ "version": version }))
    },
    Command::Keys(args) => keys::run(args, out).await,
    Command::Operator(args) => operator::run(args, out).await,
    Command::Openapi => {
      let document = ferricheck_server::api::openapi();
      if out.human() {
        // Printed from the document itself, so its sections keep their order.
        output::print(format_args!("{}\n", serde_json::to_string_pretty(&document)?));
        return Ok(Value::Null);
      }
      Ok(serde_json::to_value(document)?)
    },
    Command::Reference(args) => reference::run(&args, &Cli::command()),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn serve_embedded_runner_flags_default_and_override() {
    let base = [
      "ferricheck-server",
      "serve",
      "--embedded-runner",
      "--database-url",
      "postgres://unused/unused",
      "--secret-key",
      "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      "--storage",
      "file:///tmp/ferricheck-test",
    ];
    let default_cli = Cli::try_parse_from(base).unwrap();
    let Command::Serve(args) = default_cli.command else {
      panic!("expected serve command");
    };
    assert!(args.embedded_runner);
    assert_eq!(args.runner_concurrency, 16);
    assert_eq!(args.runner_browsers, 2);
    assert!(args.allow_private_targets);

    let mut overridden = base.to_vec();
    overridden.extend([
      "--runner-concurrency",
      "32",
      "--runner-browsers",
      "4",
      "--allow-private-targets=false",
    ]);
    let custom_cli = Cli::try_parse_from(overridden).unwrap();
    let Command::Serve(custom) = custom_cli.command else {
      panic!("expected serve command");
    };
    assert_eq!(custom.runner_concurrency, 32);
    assert_eq!(custom.runner_browsers, 4);
    assert!(!custom.allow_private_targets);
  }

  #[test]
  fn serve_egress_policy_flags_parse_and_build_policy() {
    let cli = Cli::try_parse_from([
      "ferricheck-server",
      "serve",
      "--database-url",
      "postgres://unused/unused",
      "--secret-key",
      "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
      "--egress-allow-cidrs",
      "10.0.0.0/8,172.16.0.0/12",
      "--egress-allow-hosts",
      "host.docker.internal,*.corp.internal",
      "--egress-deny-cidrs",
      "10.0.1.0/24",
      "--egress-allow-metadata",
    ])
    .unwrap();
    let Command::Serve(args) = cli.command else {
      panic!("expected serve command");
    };
    let policy = args.egress.policy(args.server.allow_private_egress);
    assert!(!policy.allow_private);
    assert!(policy.allow_metadata);
    assert_eq!(policy.allow_cidrs.len(), 2);
    assert_eq!(policy.allow_hosts, vec!["host.docker.internal", "*.corp.internal"]);
    assert_eq!(policy.deny_cidrs.len(), 1);
  }
}
