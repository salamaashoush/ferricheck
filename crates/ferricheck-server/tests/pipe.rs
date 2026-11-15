#![cfg(test)]

//! A reader that stops early (`ferricheck-server openapi | head`) ends the
//! command quietly and successfully, never with a panic about a broken pipe.

use std::io::Read as _;
use std::process::{Command, Stdio};

#[test]
fn a_reader_that_goes_away_ends_the_command_quietly() {
  for args in [
    &["openapi"][..],
    &["reference", "mcp"],
    &["openapi", "--output", "json"],
  ] {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ferricheck-server"))
      .args(args)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .unwrap();
    let mut first = [0_u8; 64];
    child.stdout.take().unwrap().read_exact(&mut first).unwrap();
    // The pipe's read end closes here, with most of the output unread.
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {:?}\n{stderr}", output.status);
    assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    assert!(!stderr.contains("Broken pipe"), "{args:?}: {stderr}");
  }
}
