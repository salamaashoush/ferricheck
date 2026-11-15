//! `ferricheck`: the control plane, the runner, and their tooling in one binary.
// Every line for stdout goes through `output::print`, which ends quietly
// when the reader goes away; `println!` panics there.
#![deny(clippy::print_stdout)]

mod alerting;
mod ci;
mod credentials;
mod deploy;
mod ephemeral;
mod files;
mod github;
mod incidents;
mod init;
mod keys;
mod locations;
mod login;
mod oidc;
mod operator;
mod output;
mod projects;
mod reference;
mod remote;
mod run;
mod runners;
mod session;
mod share;
mod skills;
mod status_pages;
mod telemetry;
mod trial;
mod trigger;
mod tunnels;
mod variables;
mod visual;

use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, Parser, Subcommand};
use ferricheck_runner::RunnerConfig;
use ferricheck_server::ServerConfig;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::output::{Format, Output};

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "ferricheck", version, about = "Synthetic monitoring on ferridriver")]
struct Cli {
  /// Log as JSON lines, for log shippers.
  #[arg(long, env = "FERRICHECK_LOG_JSON", global = true, default_value_t = false)]
  log_json: bool,

  /// `json` prints one `{ ok, data, error }` document on stdout when the
  /// command ends, for scripts and agents; logs go to stderr.
  #[arg(long, env = "FERRICHECK_OUTPUT", global = true, value_enum, default_value_t = Format::Human)]
  output: Format,

  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// Serve browser session traffic alone: live views, CDP and MCP
  /// endpoints and runners' session sockets. Point the replicas'
  /// `FERRICHECK_SESSION_URL` at it; without one, `serve` carries sessions
  /// itself.
  #[command(after_help = "Examples:
  FERRICHECK_BIND=0.0.0.0:8081 ferricheck gateway")]
  Gateway {
    #[command(flatten)]
    server: Box<ServerConfig>,
  },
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
    /// The embedded runner's sandbox. Without one, `local` runs every
    /// organization's browser jobs in this process: an install for
    /// organizations its operator trusts.
    #[command(flatten)]
    sandbox: ferricheck_runner::sandbox::SandboxConfig,
    #[command(flatten)]
    sessions: ferricheck_runner::session::SessionConfig,
  },
  /// Run checks for a location, taking work from the control plane.
  Runner {
    #[command(flatten)]
    runner: RunnerConfig,
  },
  /// Run a tunnel agent: open connections inside this machine's network
  /// for jobs that name the tunnel, connecting out to the control plane
  /// only. The key decides the tunnel. A machine can run a runner and an
  /// agent side by side, and several agents with the tunnel's keys share
  /// its traffic.
  #[command(after_help = "Examples:
  FERRICHECK_TUNNEL_KEY=fct_... ferricheck tunnel
  ferricheck tunnel --name office --allow '*.corp.example.com:443 10.0.0.0/8:5432'
  ferricheck tunnel --health-addr 127.0.0.1:9090")]
  Tunnel {
    #[command(flatten)]
    tunnel: ferricheck_runner::tunnel::TunnelConfig,
  },
  /// Apply database migrations, then the data migrations that need the
  /// encryption key, and exit.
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
  ferricheck keys status
  ferricheck keys status --output json")]
  Keys(keys::KeysArgs),
  /// Grant or revoke staff and roles in the operator's organization. Runs
  /// where the control plane's database is; no account can do it.
  #[command(after_help = "Examples:
  ferricheck operator grant ops@example.com --staff --role owner
  ferricheck operator list")]
  Operator(operator::OperatorArgs),
  /// Sign this machine in, to the organizations you tick in your browser,
  /// or with a code on another device where no browser opens. Commands then
  /// use the login when no API key is set, renewing it as it expires.
  #[command(after_help = "Examples:
  ferricheck login --url https://ferricheck.example.com
  ferricheck login --org acme
  ferricheck login --device
  ferricheck login --scope checks:read,suites:run")]
  Login(login::LoginArgs),
  /// Sign out: forget a login here and disconnect it, in every organization
  /// it acts in.
  #[command(after_help = "Examples:
  ferricheck logout
  ferricheck logout --org acme
  ferricheck logout --all")]
  Logout(login::LogoutArgs),
  /// Print who the credentials belong to, where they came from, and what
  /// they may do.
  #[command(after_help = "Examples:
  ferricheck whoami
  ferricheck whoami --output json")]
  Whoami(login::WhoamiArgs),
  /// Write a `ferricheck.toml` naming a project, with one HTTP check to run
  /// with `test` and ship with `deploy`. It never replaces a file.
  #[command(after_help = "Examples:
  ferricheck init --project storefront --url https://example.com
  ferricheck init --project storefront --file monitoring/ferricheck.toml")]
  Init(init::InitArgs),
  /// Sync the checks, values, alert routes and maintenance windows declared
  /// in a file to a project.
  #[command(after_help = "Examples:
  ferricheck deploy --dry-run
  ferricheck deploy --file monitoring/ferricheck.toml
  ferricheck deploy --yes --output json")]
  Deploy(deploy::DeployArgs),
  /// Print a project's checks, values, routes and windows as a file
  /// `deploy` takes.
  #[command(after_help = "Examples:
  ferricheck export --project storefront > ferricheck.toml")]
  Export(deploy::ExportArgs),
  /// Run the checks a declaration describes once, without deploying them;
  /// fail when any fails.
  #[command(after_help = "Examples:
  ferricheck test
  ferricheck test 'checks/*.test.ts' --env BASE_URL=https://staging.example.com
  ferricheck test --tag smoke --reporter junit > ferricheck.xml")]
  Test(trial::TestArgs),
  /// Run a ferridriver suite (JS/TS specs or Cucumber features) on a pool's
  /// workers: list it here, ship its files, follow its results, and exit
  /// with its verdict. Exit status: 0 passed, 1 tests failed, 3 not judged
  /// (the platform could not run every test) or cancelled.
  #[command(after_help = "Examples:
  ferricheck run --project web
  ferricheck run --project web --bdd --location office --reporter junit=results.xml
  ferricheck run --project web --max-failures 5 --retries 1 -- tests/checkout.spec.ts --grep smoke
  ferricheck run --project web --tunnel office
  ferricheck run --project web --tunnel")]
  Run(Box<run::RunArgs>),
  /// Open or end a browser session on a location's runners: a remote
  /// browser for a suite run where CI runs (`ferridriver test --connect`),
  /// or for an agent.
  #[command(after_help = "Examples:
  ferricheck session open --project storefront --kind cdp --location eu-west
  ferricheck session end 0192a3b4-0000-7000-8000-000000000000 --project storefront
  ferricheck session end --all --label ci_run=1234 --project storefront")]
  Session(session::SessionArgs),
  /// Share a run, a suite run, an incident or an ended session's recording
  /// with someone outside the organization through a link that opens
  /// without signing in, read only, until it expires or is revoked.
  #[command(after_help = "Examples:
  ferricheck share create run 0192a3b4-0000-7000-8000-000000000000 --days 3
  ferricheck share list --project storefront
  ferricheck share revoke 0192a3b4-0000-7000-8000-000000000002")]
  Share(share::ShareArgs),
  /// Run a project's checks now, by tag, by id or all of them; with
  /// `--wait`, fail when any run fails.
  #[command(after_help = "Examples:
  ferricheck trigger --project storefront --tag smoke --wait --timeout 300
  ferricheck trigger --check 0192a3b4-0000-7000-8000-000000000000 --location eu-west
  ferricheck trigger --all --wait")]
  Trigger(trigger::TriggerArgs),
  /// Manage the baselines ferricheck keeps for a project's screenshots.
  #[command(after_help = "Examples:
  ferricheck visual merge --project storefront --branch feature/checkout")]
  Visual(visual::VisualArgs),
  /// List, show, create, rename, archive, delete and restore projects.
  #[command(after_help = "Examples:
  ferricheck projects list
  ferricheck projects create Storefront --slug storefront
  ferricheck projects archive storefront")]
  Projects(projects::ProjectsArgs),
  /// A project's alert routes, beside the organization's it inherits.
  #[command(after_help = "Examples:
  ferricheck routes list --project storefront
  ferricheck routes add --channel '#storefront' --tag checkout")]
  Routes(alerting::RoutesArgs),
  /// A project's maintenance windows, beside the organization's it inherits.
  #[command(after_help = "Examples:
  ferricheck maintenance list --project storefront")]
  Maintenance(alerting::MaintenanceArgs),
  /// The organization's alert channels: their health, what uses each, and
  /// a test alert.
  #[command(after_help = "Examples:
  ferricheck channels list
  ferricheck channels test '#ops'")]
  Channels(alerting::ChannelsArgs),
  /// The organization's escalation policies.
  #[command(after_help = "Examples:
  ferricheck policies list")]
  Policies(alerting::PoliciesArgs),
  /// Who is on call, and taking cover for a shift.
  #[command(
    name = "oncall",
    after_help = "Examples:
  ferricheck oncall list
  ferricheck oncall override --schedule 'Payments primary' --member 'Ana Example' --from 2026-11-07T18:00:00Z --to 2026-11-08T09:00:00Z"
  )]
  OnCall(alerting::OnCallArgs),
  /// The delivery log: what was sent where, and what the far end answered.
  #[command(after_help = "Examples:
  ferricheck deliveries --failed
  ferricheck deliveries --project storefront --channel '#ops'")]
  Deliveries(alerting::DeliveriesArgs),
  /// The incidents inbox across the projects the credentials reach, and
  /// working one incident: acknowledge, comment, update, resolve.
  #[command(after_help = "Examples:
  ferricheck incidents list --project storefront
  ferricheck incidents acknowledge INC-42")]
  Incidents(incidents::IncidentsArgs),
  /// The organization's status pages, their components and reports.
  #[command(
    name = "status-pages",
    after_help = "Examples:
  ferricheck status-pages list
  ferricheck status-pages get acme-status"
  )]
  StatusPages(status_pages::StatusPagesArgs),
  /// List locations, choose which projects a private one runs, and manage
  /// the keys runners join one with.
  #[command(after_help = "Examples:
  ferricheck locations list
  ferricheck locations projects office --project payments
  ferricheck locations keys create office --name k8s")]
  Locations(locations::LocationsArgs),
  /// A project's tunnels: list and show them with their agents, create
  /// one, manage its keys and allowlist, delete it.
  #[command(after_help = "Examples:
  ferricheck tunnels list --project storefront
  ferricheck tunnels create office --allow '*.corp.example.com:443'
  ferricheck tunnels keys create office --name 2026-q4")]
  Tunnels(tunnels::TunnelsArgs),
  /// List the runners at private locations; pause, resume, drain or
  /// remove one.
  #[command(after_help = "Examples:
  ferricheck runners list --location office
  ferricheck runners drain runner-7f3a")]
  Runners(runners::RunnersArgs),
  /// List the variables checks read, plain or secret; set or delete one,
  /// and see what reads it.
  #[command(after_help = "Examples:
  ferricheck variables list --project storefront --environment production
  printf %s \"$TOKEN\" | ferricheck variables set API_TOKEN --secret --project storefront
  ferricheck variables usage API_TOKEN --project storefront")]
  Variables(variables::VariablesArgs),
  /// Print the API's `OpenAPI` document.
  Openapi,
  /// Print what an agent needs to drive ferricheck: the rules, every command
  /// and MCP tool, and recipes, as Markdown.
  #[command(after_help = "Examples:
  ferricheck skills > FERRICHECK.md
  ferricheck skills mcp")]
  Skills(skills::SkillsArgs),
  /// Print the commands or the MCP tools as JSON, for the docs' references.
  #[command(hide = true)]
  Reference(reference::ReferenceArgs),
}

