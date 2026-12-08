//! `ferricheck upgrade`: downloads the matching release tarball and `.sha256`
//! checksum from GitHub Releases (or a control plane's `/install.sh` source),
//! verifies the SHA-256 digest, and atomically replaces the current binary.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::output::Output;
use crate::remote::{CLI_USER_AGENT, CLI_VERSION_HEADER};

/// Default GitHub Releases download base URL.
const DEFAULT_RELEASES_BASE: &str = "https://github.com/salamaashoush/ferricheck/releases/download";
/// Default GitHub Releases latest API URL.
const DEFAULT_LATEST_API: &str = "https://api.github.com/repos/salamaashoush/ferricheck/releases/latest";

#[derive(Debug, clap::Args)]
pub struct UpgradeArgs {
  /// Target version to install (for example `0.1.0` or `v0.1.0`). When omitted,
  /// resolves the latest published release (or the release pinned by `--from`).
  #[arg(long, value_name = "VERSION")]
  pub version: Option<String>,

  /// Control plane URL whose `/install.sh` picks the matching release version
  /// and asset base URL (for example `https://ferricheck.example.com`).
  #[arg(long, value_name = "URL")]
  pub from: Option<url::Url>,

  /// Check whether a newer version is available without modifying the binary.
  #[arg(long, default_value_t = false)]
  pub check: bool,

  /// Override the releases download base URL (defaults to GitHub Releases).
  #[arg(long, env = "FERRICHECK_RELEASES_URL", hide = true)]
  pub releases_url: Option<url::Url>,
}

/// Resolved target release and asset URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReleasePlan {
  current: String,
  target: String,
  triple: String,
  asset: String,
  url: String,
  checksum_url: String,
}

fn current_target_triple() -> anyhow::Result<&'static str> {
  let os = match std::env::consts::OS {
    "linux" => "unknown-linux-musl",
    "macos" => "apple-darwin",
    other => bail!("no prebuilt ferricheck release for OS `{other}`; build from source"),
  };
  let arch = match std::env::consts::ARCH {
    "x86_64" => "x86_64",
    "aarch64" => "aarch64",
    other => bail!("no prebuilt ferricheck release for architecture `{other}`; build from source"),
  };
  match (arch, os) {
    ("x86_64", "unknown-linux-musl") => Ok("x86_64-unknown-linux-musl"),
    ("aarch64", "unknown-linux-musl") => Ok("aarch64-unknown-linux-musl"),
    ("x86_64", "apple-darwin") => Ok("x86_64-apple-darwin"),
    ("aarch64", "apple-darwin") => Ok("aarch64-apple-darwin"),
    _ => bail!("no prebuilt ferricheck release for {arch}-{os}"),
  }
}

fn normalize_version(raw: &str) -> anyhow::Result<String> {
  let trimmed = raw.trim().trim_start_matches('v');
  if trimmed.is_empty()
    || !trimmed
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
  {
    bail!("invalid release version `{raw}`");
  }
  Ok(trimmed.to_owned())
}

fn build_http_client() -> anyhow::Result<reqwest::Client> {
  let mut headers = reqwest::header::HeaderMap::new();
  headers.insert(
    CLI_VERSION_HEADER,
    reqwest::header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
  );
  reqwest::Client::builder()
    .user_agent(CLI_USER_AGENT)
    .default_headers(headers)
    .timeout(std::time::Duration::from_secs(120))
    .build()
    .context("building HTTP client for upgrade")
}

/// Extracts `version="..."` and `releases="..."` from a server's `/install.sh`.
fn parse_install_script(script: &str) -> anyhow::Result<(String, String)> {
  let extract = |key: &str| -> Option<String> {
    let prefix = format!("{key}=\"");
    script.lines().find_map(|line| {
      let rest = line.trim().strip_prefix(&prefix)?;
      let value = rest.strip_suffix('"')?;
      (!value.is_empty()).then(|| value.to_owned())
    })
  };
  let version = extract("version").context("server's /install.sh did not name a CLI release version")?;
  let releases = extract("releases").context("server's /install.sh did not name a releases URL")?;
  Ok((normalize_version(&version)?, releases.trim_end_matches('/').to_owned()))
}

async fn resolve_latest_github_version(client: &reqwest::Client) -> anyhow::Result<String> {
  let response = client
    .get(DEFAULT_LATEST_API)
    .header(reqwest::header::ACCEPT, "application/vnd.github+json")
    .send()
    .await
    .context("querying GitHub Releases for the latest ferricheck version")?;
  let status = response.status();
  if !status.is_success() {
    bail!("GitHub Releases API returned HTTP {}", status.as_u16());
  }
  let body: Value = response.json().await.context("reading GitHub Releases JSON")?;
  let tag = body["tag_name"]
    .as_str()
    .context("GitHub Releases response had no tag_name")?;
  normalize_version(tag)
}

