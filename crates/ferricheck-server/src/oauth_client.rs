//! Who an OAuth client is, for the authorization server behind `/mcp`.
//!
//! An MCP client identifies itself one of two ways. Most name the HTTPS URL
//! of a Client ID Metadata Document as their `client_id`: the server fetches
//! it through the egress client (so it cannot be pointed at a private
//! address), small and quickly, and keeps the copy for as long as its cache
//! headers allow. Clients written against earlier revisions of the MCP
//! specification register instead (RFC 7591) and get an id of ours. Either
//! way the client names its redirect URIs up front, and an authorization
//! request must use one of them exactly.

use std::time::Duration;

use reqwest::header::{ACCEPT, CACHE_CONTROL, HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Postgres};
use url::Url;

use crate::state::AppState;

/// The device authorization grant's type (RFC 8628 section 3.4).
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// The ferricheck CLI's client id, a first-party client the migrations seed.
pub const CLI_CLIENT_ID: &str = "ferricheck-cli";

/// Ids handed out by dynamic registration.
pub const REGISTERED_PREFIX: &str = "fcoc";
/// The secrets of registered clients that authenticate at the token endpoint.
pub const SECRET_PREFIX: &str = "fcos";

/// The draft's recommended ceiling for a metadata document.
const MAX_DOCUMENT_BYTES: usize = 5 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CACHE: Duration = Duration::from_hours(1);
const MAX_CACHE: Duration = Duration::from_hours(24);
const MAX_REDIRECT_URIS: usize = 10;
const MAX_NAME: usize = 100;
const MAX_URL: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
  Registered,
  MetadataDocument,
  /// One of ferricheck's own, such as the CLI, seeded by a migration.
  FirstParty,
}

impl Kind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Registered => "registered",
      Self::MetadataDocument => "metadata_document",
      Self::FirstParty => "first_party",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "registered" => Self::Registered,
      "first_party" => Self::FirstParty,
      _ => Self::MetadataDocument,
    }
  }
}

#[derive(Debug, Clone)]
pub struct Client {
  pub id: String,
  pub kind: Kind,
  pub name: String,
  pub uri: Option<String>,
  pub redirect_uris: Vec<String>,
  pub grant_types: Vec<String>,
  /// Set for a registered client that authenticates with a secret.
  pub secret_hash: Option<Vec<u8>>,
}

impl Client {
  /// Whether the client asked to refresh its tokens.
  #[must_use]
  pub fn refreshes(&self) -> bool {
    self.grant_types.iter().any(|grant| grant == "refresh_token")
  }

  /// Whether the client may use the device authorization grant.
  #[must_use]
  pub fn uses_devices(&self) -> bool {
    self.grant_types.iter().any(|grant| grant == DEVICE_GRANT)
  }

  /// The registered redirect URI a request's `redirect_uri` stands for.
  #[must_use]
  pub fn redirect_for(&self, requested: &str) -> Option<&str> {
    self
      .redirect_uris
      .iter()
      .find(|registered| redirect_matches(registered, requested))
      .map(String::as_str)
  }
}

/// How a client authenticates at the token endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
  None,
  ClientSecretBasic,
  ClientSecretPost,
}

impl AuthMethod {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::None => "none",
      Self::ClientSecretBasic => "client_secret_basic",
      Self::ClientSecretPost => "client_secret_post",
    }
  }
}

/// Client metadata as a registration request or a metadata document spells
/// it (RFC 7591 section 2), with only the fields ferricheck reads.
#[derive(Debug, Default, Deserialize)]
pub struct Metadata {
  pub client_id: Option<String>,
  pub client_name: Option<String>,
  pub client_uri: Option<String>,
  pub redirect_uris: Option<Vec<String>>,
  pub grant_types: Option<Vec<String>>,
  pub response_types: Option<Vec<String>>,
  pub token_endpoint_auth_method: Option<String>,
  pub client_secret: Option<Value>,
  pub client_secret_expires_at: Option<Value>,
}

