//! `ferricheck agent`: the built-in agent. `write` has it write a browser
//! check in a live browser and propose it; `get` follows a run, `approve`
//! and `reject` decide what it proposes, `cancel` stops it.

use std::fmt::Write as _;
use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::Output;
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct AgentArgs {
  #[command(subcommand)]
  command: AgentCommand,
}

#[derive(Debug, clap::Subcommand)]
enum AgentCommand {
  /// Have the agent write a browser check: it opens a browser at the
  /// location, walks the journey from the URL, runs the check until it
  /// passes and proposes it. Nothing is saved until it is approved.
  #[command(after_help = "Examples:
  ferricheck agent write 'Sign in and open the orders page' --start https://shop.example.com --location eu-west
  ferricheck agent write 'Buy the cheapest item' --start https://shop.example.com --location eu-west --credential SHOP_PASSWORD --wait")]
  Write(WriteArgs),
  /// A run: its status, summary, cost and what it proposes.
  Get(GetArgs),
  /// The project's runs, newest first.
  List(ListArgs),
  /// Approve what a run proposes; it is carried out at once.
  Approve(DecideArgs),
  /// Reject what a run proposes.
  Reject(DecideArgs),
  /// Stop a run.
  Cancel(GetArgs),
}

#[derive(Debug, clap::Args)]
struct WriteArgs {
  /// What a user should be able to do, in plain words.
  goal: String,
  /// Where the journey starts.
  #[arg(long = "start", value_name = "URL")]
  start: String,
  /// Where the browser opens and the check is tried: a location's slug or
  /// id.
  #[arg(long)]
  location: String,
  /// A variable the agent may have the runner type into the site, by name;
  /// repeat for more. Its value never reaches the model.
  #[arg(long = "credential")]
  credentials: Vec<String>,
  /// Wait for the run to be over and print its outcome.
  #[arg(long)]
  wait: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct GetArgs {
  /// The run's id.
  id: uuid::Uuid,
  /// Wait for the run to be over.
  #[arg(long)]
  wait: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct DecideArgs {
  /// The run's id.
  run: uuid::Uuid,
  /// The action's id, as `agent get` prints it.
  action: uuid::Uuid,
  /// Why, for a rejection; the agent is told if it is still working.
  #[arg(long)]
  note: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

const OVER: [&str; 4] = ["succeeded", "failed", "stopped", "cancelled"];

pub async fn run(args: AgentArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    AgentCommand::Write(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let location = crate::locations::find(&args.remote, &args.location).await?;
      let started = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, "agent-runs"),
          Some(
            &json!({ "goal": args.goal, "url": args.start, "locationId": crate::locations::id(&location)?,
                        "credentials": args.credentials }),
          ),
        )
        .await?;
      let id = started["id"].as_str().unwrap_or_default().to_owned();
      if !args.wait {
        out.line(format!(
          "agent run {id} started; follow it with `ferricheck agent get {id} --wait`"
        ));
        return Ok(started);
      }
      let run = follow(&args.remote, &project, &id).await?;
      describe(&run, out);
      Ok(run)
    },
    AgentCommand::Get(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let id = args.id.to_string();
      let run = if args.wait {
        follow(&args.remote, &project, &id).await?
      } else {
        args
          .remote
          .send(
            Method::GET,
            &projects::path(&project, &format!("agent-runs/{id}")),
            None,
          )
          .await?
      };
      describe(&run, out);
      Ok(run)
    },
    AgentCommand::List(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let runs = args.remote.every(&projects::path(&project, "agent-runs")).await?;
      for run in runs.as_array().into_iter().flatten() {
        out.line(format!(
          "{}\t{}\t{}\t{}",
          run["id"].as_str().unwrap_or_default(),
          run["kind"].as_str().unwrap_or_default(),
          run["status"].as_str().unwrap_or_default(),
          run["goal"]
            .as_str()
            .or_else(|| run["summary"].as_str())
            .unwrap_or_default(),
        ));
      }
      Ok(runs)
    },
    AgentCommand::Approve(args) => decide(args, "approve", out).await,
    AgentCommand::Reject(args) => decide(args, "reject", out).await,
    AgentCommand::Cancel(args) => {
      let project = args.project.resolve(&args.remote).await?;
      let run = args
        .remote
        .send(
          Method::POST,
          &projects::path(&project, &format!("agent-runs/{}/cancel", args.id)),
          None,
        )
        .await?;
      out.line(format!("agent run {} is stopping", args.id));
      Ok(run)
    },
  }
}

async fn decide(args: DecideArgs, decision: &str, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let run = args
    .remote
    .send(
      Method::POST,
      &projects::path(
        &project,
        &format!("agent-runs/{}/actions/{}/{decision}", args.run, args.action),
      ),
      Some(&json!({ "note": args.note })),
    )
    .await?;
  let action = run["actions"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|action| action["id"] == args.action.to_string().as_str())
    .cloned()
    .unwrap_or_default();
  out.line(format!(
    "{}: {}{}",
    action["summary"].as_str().unwrap_or_default(),
    action["status"].as_str().unwrap_or_default(),
    action["error"]
      .as_str()
      .map(|error| format!(" ({error})"))
      .unwrap_or_default(),
  ));
  Ok(run)
}

/// Reads the run until it is over.
async fn follow(remote: &Remote, project: &str, id: &str) -> anyhow::Result<Value> {
  let path = projects::path(project, &format!("agent-runs/{id}"));
  loop {
    let run = remote.send(Method::GET, &path, None).await?;
    if run["status"].as_str().is_some_and(|status| OVER.contains(&status)) {
      return Ok(run);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
  }
}

fn describe(run: &Value, out: Output) {
  let cost = run["used"]["costMicros"].as_i64().unwrap_or(0);
  let mut text = format!(
    "{} {}: {}{} ({} turns, {}.{:04} USD)",
    run["kind"].as_str().unwrap_or("agent"),
    run["id"].as_str().unwrap_or_default(),
    run["status"].as_str().unwrap_or_default(),
    run["stopReason"]
      .as_str()
      .map(|why| format!(", {why}"))
      .unwrap_or_default(),
    run["used"]["turns"].as_i64().unwrap_or(0),
    cost / 1_000_000,
    cost % 1_000_000 / 100,
  );
  if let Some(summary) = run["summary"].as_str() {
    text.push_str("\n  ");
    text.push_str(summary);
  }
  for action in run["actions"].as_array().into_iter().flatten() {
    let _ = write!(
      text,
      "\n  {} {}: {}",
      action["id"].as_str().unwrap_or_default(),
      action["status"].as_str().unwrap_or_default(),
      action["summary"].as_str().unwrap_or_default(),
    );
  }
  out.line(text);
}
