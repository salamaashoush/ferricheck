#![cfg(test)]
//! `/install.sh` against a stand-in release server: it installs the asset
//! for this machine when its checksum matches, and nothing when it does not.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use common::TestApp;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

/// A fresh directory under the system's temporary one.
fn scratch(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("ferricheck-install-{name}-{}", uuid::Uuid::now_v7()));
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

/// The release asset name the script asks for on this machine.
fn target() -> String {
  let arch = match std::env::consts::ARCH {
    "aarch64" => "aarch64",
    "x86_64" => "x86_64",
    other => panic!("no release target for {other}"),
  };
  let os = if cfg!(target_os = "macos") {
    "apple-darwin"
  } else {
    "unknown-linux-musl"
  };
  format!("ferricheck-{arch}-{os}.tar.gz")
}

/// A release holding a stand-in `ferricheck` that prints its version.
fn release(version: &str) -> (Vec<u8>, String) {
  let dir = scratch("asset");
  let binary = dir.join("ferricheck");
  std::fs::write(&binary, "#!/bin/sh\necho \"ferricheck 9.9.9\"\n").unwrap();
  let status = Command::new("chmod").arg("0755").arg(&binary).status().unwrap();
  assert!(status.success());
  let tarball = dir.join("asset.tar.gz");
  let status = Command::new("tar")
    .args(["-czf"])
    .arg(&tarball)
    .arg("-C")
    .arg(&dir)
    .arg("ferricheck")
    .status()
    .unwrap();
  assert!(status.success());
  let bytes = std::fs::read(&tarball).unwrap();
  let digest = hex::encode(Sha256::digest(&bytes));
  let _ = version;
  (bytes, digest)
}

async fn serve(files: HashMap<String, Vec<u8>>) -> String {
  async fn file(State(files): State<Arc<HashMap<String, Vec<u8>>>>, uri: Uri) -> axum::response::Response {
    match files.get(uri.path()) {
      Some(bytes) => bytes.clone().into_response(),
      None => StatusCode::NOT_FOUND.into_response(),
    }
  }
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  let app = axum::Router::new().fallback(file).with_state(Arc::new(files));
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  format!("http://{address}/releases")
}

async fn script(pool: PgPool, releases: &str) -> String {
  script_of(pool, releases, None).await
}

/// The script of a server whose images name `cli_release`.
async fn script_of(pool: PgPool, releases: &str, cli_release: Option<&str>) -> String {
  let releases: url::Url = releases.parse().unwrap();
  let cli_release = cli_release.map(str::to_owned);
  let app = TestApp::with(pool, |config| {
    config.releases_url = releases;
    config.cli_release = cli_release;
    config.build_sha = Some("0123456789abcdef0123456789abcdef01234567".to_owned());
  });
  let (status, headers, body) = app.raw("/install.sh", "", None).await;
  assert_eq!(status, StatusCode::OK);
  assert!(
    headers[axum::http::header::CONTENT_TYPE]
      .to_str()
      .unwrap()
      .starts_with("text/x-shellscript")
  );
  String::from_utf8(body.to_vec()).unwrap()
}

/// Runs the script without blocking the runtime the stand-in release
/// server answers on.
async fn run(script: &str, home: &Path) -> std::process::Output {
  let file = home.join("install.sh");
  std::fs::write(&file, script).unwrap();
  tokio::process::Command::new("sh")
    .arg(&file)
    .env("HOME", home)
    .env("FERRICHECK_INSTALL_DIR", home.join("bin"))
    .output()
    .await
    .unwrap()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_installer_installs_this_servers_release_when_its_checksum_matches(pool: PgPool) {
  let version = env!("CARGO_PKG_VERSION");
  let (bytes, digest) = release(version);
  let asset = format!("/releases/v{version}/{}", target());
  let files = HashMap::from([
    (asset.clone(), bytes.clone()),
    (
      format!("{asset}.sha256"),
      format!("{digest}  {}\n", target()).into_bytes(),
    ),
  ]);
  let script = script(pool, &serve(files).await).await;

  let home = scratch("home");
  let output = run(&script, &home).await;
  let stdout = String::from_utf8_lossy(&output.stdout);
  assert!(
    output.status.success(),
    "{stdout}{}",
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(stdout.contains(&format!("Installed ferricheck {version}")), "{stdout}");
  assert!(stdout.contains("Next: ferricheck login --url http"), "{stdout}");
  let installed = Command::new(home.join("bin/ferricheck")).output().unwrap();
  assert_eq!(String::from_utf8_lossy(&installed.stdout).trim(), "ferricheck 9.9.9");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_installer_refuses_a_release_whose_checksum_differs(pool: PgPool) {
  let version = env!("CARGO_PKG_VERSION");
  let (bytes, _) = release(version);
  let asset = format!("/releases/v{version}/{}", target());
  let files = HashMap::from([
    (asset.clone(), bytes),
    (
      format!("{asset}.sha256"),
      format!("{}  {}\n", "0".repeat(64), target()).into_bytes(),
    ),
  ]);
  let script = script(pool, &serve(files).await).await;

  let home = scratch("tampered");
  let output = run(&script, &home).await;
  assert!(!output.status.success());
  assert!(String::from_utf8_lossy(&output.stderr).contains("does not match its published checksum"));
  assert!(!home.join("bin/ferricheck").exists(), "nothing installed");
}

/// A build of main after a release installs that release's CLI, not one
/// named after the workspace's own version, which may not be released.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_build_between_releases_installs_the_newest_release_it_contains(pool: PgPool) {
  let (bytes, digest) = release("0.0.9");
  let asset = format!("/releases/v0.0.9/{}", target());
  let files = HashMap::from([
    (asset.clone(), bytes),
    (
      format!("{asset}.sha256"),
      format!("{digest}  {}\n", target()).into_bytes(),
    ),
  ]);
  let script = script_of(pool, &serve(files).await, Some("v0.0.9")).await;

  let home = scratch("between");
  let output = run(&script, &home).await;
  let stdout = String::from_utf8_lossy(&output.stdout);
  assert!(
    output.status.success(),
    "{stdout}{}",
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(stdout.contains("Installed ferricheck 0.0.9"), "{stdout}");
  assert!(home.join("bin/ferricheck").exists());
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_build_before_every_release_says_how_to_build_the_cli(pool: PgPool) {
  let script = script_of(pool, &serve(HashMap::new()).await, Some("none")).await;

  let home = scratch("unreleased");
  let output = run(&script, &home).await;
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(!output.status.success());
  assert!(
    stderr.contains("--rev 0123456789abcdef0123456789abcdef01234567 ferricheck"),
    "{stderr}"
  );
  assert!(!home.join("bin/ferricheck").exists(), "nothing installed");
}