/// Metadata that passed every check.
#[derive(Debug, Clone)]
pub struct Checked {
  pub name: String,
  pub uri: Option<String>,
  pub redirect_uris: Vec<String>,
  pub grant_types: Vec<String>,
  pub auth_method: AuthMethod,
}

/// Why metadata was refused, as RFC 7591 names the two cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
  RedirectUri(String),
  Metadata(String),
}

impl std::fmt::Display for Refusal {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::RedirectUri(message) | Self::Metadata(message) => f.write_str(message),
    }
  }
}

impl Metadata {
  /// Checks registration metadata (`document: false`, where the RFC 7591
  /// default `client_secret_basic` applies) or a metadata document, which
  /// may not carry a secret and must name itself and its client.
  pub fn check(self, document: bool) -> Result<Checked, Refusal> {
    let bad = |message: &str| Err(Refusal::Metadata(message.to_owned()));
    if document && (self.client_secret.is_some() || self.client_secret_expires_at.is_some()) {
      return bad("a client metadata document must not carry a client secret");
    }
    let auth_method = match self.token_endpoint_auth_method.as_deref() {
      None if document => AuthMethod::None,
      None => AuthMethod::ClientSecretBasic,
      Some("none") => AuthMethod::None,
      Some("client_secret_basic") if !document => AuthMethod::ClientSecretBasic,
      Some("client_secret_post") if !document => AuthMethod::ClientSecretPost,
      Some(other) => {
        return Err(Refusal::Metadata(format!(
          "token_endpoint_auth_method {other} is not supported here"
        )));
      },
    };
    let redirect_uris = self.redirect_uris.unwrap_or_default();
    if redirect_uris.is_empty() {
      return Err(Refusal::RedirectUri(
        "redirect_uris must name at least one URI".to_owned(),
      ));
    }
    if redirect_uris.len() > MAX_REDIRECT_URIS {
      return Err(Refusal::RedirectUri(format!(
        "at most {MAX_REDIRECT_URIS} redirect URIs"
      )));
    }
    for uri in &redirect_uris {
      check_redirect_uri(uri).map_err(Refusal::RedirectUri)?;
    }
    let grant_types = self
      .grant_types
      .unwrap_or_else(|| vec!["authorization_code".to_owned()]);
    if !grant_types.iter().any(|grant| grant == "authorization_code")
      || grant_types
        .iter()
        .any(|grant| grant != "authorization_code" && grant != "refresh_token")
    {
      return bad("grant_types may hold only authorization_code and refresh_token, and must hold the first");
    }
    if self
      .response_types
      .is_some_and(|types| types.iter().any(|kind| kind != "code"))
    {
      return bad("response_types may hold only code");
    }
    let name: String = self
      .client_name
      .unwrap_or_default()
      .chars()
      .filter(|c| !c.is_control())
      .collect::<String>()
      .trim()
      .to_owned();
    if name.chars().count() > MAX_NAME {
      return bad("client_name is too long");
    }
    let name = if name.is_empty() {
      if document {
        return bad("a client metadata document must name its client in client_name");
      }
      redirect_host(&redirect_uris[0])
    } else {
      name
    };
    let uri = match self.client_uri {
      Some(uri) if uri.len() <= MAX_URL && Url::parse(&uri).is_ok_and(|url| url.scheme() == "https") => Some(uri),
      Some(_) => return bad("client_uri must be an https URL"),
      None => None,
    };
    Ok(Checked {
      name,
      uri,
      redirect_uris,
      grant_types,
      auth_method,
    })
  }
}

/// Where a redirect may point: an HTTPS URL, plain HTTP on this computer
/// (a native app's loopback listener), or a native app's private-use scheme
/// (RFC 8252 section 7.1), never a scheme a browser would run or read from.
pub fn check_redirect_uri(uri: &str) -> Result<(), String> {
  if uri.len() > MAX_URL {
    return Err("a redirect URI is too long".to_owned());
  }
  let url = Url::parse(uri).map_err(|_| format!("{uri} is not an absolute URI"))?;
  if url.fragment().is_some() {
    return Err(format!("{uri} must not have a fragment"));
  }
  match url.scheme() {
    "https" if url.host().is_some() => Ok(()),
    "http" if loopback(&url) => Ok(()),
    "http" | "https" => Err(format!(
      "{uri}: plain http is allowed only for localhost, 127.0.0.1 and [::1]"
    )),
    "javascript" | "data" | "file" | "vbscript" | "blob" | "about" | "ftp" | "ws" | "wss" => {
      Err(format!("{uri} uses a scheme that cannot be a redirect"))
    },
    _ => Ok(()),
  }
}

