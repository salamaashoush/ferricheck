//! The control plane as the CLI's commands reach it: a URL, a credential
//! and the organization it belongs to. The credential is, first found:
//! `--api-key`, `FERRICHECK_API_KEY`, in a CI job the token its OIDC id
//! token is exchanged for, then the login `ferricheck login` stored, which
//! also names the URL and organization when the command does not.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::credentials::{self, Login, Store};

/// `User-Agent` header sent on every control-plane request from the CLI.
pub const CLI_USER_AGENT: &str = concat!("ferricheck-cli/", env!("CARGO_PKG_VERSION"));
/// Header carrying the CLI crate version on every control-plane request.
pub const CLI_VERSION_HEADER: &str = "x-ferricheck-cli-version";

fn build_client() -> reqwest::Client {
  let mut headers = reqwest::header::HeaderMap::new();
  headers.insert(
    CLI_VERSION_HEADER,
    reqwest::header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
  );
  reqwest::Client::builder()
    .user_agent(CLI_USER_AGENT)
    .default_headers(headers)
    .build()
    .unwrap_or_default()
}

#[derive(Debug, Clone, clap::Args)]
pub struct Remote {
  /// The control plane's URL. Left out, the one last signed in to with
  /// `ferricheck login`, else `http://localhost:8080`.
  #[arg(long, env = "FERRICHECK_URL")]
  url: Option<url::Url>,
  /// An API key with the member role or above. Without one, a job on
  /// GitHub Actions, GitLab CI or Buildkite exchanges its OIDC id token for
  /// a short-lived token under one of the project's trust policies, and
  /// anywhere else the login `ferricheck login` stored is used.
  #[arg(long, env = "FERRICHECK_API_KEY", hide_env_values = true)]
  api_key: Option<String>,
  /// The organization's slug. With a stored login, the one signed in to
  /// when left out.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: Option<String>,
  /// The audience to ask the CI provider's id token for; the control
  /// plane's URL when left out. It must be the trust policy's audience.
  #[arg(long, env = "FERRICHECK_OIDC_AUDIENCE")]
  oidc_audience: Option<String>,
  /// The trust policy to exchange the id token under, when it matches more
  /// than one.
  #[arg(long, env = "FERRICHECK_TRUST_POLICY")]
  trust_policy: Option<String>,
  #[arg(skip = build_client())]
  client: reqwest::Client,
  /// Where requests go and with what, decided once.
  #[arg(skip)]
  target: Arc<std::sync::OnceLock<Result<Target, String>>>,
  /// The token an id token was exchanged for, or the stored login as last
  /// refreshed, shared by clones.
  #[arg(skip)]
  exchanged: Arc<tokio::sync::Mutex<Option<String>>>,
  #[arg(skip)]
  login: Arc<tokio::sync::Mutex<Option<Login>>>,
  /// Warnings the control plane gave, each printed once.
  #[arg(skip)]
  warned: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
}

/// Where a command's credential comes from, in the order they are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
  /// `--api-key`, or `FERRICHECK_API_KEY`.
  ApiKey,
  /// A CI job's OIDC id token, exchanged.
  Federation,
  /// What `ferricheck login` stored.
  Login,
}

impl Source {
  #[must_use]
  pub const fn describe(self) -> &'static str {
    match self {
      Self::ApiKey => "an API key",
      Self::Federation => "the CI job's id token",
      Self::Login => "the stored login",
    }
  }

  /// The first credential there is: an API key, then a CI job's id token,
  /// then a stored login.
  #[must_use]
  pub const fn first(api_key: bool, ci_job: bool, stored: bool) -> Option<Self> {
    if api_key {
      Some(Self::ApiKey)
    } else if ci_job {
      Some(Self::Federation)
    } else if stored {
      Some(Self::Login)
    } else {
      None
    }
  }
}

#[derive(Debug, Clone)]
struct Target {
  url: url::Url,
  org: String,
  source: Source,
}

const DEFAULT_URL: &str = "http://localhost:8080";
/// A stored access token is renewed this long before it expires.
const RENEW_BEFORE_SECONDS: i64 = 60;

