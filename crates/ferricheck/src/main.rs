//! `ferricheck`: the developer and CI CLI, for everything done against a
//! control plane over its API, local check execution (`test --local`), and
//! ephemeral developer tunnels (`run --tunnel`, `session open --tunnel`). It
//! links neither the control plane (`ferricheck-server`) nor the operator
//! runner daemon (`ferricheck-runner`).
// Every line for stdout goes through `output::print`, which ends quietly
// when the reader goes away; `println!` panics there.
#![deny(clippy::print_stdout)]

mod agent;
mod alerting;
mod audit_destinations;
mod bot_auth;
mod change_events;
mod checks;
mod ci;
mod completions;
mod credentials;
mod deploy;
mod ephemeral;
mod files;
mod github;
mod gitlab;
mod incidents;
mod init;
mod locations;
mod login;
mod migrate;
mod network;
mod oidc;
mod output;
mod projects;
mod record;
mod reference;
mod remote;
mod roles;
mod run;
mod runners;
mod runs;
mod selfhost;
mod session;
mod share;
mod skills;
mod slos;
mod status_pages;
mod trial;
mod trigger;
mod tunnels;
mod upgrade;
mod variables;
mod visual;

use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::output::Output;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "ferricheck", version, about = "Synthetic monitoring on ferridriver")]
struct Cli {
  #[command(flatten)]
  global: ferricheck_cli_common::Global,

  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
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
  /// Migrate an existing test suite (such as Playwright) to ferridriver and
  /// ferricheck, generating `ferridriver.toml` and CI workflow YAML.
  #[command(after_help = "Examples:
  ferricheck migrate playwright
  ferricheck migrate playwright --dir ./e2e --write --ci github
  ferricheck migrate playwright --ci gitlab")]
  Migrate(migrate::MigrateArgs),
  /// Launch `ferridriver codegen` interactively to record a browser check or
  /// test in TypeScript, Gherkin BDD, or Rust.
  #[command(after_help = "Examples:
  ferricheck record https://example.com
  ferricheck record https://example.com --format bdd --out features/checkout.feature
  ferricheck record https://example.com --format test --browser firefox --out checks/login.spec.ts")]
  Record(record::RecordArgs),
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
  ferricheck test --local --json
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
  /// ferricheck's built-in agent: have it write a browser check in a live
  /// browser, follow its runs, and approve or reject what it proposes.
  #[command(after_help = "Examples:
  ferricheck agent write 'Sign in and open the orders page' --start https://shop.example.com --location eu-west --wait
  ferricheck agent get 0192a3b4-0000-7000-8000-000000000000
  ferricheck agent approve 0192a3b4-0000-7000-8000-000000000000 0192a3b4-0000-7000-8000-000000000001")]
  Agent(agent::AgentArgs),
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
  /// List, inspect, pause, resume, delete and trigger a project's checks.
  #[command(after_help = "Examples:
  ferricheck checks list --project storefront
  ferricheck checks pause 0192a3b4-0000-7000-8000-000000000000
  ferricheck checks trigger 0192a3b4-0000-7000-8000-000000000000")]
  Checks(checks::ChecksArgs),
  /// List, inspect, create, delete, and evaluate a project's Service Level
  /// Objectives (SLOs).
  #[command(after_help = "Examples:
  ferricheck slos list --project storefront
  ferricheck slos create 'Checkout Availability' --target 99.9 --project storefront
  ferricheck slos evaluate 'Checkout Availability' --project storefront")]
  Slos(slos::SlosArgs),
  /// List, record, and delete deployment, configuration, feature-flag, and
  /// incident change events for a project.
  #[command(
    name = "change-events",
    after_help = "Examples:
  ferricheck change-events list --project storefront
  ferricheck change-events record --kind deploy --title 'Release v2.4.0' --version v2.4.0 --environment production"
  )]
  ChangeEvents(change_events::ChangeEventsArgs),
  /// Manage a project's RFC 9421 Web Bot Auth Ed25519 signing keys.
  #[command(
    name = "bot-auth",
    after_help = "Examples:
  ferricheck bot-auth list --project storefront
  ferricheck bot-auth rotate --project storefront
  ferricheck bot-auth revoke 0192a3b4-0000-7000-8000-000000000000 --project storefront"
  )]
  BotAuth(bot_auth::BotAuthArgs),
  /// Self-hosting setup and Day-2 lifecycle helpers: `init` (writes
  /// `selfhost.yaml` and `.env`), `doctor`, `backup`, `restore`, and `upgrade`.
  #[command(after_help = "Examples:
  ferricheck selfhost init --up
  ferricheck selfhost doctor
  ferricheck selfhost backup
  ferricheck selfhost upgrade --version v0.9.0")]
  Selfhost(selfhost::SelfhostArgs),
  /// List and inspect check runs, their root-cause context diffs and
  /// captured network logs.
  #[command(after_help = "Examples:
  ferricheck runs list --project storefront --status failures
  ferricheck runs context 0192a3b4-0000-7000-8000-000000000000
  ferricheck runs network 0192a3b4-0000-7000-8000-000000000000 --failed-only")]
  Runs(runs::RunsArgs),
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
  /// The organization's custom roles: define one from the built-in
  /// actions, change it for every holder at once, delete it.
  #[command(after_help = "Examples:
  ferricheck roles list
  ferricheck roles create Responder --project-action checks.run --project-action incidents.respond")]
  Roles(roles::RolesArgs),
  /// The organization's network allowlist: the addresses members, keys and
  /// agents reach it from.
  #[command(after_help = "Examples:
  ferricheck network show
  ferricheck network set 203.0.113.0/24=Office")]
  Network(network::NetworkArgs),
  /// Where the audit log is delivered besides webhooks: S3-compatible
  /// buckets and Splunk, with each one's state and a test entry.
  #[command(
    name = "audit-destinations",
    after_help = "Examples:
  ferricheck audit-destinations list
  ferricheck audit-destinations test Archive"
  )]
  AuditDestinations(audit_destinations::AuditDestinationsArgs),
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
  /// Generate shell completion scripts for `bash`, `zsh`, `fish`,
  /// `powershell`, or `elvish`.
  #[command(after_help = "Examples:
  ferricheck completions zsh > ~/.zsh/completions/_ferricheck
  ferricheck completions bash > /etc/bash_completion.d/ferricheck
  ferricheck completions fish > ~/.config/fish/completions/ferricheck.fish")]
  Completions(completions::CompletionsArgs),
  /// Upgrade the `ferricheck` CLI binary in place from GitHub Releases or a
  /// control plane's `/install.sh`, verifying its SHA-256 checksum first.
  #[command(after_help = "Examples:
  ferricheck upgrade --check
  ferricheck upgrade
  ferricheck upgrade --version 0.2.0
  ferricheck upgrade --from https://ferricheck.example.com")]
  Upgrade(upgrade::UpgradeArgs),
  /// Print what an agent needs to drive ferricheck: the rules, every command
  /// and MCP tool, and recipes, as Markdown.
  #[command(after_help = "Examples:
  ferricheck skills > FERRICHECK.md
  ferricheck skills mcp")]
  Skills(skills::SkillsArgs),
  /// Print the commands or `ferricheck.toml`'s schema as JSON, for the
  /// docs' references.
  #[command(hide = true)]
  Reference(reference::ReferenceArgs),
}

