//! `ferricheck`: the control plane, the runner, and their tooling in one binary.

mod deploy;
mod remote;
mod trial;
mod trigger;

use anyhow::Context;
use clap::{Parser, Subcommand};
use ferricheck_runner::RunnerConfig;
use ferricheck_server::ServerConfig;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "ferricheck", version, about = "Synthetic monitoring on ferridriver")]
struct Cli {
  /// Log as JSON lines, for log shippers.
  #[arg(long, env = "FERRICHECK_LOG_JSON", global = true, default_value_t = false)]
  log_json: bool,

  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Run the control plane (API, scheduler, notifier).
  Serve {
    #[command(flatten)]
    server: Box<ServerConfig>,
    /// Also run a runner in this process, registered as the public location
    /// `local`: one binary for a small self-hosted install.
    #[arg(long, env = "FERRICHECK_EMBEDDED_RUNNER", default_value_t = false)]
    embedded_runner: bool,
    #[arg(long, env = "FERRICHECK_FERRIDRIVER", default_value = "ferridriver")]
    ferridriver: std::path::PathBuf,
  },
  /// Run checks for a location, taking work from the control plane.
  Runner {
    #[command(flatten)]
    runner: RunnerConfig,
  },
  /// Apply database migrations and exit.
  Migrate {
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,
  },
  /// Sync the checks declared in a file to a project.
  Deploy(deploy::DeployArgs),
  /// Print a project's checks as a file `deploy` takes.
  Export(deploy::ExportArgs),
  /// Run the checks a declaration describes once, without deploying them;
  /// fail when any fails.
  Test(trial::TestArgs),
  /// Run checks now, by tag or id; with `--wait`, fail when any run fails.
  Trigger(trigger::TriggerArgs),
  /// Print the API's `OpenAPI` document.
  Openapi,
}

fn init_logging(json: bool) {
  let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
  let builder = tracing_subscriber::fmt().with_env_filter(filter);
  if json {
    builder.json().init();
  } else {
    builder.init();
  }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
  let cli = Cli::parse();
  init_logging(cli.log_json);
  match cli.command {
    Command::Serve {
      server,
      embedded_runner,
      ferridriver,
    } => {
      let metrics = metrics_exporter_prometheus::PrometheusBuilder::new()
        .install_recorder()
        .context("installing the metrics recorder")?;
      if embedded_runner {
        let token = embedded::register(&server).await?;
        let runner = RunnerConfig {
          url: url::Url::parse(&format!("http://127.0.0.1:{}", server.bind.port()))?,
          token,
          concurrency: 16,
          browsers: 2,
          ferridriver,
          work_dir: None,
          allow_private_targets: true,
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
        let served = ferricheck_server::serve(*server, Some(metrics), Some(listening)).await;
        shutdown.cancel();
        runner_task.await??;
        served
      } else {
        ferricheck_server::serve(*server, Some(metrics), None).await
      }
    },
    Command::Runner { runner } => {
      let shutdown = CancellationToken::new();
      let signal = shutdown.clone();
      tokio::spawn(async move {
        ferricheck_server::shutdown_signal().await;
        signal.cancel();
      });
      ferricheck_runner::run(runner, shutdown).await
    },
    Command::Migrate { database_url } => {
      let pool = sqlx::PgPool::connect(&database_url)
        .await
        .context("connecting to Postgres")?;
      ferricheck_server::MIGRATOR.run(&pool).await?;
      tracing::info!("migrations applied");
      Ok(())
    },
    Command::Deploy(args) => deploy::run(args).await,
    Command::Export(args) => deploy::export(args).await,
    Command::Test(args) => trial::run(args).await,
    Command::Trigger(args) => trigger::run(args).await,
    Command::Openapi => {
      println!("{}", serde_json::to_string_pretty(&ferricheck_server::api::openapi())?);
      Ok(())
    },
  }
}

mod embedded {
  use ferricheck_server::ServerConfig;

  /// Ensures the public location `local` and gives it a fresh runner token,
  /// revoking the previous embedded runner's.
  pub async fn register(config: &ServerConfig) -> anyhow::Result<String> {
    let pool = ferricheck_server::connect(config).await?;
    ferricheck_server::MIGRATOR.run(&pool).await?;
    let location = sqlx::query_scalar::<_, uuid::Uuid>(
      "INSERT INTO locations (slug, name, region) VALUES ('local', 'Local', 'self-hosted')
       ON CONFLICT ((coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid)), slug) DO UPDATE SET name = EXCLUDED.name
       RETURNING id",
    )
    .fetch_one(&pool)
    .await?;
    let token = ferricheck_server::crypto::new_token(ferricheck_server::api::locations::RUNNER_TOKEN_PREFIX);
    sqlx::query(
      "UPDATE runners SET revoked_at = now() WHERE location_id = $1 AND name = 'embedded' AND revoked_at IS NULL",
    )
    .bind(location)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO runners (location_id, name, token_hash) VALUES ($1, 'embedded', $2)")
      .bind(location)
      .bind(ferricheck_server::crypto::hash_token(&token))
      .execute(&pool)
      .await?;
    Ok(token)
  }
}
