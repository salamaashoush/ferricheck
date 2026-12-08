//! `ferricheck record`: launch `ferridriver codegen` interactively to record a
//! browser check or suite test, then show the next commands to test and deploy
//! it.

use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context as _, bail};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::output::Output;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum RecordFormat {
  /// TypeScript `@ferridriver/test` spec (`--language ts --target test`).
  #[default]
  Test,
  /// Cucumber Gherkin `.feature` file (`--language gherkin`).
  Bdd,
  /// Rust `#[ferritest]` integration test (`--language rust`).
  Rust,
}

impl RecordFormat {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Test => "test",
      Self::Bdd => "bdd",
      Self::Rust => "rust",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum RecordBrowser {
  /// Chromium browser engine.
  #[default]
  Chromium,
  /// Mozilla Firefox browser engine.
  Firefox,
  /// Apple `WebKit` browser engine.
  Webkit,
}

impl RecordBrowser {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Chromium => "chromium",
      Self::Firefox => "firefox",
      Self::Webkit => "webkit",
    }
  }
}

#[derive(Debug, clap::Args)]
pub struct RecordArgs {
  /// Starting URL to open in the interactive recording browser.
  #[arg(value_name = "URL")]
  pub url: Option<String>,
  /// Generated test format.
  #[arg(long, value_enum, default_value_t = RecordFormat::Test)]
  pub format: RecordFormat,
  /// Browser engine to launch for recording.
  #[arg(long, value_enum, default_value_t = RecordBrowser::Chromium)]
  pub browser: RecordBrowser,
  /// File to write the recorded test into; prints to stdout when omitted.
  #[arg(short = 'o', long = "out", value_name = "FILE")]
  pub out: Option<PathBuf>,
  /// The `ferridriver` binary used to launch the interactive recorder.
  #[arg(
    long,
    env = "FERRICHECK_FERRIDRIVER",
    default_value = "ferridriver",
    value_name = "BIN"
  )]
  pub ferridriver: PathBuf,
}

/// Build the exact `ferridriver codegen` argument vector for `args`.
#[must_use]
pub fn build_codegen_args(args: &RecordArgs) -> Vec<String> {
  let mut codegen_args = vec!["codegen".to_owned()];

  match args.format {
    RecordFormat::Test => {
      codegen_args.push("--language".to_owned());
      codegen_args.push("ts".to_owned());
      codegen_args.push("--target".to_owned());
      codegen_args.push("test".to_owned());
    },
    RecordFormat::Bdd => {
      codegen_args.push("--language".to_owned());
      codegen_args.push("gherkin".to_owned());
    },
    RecordFormat::Rust => {
      codegen_args.push("--language".to_owned());
      codegen_args.push("rust".to_owned());
    },
  }

  codegen_args.push("--browser".to_owned());
  codegen_args.push(args.browser.as_str().to_owned());

  if let Some(path) = &args.out {
    codegen_args.push("--output".to_owned());
    codegen_args.push(path.to_string_lossy().into_owned());
  }

  if let Some(url) = &args.url {
    if url.starts_with('-') {
      codegen_args.push("--".to_owned());
    }
    codegen_args.push(url.clone());
  }

  codegen_args
}

/// Format the post-recording next-step hint shown to humans after recording exits.
#[must_use]
pub fn next_step_hint(args: &RecordArgs) -> String {
  if let Some(path) = &args.out {
    let display = path.display();
    match args.format {
      RecordFormat::Test | RecordFormat::Bdd => format!(
        "\nRecorded {format} to {display}.\nNext steps:\n  ferricheck test --local {display}\n  ferricheck deploy\n",
        format = args.format.as_str(),
      ),
      RecordFormat::Rust => {
        format!("\nRecorded rust test to {display}.\nNext steps:\n  cargo test\n  ferricheck deploy\n")
      },
    }
  } else {
    "\nNext steps:\n  Save to a file with `--out <file>`, then run `ferricheck test --local <file>` or `ferricheck deploy`.\n"
      .to_owned()
  }
}

pub async fn run(args: RecordArgs, out: Output) -> anyhow::Result<Value> {
  let codegen_args = build_codegen_args(&args);

  let mut cmd = Command::new(&args.ferridriver);
  cmd.args(&codegen_args).stdin(Stdio::inherit()).stderr(Stdio::inherit());

  let captured_stdout = if out.human() {
    cmd.stdout(Stdio::inherit());
    let status = cmd.status().await.with_context(|| spawn_error(&args.ferridriver))?;
    ensure_success(status)?;
    crate::output::print(next_step_hint(&args));
    None
  } else {
    cmd.stdout(Stdio::piped());
    let output = cmd.output().await.with_context(|| spawn_error(&args.ferridriver))?;
    ensure_success(output.status)?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (!text.is_empty()).then_some(text)
  };

  Ok(json!({
    "ferridriver": args.ferridriver.to_string_lossy(),
    "args": codegen_args,
    "format": args.format.as_str(),
    "browser": args.browser.as_str(),
    "url": args.url,
    "out": args.out.as_ref().map(|p| p.to_string_lossy().into_owned()),
    "script": captured_stdout,
  }))
}