fn loopback(url: &Url) -> bool {
  match url.host() {
    Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
    None => false,
  }
}

/// Exact match, except that a loopback redirect may name any port: a
/// native app listens on whichever one is free (RFC 8252 section 7.3).
#[must_use]
pub fn redirect_matches(registered: &str, requested: &str) -> bool {
  if registered == requested {
    return true;
  }
  let (Ok(a), Ok(b)) = (Url::parse(registered), Url::parse(requested)) else {
    return false;
  };
  a.scheme() == "http"
    && b.scheme() == "http"
    && loopback(&a)
    && a.host() == b.host()
    && a.username().is_empty()
    && b.username().is_empty()
    && a.password().is_none()
    && b.password().is_none()
    && a.path() == b.path()
    && a.query() == b.query()
    && b.fragment().is_none()
}

/// What a consent screen shows of a redirect: its host, or the scheme of a
/// native app's private-use URI.
#[must_use]
pub fn redirect_host(uri: &str) -> String {
  match Url::parse(uri) {
    Ok(url) => match url.host_str() {
      Some(host) if url.scheme() == "http" || url.scheme() == "https" => host.to_owned(),
      Some(host) => format!("{}://{host}", url.scheme()),
      None => format!("{}:", url.scheme()),
    },
    Err(_) => uri.to_owned(),
  }
}

/// Whether a redirect stays on the person's own computer, where any app may
/// listen: the consent screen warns about those.
#[must_use]
pub fn redirect_is_local(uri: &str) -> bool {
  Url::parse(uri).is_ok_and(|url| (url.scheme() != "https" && url.scheme() != "http") || loopback(&url))
}

/// A `client_id` that names a metadata document rather than a registration.
#[must_use]
pub fn is_document(id: &str) -> bool {
  id.contains("://")
}

/// A metadata document's URL, held to the draft's rules: HTTPS, a path, no
/// fragment, credentials, query or dot segments.
pub fn document_url(id: &str) -> Result<Url, String> {
  let url = Url::parse(id).map_err(|_| "the client_id is not a URL".to_owned())?;
  if url.scheme() != "https" || url.host().is_none() {
    return Err("a client_id URL must use https".to_owned());
  }
  if url.path().is_empty() || url.path() == "/" {
    return Err("a client_id URL must have a path".to_owned());
  }
  if url.fragment().is_some() || url.query().is_some() || !url.username().is_empty() || url.password().is_some() {
    return Err("a client_id URL must have no fragment, query or credentials".to_owned());
  }
  // The parser removes dot segments, so look at what the client sent.
  if id
    .split(['/', '?'])
    .skip(3)
    .any(|segment| segment == "." || segment == "..")
  {
    return Err("a client_id URL must not contain . or .. segments".to_owned());
  }
  if id.len() > MAX_URL {
    return Err("the client_id is too long".to_owned());
  }
  Ok(url)
}

/// The client behind a `client_id` in an authorization request: a
/// registered one, or a metadata document from the cache or fetched now.
/// The error is for the person in front of the browser.
pub async fn resolve(state: &AppState, id: &str) -> Result<Client, String> {
  if !is_document(id) {
    return load(&state.db, id)
      .await
      .map_err(|error| error.to_string())?
      .filter(|client| client.kind != Kind::MetadataDocument)
      .ok_or_else(|| "this application is not registered with ferricheck".to_owned());
  }
  let url = document_url(id)?;
  if let Some(client) = cached(&state.db, id).await.map_err(|error| error.to_string())? {
    return Ok(client);
  }
  crate::egress::check_url(url.as_str(), state.config.allow_private_egress)
    .map_err(|_| "the application's metadata document is at a private address".to_owned())?;
  let (checked, lifetime) = fetch(&state.egress, id, &url).await?;
  store(&state.db, id, &checked, lifetime)
    .await
    .map_err(|error| error.to_string())
}

