//! `ferricheck selfhost`: zero-config self-hosting setup and Day-2 lifecycle
//! commands (`init`, `doctor`, `backup`, `restore`, `upgrade`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use base64::Engine as _;
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::output::{CONFIRMATION_EXIT, Failure, Output, table};

/// Embedded single-box Docker Compose stack (`deploy/compose/selfhost.yaml`)
/// written by `ferricheck selfhost init` so `init --up` works in any fresh
/// directory outside a git checkout.
pub const EMBEDDED_SELFHOST_YAML: &str = include_str!("../../../deploy/compose/selfhost.yaml");

const DEFAULT_PUBLIC_URL: &str = "http://localhost:3000";
const DEFAULT_VERSION: &str = env!("CARGO_PKG_VERSION");
const SECRET_KEY_BYTES: usize = 32;
const POSTGRES_PASSWORD_BYTES: usize = 24;
const MIN_COMPOSE_VERSION: (u64, u64, u64) = (2, 23, 0);

#[derive(Debug, clap::Args)]
pub struct SelfhostArgs {
  #[command(subcommand)]
  command: SelfhostCommand,
}

#[derive(Debug, clap::Subcommand)]
enum SelfhostCommand {
  /// Write `selfhost.yaml` and `.env` (mode 0600) with cryptographic secrets and check Docker Compose readiness.
  #[command(after_help = "Examples:
  ferricheck selfhost init
  ferricheck selfhost init --dir ./ferricheck-stack --url https://monitor.example.com
  ferricheck selfhost init --tag v0.9.0 --email-off=false --force
  ferricheck selfhost init --up")]
  Init(InitArgs),
  /// Check Docker, Compose >= 2.23, `.env` permissions, `selfhost.yaml`, and live stack health.
  #[command(after_help = "Examples:
  ferricheck selfhost doctor
  ferricheck selfhost doctor --dir ./ferricheck-stack --url https://monitor.example.com
  ferricheck selfhost doctor --output json")]
  Doctor(DoctorArgs),
  /// Create a timestamped Postgres backup (`database.dump` + SHA-256 `manifest.json`).
  #[command(after_help = "Examples:
  ferricheck selfhost backup
  ferricheck selfhost backup --dir ./ferricheck-stack --out /var/backups/ferricheck
  ferricheck selfhost backup --dry-run")]
  Backup(BackupArgs),
  /// Verify a backup's SHA-256 checksum and restore Postgres from `database.dump`.
  #[command(after_help = "Examples:
  ferricheck selfhost restore ./backups/ferricheck-backup-20261208-080000Z --yes")]
  Restore(RestoreArgs),
  /// Back up Postgres, update `FERRICHECK_VERSION`, pull & restart images, and verify readiness.
  #[command(after_help = "Examples:
  ferricheck selfhost upgrade
  ferricheck selfhost upgrade --tag v0.9.0
  ferricheck selfhost upgrade --tag v0.9.0 --skip-backup")]
  Upgrade(UpgradeArgs),
}

#[derive(Debug, clap::Args)]
pub struct InitArgs {
  /// Directory in which to write `selfhost.yaml` and `.env`.
  #[arg(long, default_value = ".", value_name = "DIR")]
  pub dir: PathBuf,
  /// Public URL where users reach ferricheck.
  #[arg(long, default_value = DEFAULT_PUBLIC_URL, value_name = "URL")]
  pub url: String,
  /// Container image release tag written to `FERRICHECK_VERSION`.
  #[arg(long = "tag", alias = "version", default_value = DEFAULT_VERSION, value_name = "TAG")]
  pub tag: String,
  /// Disable outbound SMTP (`FERRICHECK_EMAIL=off`) for quickstart without an email server.
  #[arg(
    long,
    default_value_t = true,
    default_missing_value = "true",
    num_args = 0..=1,
    action = clap::ArgAction::Set,
    value_name = "BOOL"
  )]
  pub email_off: bool,
  /// Overwrite existing `.env` and `selfhost.yaml` files.
  #[arg(long)]
  pub force: bool,
  /// Run `docker compose up -d` immediately after writing `selfhost.yaml` and `.env`.
  #[arg(long)]
  pub up: bool,
}

#[derive(Debug, clap::Args)]
pub struct DoctorArgs {
  /// Directory containing `selfhost.yaml` and `.env`.
  #[arg(long, default_value = ".", value_name = "DIR")]
  pub dir: PathBuf,
  /// Base URL to probe for readiness and public proxy health (defaults to `FERRICHECK_PUBLIC_URL` in `.env` or `http://localhost:3000`).
  #[arg(long, value_name = "URL")]
  pub url: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct BackupArgs {
  /// Directory containing `selfhost.yaml` and `.env`.
  #[arg(long, default_value = ".", value_name = "DIR")]
  pub dir: PathBuf,
  /// Parent directory where timestamped backup folders are written.
  #[arg(long, default_value = "./backups", value_name = "DIR")]
  pub out: PathBuf,
  /// Print the backup plan without executing `pg_dump` or writing files.
  #[arg(long)]
  pub dry_run: bool,
}

#[derive(Debug, clap::Args)]
pub struct RestoreArgs {
  /// Path to a backup directory (containing `manifest.json` and `database.dump`) or a `database.dump` file.
  #[arg(value_name = "BACKUP_PATH")]
  pub backup_path: PathBuf,
  /// Directory containing `selfhost.yaml` and `.env`.
  #[arg(long, default_value = ".", value_name = "DIR")]
  pub dir: PathBuf,
  /// Confirm overwriting the running Postgres database without prompting.
  #[arg(long)]
  pub yes: bool,
}

#[derive(Debug, clap::Args)]
pub struct UpgradeArgs {
  /// Directory containing `selfhost.yaml` and `.env`.
  #[arg(long, default_value = ".", value_name = "DIR")]
  pub dir: PathBuf,
  /// Target `FERRICHECK_VERSION` image tag (defaults to keeping the current tag in `.env`).
  #[arg(long = "tag", alias = "version", value_name = "TAG")]
  pub tag: Option<String>,
  /// Skip the pre-upgrade Postgres backup.
  #[arg(long)]
  pub skip_backup: bool,
  /// Parent directory for the pre-upgrade backup.
  #[arg(long, default_value = "./backups", value_name = "DIR")]
  pub out: PathBuf,
  /// Base URL to probe for readiness after restart (defaults to `FERRICHECK_PUBLIC_URL` in `.env`).
  #[arg(long, value_name = "URL")]
  pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileEntry {
  pub sha256: String,
  pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
  pub schema_version: u32,
  pub created_at: String,
  pub ferricheck_version: String,
  pub files: BTreeMap<String, BackupFileEntry>,
  pub notes: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckStatus {
  Pass,
  Warn,
  Fail,
}

impl CheckStatus {
  const fn label(self) -> &'static str {
    match self {
      Self::Pass => "PASS",
      Self::Warn => "WARN",
      Self::Fail => "FAIL",
    }
  }
}

#[derive(Debug, Clone, Serialize)]
struct DoctorCheck {
  name: String,
  status: CheckStatus,
  detail: String,
}

/// Cryptographically generates a 32-byte base64-encoded `FERRICHECK_SECRET_KEY`.
#[must_use]
pub fn generate_secret_key() -> String {
  let bytes: [u8; SECRET_KEY_BYTES] = rand::rng().random();
  base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Cryptographically generates a URL-safe hex `POSTGRES_PASSWORD` (24 random bytes = 48 hex chars).
#[must_use]
pub fn generate_postgres_password() -> String {
  let bytes: [u8; POSTGRES_PASSWORD_BYTES] = rand::rng().random();
  let mut out = String::with_capacity(POSTGRES_PASSWORD_BYTES * 2);
  for byte in bytes {
    let _ = write!(out, "{byte:02x}");
  }
  out
}

fn validate_version_tag(raw: &str) -> anyhow::Result<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty()
    || trimmed
      .chars()
      .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\n' | '\r' | '=' | '\'' | '"'))
  {
    return Err(Failure::new("invalid", format!("`{raw}` is not a valid image version tag")).into());
  }
  Ok(trimmed.to_owned())
}

