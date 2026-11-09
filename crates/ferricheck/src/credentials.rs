//! What `ferricheck login` keeps: for each control plane, its logins, each
//! acting in the organizations picked when signing in, with an OAuth access
//! token, the refresh token that renews it, and when it expires. One JSON file in the user's config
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

/// One sign-in to one control plane: one grant, acting in the
/// organizations picked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
  /// The organizations it acts in, by slug.
  #[serde(default)]
  pub orgs: Vec<String>,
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
  /// No two name the same organization.
  #[serde(default, deserialize_with = "filed_logins")]
  pub logins: Vec<Login>,
}

/// The logins as filed now, or as a store written before a login could act
/// in several organizations filed them: one per organization, keyed by its
/// slug. Read either way, so signing in again or out still works.
fn filed_logins<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Login>, D::Error> {
  #[derive(Deserialize)]
  #[serde(untagged)]
  enum Filed {
    Now(Vec<Login>),
    PerOrganization(BTreeMap<String, Login>),
  }
  Ok(match Filed::deserialize(deserializer)? {
    Filed::Now(logins) => logins,
    Filed::PerOrganization(logins) => logins
      .into_iter()
      .map(|(org, mut login)| {
        login.orgs = vec![org];
        login
      })
      .collect(),
  })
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

  /// The login for `server` acting in `org`, or in the server's default
  /// organization.
  #[must_use]
  pub fn login(&self, server: &str, org: Option<&str>) -> Option<(String, &Login)> {
    let filed = self.servers.get(server)?;
    let org = org.map(str::to_owned).or_else(|| filed.default.clone())?;
    let login = filed.logins.iter().find(|login| login.orgs.contains(&org))?;
    Some((org, login))
  }

  /// Files a login, which takes over the organizations it names from any
  /// other; a login left with none is forgotten. The server's default
  /// organization becomes `default` when given (one the login names), else
  /// stays while some login still names it, else is the login's only
  /// organization; a login of several leaves none to guess. The server
  /// becomes the default.
  pub fn put(&mut self, server: &str, default: Option<&str>, login: Login) {
    let filed = self.servers.entry(server.to_owned()).or_default();
    for other in &mut filed.logins {
      other.orgs.retain(|org| !login.orgs.contains(org));
    }
    filed.logins.retain(|other| !other.orgs.is_empty());
    filed.logins.push(login);
    let named = |org: &String| filed.logins.iter().any(|login| login.orgs.contains(org));
    filed.default = match default {
      Some(org) => Some(org.to_owned()),
      None if filed.default.as_ref().is_some_and(named) => filed.default.clone(),
      None => match filed.logins.last().map(|login| login.orgs.as_slice()) {
        Some([only]) => Some(only.clone()),
        _ => None,
      },
    };
    self.default = Some(server.to_owned());
  }

  /// The organizations `server`'s logins act in.
  #[must_use]
  pub fn orgs(&self, server: &str) -> Vec<String> {
    self
      .servers
      .get(server)
      .map(|filed| filed.logins.iter().flat_map(|login| login.orgs.clone()).collect())
      .unwrap_or_default()
  }

  /// Replaces the login acting in `org` with its renewal.
  pub fn renew(&mut self, server: &str, org: &str, renewed: Login) {
    if let Some(login) = self.servers.get_mut(server).and_then(|filed| {
      filed
        .logins
        .iter_mut()
        .find(|login| login.orgs.iter().any(|named| named == org))
    }) {
      *login = renewed;
    }
  }

  /// Forgets the login acting in `org`, with every organization it acts
  /// in; the server's default moves to another login's, and a server left
  /// with none is forgotten too.
  pub fn remove(&mut self, server: &str, org: &str) -> Option<Login> {
    let filed = self.servers.get_mut(server)?;
    let at = filed
      .logins
      .iter()
      .position(|login| login.orgs.iter().any(|named| named == org))?;
    let removed = filed.logins.remove(at);
    if filed
      .default
      .as_ref()
      .is_some_and(|default| removed.orgs.contains(default))
    {
      filed.default = match filed.logins.as_slice() {
        [only] if only.orgs.len() == 1 => Some(only.orgs[0].clone()),
        _ => None,
      };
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

  fn login(user: &str, orgs: &[&str]) -> Login {
    Login {
      orgs: orgs.iter().map(|org| (*org).to_owned()).collect(),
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
  fn logins_are_filed_per_server_with_their_organizations() {
    let dir = std::env::temp_dir().join(format!("ferricheck-credentials-{}", uuid::Uuid::now_v7()));
    let mut store = Store::default();
    store.put(
      "https://a.example.com",
      Some("acme"),
      login("salama", &["acme", "globex"]),
    );
    store.put("https://b.example.com", None, login("other", &["acme"]));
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
    assert_eq!(
      store.login("https://b.example.com", None).unwrap().0,
      "acme",
      "a login of one organization acts there by default"
    );
    let (org, found) = store.login("https://a.example.com", None).unwrap();
    assert_eq!((org.as_str(), found.user.as_str()), ("acme", "salama@example.com"));
    let (org, found) = store.login("https://a.example.com", Some("globex")).unwrap();
    assert_eq!((org.as_str(), found.user.as_str()), ("globex", "salama@example.com"));
    assert!(store.login("https://a.example.com", Some("initech")).is_none());

    store.put("https://a.example.com", None, login("second", &["globex", "initech"]));
    assert_eq!(store.servers["https://a.example.com"].logins.len(), 2);
    assert_eq!(
      store.login("https://a.example.com", Some("globex")).unwrap().1.user,
      "second@example.com"
    );
    assert_eq!(
      store.login("https://a.example.com", None).unwrap().0,
      "acme",
      "the chosen default stays while a login still acts there"
    );

    store.remove("https://a.example.com", "acme").unwrap();
    assert!(
      store.login("https://a.example.com", None).is_none(),
      "of several organizations, none is guessed"
    );
    assert_eq!(store.orgs("https://a.example.com"), vec!["globex", "initech"]);
    store.remove("https://a.example.com", "initech").unwrap();
    assert!(
      store.login("https://a.example.com", Some("globex")).is_none(),
      "a login leaves whole"
    );
    assert_eq!(store.default.as_deref(), Some("https://b.example.com"));
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_store_filed_per_organization_still_reads() {
    let dir = std::env::temp_dir().join(format!("ferricheck-credentials-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
      dir.join(FILE),
      serde_json::json!({
        "default": "https://a.example.com",
        "servers": { "https://a.example.com": { "default": "globex", "logins": {
          "acme": { "resource": "https://a.example.com/api", "clientId": "ferricheck-cli",
                    "accessToken": "fcoa_one", "refreshToken": "fcor_one", "expiresAt": 0,
                    "scopes": ["checks:read"], "user": "salama@example.com" },
          "globex": { "resource": "https://a.example.com/api", "clientId": "ferricheck-cli",
                      "accessToken": "fcoa_two", "refreshToken": "fcor_two", "expiresAt": 0,
                      "scopes": ["checks:read"], "user": "salama@example.com" } } } }
      })
      .to_string(),
    )
    .unwrap();
    let mut store = Store::load_from(&dir).unwrap();
    let (org, login) = store.login("https://a.example.com", None).unwrap();
    assert_eq!(
      (org.as_str(), login.refresh_token.as_deref()),
      ("globex", Some("fcor_two"))
    );
    assert_eq!(
      store.login("https://a.example.com", Some("acme")).unwrap().1.orgs,
      vec!["acme"]
    );
    let removed = store.remove("https://a.example.com", "acme").unwrap();
    assert_eq!(
      removed.refresh_token.as_deref(),
      Some("fcor_one"),
      "its grant can still be revoked"
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_renewal_replaces_the_login_in_place() {
    let mut store = Store::default();
    store.put(
      "https://a.example.com",
      Some("acme"),
      login("salama", &["acme", "globex"]),
    );
    let mut renewed = login("salama", &["acme", "globex"]);
    renewed.access_token = "fcoa_renewed".to_owned();
    store.renew("https://a.example.com", "globex", renewed);
    let filed = &store.servers["https://a.example.com"];
    assert_eq!(filed.logins.len(), 1);
    assert_eq!(filed.logins[0].access_token, "fcoa_renewed");
    assert_eq!(filed.default.as_deref(), Some("acme"));
  }
}
