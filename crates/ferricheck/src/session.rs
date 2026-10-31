//! `ferricheck session`: a browser on one of the organization's runners,
//! for a suite that runs where CI does but takes its browser from a pool,
//! or for an agent. `open` prints the connect URL and keeps the session
//! alive while it runs; `close` ends one.

use std::time::Duration;

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output};
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;
use crate::trigger::LONG_POLL_SECONDS;

#[derive(Debug, clap::Args)]
pub struct SessionArgs {
  #[command(subcommand)]
  command: SessionCommand,
}

#[derive(Debug, clap::Subcommand)]
enum SessionCommand {
  /// Open a browser session and print its connect URL on stdout. Keeps the
  /// session alive until interrupted, then ends it; with `--detach`, prints
  /// and exits, leaving it to end when unused or at `session close`.
  #[command(after_help = "Examples:
  ferricheck session open --kind cdp --location eu-west
  ferricheck session open --kind cdp --location office --detach --output json
  ferricheck session open --kind mcp --location eu-west --name 'checkout agent'
  ferricheck session open --kind cdp --location eu-west --tunnel office")]
  Open(OpenArgs),
  /// End a session: its browser closes and its connections drop.
  #[command(after_help = "Examples:
  ferricheck session close 0192a3b4-0000-7000-8000-000000000000")]
  Close(CloseArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Kind {
  /// A Chrome `DevTools` Protocol endpoint, for `ferridriver test
  /// --connect`, a `connectUrl`, or Playwright's `connectOverCDP`.
  Cdp,
  /// ferridriver's MCP server for the browser, over HTTP.
  Mcp,
  /// The live view alone, in the web app.
  Ferridriver,
}

impl Kind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Cdp => "cdp",
      Self::Mcp => "mcp",
      Self::Ferridriver => "ferridriver",
    }
  }
}

#[derive(Debug, clap::Args)]
struct OpenArgs {
  /// What the session offers.
  #[arg(long, value_enum, default_value_t = Kind::Cdp)]
  kind: Kind,
  /// Where the browser runs: a location's slug or id.
  #[arg(long)]
  location: String,
  #[command(flatten)]
  project: ProjectArg,
  /// The page the browser opens on.
  #[arg(long)]
  start_url: Option<String>,
  /// One of the project's tunnels, by name or id, for the browser's
  /// connections to leave through.
  #[arg(long)]
  tunnel: Option<String>,
  /// What the session is for, shown on the sessions page.
  #[arg(long)]
  name: Option<String>,
  /// How long the session may go unused before it ends.
  #[arg(long, value_name = "SECONDS")]
  idle_seconds: Option<u32>,
  /// The most the session may run, up to the plan's limit.
  #[arg(long, value_name = "SECONDS")]
  max_seconds: Option<u32>,
  /// Print the URL and exit, leaving the session open.
  #[arg(long)]
  detach: bool,
  /// How long to wait for the browser to be ready.
  #[arg(long, value_name = "SECONDS", default_value_t = 60)]
  timeout: u64,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct CloseArgs {
  /// The session's id, as `open` printed it.
  id: uuid::Uuid,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: SessionArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    SessionCommand::Open(args) => open(args, out).await,
    SessionCommand::Close(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let ended = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, &format!("sessions/{}/end", args.id)),
          Some(&json!({})),
        )
        .await?;
      out.line(format!("session {} is ending", args.id));
      Ok(ended)
    },
  }
}

/// The id of the `listing`'s entry whose slug or id is `wanted`.
async fn resolve(remote: &Remote, listing: &str, wanted: &str, what: &str) -> anyhow::Result<Value> {
  let all = remote.send(Method::GET, listing, None).await?;
  all
    .as_array()
    .into_iter()
    .flatten()
    .find(|entry| entry["slug"] == wanted || entry["id"] == wanted)
    .map(|entry| entry["id"].clone())
    .with_context(|| format!("there is no {what} {wanted}"))
}

