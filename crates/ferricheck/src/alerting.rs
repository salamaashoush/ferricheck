//! `ferricheck routes`, `ferricheck maintenance`, `ferricheck incidents`,
//! `ferricheck channels` and `ferricheck deliveries`: a project's alert
//! routes and maintenance windows beside the organization's it inherits, the
//! incidents inbox across projects, the organization's channels and their
//! health, and the delivery log.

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
  ferricheck routes add --policy 'Primary on call' --severity critical --severity major
  ferricheck routes add --channel '#platform' --infrastructure")]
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
  /// Only incidents of this severity (critical, major, minor); repeat for
  /// more. Every severity unless given.
  #[arg(long = "severity", value_name = "SEVERITY")]
  severities: Vec<String>,
  /// Send the project's tunnel alerts instead of its incidents; a channel
  /// only.
  #[arg(long, conflicts_with_all = ["policy", "check", "tags"])]
  infrastructure: bool,
  /// Which incident events it sends: opened, acknowledged, resolved.
  #[arg(long, value_delimiter = ',', default_value = "opened,resolved")]
  events: Vec<String>,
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

#[derive(Debug, clap::Args)]
pub struct ChannelsArgs {
  #[command(subcommand)]
  command: ChannelsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ChannelsCommand {
  /// The organization's channels, their health and what uses each.
  #[command(after_help = "Examples:
  ferricheck channels list")]
  List(InOrg),
  /// Send a channel a test alert and say what it answered.
  #[command(after_help = "Examples:
  ferricheck channels test '#ops'")]
  Test(Named),
}

#[derive(Debug, clap::Args)]
struct InOrg {
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct Named {
  /// The channel, by name or id.
  channel: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
pub struct DeliveriesArgs {
  /// Only this project's, by slug; repeat for more.
  #[arg(long = "project", value_name = "SLUG")]
  projects: Vec<String>,
  /// Only those that failed or are being retried.
  #[arg(long)]
  failed: bool,
  /// Only this channel's, by name or id.
  #[arg(long)]
  channel: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
pub struct PoliciesArgs {
  #[command(subcommand)]
  command: PoliciesCommand,
}

#[derive(Debug, clap::Subcommand)]
enum PoliciesCommand {
  /// The organization's escalation policies, their steps and repeats.
  #[command(after_help = "Examples:
  ferricheck policies list")]
  List(InOrg),
}

#[derive(Debug, clap::Args)]
pub struct OnCallArgs {
  #[command(subcommand)]
  command: OnCallCommand,
}

#[derive(Debug, clap::Subcommand)]
enum OnCallCommand {
  /// Who is on call in each schedule now, until when, and who is next.
  #[command(after_help = "Examples:
  ferricheck oncall list")]
  List(InOrg),
  /// Put someone in a schedule's rotations on call for a while, over every
  /// layer: to take cover for a shift.
  #[command(after_help = "Examples:
  ferricheck oncall override --schedule 'Payments primary' --member 'Ana Example' \\
    --from 2026-11-07T18:00:00Z --to 2026-11-08T09:00:00Z")]
  Override(OverrideArgs),
}

#[derive(Debug, clap::Args)]
struct OverrideArgs {
  /// The schedule, by name or id.
  #[arg(long)]
  schedule: String,
  /// Someone in its rotations, by name.
  #[arg(long)]
  member: String,
  /// RFC 3339.
  #[arg(long)]
  from: String,
  /// RFC 3339.
  #[arg(long)]
  to: String,
  #[command(flatten)]
  remote: Remote,
}

pub async fn policies(args: PoliciesArgs, out: Output) -> anyhow::Result<Value> {
  let PoliciesCommand::List(args) = args.command;
  let policies = args.remote.send(Method::GET, "escalation-policies", None).await?;
  let rows: Vec<Vec<String>> = policies
    .as_array()
    .into_iter()
    .flatten()
    .map(|policy| {
      vec![
        text(&policy["name"]),
        policy["steps"].as_array().map_or(0, Vec::len).to_string(),
        policy["repeat"].as_i64().unwrap_or(0).to_string(),
        policy["ackTimeoutMinutes"]
          .as_i64()
          .map_or_else(|| "-".to_owned(), |m| format!("{m} min")),
        policy["routes"].as_i64().unwrap_or(0).to_string(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No escalation policies yet. Add one in Alerts, Escalation policies.");
  } else {
    out.line(table(
      &["NAME", "STEPS", "REPEATS", "PAGES AGAIN AFTER ACK", "ROUTES"],
      &rows,
    ));
  }
  Ok(policies)
}

pub async fn oncall(args: OnCallArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    OnCallCommand::List(args) => {
      let schedules = args.remote.send(Method::GET, "schedules", None).await?;
      let rows: Vec<Vec<String>> = schedules
        .as_array()
        .into_iter()
        .flatten()
        .map(|schedule| {
          let now = &schedule["onCall"];
          let next = &schedule["next"];
          vec![
            text(&schedule["name"]),
            now["name"].as_str().unwrap_or("nobody").to_owned(),
            text(&now["until"]),
            next["name"].as_str().unwrap_or("-").to_owned(),
            if schedule["gap"].as_bool() == Some(true) {
              "gap this week"
            } else {
              ""
            }
            .to_owned(),
          ]
        })
        .collect();
      if rows.is_empty() {
        out.line("No on-call schedules yet. Add one in Alerts, On call.");
      } else {
        out.line(table(&["SCHEDULE", "ON CALL", "UNTIL", "NEXT", ""], &rows));
      }
      Ok(schedules)
    },
    OnCallCommand::Override(args) => {
      let schedules = args.remote.send(Method::GET, "schedules", None).await?;
      let schedule = find(&schedules, &args.schedule, "schedule")?;
      let schedule = schedule.as_str().unwrap_or_default().to_owned();
      let detail = args
        .remote
        .send(Method::GET, &format!("schedules/{schedule}"), None)
        .await?;
      let wanted = args.member.trim().to_lowercase();
      let user = detail["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|layer| layer["members"].as_array().into_iter().flatten())
        .find(|m| m["name"].as_str().is_some_and(|name| name.to_lowercase() == wanted))
        .map(|m| m["userId"].clone())
        .ok_or_else(|| {
          Failure::new(
            "not_found",
            format!("nobody named `{}` is in its rotations", args.member),
          )
        })?;
      let saved = args
        .remote
        .send(
          Method::POST,
          &format!("schedules/{schedule}/overrides"),
          Some(&json!({ "userId": user, "startsAt": args.from, "endsAt": args.to })),
        )
        .await?;
      out.line(format!(
        "{} is on call in {} from {} to {}.",
        args.member, args.schedule, args.from, args.to
      ));
      Ok(saved)
    },
  }
}

pub async fn channels(args: ChannelsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    ChannelsCommand::List(args) => list_channels(args, out).await,
    ChannelsCommand::Test(args) => test_channel(args, out).await,
  }
}

async fn list_channels(args: InOrg, out: Output) -> anyhow::Result<Value> {
  let channels = args.remote.send(Method::GET, "channels", None).await?;
  let rows: Vec<Vec<String>> = channels
    .as_array()
    .into_iter()
    .flatten()
    .map(|channel| {
      let used = &channel["usedBy"];
      vec![
        text(&channel["health"]["status"]),
        text(&channel["name"]),
        text(&channel["kind"]),
        text(&channel["summary"]),
        format!(
          "{} routes, {} policies",
          used["routes"].as_i64().unwrap_or(0),
          used["policies"].as_i64().unwrap_or(0)
        ),
        channel["lastDelivery"]["at"].as_str().unwrap_or("-").to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No channels yet. Add one in Alerts, Channels.");
  } else {
    out.line(table(
      &["HEALTH", "NAME", "KIND", "SENDS TO", "USED BY", "LAST DELIVERY"],
      &rows,
    ));
  }
  Ok(channels)
}

async fn test_channel(args: Named, out: Output) -> anyhow::Result<Value> {
  let channels = args.remote.send(Method::GET, "channels", None).await?;
  let id = find(&channels, &args.channel, "channel")?;
  let id = id.as_str().unwrap_or_default();
  args
    .remote
    .send(Method::POST, &format!("channels/{id}/test"), None)
    .await?;
  out.line(format!("{} took the test alert.", args.channel));
  Ok(json!({ "channelId": id, "delivered": true }))
}

pub async fn deliveries(args: DeliveriesArgs, out: Output) -> anyhow::Result<Value> {
  let encode = |value: &str| url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
  let mut query: Vec<String> = args
    .projects
    .iter()
    .map(|project| format!("project={}", encode(project)))
    .collect();
  if args.failed {
    query.push("status=failed".to_owned());
    query.push("status=retrying".to_owned());
  }
  if let Some(channel) = &args.channel {
    let channels = args.remote.send(Method::GET, "channels", None).await?;
    let id = find(&channels, channel, "channel")?;
    query.push(format!("channel={}", id.as_str().unwrap_or_default()));
  }
  let path = if query.is_empty() {
    "deliveries".to_owned()
  } else {
    format!("deliveries?{}", query.join("&"))
  };
  let page = args.remote.send(Method::GET, &path, None).await?;
  let items = page["items"]
    .as_array()
    .context("the control plane answered without deliveries")?;
  let rows: Vec<Vec<String>> = items
    .iter()
    .map(|delivery| {
      let answer = delivery["lastError"]
        .as_str()
        .or_else(|| delivery["responseExcerpt"].as_str())
        .unwrap_or("-");
      vec![
        text(&delivery["status"]),
        text(&delivery["destination"]),
        text(&delivery["event"]),
        delivery["incidentTitle"].as_str().unwrap_or("-").to_owned(),
        answer.chars().take(60).collect(),
        text(&delivery["createdAt"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("Nothing delivered matches.");
  } else {
    out.line(table(&["STATUS", "TO", "EVENT", "INCIDENT", "ANSWER", "AT"], &rows));
  }
  Ok(page)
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

async fn list_routes(args: InProject, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let routes = args
    .remote
    .send(Method::GET, &projects::path(&project, "alert-routes"), None)
    .await?;
  let rows: Vec<Vec<String>> = routes
    .as_array()
    .into_iter()
    .flatten()
    .map(|route| {
      let target = if route["policyId"].is_null() {
        text(&route["targetName"])
      } else {
        format!("policy {}", text(&route["targetName"]))
      };
      let owner = if route["fallback"].as_bool() == Some(true) {
        "fallback".to_owned()
      } else {
        owner(route)
      };
      vec![
        text(&route["id"]),
        target,
        text(&route["covers"]),
        tags(&route["events"]).join(", "),
        owner,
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
    "severities": (!args.severities.is_empty()).then_some(&args.severities),
    "subject": if args.infrastructure { "infrastructure" } else { "incidents" },
    "events": args.events,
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
