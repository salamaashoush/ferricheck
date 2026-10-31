//! `ferricheck projects`, and how every project command finds its project:
//! `--project`, then `FERRICHECK_PROJECT`, then `project` in the
//! `ferricheck.toml` of the working directory. None of them is an error
//! naming the projects the credentials reach, rather than a guess.

use std::path::Path;

use anyhow::Context;
use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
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
  /// Rename a project, give it a new slug, or change its description. A
  /// new slug changes every URL, deploy file and CI job that names it.
  #[command(after_help = "Examples:
  ferricheck projects rename storefront --name 'Online store'
  ferricheck projects rename storefront --slug store")]
  Rename(RenameArgs),
}

#[derive(Debug, clap::Args)]
struct ListArgs {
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
    ProjectsCommand::List(args) => list(&args.remote, out).await,
    ProjectsCommand::Show(args) => show(args, out).await,
    ProjectsCommand::Create(args) => create(args, out).await,
    ProjectsCommand::Rename(args) => rename(args, out).await,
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
      vec![
        text(&project["slug"]),
        text(&project["name"]),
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
      &["SLUG", "NAME", "ROLE", "CHECKS", "FAILING", "INCIDENTS"],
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
      "{} is now {slug}. Update FERRICHECK_PROJECT, --project and {DECLARATION} files that name {}.",
      args.project, args.project
    ));
  }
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