fn render_env(
  public_url: &url::Url,
  version: &str,
  email_off: bool,
  secret_key: &str,
  postgres_password: &str,
) -> String {
  let port = public_url.port().unwrap_or(3000);
  let email_mode = if email_off { "off" } else { "required" };
  let public = public_url.as_str().trim_end_matches('/');
  let mut text = format!(
    "# Generated by `ferricheck selfhost init`.\n\
     # Keep this file private (mode 0600); losing FERRICHECK_SECRET_KEY loses stored secrets.\n\
     \n\
     FERRICHECK_SECRET_KEY={secret_key}\n\
     POSTGRES_PASSWORD={postgres_password}\n\
     \n\
     FERRICHECK_VERSION={version}\n\
     FERRICHECK_BIND=127.0.0.1\n\
     # Local web host port (behind reverse proxy / --profile tls, defaults to 3000)\n\
     FERRICHECK_PORT={port}\n\
     FERRICHECK_PUBLIC_URL={public}\n\
     \n\
     FERRICHECK_EMAIL={email_mode}\n"
  );
  if email_off {
    text.push_str(
      "# To enable outbound email later, set FERRICHECK_EMAIL=required and configure:\n\
       # FERRICHECK_SMTP_URL=smtp://user:password@smtp.example.com:587?tls=required\n\
       # FERRICHECK_MAIL_FROM=\"ferricheck <alerts@example.com>\"\n",
    );
  } else {
    text.push_str(
      "# Configure your SMTP relay before starting the stack:\n\
       FERRICHECK_SMTP_URL=\n\
       FERRICHECK_MAIL_FROM=\"ferricheck <alerts@example.com>\"\n",
    );
  }
  text.push_str(
    "\n\
     FERRICHECK_SIGNUP=invite\n\
     FERRICHECK_ALLOW_PRIVATE_EGRESS=false\n\
     # Granular SSRF egress overrides (cloud metadata IPs remain denied by default):\n\
     # FERRICHECK_EGRESS_ALLOW_CIDRS=\n\
     # FERRICHECK_EGRESS_ALLOW_HOSTS=\n\
     # FERRICHECK_EGRESS_DENY_CIDRS=\n\
     \n\
     # Optional: AI diagnosis provider (Anthropic, OpenAI-compatible, or Amazon Bedrock)\n\
     # ANTHROPIC_API_KEY=\n",
  );
  if public_url.scheme() == "https"
    && let Some(host) = public_url.host_str()
  {
    let _ = write!(
      text,
      "\n\
       # Optional TLS profile (`docker compose -f selfhost.yaml --profile tls up -d`):\n\
       # FERRICHECK_DOMAIN={host}\n\
       # ACME_EMAIL=ops@{host}\n\
       # FERRICHECK_TRUST_PROXY=true\n"
    );
  }
  text
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
  let output = Command::new(program).args(args).output().ok()?;
  if !output.status.success() {
    return None;
  }
  Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn command_succeeds(program: &str, args: &[&str]) -> bool {
  Command::new(program)
    .args(args)
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .is_ok_and(|status| status.success())
}

/// Parses a Docker Compose version string (e.g. `"v2.29.1"`,
/// `"Docker Compose version v2.23.0-desktop.1"`, `"2.24.5"`) into `(major, minor, patch)`.
#[must_use]
pub fn parse_compose_version(raw: &str) -> Option<(u64, u64, u64)> {
  for token in raw.split_whitespace() {
    let cleaned = token.trim_start_matches(['v', 'V']);
    let Some(base) = cleaned.split(['-', '+']).next() else {
      continue;
    };
    let mut parts = base.split('.');
    let Some(major) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
      continue;
    };
    let Some(minor) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
      continue;
    };
    let Some(patch) = parts.next().map_or(Some(0), |s| s.parse::<u64>().ok()) else {
      continue;
    };
    return Some((major, minor, patch));
  }
  None
}

fn find_compose_file(dir: &Path) -> Option<PathBuf> {
  for candidate in [
    "selfhost.yaml",
    "deploy/compose/selfhost.yaml",
    "compose.yaml",
    "docker-compose.yml",
  ] {
    let path = dir.join(candidate);
    if path.is_file() {
      return Some(PathBuf::from(candidate));
    }
  }
  None
}

fn parse_env_map(text: &str) -> BTreeMap<String, String> {
  text
    .lines()
    .filter_map(|line| {
      let trimmed = line.trim();
      if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
      }
      let (k, v) = trimmed.split_once('=')?;
      let val = v.trim().trim_matches('"').trim_matches('\'');
      Some((k.trim().to_owned(), val.to_owned()))
    })
    .collect()
}

fn read_env_map(dir: &Path) -> Option<BTreeMap<String, String>> {
  let text = std::fs::read_to_string(dir.join(".env")).ok()?;
  Some(parse_env_map(&text))
}

fn write_env_file(path: &Path, content: &str, force: bool) -> anyhow::Result<()> {
  if !force {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::OpenOptionsExt as _;
      options.mode(0o600);
    }
    let mut file = match options.open(path) {
      Ok(file) => file,
      Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
        return Err(
          Failure::new(
            "conflict",
            format!("{} already exists; pass --force to overwrite it", path.display()),
          )
          .into(),
        );
      },
      Err(err) => return Err(anyhow::Error::from(err).context(format!("writing {}", path.display()))),
    };
    let write_res = (|| -> anyhow::Result<()> {
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt as _;
        file
          .set_permissions(std::fs::Permissions::from_mode(0o600))
          .with_context(|| format!("setting permissions on {}", path.display()))?;
      }
      file
        .write_all(content.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
      file.sync_all().with_context(|| format!("syncing {}", path.display()))?;
      Ok(())
    })();
    if let Err(err) = write_res {
      let _ = std::fs::remove_file(path);
      return Err(err);
    }
    return Ok(());
  }

  // Atomic overwrite: write + fsync a sibling temp file with mode 0600, then
  // rename into place so ENOSPC or a crash can never truncate `.env`.
  let parent = path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or_else(|| Path::new("."));
  let file_name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("env");
  let suffix: u64 = rand::rng().random();
  let tmp_path = parent.join(format!(".{file_name}.{suffix:016x}.tmp"));
  let mut options = std::fs::OpenOptions::new();
  options.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600);
  }
  let mut file = options
    .open(&tmp_path)
    .with_context(|| format!("creating {}", tmp_path.display()))?;
  let write_res = (|| -> anyhow::Result<()> {
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      file
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("setting permissions on {}", tmp_path.display()))?;
    }
    file
      .write_all(content.as_bytes())
      .with_context(|| format!("writing {}", tmp_path.display()))?;
    file
      .sync_all()
      .with_context(|| format!("syncing {}", tmp_path.display()))?;
    Ok(())
  })();
  if let Err(err) = write_res {
    let _ = std::fs::remove_file(&tmp_path);
    return Err(err);
  }
  drop(file);
  if let Err(err) = std::fs::rename(&tmp_path, path) {
    let _ = std::fs::remove_file(&tmp_path);
    return Err(anyhow::Error::from(err).context(format!("replacing {}", path.display())));
  }

  Ok(())
}

/// Updates `FERRICHECK_VERSION=<version>` in an existing `.env` file while
/// preserving all other lines/comments and tightening permissions to `0600`.
pub fn update_env_version(env_path: &Path, version: &str) -> anyhow::Result<()> {
  let existing = std::fs::read_to_string(env_path).with_context(|| format!("reading {}", env_path.display()))?;
  let mut replaced = false;
  let mut lines: Vec<String> = Vec::new();
  for line in existing.lines() {
    if line.trim_start().starts_with("FERRICHECK_VERSION=") {
      lines.push(format!("FERRICHECK_VERSION={version}"));
      replaced = true;
    } else {
      lines.push(line.to_owned());
    }
  }
  if !replaced {
    lines.push(format!("FERRICHECK_VERSION={version}"));
  }
  let mut updated = lines.join("\n");
  updated.push('\n');
  write_env_file(env_path, &updated, true)
}

