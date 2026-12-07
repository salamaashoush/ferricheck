//! `ferricheck change-events`: list, record, and delete deployment,
//! configuration, feature-flag, and incident markers for a project.
//! Uses `/api/v1/orgs/{org}/projects/{project}/change-events`.

use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct ChangeEventsArgs {
  #[command(subcommand)]
  command: ChangeEventsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ChangeEventsCommand {
  /// List recent change events for a project.
  #[command(after_help = "Examples:
  ferricheck change-events list --project storefront
  ferricheck change-events list --kind deploy --environment production --limit 20")]
  List(ListArgs),
  /// Record a deployment, config change, feature-flag toggle, or incident marker.
  #[command(after_help = "Examples:
  ferricheck change-events record --kind deploy --title 'Release v2.4.0' --version v2.4.0 --environment production --project storefront
  ferricheck change-events record --kind feature-flag --title 'Enable new checkout' --summary 'Rolled out to 100%' --link https://github.com/acme/web/pull/42")]
  Record(RecordArgs),
  /// Delete a change event by id.
  #[command(after_help = "Examples:
  ferricheck change-events delete 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Delete(DeleteArgs),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ChangeEventKindArg {
  /// A software or infrastructure deployment.
  #[default]
  Deploy,
  /// A configuration change.
  Config,
  /// A feature-flag toggle or rollout change.
  #[value(name = "feature_flag", alias = "feature-flag")]
  FeatureFlag,
  /// An incident marker.
  Incident,
  /// Any other notable change.
  Other,
}

impl ChangeEventKindArg {
  const fn as_api_str(self) -> &'static str {
    match self {
      Self::Deploy => "deploy",
      Self::Config => "config",
      Self::FeatureFlag => "feature_flag",
      Self::Incident => "incident",
      Self::Other => "other",
    }
  }
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// Include events occurring at or after this RFC 3339 timestamp.
  #[arg(long, value_name = "TIMESTAMP")]
  since: Option<String>,
  /// Include events occurring at or before this RFC 3339 timestamp.
  #[arg(long, value_name = "TIMESTAMP")]
  until: Option<String>,
  /// Filter by change-event kind.
  #[arg(long, value_enum)]
  kind: Option<ChangeEventKindArg>,
  /// Filter by environment name.
  #[arg(long, value_name = "ENV")]
  environment: Option<String>,
  /// Maximum number of events to return (1 to 200).
  #[arg(long, value_name = "COUNT")]
  limit: Option<u32>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RecordArgs {
  /// Category of change event.
  #[arg(long, value_enum, default_value_t = ChangeEventKindArg::Deploy)]
  kind: ChangeEventKindArg,
  /// Short headline describing the change.
  #[arg(long, value_name = "TITLE")]
  title: String,
  /// Release tag or version string (e.g. `v2.4.0`).
  #[arg(long, value_name = "VERSION")]
  version: Option<String>,
  /// Target environment name (e.g. `production`, `staging`).
  #[arg(long, value_name = "ENV")]
  environment: Option<String>,
  /// Short summary stored in the event's metadata.
  #[arg(long, value_name = "TEXT")]
  summary: Option<String>,
  /// Git commit SHA associated with the change.
  #[arg(long = "commit", alias = "commit-sha", value_name = "SHA")]
  commit_sha: Option<String>,
  /// Link to the release, PR, workflow run, or ticket (`http` or `https`).
  #[arg(long = "link", alias = "event-url", value_name = "URL")]
  event_url: Option<String>,
  /// Origin system recording the event (defaults to `cli`).
  #[arg(long, value_name = "SOURCE")]
  source: Option<String>,
  /// When the change occurred in RFC 3339 format (defaults to now).
  #[arg(long, value_name = "TIMESTAMP")]
  occurred_at: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct DeleteArgs {
  /// The change event's UUID.
  id: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: ChangeEventsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    ChangeEventsCommand::List(args) => list(args, out).await,
    ChangeEventsCommand::Record(args) => record(args, out).await,
    ChangeEventsCommand::Delete(args) => delete(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn encode(value: &str) -> String {
  url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn list_query(args: &ListArgs) -> Vec<String> {
  let mut query = Vec::new();
  if let Some(since) = &args.since {
    query.push(format!("since={}", encode(since)));
  }
  if let Some(until) = &args.until {
    query.push(format!("until={}", encode(until)));
  }
  if let Some(kind) = args.kind {
    query.push(format!("kind={}", kind.as_api_str()));
  }
  if let Some(environment) = &args.environment {
    query.push(format!("environment={}", encode(environment)));
  }
  if let Some(limit) = args.limit {
    query.push(format!("limit={limit}"));
  }
  query
}

fn build_record_body(args: &RecordArgs) -> Value {
  let mut body = Map::new();
  body.insert("kind".to_owned(), json!(args.kind.as_api_str()));
  body.insert("title".to_owned(), json!(args.title));
  if let Some(version) = &args.version {
    body.insert("version".to_owned(), json!(version));
  }
  if let Some(environment) = &args.environment {
    body.insert("environment".to_owned(), json!(environment));
  }
  if let Some(commit_sha) = &args.commit_sha {
    body.insert("commitSha".to_owned(), json!(commit_sha));
  }
  if let Some(url) = &args.event_url {
    body.insert("url".to_owned(), json!(url));
  }
  let source = args
    .source
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .unwrap_or("cli");
  body.insert("source".to_owned(), json!(source));
  if let Some(summary) = args.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    body.insert("metadata".to_owned(), json!({ "summary": summary }));
  }
  if let Some(occurred_at) = &args.occurred_at {
    body.insert("occurredAt".to_owned(), json!(occurred_at));
  }
  Value::Object(body)
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let query = list_query(&args);
  let rest = if query.is_empty() {
    "change-events".to_owned()
  } else {
    format!("change-events?{}", query.join("&"))
  };
  let page = args.remote.send(Method::GET, &path(&project, &rest), None).await?;
  let items = page["items"].as_array().cloned().unwrap_or_default();
  let rows: Vec<Vec<String>> = items
    .iter()
    .map(|event| {
      vec![
        text(&event["id"]),
        text(&event["occurredAt"]),
        text(&event["kind"]),
        text(&event["environment"]),
        text(&event["version"]),
        text(&event["title"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No matching change events in {project}."));
  } else {
    out.line(table(&["ID", "OCCURRED", "KIND", "ENV", "VERSION", "TITLE"], &rows));
  }
  Ok(Value::Array(items))
}

async fn record(args: RecordArgs, out: Output) -> anyhow::Result<Value> {
  if args.title.trim().is_empty() {
    return Err(Failure::new("invalid", "--title must not be empty").into());
  }
  let project = args.project.resolve(&args.remote).await?;
  let body = build_record_body(&args);
  let event = args
    .remote
    .send(Method::POST, &path(&project, "change-events"), Some(&body))
    .await?;
  out.line(format!(
    "Recorded {} event {} ({}).",
    text(&event["kind"]),
    text(&event["title"]),
    text(&event["id"]),
  ));
  Ok(event)
}

async fn delete(args: DeleteArgs, out: Output) -> anyhow::Result<Value> {
  let id = args
    .id
    .trim()
    .parse::<uuid::Uuid>()
    .map_err(|_| Failure::new("invalid", format!("`{}` is not a valid change event UUID", args.id)))?;
  let project = args.project.resolve(&args.remote).await?;
  args
    .remote
    .send(Method::DELETE, &path(&project, &format!("change-events/{id}")), None)
    .await?;
  out.line(format!("Deleted change event {id}."));
  Ok(json!({ "deleted": id }))
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;

  #[test]
  fn parses_change_events_subcommands_and_builds_record_body() {
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "change-events",
      "record",
      "--kind",
      "deploy",
      "--title",
      "Release v1.2.3",
      "--version",
      "v1.2.3",
      "--environment",
      "production",
      "--summary",
      "Shipped checkout latency fix",
      "--commit",
      "abcdef1",
      "--link",
      "https://github.com/acme/web/releases/tag/v1.2.3",
      "--project",
      "web",
    ])
    .unwrap();
    let crate::Command::ChangeEvents(ChangeEventsArgs {
      command: ChangeEventsCommand::Record(args),
    }) = cli.command
    else {
      panic!("expected change-events record");
    };
    let body = build_record_body(&args);
    assert_eq!(body["kind"], "deploy");
    assert_eq!(body["title"], "Release v1.2.3");
    assert_eq!(body["version"], "v1.2.3");
    assert_eq!(body["environment"], "production");
    assert_eq!(body["commitSha"], "abcdef1");
    assert_eq!(body["source"], "cli");
    assert_eq!(body["url"], "https://github.com/acme/web/releases/tag/v1.2.3");
    assert_eq!(body["metadata"]["summary"], "Shipped checkout latency fix");

    let list_cli = crate::Cli::try_parse_from([
      "ferricheck",
      "change-events",
      "list",
      "--kind",
      "feature-flag",
      "--environment",
      "staging",
      "--limit",
      "25",
      "--project",
      "web",
    ])
    .unwrap();
    let crate::Command::ChangeEvents(ChangeEventsArgs {
      command: ChangeEventsCommand::List(list),
    }) = list_cli.command
    else {
      panic!("expected change-events list");
    };
    assert_eq!(
      list_query(&list),
      ["kind=feature_flag", "environment=staging", "limit=25"]
    );

    assert!(
      crate::Cli::try_parse_from([
        "ferricheck",
        "change-events",
        "delete",
        "0192a3b4-0000-7000-8000-000000000000",
        "--project",
        "web",
      ])
      .is_ok()
    );
  }
}
