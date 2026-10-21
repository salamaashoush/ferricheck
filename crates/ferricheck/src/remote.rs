//! The control plane as the CLI's commands reach it: a URL, an API key and
//! the organization the key belongs to.

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::Value;

#[derive(Debug, clap::Args)]
pub struct Remote {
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

impl Remote {
  /// Sends a request under `/api/v1/orgs/{org}/` and returns the answer, or
  /// fails with the API's own message.
  pub async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let url = self.url.join(&format!("api/v1/orgs/{}/{path}", self.org))?;
    let mut request = self.client.request(method, url).bearer_auth(&self.api_key);
    if let Some(body) = body {
      request = request.json(body);
    }
    let response = request.send().await.context("reaching the control plane")?;
    let status = response.status();
    let answer: Value = response.json().await.context("reading the answer")?;
    if !status.is_success() {
      bail!("{}", answer["error"]["message"].as_str().unwrap_or(status.as_str()));
    }
    Ok(answer)
  }
}
