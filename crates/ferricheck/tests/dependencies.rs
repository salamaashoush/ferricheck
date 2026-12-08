//! What a developer or CI job installs carries none of the control plane or
//! the operator runner daemon: a laptop or CI job running `ferricheck`
//! downloads no API server, database layer, billing, mail, container sandbox
//! manager, or runner-daemon `nix` process/user/signal bindings.

use std::process::Command;

/// Crates only the control plane or operator runner daemon use: the server,
/// its database, API document, mail, object store, sign-in, encryption at
/// rest, MCP server, metrics, scheduling, recording viewer, and runner daemon.
const FORBIDDEN: [&str; 17] = [
  "ferricheck-server",
  "ferricheck-runner",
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

/// Runner-daemon `nix` features that must never enter the developer CLI tree
/// (`ferridriver-trace = "=0.9.0"` -> `zip 9.9.0` pulls `nix [fs]` transitively
/// on Unix, but no workspace crate in `ferricheck`'s tree may depend on `nix`).
const FORBIDDEN_NIX_FEATURES: [&str; 4] = ["signal", "process", "user", "hostname"];

#[test]
fn the_cli_links_nothing_of_the_control_plane_or_runner_daemon() {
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
      "-f",
      "{p} [{f}]",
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
  assert!(crates.contains(&"ferricheck-exec"), "the tree is the CLI's: {tree}");
  assert!(crates.contains(&"ferricheck-tunnel"), "the tree is the CLI's: {tree}");
  let linked: Vec<&str> = crates
    .iter()
    .copied()
    .filter(|name| FORBIDDEN.contains(name) || name.starts_with("sqlx"))
    .collect();
  assert!(
    linked.is_empty(),
    "the CLI links forbidden server/runner crates: {linked:?}"
  );

  // Verify no runner-daemon `nix` features are enabled in the CLI tree.
  for line in tree.lines().filter(|line| line.starts_with("nix ")) {
    let features = line
      .split_once('[')
      .and_then(|(_, rest)| rest.strip_suffix(']'))
      .unwrap_or("");
    for feat in features.split(',').map(str::trim) {
      assert!(
        !FORBIDDEN_NIX_FEATURES.contains(&feat),
        "the CLI links runner-daemon nix feature `{feat}`: {line}"
      );
    }
  }

  // Verify no workspace crate in `ferricheck`'s dependency graph directly depends on `nix`.
  let direct = Command::new(env!("CARGO"))
    .args([
      "tree",
      "--locked",
      "--offline",
      "-p",
      "ferricheck",
      "-e",
      "normal",
      "--depth",
      "2",
      "--prefix",
      "none",
    ])
    .args(["--manifest-path", manifest])
    .output()
    .unwrap();
  assert!(
    direct.status.success(),
    "cargo tree depth=2 failed: {}",
    String::from_utf8_lossy(&direct.stderr)
  );
  let direct_tree = String::from_utf8(direct.stdout).unwrap();
  let direct_crates: Vec<&str> = direct_tree
    .lines()
    .filter_map(|line| line.split_whitespace().next())
    .collect();
  assert!(
    !direct_crates.contains(&"nix"),
    "no workspace crate in ferricheck may depend directly on nix:\n{direct_tree}"
  );
}
