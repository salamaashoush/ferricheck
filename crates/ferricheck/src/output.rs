//! What a command prints. People get lines as things happen; scripts and
//! agents (`--output json`) get one document on stdout when the command
//! ends, always the same shape:
//!
//! ```json
//! { "ok": true, "data": { ... }, "error": null }
//! { "ok": false, "data": null, "error": { "code": "not_found", "message": "check not found" } }
//! ```
//!
//! The exit code is 0 on success, 2 when the command needs confirming
//! (`--yes`), 3 when `run` has no verdict (the platform could not run the
//! suite, or it was cancelled), and 1 for anything else.

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::remote::ApiFailure;

/// Writes `text` to stdout. A reader that went away (`ferricheck skills |
/// head`) ends the command quietly and successfully, as it would any other
/// Unix tool, where `println!` would panic.
pub fn print(text: impl std::fmt::Display) {
  let mut stdout = std::io::stdout().lock();
  let written = write!(stdout, "{text}").and_then(|()| stdout.flush());
  match written {
    Ok(()) => {},
    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
    Err(error) => {
      eprintln!("Error: writing to stdout: {error}");
      std::process::exit(1);
    },
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Format {
  /// Lines for people, as things happen.
  #[default]
  Human,
  /// One `{ ok, data, error }` document on stdout when the command ends.
  Json,
}

/// A command that ended without doing what was asked, with what it knows.
#[derive(Debug)]
pub struct Failure {
  pub code: &'static str,
  pub message: String,
  pub data: Option<Value>,
  pub exit: u8,
}

impl Failure {
  pub fn new(code: &'static str, message: impl Into<String>) -> Self {
    Self {
      code,
      message: message.into(),
      data: None,
      exit: 1,
    }
  }

  #[must_use]
  pub fn with_data(mut self, data: Value) -> Self {
    self.data = Some(data);
    self
  }
}

impl std::fmt::Display for Failure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for Failure {}

pub const CONFIRMATION_EXIT: u8 = 2;
/// A suite run without a verdict, so CI can tell "the grid failed" from
/// "your tests failed".
pub const NOT_JUDGED_EXIT: u8 = 3;

#[derive(Debug, Clone, Copy)]
pub struct Output {
  format: Format,
}

impl Output {
  #[must_use]
  pub const fn new(format: Format) -> Self {
    Self { format }
  }

  #[must_use]
  pub fn human(self) -> bool {
    self.format == Format::Human
  }

  /// A line for people; nothing under `--output json`.
  pub fn line(self, text: impl std::fmt::Display) {
    if self.human() {
      print(format_args!("{text}\n"));
    }
  }

  /// Prints the outcome as the format wants and picks the exit code.
  #[must_use]
  pub fn finish(self, outcome: &anyhow::Result<Value>) -> ExitCode {
    let (document, exit) = envelope(outcome);
    match (self.format, outcome) {
      (Format::Json, _) => print(format_args!("{document}\n")),
      (Format::Human, Ok(_)) => {},
      (Format::Human, Err(error)) => eprintln!("Error: {error:?}"),
    }
    ExitCode::from(exit)
  }
}

/// The JSON document and exit code for an outcome.
fn envelope(outcome: &anyhow::Result<Value>) -> (Value, u8) {
  match outcome {
    Ok(data) => (json!({ "ok": true, "data": data, "error": null }), 0),
    Err(error) => {
      let (code, data, exit) = if let Some(failure) = error.downcast_ref::<Failure>() {
        (failure.code.to_owned(), failure.data.clone(), failure.exit)
      } else if let Some(api) = error.downcast_ref::<ApiFailure>() {
        (api.code.clone(), None, 1)
      } else if error.downcast_ref::<reqwest::Error>().is_some() {
        ("unreachable".to_owned(), None, 1)
      } else {
        ("error".to_owned(), None, 1)
      };
      let message = format!("{error:#}");
      (
        json!({ "ok": false, "data": data, "error": { "code": code, "message": message } }),
        exit,
      )
    },
  }
}

/// Rows under their headers, each column as wide as its widest cell.
#[must_use]
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
  let mut widths: Vec<usize> = headers.iter().map(|header| header.chars().count()).collect();
  for row in rows {
    for (width, cell) in widths.iter_mut().zip(row) {
      *width = (*width).max(cell.chars().count());
    }
  }
  let line = |cells: Vec<&str>| {
    let last = cells.len().saturating_sub(1);
    let mut text = String::new();
    for (at, (cell, width)) in cells.into_iter().zip(&widths).enumerate() {
      if at == last {
        text.push_str(cell);
      } else {
        let _ = write!(text, "{cell:<width$}  ");
      }
    }
    text.trim_end().to_owned()
  };
  let mut lines = vec![line(headers.to_vec())];
  lines.extend(rows.iter().map(|row| line(row.iter().map(String::as_str).collect())));
  lines.join("\n")
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::{Failure, envelope, table};

  #[test]
  fn tables_line_up_their_columns() {
    let rows = vec![
      vec!["office".to_owned(), "online".to_owned(), "2/3".to_owned()],
      vec!["eu-west-datacenter".to_owned(), "offline".to_owned(), "0/1".to_owned()],
    ];
    assert_eq!(
      table(&["ID", "STATUS", "RUNNERS"], &rows),
      "ID                  STATUS   RUNNERS\noffice              online   2/3\neu-west-datacenter  offline  0/1"
    );
  }

  #[test]
  fn every_outcome_has_the_same_shape() {
    let (ok, exit) = envelope(&Ok(json!({ "id": 1 })));
    assert_eq!(ok, json!({ "ok": true, "data": { "id": 1 }, "error": null }));
    assert_eq!(exit, 0);

    let held = Failure {
      exit: super::CONFIRMATION_EXIT,
      ..Failure::new("confirmation_required", "run again with --yes").with_data(json!({ "plan": {} }))
    };
    let (document, exit) = envelope(&Err(held.into()));
    assert_eq!(document["ok"], false);
    assert_eq!(document["error"]["code"], "confirmation_required");
    assert_eq!(document["data"]["plan"], json!({}));
    assert_eq!(exit, 2);

    let (document, exit) = envelope(&Err(anyhow::anyhow!("reading ferricheck.toml")));
    assert_eq!(
      document,
      json!({ "ok": false, "data": null, "error": { "code": "error", "message": "reading ferricheck.toml" } })
    );
    assert_eq!(exit, 1);
  }
}
