//! The CLI's commands and the MCP server's tools as data: read from the
//! clap definitions and `mcp::tools()`, so they describe the binary that
//! prints them. `ferricheck skills` renders its Markdown from this, and the
//! docs render their CLI and MCP references from the JSON
//! `ferricheck reference` prints (`just reference` writes it into the web
//! app, and CI fails when the committed copy is stale).

use clap::Command;
use rmcp::model::Tool;
use serde::Serialize;
use serde_json::Value;

/// Commands that run ferricheck itself rather than drive it; their many
/// server and runner options are listed in full only in the reference.
pub const OPERATING: [&str; 4] = ["serve", "runner", "migrate", "keys"];

#[derive(Debug, clap::Args)]
pub struct ReferenceArgs {
  #[arg(value_enum)]
  part: Part,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Part {
  /// Every command with its arguments and examples.
  Cli,
  /// Every MCP tool with its arguments, the route it calls and its scope.
  Mcp,
  /// `ferricheck.toml` as a JSON Schema.
  File,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cli {
  /// Options every command takes.
  pub global: Vec<Arg>,
  pub commands: Vec<CommandDoc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandDoc {
  /// The words after `ferricheck`: `["projects", "create"]`.
  pub path: Vec<String>,
  pub about: Option<String>,
  /// The full help, of which `about` is the first paragraph.
  pub long_about: Option<String>,
  pub usage: String,
  pub args: Vec<Arg>,
  /// The examples a command prints after its help.
  pub examples: Vec<String>,
  /// A command that runs ferricheck itself (a server, a runner) rather than
  /// driving it.
  pub operating: bool,
  pub subcommands: Vec<CommandDoc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Arg {
  /// `--file`, or `<ID>` for a positional argument.
  pub name: String,
  pub long: Option<String>,
  pub short: Option<char>,
  pub value: Option<String>,
  pub help: Option<String>,
  pub values: Vec<PossibleValue>,
  pub default: Option<String>,
  pub env: Option<String>,
  pub required: bool,
  pub repeated: bool,
  pub positional: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PossibleValue {
  pub name: String,
  pub help: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDoc {
  pub name: String,
  pub description: Option<String>,
  pub read_only: bool,
  pub destructive: bool,
  pub idempotent: bool,
  pub input_schema: Value,
  pub output_schema: Option<Value>,
  /// The API operation the tool calls, as `METHOD /path`.
  pub route: Option<String>,
  /// The scope an API key or agent needs for it; none when any may call it.
  pub scope: Option<String>,
}

pub fn run(args: &ReferenceArgs, cli: &Command) -> anyhow::Result<Value> {
  let value = match args.part {
    Part::Cli => serde_json::to_value(cli_reference(cli))?,
    Part::Mcp => serde_json::to_value(mcp_reference(&ferricheck_server::mcp::tools()))?,
    Part::File => crate::deploy::file_schema(&serde_json::to_value(ferricheck_server::api::openapi())?)?,
  };
  crate::output::print(format_args!("{}\n", serde_json::to_string_pretty(&value)?));
  Ok(Value::Null)
}

/// clap drops a doc comment's closing full stop; put it back so every help
/// is a sentence.
fn sentence(text: &str) -> String {
  let text = text.trim().replace('\n', " ");
  if text.ends_with(['.', ':', '?', '!']) || text.is_empty() {
    text
  } else {
    format!("{text}.")
  }
}

fn arg(arg: &clap::Arg) -> Arg {
  let id = arg.get_id().as_str();
  let positional = arg.is_positional();
  let takes_value = arg.get_action().takes_values();
  let value = takes_value.then(|| {
    arg
      .get_value_names()
      .and_then(|names| names.first())
      .map_or_else(|| id.to_uppercase(), ToString::to_string)
  });
  let name = match arg.get_long() {
    Some(long) => format!("--{long}"),
    None => format!("<{}>", value.clone().unwrap_or_else(|| id.to_uppercase())),
  };
  let values = if takes_value {
    arg
      .get_possible_values()
      .iter()
      .filter(|value| !value.is_hide_set())
      .map(|value| PossibleValue {
        name: value.get_name().to_owned(),
        help: value.get_help().map(|help| sentence(&help.to_string())),
      })
      .collect()
  } else {
    Vec::new()
  };
  let default: Vec<String> = arg
    .get_default_values()
    .iter()
    .map(|value| value.to_string_lossy().into_owned())
    .filter(|value| !value.is_empty() && value != "false")
    .collect();
  Arg {
    name,
    long: arg.get_long().map(ToOwned::to_owned),
    short: arg.get_short(),
    value,
    help: arg
      .get_long_help()
      .or_else(|| arg.get_help())
      .map(|help| sentence(&help.to_string())),
    values,
    default: (!default.is_empty()).then(|| default.join(" ")),
    env: arg.get_env().map(|env| env.to_string_lossy().into_owned()),
    required: arg.is_required_set(),
    repeated: matches!(arg.get_action(), clap::ArgAction::Append | clap::ArgAction::Count),
    positional,
  }
}

/// The examples after a command's help, one per line, the "Examples:"
/// heading left out.
fn examples(command: &Command) -> Vec<String> {
  command
    .get_after_help()
    .map(|text| {
      text
        .to_string()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "Examples:")
        .map(ToOwned::to_owned)
        .collect()
    })
    .unwrap_or_default()
}

fn command(command: &mut Command, path: &[String], operating: bool) -> CommandDoc {
  let path: Vec<String> = path.iter().cloned().chain([command.get_name().to_owned()]).collect();
  let usage = command
    .render_usage()
    .to_string()
    .trim_start_matches("Usage:")
    .trim()
    .replacen(
      command.get_bin_name().unwrap_or(command.get_name()),
      &format!("ferricheck {}", path.join(" ")),
      1,
    );
  let args = command
    .get_arguments()
    .filter(|arg| !arg.is_hide_set() && !arg.is_global_set() && !matches!(arg.get_id().as_str(), "help" | "version"))
    .map(arg)
    .collect();
  let about = command.get_about().map(|about| sentence(&about.to_string()));
  let long_about = command
    .get_long_about()
    .map(|about| about.to_string().trim().to_owned());
  let examples = examples(command);
  let names: Vec<String> = command
    .get_subcommands()
    .filter(|sub| sub.get_name() != "help" && !sub.is_hide_set())
    .map(|sub| sub.get_name().to_owned())
    .collect();
  let subcommands = names
    .iter()
    .filter_map(|name| {
      command
        .find_subcommand_mut(name)
        .map(|sub| self::command(sub, &path, operating))
    })
    .collect();
  CommandDoc {
    path,
    about,
    long_about,
    usage,
    args,
    examples,
    operating,
    subcommands,
  }
}

/// Every visible command, in the order `--help` lists them.
#[must_use]
pub fn cli_reference(cli: &Command) -> Cli {
  let mut cli = cli.clone();
  cli.build();
  let global = cli
    .get_arguments()
    .filter(|arg| arg.is_global_set() && !arg.is_hide_set())
    .map(arg)
    .collect();
  let names: Vec<String> = cli
    .get_subcommands()
    .filter(|sub| sub.get_name() != "help" && !sub.is_hide_set())
    .map(|sub| sub.get_name().to_owned())
    .collect();
  let commands = names
    .iter()
    .filter_map(|name| {
      let operating = OPERATING.contains(&name.as_str());
      cli.find_subcommand_mut(name).map(|sub| command(sub, &[], operating))
    })
    .collect();
  Cli { global, commands }
}

/// Every tool, with the route it calls and the scope that route needs.
#[must_use]
pub fn mcp_reference(tools: &[Tool]) -> Vec<ToolDoc> {
  tools
    .iter()
    .map(|tool| {
      let hints = tool.annotations.as_ref();
      let flag = |get: fn(&rmcp::model::ToolAnnotations) -> Option<bool>| hints.and_then(get);
      let route = ferricheck_server::mcp::tool_route(&tool.name);
      let scope = route.and_then(
        |(method, path)| match ferricheck_server::scopes::for_route(method, path) {
          Some(ferricheck_server::scopes::Need::Scope(scope)) => Some(scope.as_str().to_owned()),
          Some(ferricheck_server::scopes::Need::Nothing) => None,
          None => Some(ferricheck_server::scopes::Scope::Admin.as_str().to_owned()),
        },
      );
      let read_only = flag(|a| a.read_only_hint) == Some(true);
      ToolDoc {
        name: tool.name.to_string(),
        description: tool.description.as_ref().map(ToString::to_string),
        read_only,
        destructive: !read_only && flag(|a| a.destructive_hint) != Some(false),
        idempotent: flag(|a| a.idempotent_hint) == Some(true),
        input_schema: Value::Object((*tool.input_schema).clone()),
        output_schema: tool
          .output_schema
          .as_ref()
          .map(|schema| Value::Object((**schema).clone())),
        route: route.map(|(method, path)| format!("{method} {path}")),
        scope,
      }
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory;

  use super::{cli_reference, mcp_reference};

  fn find<'a>(commands: &'a [super::CommandDoc], path: &[&str]) -> &'a super::CommandDoc {
    let (first, rest) = path.split_first().unwrap();
    let found = commands
      .iter()
      .find(|c| c.path.last().map(String::as_str) == Some(*first))
      .unwrap();
    if rest.is_empty() {
      found
    } else {
      find(&found.subcommands, rest)
    }
  }

  #[test]
  fn the_cli_reference_is_what_clap_defines() {
    let cli = crate::Cli::command();
    let reference = cli_reference(&cli);
    let names: Vec<&str> = reference.commands.iter().map(|c| c.path[0].as_str()).collect();
    let defined: Vec<&str> = cli
      .get_subcommands()
      .map(clap::Command::get_name)
      .filter(|n| *n != "help")
      .collect();
    assert_eq!(
      names,
      defined
        .iter()
        .copied()
        .filter(|n| *n != "reference")
        .collect::<Vec<_>>()
    );

    let deploy = find(&reference.commands, &["deploy"]);
    assert!(deploy.usage.starts_with("ferricheck deploy"), "{}", deploy.usage);
    let dry_run = deploy.args.iter().find(|a| a.name == "--dry-run").unwrap();
    assert!(dry_run.help.as_deref().unwrap().ends_with('.'));
    assert!(!deploy.examples.is_empty() && deploy.examples.iter().all(|e| e.starts_with("ferricheck deploy")));

    let create = find(&reference.commands, &["projects", "create"]);
    assert_eq!(create.path, ["projects", "create"]);
    assert!(create.args.iter().any(|a| a.positional), "the project's name");
    assert!(find(&reference.commands, &["serve"]).operating);
    assert!(
      reference
        .global
        .iter()
        .any(|a| a.name == "--output" && a.values.len() == 2)
    );
  }

  #[test]
  fn every_tool_names_its_route_and_scope() {
    let tools = ferricheck_server::mcp::tools();
    let reference = mcp_reference(&tools);
    assert_eq!(reference.len(), tools.len());
    for tool in &reference {
      assert!(tool.route.is_some(), "{} names no route", tool.name);
    }
    let create = reference.iter().find(|t| t.name == "create_check").unwrap();
    assert_eq!(create.scope.as_deref(), Some("checks:write"));
    assert!(!create.read_only);
    assert!(reference.iter().find(|t| t.name == "list_checks").unwrap().read_only);
  }
}