/// A client as stored, whatever its cache says; the token endpoint needs
/// only its id, grants and secret.
pub async fn load<'e, E>(executor: E, id: &str) -> sqlx::Result<Option<Client>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let row = sqlx::query!(
    "SELECT id, kind, name, uri, redirect_uris, grant_types, secret_hash FROM oauth_clients WHERE id = $1",
    id
  )
  .fetch_optional(executor)
  .await?;
  Ok(row.map(|row| Client {
    id: row.id,
    kind: Kind::parse(&row.kind),
    name: row.name,
    uri: row.uri,
    redirect_uris: row.redirect_uris,
    grant_types: row.grant_types,
    secret_hash: row.secret_hash,
  }))
}

async fn cached(db: &PgPool, id: &str) -> sqlx::Result<Option<Client>> {
  let row = sqlx::query!(
    "SELECT id, name, uri, redirect_uris, grant_types FROM oauth_clients
     WHERE id = $1 AND kind = 'metadata_document' AND refresh_at > now()",
    id
  )
  .fetch_optional(db)
  .await?;
  Ok(row.map(|row| Client {
    id: row.id,
    kind: Kind::MetadataDocument,
    name: row.name,
    uri: row.uri,
    redirect_uris: row.redirect_uris,
    grant_types: row.grant_types,
    secret_hash: None,
  }))
}

async fn store(db: &PgPool, id: &str, checked: &Checked, lifetime: Duration) -> sqlx::Result<Client> {
  sqlx::query!(
    "INSERT INTO oauth_clients (id, kind, name, uri, redirect_uris, grant_types, refresh_at)
     VALUES ($1, 'metadata_document', $2, $3, $4, $5, now() + make_interval(secs => $6))
     ON CONFLICT (id) DO UPDATE SET name = excluded.name, uri = excluded.uri, redirect_uris = excluded.redirect_uris,
       grant_types = excluded.grant_types, refresh_at = excluded.refresh_at
     WHERE oauth_clients.kind = 'metadata_document'",
    id,
    checked.name,
    checked.uri,
    &checked.redirect_uris,
    &checked.grant_types,
    lifetime.as_secs_f64(),
  )
  .execute(db)
  .await?;
  Ok(Client {
    id: id.to_owned(),
    kind: Kind::MetadataDocument,
    name: checked.name.clone(),
    uri: checked.uri.clone(),
    redirect_uris: checked.redirect_uris.clone(),
    grant_types: checked.grant_types.clone(),
    secret_hash: None,
  })
}

/// Fetches and checks the metadata document at `url`, answering it with how
/// long it may be kept. Redirects are not followed (the egress client
/// refuses them), and a document larger than 5 KiB or slower than five
/// seconds is refused.
pub async fn fetch(http: &crate::egress::Egress, id: &str, url: &Url) -> Result<(Checked, Duration), String> {
  let unreachable = || "the application's metadata document could not be fetched".to_owned();
  let mut response = http
    .get(url.clone())
    .header(ACCEPT, "application/json")
    .timeout(FETCH_TIMEOUT)
    .send()
    .await
    .map_err(|_| unreachable())?;
  if response.status() != reqwest::StatusCode::OK {
    return Err(format!(
      "the application's metadata document answered {}",
      response.status()
    ));
  }
  let too_large = || "the application's metadata document is larger than 5 KiB".to_owned();
  if response
    .content_length()
    .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
  {
    return Err(too_large());
  }
  let lifetime = cache_lifetime(response.headers());
  let mut body = Vec::new();
  while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
    body.extend_from_slice(&chunk);
    if body.len() > MAX_DOCUMENT_BYTES {
      return Err(too_large());
    }
  }
  let checked = parse_document(id, &body)?;
  Ok((checked, lifetime))
}

