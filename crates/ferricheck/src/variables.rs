//! `ferricheck variables`: the values checks read as `{{NAME}}` or
//! `process.env.NAME`, plain or secret, at the organization, a project or
//! one of its environments. A secret's value is read from standard input or
//! another environment variable, never from the command line, where shell
//! history and process lists would keep it.

use std::io::Read as _;

use reqwest::Method;
use serde_json::{Value, json};

use crate::output::{Failure, Output, table};
use crate::projects::in_declaration;
use crate::remote::Remote;

#[derive(Debug, clap::Args)]
pub struct VariablesArgs {
  #[command(subcommand)]
  command: VariablesCommand,
}

#[derive(Debug, clap::Subcommand)]
enum VariablesCommand {
  /// List what a project's checks read, or the organization's own and every
  /// project's.
  #[command(after_help = "Examples:
  ferricheck variables list --project storefront
  ferricheck variables list --project storefront --environment production
  ferricheck variables list --organization --kind secret")]
  List(ListArgs),
  /// Set a variable, creating it when the scope has none of that name. A
  /// new value of an existing one is a new version.
  #[command(after_help = "Examples:
  ferricheck variables set BASE_URL https://staging.example.com --project web --environment staging
  printf %s \"$TOKEN\" | ferricheck variables set API_TOKEN --secret --project web
  ferricheck variables set API_TOKEN --secret --from-env CI_API_TOKEN --organization
  ferricheck variables set STRIPE_KEY --store vault-prod --reference web/stripe#api_key --project web")]
  Set(SetArgs),
  /// Delete a variable. Refused while checks read it and nothing broader
  /// defines the name; with a broader value, only with --fallback.
  #[command(after_help = "Examples:
  ferricheck variables unset BASE_URL --project web --environment staging --fallback")]
  Unset(UnsetArgs),
  /// What reads a variable: checks, private locations and recent suite
  /// runs, with its versions.
  #[command(after_help = "Examples:
  ferricheck variables usage API_TOKEN --project web")]
  Usage(TargetArgs),
}

/// Which variables a command works on: the organization's own, or a
/// project's and one of its environments'.
#[derive(Debug, Clone, clap::Args)]
struct ScopeArgs {
  /// The project, by slug. Without it, `FERRICHECK_PROJECT`, then the
  /// `project` of ./ferricheck.toml, then the organization's own.
  #[arg(long, env = "FERRICHECK_PROJECT", conflicts_with = "organization")]
  project: Option<String>,
  /// The organization's own variables, which every project reads, even
  /// where a project is named by the environment or ./ferricheck.toml.
  #[arg(long)]
  organization: bool,
  #[command(flatten)]
  remote: Remote,
}

impl ScopeArgs {
  /// The project named, or none for the organization's own.
  fn project(&self) -> anyhow::Result<Option<String>> {
    if self.organization {
      return Ok(None);
    }
    if let Some(project) = self.project.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
      return Ok(Some(project.to_owned()));
    }
    in_declaration(std::path::Path::new(crate::projects::DECLARATION))
  }

  fn base(project: Option<&str>) -> String {
    project.map_or_else(String::new, |project| format!("projects/{project}/"))
  }
}

#[derive(Debug, clap::Args)]
struct ListArgs {
  #[command(flatten)]
  scope: ScopeArgs,
  /// With a project: only what checks in this environment read.
  #[arg(long)]
  environment: Option<String>,
  /// Only plain variables or only secrets.
  #[arg(long, value_parser = ["plain", "secret"])]
  kind: Option<String>,
}

#[derive(Debug, clap::Args)]
struct SetArgs {
  /// `UPPER_SNAKE_CASE`.
  name: String,
  /// A plain variable's value. Without it, the value is read from standard
  /// input. A secret's value is never taken here.
  value: Option<String>,
  /// Make it a secret: sealed, never shown again, and redacted from every
  /// result.
  #[arg(long)]
  secret: bool,
  /// Take the value from this environment variable of the shell.
  #[arg(long, value_name = "NAME", conflicts_with = "value")]
  from_env: Option<String>,
  /// Make it a secret read from this store of the organization's when a
  /// run needs it, rather than a value kept here.
  #[arg(long, value_name = "STORE", requires = "reference", conflicts_with_all = ["value", "from_env"])]
  store: Option<String>,
  /// Where in `--store` the value is, such as `web/stripe#api_key`.
  #[arg(long, requires = "store")]
  reference: Option<String>,
  /// With a project: one of its environments, whose checks read this over
  /// the project's value.
  #[arg(long)]
  environment: Option<String>,
  #[command(flatten)]
  scope: ScopeArgs,
}

