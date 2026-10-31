//! `ferricheck status-pages`: the organization's status pages, their
//! components and the reports they show. Telling customers about an
//! incident starts from `ferricheck incidents publish`.

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct StatusPagesArgs {
  #[command(subcommand)]
  command: StatusPagesCommand,
}

#[derive(Debug, clap::Subcommand)]
enum StatusPagesCommand {
  /// List the status pages, published or draft, with their components.
  #[command(after_help = "Examples:
  ferricheck status-pages list")]
  List(Plain),
  /// Show a page by its address: its components, what each shows now, and
  /// the reports open on it.
  #[command(after_help = "Examples:
  ferricheck status-pages get acme-status")]
  Get(OnePage),
  /// A page's status reports.
  Reports(ReportsArgs),
  /// Who subscribed to a page, or all of them as CSV.
  #[command(after_help = "Examples:
  ferricheck status-pages subscribers acme-status
  ferricheck status-pages subscribers acme-status --csv > subscribers.csv")]
  Subscribers(SubscribersArgs),
  /// Serve a page at a domain of yours: set it, then point a CNAME record
  /// for it at this server and verify. Without a domain, verifies the one
  /// set.
  #[command(after_help = "Examples:
  ferricheck status-pages domain acme-status status.acme.com
  ferricheck status-pages domain acme-status
  ferricheck status-pages domain acme-status --remove")]
  Domain(DomainArgs),
  /// How a page looks: its logo, the colour of its buttons, and the time
  /// zone its days and times are shown in.
  #[command(after_help = "Examples:
  ferricheck status-pages appearance acme-status --logo logo.svg --accent '#1d4ed8' --timezone Europe/Berlin
  ferricheck status-pages appearance acme-status --remove-logo")]
  Appearance(AppearanceArgs),
  /// Tell readers about a maintenance window: each occurrence shows as
  /// scheduled, then in progress and completed at the window's times, and
  /// subscribers hear of each step.
  #[command(after_help = "Examples:
  ferricheck status-pages announce acme-status --window 'Database upgrade' \\
    --component 'Card payments' --message 'Card payments are read only for an hour.'")]
  Announce(AnnounceArgs),
}

