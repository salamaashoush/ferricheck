//! Browser context options beyond the basics in [`crate::check`]: what a
//! page may do without asking, how it is reached, and the project files a
//! check's browser starts from (a signed-in storage state, an archive of
//! responses to replay).

use serde::{Deserialize, Serialize};

use crate::check::{BrowserName, ConfigError};

/// A permission granted to every page of the context, under Playwright's
/// names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
  Geolocation,
  Notifications,
  Camera,
  Microphone,
  ClipboardRead,
  ClipboardWrite,
  Midi,
  MidiSysex,
  BackgroundSync,
  AmbientLightSensor,
  Accelerometer,
  Gyroscope,
  Magnetometer,
  PaymentHandler,
  StorageAccess,
  LocalFonts,
  LocalNetworkAccess,
  ScreenWakeLock,
}

impl Permission {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Geolocation => "geolocation",
      Self::Notifications => "notifications",
      Self::Camera => "camera",
      Self::Microphone => "microphone",
      Self::ClipboardRead => "clipboard-read",
      Self::ClipboardWrite => "clipboard-write",
      Self::Midi => "midi",
      Self::MidiSysex => "midi-sysex",
      Self::BackgroundSync => "background-sync",
      Self::AmbientLightSensor => "ambient-light-sensor",
      Self::Accelerometer => "accelerometer",
      Self::Gyroscope => "gyroscope",
      Self::Magnetometer => "magnetometer",
      Self::PaymentHandler => "payment-handler",
      Self::StorageAccess => "storage-access",
      Self::LocalFonts => "local-fonts",
      Self::LocalNetworkAccess => "local-network-access",
      Self::ScreenWakeLock => "screen-wake-lock",
    }
  }

  /// `WebKit` grants only these; ferridriver refuses the rest there.
  #[must_use]
  pub const fn on_webkit(self) -> bool {
    matches!(
      self,
      Self::Geolocation
        | Self::Notifications
        | Self::ClipboardRead
        | Self::ScreenWakeLock
        | Self::Camera
        | Self::Microphone
    )
  }
}

/// `prefers-reduced-motion` as the page sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ReducedMotion {
  Reduce,
  NoPreference,
}

impl ReducedMotion {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Reduce => "reduce",
      Self::NoPreference => "no-preference",
    }
  }
}

/// What a replayed archive does with a request it holds no response for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum HarNotFound {
  /// The request fails, so the page sees only what was recorded.
  #[default]
  Abort,
  /// The request goes to the network as usual.
  Fallback,
}

impl HarNotFound {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Abort => "abort",
      Self::Fallback => "fallback",
    }
  }
}

/// Requests answered from a HAR archive kept with the project instead of
/// the network: a third party that is down, slow or rate limited stays out
/// of the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HarReplay {
  /// The name of one of the project's HAR archives.
  pub archive: String,
  #[serde(default)]
  pub not_found: HarNotFound,
  /// Only requests whose URL matches this glob are replayed, such as
  /// `**/api/**`; every request when absent.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
}

/// A proxy the browser's traffic goes through. Fields may reference
/// secrets as `{{NAME}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Proxy {
  /// `http://proxy.example.com:3128`; `https://`, `socks4://` and
  /// `socks5://` too.
  pub server: String,
  /// Hosts reached directly: `localhost, .internal.example.com`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub bypass: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub username: Option<String>,
  /// Usually `{{SECRET_NAME}}`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub password: Option<String>,
}

const PROXY_SCHEMES: &[&str] = &["http", "https", "socks4", "socks5"];
pub const MAX_USER_AGENT: usize = 512;
const MAX_FILE_NAME: usize = 64;

fn invalid(field: &str, message: impl Into<String>) -> ConfigError {
  ConfigError::Invalid {
    field: format!("config.context.{field}"),
    message: message.into(),
  }
}

/// Permissions sorted, without duplicates, and each one the browsers
/// grant.
pub(crate) fn validate_permissions(
  permissions: &mut Vec<Permission>,
  browsers: &[BrowserName],
) -> Result<(), ConfigError> {
  permissions.sort();
  permissions.dedup();
  if browsers.contains(&BrowserName::Webkit)
    && let Some(refused) = permissions.iter().find(|permission| !permission.on_webkit())
  {
    return Err(invalid(
      "permissions",
      format!("WebKit cannot grant {}; leave it out or drop WebKit", refused.as_str()),
    ));
  }
  Ok(())
}

