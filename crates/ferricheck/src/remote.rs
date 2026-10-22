//! The control plane as the CLI's commands reach it: a URL, an API key and
//! the organization the key belongs to.

use std::time::Duration;

use anyhow::Context;
use reqwest::{Method, StatusCode};
use serde_json::Value;

#[derive(Debug, clap::Args)]
pub struct Remote {
  /// The control plane's URL.
  #[arg(long, env = "FERRICHECK_URL", default_value = "http://localhost:8080")]
  url: url::Url,
  /// An API key with the member role or above.
  #[arg(long, env = "FERRICHECK_API_KEY", hide_env_values = true)]
  api_key: String,
  /// The organization's slug.
  #[arg(long, env = "FERRICHECK_ORG")]
  org: String,
  #[arg(skip)]
  client: reqwest::Client,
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
}

impl std::fmt::Display for ApiFailure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for ApiFailure {}

/// Attempts at a keyed request: the key makes a retry safe.
const ATTEMPTS: u32 = 4;

impl Remote {
  /// Sends a request under `/api/v1/orgs/{org}/` and returns the answer, or
  /// fails with the API's own message.
  pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    self.attempt(method, path, body, None).await
  }

  /// Sends a request that starts work under `key`, retrying when the
  /// control plane could not be reached, failed on its side, or is still
  /// running the first attempt; the key keeps a retry from repeating it.
  pub async fn send_keyed(&self, method: Method, path: &str, body: &Value, key: &str) -> anyhow::Result<Value> {
    let mut attempt = 1;
    loop {
      let outcome = self.attempt(method.clone(), path, Some(body), Some(key)).await;
      let retry = match &outcome {
        Ok(_) => false,
        Err(error) => match error.downcast_ref::<ApiFailure>() {
          Some(api) => api.status.is_server_error() || api.code == "idempotency_key_in_flight",
          None => error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_request()),
        },
      };
      if !retry || attempt >= ATTEMPTS {
        return outcome;
      }
      tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
      attempt += 1;
    }
  }

  async fn attempt(
    &self,
    method: Method,
    path: &str,
    body: Option<&Value>,
    key: Option<&str>,
  ) -> anyhow::Result<Value> {
    let url = self.url.join(&format!("api/v1/orgs/{}/{path}", self.org))?;
    let mut request = self.client.request(method, url).bearer_auth(&self.api_key);
    if let Some(key) = key {
      request = request.header("idempotency-key", key);
    }
    if let Some(body) = body {
      request = request.json(body);
    }
    let response = request
      .send()
      .await
      .map_err(anyhow::Error::from)
      .context("reaching the control plane")?;
    let status = response.status();
    let text = response.text().await.context("reading the answer")?;
    // A proxy in front of the control plane may answer an error in HTML.
    let answer: Value = match serde_json::from_str(&text) {
      Ok(answer) => answer,
      Err(_) if text.is_empty() || !status.is_success() => Value::Null,
      Err(error) => return Err(anyhow::Error::from(error).context("reading the answer")),
    };
    if !status.is_success() {
      let error = &answer["error"];
      return Err(
        ApiFailure {
          status,
          code: error["code"].as_str().unwrap_or("error").to_owned(),
          message: error["message"].as_str().unwrap_or(status.as_str()).to_owned(),
          body: answer.clone(),
        }
        .into(),
      );
    }
    Ok(answer)
  }
}