#[derive(Debug, clap::Args)]
struct AnnounceArgs {
  /// The page's address or id.
  page: String,
  /// The maintenance window, by name or id, the organization's or a
  /// project's (`ferricheck maintenance list`).
  #[arg(long)]
  window: String,
  /// What readers see as its title; the window's name unless given.
  #[arg(long)]
  title: Option<String>,
  /// What readers should expect.
  #[arg(long)]
  message: String,
  /// A component it takes down while it runs, by name; repeat for more.
  #[arg(long = "component", value_name = "NAME")]
  components: Vec<String>,
  /// Do not tell subscribers.
  #[arg(long)]
  quiet: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct DomainArgs {
  /// The page's address or id.
  page: String,
  /// The hostname to serve it at, such as status.acme.com.
  domain: Option<String>,
  /// Stop serving it at its domain.
  #[arg(long, conflicts_with = "domain")]
  remove: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct AppearanceArgs {
  /// The page's address or id.
  page: String,
  /// A PNG, JPEG, WebP or SVG file, up to 512 KiB.
  #[arg(long, value_name = "FILE", conflicts_with = "remove_logo")]
  logo: Option<std::path::PathBuf>,
  #[arg(long)]
  remove_logo: bool,
  /// `#rrggbb`, dark enough for white text; `''` restores the default.
  #[arg(long)]
  accent: Option<String>,
  /// An IANA time zone such as Europe/Berlin.
  #[arg(long)]
  timezone: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct SubscribersArgs {
  /// The page's address or id.
  page: String,
  /// Print every subscriber as CSV instead.
  #[arg(long)]
  csv: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct Plain {
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OnePage {
  /// The page's address (`acme-status` for /status/acme-status) or id.
  page: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ReportsArgs {
  #[command(subcommand)]
  command: ReportsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ReportsCommand {
  /// List a page's reports, newest first; `--open` for those not yet
  /// resolved.
  #[command(after_help = "Examples:
  ferricheck status-pages reports list acme-status --open")]
  List(ListReports),
  /// Post an update to a report: its state, what readers should know, and
  /// what each component suffers now.
  #[command(after_help = "Examples:
  ferricheck status-pages reports update acme-status 0193… --state monitoring \\
    --message 'A fix is out; we are watching.'")]
  Update(UpdateReport),
  /// Publish a draft automation wrote.
  #[command(after_help = "Examples:
  ferricheck status-pages reports publish acme-status 0193…")]
  Publish(OneReport),
}

#[derive(Debug, clap::Args)]
struct ListReports {
  /// The page's address or id.
  page: String,
  #[arg(long)]
  open: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct OneReport {
  /// The page's address or id.
  page: String,
  /// The report's id.
  report: String,
  /// Do not tell the page's subscribers.
  #[arg(long)]
  quiet: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
pub(crate) struct UpdateReport {
  /// The page's address or id.
  page: String,
  /// The report's id.
  report: String,
  #[command(flatten)]
  pub(crate) update: UpdateFields,
  #[command(flatten)]
  remote: Remote,
}

/// What an update says, from either command that posts one.
#[derive(Debug, clap::Args)]
pub(crate) struct UpdateFields {
  /// `investigating`, `identified`, `monitoring` or `resolved`.
  #[arg(long)]
  pub(crate) state: String,
  /// What readers should know, in your words.
  #[arg(long)]
  pub(crate) message: String,
  /// A component and what it suffers (`degraded`, `partial_outage`,
  /// `major_outage`), as `NAME=IMPACT`; repeat for more. Left out, the
  /// components stay as they were.
  #[arg(long = "component", value_name = "NAME=IMPACT")]
  pub(crate) components: Vec<String>,
  /// Do not tell the page's subscribers.
  #[arg(long)]
  pub(crate) quiet: bool,
}

pub async fn run(args: StatusPagesArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    StatusPagesCommand::List(args) => list(&args.remote, out).await,
    StatusPagesCommand::Get(args) => get(args, out).await,
    StatusPagesCommand::Subscribers(args) => subscribers(args, out).await,
    StatusPagesCommand::Domain(args) => domain(args, out).await,
    StatusPagesCommand::Appearance(args) => appearance(args, out).await,
    StatusPagesCommand::Announce(args) => announce(args, out).await,
    StatusPagesCommand::Reports(reports) => match reports.command {
      ReportsCommand::List(args) => list_reports(args, out).await,
      ReportsCommand::Update(args) => {
        let page = find(&args.remote, &args.page).await?;
        let report = post_update(&args.remote, &page, &args.report, &args.update).await?;
        out.line(format!(
          "Posted to {}: {}.",
          text(&page["title"]),
          text(&report["title"])
        ));
        Ok(report)
      },
      ReportsCommand::Publish(args) => {
        let page = find(&args.remote, &args.page).await?;
        let report = args
          .remote
          .send(
            Method::POST,
            &format!("status-pages/{}/reports/{}/publish", text(&page["id"]), args.report),
            Some(&json!({ "notify": !args.quiet })),
          )
          .await?;
        out.line(format!(
          "Published {} on {}.",
          text(&report["title"]),
          text(&page["title"])
        ));
        Ok(report)
      },
    },
  }
}

pub(crate) fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

/// The organization's page with this address or id.
pub(crate) async fn find(remote: &Remote, wanted: &str) -> anyhow::Result<Value> {
  let pages = remote.send(Method::GET, "status-pages", None).await?;
  let wanted = wanted.trim().trim_start_matches("/status/");
  pages
    .as_array()
    .into_iter()
    .flatten()
    .find(|page| page["id"] == wanted || page["slug"] == wanted)
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("no status page {wanted}")).into())
}

/// `[{componentId, impact}]` from `NAME=IMPACT` pairs, against the page's
/// components.
pub(crate) async fn impacts(remote: &Remote, page: &Value, pairs: &[String]) -> anyhow::Result<Vec<Value>> {
  if pairs.is_empty() {
    return Ok(Vec::new());
  }
  let components = remote
    .send(
      Method::GET,
      &format!("status-pages/{}/components", text(&page["id"])),
      None,
    )
    .await?;
  pairs
    .iter()
    .map(|pair| {
      let (name, impact) = pair
        .rsplit_once('=')
        .ok_or_else(|| Failure::new("invalid", format!("--component takes NAME=IMPACT, not {pair}")))?;
      let component = components
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name.trim())))
        .ok_or_else(|| Failure::new("not_found", format!("{} has no component {name}", text(&page["title"]))))?;
      Ok(json!({ "componentId": component["id"], "impact": impact.trim() }))
    })
    .collect()
}

pub(crate) async fn post_update(
  remote: &Remote,
  page: &Value,
  report: &str,
  update: &UpdateFields,
) -> anyhow::Result<Value> {
  let components = impacts(remote, page, &update.components).await?;
  let mut body = json!({ "state": update.state, "message": update.message, "notify": !update.quiet });
  if !components.is_empty() {
    body["components"] = Value::Array(components);
  }
  remote
    .send(
      Method::POST,
      &format!("status-pages/{}/reports/{report}/updates", text(&page["id"])),
      Some(&body),
    )
    .await
}

async fn list(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let pages = remote.send(Method::GET, "status-pages", None).await?;
  let rows: Vec<Vec<String>> = pages
    .as_array()
    .into_iter()
    .flatten()
    .map(|page| {
      vec![
        text(&page["slug"]),
        text(&page["title"]),
        if page["published"] == true {
          "published"
        } else {
          "draft"
        }
        .to_owned(),
        page["components"].as_i64().unwrap_or(0).to_string(),
        page["customDomain"].as_str().unwrap_or("-").to_owned(),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No status pages.");
  } else {
    out.line(table(&["ADDRESS", "TITLE", "STATE", "COMPONENTS", "DOMAIN"], &rows));
  }
  Ok(pages)
}

async fn domain(args: DomainArgs, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let path = format!("status-pages/{}", text(&page["id"]));
  if args.remove || args.domain.is_some() {
    let domain = args.domain.clone().unwrap_or_default();
    let saved = args
      .remote
      .send(Method::PATCH, &path, Some(&json!({ "customDomain": domain })))
      .await?;
    if args.remove {
      out.line(format!(
        "{} is served only at {}.",
        text(&page["title"]),
        text(&saved["url"])
      ));
      return Ok(saved);
    }
    out.line(format!(
      "Add a CNAME record for {} naming {}.",
      text(&saved["customDomain"]),
      text(&saved["dnsTarget"])
    ));
  }
  let verified = args
    .remote
    .send(Method::POST, &format!("{path}/domain/verify"), None)
    .await?;
  out.line(format!(
    "Verified: {} answers at {}.",
    text(&verified["title"]),
    text(&verified["url"])
  ));
  Ok(verified)
}

async fn appearance(args: AppearanceArgs, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let path = format!("status-pages/{}", text(&page["id"]));
  let mut saved = page.clone();
  if let Some(file) = &args.logo {
    let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    saved = args
      .remote
      .send_bytes(Method::PUT, &format!("{path}/logo"), &bytes, "application/octet-stream")
      .await?;
  } else if args.remove_logo {
    saved = args.remote.send(Method::DELETE, &format!("{path}/logo"), None).await?;
  }
  if args.accent.is_some() || args.timezone.is_some() {
    saved = args
      .remote
      .send(
        Method::PATCH,
        &path,
        Some(&json!({ "accent": args.accent, "timezone": args.timezone })),
      )
      .await?;
  } else if args.logo.is_none() && !args.remove_logo {
    return Err(
      Failure::new(
        "invalid",
        "say what to change: --logo, --remove-logo, --accent or --timezone",
      )
      .into(),
    );
  }
  out.line(format!(
    "{}: logo {}, accent {}, times in {}.",
    text(&saved["title"]),
    if saved["logoUrl"].is_string() { "set" } else { "none" },
    saved["accent"].as_str().unwrap_or("default"),
    text(&saved["timezone"])
  ));
  Ok(saved)
}

async fn announce(args: AnnounceArgs, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let windows = args.remote.send(Method::GET, "maintenance", None).await?;
  let window = windows
    .as_array()
    .into_iter()
    .flatten()
    .find(|w| {
      w["id"] == args.window.as_str() || w["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&args.window))
    })
    .cloned()
    .ok_or_else(|| Failure::new("not_found", format!("no maintenance window {}", args.window)))?;
  let pairs: Vec<String> = args
    .components
    .iter()
    .map(|name| format!("{name}=maintenance"))
    .collect();
  let component_ids: Vec<Value> = impacts(&args.remote, &page, &pairs)
    .await?
    .into_iter()
    .map(|impact| impact["componentId"].clone())
    .collect();
  let body = json!({
    "windowId": window["id"],
    "title": args.title.clone().unwrap_or_else(|| text(&window["name"])),
    "message": args.message,
    "componentIds": component_ids,
    "notify": !args.quiet,
  });
  let announced = args
    .remote
    .send(
      Method::POST,
      &format!("status-pages/{}/announcements", text(&page["id"])),
      Some(&body),
    )
    .await?;
  out.line(format!(
    "Announced {} on {}, from {} to {}.",
    text(&announced["title"]),
    text(&page["title"]),
    text(&announced["startsAt"]),
    text(&announced["endsAt"])
  ));
  Ok(announced)
}

async fn get(args: OnePage, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let id = text(&page["id"]);
  let components = args
    .remote
    .send(Method::GET, &format!("status-pages/{id}/components"), None)
    .await?;
  let reports = args
    .remote
    .send(Method::GET, &format!("status-pages/{id}/reports?open=true"), None)
    .await?;
  out.line(format!(
    "{} (/status/{}, {})",
    text(&page["title"]),
    text(&page["slug"]),
    if page["published"] == true {
      "published"
    } else {
      "draft"
    }
  ));
  let rows: Vec<Vec<String>> = components
    .as_array()
    .into_iter()
    .flatten()
    .map(|c| {
      vec![
        text(&c["name"]),
        c["groupName"]
          .as_str()
          .filter(|g| !g.is_empty())
          .unwrap_or("-")
          .to_owned(),
        text(&c["status"]).replace('_', " "),
        text(&c["automation"]["mode"]),
      ]
    })
    .collect();
  out.line("");
  out.line(table(&["COMPONENT", "GROUP", "SHOWS", "WHEN A CHECK FAILS"], &rows));
  report_table(&reports["items"], out);
  Ok(json!({ "page": page, "components": components, "reports": reports["items"] }))
}

fn report_table(items: &Value, out: Output) {
  let rows: Vec<Vec<String>> = items
    .as_array()
    .into_iter()
    .flatten()
    .map(|r| {
      vec![
        text(&r["id"]),
        text(&r["title"]),
        format!(
          "{}{}",
          text(&r["state"]).replace('_', " "),
          if r["draft"] == true { " (draft)" } else { "" }
        ),
        text(&r["updatedAt"]),
      ]
    })
    .collect();
  out.line("");
  if rows.is_empty() {
    out.line("No reports.");
  } else {
    out.line(table(&["REPORT", "TITLE", "STATE", "UPDATED"], &rows));
  }
}

async fn list_reports(args: ListReports, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let path = format!(
    "status-pages/{}/reports{}",
    text(&page["id"]),
    if args.open { "?open=true" } else { "" }
  );
  let reports = args.remote.send(Method::GET, &path, None).await?;
  report_table(
    reports
      .get("items")
      .context("the control plane answered without reports")?,
    out,
  );
  Ok(reports)
}

async fn subscribers(args: SubscribersArgs, out: Output) -> anyhow::Result<Value> {
  let page = find(&args.remote, &args.page).await?;
  let id = text(&page["id"]);
  let mut all: Vec<Value> = Vec::new();
  let mut before = String::new();
  loop {
    let path = format!("status-pages/{id}/subscribers?limit=200{before}");
    let listed = args.remote.send(Method::GET, &path, None).await?;
    all.extend(listed["items"].as_array().into_iter().flatten().cloned());
    match listed["nextCursor"].as_str() {
      Some(next) => before = format!("&before={next}"),
      None => break,
    }
  }
  let components = |s: &Value| -> String {
    let names: Vec<&str> = s["components"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .collect();
    if names.is_empty() {
      "all".to_owned()
    } else {
      names.join("; ")
    }
  };
  if args.csv {
    let field = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
    out.line("kind,address,state,components,since");
    for s in &all {
      out.line(format!(
        "{},{},{},{},{}",
        text(&s["kind"]),
        field(&text(&s["address"])),
        text(&s["state"]),
        field(&components(s)),
        text(&s["createdAt"])
      ));
    }
    return Ok(Value::Array(all));
  }
  let rows: Vec<Vec<String>> = all
    .iter()
    .map(|s| vec![text(&s["address"]), text(&s["kind"]), text(&s["state"]), components(s)])
    .collect();
  if rows.is_empty() {
    out.line("No subscribers.");
  } else {
    out.line(table(&["SUBSCRIBER", "KIND", "STATE", "COMPONENTS"], &rows));
  }
  Ok(Value::Array(all))
}