async fn open(args: OpenArgs, out: Output) -> anyhow::Result<Value> {
  let remote = &args.remote;
  let project = args.project.resolve(remote).await?;
  let location = resolve(remote, "locations", &args.location, "location").await?;
  let tunnel = match &args.tunnel {
    Some(tunnel) => {
      let all = remote
        .send(Method::GET, &projects::path(&project, "tunnels"), None)
        .await?;
      Some(
        all
          .as_array()
          .into_iter()
          .flatten()
          .find(|entry| entry["name"] == tunnel.as_str() || entry["id"] == tunnel.as_str())
          .map(|entry| entry["id"].clone())
          .with_context(|| format!("project {project} has no tunnel {tunnel}"))?,
      )
    },
    None => None,
  };
  let body = json!({ "kind": args.kind.as_str(), "locationId": location, "url": args.start_url,
                     "name": args.name.as_deref().unwrap_or("ferricheck session open"),
                     "idleSeconds": args.idle_seconds, "maxSeconds": args.max_seconds, "tunnelId": tunnel });
  let created = remote
    .send(Method::POST, &projects::path(&project, "sessions"), Some(&body))
    .await?;
  let id = created["id"]
    .as_str()
    .context("the control plane returned no session")?
    .to_owned();
  let session = ready(remote, &project, &id, Duration::from_secs(args.timeout)).await?;
  let url = created["connect"]["url"].as_str().map(str::to_owned);
  match &url {
    // On stdout alone and at once, for a script reading the first line
    // while the session is kept.
    Some(url) if out.human() || !args.detach => println!("{url}"),
    _ => {},
  }
  eprintln!(
    "session {id} in {project} is ready ({}); end it with `ferricheck session close {id} --project {project}`",
    args.kind.as_str()
  );
  let mut answer = session;
  answer["connect"] = created["connect"].clone();
  if args.detach {
    return Ok(answer);
  }
  keep(remote, &project, &id, &answer).await
}

/// Waits for the session's browser, failing with why it did not start.
async fn ready(remote: &Remote, project: &str, id: &str, timeout: Duration) -> anyhow::Result<Value> {
  let deadline = tokio::time::Instant::now() + timeout;
  loop {
    let session = remote
      .send(
        Method::GET,
        &projects::path(project, &format!("sessions/{id}?waitSeconds={LONG_POLL_SECONDS}")),
        None,
      )
      .await?;
    match session["status"].as_str() {
      Some("active") => return Ok(session),
      Some("queued" | "starting") if tokio::time::Instant::now() < deadline => {},
      Some("queued" | "starting") => {
        let _ = remote
          .send(
            Method::POST,
            &projects::path(project, &format!("sessions/{id}/end")),
            Some(&json!({})),
          )
          .await;
        return Err(Failure::new("timeout", "the session's browser did not start in time").into());
      },
      _ => {
        let why = session["error"].as_str().unwrap_or("it ended before it started");
        return Err(Failure::new("session_failed", format!("the session did not start: {why}")).into());
      },
    }
  }
}

/// Keeps the session from ending idle until this process is told to stop,
/// then ends it. Fails if the session ends first.
async fn keep(remote: &Remote, project: &str, id: &str, session: &Value) -> anyhow::Result<Value> {
  let path = |rest: &str| projects::path(project, &format!("sessions/{id}{rest}"));
  let idle = session["idleSeconds"].as_u64().unwrap_or(300);
  let mut every = tokio::time::interval(Duration::from_secs((idle / 3).clamp(5, 60)));
  every.tick().await;
  let stop = ferricheck_server::shutdown_signal();
  tokio::pin!(stop);
  loop {
    tokio::select! {
      () = &mut stop => break,
      _ = every.tick() => {
        if let Err(error) = remote.send(Method::POST, &path("/keepalive"), Some(&json!({}))).await {
          let ended = remote.send(Method::GET, &path(""), None).await.ok();
          let reason = ended
            .as_ref()
            .and_then(|session| session["endedReason"].as_str())
            .map_or_else(|| format!("{error:#}"), str::to_owned);
          return Err(Failure::new("session_ended", format!("the session ended: {reason}"))
            .with_data(ended.unwrap_or(Value::Null))
            .into());
        }
      },
    }
  }
  remote.send(Method::POST, &path("/end"), Some(&json!({}))).await
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory as _;

  /// Clap checks a command only when it is run; a flag of `session open`
  /// clashing with the shared `--url` would otherwise surface as a panic.
  #[test]
  fn every_command_is_well_formed() {
    crate::Cli::command().debug_assert();
  }
}