/// A metadata document's body, which must name exactly the URL it was
/// fetched from.
pub fn parse_document(id: &str, body: &[u8]) -> Result<Checked, String> {
  let metadata: Metadata =
    serde_json::from_slice(body).map_err(|_| "the application's metadata document is not valid JSON".to_owned())?;
  if metadata.client_id.as_deref() != Some(id) {
    return Err("the application's metadata document names a different client_id".to_owned());
  }
  metadata
    .check(true)
    .map_err(|refusal| format!("the application's metadata document is invalid: {refusal}"))
}

/// How long a document may be kept: its `Cache-Control` max-age up to a
/// day, nothing for `no-store` or `no-cache`, an hour when it says nothing.
#[must_use]
pub fn cache_lifetime(headers: &HeaderMap) -> Duration {
  let Some(control) = headers.get(CACHE_CONTROL).and_then(|value| value.to_str().ok()) else {
    return DEFAULT_CACHE;
  };
  let mut lifetime = DEFAULT_CACHE;
  for directive in control.split(',').map(str::trim) {
    let lower = directive.to_ascii_lowercase();
    if lower == "no-store" || lower == "no-cache" {
      return Duration::ZERO;
    }
    if let Some(seconds) = lower.strip_prefix("max-age=")
      && let Ok(seconds) = seconds.trim_matches('"').parse::<u64>()
    {
      lifetime = Duration::from_secs(seconds);
    }
  }
  lifetime.min(MAX_CACHE)
}

#[cfg(test)]
mod tests {
  use reqwest::header::HeaderValue;
  use serde_json::json;

  use super::*;

  const ID: &str = "https://app.example.com/oauth/client.json";

  fn document(extra: &Value) -> Vec<u8> {
    let mut base = json!({
      "client_id": ID,
      "client_name": "Example agent",
      "redirect_uris": ["http://127.0.0.1:3000/callback", "https://app.example.com/callback"],
      "grant_types": ["authorization_code", "refresh_token"],
      "response_types": ["code"],
      "token_endpoint_auth_method": "none"
    });
    for (key, value) in extra.as_object().unwrap() {
      base[key] = value.clone();
    }
    serde_json::to_vec(&base).unwrap()
  }

  #[test]
  fn documents_must_name_themselves_and_carry_no_secret() {
    let checked = parse_document(ID, &document(&json!({}))).unwrap();
    assert_eq!(checked.name, "Example agent");
    assert_eq!(checked.auth_method, AuthMethod::None);
    assert!(
      parse_document(
        ID,
        &document(&json!({ "client_id": "https://evil.example.com/c.json" }))
      )
      .is_err()
    );
    assert!(parse_document(ID, &document(&json!({ "client_secret": "s3cret" }))).is_err());
    assert!(
      parse_document(
        ID,
        &document(&json!({ "token_endpoint_auth_method": "client_secret_post" }))
      )
      .is_err()
    );
    assert!(
      parse_document(
        ID,
        &document(&json!({ "token_endpoint_auth_method": "private_key_jwt" }))
      )
      .is_err()
    );
    assert!(parse_document(ID, &document(&json!({ "client_name": "  " }))).is_err());
    assert!(parse_document(ID, &document(&json!({ "redirect_uris": [] }))).is_err());
    assert!(parse_document(ID, &document(&json!({ "redirect_uris": ["javascript:alert(1)"] }))).is_err());
    assert!(parse_document(ID, &document(&json!({ "grant_types": ["client_credentials"] }))).is_err());
    assert!(parse_document(ID, b"not json").is_err());
  }

  #[test]
  fn registrations_default_to_a_client_secret() {
    let checked = Metadata {
      redirect_uris: Some(vec!["https://claude.example.com/callback".to_owned()]),
      ..Metadata::default()
    }
    .check(false)
    .unwrap();
    assert_eq!(checked.auth_method, AuthMethod::ClientSecretBasic);
    assert_eq!(checked.name, "claude.example.com");
    assert_eq!(checked.grant_types, vec!["authorization_code"]);
  }

