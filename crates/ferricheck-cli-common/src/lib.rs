//! What both binaries' command lines share: the options every command
//! takes, logging, how a command prints its outcome, and the reference the
//! docs render from each binary's commands.
// Every line for stdout goes through `output::print`, which ends quietly
// when the reader goes away; `println!` panics there.
#![deny(clippy::print_stdout)]

pub mod output;
pub mod reference;
pub mod telemetry;

use crate::output::{Format, Output};

/// Options every command of either binary takes.
#[derive(Debug, clap::Args)]
pub struct Global {
  /// Log as JSON lines, for log shippers.
  #[arg(long, env = "FERRICHECK_LOG_JSON", global = true, default_value_t = false)]
  pub log_json: bool,

  /// `json` prints one `{ ok, data, error }` document on stdout when the
  /// command ends, for scripts and agents; logs go to stderr.
  #[arg(long, env = "FERRICHECK_OUTPUT", global = true, value_enum, default_value_t = Format::Human)]
  pub output: Format,
}

impl Global {
  /// Starts logging as the options ask; the guard flushes it at exit.
  #[must_use]
  pub fn start(&self) -> (telemetry::Telemetry, Output) {
    let telemetry = telemetry::init(self.log_json, self.output == Format::Json);
    (telemetry, Output::new(self.output))
  }
}
