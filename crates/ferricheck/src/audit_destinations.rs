//! `ferricheck audit-destinations`: where the organization's audit log is
//! delivered besides webhooks, how each delivery stands, and a test entry.

use reqwest::Method;
use serde_json::Value;

use crate::output::{Failure, Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct AuditDestinationsArgs {
  #[command(subcommand)]
  command: AuditDestinationsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum AuditDestinationsCommand {
  /// List the destinations: where each delivers, its state, what waits and
  /// its last error.
  #[command(after_help = "Examples:
  ferricheck audit-destinations list")]
  List(Plain),
  /// Send one entry made for the purpose to a destination at once, and
  /// show what it answered.
  #[command(after_help = "Examples:
  ferricheck audit-destinations test Archive")]
  Test(OneDestination),
}

#[derive(Debug, clap::Args)]
struct Plain {
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneDestination {
  /// The destination's name or id.
  destination: String,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: AuditDestinationsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    AuditDestinationsCommand::List(args) => list(&args.remote, out).await,
    AuditDestinationsCommand::Test(args) => {
      let found = find(&args.remote, &args.destination).await?;
      let result = args
        .remote
        .send(
          Method::POST,
          &format!("audit-destinations/{}/test", text(&found["id"])),
          None,
        )
        .await?;
      if result["delivered"] == true {
        out.line(format!("{}: {}.", text(&found["name"]), text(&result["message"])));
        Ok(result)
      } else {
        Err(
          Failure::new(
            "not_delivered",
            format!("{} did not take it: {}", text(&found["name"]), text(&result["message"])),
          )
          .with_data(result)
          .into(),
        )
      }
    },
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

async fn find(remote: &Remote, wanted: &str) -> anyhow::Result<Value> {
  remote
    .every("audit-destinations")
    .await?
    .as_array()
    .into_iter()
    .flatten()
    .find(|destination| {
      destination["id"] == wanted
        || destination["name"]
          .as_str()
          .is_some_and(|name| name.eq_ignore_ascii_case(wanted.trim()))
    })
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("no audit destination {wanted}")).into())
}

fn target(config: &Value) -> String {
  match config["kind"].as_str() {
    Some("s3") => format!(
      "s3://{}/{}",
      text(&config["bucket"]),
      config["prefix"].as_str().unwrap_or_default()
    ),
    _ => text(&config["url"]),
  }
}

async fn list(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let destinations = remote.every("audit-destinations").await?;
  let rows: Vec<Vec<String>> = destinations
    .as_array()
    .into_iter()
    .flatten()
    .map(|destination| {
      vec![
        text(&destination["name"]),
        target(&destination["config"]),
        match destination["pausedReason"].as_str() {
          Some("failing") => "paused: failed for days".to_owned(),
          Some("over_cap") => "paused: too much waiting".to_owned(),
          _ => text(&destination["state"]),
        },
        destination["pending"].as_i64().unwrap_or(0).to_string(),
        destination["lastError"].as_str().unwrap_or("-").to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No audit destinations.");
  } else {
    out.line(table(&["NAME", "TARGET", "STATE", "WAITING", "LAST ERROR"], &rows));
  }
  Ok(destinations)
}