#[derive(Debug, clap::Args)]
pub struct Idempotency {
  /// Sent as `Idempotency-Key`, so a request retried after a timeout is
  /// not carried out twice. A fresh key is made for each invocation; give
  /// one that stays the same across reruns of a CI step (such as the
  /// pipeline's run id) to make rerunning the step safe too.
  #[arg(long, env = "FERRICHECK_IDEMPOTENCY_KEY", value_name = "KEY")]
  idempotency_key: Option<String>,
}

impl Idempotency {
  #[must_use]
  pub fn key(&self) -> String {
    self.key_for(None)
  }

  /// Derives an idempotency key for an optional suffix (such as a matrix
  /// browser leg). Preserves `self.key()` when `suffix` is `None`; when
  /// `--idempotency-key` is set and `suffix` is `Some`, derives a deterministic
  /// key within the control plane's 255-byte limit; otherwise produces a fresh
  /// `UUIDv7` per call.
  #[must_use]
  pub fn key_for(&self, suffix: Option<&str>) -> String {
    match (&self.idempotency_key, suffix) {
      (Some(base), None) => base.clone(),
      (Some(base), Some(suffix)) => {
        let combined = format!("{base}:{suffix}");
        if combined.len() <= 255 {
          combined
        } else {
          ferricheck_core::suite::sha256_hex(combined.as_bytes())
        }
      },
      (None, _) => uuid::Uuid::now_v7().to_string(),
    }
  }

  #[cfg(test)]
  pub(crate) fn with_key(idempotency_key: Option<String>) -> Self {
    Self { idempotency_key }
  }
}

/// An answer from the control plane other than success.
#[derive(Debug)]
pub struct ApiFailure {
  pub status: StatusCode,
  /// The API's stable code (`not_found`, `confirmation_required`, ...).
  pub code: String,
  pub message: String,
  /// The whole error body.
  pub body: Value,
  /// How long the control plane asked to be left before trying again.
  pub retry_after: Option<Duration>,
}

impl std::fmt::Display for ApiFailure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for ApiFailure {}

/// The control plane's warnings about a request that still succeeded.
const WARNING_HEADER: &str = "ferricheck-warning";

/// Attempts at a keyed request: the key makes a retry safe.
const ATTEMPTS: u32 = 4;

/// A request's body.
#[derive(Clone, Copy)]
enum Payload<'a> {
  Json(&'a Value),
  Bytes(&'a [u8], &'static str),
}

impl Remote {
  /// Decides once where requests go and with which credential.
  fn target(&self) -> anyhow::Result<&Target> {
    self
      .target
      .get_or_init(|| self.resolve().map_err(|error| format!("{error:#}")))
      .as_ref()
      .map_err(|message| anyhow::anyhow!("{message}"))
  }

  fn resolve(&self) -> anyhow::Result<Target> {
    let ci_job = crate::oidc::detect(|name| std::env::var(name).ok()).is_some();
    // A command given its URL and a key or CI token never reads the store.
    let store = if self.url.is_some() && (self.api_key.is_some() || ci_job) {
      Store::default()
    } else {
      Store::load()?
    };
    let url = match &self.url {
      Some(url) => url.clone(),
      None => store.default.as_deref().unwrap_or(DEFAULT_URL).parse()?,
    };
    let stored = store.login(&credentials::server_key(&url), self.org.as_deref());
    let source = Source::first(self.api_key.is_some(), ci_job, stored.is_some());
    let named = || {
      self
        .org
        .clone()
        .context("name the organization with --org or FERRICHECK_ORG; an API key or CI token belongs to one")
    };
    let org = match (source, stored) {
      (Some(Source::Login), Some((org, login))) => {
        if let Ok(mut held) = self.login.try_lock() {
          *held = Some(login.clone());
        }
        org
      },
      (Some(_), _) => named()?,
      (None, _) => match &self.org {
        None if !store.orgs(&credentials::server_key(&url)).is_empty() => anyhow::bail!(
          "the login on {url} acts in {}; name one with --org or FERRICHECK_ORG, or make one the default with `ferricheck login --org <org>`",
          store.orgs(&credentials::server_key(&url)).join(", ")
        ),
        Some(org) if store.servers.contains_key(&credentials::server_key(&url)) => anyhow::bail!(
          "not signed in to {org} on {url}: run `ferricheck login --url {url}` and tick {org}, or set FERRICHECK_API_KEY"
        ),
        _ => anyhow::bail!(
          "not signed in to {url}: run `ferricheck login`, set FERRICHECK_API_KEY, or run in a CI job that has an OIDC id token"
        ),
      },
    };
    Ok(Target {
      url,
      org,
      source: source.unwrap_or(Source::Login),
    })
  }