#[derive(Debug, clap::Args)]
struct TargetArgs {
  name: String,
  /// With a project: the environment it belongs to.
  #[arg(long)]
  environment: Option<String>,
  #[command(flatten)]
  scope: ScopeArgs,
}

#[derive(Debug, clap::Args)]
struct UnsetArgs {
  #[command(flatten)]
  target: TargetArgs,
  /// Accept that the checks reading it read a broader value of the name
  /// instead.
  #[arg(long)]
  fallback: bool,
}

pub async fn run(args: VariablesArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    VariablesCommand::List(args) => list(args, out).await,
    VariablesCommand::Set(args) => set(args, out).await,
    VariablesCommand::Unset(args) => unset(args, out).await,
    VariablesCommand::Usage(args) => usage(args, out).await,
  }
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or("-").to_owned()
}

/// Where a variable is defined, as a person reads it.
fn scope_of(variable: &Value) -> String {
  match variable["level"].as_str() {
    Some("environment") => format!(
      "{} · {}",
      text(&variable["projectSlug"]),
      text(&variable["environment"])
    ),
    Some("project") => text(&variable["projectSlug"]),
    _ => "organization".to_owned(),
  }
}

/// A plain value, or a secret's version.
fn shown(variable: &Value) -> String {
  if variable["kind"] == "secret" {
    format!("secret, version {}", variable["version"])
  } else {
    let value = text(&variable["value"]);
    if value.chars().count() > 60 {
      format!("{}…", value.chars().take(59).collect::<String>())
    } else {
      value
    }
  }
}

async fn list(args: ListArgs, out: Output) -> anyhow::Result<Value> {
  let project = args.scope.project()?;
  let remote = &args.scope.remote;
  let mut query = url::form_urlencoded::Serializer::new(String::new());
  if let Some(environment) = args.environment.as_deref().filter(|_| project.is_some()) {
    query.append_pair("environment", environment);
  }
  if project.is_none() {
    query.append_pair("limit", "200");
  }
  let query = query.finish();
  let listed = remote
    .send(
      Method::GET,
      &format!(
        "{}variables{}{query}",
        ScopeArgs::base(project.as_deref()),
        if query.is_empty() { "" } else { "?" }
      ),
      None,
    )
    .await?;
  let rows: Vec<Value> = listed
    .get("items")
    .unwrap_or(&listed)
    .as_array()
    .into_iter()
    .flatten()
    .filter(|variable| args.kind.as_deref().is_none_or(|kind| variable["kind"] == kind))
    .cloned()
    .collect();
  if rows.is_empty() {
    out.line("No variables.");
  } else {
    let lines: Vec<Vec<String>> = rows
      .iter()
      .map(|variable| {
        vec![
          text(&variable["name"]),
          shown(variable),
          scope_of(variable),
          variable["usedBy"].as_i64().unwrap_or(0).to_string(),
          match variable["hiddenBy"]["level"].as_str() {
            Some("environment") => format!("by {}", text(&variable["hiddenBy"]["environment"])),
            Some(level) => format!("by the {level}"),
            None => String::new(),
          },
        ]
      })
      .collect();
    out.line(table(&["NAME", "VALUE", "SCOPE", "CHECKS", "HIDDEN"], &lines));
  }
  Ok(Value::Array(rows))
}

/// The environment's id in `project`.
async fn environment_id(remote: &Remote, project: &str, name: &str) -> anyhow::Result<String> {
  let environments = remote.every(&format!("projects/{project}/environments")).await?;
  environments
    .as_array()
    .into_iter()
    .flatten()
    .find(|environment| environment["name"] == name)
    .and_then(|environment| environment["id"].as_str())
    .map(str::to_owned)
    .ok_or_else(|| Failure::new("not_found", format!("project {project} has no environment {name}")).into())
}

/// The variable of `name` defined exactly at the named scope.
async fn find(
  scope: &ScopeArgs,
  environment: Option<&str>,
  name: &str,
) -> anyhow::Result<(Option<String>, Option<Value>)> {
  let project = scope.project()?;
  if environment.is_some() && project.is_none() {
    return Err(Failure::new("invalid", "an environment belongs to a project; name it with --project").into());
  }
  let path = match &project {
    Some(project) => format!("projects/{project}/variables"),
    None => format!(
      "variables?limit=200&q={}",
      url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>()
    ),
  };
  let listed = if project.is_some() {
    scope.remote.every(&path).await?
  } else {
    scope.remote.send(Method::GET, &path, None).await?
  };
  let level = match (&project, environment) {
    (Some(_), Some(_)) => "environment",
    (Some(_), None) => "project",
    (None, _) => "organization",
  };
  let found = listed
    .get("items")
    .unwrap_or(&listed)
    .as_array()
    .into_iter()
    .flatten()
    .find(|variable| {
      variable["name"] == name && variable["level"] == level && variable["environment"].as_str() == environment
    })
    .cloned();
  Ok((project, found))
}