/// Computes lowercase hex SHA-256 and byte length of `path`.
pub fn sha256_file(path: &Path) -> anyhow::Result<(String, u64)> {
  let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
  let mut hasher = Sha256::new();
  let mut buf = [0_u8; 16 * 1024];
  let mut total = 0_u64;
  loop {
    let n = file
      .read(&mut buf)
      .with_context(|| format!("reading {}", path.display()))?;
    if n == 0 {
      break;
    }
    hasher.update(&buf[..n]);
    total += u64::try_from(n).unwrap_or(0);
  }
  let digest = hasher.finalize();
  let mut hex = String::with_capacity(digest.len() * 2);
  for byte in digest {
    let _ = write!(hex, "{byte:02x}");
  }
  Ok((hex, total))
}

/// Formats `SystemTime` as `(YYYYMMDD-HHMMSSZ, YYYY-MM-DDTHH:MM:SSZ)` in UTC
/// using Howard Hinnant's civil-from-days conversion (no external date crate).
fn utc_timestamps(now: SystemTime) -> (String, String) {
  let secs = now.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs();
  let days = i64::try_from(secs / 86_400).unwrap_or(0);
  let rem = secs % 86_400;
  let hour = rem / 3_600;
  let min = (rem % 3_600) / 60;
  let sec = rem % 60;

  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
  let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
  let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if month <= 2 { y + 1 } else { y };

  (
    format!("{year:04}{month:02}{day:02}-{hour:02}{min:02}{sec:02}Z"),
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z"),
  )
}

/// Validates a backup directory (or direct `database.dump` path) against its
/// `manifest.json` SHA-256 checksum and byte length.
pub fn verify_backup(backup_path: &Path) -> anyhow::Result<(PathBuf, BackupManifest)> {
  let (backup_dir, dump_path) = if backup_path.is_dir() {
    (backup_path.to_path_buf(), backup_path.join("database.dump"))
  } else {
    let parent = backup_path
      .parent()
      .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    (parent, backup_path.to_path_buf())
  };

  if !dump_path.is_file() {
    return Err(Failure::new("not_found", format!("backup dump not found at {}", dump_path.display())).into());
  }
  let manifest_path = backup_dir.join("manifest.json");
  if !manifest_path.is_file() {
    return Err(
      Failure::new(
        "not_found",
        format!("backup manifest not found at {}", manifest_path.display()),
      )
      .into(),
    );
  }
  let manifest_raw =
    std::fs::read_to_string(&manifest_path).with_context(|| format!("reading {}", manifest_path.display()))?;
  let manifest: BackupManifest = serde_json::from_str(&manifest_raw)
    .map_err(|e| Failure::new("invalid", format!("invalid {}: {e}", manifest_path.display())))?;

  let entry = manifest.files.get("database.dump").ok_or_else(|| {
    Failure::new(
      "invalid",
      format!("{} is missing `database.dump` entry", manifest_path.display()),
    )
  })?;

  let (actual_sha256, actual_bytes) = sha256_file(&dump_path)?;
  if actual_bytes == 0 || entry.bytes == 0 {
    return Err(
      Failure::new(
        "invalid",
        format!("backup dump {} is empty (0 bytes)", dump_path.display()),
      )
      .into(),
    );
  }
  if !actual_sha256.eq_ignore_ascii_case(&entry.sha256) {
    return Err(
      Failure::new(
        "checksum_mismatch",
        format!(
          "SHA-256 mismatch for {}: expected {}, got {}",
          dump_path.display(),
          entry.sha256,
          actual_sha256
        ),
      )
      .into(),
    );
  }
  if actual_bytes != entry.bytes {
    return Err(
      Failure::new(
        "checksum_mismatch",
        format!(
          "size mismatch for {}: expected {} bytes, got {} bytes",
          dump_path.display(),
          entry.bytes,
          actual_bytes
        ),
      )
      .into(),
    );
  }

  Ok((dump_path, manifest))
}

pub async fn run(args: SelfhostArgs, out: Output) -> anyhow::Result<Value> {
  match args.command {
    SelfhostCommand::Init(init_args) => init(&init_args, out),
    SelfhostCommand::Doctor(doctor_args) => doctor(&doctor_args, out).await,
    SelfhostCommand::Backup(backup_args) => backup(&backup_args, out),
    SelfhostCommand::Restore(restore_args) => restore(&restore_args, out),
    SelfhostCommand::Upgrade(upgrade_args) => upgrade(&upgrade_args, out).await,
  }
}

pub fn init(args: &InitArgs, out: Output) -> anyhow::Result<Value> {
  let parsed_url = url::Url::parse(args.url.trim())
    .ok()
    .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
    .ok_or_else(|| Failure::new("invalid", format!("`{}` is not a valid http or https URL", args.url)))?;
  let version = validate_version_tag(&args.tag)?;

  std::fs::create_dir_all(&args.dir).with_context(|| format!("creating {}", args.dir.display()))?;
  let env_path = args.dir.join(".env");
  if env_path.exists() && !args.force {
    return Err(
      Failure::new(
        "conflict",
        format!("{} already exists; pass --force to overwrite it", env_path.display()),
      )
      .into(),
    );
  }

  let compose_path = args.dir.join("selfhost.yaml");
  let wrote_compose = if !compose_path.exists() || args.force {
    std::fs::write(&compose_path, EMBEDDED_SELFHOST_YAML)
      .with_context(|| format!("writing {}", compose_path.display()))?;
    true
  } else {
    false
  };

  let secret_key = generate_secret_key();
  let postgres_password = generate_postgres_password();
  let content = render_env(&parsed_url, &version, args.email_off, &secret_key, &postgres_password);
  write_env_file(&env_path, &content, args.force)?;

  let docker_available = command_succeeds("docker", &["--version"]);
  let compose_available = docker_available && command_succeeds("docker", &["compose", "version"]);
  let compose_file = find_compose_file(&args.dir).unwrap_or_else(|| PathBuf::from("selfhost.yaml"));

  let mut started = false;
  if args.up {
    if !compose_available {
      return Err(
        Failure::new(
          "unavailable",
          "docker compose is not available on PATH; install Docker Engine with the Compose plugin and re-run",
        )
        .into(),
      );
    }
    let status = Command::new("docker")
      .arg("compose")
      .arg("-f")
      .arg(&compose_file)
      .args(["up", "-d"])
      .current_dir(&args.dir)
      .status()
      .context("running `docker compose up -d`")?;
    if !status.success() {
      return Err(Failure::new("failed", format!("`docker compose up -d` exited with status {status}")).into());
    }
    started = true;
  }

  let compose_cmd = format!("docker compose -f {} up -d", compose_file.display());

  if wrote_compose {
    out.line(format!("Wrote {}.", compose_path.display()));
  }
  out.line(format!("Wrote {} (mode 0600).", env_path.display()));
  out.line(format!(
    "Public URL: {}  Version: {}  Email: {}",
    parsed_url.as_str().trim_end_matches('/'),
    version,
    if args.email_off { "off (quickstart)" } else { "required" },
  ));
  out.line(format!(
    "Docker: {}  Docker Compose: {}",
    if docker_available { "available" } else { "not found" },
    if compose_available { "available" } else { "not found" },
  ));
  if started {
    out.line(format!(
      "Stack started. Open {} to finish setup.",
      parsed_url.as_str().trim_end_matches('/')
    ));
  } else {
    out.line("Next steps:");
    if args.dir != Path::new(".") {
      out.line(format!("  cd {}", args.dir.display()));
    }
    if !args.email_off {
      out.line("  # Set FERRICHECK_SMTP_URL in .env before starting");
    }
    if !compose_available {
      out.line("  # Install Docker + Docker Compose first, then run:");
    }
    out.line(format!("  {compose_cmd}"));
    out.line(format!("  # Then open {}", parsed_url.as_str().trim_end_matches('/')));
  }

  Ok(json!({
    "envFile": env_path,
    "composeFile": compose_path,
    "version": version,
    "publicUrl": parsed_url.as_str().trim_end_matches('/'),
    "emailOff": args.email_off,
    "dockerAvailable": docker_available,
    "dockerComposeAvailable": compose_available,
    "started": started,
  }))
}

