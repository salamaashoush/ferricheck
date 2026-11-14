//! `ferricheck incidents`: the incidents inbox across projects, and working
//! one incident: acknowledging, commenting, changing and resolving it. The
//! same API the web app's incident pages use.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::{ProjectArg, path};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct IncidentsArgs {
  #[command(subcommand)]
  command: IncidentsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum IncidentsCommand {
  /// The incidents inbox: every project's the credentials reach, or the
  /// projects named, newest first. Without `--status`, the ones not yet
  /// resolved.
  #[command(after_help = "Examples:
  ferricheck incidents list
  ferricheck incidents list --project storefront --status resolved
  ferricheck incidents list --severity critical --search checkout")]
  List(ListArgs),
  /// Show one incident with its timeline, by number (`42`, `INC-42`) or id.
  #[command(after_help = "Examples:
  ferricheck incidents get INC-42")]
  Get(OneIncident),
  /// Open an incident by hand, for a problem no check caught yet. It alerts
  /// like any other and stays open until someone resolves it.
  #[command(after_help = "Examples:
  ferricheck incidents open 'Card declines spiking' --project payments --severity critical")]
  Open(OpenArgs),
  /// Say someone is on it: escalation and reminders stop.
  #[command(after_help = "Examples:
  ferricheck incidents acknowledge 42")]
  Acknowledge(OneIncident),
  /// Add an update for the team to the timeline.
  #[command(after_help = "Examples:
  ferricheck incidents comment 42 'Rolled back the 14:02 deploy.'")]
  Comment(CommentArgs),
  /// Rename it, or change its severity or assignee.
  #[command(after_help = "Examples:
  ferricheck incidents update 42 --severity critical --assignee salama@example.com
  ferricheck incidents update 42 --unassign")]
  Update(UpdateArgs),
  /// Attach it to another open incident, in any project, when both are one
  /// outage: it stops paging and is told and written up as part of that
  /// one, but still resolves on its own.
  #[command(after_help = "Examples:
  ferricheck incidents attach 42 --to 43
  ferricheck incidents attach 42 --detach")]
  Attach(AttachArgs),
  /// Close it by hand. If its check still fails, its next failures open a
  /// new incident.
  #[command(after_help = "Examples:
  ferricheck incidents resolve 42 --note 'Rolled back the release'
  ferricheck incidents resolve 43 --not-an-incident")]
  Resolve(ResolveArgs),
  /// Tell customers: write a status report about the incident on a page,
  /// naming what each component suffers.
  #[command(after_help = "Examples:
  ferricheck incidents publish 42 --page acme-status --component 'Card payments=major_outage' \\
    --message 'We are investigating failed card payments.'")]
  Publish(PublishArgs),
  /// Post an update to the status reports telling the incident, on every
  /// page or the one named.
  #[command(after_help = "Examples:
  ferricheck incidents status-update 42 --state identified \\
    --message 'Our card acquirer has an outage; we are moving traffic.'")]
  StatusUpdate(StatusUpdateArgs),
  /// Show an incident's postmortem, or write it: `--edit` opens it in
  /// $EDITOR and saves it; `--state` moves it on.
  #[command(after_help = "Examples:
  ferricheck incidents postmortem 42
  ferricheck incidents postmortem 42 --edit
  ferricheck incidents postmortem 42 --state completed")]
  Postmortem(PostmortemArgs),
  /// The follow-ups of every incident: open ones first, soonest due first.
  #[command(
    name = "follow-ups",
    after_help = "Examples:
  ferricheck incidents follow-ups
  ferricheck incidents follow-ups --state done --project payments"
  )]
  FollowUps(FollowUpsArgs),
}

