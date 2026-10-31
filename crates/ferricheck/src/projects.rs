//! `ferricheck projects`, and how every project command finds its project:
//! `--project`, then `FERRICHECK_PROJECT`, then `project` in the
//! `ferricheck.toml` of the working directory. None of them is an error
//! naming the projects the credentials reach, rather than a guess.

use std::path::Path;

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{CONFIRMATION_EXIT, Failure, Output, table};
use crate::remote::Remote;

/// The declaration a directory names its project in.
pub const DECLARATION: &str = "ferricheck.toml";

#[derive(Debug, Clone, Default, clap::Args)]
pub struct ProjectArg {
  /// The project, by slug. Without it, `FERRICHECK_PROJECT`, then the
  /// `project` of ./ferricheck.toml.
  #[arg(long, env = "FERRICHECK_PROJECT")]
  pub project: Option<String>,
}

impl ProjectArg {
  /// The project this command works in.
  pub async fn resolve(&self, remote: &Remote) -> anyhow::Result<String> {
    if let Some(project) = self.project.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
      return Ok(project.to_owned());
    }
    if let Some(project) = in_declaration(Path::new(DECLARATION))? {
      return Ok(project);
    }
    Err(none_named(remote).await.into())
  }

  /// The project of a command that reads a declaration: the file names it,
  /// and `--project` or `FERRICHECK_PROJECT`, when set, must agree, so a
  /// variable set for another job never sends a file to the wrong project.
  pub fn agrees(&self, file: &Path, declared: &str) -> anyhow::Result<()> {
    match self.project.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
      Some(named) if named != declared => Err(
        Failure::new(
          "invalid",
          format!(
            "{} declares project {declared}, but --project or FERRICHECK_PROJECT names {named}",
            file.display()
          ),
        )
        .into(),
      ),
      _ => Ok(()),
    }
  }
}

/// The `project` a declaration names, when the file exists.
pub fn in_declaration(file: &Path) -> anyhow::Result<Option<String>> {
  let text = match std::fs::read_to_string(file) {
    Ok(text) => text,
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
    Err(error) => return Err(anyhow::Error::from(error).context(format!("reading {}", file.display()))),
  };
  let table: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
  match table.get("project") {
    None => Ok(None),
    Some(toml::Value::String(project)) => Ok(Some(project.clone())),
    Some(_) => anyhow::bail!("{}: project is a project's slug", file.display()),
  }
}

/// The error for a command that names no project, with the ones it could.
async fn none_named(remote: &Remote) -> Failure {
  let slugs: Vec<String> = match remote.send(Method::GET, "projects", None).await {
    Ok(projects) => projects
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|project| project["slug"].as_str().map(str::to_owned))
      .collect(),
    Err(_) => Vec::new(),
  };
  let reach = if slugs.is_empty() {
    "These credentials reach no project.".to_owned()
  } else {
    format!("These credentials reach: {}.", slugs.join(", "))
  };
  Failure::new(
    "invalid",
    format!("name the project with --project, FERRICHECK_PROJECT or project in {DECLARATION}. {reach}"),
  )
  .with_data(json!({ "projects": slugs }))
}

/// The API path of `rest` in `project`.
#[must_use]
pub fn path(project: &str, rest: &str) -> String {
  if rest.is_empty() {
    format!("projects/{project}")
  } else {
    format!("projects/{project}/{rest}")
  }
}

#[derive(Debug, clap::Args)]
pub struct ProjectsArgs {
  #[command(subcommand)]
  command: ProjectsCommand,
}