pub(crate) fn validate_user_agent(user_agent: &str) -> Result<(), ConfigError> {
  if user_agent.len() > MAX_USER_AGENT || user_agent.chars().any(char::is_control) {
    return Err(invalid(
      "userAgent",
      format!("a user agent is one line of at most {MAX_USER_AGENT} characters"),
    ));
  }
  Ok(())
}

/// A project file's name: letters, digits, `-`, `_` and `.`, as a check
/// refers to it.
#[must_use]
pub fn valid_file_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= MAX_FILE_NAME
    && name
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub(crate) fn validate_file_reference(name: &str, field: &str) -> Result<(), ConfigError> {
  if valid_file_name(name) {
    Ok(())
  } else {
    Err(invalid(
      field,
      format!("`{name}` is not a file name such as signed-in or checkout.har"),
    ))
  }
}

impl HarReplay {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    self.archive = self.archive.trim().to_owned();
    validate_file_reference(&self.archive, "har.archive")?;
    if self.url.as_deref().is_some_and(|url| url.trim().is_empty()) {
      self.url = None;
    }
    if self
      .url
      .as_deref()
      .is_some_and(|url| url.len() > 2048 || url.chars().any(char::is_whitespace))
    {
      return Err(invalid("har.url", "a URL glob such as **/api/** without spaces"));
    }
    Ok(())
  }
}

impl Proxy {
  pub(crate) fn validate(&mut self) -> Result<(), ConfigError> {
    self.server = self.server.trim().to_owned();
    for value in [&mut self.bypass, &mut self.username, &mut self.password] {
      if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
        *value = None;
      }
    }
    if self.server.trim_start().starts_with("{{") {
      return Ok(());
    }
    let probe = self.server.replace("{{", "x").replace("}}", "x");
    let url = url::Url::parse(&probe)
      .map_err(|e| invalid("proxy.server", format!("`{}` is not a proxy address: {e}", self.server)))?;
    if !PROXY_SCHEMES.contains(&url.scheme()) {
      return Err(invalid(
        "proxy.server",
        format!("scheme `{}` is not http, https, socks4 or socks5", url.scheme()),
      ));
    }
    if url.host_str().is_none_or(str::is_empty) {
      return Err(invalid("proxy.server", "the proxy address names no host"));
    }
    if self.password.is_some() && self.username.is_none() {
      return Err(invalid("proxy.username", "a proxy password needs a username"));
    }
    Ok(())
  }
}

/// What a project file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BrowserFileKind {
  /// Playwright's storage state: cookies and each origin's local storage,
  /// as `context.storageState()` writes it.
  StorageState,
  /// An HTTP Archive (HAR 1.2) to answer requests from.
  Har,
}

impl BrowserFileKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::StorageState => "storage_state",
      Self::Har => "har",
    }
  }

  /// The most a file of this kind may hold.
  #[must_use]
  pub const fn max_bytes(self) -> usize {
    match self {
      Self::StorageState => 1024 * 1024,
      Self::Har => 8 * 1024 * 1024,
    }
  }
}

impl std::str::FromStr for BrowserFileKind {
  type Err = crate::model::UnknownVariant;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "storage_state" => Ok(Self::StorageState),
      "har" => Ok(Self::Har),
      _ => Err(crate::model::UnknownVariant {
        kind: "BrowserFileKind",
        value: s.to_owned(),
      }),
    }
  }
}

/// What a file's content says about itself, read once when it is saved;
/// the content is never shown again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BrowserFileSummary {
  /// Cookies in a storage state.
  #[serde(default)]
  pub cookies: u32,
  /// Origins with local storage in a storage state.
  #[serde(default)]
  pub origins: u32,
  /// Responses in a HAR archive.
  #[serde(default)]
  pub entries: u32,
  /// The hosts the cookies or responses belong to, at most ten.
  #[serde(default)]
  pub hosts: Vec<String>,
}

const SUMMARY_HOSTS: usize = 10;