fn resolve_target_url(dir: &Path, explicit: Option<&str>) -> anyhow::Result<url::Url> {
  let raw = explicit
    .map(str::to_owned)
    .or_else(|| read_env_map(dir).and_then(|env| env.get("FERRICHECK_PUBLIC_URL").cloned()))
    .unwrap_or_else(|| DEFAULT_PUBLIC_URL.to_owned());
  url::Url::parse(raw.trim())
    .ok()
    .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
    .ok_or_else(|| Failure::new("invalid", format!("`{raw}` is not a valid http or https URL")).into())
}

async fn probe_readiness(client: &reqwest::Client, base: &str) -> DoctorCheck {
  let readyz_url = format!("{base}/readyz");
  match client.get(&readyz_url).send().await {
    Ok(resp) if resp.status().is_success() => DoctorCheck {
      name: "readiness".to_owned(),
      status: CheckStatus::Pass,
      detail: format!("GET {readyz_url} returned {}", resp.status().as_u16()),
    },
    Ok(resp) if resp.status().as_u16() == 404 => {
      // On the single-box web edge (:3000), `/readyz` stays internal to `server:8080`,
      // while `/api/v1/meta` confirms end-to-end web -> control plane -> Postgres readiness.
      let meta_url = format!("{base}/api/v1/meta");
      match client.get(&meta_url).send().await {
        Ok(meta) if meta.status().is_success() => DoctorCheck {
          name: "readiness".to_owned(),
          status: CheckStatus::Pass,
          detail: format!("GET {meta_url} returned {} (web edge ready)", meta.status().as_u16()),
        },
        Ok(meta) => DoctorCheck {
          name: "readiness".to_owned(),
          status: CheckStatus::Fail,
          detail: format!(
            "GET {readyz_url} returned 404 and GET {meta_url} returned {}",
            meta.status().as_u16()
          ),
        },
        Err(err) => DoctorCheck {
          name: "readiness".to_owned(),
          status: CheckStatus::Fail,
          detail: format!("GET {meta_url} failed: {err}"),
        },
      }
    },
    Ok(resp) => DoctorCheck {
      name: "readiness".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("GET {readyz_url} returned {}", resp.status().as_u16()),
    },
    Err(err) => DoctorCheck {
      name: "readiness".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("GET {readyz_url} failed: {err}"),
    },
  }
}

async fn probe_ping(client: &reqwest::Client, base: &str) -> DoctorCheck {
  let ping_url = format!("{base}/ping/doctor-probe");
  match client.get(&ping_url).send().await {
    Ok(resp) => {
      let code = resp.status().as_u16();
      let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
      if resp.status().is_success() || (code == 404 && content_type.contains("json")) {
        DoctorCheck {
          name: "ping_proxy".to_owned(),
          status: CheckStatus::Pass,
          detail: format!("GET {ping_url} reached control plane (HTTP {code})"),
        }
      } else if code < 500 {
        DoctorCheck {
          name: "ping_proxy".to_owned(),
          status: CheckStatus::Warn,
          detail: format!("GET {ping_url} returned HTTP {code} ({content_type})"),
        }
      } else {
        DoctorCheck {
          name: "ping_proxy".to_owned(),
          status: CheckStatus::Fail,
          detail: format!("GET {ping_url} returned HTTP {code}"),
        }
      }
    },
    Err(err) => DoctorCheck {
      name: "ping_proxy".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("GET {ping_url} failed: {err}"),
    },
  }
}

async fn probe_oidc_discovery(client: &reqwest::Client, base: &str) -> DoctorCheck {
  let oidc_url = format!("{base}/.well-known/openid-configuration");
  match client.get(&oidc_url).send().await {
    Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
      Ok(doc) if doc.get("issuer").and_then(Value::as_str).is_some() => DoctorCheck {
        name: "oidc_proxy".to_owned(),
        status: CheckStatus::Pass,
        detail: format!("GET {oidc_url} returned valid OIDC discovery document"),
      },
      Ok(_) => DoctorCheck {
        name: "oidc_proxy".to_owned(),
        status: CheckStatus::Fail,
        detail: format!("GET {oidc_url} returned 200 without OIDC `issuer` field"),
      },
      Err(err) => DoctorCheck {
        name: "oidc_proxy".to_owned(),
        status: CheckStatus::Fail,
        detail: format!("GET {oidc_url} did not return valid JSON: {err}"),
      },
    },
    Ok(resp) => DoctorCheck {
      name: "oidc_proxy".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("GET {oidc_url} returned HTTP {}", resp.status().as_u16()),
    },
    Err(err) => DoctorCheck {
      name: "oidc_proxy".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("GET {oidc_url} failed: {err}"),
    },
  }
}

fn check_docker_env(dir: &Path) -> Vec<DoctorCheck> {
  let mut checks = Vec::new();
  match command_output("docker", &["--version"]) {
    Some(ver) => checks.push(DoctorCheck {
      name: "docker".to_owned(),
      status: CheckStatus::Pass,
      detail: ver,
    }),
    None => checks.push(DoctorCheck {
      name: "docker".to_owned(),
      status: CheckStatus::Fail,
      detail: "docker CLI not found on PATH".to_owned(),
    }),
  }

  match command_output("docker", &["compose", "version"]) {
    Some(raw) => match parse_compose_version(&raw) {
      Some(ver) if ver >= MIN_COMPOSE_VERSION => checks.push(DoctorCheck {
        name: "docker_compose".to_owned(),
        status: CheckStatus::Pass,
        detail: format!("{}.{}.{} (>= 2.23.0)", ver.0, ver.1, ver.2),
      }),
      Some(ver) => checks.push(DoctorCheck {
        name: "docker_compose".to_owned(),
        status: CheckStatus::Warn,
        detail: format!(
          "{}.{}.{} is older than 2.23.0 (inline Caddyfile configs require >= 2.23)",
          ver.0, ver.1, ver.2
        ),
      }),
      None => checks.push(DoctorCheck {
        name: "docker_compose".to_owned(),
        status: CheckStatus::Warn,
        detail: format!("could not parse version from `{raw}`"),
      }),
    },
    None => checks.push(DoctorCheck {
      name: "docker_compose".to_owned(),
      status: CheckStatus::Fail,
      detail: "docker compose plugin not available".to_owned(),
    }),
  }

  match find_compose_file(dir) {
    Some(file) => checks.push(DoctorCheck {
      name: "compose_file".to_owned(),
      status: CheckStatus::Pass,
      detail: dir.join(file).display().to_string(),
    }),
    None => checks.push(DoctorCheck {
      name: "compose_file".to_owned(),
      status: CheckStatus::Fail,
      detail: format!(
        "selfhost.yaml not found in {}; run `ferricheck selfhost init`",
        dir.display()
      ),
    }),
  }

  checks.push(check_env_permissions(dir));
  checks
}

fn check_env_permissions(dir: &Path) -> DoctorCheck {
  let env_path = dir.join(".env");
  if !env_path.is_file() {
    return DoctorCheck {
      name: "env_permissions".to_owned(),
      status: CheckStatus::Fail,
      detail: format!("{} not found; run `ferricheck selfhost init`", env_path.display()),
    };
  }
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    match std::fs::metadata(&env_path) {
      Ok(meta) => {
        let mode = meta.permissions().mode() & 0o777;
        #[expect(
          clippy::verbose_bit_mask,
          reason = "octal permission masks are clearer than trailing_zeros for POSIX mode checks"
        )]
        if (mode & 0o077) == 0 && (mode & 0o400) != 0 {
          DoctorCheck {
            name: "env_permissions".to_owned(),
            status: CheckStatus::Pass,
            detail: format!("{} has mode {:04o}", env_path.display(), mode),
          }
        } else {
          DoctorCheck {
            name: "env_permissions".to_owned(),
            status: CheckStatus::Warn,
            detail: format!(
              "{} has unexpected permissions {:04o}; run `chmod 600 {}`",
              env_path.display(),
              mode,
              env_path.display()
            ),
          }
        }
      },
      Err(err) => DoctorCheck {
        name: "env_permissions".to_owned(),
        status: CheckStatus::Fail,
        detail: format!("could not read permissions of {}: {err}", env_path.display()),
      },
    }
  }
  #[cfg(not(unix))]
  {
    DoctorCheck {
      name: "env_permissions".to_owned(),
      status: CheckStatus::Pass,
      detail: format!("{} exists", env_path.display()),
    }
  }
}