#[derive(Debug, clap::Subcommand)]
enum ProjectsCommand {
  /// List the projects the credentials reach, with the role held in each
  /// and what each holds.
  #[command(after_help = "Examples:
  ferricheck projects list
  ferricheck projects list --output json")]
  List(ListArgs),
  /// One project: its description, default access, role and counts.
  #[command(after_help = "Examples:
  ferricheck projects show storefront")]
  Show(ShowArgs),
  /// Create a project; whoever creates one becomes its admin.
  #[command(after_help = "Examples:
  ferricheck projects create Storefront
  ferricheck projects create 'Payments API' --slug payments --description 'Card and wallet checkout'")]
  Create(CreateArgs),
  /// Rename a project, give it a new slug, or change its description. The
  /// old slug stays the project's: URLs, deploy files and CI jobs naming it
  /// keep working, with a warning, until an admin releases it in the web
  /// app's project settings.
  #[command(after_help = "Examples:
  ferricheck projects rename storefront --name 'Online store'
  ferricheck projects rename storefront --slug store")]
  Rename(RenameArgs),
  /// Archive a project: its checks pause, nothing in it runs, deploys and
  /// its tunnels and CI trust policies are refused, and every page reads
  /// only. Its history stays.
  #[command(after_help = "Examples:
  ferricheck projects archive storefront")]
  Archive(OneProject),
  /// Bring an archived project back, resuming the checks archiving paused.
  #[command(after_help = "Examples:
  ferricheck projects unarchive storefront")]
  Unarchive(OneProject),
  /// Delete a project. It can be restored for 30 days, then it is purged
  /// with its runs and artifacts. Without --yes, prints what goes and
  /// changes nothing.
  #[command(after_help = "Examples:
  ferricheck projects delete storefront
  ferricheck projects delete storefront --yes")]
  Delete(DeleteArgs),
  /// Restore a deleted project, by its slug or id; `projects list
  /// --deleted` lists them. One whose slug another project took since
  /// needs --slug.
  #[command(after_help = "Examples:
  ferricheck projects restore storefront
  ferricheck projects restore storefront --slug storefront-old")]
  Restore(RestoreArgs),
}