  /// The control plane's URL, the organization and where the credential
  /// came from, as this command resolved them.
  pub fn resolved(&self) -> anyhow::Result<(url::Url, String, Source)> {
    let target = self.target()?;
    Ok((target.url.clone(), target.org.clone(), target.source))
  }

  /// The bearer token: the API key, a token exchanged for the CI job's id
  /// token, or the stored login's, renewed when it is about to expire, or
  /// at once when `fresh`.
  async fn bearer(&self, fresh: bool) -> anyhow::Result<String> {
    match self.target()?.source {
      Source::ApiKey => return Ok(self.api_key.clone().unwrap_or_default()),
      Source::Login => return self.stored(fresh).await,
      Source::Federation => {},
    }
    let mut exchanged = self.exchanged.lock().await;
    if let Some(token) = exchanged.as_ref().filter(|_| !fresh) {
      return Ok(token.clone());
    }
    let token = self.exchange().await?;
    *exchanged = Some(token.clone());
    Ok(token)
  }

  async fn exchange(&self) -> anyhow::Result<String> {
    let target = self.target()?.clone();
    let Some(source) = crate::oidc::detect(|name| std::env::var(name).ok()) else {
      anyhow::bail!("no API key: set FERRICHECK_API_KEY, or run in a CI job that has an OIDC id token");
    };
    let audience = self
      .oidc_audience
      .clone()
      .unwrap_or_else(|| credentials::server_key(&target.url));
    let id_token = crate::oidc::id_token(&source, &self.client, &audience).await?;
    let response = self
      .client
      .post(target.url.join("api/v1/auth/oidc/token")?)
      .json(&serde_json::json!({
        "organization": target.org,
        "token": id_token,
        "policy": self.trust_policy,
      }))
      .send()
      .await
      .context("reaching the control plane")?;
    let status = response.status();
    let answer: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
      // Not an ApiFailure: a refused exchange must not read as the API
      // refusing the exchanged token, which would exchange again.
      anyhow::bail!(
        "exchanging the id token from {} for a ferricheck token: {}",
        source.provider(),
        failure(status, &answer)
      );
    }
    tracing::info!(
      policy = answer["policy"].as_str().unwrap_or_default(),
      project = answer["project"].as_str().unwrap_or_default(),
      "exchanged the CI job's id token"
    );
    answer["token"]
      .as_str()
      .map(str::to_owned)
      .context("the exchange answered without a token")
  }

  /// The stored login's access token, renewed first when it expires within
  /// a minute or `fresh` asks. The store's lock is held across the renewal
  /// and the store read again under it, so of two commands renewing at once
  /// the second takes the first's tokens rather than spending the rotated
  /// refresh token, which would revoke the login.
  async fn stored(&self, fresh: bool) -> anyhow::Result<String> {
    let target = self.target()?.clone();
    let mut held = self.login.lock().await;
    let now = unix_now();
    if let Some(login) = held
      .as_ref()
      .filter(|login| !fresh && login.expires_at - now > RENEW_BEFORE_SECONDS)
    {
      return Ok(login.access_token.clone());
    }
    let dir = credentials::dir()?;
    let _locked = tokio::task::spawn_blocking({
      let dir = dir.clone();
      move || credentials::lock(&dir)
    })
    .await??;
    let mut store = Store::load_from(&dir)?;
    let server = credentials::server_key(&target.url);
    let (_, current) = store.login(&server, Some(&target.org)).with_context(|| {
      format!(
        "the login for {} on {} is gone; run `ferricheck login`",
        target.org, target.url
      )
    })?;
    let renewed_elsewhere = held
      .as_ref()
      .is_some_and(|ours| ours.access_token != current.access_token);
    if renewed_elsewhere && current.expires_at - now > RENEW_BEFORE_SECONDS {
      *held = Some(current.clone());
      return Ok(current.access_token.clone());
    }
    let current = current.clone();
    let Some(refresh) = current.refresh_token.clone() else {
      anyhow::bail!(
        "the login for {} on {} expired; run `ferricheck login` again",
        target.org,
        target.url
      );
    };
    let answer = self
      .client
      .post(target.url.join("api/v1/oauth/token")?)
      .form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh.as_str()),
        ("client_id", current.client_id.as_str()),
        ("resource", current.resource.as_str()),
      ])
      .send()
      .await
      .context("reaching the control plane")?;
    let status = answer.status();
    let body: Value = answer.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
      anyhow::bail!(
        "the login for {} on {} could not be renewed ({}); run `ferricheck login` again",
        target.org,
        target.url,
        body["error_description"].as_str().unwrap_or("refused")
      );
    }
    let renewed = Login {
      access_token: body["access_token"].as_str().context("no access token")?.to_owned(),
      refresh_token: body["refresh_token"]
        .as_str()
        .map(str::to_owned)
        .or(current.refresh_token.clone()),
      expires_at: now + body["expires_in"].as_i64().unwrap_or(3600),
      ..current
    };
    store.renew(&server, &target.org, renewed.clone());
    store.save_to(&dir)?;
    let token = renewed.access_token.clone();
    *held = Some(renewed);
    Ok(token)
  }

  /// Who the credential belongs to (`GET /api/v1/whoami`).
  pub async fn whoami(&self) -> anyhow::Result<Value> {
    let url = self.target()?.url.join("api/v1/whoami")?;
    let mut fresh = false;
    loop {
      let response = self
        .client
        .get(url.clone())
        .bearer_auth(self.bearer(fresh).await?)
        .send()
        .await
        .context("reaching the control plane")?;
      let status = response.status();
      if self.reexchange(status, &mut fresh) {
        continue;
      }
      let answer: Value = response.json().await.unwrap_or(Value::Null);
      if !status.is_success() {
        return Err(failure(status, &answer).into());
      }
      return Ok(answer);
    }
  }

  /// The control plane's URL.
  pub fn base(&self) -> anyhow::Result<url::Url> {
    Ok(self.target()?.url.clone())
  }

  /// Every item of a list under `/api/v1/orgs/{org}/`, page after page, as
  /// one array.
  pub async fn every(&self, path: &str) -> anyhow::Result<Value> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
      let joiner = if path.contains('?') { '&' } else { '?' };
      let page_path = match &cursor {
        Some(before) => format!("{path}{joiner}limit=200&before={before}"),
        None => format!("{path}{joiner}limit=200"),
      };
      let mut page = self.send(Method::GET, &page_path, None).await?;
      if let Some(Value::Array(items)) = page.get_mut("items").map(Value::take) {
        all.extend(items);
      }
      match page["nextCursor"].as_str() {
        Some(next) => cursor = Some(next.to_owned()),
        None => return Ok(Value::Array(all)),
      }
    }
  }

  /// Sends a request under `/api/v1/orgs/{org}/` and returns the answer, or
  /// fails with the API's own message.
  pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    self.attempt(method, path, body.map(Payload::Json), None).await
  }

  /// Sends raw bytes of `content_type`, retrying when the control plane
  /// could not be reached or failed on its side: what these requests store
  /// is named by its content, so sending it twice stores it once.
  pub async fn send_bytes(
    &self,
    method: Method,
    path: &str,
    body: &[u8],
    content_type: &'static str,
  ) -> anyhow::Result<Value> {
    let mut attempt = 1;
    loop {
      let outcome = self
        .attempt(method.clone(), path, Some(Payload::Bytes(body, content_type)), None)
        .await;
      if !retryable(&outcome) || attempt >= ATTEMPTS {
        return outcome;
      }
      tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
      attempt += 1;
    }
  }

  /// A `GET` whose answer is text rather than JSON, such as JSON Lines.
  pub async fn text(&self, path: &str) -> anyhow::Result<String> {
    let target = self.target()?;
    let url = target.url.join(&format!("api/v1/orgs/{}/{path}", target.org))?;
    let mut fresh = false;
    let (status, text) = loop {
      let response = self
        .client
        .get(url.clone())
        .bearer_auth(self.bearer(fresh).await?)
        .send()
        .await
        .map_err(anyhow::Error::from)
        .context("reaching the control plane")?;
      let status = response.status();
      if self.reexchange(status, &mut fresh) {
        continue;
      }
      self.warn(response.headers());
      break (status, response.text().await.context("reading the answer")?);
    };
    if !status.is_success() {
      let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
      return Err(failure(status, &answer).into());
    }
    Ok(text)
  }

  /// Sends a request that starts work under `key`, retrying when the
  /// control plane could not be reached, failed on its side, or is still
  /// running the first attempt; the key keeps a retry from repeating it.
  pub async fn send_keyed(&self, method: Method, path: &str, body: &Value, key: &str) -> anyhow::Result<Value> {
    let mut attempt = 1;
    loop {
      let outcome = self
        .attempt(method.clone(), path, Some(Payload::Json(body)), Some(key))
        .await;
      if !retryable(&outcome) || attempt >= ATTEMPTS {
        return outcome;
      }
      tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
      attempt += 1;
    }
  }

  /// Prints what the control plane warns about, such as a project named by
  /// a slug it had before, once per invocation, on stderr so `--output
  /// json` stays one document.
  fn warn(&self, headers: &reqwest::header::HeaderMap) {
    let Ok(mut warned) = self.warned.lock() else {
      return;
    };
    for value in headers.get_all(WARNING_HEADER) {
      if let Ok(text) = value.to_str()
        && warned.insert(text.to_owned())
      {
        eprintln!("Warning: {text}");
      }
    }
  }

  /// An exchanged token or a stored login the control plane no longer
  /// accepts (expired, or its policy changed) is exchanged or renewed
  /// again, once.
  fn reexchange(&self, status: StatusCode, fresh: &mut bool) -> bool {
    let renewable = self.target().is_ok_and(|target| target.source != Source::ApiKey);
    if status == StatusCode::UNAUTHORIZED && renewable && !*fresh {
      *fresh = true;
      return true;
    }
    false
  }

  async fn attempt(
    &self,
    method: Method,
    path: &str,
    body: Option<Payload<'_>>,
    key: Option<&str>,
  ) -> anyhow::Result<Value> {
    let mut fresh = false;
    loop {
      let outcome = self.attempt_once(method.clone(), path, body, key, fresh).await;
      match &outcome {
        Err(error)
          if error
            .downcast_ref::<ApiFailure>()
            .is_some_and(|api| self.reexchange(api.status, &mut fresh)) => {},
        _ => return outcome,
      }
    }
  }

  async fn attempt_once(
    &self,
    method: Method,
    path: &str,
    body: Option<Payload<'_>>,
    key: Option<&str>,
    fresh: bool,
  ) -> anyhow::Result<Value> {
    let target = self.target()?;
    let url = target.url.join(&format!("api/v1/orgs/{}/{path}", target.org))?;
    let mut request = self.client.request(method, url).bearer_auth(self.bearer(fresh).await?);
    if let Some(key) = key {
      request = request.header("idempotency-key", key);
    }
    match body {
      Some(Payload::Json(body)) => request = request.json(body),
      Some(Payload::Bytes(bytes, content_type)) => {
        request = request
          .header(reqwest::header::CONTENT_TYPE, content_type)
          .body(bytes.to_vec());
      },
      None => {},
    }
    let response = request
      .send()
      .await
      .map_err(anyhow::Error::from)
      .context("reaching the control plane")?;
    let status = response.status();
    self.warn(response.headers());
    let retry_after = response
      .headers()
      .get(reqwest::header::RETRY_AFTER)
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.trim().parse::<u64>().ok())
      .map(Duration::from_secs);
    let text = response.text().await.context("reading the answer")?;
    // A proxy in front of the control plane may answer an error in HTML.
    let answer: Value = match serde_json::from_str(&text) {
      Ok(answer) => answer,
      Err(_) if text.is_empty() || !status.is_success() => Value::Null,
      Err(error) => return Err(anyhow::Error::from(error).context("reading the answer")),
    };
    if !status.is_success() {
      return Err(
        ApiFailure {
          retry_after,
          ..failure(status, &answer)
        }
        .into(),
      );
    }
    Ok(answer)
  }
}

