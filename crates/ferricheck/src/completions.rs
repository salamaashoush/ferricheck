//! `ferricheck completions <shell>`: prints shell completion scripts for
//! `bash`, `zsh`, `fish`, `powershell`, and `elvish`.

use clap::Command;
use clap_complete::{Shell, generate};
use serde_json::{Value, json};

use crate::output::Output;

#[derive(Debug, clap::Args)]
pub struct CompletionsArgs {
  /// Target shell to generate completions for.
  #[arg(value_enum)]
  pub shell: Shell,
}

/// Renders the completion script for `shell` into a string.
#[must_use]
pub fn render(shell: Shell, command: &Command) -> String {
  let mut cmd = command.clone();
  let mut buf = Vec::new();
  generate(shell, &mut cmd, "ferricheck", &mut buf);
  String::from_utf8_lossy(&buf).into_owned()
}

pub fn run(args: &CompletionsArgs, command: &Command, out: Output) -> Value {
  let script = render(args.shell, command);
  if out.human() {
    crate::output::print(format_args!("{script}"));
    return Value::Null;
  }
  json!({
    "shell": args.shell.to_string(),
    "script": script,
  })
}

#[cfg(test)]
mod tests {
  use clap::CommandFactory as _;
  use clap_complete::Shell;

  use super::render;
  use crate::Cli;

  #[test]
  fn generates_non_empty_completions_for_all_supported_shells() {
    let command = Cli::command();
    for shell in [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::PowerShell, Shell::Elvish] {
      let script = render(shell, &command);
      assert!(!script.is_empty(), "{shell} completions should not be empty");
      assert!(
        script.contains("ferricheck"),
        "{shell} completions should mention ferricheck"
      );
    }
  }
}
