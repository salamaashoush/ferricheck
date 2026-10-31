//! What `ferricheck login` keeps: for each control plane, the organizations
//! signed in to there, each with an OAuth access token, the refresh token
//! that renews it, and when it expires. One JSON file in the user's config
//! directory, readable by its owner only, written whole through a temporary
//! file so a crash never leaves half of it. A lock file beside it keeps two
//! commands from refreshing the same login at once: a refresh token works
//! once, and presenting it a second time revokes the whole grant.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

const FILE: &str = "credentials.json";
const LOCK: &str = "credentials.lock";

/// One organization signed in to on one control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
  /// The resource the tokens are for (RFC 8707), named again on refresh.
  pub resource: String,
  pub client_id: String,
  pub access_token: String,
  pub refresh_token: Option<String>,
  /// Seconds since the Unix epoch.
  pub expires_at: i64,
  pub scopes: Vec<String>,
  pub user: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
  /// The organization commands act in when none is named.
  pub default: Option<String>,
  #[serde(default)]
  pub logins: BTreeMap<String, Login>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
  /// The control plane commands reach when none is named: the last one
  /// signed in to.
  pub default: Option<String>,
  #[serde(default)]
  pub servers: BTreeMap<String, Server>,
}

/// The directory holding the file: `FERRICHECK_CONFIG_DIR`, else the
/// platform's config directory (`$XDG_CONFIG_HOME` or `~/.config` on Linux
/// and macOS, as `gh` keeps its own, `%APPDATA%` on Windows).
pub fn dir() -> anyhow::Result<PathBuf> {
  if let Some(dir) = std::env::var_os("FERRICHECK_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
    return Ok(PathBuf::from(dir));
  }
  if cfg!(windows)
    && let Some(appdata) = std::env::var_os("APPDATA")
  {
    return Ok(PathBuf::from(appdata).join("ferricheck"));
  }
  if let Some(config) = std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
    return Ok(PathBuf::from(config).join("ferricheck"));
  }
  let home = std::env::var_os("HOME").context("no home directory to keep the login in; set FERRICHECK_CONFIG_DIR")?;
  Ok(PathBuf::from(home).join(".config").join("ferricheck"))
}

/// The key a control plane is filed under: its URL without a trailing slash.
#[must_use]
pub fn server_key(url: &url::Url) -> String {
  url.as_str().trim_end_matches('/').to_owned()
}

impl Store {
  pub fn load() -> anyhow::Result<Self> {
    Self::load_from(&dir()?)
  }

  pub fn load_from(dir: &Path) -> anyhow::Result<Self> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
      Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display())),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
      Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
  }

  pub fn save_to(&self, dir: &Path) -> anyhow::Result<()> {
    create_private_dir(dir)?;
    let path = dir.join(FILE);
    let temporary = dir.join(format!("{FILE}.{}", std::process::id()));
    let mut file = private_file(&temporary)?;
    file.write_all(&serde_json::to_vec_pretty(self)?)?;
    file.sync_all()?;
    std::fs::rename(&temporary, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
  }

  /// The login for `server` and `org`, or the server's default organization.
  #[must_use]
  pub fn login(&self, server: &str, org: Option<&str>) -> Option<(String, &Login)> {
    let filed = self.servers.get(server)?;
    let org = org.map(str::to_owned).or_else(|| filed.default.clone())?;
    filed.logins.get(&org).map(|login| (org, login))
  }

  /// Files a login, making it the default for its server and the server the
  /// default.
  pub fn put(&mut self, server: &str, org: &str, login: Login) {
    let filed = self.servers.entry(server.to_owned()).or_default();
    filed.logins.insert(org.to_owned(), login);
    filed.default = Some(org.to_owned());
    self.default = Some(server.to_owned());
  }

  /// Forgets a login; the server's default moves to another of its logins,
  /// and a server left with none is forgotten too.
  pub fn remove(&mut self, server: &str, org: &str) -> Option<Login> {
    let filed = self.servers.get_mut(server)?;
    let removed = filed.logins.remove(org)?;
    if filed.default.as_deref() == Some(org) {
      filed.default = filed.logins.keys().next().cloned();
    }
    if filed.logins.is_empty() {
      self.servers.remove(server);
      if self.default.as_deref() == Some(server) {
        self.default = self.servers.keys().next().cloned();
      }
    }
    Some(removed)
  }
}

/// Holds the store's lock until dropped.
pub struct Locked(File);

impl Drop for Locked {
  fn drop(&mut self) {
    let _ = self.0.unlock();
  }
}

/// Waits for the store's lock, for a read, change and write that no other
/// command may interleave with.
pub fn lock(dir: &Path) -> anyhow::Result<Locked> {
  create_private_dir(dir)?;
  let file = private_file(&dir.join(LOCK))?;
  file.lock().context("locking the stored login")?;
  Ok(Locked(file))
}

fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
  }
  Ok(())
}

/// A file only its owner reads or writes, from the moment it exists.
fn private_file(path: &Path) -> anyhow::Result<File> {
  let mut options = OpenOptions::new();
  options.write(true).create(true).truncate(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600);
  }
  let file = options
    .open(path)
    .with_context(|| format!("writing {}", path.display()))?;
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
  }
  Ok(file)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn login(user: &str) -> Login {
    Login {
      resource: "https://ferricheck.example.com/api".to_owned(),
      client_id: "ferricheck-cli".to_owned(),
      access_token: format!("fcoa_{user}"),
      refresh_token: Some(format!("fcor_{user}")),
      expires_at: 0,
      scopes: vec!["checks:read".to_owned()],
      user: format!("{user}@example.com"),
    }
  }

  #[test]
  fn logins_are_filed_per_server_and_organization() {
    let dir = std::env::temp_dir().join(format!("ferricheck-credentials-{}", uuid::Uuid::now_v7()));
    let mut store = Store::default();
    store.put("https://a.example.com", "acme", login("salama"));
    store.put("https://a.example.com", "globex", login("salama"));
    store.put("https://b.example.com", "acme", login("other"));
    store.save_to(&dir).unwrap();
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
      assert_eq!(mode & 0o777, 0o600, "only its owner reads it");
      let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
      assert_eq!(mode & 0o777, 0o700);
    }
    let mut store = Store::load_from(&dir).unwrap();
    assert_eq!(store.default.as_deref(), Some("https://b.example.com"));
    let (org, found) = store.login("https://a.example.com", None).unwrap();
    assert_eq!((org.as_str(), found.user.as_str()), ("globex", "salama@example.com"));
    assert!(store.login("https://a.example.com", Some("initech")).is_none());
    store.remove("https://a.example.com", "globex").unwrap();
    assert_eq!(store.login("https://a.example.com", None).unwrap().0, "acme");
    store.remove("https://b.example.com", "acme").unwrap();
    assert_eq!(store.default.as_deref(), Some("https://a.example.com"));
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