async fn resolve_plan(client: &reqwest::Client, args: &UpgradeArgs) -> anyhow::Result<ReleasePlan> {
  let triple = current_target_triple()?.to_owned();
  let (resolved_version, releases_base) = if let Some(server) = &args.from {
    let install_url = server.join("install.sh")?;
    let response = client
      .get(install_url.clone())
      .send()
      .await
      .with_context(|| format!("fetching {install_url}"))?;
    let status = response.status();
    if !status.is_success() {
      bail!("{install_url} returned HTTP {}", status.as_u16());
    }
    let script = response.text().await.context("reading /install.sh")?;
    let (server_version, server_releases) = parse_install_script(&script)?;
    let version = match &args.version {
      Some(explicit) => normalize_version(explicit)?,
      None => server_version,
    };
    let base = args
      .releases_url
      .as_ref()
      .map_or(server_releases, |u| u.as_str().trim_end_matches('/').to_owned());
    (version, base)
  } else {
    let base = args.releases_url.as_ref().map_or_else(
      || DEFAULT_RELEASES_BASE.to_owned(),
      |u| u.as_str().trim_end_matches('/').to_owned(),
    );
    let version = match &args.version {
      Some(explicit) => normalize_version(explicit)?,
      None => resolve_latest_github_version(client).await?,
    };
    (version, base)
  };
  let asset = format!("ferricheck-{triple}.tar.gz");
  let url = format!("{releases_base}/v{resolved_version}/{asset}");
  let checksum_url = format!("{url}.sha256");
  Ok(ReleasePlan {
    current: env!("CARGO_PKG_VERSION").to_owned(),
    target: resolved_version,
    triple,
    asset,
    url,
    checksum_url,
  })
}

fn verify_sha256(tarball: &[u8], checksum_file: &str, asset: &str) -> anyhow::Result<String> {
  let expected = checksum_file
    .split_whitespace()
    .next()
    .map(str::to_ascii_lowercase)
    .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
    .with_context(|| format!("invalid .sha256 file for {asset}"))?;
  let actual = hex::encode(Sha256::digest(tarball));
  if actual != expected {
    bail!("{asset} failed SHA-256 verification (expected {expected}, got {actual}); refusing to install");
  }
  Ok(actual)
}

fn extract_binary(tarball: &[u8], binary_name: &str) -> anyhow::Result<Vec<u8>> {
  let decoder = GzDecoder::new(tarball);
  let mut archive = tar::Archive::new(decoder);
  for entry in archive.entries().context("reading release tarball")? {
    let mut entry = entry.context("reading tarball entry")?;
    let path = entry.path().context("reading entry path")?;
    if path.file_name().and_then(std::ffi::OsStr::to_str) == Some(binary_name) {
      let mut bytes = Vec::new();
      entry
        .read_to_end(&mut bytes)
        .context("extracting binary from tarball")?;
      if bytes.is_empty() {
        bail!("extracted `{binary_name}` binary is empty");
      }
      return Ok(bytes);
    }
  }
  bail!("release archive does not contain `{binary_name}`")
}

/// Atomically writes `binary` next to `target` and renames it into place.
fn replace_binary(target: &Path, binary: &[u8]) -> anyhow::Result<()> {
  let parent = target
    .parent()
    .with_context(|| format!("cannot determine directory of {}", target.display()))?;
  let file_name = target
    .file_name()
    .and_then(std::ffi::OsStr::to_str)
    .unwrap_or("ferricheck");
  let temp_path: PathBuf = parent.join(format!(".{file_name}.upgrade-{}.tmp", uuid::Uuid::now_v7()));
  std::fs::write(&temp_path, binary).with_context(|| format!("writing {}", temp_path.display()))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    if let Err(error) = std::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o755)) {
      let _ = std::fs::remove_file(&temp_path);
      return Err(error).with_context(|| format!("setting permissions on {}", temp_path.display()));
    }
  }
  if let Err(error) = std::fs::rename(&temp_path, target) {
    let _ = std::fs::remove_file(&temp_path);
    return Err(error).with_context(|| format!("replacing {}", target.display()));
  }
  Ok(())
}

async fn download_and_install(client: &reqwest::Client, plan: &ReleasePlan, dest: &Path) -> anyhow::Result<String> {
  let asset_resp = client
    .get(&plan.url)
    .send()
    .await
    .with_context(|| format!("downloading {}", plan.url))?;
  if !asset_resp.status().is_success() {
    bail!(
      "downloading {} failed with HTTP {}",
      plan.url,
      asset_resp.status().as_u16()
    );
  }
  let tarball = asset_resp.bytes().await.context("reading release tarball")?;

  let sum_resp = client
    .get(&plan.checksum_url)
    .send()
    .await
    .with_context(|| format!("downloading {}", plan.checksum_url))?;
  if !sum_resp.status().is_success() {
    bail!(
      "downloading {} failed with HTTP {}",
      plan.checksum_url,
      sum_resp.status().as_u16()
    );
  }
  let checksum_text = sum_resp.text().await.context("reading .sha256 checksum")?;
  let sha256 = verify_sha256(&tarball, &checksum_text, &plan.asset)?;
  let binary = extract_binary(&tarball, "ferricheck")?;
  replace_binary(dest, &binary)?;
  Ok(sha256)
}