#[tokio::main]
async fn main() -> ExitCode {
  let cli = Cli::parse();
  let _telemetry = telemetry::init(cli.log_json, matches!(cli.output, Format::Json));
  let out = Output::new(cli.output);
  out.finish(&run(cli.command, out).await)
}

async fn serve(
  mut server: Box<ServerConfig>,
  embedded_runner: bool,
  ferridriver: std::path::PathBuf,
  sandbox: ferricheck_runner::sandbox::SandboxConfig,
  sessions: ferricheck_runner::session::SessionConfig,
) -> anyhow::Result<Value> {
  server.sandbox_image.clone_from(&sandbox.image);
  server.runs_jobs = embedded_runner && sandbox.runtime.is_none();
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
      concurrency: 16,
      browsers: 2,
      ferridriver,
      work_dir: None,
      allow_private_targets: true,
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
    let outcome = ferricheck_server::serve(*server, Some(metrics), Some(listening)).await;
    shutdown.cancel();
    runner_task.await??;
    outcome?;
  } else {
    ferricheck_server::serve(*server, Some(metrics), None).await?;
  }
  Ok(Value::Null)
}

async fn run(command: Command, out: Output) -> anyhow::Result<Value> {
  match command {
    Command::Gateway { server } => {
      ferricheck_server::gateway(*server, None).await?;
      Ok(Value::Null)
    },
    Command::Serve {
      server,
      embedded_runner,
      ferridriver,
      sandbox,
      sessions,
    } => serve(server, embedded_runner, ferridriver, sandbox, sessions).await,
    Command::Runner { runner } => {
      let shutdown = CancellationToken::new();
      let signal = shutdown.clone();
      tokio::spawn(async move {
        ferricheck_server::shutdown_signal().await;
        signal.cancel();
      });
      ferricheck_runner::run(runner, shutdown).await?;
      Ok(Value::Null)
    },
    Command::Tunnel { tunnel } => {
      let shutdown = CancellationToken::new();
      let signal = shutdown.clone();
      tokio::spawn(async move {
        ferricheck_server::shutdown_signal().await;
        signal.cancel();
      });
      ferricheck_runner::tunnel::run(tunnel, shutdown).await?;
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
    Command::Login(args) => login::login(args, out).await,
    Command::Logout(args) => login::logout(args, out).await,
    Command::Whoami(args) => login::whoami(args, out).await,
    Command::Init(args) => init::run(args, out),
    Command::Deploy(args) => deploy::run(args, out).await,
    Command::Export(args) => deploy::export(args, out).await,
    Command::Test(args) => trial::run(args, out).await,
    Command::Trigger(args) => trigger::run(args, out).await,
    Command::Run(args) => run::run(*args, out).await,
    Command::Session(args) => session::run(args, out).await,
    Command::Share(args) => share::run(args, out).await,
    Command::Visual(args) => visual::run(args, out).await,
    Command::Projects(args) => projects::run(args, out).await,
    Command::Routes(args) => alerting::routes(args, out).await,
    Command::Maintenance(args) => alerting::maintenance(args, out).await,
    Command::Incidents(args) => incidents::run(args, out).await,
    Command::StatusPages(args) => status_pages::run(args, out).await,
    Command::Channels(args) => alerting::channels(args, out).await,
    Command::Policies(args) => alerting::policies(args, out).await,
    Command::OnCall(args) => alerting::oncall(args, out).await,
    Command::Deliveries(args) => alerting::deliveries(args, out).await,
    Command::Locations(args) => locations::run(args, out).await,
    Command::Runners(args) => runners::run(args, out).await,
    Command::Variables(args) => variables::run(args, out).await,
    Command::Keys(args) => keys::run(args, out).await,
    Command::Operator(args) => operator::run(args, out).await,
    Command::Tunnels(args) => tunnels::run(args, out).await,
    Command::Openapi => {
      let document = ferricheck_server::api::openapi();
      if out.human() {
        // Printed from the document itself, so its sections keep their order.
        output::print(format_args!("{}\n", serde_json::to_string_pretty(&document)?));
        return Ok(Value::Null);
      }
      Ok(serde_json::to_value(document)?)
    },
    Command::Skills(args) => Ok(skills::run(&args, &Cli::command(), out)),
    Command::Reference(args) => reference::run(&args, &Cli::command()),
  }
}

mod embedded {
  use ferricheck_server::ServerConfig;

  /// Ensures the public location `local` and gives it a fresh runner token,
  /// revoking the previous embedded runner's. `local` requires the
  /// isolation its runner gives: the one public pool allowed to require
  /// less than a sandbox, since its runner shares the control plane's
  /// process and nothing it runs could be isolated from the control plane.
  /// Without a sandbox that is for a single-binary install only, so it is
  /// refused while other replicas use the database.
  pub async fn register(config: &ServerConfig, isolation: ferricheck_core::Isolation) -> anyhow::Result<String> {
    let pool = ferricheck_server::connect_unbounded(config).await?;
    ferricheck_server::migrate(&pool).await?;
    let location = sqlx::query_scalar!(
      "INSERT INTO locations (slug, name, region) VALUES ('local', 'Local', 'self-hosted')
       ON CONFLICT ((coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid)), slug) WHERE deleted_at IS NULL
       DO UPDATE SET name = EXCLUDED.name
       RETURNING id",
    )
    .fetch_one(&pool)
    .await?;
    if isolation == ferricheck_core::Isolation::Process {
      let others = ferricheck_server::engine::platform::other_replicas(&pool).await?;
      if others > 0 {
        anyhow::bail!(
          "the embedded runner runs jobs in this process only in a single-binary install, and {others} other control plane replicas use this database: give it a sandbox (FERRICHECK_SANDBOX) or run runners of their own"
        );
      }
      tracing::warn!(
        "the embedded runner runs every organization's browser jobs in this process; give it a sandbox (FERRICHECK_SANDBOX) unless every organization here is yours"
      );
    }
    sqlx::query!(
      "UPDATE locations SET isolation = $2 WHERE id = $1",
      location,
      isolation.as_str()
    )
    .execute(&pool)
    .await?;
    let token = ferricheck_server::crypto::new_token(ferricheck_server::api::locations::RUNNER_TOKEN_PREFIX);
    sqlx::query!(
      "UPDATE runners SET revoked_at = now() WHERE location_id = $1 AND name = 'embedded' AND revoked_at IS NULL",
      location
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
      "INSERT INTO runners (location_id, name, token_hash) VALUES ($1, 'embedded', $2)",
      location,
      ferricheck_server::crypto::hash_token(&token)
    )
    .execute(&pool)
    .await?;
    Ok(token)
  }
}
