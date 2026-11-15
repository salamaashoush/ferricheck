//! A binary's commands as data, read from its clap definitions so they
//! describe the binary that prints them. `ferricheck skills` renders its
//! Markdown from this, and the docs render their command references from
//! the JSON each binary's `reference cli` prints (`just reference` writes it
//! into the web app, and CI fails when the committed copy is stale).

use clap::Command;
use serde::Serialize;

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
  /// The words after the binary's name: `["projects", "create"]`.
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

/// The binary a reference is of: its name, and the options its root gives
/// every command, which the reference lists once.
struct Root {
  binary: String,
  global: Vec<String>,
}

fn command(command: &mut Command, root: &Root, path: &[String], operating: bool) -> CommandDoc {
  let path: Vec<String> = path.iter().cloned().chain([command.get_name().to_owned()]).collect();
  let usage = command
    .render_usage()
    .to_string()
    .trim_start_matches("Usage:")
    .trim()
    .replacen(
      command.get_bin_name().unwrap_or(command.get_name()),
      &format!("{} {}", root.binary, path.join(" ")),
      1,
    );
  let args = command
    .get_arguments()
    .filter(|arg| {
      let id = arg.get_id().as_str();
      !arg.is_hide_set() && !root.global.iter().any(|global| global == id) && !matches!(id, "help" | "version")
    })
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
        .map(|sub| self::command(sub, root, &path, operating))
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

/// Every visible command, in the order `--help` lists them; those named in
/// `operating` run ferricheck rather than drive it.
#[must_use]
pub fn cli_reference(cli: &Command, operating: &[&str]) -> Cli {
  let mut cli = cli.clone();
  cli.build();
  let global: Vec<&clap::Arg> = cli
    .get_arguments()
    .filter(|arg| arg.is_global_set() && !arg.is_hide_set())
    .collect();
  let root = Root {
    binary: cli.get_name().to_owned(),
    global: global.iter().map(|arg| arg.get_id().to_string()).collect(),
  };
  let global = global.into_iter().map(arg).collect();
  let names: Vec<String> = cli
    .get_subcommands()
    .filter(|sub| sub.get_name() != "help" && !sub.is_hide_set())
    .map(|sub| sub.get_name().to_owned())
    .collect();
  let commands = names
    .iter()
    .filter_map(|name| {
      let operating = operating.contains(&name.as_str());
      cli
        .find_subcommand_mut(name)
        .map(|sub| command(sub, &root, &[], operating))
    })
    .collect();
  Cli { global, commands }
}