fn failure(status: StatusCode, answer: &Value) -> ApiFailure {
  let error = &answer["error"];
  ApiFailure {
    status,
    code: error["code"].as_str().unwrap_or("error").to_owned(),
    message: error["message"].as_str().unwrap_or(status.as_str()).to_owned(),
    body: answer.clone(),
    retry_after: None,
  }
}

/// Whether trying again may help: the control plane was not reached,
/// failed on its side, or is still running the first attempt.
fn retryable(outcome: &anyhow::Result<Value>) -> bool {
  match outcome {
    Ok(_) => false,
    Err(error) => match error.downcast_ref::<ApiFailure>() {
      Some(api) => api.status.is_server_error() || api.code == "idempotency_key_in_flight",
      None => error
        .downcast_ref::<reqwest::Error>()
        .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_request()),
    },
  }
}

/// Seconds since the Unix epoch.
#[must_use]
pub fn unix_now() -> i64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
  use super::{Idempotency, Source};

  /// `--api-key` and `FERRICHECK_API_KEY` first, then a CI job's id token,
  /// then the stored login.
  #[test]
  fn credentials_are_tried_in_order() {
    assert_eq!(Source::first(true, true, true), Some(Source::ApiKey));
    assert_eq!(Source::first(false, true, true), Some(Source::Federation));
    assert_eq!(Source::first(false, false, true), Some(Source::Login));
    assert_eq!(Source::first(true, false, false), Some(Source::ApiKey));
    assert_eq!(Source::first(false, false, false), None);
  }

  #[test]
  fn idempotency_key_for_preserves_base_and_derives_deterministic_leg_keys() {
    let fixed = Idempotency::with_key(Some("ci-build-42".to_owned()));
    assert_eq!(fixed.key(), "ci-build-42");
    assert_eq!(fixed.key_for(None), "ci-build-42");
    assert_eq!(fixed.key_for(Some("chromium")), "ci-build-42:chromium");
    assert_eq!(fixed.key_for(Some("firefox")), "ci-build-42:firefox");
    assert_ne!(fixed.key_for(Some("chromium")), fixed.key_for(Some("firefox")));

    let long = Idempotency::with_key(Some("k".repeat(250)));
    let hashed = long.key_for(Some("chromium"));
    assert_eq!(hashed.len(), 64);
    assert_eq!(hashed, long.key_for(Some("chromium")));
    assert_ne!(hashed, long.key_for(Some("firefox")));

    let auto = Idempotency::with_key(None);
    let a = auto.key_for(Some("chromium"));
    let b = auto.key_for(Some("firefox"));
    assert_ne!(a, b);
    assert!(uuid::Uuid::parse_str(&a).is_ok());
    assert!(uuid::Uuid::parse_str(&b).is_ok());
  }

  #[tokio::test]
  async fn remote_client_sends_cli_user_agent_and_version_headers() {
    use std::sync::Arc;

    use axum::http::HeaderMap;
    use tokio::sync::Mutex;

    let seen: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let capture = seen.clone();
    let app = axum::Router::new().route(
      "/probe",
      axum::routing::get(move |headers: HeaderMap| {
        let capture = capture.clone();
        async move {
          let ua = headers
            .get(reqwest::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
          let ver = headers
            .get(super::CLI_VERSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
          *capture.lock().await = Some((ua, ver));
          "ok"
        }
      }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = super::build_client();
    let resp = client.get(format!("http://{addr}/probe")).send().await.unwrap();
    assert!(resp.status().is_success());
    let (ua, ver) = seen.lock().await.clone().expect("request captured");
    assert_eq!(ua, super::CLI_USER_AGENT);
    assert_eq!(ver, env!("CARGO_PKG_VERSION"));
  }
}
