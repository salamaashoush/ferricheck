//! `ferricheck routes`, `ferricheck maintenance` and `ferricheck incidents`:
//! a project's alert routes and maintenance windows beside the
//! organization's it inherits, and the incidents inbox across projects.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{self, ProjectArg};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct RoutesArgs {
  #[command(subcommand)]
  command: RoutesCommand,
}

#[derive(Debug, clap::Subcommand)]
enum RoutesCommand {
  /// The project's alert routes, then the organization's, which cover every
  /// project and change only in the organization's Alerts.
  #[command(after_help = "Examples:
  ferricheck routes list --project storefront")]
  List(InProject),
  /// Send the project's incidents to a channel, or start an escalation
  /// policy: for every check, the checks with some tags, or one check.
  #[command(after_help = "Examples:
  ferricheck routes add --channel '#storefront' --tag checkout
  ferricheck routes add --policy 'Primary on call' --remind 30")]
  Add(AddRoute),
  /// Remove one of the project's routes, by id.
  #[command(after_help = "Examples:
  ferricheck routes remove 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Remove(Remove),
}

#[derive(Debug, clap::Args)]
struct InProject {
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct AddRoute {
  /// A channel, by name or id.
  #[arg(long, conflicts_with = "policy", required_unless_present = "policy")]
  channel: Option<String>,
  /// An escalation policy, by name or id.
  #[arg(long)]
  policy: Option<String>,
  /// Only checks carrying this tag; repeat for more.
  #[arg(long = "tag", value_name = "TAG", conflicts_with = "check")]
  tags: Vec<String>,
  /// Only this check, by id.
  #[arg(long)]
  check: Option<String>,
  /// Which incident events it sends: opened, acknowledged, resolved.
  #[arg(long, value_delimiter = ',', default_value = "opened,resolved")]
  events: Vec<String>,
  /// Repeat the alert this many minutes apart while nobody acknowledges.
  #[arg(long, value_name = "MINUTES")]
  remind: Option<u32>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct Remove {
  id: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
pub struct MaintenanceArgs {
  #[command(subcommand)]
  command: MaintenanceCommand,
}

#[derive(Debug, clap::Subcommand)]
enum MaintenanceCommand {
  /// The project's maintenance windows, then the organization's, which
  /// silence every project.
  #[command(after_help = "Examples:
  ferricheck maintenance list --project storefront")]
  List(InProject),
  /// Schedule a window in the project: checks keep running, nobody is
  /// alerted.
  #[command(after_help = "Examples:
  ferricheck maintenance add 'Database upgrade' --starts 2026-11-03T22:00:00Z --ends 2026-11-03T23:00:00Z
  ferricheck maintenance add 'Nightly deploy' --starts 2026-11-01T02:00:00+01:00 --ends 2026-11-01T02:30:00+01:00 \\
    --recurrence daily --timezone Europe/Berlin --tag checkout")]
  Add(AddWindow),
  /// Remove one of the project's windows, by id.
  #[command(after_help = "Examples:
  ferricheck maintenance remove 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Remove(Remove),
}

#[derive(Debug, clap::Args)]
struct AddWindow {
  name: String,
  /// The first occurrence's start, RFC 3339.
  #[arg(long, value_name = "TIME")]
  starts: String,
  #[arg(long, value_name = "TIME")]
  ends: String,
  /// Only checks carrying this tag; repeat for more.
  #[arg(long = "tag", value_name = "TAG")]
  tags: Vec<String>,
  /// Only this check, by id; repeat for more.
  #[arg(long = "check", value_name = "ID")]
  checks: Vec<String>,
  /// `none`, `daily` or `weekly`.
  #[arg(long, default_value = "none")]
  recurrence: String,
  /// The IANA time zone a repeating window keeps its time in.
  #[arg(long)]
  timezone: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
pub struct IncidentsArgs {
  #[command(subcommand)]
  command: IncidentsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IncidentsCommand {
  /// The incidents inbox: every project's the credentials reach, or the
  /// projects named, newest first.
  #[command(after_help = "Examples:
  ferricheck incidents list
  ferricheck incidents list --project storefront --project payments --status resolved")]
  List(InboxArgs),
}

#[derive(Debug, clap::Args)]
struct InboxArgs {
  /// Only this project's incidents, by slug; repeat for more.
  #[arg(long = "project", value_name = "SLUG")]
  projects: Vec<String>,
  /// `open`, `resolved` or `all`.
  #[arg(long, default_value = "open")]
  status: String,
  #[command(flatten)]
  remote: Remote,
}

pub async fn routes(args: RoutesArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    RoutesCommand::List(args) => list_routes(args, out).await,
    RoutesCommand::Add(args) => add_route(args, out).await,
    RoutesCommand::Remove(args) => remove(args, "alert-routes", "route", out).await,
  }
}

pub async fn maintenance(args: MaintenanceArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    MaintenanceCommand::List(args) => list_windows(args, out).await,
    MaintenanceCommand::Add(args) => add_window(args, out).await,
    MaintenanceCommand::Remove(args) => remove(args, "maintenance", "window", out).await,
  }
}

pub async fn incidents(args: IncidentsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    IncidentsCommand::List(args) => inbox(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

/// Who a row belongs to: the project, managed by its deploy file when it
/// has a key, or the organization.
fn owner(item: &Value) -> String {
  match (item["projectId"].is_null(), item["key"].as_str()) {
    (true, _) => "organization".to_owned(),
    (false, Some(key)) => format!("deploy ({key})"),
    (false, None) => "project".to_owned(),
  }
}

fn tags(value: &Value) -> Vec<&str> {
  value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect()
}

/// The organization's channels and escalation policies.
async fn targets(remote: &Remote) -> anyhow::Result<(Value, Value)> {
  Ok((
    remote.send(Method::GET, "channels", None).await?,
    remote.send(Method::GET, "escalation-policies", None).await?,
  ))
}

fn named<'a>(list: &'a Value, id: &Value) -> Option<&'a str> {
  list
    .as_array()?
    .iter()
    .find(|item| item["id"] == *id)
    .and_then(|item| item["name"].as_str())
}

async fn list_routes(args: InProject, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let routes = args
    .remote
    .send(Method::GET, &projects::path(&project, "alert-routes"), None)
    .await?;
  let (channels, policies) = targets(&args.remote).await?;
  let rows: Vec<Vec<String>> = routes
    .as_array()
    .into_iter()
    .flatten()
    .map(|route| {
      let target = named(&channels, &route["channelId"]).map_or_else(
        || format!("policy {}", named(&policies, &route["policyId"]).unwrap_or("?")),
        str::to_owned,
      );
      let covers = if !route["checkId"].is_null() {
        format!("check {}", text(&route["checkId"]))
      } else if tags(&route["tags"]).is_empty() {
        "every check".to_owned()
      } else {
        format!("tagged {}", tags(&route["tags"]).join(", "))
      };
      vec![
        text(&route["id"]),
        target,
        covers,
        tags(&route["events"]).join(", "),
        owner(route),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No routes cover {project}."));
  } else {
    out.line(table(&["ID", "SENDS TO", "FOR", "WHEN", "OWNER"], &rows));
  }
  Ok(routes)
}

fn find(list: &Value, wanted: &str, kind: &str) -> anyhow::Result<Value> {
  let found: Vec<&Value> = list
    .as_array()
    .into_iter()
    .flatten()
    .filter(|item| item["id"] == wanted || item["name"] == wanted)
    .collect();
  match found.as_slice() {
    [one] => Ok(one["id"].clone()),
    [] => Err(Failure::new("not_found", format!("there is no {kind} `{wanted}`")).into()),
    _ => Err(
      Failure::new(
        "invalid",
        format!("more than one {kind} is named `{wanted}`; give its id"),
      )
      .into(),
    ),
  }
}

async fn add_route(args: AddRoute, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let (channels, policies) = targets(&args.remote).await?;
  let channel = args
    .channel
    .as_deref()
    .map(|name| find(&channels, name, "channel"))
    .transpose()?;
  let policy = args
    .policy
    .as_deref()
    .map(|name| find(&policies, name, "escalation policy"))
    .transpose()?;
  let body = json!({
    "channelId": channel,
    "policyId": policy,
    "checkId": args.check,
    "tags": args.tags,
    "events": args.events,
    "remindMinutes": args.remind,
  });
  let route = args
    .remote
    .send(Method::POST, &projects::path(&project, "alert-routes"), Some(&body))
    .await?;
  out.line(format!("Added route {} to {project}.", text(&route["id"])));
  Ok(route)
}

async fn list_windows(args: InProject, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let windows = args
    .remote
    .send(Method::GET, &projects::path(&project, "maintenance"), None)
    .await?;
  let rows: Vec<Vec<String>> = windows
    .as_array()
    .into_iter()
    .flatten()
    .map(|window| {
      vec![
        text(&window["id"]),
        text(&window["name"]),
        if window["active"] == true {
          "active"
        } else {
          "scheduled"
        }
        .to_owned(),
        text(&window["startsAt"]),
        text(&window["recurrence"]),
        owner(window),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No maintenance windows cover {project}."));
  } else {
    out.line(table(&["ID", "NAME", "STATUS", "STARTS", "REPEATS", "OWNER"], &rows));
  }
  Ok(windows)
}

async fn add_window(args: AddWindow, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let body = json!({
    "name": args.name,
    "startsAt": args.starts,
    "endsAt": args.ends,
    "tags": args.tags,
    "checkIds": args.checks,
    "recurrence": args.recurrence,
    "timezone": args.timezone,
  });
  let window = args
    .remote
    .send(Method::POST, &projects::path(&project, "maintenance"), Some(&body))
    .await?;
  out.line(format!("Scheduled {} in {project}.", text(&window["name"])));
  Ok(window)
}

async fn remove(args: Remove, collection: &str, kind: &str, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  args
    .remote
    .send(
      Method::DELETE,
      &projects::path(&project, &format!("{collection}/{}", args.id)),
      None,
    )
    .await?;
  out.line(format!("Removed {kind} {} from {project}.", args.id));
  Ok(json!({ "deleted": args.id }))
}

async fn inbox(args: InboxArgs, out: Output) -> anyhow::Result<Value> {
  let mut query: Vec<String> = args
    .projects
    .iter()
    .map(|project| {
      format!(
        "project={}",
        url::form_urlencoded::byte_serialize(project.as_bytes()).collect::<String>()
      )
    })
    .collect();
  match args.status.as_str() {
    "all" => {},
    "open" | "resolved" => query.push(format!("status={}", args.status)),
    other => {
      return Err(Failure::new("invalid", format!("--status is open, resolved or all, not {other}")).into());
    },
  }
  let path = if query.is_empty() {
    "incidents".to_owned()
  } else {
    format!("incidents?{}", query.join("&"))
  };
  let page = args.remote.send(Method::GET, &path, None).await?;
  let items = page["items"]
    .as_array()
    .context("the control plane answered without incidents")?;
  let rows: Vec<Vec<String>> = items
    .iter()
    .map(|incident| {
      vec![
        text(&incident["projectSlug"]),
        text(&incident["status"]),
        text(&incident["severity"]),
        incident["checkName"]
          .as_str()
          .map_or_else(|| text(&incident["title"]), str::to_owned),
        text(&incident["openedAt"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No incidents.");
  } else {
    out.line(table(&["PROJECT", "STATUS", "SEVERITY", "INCIDENT", "OPENED"], &rows));
  }
  Ok(page)
}