pub async fn doctor(args: &DoctorArgs, out: Output) -> anyhow::Result<Value> {
  let target_url = resolve_target_url(&args.dir, args.url.as_deref())?;
  let base = target_url.as_str().trim_end_matches('/');
  let mut checks = check_docker_env(&args.dir);

  let client = reqwest::Client::builder()
    .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .timeout(Duration::from_secs(5))
    .build()
    .context("building HTTP client for doctor probes")?;

  checks.push(probe_readiness(&client, base).await);
  checks.push(probe_ping(&client, base).await);
  checks.push(probe_oidc_discovery(&client, base).await);

  let failed = checks.iter().filter(|c| c.status == CheckStatus::Fail).count();
  let warned = checks.iter().filter(|c| c.status == CheckStatus::Warn).count();

  if out.human() {
    let rows: Vec<Vec<String>> = checks
      .iter()
      .map(|c| vec![c.status.label().to_owned(), c.name.clone(), c.detail.clone()])
      .collect();
    out.line(table(&["STATUS", "CHECK", "DETAIL"], &rows));
    out.line(format!(
      "\nSummary: {} passed, {} warnings, {} failed.",
      checks.len().saturating_sub(failed + warned),
      warned,
      failed
    ));
  }

  let report = json!({
    "dir": args.dir,
    "url": base,
    "ok": failed == 0,
    "failed": failed,
    "warnings": warned,
    "checks": checks,
  });

  if failed > 0 {
    return Err(
      Failure::new(
        "unhealthy",
        format!("selfhost doctor reported {failed} failed check(s)"),
      )
      .with_data(report)
      .into(),
    );
  }
  Ok(report)
}

fn create_private_backup_files(out_dir: &Path, backup_dir: &Path, dump_path: &Path) -> anyhow::Result<std::fs::File> {
  std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
  let mut dir_builder = std::fs::DirBuilder::new();
  #[cfg(unix)]
  {
    use std::os::unix::fs::DirBuilderExt as _;
    dir_builder.mode(0o700);
  }
  dir_builder
    .create(backup_dir)
    .with_context(|| format!("creating {}", backup_dir.display()))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(backup_dir, std::fs::Permissions::from_mode(0o700))
      .with_context(|| format!("setting permissions on {}", backup_dir.display()))?;
  }

  let mut dump_opts = std::fs::OpenOptions::new();
  dump_opts.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt as _;
    dump_opts.mode(0o600);
  }
  let dump_file = dump_opts
    .open(dump_path)
    .with_context(|| format!("creating {}", dump_path.display()))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    dump_file
      .set_permissions(std::fs::Permissions::from_mode(0o600))
      .with_context(|| format!("setting permissions on {}", dump_path.display()))?;
  }
  Ok(dump_file)
}

fn write_backup_manifest(
  manifest_path: &Path,
  created_at: &str,
  version: &str,
  sha256: &str,
  bytes: u64,
) -> anyhow::Result<()> {
  let mut files = BTreeMap::new();
  files.insert(
    "database.dump".to_owned(),
    BackupFileEntry {
      sha256: sha256.to_owned(),
      bytes,
    },
  );
  let manifest = BackupManifest {
    schema_version: 1,
    created_at: created_at.to_owned(),
    ferricheck_version: version.to_owned(),
    files,
    notes: "Back up FERRICHECK_SECRET_KEY from .env separately; losing it makes encrypted secrets unrecoverable."
      .to_owned(),
  };
  let manifest_json = serde_json::to_string_pretty(&manifest)?;
  write_env_file(manifest_path, &format!("{manifest_json}\n"), true)
    .with_context(|| format!("writing {}", manifest_path.display()))
}

pub fn backup(args: &BackupArgs, out: Output) -> anyhow::Result<Value> {
  let compose_file = find_compose_file(&args.dir).ok_or_else(|| {
    Failure::new(
      "not_found",
      format!(
        "no compose file (selfhost.yaml) found in {}; run `ferricheck selfhost init` first",
        args.dir.display()
      ),
    )
  })?;
  let version = read_env_map(&args.dir)
    .and_then(|env| env.get("FERRICHECK_VERSION").cloned())
    .filter(|v| !v.is_empty())
    .unwrap_or_else(|| DEFAULT_VERSION.to_owned());

  let (stamp, created_at) = utc_timestamps(SystemTime::now());
  let suffix: u32 = rand::rng().random();
  let backup_dir = args.out.join(format!("ferricheck-backup-{stamp}-{suffix:08x}"));
  let dump_path = backup_dir.join("database.dump");
  let manifest_path = backup_dir.join("manifest.json");

  if args.dry_run {
    out.line(format!(
      "[dry-run] Would create backup directory {} (mode 0700)",
      backup_dir.display()
    ));
    out.line(format!(
      "[dry-run] Would run: docker compose -f {} exec -T postgres pg_dump -U ferricheck -Fc ferricheck > {} (mode 0600)",
      compose_file.display(),
      dump_path.display()
    ));
    out.line(format!(
      "[dry-run] Would write manifest {} (version {version})",
      manifest_path.display()
    ));
    out.line("Reminder: back up FERRICHECK_SECRET_KEY from .env separately; losing it loses stored secrets.");
    return Ok(json!({
      "dryRun": true,
      "backupDir": backup_dir,
      "databaseDump": dump_path,
      "manifest": manifest_path,
      "ferricheckVersion": version,
      "createdAt": created_at,
    }));
  }

  let dump_file = create_private_backup_files(&args.out, &backup_dir, &dump_path)?;
  let status = Command::new("docker")
    .arg("compose")
    .arg("-f")
    .arg(&compose_file)
    .args([
      "exec",
      "-T",
      "postgres",
      "pg_dump",
      "-U",
      "ferricheck",
      "-Fc",
      "ferricheck",
    ])
    .current_dir(&args.dir)
    .stdout(Stdio::from(dump_file))
    .status()
    .context("running `docker compose exec -T postgres pg_dump`")?;
  if !status.success() {
    let _ = std::fs::remove_dir_all(&backup_dir);
    return Err(Failure::new("failed", format!("`pg_dump` exited with status {status}")).into());
  }

  let (sha256, bytes) = sha256_file(&dump_path)?;
  if bytes == 0 {
    let _ = std::fs::remove_dir_all(&backup_dir);
    return Err(Failure::new("failed", "`pg_dump` produced an empty 0-byte dump").into());
  }
  write_backup_manifest(&manifest_path, &created_at, &version, &sha256, bytes)?;

  out.line(format!("Backup written to {}", backup_dir.display()));
  out.line(format!("  database.dump: {bytes} bytes (sha256: {sha256})"));
  out.line(format!("  manifest.json: version {version}"));
  out.line(
    "WARNING: Back up FERRICHECK_SECRET_KEY from .env separately (e.g. password manager or KMS). \
     Without it, encrypted secrets in this database dump cannot be decrypted.",
  );

  Ok(json!({
    "dryRun": false,
    "backupDir": backup_dir,
    "databaseDump": dump_path,
    "manifest": manifest_path,
    "ferricheckVersion": version,
    "createdAt": created_at,
    "sha256": sha256,
    "bytes": bytes,
  }))
}

const PG_RESTORE_COMPOSE_ARGS: &[&str] = &[
  "exec",
  "-T",
  "postgres",
  "pg_restore",
  "-U",
  "ferricheck",
  "-d",
  "ferricheck",
  "--clean",
  "--if-exists",
  "--single-transaction",
  "--exit-on-error",
];

fn tls_enabled_in_env(env: &BTreeMap<String, String>) -> bool {
  env.get("FERRICHECK_DOMAIN").is_some_and(|v| !v.trim().is_empty())
    || env.get("CADDY_DOMAIN").is_some_and(|v| !v.trim().is_empty())
}

fn detect_tls_profile(dir: &Path, compose_file: &Path) -> bool {
  if read_env_map(dir).is_some_and(|env| tls_enabled_in_env(&env)) {
    return true;
  }
  Command::new("docker")
    .arg("compose")
    .arg("-f")
    .arg(compose_file)
    .args(["--profile", "tls", "ps", "--status", "running", "--services"])
    .current_dir(dir)
    .output()
    .ok()
    .filter(|output| output.status.success())
    .is_some_and(|output| {
      String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim() == "caddy")
    })
}