impl BrowserFileKind {
  /// Checks `content` has this kind's shape and summarizes it.
  pub fn summarize(self, content: &str) -> Result<BrowserFileSummary, String> {
    if content.len() > self.max_bytes() {
      return Err(format!(
        "the file is larger than {} MiB",
        self.max_bytes() / (1024 * 1024)
      ));
    }
    let value: serde_json::Value = serde_json::from_str(content).map_err(|e| format!("the file is not JSON: {e}"))?;
    let mut hosts = std::collections::BTreeSet::new();
    let mut summary = BrowserFileSummary::default();
    match self {
      Self::StorageState => {
        let cookies = value["cookies"]
          .as_array()
          .ok_or("a storage state has a `cookies` list, as context.storageState() writes it")?;
        let origins = value["origins"].as_array().map_or(&[][..], Vec::as_slice);
        for cookie in cookies {
          let (Some(_), Some(domain)) = (cookie["name"].as_str(), cookie["domain"].as_str()) else {
            return Err("every cookie has a `name` and a `domain`".to_owned());
          };
          hosts.insert(domain.trim_start_matches('.').to_owned());
        }
        for origin in origins {
          let origin = origin["origin"]
            .as_str()
            .ok_or("every entry of `origins` names its `origin`")?;
          if let Some(host) = url::Url::parse(origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
          {
            hosts.insert(host);
          }
        }
        summary.cookies = u32::try_from(cookies.len()).unwrap_or(u32::MAX);
        summary.origins = u32::try_from(origins.len()).unwrap_or(u32::MAX);
      },
      Self::Har => {
        let entries = value["log"]["entries"]
          .as_array()
          .ok_or("a HAR archive has `log.entries`, as a browser's network panel exports it")?;
        // What ferridriver's replay reads of each entry, so an archive it
        // cannot parse is refused here rather than failing every run.
        for (index, entry) in entries.iter().enumerate() {
          let at = |what: &str| format!("entry {} has no {what}", index + 1);
          let url = entry["request"]["url"].as_str().ok_or_else(|| at("`request.url`"))?;
          entry["request"]["method"]
            .as_str()
            .ok_or_else(|| at("`request.method`"))?;
          if !entry["response"]["status"].is_i64() {
            return Err(at("numeric `response.status`"));
          }
          let headers = &entry["response"]["headers"];
          if !headers.is_null()
            && !headers.as_array().is_some_and(|list| {
              list
                .iter()
                .all(|header| header["name"].is_string() && header["value"].is_string())
            })
          {
            return Err(at("`response.headers` list of names and values"));
          }
          if let Some(host) = url::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
          {
            hosts.insert(host);
          }
        }
        summary.entries = u32::try_from(entries.len()).unwrap_or(u32::MAX);
      },
    }
    summary.hosts = hosts.into_iter().take(SUMMARY_HOSTS).collect();
    Ok(summary)
  }
}

/// A project file a job's browser starts from, decrypted for that job only.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct JobFile {
  pub kind: BrowserFileKind,
  pub name: String,
  pub content: String,
}

impl std::fmt::Debug for JobFile {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("JobFile")
      .field("kind", &self.kind)
      .field("name", &self.name)
      .field("content", &"<redacted>")
      .finish()
  }
}