  #[test]
  fn client_id_urls_follow_the_draft() {
    assert!(document_url(ID).is_ok());
    assert!(document_url("http://app.example.com/client.json").is_err());
    assert!(document_url("https://app.example.com").is_err());
    assert!(document_url("https://app.example.com/").is_err());
    assert!(document_url("https://app.example.com/client.json#x").is_err());
    assert!(document_url("https://app.example.com/client.json?v=1").is_err());
    assert!(document_url("https://user:pw@app.example.com/client.json").is_err());
    assert!(document_url("https://app.example.com/a/../client.json").is_err());
    assert!(document_url("https://app.example.com/./client.json").is_err());
  }

  #[test]
  fn redirects_are_exact_except_for_loopback_ports() {
    assert!(redirect_matches("https://a.example.com/cb", "https://a.example.com/cb"));
    assert!(!redirect_matches(
      "https://a.example.com/cb",
      "https://a.example.com/cb/"
    ));
    assert!(!redirect_matches(
      "https://a.example.com/cb",
      "https://b.example.com/cb"
    ));
    assert!(redirect_matches(
      "http://127.0.0.1:3000/cb",
      "http://127.0.0.1:51234/cb"
    ));
    assert!(redirect_matches("http://localhost/cb", "http://localhost:8080/cb"));
    assert!(!redirect_matches(
      "http://127.0.0.1:3000/cb",
      "http://127.0.0.1:3000/other"
    ));
    assert!(!redirect_matches(
      "http://127.0.0.1:3000/cb",
      "http://localhost:3000/cb"
    ));
    assert!(check_redirect_uri("cursor://anysphere.cursor-retrieval/oauth/callback").is_ok());
    assert!(check_redirect_uri("http://evil.example.com/cb").is_err());
    assert!(check_redirect_uri("data:text/html,hi").is_err());
    assert!(redirect_is_local("http://127.0.0.1:3000/cb"));
    assert!(redirect_is_local("cursor://anysphere.cursor-retrieval/cb"));
    assert!(!redirect_is_local("https://claude.example.com/cb"));
    assert_eq!(redirect_host("https://claude.example.com/cb"), "claude.example.com");
  }

  #[test]
  fn cache_headers_bound_the_copy() {
    let with = |value: &str| {
      let mut headers = HeaderMap::new();
      headers.insert(CACHE_CONTROL, HeaderValue::from_str(value).unwrap());
      cache_lifetime(&headers)
    };
    assert_eq!(cache_lifetime(&HeaderMap::new()), DEFAULT_CACHE);
    assert_eq!(with("public, max-age=600"), Duration::from_secs(600));
    assert_eq!(with("max-age=999999999"), MAX_CACHE);
    assert_eq!(with("no-store"), Duration::ZERO);
    assert_eq!(with("max-age=600, no-cache"), Duration::ZERO);
  }

  /// The fetch itself, against a local server with a client that allows it:
  /// the address check belongs to the egress client, tested with it.
  #[tokio::test]
  async fn fetches_small_documents_and_refuses_large_ones() {
    use axum::routing::get;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let id = format!("{base}/client.json");
    let body = document(&json!({ "client_id": id }));
    let app = axum::Router::new()
      .route(
        "/client.json",
        get(move || std::future::ready(([(CACHE_CONTROL, "max-age=120")], body))),
      )
      .route("/large.json", get(|| std::future::ready(vec![b' '; 6 * 1024])))
      .route(
        "/moved.json",
        get(|| std::future::ready((axum::http::StatusCode::FOUND, [("location", "/client.json")]))),
      );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = crate::egress::Egress::new(true).unwrap();
    let (checked, lifetime) = fetch(&http, &id, &Url::parse(&id).unwrap()).await.unwrap();
    assert_eq!(checked.name, "Example agent");
    assert_eq!(lifetime, Duration::from_secs(120));
    let large = format!("{base}/large.json");
    let refused = fetch(&http, &large, &Url::parse(&large).unwrap()).await.unwrap_err();
    assert!(refused.contains("larger than 5 KiB"), "{refused}");
    let moved = format!("{base}/moved.json");
    let refused = fetch(&http, &moved, &Url::parse(&moved).unwrap()).await.unwrap_err();
    assert!(refused.contains("302"), "{refused}");
  }
}