#[derive(Debug, clap::Args)]
struct PostmortemArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// Write it in $EDITOR, starting from what is saved or the template.
  #[arg(long)]
  edit: bool,
  /// `draft`, `in_review` or `completed`.
  #[arg(long)]
  state: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct FollowUpsArgs {
  /// Only this project's, by slug; repeat for more.
  #[arg(long = "project", value_name = "SLUG")]
  projects: Vec<String>,
  /// `open`, `done` or `wont_do`; open unless given.
  #[arg(long, default_value = "open")]
  state: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct PublishArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// The status page, by address (`acme-status`) or id.
  #[arg(long)]
  page: String,
  /// What readers see as the report's title; the incident's unless given.
  #[arg(long)]
  title: Option<String>,
  #[command(flatten)]
  update: crate::status_pages::UpdateFields,
  /// Save it unpublished, for someone to review and publish.
  #[arg(long)]
  draft: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct StatusUpdateArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// Only the report on this page, by address or id.
  #[arg(long)]
  page: Option<String>,
  #[command(flatten)]
  update: crate::status_pages::UpdateFields,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// Only this project's incidents, by slug; repeat for more.
  #[arg(long = "project", value_name = "SLUG")]
  projects: Vec<String>,
  /// `open`, `acknowledged` or `resolved`; repeat for more. Without it, the
  /// open and acknowledged ones.
  #[arg(long = "status", value_name = "STATUS")]
  statuses: Vec<String>,
  /// Every incident, whatever its state.
  #[arg(long, conflicts_with = "statuses")]
  all: bool,
  /// `critical`, `major` or `minor`; repeat for more.
  #[arg(long = "severity", value_name = "SEVERITY")]
  severities: Vec<String>,
  /// Words in the title, the check's name or the cause.
  #[arg(long, value_name = "TEXT")]
  search: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneIncident {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OpenArgs {
  /// What is wrong, in a line.
  title: String,
  /// The check it concerns, by name or id; its failures then join it.
  #[arg(long)]
  check: Option<String>,
  /// `critical`, `major` or `minor`; the check's, or major, unless given.
  #[arg(long)]
  severity: Option<String>,
  /// Who owns it, by email or user id.
  #[arg(long)]
  assignee: Option<String>,
  /// What is known so far, the first entry on the timeline.
  #[arg(long)]
  note: Option<String>,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct CommentArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// The update, for the team only.
  body: String,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct UpdateArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  #[arg(long)]
  title: Option<String>,
  /// `critical`, `major` or `minor`.
  #[arg(long)]
  severity: Option<String>,
  /// Who owns it, by email or user id.
  #[arg(long, conflicts_with = "unassign")]
  assignee: Option<String>,
  /// Leave it without an owner.
  #[arg(long)]
  unassign: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct AttachArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// The incident to attach it to, by number or id.
  #[arg(long, required_unless_present = "detach")]
  to: Option<String>,
  /// Detach it from the incident it is attached to.
  #[arg(long, conflicts_with = "to")]
  detach: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ResolveArgs {
  /// The incident's number (`42`, `INC-42`), or its id with `--project`.
  incident: String,
  /// What fixed it, recorded on the timeline.
  #[arg(long)]
  note: Option<String>,
  /// It was a false alarm: left out of incident counts and times.
  #[arg(long)]
  not_an_incident: bool,
  #[command(flatten)]
  project: ProjectArg,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: IncidentsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    IncidentsCommand::List(args) => list(args, out).await,
    IncidentsCommand::Get(args) => get(args, out).await,
    IncidentsCommand::Open(args) => open(args, out).await,
    IncidentsCommand::Acknowledge(args) => {
      let at = locate(&args.remote, &args.project, &args.incident).await?;
      let incident = args
        .remote
        .send(Method::POST, &format!("{}/acknowledge", at.path), None)
        .await?;
      out.line(format!(
        "Acknowledged {}; escalation and reminders stop.",
        name(&incident)
      ));
      Ok(incident)
    },
    IncidentsCommand::Comment(args) => {
      let at = locate(&args.remote, &args.project, &args.incident).await?;
      let event = args
        .remote
        .send(
          Method::POST,
          &format!("{}/comments", at.path),
          Some(&json!({ "body": args.body })),
        )
        .await?;
      out.line(format!("Commented on {}.", at.label));
      Ok(event)
    },
    IncidentsCommand::Update(args) => update(args, out).await,
    IncidentsCommand::Attach(args) => attach(args, out).await,
    IncidentsCommand::Publish(args) => publish(args, out).await,
    IncidentsCommand::StatusUpdate(args) => status_update(args, out).await,
    IncidentsCommand::Postmortem(args) => postmortem(args, out).await,
    IncidentsCommand::FollowUps(args) => follow_ups(args, out).await,
    IncidentsCommand::Resolve(args) => {
      let at = locate(&args.remote, &args.project, &args.incident).await?;
      let body = json!({
        "note": args.note,
        "resolution": if args.not_an_incident { "not_an_incident" } else { "fixed" },
      });
      let incident = args
        .remote
        .send(Method::POST, &format!("{}/resolve", at.path), Some(&body))
        .await?;
      out.line(format!("Resolved {}.", name(&incident)));
      Ok(incident)
    },
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

/// `INC-42 Card declines spiking`.
fn name(incident: &Value) -> String {
  format!(
    "INC-{} {}",
    incident["number"].as_i64().unwrap_or_default(),
    text(&incident["title"])
  )
}

/// Where an escalation run stands, as the incident page's Paging section says it.
fn run_state(run: &Value) -> String {
  if run["stopped"]["reason"] == "attached" {
    return format!(
      "stopped, attached to INC-{}",
      run["stopped"]["number"].as_i64().unwrap_or_default()
    );
  }
  if run["held"] == true {
    return "held by a mute or maintenance window".to_owned();
  }
  match run["dueAt"].as_str() {
    Some(at) => format!(
      "next pages {} at {at}",
      text(&run["next"].as_array().map_or(Value::Null, |names| {
        Value::String(names.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
      }))
    ),
    None if run["nextStep"].as_i64() >= run["steps"].as_i64() => "paged every step".to_owned(),
    None => "stopped while acknowledged".to_owned(),
  }
}

fn encode(value: &str) -> String {
  url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// Where an incident lives in the API, and how to name it.
struct Located {
  id: String,
  path: String,
  label: String,
}

/// The incident a command names: by number through the inbox, which also
/// says its project, or by id in the project given.
async fn locate(remote: &Remote, project: &ProjectArg, wanted: &str) -> anyhow::Result<Located> {
  let wanted = wanted.trim();
  let digits = wanted.trim_start_matches('#');
  let digits = digits
    .get(..4)
    .filter(|prefix| prefix.eq_ignore_ascii_case("inc-"))
    .map_or(digits, |_| &digits[4..]);
  if let Ok(number) = digits.parse::<i64>() {
    let page = remote
      .send(Method::GET, &format!("incidents?q=INC-{number}&limit=200"), None)
      .await?;
    let incident = page["items"]
      .as_array()
      .into_iter()
      .flatten()
      .find(|incident| incident["number"].as_i64() == Some(number))
      .ok_or_else(|| Failure::new("not_found", format!("no incident INC-{number} in a project you reach")))?;
    return Ok(Located {
      id: text(&incident["id"]),
      path: path(
        &text(&incident["projectSlug"]),
        &format!("incidents/{}", text(&incident["id"])),
      ),
      label: format!("INC-{number}"),
    });
  }
  let project = project.resolve(remote).await?;
  Ok(Located {
    id: wanted.to_owned(),
    path: path(&project, &format!("incidents/{wanted}")),
    label: wanted.to_owned(),
  })
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let mut query: Vec<String> = args
    .projects
    .iter()
    .map(|project| format!("project={}", encode(project)))
    .collect();
  if !args.all {
    let statuses = if args.statuses.is_empty() {
      vec!["open".to_owned(), "acknowledged".to_owned()]
    } else {
      args.statuses.clone()
    };
    query.extend(statuses.iter().map(|status| format!("status={}", encode(status))));
  }
  query.extend(
    args
      .severities
      .iter()
      .map(|severity| format!("severity={}", encode(severity))),
  );
  if let Some(search) = &args.search {
    query.push(format!("q={}", encode(search)));
  }
  let page = args
    .remote
    .send(Method::GET, &format!("incidents?{}", query.join("&")), None)
    .await?;
  let items = page["items"]
    .as_array()
    .context("the control plane answered without incidents")?;
  let rows: Vec<Vec<String>> = items
    .iter()
    .map(|incident| {
      vec![
        format!("INC-{}", incident["number"].as_i64().unwrap_or_default()),
        text(&incident["projectSlug"]),
        text(&incident["status"]),
        text(&incident["severity"]),
        text(&incident["title"]),
        text(&incident["openedAt"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No incidents.");
  } else {
    out.line(table(
      &["NUMBER", "PROJECT", "STATUS", "SEVERITY", "TITLE", "OPENED"],
      &rows,
    ));
  }
  Ok(page)
}

async fn get(args: OneIncident, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let incident = args.remote.send(Method::GET, &at.path, None).await?;
  out.line(name(&incident));
  out.line(format!(
    "{}, {}, project {}{}",
    text(&incident["status"]),
    text(&incident["severity"]),
    text(&incident["projectSlug"]),
    incident["assignee"]
      .as_str()
      .map(|who| format!(", assigned to {who}"))
      .unwrap_or_default()
  ));
  if let Some(check) = incident["checkName"].as_str() {
    out.line(format!("Check: {check}"));
  }
  if let Some(parent) = incident["parent"].as_object() {
    out.line(format!("Attached to {}", name(&Value::Object(parent.clone()))));
  } else if incident["parentId"].is_string() {
    out.line("Attached to an incident in another project");
  }
  let attached: Vec<String> = incident["attached"]
    .as_array()
    .into_iter()
    .flatten()
    .map(name)
    .collect();
  if !attached.is_empty() {
    out.line(format!("Attached: {}", attached.join(", ")));
  }
  let paging = args
    .remote
    .send(Method::GET, &format!("{}/paging", at.path), None)
    .await?;
  for run in paging["runs"].as_array().into_iter().flatten() {
    out.line(format!(
      "Paging by {}: {}",
      run["policyName"].as_str().unwrap_or("its route"),
      run_state(run)
    ));
  }
  let rows: Vec<Vec<String>> = incident["events"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|event| {
      vec![
        text(&event["createdAt"]),
        event["author"].as_str().unwrap_or("ferricheck").to_owned(),
        text(&event["kind"]).replace('_', " "),
        text(&event["body"]).lines().next().unwrap_or("").to_owned(),
      ]
    })
    .collect();
  out.line("");
  out.line(table(&["WHEN", "WHO", "WHAT", "DETAIL"], &rows));
  Ok(incident)
}

/// The user id of an organization member named by email or id.
async fn member(remote: &Remote, who: &str) -> anyhow::Result<String> {
  let members = remote.send(Method::GET, "members", None).await?;
  members
    .as_array()
    .into_iter()
    .flatten()
    .find(|member| {
      member["userId"] == who
        || member["email"]
          .as_str()
          .is_some_and(|email| email.eq_ignore_ascii_case(who))
    })
    .and_then(|member| member["userId"].as_str().map(str::to_owned))
    .ok_or_else(|| Failure::new("not_found", format!("no member {who} in the organization")).into())
}

async fn open(args: OpenArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.project.resolve(&args.remote).await?;
  let check = match &args.check {
    Some(wanted) => {
      let named = format!("checks?q={}&limit=200", encode(wanted));
      let checks = match wanted.parse::<uuid::Uuid>() {
        Ok(id) => {
          let found = args
            .remote
            .send(Method::GET, &path(&project, &format!("checks/{id}")), None)
            .await;
          json!({ "items": found.ok().into_iter().collect::<Vec<_>>() })
        },
        Err(_) => args.remote.send(Method::GET, &path(&project, &named), None).await?,
      };
      Some(
        checks["items"]
          .as_array()
          .into_iter()
          .flatten()
          .find(|check| check["id"] == wanted.as_str() || check["name"] == wanted.as_str())
          .and_then(|check| check["id"].as_str().map(str::to_owned))
          .ok_or_else(|| Failure::new("not_found", format!("{project} has no check {wanted}")))?,
      )
    },
    None => None,
  };
  let assignee = match &args.assignee {
    Some(who) => Some(member(&args.remote, who).await?),
    None => None,
  };
  let body = json!({
    "title": args.title,
    "checkId": check,
    "severity": args.severity,
    "assigneeId": assignee,
    "note": args.note,
  });
  let incident = args
    .remote
    .send(Method::POST, &path(&project, "incidents"), Some(&body))
    .await?;
  out.line(format!("Opened {} in {project}.", name(&incident)));
  Ok(incident)
}

async fn update(args: UpdateArgs, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let mut body = Map::new();
  if let Some(title) = &args.title {
    body.insert("title".to_owned(), json!(title));
  }
  if let Some(severity) = &args.severity {
    body.insert("severity".to_owned(), json!(severity));
  }
  if args.unassign {
    body.insert("assigneeId".to_owned(), Value::Null);
  } else if let Some(who) = &args.assignee {
    body.insert("assigneeId".to_owned(), json!(member(&args.remote, who).await?));
  }
  if body.is_empty() {
    return Err(
      Failure::new(
        "invalid",
        "say what to change: --title, --severity, --assignee or --unassign",
      )
      .into(),
    );
  }
  let incident = args
    .remote
    .send(Method::PATCH, &at.path, Some(&Value::Object(body)))
    .await?;
  out.line(format!("Updated {}.", name(&incident)));
  Ok(incident)
}

async fn attach(args: AttachArgs, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let parent = match &args.to {
    Some(to) => Some(locate(&args.remote, &args.project, to).await?),
    None => None,
  };
  let body = json!({ "parentId": parent.as_ref().map(|parent| &parent.id) });
  let incident = args.remote.send(Method::PATCH, &at.path, Some(&body)).await?;
  out.line(match parent {
    Some(parent) => format!("Attached {} to {}; it stops paging.", at.label, parent.label),
    None => format!("Detached {}.", at.label),
  });
  Ok(incident)
}

async fn publish(args: PublishArgs, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let incident = args.remote.send(Method::GET, &at.path, None).await?;
  let page = crate::status_pages::find(&args.remote, &args.page).await?;
  let components = crate::status_pages::impacts(&args.remote, &page, &args.update.components).await?;
  let body = json!({
    "title": args.title.clone().unwrap_or_else(|| text(&incident["title"])),
    "state": args.update.state,
    "message": args.update.message,
    "components": components,
    "incidentIds": [incident["id"]],
    "notify": !args.update.quiet,
    "draft": args.draft,
  });
  let report = args
    .remote
    .send(
      Method::POST,
      &format!("status-pages/{}/reports", text(&page["id"])),
      Some(&body),
    )
    .await?;
  out.line(format!(
    "{} {} on {}: {}.",
    if args.draft { "Drafted" } else { "Published" },
    at.label,
    text(&page["title"]),
    text(&report["title"])
  ));
  Ok(report)
}

async fn status_update(args: StatusUpdateArgs, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let incident = args.remote.send(Method::GET, &at.path, None).await?;
  let wanted = match &args.page {
    Some(page) => Some(crate::status_pages::find(&args.remote, page).await?),
    None => None,
  };
  let reports: Vec<&Value> = incident["reports"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|report| !matches!(report["state"].as_str(), Some("resolved" | "completed")))
    .filter(|report| wanted.as_ref().is_none_or(|page| report["pageId"] == page["id"]))
    .collect();
  if reports.is_empty() {
    return Err(
      Failure::new(
        "not_found",
        format!(
          "{} has no open status report{}; publish one with ferricheck incidents publish",
          at.label,
          if args.page.is_some() { " on that page" } else { "" }
        ),
      )
      .into(),
    );
  }
  let mut posted = Vec::new();
  for report in reports {
    let page = json!({ "id": report["pageId"], "title": report["pageTitle"] });
    let result =
      crate::status_pages::post_update(&args.remote, &page, &text(&report["reportId"]), &args.update).await?;
    out.line(format!("Posted to {}.", text(&report["pageTitle"])));
    posted.push(result);
  }
  Ok(Value::Array(posted))
}

async fn postmortem(args: PostmortemArgs, out: Output) -> anyhow::Result<Value> {
  let at = locate(&args.remote, &args.project, &args.incident).await?;
  let path = format!("{}/postmortem", at.path);
  let current = args.remote.send(Method::GET, &path, None).await?;
  if !args.edit && args.state.is_none() {
    out.line(format!(
      "{} postmortem: {}",
      at.label,
      text(&current["state"]).replace('_', " ")
    ));
    out.line("");
    out.line(text(&current["body"]));
    return Ok(current);
  }
  let mut body = text(&current["body"]);
  if args.edit {
    let file = std::env::temp_dir().join(format!("ferricheck-postmortem-{}.md", uuid::Uuid::now_v7()));
    std::fs::write(&file, &body)?;
    let editor = std::env::var("VISUAL")
      .or_else(|_| std::env::var("EDITOR"))
      .unwrap_or_else(|_| "vi".to_owned());
    let status = std::process::Command::new(&editor).arg(&file).status()?;
    if !status.success() {
      return Err(Failure::new("cancelled", format!("{editor} exited with {status}; nothing was saved")).into());
    }
    body = std::fs::read_to_string(&file)?;
    std::fs::remove_file(&file).ok();
  }
  let state = args.state.clone().unwrap_or_else(|| match current["state"].as_str() {
    Some("none") | None => "draft".to_owned(),
    Some(state) => state.to_owned(),
  });
  let saved = args
    .remote
    .send(
      Method::PUT,
      &path,
      Some(&json!({ "body": body, "state": state, "publicBody": current["publicBody"] })),
    )
    .await?;
  out.line(format!(
    "Saved the postmortem of {} ({}).",
    at.label,
    state.replace('_', " ")
  ));
  Ok(saved)
}

async fn follow_ups(args: FollowUpsArgs, out: Output) -> anyhow::Result<Value> {
  let mut query: Vec<String> = args.projects.iter().map(|p| format!("project={}", encode(p))).collect();
  query.push(format!("state={}", encode(&args.state)));
  let page = args
    .remote
    .send(Method::GET, &format!("follow-ups?{}", query.join("&")), None)
    .await?;
  let rows: Vec<Vec<String>> = page["items"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|f| {
      vec![
        format!("INC-{}", f["incidentNumber"].as_i64().unwrap_or_default()),
        text(&f["title"]),
        f["owner"].as_str().unwrap_or("-").to_owned(),
        f["dueOn"].as_str().unwrap_or("-").to_owned(),
        text(&f["state"]).replace('_', " "),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No follow-ups.");
  } else {
    out.line(table(&["INCIDENT", "FOLLOW-UP", "OWNER", "DUE", "STATE"], &rows));
  }
  Ok(page)
}