#[derive(Debug, clap::Args)]
struct OneProject {
  /// The project's slug.
  project: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct DeleteArgs {
  /// The project's slug.
  project: String,
  /// Delete it; without this, print what deleting it takes and stop.
  #[arg(long)]
  yes: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RestoreArgs {
  /// The deleted project's slug or id.
  project: String,
  /// The slug to come back under, when another project took its own.
  #[arg(long)]
  slug: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  /// The deleted projects these credentials may restore, instead.
  #[arg(long)]
  deleted: bool,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct ShowArgs {
  /// The project's slug.
  project: String,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct CreateArgs {
  /// What people call it.
  name: String,
  /// Made from the name when left out.
  #[arg(long)]
  slug: Option<String>,
  #[arg(long)]
  description: Option<String>,
  /// What everyone in the organization gets: `member`, `viewer`, `admin`
  /// or `none` (only people added).
  #[arg(long, value_name = "ACCESS")]
  default_access: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

#[derive(Debug, clap::Args)]
struct RenameArgs {
  /// The project's slug now.
  project: String,
  #[arg(long)]
  name: Option<String>,
  #[arg(long)]
  slug: Option<String>,
  #[arg(long)]
  description: Option<String>,
  #[command(flatten)]
  remote: Remote,
}

pub async fn run(args: ProjectsArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    ProjectsCommand::List(args) if args.deleted => list_deleted(&args.remote, out).await,
    ProjectsCommand::List(args) => list(&args.remote, out).await,
    ProjectsCommand::Show(args) => show(args, out).await,
    ProjectsCommand::Create(args) => create(args, out).await,
    ProjectsCommand::Rename(args) => rename(args, out).await,
    ProjectsCommand::Archive(args) => archive(args, true, out).await,
    ProjectsCommand::Unarchive(args) => archive(args, false, out).await,
    ProjectsCommand::Delete(args) => delete(args, out).await,
    ProjectsCommand::Restore(args) => restore(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

fn count(project: &Value, field: &str) -> String {
  project["counts"][field].as_i64().unwrap_or(0).to_string()
}

async fn list(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let projects = remote.send(Method::GET, "projects", None).await?;
  let rows: Vec<Vec<String>> = projects
    .as_array()
    .into_iter()
    .flatten()
    .map(|project| {
      let status = if project["archivedAt"].is_string() {
        "archived".to_owned()
      } else {
        text(&project["status"])
      };
      vec![
        text(&project["slug"]),
        text(&project["name"]),
        status,
        text(&project["role"]),
        count(project, "checks"),
        count(project, "failingChecks"),
        count(project, "openIncidents"),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("These credentials reach no project.");
  } else {
    out.line(table(
      &["SLUG", "NAME", "STATUS", "ROLE", "CHECKS", "FAILING", "INCIDENTS"],
      &rows,
    ));
  }
  Ok(projects)
}

async fn show(args: ShowArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.remote.send(Method::GET, &path(&args.project, ""), None).await?;
  describe(&project, out);
  Ok(project)
}

fn describe(project: &Value, out: Output) {
  let mut lines = vec![
    format!("{} ({})", text(&project["name"]), text(&project["slug"])),
    text(&project["url"]),
  ];
  if let Some(at) = project["archivedAt"].as_str() {
    let by = project["archivedBy"]
      .as_str()
      .map(|by| format!(" by {by}"))
      .unwrap_or_default();
    lines.push(format!("Archived{by} on {at}: nothing in it runs or changes."));
  }
  let aliases: Vec<&str> = project["aliases"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|alias| alias["slug"].as_str())
    .collect();
  if !aliases.is_empty() {
    lines.push(format!("Also answers to: {}.", aliases.join(", ")));
  }
  if let Some(description) = project["description"].as_str().filter(|d| !d.is_empty()) {
    lines.push(description.to_owned());
  }
  lines.push(format!(
    "Your role: {}. Default access: {}.",
    text(&project["role"]),
    text(&project["defaultAccess"])
  ));
  lines.push(format!(
    "{} checks, {} failing, {} open incidents, {} environments, {} tunnels.",
    count(project, "checks"),
    count(project, "failingChecks"),
    count(project, "openIncidents"),
    count(project, "environments"),
    count(project, "tunnels"),
  ));
  out.line(lines.join("\n"));
}

async fn create(args: CreateArgs, out: Output) -> anyhow::Result<Value> {
  let mut body = json!({ "name": args.name, "slug": args.slug, "description": args.description.unwrap_or_default() });
  if let Some(access) = args.default_access {
    body["defaultAccess"] = Value::String(access);
  }
  let project = args.remote.send(Method::POST, "projects", Some(&body)).await?;
  out.line(format!("Created project {}.", text(&project["slug"])));
  describe(&project, out);
  Ok(project)
}

async fn rename(args: RenameArgs, out: Output) -> anyhow::Result<Value> {
  if args.name.is_none() && args.slug.is_none() && args.description.is_none() {
    return Err(Failure::new("invalid", "give --name, --slug or --description").into());
  }
  let body = json!({ "name": args.name, "slug": args.slug, "description": args.description });
  let project = args
    .remote
    .send(Method::PATCH, &path(&args.project, ""), Some(&body))
    .await?;
  let slug = text(&project["slug"]);
  if slug != args.project {
    out.line(format!(
      "{} is now {slug}. {} keeps working, with a warning, until an admin releases it; update \
       FERRICHECK_PROJECT, --project and {DECLARATION} files that name it.",
      args.project, args.project
    ));
  }
  describe(&project, out);
  Ok(project)
}

async fn archive(args: OneProject, archive: bool, out: Output) -> anyhow::Result<Value> {
  let action = if archive { "archive" } else { "unarchive" };
  let project = args
    .remote
    .send(Method::POST, &path(&args.project, action), Some(&json!({})))
    .await?;
  out.line(if archive {
    format!(
      "Archived {}: its checks are paused and nothing in it runs.",
      text(&project["slug"])
    )
  } else {
    format!(
      "Brought {} back: the checks archiving paused run again.",
      text(&project["slug"])
    )
  });
  Ok(project)
}

async fn delete(args: DeleteArgs, out: Output) -> anyhow::Result<Value> {
  if !args.yes {
    let impact = args
      .remote
      .send(Method::GET, &path(&args.project, "impact"), None)
      .await?;
    let n = |field: &str| impact[field].as_i64().unwrap_or(0);
    out.line(format!(
      "Deleting {} takes {} checks with {} runs and {} incidents, {} suite runs, {} sessions and recordings, \
       {} environments, {} values, {} tunnels, {} browser files and {} baselines.",
      args.project,
      n("checks"),
      n("runs"),
      n("incidents"),
      n("suiteRuns"),
      n("sessions") + n("recordings"),
      n("environments"),
      n("values"),
      n("tunnels"),
      n("browserFiles"),
      n("baselines"),
    ));
    for component in impact["statusPageComponents"].as_array().into_iter().flatten() {
      out.line(format!(
        "- {} disappears from the status page {}",
        text(&component["name"]),
        text(&component["statusPage"])
      ));
    }
    for person in impact["people"].as_array().into_iter().flatten() {
      out.line(format!("- {} reaches no other project", text(&person["email"])));
    }
    for key in impact["keys"].as_array().into_iter().flatten() {
      out.line(format!("- API key {} reaches no other project", text(&key["name"])));
    }
    out.line(format!(
      "It can be restored for {} days. Nothing was changed.",
      n("restoreDays")
    ));
    return Err(
      Failure {
        exit: CONFIRMATION_EXIT,
        ..Failure::new(
          "confirmation_required",
          format!("run ferricheck projects delete {} --yes to delete it", args.project),
        )
        .with_data(json!({ "status": "confirmation_required", "plan": impact }))
      }
      .into(),
    );
  }
  let deleted = args.remote.send(Method::DELETE, &path(&args.project, ""), None).await?;
  out.line(format!(
    "Deleted {}. Restore it with `ferricheck projects restore {}` until {}.",
    text(&deleted["slug"]),
    text(&deleted["slug"]),
    text(&deleted["purgeAt"]),
  ));
  Ok(deleted)
}

async fn list_deleted(remote: &Remote, out: Output) -> anyhow::Result<Value> {
  let deleted = remote.send(Method::GET, "deleted-projects", None).await?;
  let rows: Vec<Vec<String>> = deleted
    .as_array()
    .into_iter()
    .flatten()
    .map(|project| {
      vec![
        text(&project["slug"]),
        text(&project["name"]),
        text(&project["deletedAt"]),
        text(&project["purgeAt"]),
        text(&project["id"]),
      ]
    })
    .collect();
  if rows.is_empty() {
    out.line("No deleted project these credentials may restore.");
  } else {
    out.line(table(&["SLUG", "NAME", "DELETED", "PURGED", "ID"], &rows));
  }
  Ok(deleted)
}

async fn restore(args: RestoreArgs, out: Output) -> anyhow::Result<Value> {
  let deleted = args.remote.send(Method::GET, "deleted-projects", None).await?;
  let named = args.project.trim();
  let found = deleted
    .as_array()
    .into_iter()
    .flatten()
    .find(|project| project["slug"] == named || project["id"] == named)
    .ok_or_else(|| {
      Failure::new(
        "not_found",
        format!("no deleted project {named} these credentials may restore"),
      )
    })?;
  let id = text(&found["id"]);
  let project = args
    .remote
    .send(
      Method::POST,
      &format!("deleted-projects/{id}/restore"),
      Some(&json!({ "slug": args.slug })),
    )
    .await?;
  out.line(format!("Restored {}.", text(&project["slug"])));
  describe(&project, out);
  Ok(project)
}

#[cfg(test)]
mod tests {
  use std::path::Path;

  use super::{ProjectArg, in_declaration, path};

  #[test]
  fn paths_are_under_the_project() {
    assert_eq!(path("storefront", "checks"), "projects/storefront/checks");
    assert_eq!(path("storefront", ""), "projects/storefront");
  }

  #[test]
  fn the_declaration_names_the_project() {
    let dir = std::env::temp_dir().join(format!("ferricheck-projects-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ferricheck.toml");
    assert_eq!(in_declaration(&file).unwrap(), None, "no file names nothing");
    std::fs::write(&file, "[[check]]\nkey = \"home\"\n").unwrap();
    assert_eq!(in_declaration(&file).unwrap(), None);
    std::fs::write(&file, "project = \"storefront\"\n").unwrap();
    assert_eq!(in_declaration(&file).unwrap().as_deref(), Some("storefront"));
    std::fs::write(&file, "project = 3\n").unwrap();
    assert!(in_declaration(&file).is_err());
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn a_named_project_must_match_the_file() {
    let file = Path::new("ferricheck.toml");
    let none = ProjectArg::default();
    assert!(none.agrees(file, "storefront").is_ok());
    let same = ProjectArg {
      project: Some("storefront".to_owned()),
    };
    assert!(same.agrees(file, "storefront").is_ok());
    let other = ProjectArg {
      project: Some("payments".to_owned()),
    };
    let error = other.agrees(file, "storefront").unwrap_err().to_string();
    assert!(error.contains("payments") && error.contains("storefront"), "{error}");
  }
}