/// The values in a storage state a report must not show: every cookie's
/// and every local storage entry's.
#[must_use]
pub fn storage_state_values(content: &str) -> Vec<String> {
  let Ok(value) = serde_json::from_str::<serde_json::Value>(content) else {
    return Vec::new();
  };
  let cookies = value["cookies"].as_array().into_iter().flatten().map(|c| &c["value"]);
  let local = value["origins"]
    .as_array()
    .into_iter()
    .flatten()
    .flat_map(|origin| origin["localStorage"].as_array().into_iter().flatten())
    .map(|entry| &entry["value"]);
  cookies
    .chain(local)
    .filter_map(serde_json::Value::as_str)
    .map(str::to_owned)
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn permissions_use_playwrights_names() {
    let parsed: Vec<Permission> =
      serde_json::from_str(r#"["clipboard-read", "geolocation", "local-network-access"]"#).unwrap();
    assert_eq!(parsed[0], Permission::ClipboardRead);
    for permission in parsed {
      assert_eq!(serde_json::to_value(permission).unwrap(), permission.as_str());
    }
    assert!(serde_json::from_str::<Permission>(r#""bluetooth""#).is_err());
  }

  #[test]
  fn webkit_grants_only_its_permissions() {
    let mut granted = vec![
      Permission::Notifications,
      Permission::Geolocation,
      Permission::Notifications,
    ];
    validate_permissions(&mut granted, &[BrowserName::Webkit]).unwrap();
    assert_eq!(granted, [Permission::Geolocation, Permission::Notifications]);
    let mut midi = vec![Permission::Midi];
    let error = validate_permissions(&mut midi, &[BrowserName::Chromium, BrowserName::Webkit]).unwrap_err();
    assert_eq!(error.field().as_deref(), Some("config.context.permissions"));
    validate_permissions(&mut midi, &[BrowserName::Chromium]).unwrap();
  }

  #[test]
  fn proxies_name_a_host_with_a_known_scheme() {
    let proxy = |server: &str| Proxy {
      server: server.to_owned(),
      bypass: Some(" ".to_owned()),
      username: None,
      password: None,
    };
    let mut ok = proxy(" socks5://proxy.example.com:1080 ");
    ok.validate().unwrap();
    assert_eq!(ok.server, "socks5://proxy.example.com:1080");
    assert_eq!(ok.bypass, None);
    proxy("{{PROXY_URL}}").validate().unwrap();
    for bad in ["ftp://proxy.example.com", "proxy.example.com:3128", "http://"] {
      assert_eq!(
        proxy(bad).validate().unwrap_err().field().as_deref(),
        Some("config.context.proxy.server"),
        "{bad}"
      );
    }
    let mut orphan = proxy("http://proxy.example.com:3128");
    orphan.password = Some("{{PROXY_PASSWORD}}".to_owned());
    assert_eq!(
      orphan.validate().unwrap_err().field().as_deref(),
      Some("config.context.proxy.username")
    );
  }

  #[test]
  fn replays_name_an_archive() {
    let mut replay = HarReplay {
      archive: " checkout.har ".to_owned(),
      not_found: HarNotFound::default(),
      url: Some(String::new()),
    };
    replay.validate().unwrap();
    assert_eq!((replay.archive.as_str(), replay.url), ("checkout.har", None));
    let mut bad = HarReplay {
      archive: "../etc/passwd".to_owned(),
      not_found: HarNotFound::Fallback,
      url: None,
    };
    assert_eq!(
      bad.validate().unwrap_err().field().as_deref(),
      Some("config.context.har.archive")
    );
  }

  #[test]
  fn user_agents_are_one_line() {
    validate_user_agent("Mozilla/5.0 (compatible; AcmeBot/1.0)").unwrap();
    assert!(validate_user_agent("a\nb").is_err());
    assert!(validate_user_agent(&"x".repeat(MAX_USER_AGENT + 1)).is_err());
  }

  #[test]
  fn files_are_checked_and_summarized() {
    let state = r#"{"cookies":[{"name":"session","value":"abc123","domain":".shop.example.com","path":"/"}],
      "origins":[{"origin":"https://app.example.com","localStorage":[{"name":"token","value":"t0ken-value"}]}]}"#;
    let summary = BrowserFileKind::StorageState.summarize(state).unwrap();
    assert_eq!((summary.cookies, summary.origins), (1, 1));
    assert_eq!(summary.hosts, ["app.example.com", "shop.example.com"]);
    assert_eq!(storage_state_values(state), ["abc123", "t0ken-value"]);
    assert!(BrowserFileKind::StorageState.summarize(r#"{"origins":[]}"#).is_err());
    assert!(BrowserFileKind::StorageState.summarize("not json").is_err());

    let har = r#"{"log":{"entries":[{"request":{"method":"GET","url":"https://api.example.com/v1/cart"},
      "response":{"status":200,"headers":[{"name":"Content-Type","value":"application/json"}],"content":{"text":"{}"}}}]}}"#;
    let summary = BrowserFileKind::Har.summarize(har).unwrap();
    assert_eq!(
      (summary.entries, summary.hosts.as_slice()),
      (1, &["api.example.com".to_owned()][..])
    );
    assert!(BrowserFileKind::Har.summarize(r#"{"log":{}}"#).is_err());
    let url_only = r#"{"log":{"entries":[{"request":{"url":"https://api.example.com/"}}]}}"#;
    assert_eq!(
      BrowserFileKind::Har.summarize(url_only).unwrap_err(),
      "entry 1 has no `request.method`",
      "what ferridriver's replay cannot parse is refused"
    );
    let no_status =
      r#"{"log":{"entries":[{"request":{"method":"GET","url":"https://a.example.com/"},"response":{}}]}}"#;
    assert!(
      BrowserFileKind::Har
        .summarize(no_status)
        .unwrap_err()
        .contains("response.status")
    );
    let huge = format!("\"{}\"", "x".repeat(BrowserFileKind::StorageState.max_bytes()));
    assert!(
      BrowserFileKind::StorageState
        .summarize(&huge)
        .unwrap_err()
        .contains("MiB")
    );
  }

  #[test]
  fn file_names_stay_simple() {
    assert!(valid_file_name("signed-in_v2.json"));
    assert!(!valid_file_name(""));
    assert!(!valid_file_name("a/b"));
    assert!(!valid_file_name(&"a".repeat(MAX_FILE_NAME + 1)));
  }

  #[test]
  fn job_files_never_print_their_content() {
    let file = JobFile {
      kind: BrowserFileKind::StorageState,
      name: "signed-in".to_owned(),
      content: "s3cret-cookie".to_owned(),
    };
    assert!(!format!("{file:?}").contains("s3cret"));
  }
}