#[tokio::main]
async fn main() -> ExitCode {
  let cli = Cli::parse();
  let (_telemetry, out) = cli.global.start();
  out.finish(&run(cli.command, out).await, output::error_code)
}

/// Cancelled on Ctrl-C or SIGTERM.
fn on_signal() -> CancellationToken {
  let shutdown = CancellationToken::new();
  let signal = shutdown.clone();
  tokio::spawn(async move {
    ferricheck_core::shutdown::signal().await;
    signal.cancel();
  });
  shutdown
}

async fn run(command: Command, out: Output) -> anyhow::Result<Value> {
  match command {
    Command::Login(args) => login::login(args, out).await,
    Command::Logout(args) => login::logout(args, out).await,
    Command::Whoami(args) => login::whoami(args, out).await,
    Command::Init(args) => init::run(args, out),
    Command::Migrate(args) => migrate::run(args, out),
    Command::Record(args) => record::run(args, out).await,
    Command::Deploy(args) => deploy::run(args, out).await,
    Command::Export(args) => deploy::export(args, out).await,
    Command::Test(args) => trial::run(args, out).await,
    Command::Trigger(args) => trigger::run(args, out).await,
    Command::Run(args) => run::run(*args, out).await,
    Command::Session(args) => session::run(args, out).await,
    Command::Share(args) => share::run(args, out).await,
    Command::Agent(args) => agent::run(args, out).await,
    Command::Visual(args) => visual::run(args, out).await,
    Command::Checks(args) => checks::run(args, out).await,
    Command::Slos(args) => slos::run(args, out).await,
    Command::ChangeEvents(args) => change_events::run(args, out).await,
    Command::BotAuth(args) => bot_auth::run(args, out).await,
    Command::Selfhost(args) => selfhost::run(args, out).await,
    Command::Runs(args) => runs::run(args, out).await,
    Command::Projects(args) => projects::run(args, out).await,
    Command::Routes(args) => alerting::routes(args, out).await,
    Command::Maintenance(args) => alerting::maintenance(args, out).await,
    Command::Incidents(args) => incidents::run(args, out).await,
    Command::StatusPages(args) => status_pages::run(args, out).await,
    Command::Roles(args) => roles::run(args, out).await,
    Command::Network(args) => network::run(args, out).await,
    Command::AuditDestinations(args) => audit_destinations::run(args, out).await,
    Command::Channels(args) => alerting::channels(args, out).await,
    Command::Policies(args) => alerting::policies(args, out).await,
    Command::OnCall(args) => alerting::oncall(args, out).await,
    Command::Deliveries(args) => alerting::deliveries(args, out).await,
    Command::Locations(args) => locations::run(args, out).await,
    Command::Runners(args) => runners::run(args, out).await,
    Command::Variables(args) => variables::run(args, out).await,
    Command::Tunnels(args) => tunnels::run(args, out).await,
    Command::Completions(args) => Ok(completions::run(&args, &Cli::command(), out)),
    Command::Upgrade(args) => upgrade::run(args, out).await,
    Command::Skills(args) => skills::run(&args, &Cli::command(), out),
    Command::Reference(args) => reference::run(&args, &Cli::command()),
  }
}
