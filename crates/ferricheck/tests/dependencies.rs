//! What a customer installs carries none of the control plane: a laptop or
//! CI job running `ferricheck run` downloads no API, database layer,
//! billing or mail.

use std::process::Command;

/// Crates only the control plane uses: itself, its database, API document,
/// mail, object store, sign-in, encryption at rest, MCP server, metrics,
/// scheduling and recording viewer.
const CONTROL_PLANE: [&str; 16] = [
  "ferricheck-server",
  "sqlx",
  "utoipa",
  "utoipa-axum",
  "lettre",
  "object_store",
  "saml-rs",
  "openidconnect",
  "argon2",
  "aes-gcm",
  "rmcp",
  "metrics-exporter-prometheus",
  "croner",
  "qrcode",
  "ferridriver-viewer",
  "tokio-stream",
];

#[test]
fn the_cli_links_nothing_of_the_control_plane() {
  let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
  let output = Command::new(env!("CARGO"))
    .args([
      "tree",
      "--locked",
      "--offline",
      "-p",
      "ferricheck",
      "-e",
      "normal",
      "--prefix",
      "none",
    ])
    .args(["--manifest-path", manifest])
    .output()
    .unwrap();
  assert!(
    output.status.success(),
    "cargo tree failed: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  let tree = String::from_utf8(output.stdout).unwrap();
  let crates: Vec<&str> = tree.lines().filter_map(|line| line.split_whitespace().next()).collect();
  assert!(crates.contains(&"ferricheck-runner"), "the tree is the CLI's: {tree}");
  let linked: Vec<&str> = crates
    .iter()
    .copied()
    .filter(|name| CONTROL_PLANE.contains(name) || name.starts_with("sqlx"))
    .collect();
  assert!(linked.is_empty(), "the CLI links the control plane's {linked:?}");
}