fn spawn_error(bin: &std::path::Path) -> String {
  format!(
    "could not start `{}` (pass `--ferridriver <BIN>` or set `FERRICHECK_FERRIDRIVER`)",
    bin.display()
  )
}

fn ensure_success(status: std::process::ExitStatus) -> anyhow::Result<()> {
  if status.success() {
    return Ok(());
  }
  if let Some(code) = status.code() {
    bail!("`ferridriver codegen` exited with status {code}");
  }
  bail!("`ferridriver codegen` terminated by signal");
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use clap::Parser;

  use super::{RecordArgs, RecordBrowser, RecordFormat, build_codegen_args, next_step_hint};

  #[derive(Debug, Parser)]
  struct Harness {
    #[command(flatten)]
    record: RecordArgs,
  }

  fn parse(args: &[&str]) -> RecordArgs {
    let mut full = vec!["record"];
    full.extend_from_slice(args);
    Harness::try_parse_from(full).unwrap().record
  }

  #[test]
  fn defaults_map_to_ts_test_on_chromium() {
    let args = parse(&[]);
    assert_eq!(args.url, None);
    assert_eq!(args.format, RecordFormat::Test);
    assert_eq!(args.browser, RecordBrowser::Chromium);
    assert_eq!(args.out, None);
    assert_eq!(args.ferridriver, PathBuf::from("ferridriver"));
    assert_eq!(
      build_codegen_args(&args),
      vec![
        "codegen",
        "--language",
        "ts",
        "--target",
        "test",
        "--browser",
        "chromium"
      ]
    );
  }

  #[test]
  fn bdd_format_uses_gherkin_language_without_ts_target() {
    let args = parse(&[
      "https://shop.example.com/checkout",
      "--format",
      "bdd",
      "--browser",
      "firefox",
      "--out",
      "features/checkout.feature",
    ]);
    assert_eq!(
      build_codegen_args(&args),
      vec![
        "codegen",
        "--language",
        "gherkin",
        "--browser",
        "firefox",
        "--output",
        "features/checkout.feature",
        "https://shop.example.com/checkout",
      ]
    );
  }

  #[test]
  fn rust_format_uses_rust_language_and_webkit_browser() {
    let args = parse(&[
      "--format",
      "rust",
      "--browser",
      "webkit",
      "--out",
      "tests/login.rs",
      "--ferridriver",
      "/usr/local/bin/ferridriver",
      "https://app.example.com/login",
    ]);
    assert_eq!(args.ferridriver, PathBuf::from("/usr/local/bin/ferridriver"));
    assert_eq!(
      build_codegen_args(&args),
      vec![
        "codegen",
        "--language",
        "rust",
        "--browser",
        "webkit",
        "--output",
        "tests/login.rs",
        "https://app.example.com/login",
      ]
    );
  }

  #[test]
  fn short_out_flag_is_accepted() {
    let args = parse(&["-o", "checks/smoke.spec.ts", "https://example.com"]);
    assert_eq!(args.out, Some(PathBuf::from("checks/smoke.spec.ts")));
    assert_eq!(
      build_codegen_args(&args),
      vec![
        "codegen",
        "--language",
        "ts",
        "--target",
        "test",
        "--browser",
        "chromium",
        "--output",
        "checks/smoke.spec.ts",
        "https://example.com",
      ]
    );
  }

  #[test]
  fn next_step_hints_reference_local_test_and_deploy() {
    let test_args = parse(&["--format", "test", "--out", "checks/login.spec.ts"]);
    let test_hint = next_step_hint(&test_args);
    assert!(test_hint.contains("ferricheck test --local checks/login.spec.ts"));
    assert!(test_hint.contains("ferricheck deploy"));

    let bdd_args = parse(&["--format", "bdd", "--out", "features/login.feature"]);
    let bdd_hint = next_step_hint(&bdd_args);
    assert!(bdd_hint.contains("ferricheck test --local features/login.feature"));
    assert!(bdd_hint.contains("ferricheck deploy"));

    let rust_args = parse(&["--format", "rust", "--out", "tests/login.rs"]);
    let rust_hint = next_step_hint(&rust_args);
    assert!(rust_hint.contains("cargo test"));
    assert!(rust_hint.contains("ferricheck deploy"));

    let stdout_args = parse(&[]);
    let stdout_hint = next_step_hint(&stdout_args);
    assert!(stdout_hint.contains("ferricheck test --local <file>"));
    assert!(stdout_hint.contains("ferricheck deploy"));
  }
}