fn compose_profile_args<'a>(tls: bool, subcommand: &[&'a str]) -> Vec<&'a str> {
  let mut args = Vec::with_capacity(subcommand.len() + 2);
  if tls {
    args.extend(["--profile", "tls"]);
  }
  args.extend_from_slice(subcommand);
  args
}

pub fn restore(args: &RestoreArgs, out: Output) -> anyhow::Result<Value> {
  let (dump_path, manifest) = verify_backup(&args.backup_path)?;
  let checksum = manifest
    .files
    .get("database.dump")
    .map_or_default(|f| f.sha256.as_str());

  if !args.yes {
    return Err(
      Failure {
        code: "confirmation_required",
        message: format!(
          "verified backup {} (created {}, version {}, sha256 {}); re-run with --yes to overwrite the Postgres database",
          dump_path.display(),
          manifest.created_at,
          manifest.ferricheck_version,
          checksum
        ),
        data: Some(json!({
          "databaseDump": dump_path,
          "manifest": manifest,
        })),
        exit: CONFIRMATION_EXIT,
      }
      .into(),
    );
  }

  let compose_file = find_compose_file(&args.dir).ok_or_else(|| {
    Failure::new(
      "not_found",
      format!("no compose file (selfhost.yaml) found in {}", args.dir.display()),
    )
  })?;

  out.line("Stopping `server` service so no live connections hold locks during restore...");
  run_compose(&args.dir, &compose_file, &["stop", "server"])?;

  let dump_file = std::fs::File::open(&dump_path).with_context(|| format!("opening {}", dump_path.display()))?;
  let restore_res = Command::new("docker")
    .arg("compose")
    .arg("-f")
    .arg(&compose_file)
    .args(PG_RESTORE_COMPOSE_ARGS)
    .current_dir(&args.dir)
    .stdin(Stdio::from(dump_file))
    .status()
    .context("running `docker compose exec -T postgres pg_restore`");

  // Always bring `server` back up after `pg_restore` finishes or fails.
  let start_res = run_compose(&args.dir, &compose_file, &["start", "server"]);

  let status = restore_res?;
  if !status.success() {
    return Err(Failure::new("failed", format!("`pg_restore` exited with status {status}")).into());
  }
  start_res?;

  out.line(format!(
    "Restored Postgres from {} (verified sha256: {checksum}) and restarted `server`.",
    dump_path.display()
  ));
  out.line("Ensure .env holds the matching FERRICHECK_SECRET_KEY.");

  Ok(json!({
    "restored": true,
    "databaseDump": dump_path,
    "createdAt": manifest.created_at,
    "ferricheckVersion": manifest.ferricheck_version,
    "sha256": checksum,
  }))
}

fn run_compose(dir: &Path, compose_file: &Path, args: &[&str]) -> anyhow::Result<()> {
  let status = Command::new("docker")
    .arg("compose")
    .arg("-f")
    .arg(compose_file)
    .args(args)
    .current_dir(dir)
    .status()
    .with_context(|| format!("running `docker compose {}`", args.join(" ")))?;
  if !status.success() {
    return Err(
      Failure::new(
        "failed",
        format!("`docker compose {}` exited with status {status}", args.join(" ")),
      )
      .into(),
    );
  }
  Ok(())
}

async fn wait_for_readiness(base: &str) -> anyhow::Result<DoctorCheck> {
  let client = reqwest::Client::builder()
    .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
    .timeout(Duration::from_secs(5))
    .build()
    .context("building HTTP client for upgrade readiness probe")?;
  let mut last_check = DoctorCheck {
    name: "readiness".to_owned(),
    status: CheckStatus::Fail,
    detail: "probe not attempted".to_owned(),
  };
  for attempt in 0..30 {
    last_check = probe_readiness(&client, base).await;
    if last_check.status == CheckStatus::Pass {
      return Ok(last_check);
    }
    if attempt < 29 {
      tokio::time::sleep(Duration::from_secs(2)).await;
    }
  }
  Err(
    Failure::new(
      "unhealthy",
      format!("stack did not become ready after upgrade: {}", last_check.detail),
    )
    .into(),
  )
}

pub async fn upgrade(args: &UpgradeArgs, out: Output) -> anyhow::Result<Value> {
  let compose_file = find_compose_file(&args.dir).ok_or_else(|| {
    Failure::new(
      "not_found",
      format!("no compose file (selfhost.yaml) found in {}", args.dir.display()),
    )
  })?;
  let env_path = args.dir.join(".env");
  if !env_path.is_file() {
    return Err(
      Failure::new(
        "not_found",
        format!("{} not found; run `ferricheck selfhost init` first", env_path.display()),
      )
      .into(),
    );
  }

  let target_version = args.tag.as_deref().map(validate_version_tag).transpose()?;
  let backup_result = if args.skip_backup {
    None
  } else {
    out.line("Running pre-upgrade database backup...");
    Some(backup(
      &BackupArgs {
        dir: args.dir.clone(),
        out: args.out.clone(),
        dry_run: false,
      },
      out,
    )?)
  };

  let effective_version = if let Some(ref version) = target_version {
    update_env_version(&env_path, version)?;
    out.line(format!(
      "Updated FERRICHECK_VERSION={version} in {} (mode 0600).",
      env_path.display()
    ));
    version.clone()
  } else {
    read_env_map(&args.dir)
      .and_then(|env| env.get("FERRICHECK_VERSION").cloned())
      .filter(|v| !v.is_empty())
      .unwrap_or_else(|| DEFAULT_VERSION.to_owned())
  };

  let tls_profile = detect_tls_profile(&args.dir, &compose_file);
  let pull_args = compose_profile_args(tls_profile, &["pull"]);
  let up_args = compose_profile_args(tls_profile, &["up", "-d"]);
  out.line(format!(
    "Pulling images for version {effective_version}{}...",
    if tls_profile { " (with --profile tls)" } else { "" }
  ));
  run_compose(&args.dir, &compose_file, &pull_args)?;
  out.line(format!(
    "Restarting services with `docker compose {}`...",
    up_args.join(" ")
  ));
  run_compose(&args.dir, &compose_file, &up_args)?;

  let target_url = resolve_target_url(&args.dir, args.url.as_deref())?;
  let readiness = wait_for_readiness(target_url.as_str().trim_end_matches('/')).await?;
  out.line(format!(
    "Upgrade complete (version {effective_version}). Readiness: {}.",
    readiness.detail
  ));

  Ok(json!({
    "upgraded": true,
    "version": effective_version,
    "backup": backup_result,
    "readiness": readiness,
  }))
}

#[cfg(test)]
mod tests {
  use std::collections::HashSet;

  use clap::Parser as _;

  use super::*;

  fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferricheck-selfhost-{label}-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  #[test]
  fn generates_high_entropy_32_byte_secret_and_hex_password() {
    let mut seen_keys = HashSet::new();
    let mut seen_passwords = HashSet::new();
    for _ in 0..8 {
      let key = generate_secret_key();
      let decoded = base64::engine::general_purpose::STANDARD.decode(&key).unwrap();
      assert_eq!(decoded.len(), 32);
      assert!(decoded.iter().any(|&b| b != 0), "secret key must have non-zero entropy");
      assert!(seen_keys.insert(key), "generated secret keys must be unique");

      let pass = generate_postgres_password();
      assert_eq!(pass.len(), 48);
      assert!(pass.chars().all(|c| c.is_ascii_hexdigit()));
      assert!(seen_passwords.insert(pass), "generated passwords must be unique");
    }
  }