/// The value to set: the argument, another environment variable, or
/// standard input with its last line break dropped.
fn value_of(args: &SetArgs) -> anyhow::Result<String> {
  if let Some(name) = &args.from_env {
    return std::env::var(name).map_err(|_| Failure::new("invalid", format!("{name} is not set")).into());
  }
  if let Some(value) = &args.value {
    if args.secret {
      return Err(
        Failure::new(
          "invalid",
          "a secret's value is read from standard input or --from-env, never from the command line",
        )
        .into(),
      );
    }
    return Ok(value.clone());
  }
  let mut value = String::new();
  std::io::stdin().read_to_string(&mut value)?;
  let value = value.strip_suffix('\n').unwrap_or(&value);
  Ok(value.strip_suffix('\r').unwrap_or(value).to_owned())
}

async fn set(args: SetArgs, out: Output) -> anyhow::Result<Value> {
  let value = if args.store.is_some() {
    String::new()
  } else {
    value_of(&args)?
  };
  let kind = if args.secret || args.store.is_some() {
    "secret"
  } else {
    "plain"
  };
  let (project, existing) = find(&args.scope, args.environment.as_deref(), &args.name).await?;
  let base = ScopeArgs::base(project.as_deref());
  let remote = &args.scope.remote;
  let saved = if let Some(variable) = existing {
    let id = text(&variable["id"]);
    remote
      .send(
        Method::PATCH,
        &format!("{base}variables/{id}"),
        Some(&json!({ "value": value, "kind": kind, "store": args.store, "reference": args.reference })),
      )
      .await?
  } else {
    let environment = match (&project, &args.environment) {
      (Some(project), Some(environment)) => Some(environment_id(remote, project, environment).await?),
      _ => None,
    };
    remote
      .send(
        Method::POST,
        &format!("{base}variables"),
        Some(
          &json!({ "name": args.name, "kind": kind, "value": value, "store": args.store,
                      "reference": args.reference, "environmentId": environment }),
        ),
      )
      .await?
  };
  out.line(format!(
    "Set {} ({}, version {}) in {}.",
    text(&saved["name"]),
    text(&saved["kind"]),
    saved["version"],
    scope_of(&saved)
  ));
  Ok(saved)
}

async fn target(args: &TargetArgs) -> anyhow::Result<(String, Value)> {
  let (project, found) = find(&args.scope, args.environment.as_deref(), &args.name).await?;
  let found = found.ok_or_else(|| Failure::new("not_found", format!("there is no variable {} there", args.name)))?;
  Ok((ScopeArgs::base(project.as_deref()), found))
}

async fn unset(args: UnsetArgs, out: Output) -> anyhow::Result<Value> {
  let (base, variable) = target(&args.target).await?;
  let id = text(&variable["id"]);
  args
    .target
    .scope
    .remote
    .send(
      Method::DELETE,
      &format!("{base}variables/{id}?fallback={}", args.fallback),
      None,
    )
    .await?;
  out.line(format!(
    "Deleted {} from {}.",
    text(&variable["name"]),
    scope_of(&variable)
  ));
  Ok(variable)
}

async fn usage(args: TargetArgs, out: Output) -> anyhow::Result<Value> {
  let (base, variable) = target(&args).await?;
  let id = text(&variable["id"]);
  let detail = args
    .scope
    .remote
    .send(Method::GET, &format!("{base}variables/{id}"), None)
    .await?;
  out.line(format!(
    "{} in {}: {}",
    text(&detail["name"]),
    scope_of(&detail),
    shown(&detail)
  ));
  let checks: Vec<Vec<String>> = detail["checks"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|check| {
      vec![
        text(&check["name"]),
        text(&check["projectSlug"]),
        check["environment"].as_str().unwrap_or("").to_owned(),
      ]
    })
    .collect();
  if checks.is_empty() {
    out.line("No check reads it.");
  } else {
    out.line(table(&["CHECK", "PROJECT", "ENVIRONMENT"], &checks));
  }
  for location in detail["locations"].as_array().into_iter().flatten() {
    out.line(format!(
      "The location {} names it in its TLS defaults.",
      text(&location["name"])
    ));
  }
  let runs = detail["suiteRuns"].as_array().map_or(0, Vec::len);
  if runs > 0 {
    out.line(format!("{runs} suite runs of the last 30 days asked for it."));
  }
  Ok(detail)
}
