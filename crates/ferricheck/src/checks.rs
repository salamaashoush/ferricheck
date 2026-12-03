//! `ferricheck checks`: list, inspect, pause, resume, delete and trigger a
//! project's checks. Uses the same `/api/v1/orgs/{org}/projects/{project}/checks`
//! routes as the web app.

use anyhow::Context as _;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct ChecksArgs {
  #[command(subcommand)]
  command: ChecksCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ChecksCommand {
  /// List the project's checks, worst status first.
  #[command(after_help = "Examples:
  ferricheck checks list --project storefront
  ferricheck checks list --kind http --tag smoke
  ferricheck checks list --paused --output json")]
  List(ListArgs),
  /// Show one check, by id, name or deploy key.
  #[command(after_help = "Examples:
  ferricheck checks get 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Get(OneCheck),
  /// Pause a check so it stops running on schedule until resumed.
  #[command(after_help = "Examples:
  ferricheck checks pause 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Pause(OneCheck),
  /// Resume a paused check.
  #[command(after_help = "Examples:
  ferricheck checks resume 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Resume(OneCheck),
  /// Delete a check and its run history.
  #[command(after_help = "Examples:
  ferricheck checks delete 0192a3b4-0000-7000-8000-000000000000 --project storefront")]
  Delete(OneCheck),
  /// Dispatch an immediate run of a check from its locations (or `--location`).
  #[command(after_help = "Examples:
  ferricheck checks trigger 0192a3b4-0000-7000-8000-000000000000 --project storefront
  ferricheck checks trigger 0192a3b4-0000-7000-8000-000000000000 --location eu-west")]
  Trigger(TriggerArgs),
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// Only checks of this kind (`http`, `tcp`, `browser`, `performance`,
  /// `heartbeat`, `dns`, `ssl`, `multistep`, `accessibility`); repeatable.
  #[arg(long = "kind", value_name = "KIND")]
  kinds: Vec<String>,
  /// Only paused checks.
  #[arg(long)]
  paused: bool,
  /// Only checks with this status (`passing`, `degraded`, `failing`, `pending`, `paused`).
  #[arg(long, value_name = "STATUS", conflicts_with = "paused")]
  status: Option<String>,
  /// Only checks carrying any of these tags; repeatable.
  #[arg(long = "tag", value_name = "TAG")]
  tags: Vec<String>,
  /// Filter by name or tag substring.
  #[arg(long, value_name = "TEXT")]
  search: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneCheck {
  /// The check's id, name or deploy key.
  id: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct TriggerArgs {
  /// The check's id, name or deploy key.
  id: String,
  /// Run only at this location, by slug or id; repeatable. Defaults to all
  /// of the check's locations.
  #[arg(long = "location", value_name = "LOCATION")]
  locations: Vec<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: ChecksArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    ChecksCommand::List(args) => list(args, out).await,
    ChecksCommand::Get(args) => get(args, out).await,
    ChecksCommand::Pause(args) => set_enabled(args, false, out).await,
    ChecksCommand::Resume(args) => set_enabled(args, true, out).await,
    ChecksCommand::Delete(args) => delete(args, out).await,
    ChecksCommand::Trigger(args) => trigger(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn encode(value: &str) -> String {
  url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn list_query(args: &ListArgs) -> Vec<String> {
  let mut query: Vec<String> = Vec::new();
  for kind in &args.kinds {
    query.push(format!("kind={}", encode(kind)));
  }
  if args.paused {
    query.push("status=paused".to_owned());
  } else if let Some(status) = &args.status {
    query.push(format!("status={}", encode(status)));
  }
  for tag in &args.tags {
    query.push(format!("tag={}", encode(tag)));
  }
  if let Some(search) = &args.search {
    query.push(format!("q={}", encode(search)));
  }
  query
}

/// Paginates `GET projects/{project}/checks` using `cursor` (unlike `Remote::every`,
/// which paginates with `before`).
async fn fetch_all_checks(remote: &Remote, project: &str, base_query: &[String]) -> anyhow::Result<Vec<Value>> {
  let mut items = Vec::new();
  let mut cursor: Option<String> = None;
  loop {
    let mut query = base_query.to_vec();
    query.push("limit=200".to_owned());
    if let Some(token) = &cursor {
      query.push(format!("cursor={}", encode(token)));
    }
    let endpoint = path(project, &format!("checks?{}", query.join("&")));
    let mut page = remote.send(Method::GET, &endpoint, None).await?;
    if let Some(Value::Array(batch)) = page.get_mut("items").map(Value::take) {
      items.extend(batch);
    }
    match page["nextCursor"].as_str() {
      Some(next) if !next.is_empty() => cursor = Some(next.to_owned()),
      _ => return Ok(items),
    }
  }
}

/// Resolves a check argument (UUID, exact name or deploy key) to its UUID.
pub async fn resolve_id(remote: &Remote, project: &str, wanted: &str) -> anyhow::Result<uuid::Uuid> {
  let wanted = wanted.trim();
  if let Ok(id) = wanted.parse::<uuid::Uuid>() {
    return Ok(id);
  }
  let checks = fetch_all_checks(remote, project, &[]).await?;
  let matches: Vec<&Value> = checks
    .iter()
    .filter(|check| check["name"] == wanted || check["deployKey"] == wanted)
    .collect();
  match matches.as_slice() {
    [check] => check["id"]
      .as_str()
      .and_then(|s| s.parse::<uuid::Uuid>().ok())
      .context("the control plane answered without a valid check id"),
    [] => Err(Failure::new("not_found", format!("{project} has no check `{wanted}`")).into()),
    _ => Err(
      Failure::new(
        "ambiguous",
        format!("{} checks match `{wanted}`; pass the check's id", matches.len()),
      )
      .with_data(json!(matches))
      .into(),
    ),
  }
}

fn format_interval(seconds: i64) -> String {
  if seconds <= 0 {
    return "-".to_owned();
  }
  if seconds % 3600 == 0 {
    format!("{}h", seconds / 3600)
  } else if seconds % 60 == 0 {
    format!("{}m", seconds / 60)
  } else {
    format!("{seconds}s")
  }
}

fn format_uptime(value: &Value) -> String {
  value
    .as_f64()
    .map_or_else(|| "-".to_owned(), |pct| format!("{pct:.2}%"))
}

fn format_tags(value: &Value) -> String {
  let tags: Vec<&str> = value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  if tags.is_empty() {
    "-".to_owned()
  } else {
    tags.join(",")
  }
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let query = list_query(&args);
  let checks = fetch_all_checks(&args.remote, &project, &query).await?;
  let rows: Vec<Vec<String>> = checks
    .iter()
    .map(|check| {
      vec![
        text(&check["id"]),
        text(&check["name"]),
        text(&check["kind"]),
        text(&check["status"]),
        format_interval(check["intervalSeconds"].as_i64().unwrap_or(0)),
        format_tags(&check["tags"]),
        format_uptime(&check["uptime24h"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line(format!("No matching checks in {project}."));
  } else {
    out.line(table(
      &["ID", "NAME", "KIND", "STATUS", "INTERVAL", "TAGS", "UPTIME 24H"],
      &rows,
    ));
  }
  Ok(Value::Array(checks))
}

async fn get(args: OneCheck, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  let check = args
    .remote
    .send(Method::GET, &path(&project, &format!("checks/{id}")), None)
    .await?;
  describe(&check, out);
  Ok(check)
}

fn describe(check: &Value, out: Output) {
  out.line(format!("{} ({})", text(&check["name"]), text(&check["id"])));
  out.line(format!(
    "Kind: {}  Status: {}  Enabled: {}",
    text(&check["kind"]),
    text(&check["status"]),
    check["enabled"].as_bool().unwrap_or(false),
  ));
  out.line(format!(
    "Interval: {}  Timeout: {} ms  Retries: {}  Locations: {}",
    format_interval(check["intervalSeconds"].as_i64().unwrap_or(0)),
    check["timeoutMs"].as_i64().unwrap_or(0),
    check["retries"].as_i64().unwrap_or(0),
    check["locations"].as_array().map_or(0, Vec::len),
  ));
  let tags = format_tags(&check["tags"]);
  if tags != "-" {
    out.line(format!("Tags: {tags}"));
  }
  if let Some(url) = check["config"]["url"].as_str() {
    out.line(format!("Target: {url}"));
  } else if let Some(host) = check["config"]["host"].as_str() {
    let port = check["config"]["port"].as_u64().map_or_default(|p| format!(":{p}"));
    out.line(format!("Target: {host}{port}"));
  } else if let Some(name) = check["config"]["name"].as_str() {
    out.line(format!("Target: {name}"));
  }
  if check["uptime24h"].is_number() || check["flakeRate7d"].is_number() {
    out.line(format!(
      "Uptime (24h): {}  Flake rate (7d): {}",
      format_uptime(&check["uptime24h"]),
      format_uptime(&check["flakeRate7d"]),
    ));
  }
  if let Some(incident) = check["openIncident"].as_str() {
    out.line(format!("Open incident: {incident}"));
  }
  if let Some(until) = check["mutedUntil"].as_str() {
    let reason = check["muteReason"].as_str().map_or_default(|r| format!(" ({r})"));
    out.line(format!("Muted until {until}{reason}"));
  }
}

async fn set_enabled(args: OneCheck, enabled: bool, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  let action = if enabled { "resume" } else { "pause" };
  let bulk = args
    .remote
    .send(
      Method::POST,
      &path(&project, "checks/bulk"),
      Some(&json!({ "ids": [id], "action": action })),
    )
    .await?;
  let changed = bulk["checks"].as_array().is_some_and(|list| !list.is_empty());
  let check = args
    .remote
    .send(Method::GET, &path(&project, &format!("checks/{id}")), None)
    .await?;
  let name = text(&check["name"]);
  if changed {
    let verb = if enabled { "Resumed" } else { "Paused" };
    out.line(format!("{verb} check {name} ({id})."));
  } else {
    let state = if enabled { "already running" } else { "already paused" };
    out.line(format!("Check {name} ({id}) was {state}."));
  }
  Ok(check)
}

async fn delete(args: OneCheck, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  args
    .remote
    .send(Method::DELETE, &path(&project, &format!("checks/{id}")), None)
    .await?;
  out.line(format!("Deleted check {id}."));
  Ok(json!({ "deleted": id }))
}

async fn trigger(args: TriggerArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let id = resolve_id(&args.remote, &project, &args.id).await?;
  let locations = resolve_locations(&args.remote, &args.locations).await?;
  let body = match locations {
    Some(ids) => json!({ "locations": ids }),
    None => json!({}),
  };
  let queued = args
    .remote
    .send(Method::POST, &path(&project, &format!("checks/{id}/run")), Some(&body))
    .await?;
  let jobs: Vec<&str> = queued["jobs"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();
  out.line(format!(
    "Triggered check {id}: {} {} queued.",
    jobs.len(),
    if jobs.len() == 1 { "job" } else { "jobs" }
  ));
  for job in jobs {
    out.line(format!("  {job}"));
  }
  Ok(queued)
}

/// Resolves a location by id or slug, preferring the organization's own private
/// location over a public one when both share a slug (matching `deploy`/`test`).
fn find_location_id(entries: &[Value], wanted: &str) -> Option<Value> {
  entries
    .iter()
    .find(|loc| loc["id"] == wanted)
    .or_else(|| {
      entries
        .iter()
        .find(|loc| loc["slug"] == wanted && loc["private"].as_bool().unwrap_or(false))
    })
    .or_else(|| entries.iter().find(|loc| loc["slug"] == wanted))
    .map(|loc| loc["id"].clone())
}

async fn resolve_locations(remote: &Remote, wanted: &[String]) -> anyhow::Result<Option<Vec<Value>>> {
  if wanted.is_empty() {
    return Ok(None);
  }
  let all = remote.every("locations").await?;
  let entries = all.as_array().map_or(&[][..], Vec::as_slice);
  let mut ids = Vec::with_capacity(wanted.len());
  for item in wanted {
    let found = find_location_id(entries, item).with_context(|| format!("there is no location `{item}`"))?;
    ids.push(found);
  }
  Ok(Some(ids))
}

#[cfg(test)]
mod tests {
  use clap::Parser as _;

  use super::*;

  #[test]
  fn parses_checks_subcommands() {
    let cli = crate::Cli::try_parse_from([
      "ferricheck",
      "checks",
      "list",
      "--project",
      "web",
      "--kind",
      "http",
      "--kind",
      "browser",
      "--paused",
      "--tag",
      "smoke",
    ])
    .unwrap();
    let crate::Command::Checks(ChecksArgs {
      command: ChecksCommand::List(list),
    }) = cli.command
    else {
      panic!("expected checks list");
    };
    assert_eq!(list.kinds, ["http", "browser"]);
    assert!(list.paused);
    assert_eq!(list.tags, ["smoke"]);
    assert_eq!(
      list_query(&list),
      ["kind=http", "kind=browser", "status=paused", "tag=smoke"]
    );

    for action in ["get", "pause", "resume", "delete", "trigger"] {
      let parsed = crate::Cli::try_parse_from([
        "ferricheck",
        "checks",
        action,
        "0192a3b4-0000-7000-8000-000000000000",
        "--project",
        "web",
      ]);
      assert!(parsed.is_ok(), "failed to parse checks {action}: {:?}", parsed.err());
    }
  }

  #[test]
  fn formats_intervals_and_uptime() {
    assert_eq!(format_interval(30), "30s");
    assert_eq!(format_interval(300), "5m");
    assert_eq!(format_interval(3600), "1h");
    assert_eq!(format_uptime(&json!(99.95)), "99.95%");
    assert_eq!(format_uptime(&Value::Null), "-");
  }

  #[test]
  fn location_slug_resolution_prefers_private_over_public() {
    let entries = vec![
      json!({ "id": "pub-1", "slug": "eu-west", "private": false }),
      json!({ "id": "priv-1", "slug": "eu-west", "private": true }),
      json!({ "id": "pub-2", "slug": "us-east", "private": false }),
    ];
    assert_eq!(find_location_id(&entries, "eu-west"), Some(json!("priv-1")));
    assert_eq!(find_location_id(&entries, "us-east"), Some(json!("pub-2")));
    assert_eq!(find_location_id(&entries, "pub-1"), Some(json!("pub-1")));
    assert_eq!(find_location_id(&entries, "missing"), None);
  }
}
