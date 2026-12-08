//! `ferricheck-server reference`: this binary's commands and the MCP tools
//! as JSON, for the docs' operator reference and MCP reference (`just
//! reference` writes them into the web app, and CI fails when the committed
//! copy is stale). The `ferricheck` CLI reads the MCP tools from that copy.

use clap::Command;
use ferricheck_cli_common::output;
use serde_json::Value;

/// Commands that run the control plane rather than act on it once.
pub const OPERATING: [&str; 2] = ["serve", "gateway"];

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
}

pub fn run(args: &ReferenceArgs, cli: &Command) -> anyhow::Result<Value> {
  let value = match args.part {
    Part::Cli => serde_json::to_value(ferricheck_cli_common::reference::cli_reference(cli, &OPERATING))?,
    Part::Mcp => serde_json::to_value(ferricheck_server::mcp::reference())?,
  };
  output::print(format_args!("{}\n", serde_json::to_string_pretty(&value)?));
  Ok(Value::Null)
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory;

  #[test]
  fn the_operator_reference_names_this_binary() {
    let reference = ferricheck_cli_common::reference::cli_reference(&crate::Cli::command(), &super::OPERATING);
    let names: Vec<&str> = reference.commands.iter().map(|c| c.path[0].as_str()).collect();
    assert_eq!(
      names,
      [
        "serve",
        "gateway",
        "migrate",
        "keys",
        "operator",
        "openapi",
        "healthcheck"
      ]
    );
    let operator = reference.commands.iter().find(|c| c.path == ["operator"]).unwrap();
    for command in std::iter::once(operator).chain(&operator.subcommands) {
      assert!(
        command.args.iter().any(|a| a.name == "--database-url"),
        "{:?} names the database it runs against",
        command.path
      );
    }
    assert!(
      operator.args.iter().all(|a| a.name != "--output"),
      "the options every command takes are listed once"
    );
    let serve = &reference.commands[0];
    assert!(
      serve.operating && serve.usage.starts_with("ferricheck-server serve"),
      "{}",
      serve.usage
    );
    assert!(
      reference
        .commands
        .iter()
        .flat_map(|c| c.examples.iter().chain(c.subcommands.iter().flat_map(|s| &s.examples)))
        .all(|example| example.contains("ferricheck-server ")),
      "every example runs this binary"
    );
  }
}
