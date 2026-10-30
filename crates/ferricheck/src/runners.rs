//! `ferricheck runners`: the processes taking work at the organization's
//! private locations. List them, pause and resume one, drain it so it
//! finishes its jobs and exits, or remove it.

use reqwest::Method;
use serde_json::{Value, json};

use crate::locations::{find, id, labels};
use crate::output::{Failure, Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct RunnersArgs {
  #[command(subcommand)]
  command: RunnersCommand,
}

#[derive(Debug, clap::Subcommand)]
enum RunnersCommand {
  /// List the runners of one location, or of every private location.
  #[command(after_help = "Examples:
  ferricheck runners list
  ferricheck runners list --location office --output json")]
  List(ListArgs),
  /// Offer the runner no new work; it stays connected and finishes what it
  /// holds.
  #[command(after_help = "Examples:
  ferricheck runners pause runner-7f3a")]
  Pause(TargetArgs),
  /// Offer a paused runner work again.
  #[command(after_help = "Examples:
  ferricheck runners resume runner-7f3a")]
  Resume(TargetArgs),
  /// Ask the runner to finish its jobs, take no more and exit, so its
  /// orchestrator can start a replacement.
  #[command(after_help = "Examples:
  ferricheck runners drain runner-7f3a --location office")]
  Drain(TargetArgs),
  /// Remove the runner: its next call is refused and it stops. A process
  /// holding a key that still works can register again, as a new runner.
  #[command(after_help = "Examples:
  ferricheck runners remove 0192a3b4-0000-7000-8000-000000000000")]
  Remove(TargetArgs),
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// Only this location's runners, by its ID (slug) or UUID.
  #[arg(long)]
  location: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct TargetArgs {
  /// The runner's id, or its name.
  runner: String,
  /// Look for the name at this location only, by its ID (slug) or UUID.
  #[arg(long)]
  location: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: RunnersArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    RunnersCommand::List(args) => list(args, out).await,
    RunnersCommand::Pause(args) => pause(args, true, out).await,
    RunnersCommand::Resume(args) => pause(args, false, out).await,
    RunnersCommand::Drain(args) => drain(args, out).await,
    RunnersCommand::Remove(args) => remove(args, out).await,
  }
}

/// Each runner with the slug of its location, from one location or every
/// private one.
async fn runners(remote: &Remote, location: Option<&str>) -> anyhow::Result<Vec<(String, Value)>> {
  let locations = match location {
    Some(wanted) => vec![find(remote, wanted).await?],
    None => remote
      .send(Method::GET, "locations", None)
      .await?
      .as_array()
      .into_iter()
      .flatten()
      .filter(|location| location["private"] == true)
      .cloned()
      .collect(),
  };
  let mut all = Vec::new();
  for location in &locations {
    let slug = location["slug"].as_str().unwrap_or_default().to_owned();
    let listed = remote
      .send(Method::GET, &format!("locations/{}/runners", id(location)?), None)
      .await?;
    all.extend(
      listed
        .as_array()
        .into_iter()
        .flatten()
        .map(|runner| (slug.clone(), runner.clone())),
    );
  }
  Ok(all)
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let all = runners(&args.remote, args.location.as_deref()).await?;
  let rows: Vec<Vec<String>> = all
    .iter()
    .map(|(slug, runner)| {
      vec![
        runner["name"].as_str().unwrap_or("-").to_owned(),
        slug.clone(),
        status(runner),
        runner["version"].as_str().unwrap_or("-").to_owned(),
        labels(&runner["capabilities"]["labels"]),
        runner["id"].as_str().unwrap_or_default().to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No runners.");
  } else {
    out.line(table(&["NAME", "LOCATION", "STATUS", "VERSION", "LABELS", "ID"], &rows));
  }
  Ok(Value::Array(all.into_iter().map(|(_, runner)| runner).collect()))
}

/// The runner's status, with `outdated` or `unsupported` after it.
fn status(runner: &Value) -> String {
  let status = runner["status"].as_str().unwrap_or("unknown").replace('_', " ");
  match runner["versionStatus"].as_str() {
    Some(behind @ ("outdated" | "unsupported")) => format!("{status}, {behind}"),
    _ => status,
  }
}

/// The runner `args` names: its id, or the one runner not removed with
/// that name.
async fn target(args: &TargetArgs) -> anyhow::Result<Value> {
  if uuid::Uuid::parse_str(&args.runner).is_ok() {
    return args
      .remote
      .send(Method::GET, &format!("runners/{}", args.runner), None)
      .await;
  }
  let all = runners(&args.remote, args.location.as_deref()).await?;
  let matching: Vec<Value> = all
    .into_iter()
    .map(|(_, runner)| runner)
    .filter(|runner| runner["name"] == args.runner.as_str() && runner["revokedAt"].is_null())
    .collect();
  match matching.len() {
    1 => Ok(matching.into_iter().next().unwrap_or_default()),
    0 => Err(Failure::new("not_found", format!("there is no runner named `{}`", args.runner)).into()),
    n => Err(
      Failure::new(
        "ambiguous",
        format!(
          "{n} runners are named `{}`; name one by its id, or pass --location",
          args.runner
        ),
      )
      .with_data(json!(matching))
      .into(),
    ),
  }
}

async fn pause(args: TargetArgs, paused: bool, out: Output) -> anyhow::Result<Value> {
  let runner = target(&args).await?;
  let updated = args
    .remote
    .send(
      Method::PATCH,
      &format!("runners/{}", id(&runner)?),
      Some(&json!({ "paused": paused })),
    )
    .await?;
  out.line(format!(
    "{} {}.",
    if paused { "Paused" } else { "Resumed" },
    updated["name"].as_str().unwrap_or_default()
  ));
  Ok(updated)
}

async fn drain(args: TargetArgs, out: Output) -> anyhow::Result<Value> {
  let runner = target(&args).await?;
  let drained = args
    .remote
    .send(Method::POST, &format!("runners/{}/drain", id(&runner)?), None)
    .await?;
  out.line(format!(
    "Draining {}: it finishes its jobs, takes no more and exits.",
    drained["name"].as_str().unwrap_or_default()
  ));
  Ok(drained)
}

async fn remove(args: TargetArgs, out: Output) -> anyhow::Result<Value> {
  let runner = target(&args).await?;
  let runner_id = id(&runner)?;
  args
    .remote
    .send(Method::DELETE, &format!("runners/{runner_id}"), None)
    .await?;
  let removed = args
    .remote
    .send(Method::GET, &format!("runners/{runner_id}"), None)
    .await?;
  out.line(format!("Removed {}.", removed["name"].as_str().unwrap_or_default()));
  Ok(removed)
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::status;

  #[test]
  fn a_status_says_when_the_version_is_behind() {
    assert_eq!(status(&json!({ "status": "online" })), "online");
    assert_eq!(status(&json!({ "status": "never_connected" })), "never connected");
    assert_eq!(
      status(&json!({ "status": "lost", "versionStatus": "outdated" })),
      "lost, outdated"
    );
    assert_eq!(
      status(&json!({ "status": "online", "versionStatus": "unsupported" })),
      "online, unsupported"
    );
  }
}
