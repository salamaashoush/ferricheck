//! The control plane as the CLI's commands reach it: a URL, a credential
//! and the organization it belongs to. The credential is an API key, or in
//! a CI job given none, the token the job's OIDC id token is exchanged for.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use reqwest::{Method, StatusCode};
use serde_json::Value;

#[derive(Debug, Clone, clap::Args)]
pub struct Remote {
  /// The control plane's URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  url: url::Url,
  /// An API key with the member role or above. Without one, a job on
  /// GitHub Actions, GitLab CI or Buildkite exchanges its OIDC id token for
  /// a short-lived token under one of the project's trust policies.
  #[arg(long, env = "FERRICHECK_API_KEY", hide_env_values = true)]
  api_key: Option<String>,
  /// The organization's slug.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: String,
  /// The audience to ask the CI provider's id token for; the control
  /// plane's URL when left out. It must be the trust policy's audience.
  #[arg(long, env = "FERRICHECK_OIDC_AUDIENCE")]
  oidc_audience: Option<String>,
  /// The trust policy to exchange the id token under, when it matches more
  /// than one.
  #[arg(long, env = "FERRICHECK_TRUST_POLICY")]
  trust_policy: Option<String>,
  #[arg(skip)]
  client: reqwest::Client,
  /// The token an id token was exchanged for, shared by clones.
  #[arg(skip)]
  exchanged: Arc<tokio::sync::Mutex<Option<String>>>,
  /// Warnings the control plane gave, each printed once.
  #[arg(skip)]
  warned: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
}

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
    self
      .idempotency_key
      .clone()
      .unwrap_or_else(|| uuid::Uuid::now_v7().to_string())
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
  /// The bearer token: the API key, or a token exchanged for the CI job's
  /// id token, exchanged once and again only when `fresh`.
  async fn bearer(&self, fresh: bool) -> anyhow::Result<String> {
    if let Some(key) = &self.api_key {
      return Ok(key.clone());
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
    let Some(source) = crate::oidc::detect(|name| std::env::var(name).ok()) else {
      anyhow::bail!("no API key: set FERRICHECK_API_KEY, or run in a CI job that has an OIDC id token");
    };
    let audience = self
      .oidc_audience
      .clone()
      .unwrap_or_else(|| self.url.as_str().trim_end_matches('/').to_owned());
    let id_token = crate::oidc::id_token(&source, &self.client, &audience).await?;
    let response = self
      .client
      .post(self.url.join("api/v1/auth/oidc/token")?)
      .json(&serde_json::json!({
        "organization": self.org,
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

  /// The control plane's URL.
  #[must_use]
  pub const fn base(&self) -> &url::Url {
    &self.url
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
    let url = self.url.join(&format!("api/v1/orgs/{}/{path}", self.org))?;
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

  /// An exchanged token the control plane no longer accepts (expired, or
  /// its policy changed) is exchanged again, once.
  fn reexchange(&self, status: StatusCode, fresh: &mut bool) -> bool {
    if status == StatusCode::UNAUTHORIZED && self.api_key.is_none() && !*fresh {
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
    let url = self.url.join(&format!("api/v1/orgs/{}/{path}", self.org))?;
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