  #[test]
  fn init_writes_selfhost_yaml_and_env_with_0600_and_refuses_overwrite_without_force() {
    let dir = temp_dir("init");
    let args = InitArgs {
      dir: dir.clone(),
      url: "https://monitor.example.com".to_owned(),
      tag: DEFAULT_VERSION.to_owned(),
      email_off: true,
      force: false,
      up: false,
    };
    let out = Output::new(ferricheck_cli_common::output::Format::Json);
    let result = init(&args, out).unwrap();
    assert_eq!(result["publicUrl"], "https://monitor.example.com");
    assert_eq!(result["version"], DEFAULT_VERSION);
    assert_eq!(result["emailOff"], true);
    assert_eq!(result["started"], false);

    // Embedded selfhost.yaml is written alongside .env so `init --up` works in any fresh directory.
    let compose_path = dir.join("selfhost.yaml");
    assert!(compose_path.is_file(), "selfhost.yaml must be written by init");
    let compose_text = std::fs::read_to_string(&compose_path).unwrap();
    assert_eq!(compose_text, EMBEDDED_SELFHOST_YAML);
    assert!(compose_text.contains("FERRICHECK_SERVER_MEM_LIMIT"));
    assert!(compose_text.contains("/.well-known/openid-configuration"));

    let env_path = dir.join(".env");
    let text = std::fs::read_to_string(&env_path).unwrap();
    let vars = parse_env_map(&text);
    let key = vars.get("FERRICHECK_SECRET_KEY").unwrap();
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(key).unwrap().len(), 32);
    let pw = vars.get("POSTGRES_PASSWORD").unwrap();
    assert_eq!(pw.len(), 48);
    assert_eq!(vars.get("FERRICHECK_VERSION").unwrap(), DEFAULT_VERSION);
    assert_eq!(vars.get("FERRICHECK_SIGNUP").unwrap(), "invite");
    assert_eq!(vars.get("FERRICHECK_PORT").unwrap(), "3000");
    assert_eq!(
      vars.get("FERRICHECK_PUBLIC_URL").unwrap(),
      "https://monitor.example.com"
    );
    assert_eq!(vars.get("FERRICHECK_EMAIL").unwrap(), "off");

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&env_path).unwrap().permissions().mode() & 0o777;
      assert_eq!(mode, 0o600, ".env must have mode 0600 on Unix");
    }

    // Second run without --force must refuse to overwrite.
    let err = init(&args, out).unwrap_err();
    assert!(err.to_string().contains("--force"), "unexpected error: {err}");
    assert_eq!(std::fs::read_to_string(&env_path).unwrap(), text);

    // Loosen permissions to 0644 before `--force` overwrite to verify fchmod tightens them.
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    // With --force, overwrites atomically, rotates secrets, respects --tag, and tightens mode back to 0600.
    let forced = InitArgs {
      dir: dir.clone(),
      url: "http://localhost:3000".to_owned(),
      tag: "v0.9.0".to_owned(),
      email_off: false,
      force: true,
      up: false,
    };
    init(&forced, out).unwrap();
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&env_path).unwrap().permissions().mode() & 0o777;
      assert_eq!(mode, 0o600, "--force must tighten .env back to mode 0600");
    }
    let updated = std::fs::read_to_string(&env_path).unwrap();
    let updated_vars = parse_env_map(&updated);
    assert_ne!(updated_vars.get("FERRICHECK_SECRET_KEY"), Some(key));
    assert_eq!(updated_vars.get("FERRICHECK_VERSION").unwrap(), "v0.9.0");
    assert_eq!(updated_vars.get("FERRICHECK_PORT").unwrap(), "3000");
    assert_eq!(updated_vars.get("FERRICHECK_EMAIL").unwrap(), "required");
    assert_eq!(
      updated_vars.get("FERRICHECK_PUBLIC_URL").unwrap(),
      "http://localhost:3000"
    );

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn parses_selfhost_init_flags() {
    let default = crate::Cli::try_parse_from(["ferricheck", "selfhost", "init"]).unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Init(args),
    }) = default.command
    else {
      panic!("expected selfhost init");
    };
    assert_eq!(args.dir, PathBuf::from("."));
    assert_eq!(args.url, "http://localhost:3000");
    assert_eq!(args.tag, DEFAULT_VERSION);
    assert!(args.email_off);
    assert!(!args.force);
    assert!(!args.up);

    let custom = crate::Cli::try_parse_from([
      "ferricheck",
      "selfhost",
      "init",
      "--dir",
      "/tmp/fc",
      "--url",
      "https://status.acme.io",
      "--tag",
      "v1.2.3",
      "--email-off=false",
      "--force",
      "--up",
    ])
    .unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Init(args),
    }) = custom.command
    else {
      panic!("expected selfhost init");
    };
    assert_eq!(args.dir, PathBuf::from("/tmp/fc"));
    assert_eq!(args.url, "https://status.acme.io");
    assert_eq!(args.tag, "v1.2.3");
    assert!(!args.email_off);
    assert!(args.force);
    assert!(args.up);

    // Backwards-compatible `--version` alias also works on `selfhost init`.
    let aliased = crate::Cli::try_parse_from(["ferricheck", "selfhost", "init", "--version", "v1.2.4"]).unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Init(args),
    }) = aliased.command
    else {
      panic!("expected selfhost init");
    };
    assert_eq!(args.tag, "v1.2.4");
  }

  #[test]
  fn parses_selfhost_day2_subcommand_flags() {
    // doctor
    let doc = crate::Cli::try_parse_from([
      "ferricheck",
      "selfhost",
      "doctor",
      "--dir",
      "/srv/fc",
      "--url",
      "https://fc.example.com",
    ])
    .unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Doctor(d),
    }) = doc.command
    else {
      panic!("expected selfhost doctor");
    };
    assert_eq!(d.dir, PathBuf::from("/srv/fc"));
    assert_eq!(d.url.as_deref(), Some("https://fc.example.com"));

    // backup
    let bak = crate::Cli::try_parse_from([
      "ferricheck",
      "selfhost",
      "backup",
      "--dir",
      "/srv/fc",
      "--out",
      "/var/backups",
      "--dry-run",
    ])
    .unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Backup(b),
    }) = bak.command
    else {
      panic!("expected selfhost backup");
    };
    assert_eq!(b.dir, PathBuf::from("/srv/fc"));
    assert_eq!(b.out, PathBuf::from("/var/backups"));
    assert!(b.dry_run);

    // restore
    let res = crate::Cli::try_parse_from([
      "ferricheck",
      "selfhost",
      "restore",
      "/var/backups/snap-1",
      "--dir",
      "/srv/fc",
      "--yes",
    ])
    .unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Restore(r),
    }) = res.command
    else {
      panic!("expected selfhost restore");
    };
    assert_eq!(r.backup_path, PathBuf::from("/var/backups/snap-1"));
    assert_eq!(r.dir, PathBuf::from("/srv/fc"));
    assert!(r.yes);

    // upgrade (`--tag` canonical + `--version` alias)
    let upg = crate::Cli::try_parse_from([
      "ferricheck",
      "selfhost",
      "upgrade",
      "--dir",
      "/srv/fc",
      "--tag",
      "v2.0.0",
      "--skip-backup",
    ])
    .unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Upgrade(u),
    }) = upg.command
    else {
      panic!("expected selfhost upgrade");
    };
    assert_eq!(u.dir, PathBuf::from("/srv/fc"));
    assert_eq!(u.tag.as_deref(), Some("v2.0.0"));
    assert!(u.skip_backup);

    let upg_alias = crate::Cli::try_parse_from(["ferricheck", "selfhost", "upgrade", "--version", "v2.0.1"]).unwrap();
    let crate::Command::Selfhost(SelfhostArgs {
      command: SelfhostCommand::Upgrade(u),
    }) = upg_alias.command
    else {
      panic!("expected selfhost upgrade");
    };
    assert_eq!(u.tag.as_deref(), Some("v2.0.1"));
  }

  #[test]
  fn parses_docker_compose_versions() {
    assert_eq!(
      parse_compose_version("Docker Compose version v2.29.1"),
      Some((2, 29, 1))
    );
    assert_eq!(
      parse_compose_version("Docker Compose version v2.23.0-desktop.1"),
      Some((2, 23, 0))
    );
    assert_eq!(parse_compose_version("v2.22.5"), Some((2, 22, 5)));
    assert_eq!(parse_compose_version("2.24.0+dfsg"), Some((2, 24, 0)));
    assert_eq!(parse_compose_version("not-a-version"), None);
    assert!(parse_compose_version("v2.23.0").unwrap() >= MIN_COMPOSE_VERSION);
    assert!(parse_compose_version("v2.22.9").unwrap() < MIN_COMPOSE_VERSION);
  }

  #[test]
  fn verify_backup_checks_manifest_sha256_and_restore_requires_yes() {
    let dir = temp_dir("backup-verify");
    let dump_path = dir.join("database.dump");
    std::fs::write(&dump_path, b"PGDMP-synthetic-test-payload").unwrap();
    let (sha256, bytes) = sha256_file(&dump_path).unwrap();

    let mut files = BTreeMap::new();
    files.insert("database.dump".to_owned(), BackupFileEntry { sha256, bytes });
    let manifest = BackupManifest {
      schema_version: 1,
      created_at: "2026-12-08T08:00:00Z".to_owned(),
      ferricheck_version: "v0.9.0".to_owned(),
      files,
      notes: "keep key safe".to_owned(),
    };
    std::fs::write(
      dir.join("manifest.json"),
      serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // Valid directory and direct dump path both verify cleanly.
    let (verified_dump, verified_manifest) = verify_backup(&dir).unwrap();
    assert_eq!(verified_dump, dump_path);
    assert_eq!(verified_manifest, manifest);
    assert!(verify_backup(&dump_path).is_ok());

    // Restore without --yes returns CONFIRMATION_EXIT (2) after verifying checksum.
    let out = Output::new(ferricheck_cli_common::output::Format::Json);
    let err = restore(
      &RestoreArgs {
        backup_path: dir.clone(),
        dir: dir.clone(),
        yes: false,
      },
      out,
    )
    .unwrap_err();
    let failure = err.downcast_ref::<Failure>().unwrap();
    assert_eq!(failure.code, "confirmation_required");
    assert_eq!(failure.exit, CONFIRMATION_EXIT);

    // Tampered dump is rejected with checksum_mismatch.
    std::fs::write(&dump_path, b"PGDMP-corrupted-test-payload").unwrap();
    let err = verify_backup(&dir).unwrap_err();
    let failure = err.downcast_ref::<Failure>().unwrap();
    assert_eq!(failure.code, "checksum_mismatch");

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn backup_dry_run_works_without_docker_and_update_env_version_preserves_0600() {
    let dir = temp_dir("env-version");
    let out = Output::new(ferricheck_cli_common::output::Format::Json);
    init(
      &InitArgs {
        dir: dir.clone(),
        url: "http://localhost:3000".to_owned(),
        tag: DEFAULT_VERSION.to_owned(),
        email_off: true,
        force: false,
        up: false,
      },
      out,
    )
    .unwrap();

    // Dry-run backup succeeds without executing docker.
    let dry = backup(
      &BackupArgs {
        dir: dir.clone(),
        out: dir.join("backups"),
        dry_run: true,
      },
      out,
    )
    .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["ferricheckVersion"], DEFAULT_VERSION);
    assert!(!dir.join("backups").exists());

    // Loosen permissions to verify update_env_version tightens back to 0600 and preserves secrets.
    let env_path = dir.join(".env");
    let before = parse_env_map(&std::fs::read_to_string(&env_path).unwrap());
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    update_env_version(&env_path, "v1.4.2").unwrap();
    let after_text = std::fs::read_to_string(&env_path).unwrap();
    let after = parse_env_map(&after_text);
    assert_eq!(after.get("FERRICHECK_VERSION").map(String::as_str), Some("v1.4.2"));
    assert_eq!(after.get("FERRICHECK_SECRET_KEY"), before.get("FERRICHECK_SECRET_KEY"));
    assert_eq!(after.get("POSTGRES_PASSWORD"), before.get("POSTGRES_PASSWORD"));
    assert!(after_text.contains("# Generated by `ferricheck selfhost init`."));

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&env_path).unwrap().permissions().mode() & 0o777;
      assert_eq!(mode, 0o600, "update_env_version must preserve/tighten mode 0600");
    }

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[tokio::test]
  async fn doctor_http_probes_verify_readyz_ping_and_oidc_discovery() {
    let app = axum::Router::new()
      .route("/readyz", axum::routing::get(|| async { "ok" }))
      .route(
        "/ping/{token}",
        axum::routing::get(|| async {
          (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": { "code": "not_found", "message": "unknown ping" } })),
          )
        }),
      )
      .route(
        "/.well-known/openid-configuration",
        axum::routing::get(|| async {
          axum::Json(json!({
            "issuer": "http://127.0.0.1",
            "jwks_uri": "http://127.0.0.1/.well-known/jwks.json"
          }))
        }),
      );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
      let _ = axum::serve(listener, app).await;
    });

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");
    assert_eq!(probe_readiness(&client, &base).await.status, CheckStatus::Pass);
    assert_eq!(probe_ping(&client, &base).await.status, CheckStatus::Pass);
    assert_eq!(probe_oidc_discovery(&client, &base).await.status, CheckStatus::Pass);

    server.abort();
  }

  #[test]
  fn env_permissions_check_rejects_unreadable_and_loose_modes() {
    let dir = temp_dir("env-perms");
    let env_path = dir.join(".env");
    std::fs::write(&env_path, "FERRICHECK_VERSION=main\n").unwrap();

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      for pass_mode in [0o600, 0o400] {
        std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(pass_mode)).unwrap();
        assert_eq!(
          check_env_permissions(&dir).status,
          CheckStatus::Pass,
          "mode {pass_mode:04o} should pass"
        );
      }
      for warn_mode in [0o000, 0o200, 0o640, 0o644, 0o604] {
        std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(warn_mode)).unwrap();
        assert_eq!(
          check_env_permissions(&dir).status,
          CheckStatus::Warn,
          "mode {warn_mode:04o} should warn"
        );
      }
      // Restore permissions so cleanup succeeds cleanly.
      std::fs::set_permissions(&env_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn private_backup_files_have_restricted_permissions_and_empty_dump_is_rejected() {
    let root = temp_dir("backup-perms");
    let out_dir = root.join("backups");
    let backup_dir = out_dir.join("ferricheck-backup-test");
    let dump_path = backup_dir.join("database.dump");
    let _file = create_private_backup_files(&out_dir, &backup_dir, &dump_path).unwrap();

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      assert_eq!(
        std::fs::metadata(&backup_dir).unwrap().permissions().mode() & 0o777,
        0o700
      );
      assert_eq!(
        std::fs::metadata(&dump_path).unwrap().permissions().mode() & 0o777,
        0o600
      );
    }

    // A 0-byte dump with matching manifest must still be rejected by verify_backup.
    let (sha256, bytes) = sha256_file(&dump_path).unwrap();
    assert_eq!(bytes, 0);
    write_backup_manifest(
      &backup_dir.join("manifest.json"),
      "2026-12-08T08:00:00Z",
      "main",
      &sha256,
      0,
    )
    .unwrap();
    let err = verify_backup(&backup_dir).unwrap_err();
    assert!(err.to_string().contains("0 bytes"), "{err}");

    std::fs::remove_dir_all(&root).unwrap();
  }

  #[test]
  fn restore_args_are_transactional_and_upgrade_detects_tls_profile() {
    assert!(PG_RESTORE_COMPOSE_ARGS.contains(&"--clean"));
    assert!(PG_RESTORE_COMPOSE_ARGS.contains(&"--if-exists"));
    assert!(PG_RESTORE_COMPOSE_ARGS.contains(&"--single-transaction"));
    assert!(PG_RESTORE_COMPOSE_ARGS.contains(&"--exit-on-error"));

    let empty = parse_env_map("FERRICHECK_VERSION=main\n# FERRICHECK_DOMAIN=example.com\n");
    assert!(!tls_enabled_in_env(&empty));
    assert_eq!(compose_profile_args(false, &["pull"]), vec!["pull"]);
    assert_eq!(compose_profile_args(false, &["up", "-d"]), vec!["up", "-d"]);

    let fc_domain = parse_env_map("FERRICHECK_DOMAIN=monitor.example.com\n");
    assert!(tls_enabled_in_env(&fc_domain));
    let caddy_domain = parse_env_map("CADDY_DOMAIN=monitor.example.com\n");
    assert!(tls_enabled_in_env(&caddy_domain));
    assert_eq!(compose_profile_args(true, &["pull"]), vec!["--profile", "tls", "pull"]);
    assert_eq!(
      compose_profile_args(true, &["up", "-d"]),
      vec!["--profile", "tls", "up", "-d"]
    );
  }
}
