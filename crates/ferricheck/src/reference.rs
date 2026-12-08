//! `ferricheck reference`: the CLI's commands, and `ferricheck.toml` as a
//! JSON Schema, for the docs' references (`just reference` writes them into
//! the web app, and CI fails when the committed copy is stale). The MCP
//! tools' reference is the control plane's (`ferricheck-server reference
//! mcp`); the CLI reads the committed copy of it ([`tools`]).

use std::path::PathBuf;

use anyhow::Context as _;
use clap::Command;
use ferricheck_core::tool_doc::ToolDoc;
use serde_json::Value;

/// Commands that run ferricheck itself rather than drive it; operator daemons
/// now live in `ferricheck-runner` and `ferricheck-tunnel`.
pub const OPERATING: [&str; 0] = [];

/// The MCP tools as `ferricheck-server reference mcp` printed them for the
/// docs, so `ferricheck skills` describes the control plane of its release.
const TOOLS: &str = include_str!("../../../web/src/docs/reference/mcp.json");

#[derive(Debug, clap::Args)]
pub struct ReferenceArgs {
  #[arg(value_enum)]
  part: Part,
  /// The API's `OpenAPI` document (`ferricheck-server openapi`), which
  /// `file` takes the checks' schema from.
  #[arg(long, value_name = "FILE", required_if_eq("part", "file"))]
  openapi: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Part {
  /// Every command with its arguments and examples.
  Cli,
  /// `ferricheck.toml` as a JSON Schema.
  File,
}

pub fn run(args: &ReferenceArgs, cli: &Command) -> anyhow::Result<Value> {
  let value = match args.part {
    Part::Cli => serde_json::to_value(cli_reference(cli))?,
    Part::File => {
      let path = args.openapi.as_ref().context("--openapi names the API's document")?;
      let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
      crate::deploy::file_schema(&serde_json::from_str(&text)?)?
    },
  };
  crate::output::print(format_args!("{}\n", serde_json::to_string_pretty(&value)?));
  Ok(Value::Null)
}

#[must_use]
pub fn cli_reference(cli: &Command) -> ferricheck_cli_common::reference::Cli {
  ferricheck_cli_common::reference::cli_reference(cli, &OPERATING)
}

/// Every MCP tool of the control plane this CLI was released with.
pub fn tools() -> anyhow::Result<Vec<ToolDoc>> {
  serde_json::from_str(TOOLS).context("reading the MCP tools' reference")
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory;

  use super::cli_reference;

  fn find<'a>(
    commands: &'a [ferricheck_cli_common::reference::CommandDoc],
    path: &[&str],
  ) -> &'a ferricheck_cli_common::reference::CommandDoc {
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
    assert!(!deploy.operating);
    assert!(!find(&reference.commands, &["completions"]).operating);
    assert!(!find(&reference.commands, &["upgrade"]).operating);
    assert!(
      reference
        .global
        .iter()
        .any(|a| a.name == "--output" && a.values.len() == 2)
    );
  }

  /// The tools the CLI describes are the control plane's, as the committed
  /// reference holds them: `just reference` writes it again when a tool
  /// changes.
  #[test]
  fn the_tools_are_the_control_planes() {
    assert_eq!(
      super::tools().unwrap(),
      ferricheck_server::mcp::reference(),
      "web/src/docs/reference/mcp.json is stale: run `just reference`"
    );
  }
}