pub async fn run(args: UpgradeArgs, out: Output) -> anyhow::Result<Value> {
  let client = build_http_client()?;
  let plan = resolve_plan(&client, &args).await?;
  let up_to_date = plan.current == plan.target;
  if args.check {
    if up_to_date {
      out.line(format!("ferricheck {} is already up to date.", plan.current));
    } else {
      out.line(format!(
        "ferricheck {} can be upgraded to {} ({}).",
        plan.current, plan.target, plan.url
      ));
    }
    return Ok(json!({
      "current": plan.current,
      "target": plan.target,
      "upToDate": up_to_date,
      "triple": plan.triple,
      "asset": plan.asset,
      "url": plan.url,
    }));
  }
  if up_to_date && args.version.is_none() {
    out.line(format!("ferricheck {} is already up to date.", plan.current));
    return Ok(json!({
      "current": plan.current,
      "target": plan.target,
      "upgraded": false,
    }));
  }
  let exe = std::env::current_exe().context("locating the current ferricheck executable")?;
  let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
  out.line(format!(
    "Downloading ferricheck {} for {} from {}",
    plan.target, plan.triple, plan.url
  ));
  let sha256 = download_and_install(&client, &plan, &exe).await?;
  out.line(format!(
    "Upgraded ferricheck {} -> {} ({})",
    plan.current,
    plan.target,
    exe.display()
  ));
  Ok(json!({
    "current": plan.current,
    "target": plan.target,
    "upgraded": true,
    "path": exe,
    "sha256": sha256,
  }))
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;
  use std::sync::Arc;

  use axum::extract::State;
  use axum::http::{StatusCode, Uri};
  use axum::response::IntoResponse as _;
  use flate2::Compression;
  use flate2::write::GzEncoder;

  use super::*;

  fn make_tarball(binary_name: &str, content: &[u8]) -> (Vec<u8>, String) {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, binary_name, content).unwrap();
    let gz = builder.into_inner().unwrap();
    let bytes = gz.finish().unwrap();
    let digest = hex::encode(Sha256::digest(&bytes));
    (bytes, digest)
  }

  #[test]
  fn parses_install_script_version_and_releases() {
    let script = r#"#!/bin/sh
version="1.2.3"
releases="https://releases.example.com/ferricheck/"
origin="https://ferricheck.example.com"
"#;
    let (version, releases) = parse_install_script(script).unwrap();
    assert_eq!(version, "1.2.3");
    assert_eq!(releases, "https://releases.example.com/ferricheck");
  }

  #[test]
  fn rejects_mismatched_sha256() {
    let (tarball, digest) = make_tarball("ferricheck", b"#!/bin/sh\necho ok\n");
    assert_eq!(
      verify_sha256(&tarball, &format!("{digest}  ferricheck.tar.gz\n"), "ferricheck.tar.gz").unwrap(),
      digest
    );
    let err = verify_sha256(
      &tarball,
      &format!("{}  ferricheck.tar.gz\n", "0".repeat(64)),
      "ferricheck.tar.gz",
    )
    .unwrap_err();
    assert!(err.to_string().contains("failed SHA-256 verification"), "{err}");
  }

  #[tokio::test]
  async fn downloads_verifies_and_atomically_replaces_binary_from_server() {
    let triple = current_target_triple().unwrap();
    let asset = format!("ferricheck-{triple}.tar.gz");
    let (tarball, digest) = make_tarball("ferricheck", b"#!/bin/sh\necho upgraded-9.9.9\n");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let install_sh =
      format!("#!/bin/sh\nversion=\"9.9.9\"\nreleases=\"http://{addr}/releases\"\norigin=\"http://{addr}\"\n");
    let files = Arc::new(HashMap::from([
      ("/install.sh".to_owned(), install_sh.into_bytes()),
      (format!("/releases/v9.9.9/{asset}"), tarball),
      (
        format!("/releases/v9.9.9/{asset}.sha256"),
        format!("{digest}  {asset}\n").into_bytes(),
      ),
    ]));
    let app = axum::Router::new()
      .fallback(
        |State(files): State<Arc<HashMap<String, Vec<u8>>>>, uri: Uri| async move {
          match files.get(uri.path()) {
            Some(bytes) => bytes.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
          }
        },
      )
      .with_state(files);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = std::env::temp_dir().join(format!("ferricheck-upgrade-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("ferricheck");
    std::fs::write(&dest, b"old-binary").unwrap();

    let client = build_http_client().unwrap();
    let args = UpgradeArgs {
      version: None,
      from: Some(format!("http://{addr}").parse().unwrap()),
      check: false,
      releases_url: None,
    };
    let plan = resolve_plan(&client, &args).await.unwrap();
    assert_eq!(plan.target, "9.9.9");
    let verified = download_and_install(&client, &plan, &dest).await.unwrap();
    assert_eq!(verified, digest);
    assert_eq!(std::fs::read(&dest).unwrap(), b"#!/bin/sh\necho upgraded-9.9.9\n");

    let _ = std::fs::remove_dir_all(&dir);
  }
}
