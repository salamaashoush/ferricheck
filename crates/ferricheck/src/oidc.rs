//! A CI job's OIDC id token, for a command given no API key: GitHub
//! Actions hands one out over HTTP, Buildkite through its agent, and
//! GitLab CI puts one in a variable the job declares. The control plane
//! exchanges it for a short-lived token under one of the project's trust
//! policies.

use anyhow::{Context, bail};
use serde::Deserialize;

/// The variable a GitLab job declares under `id_tokens`, or any CI sets
/// with an id token it obtained itself.
pub const ID_TOKEN_VAR: &str = "FERRICHECK_ID_TOKEN";

/// Where the job's id token comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
  /// Already in [`ID_TOKEN_VAR`].
  Given(String),
  /// GitHub Actions, with `permissions: id-token: write`.
  GitHub {
    url: String,
    token: String,
  },
  Buildkite,
  /// GitLab CI without the variable declared, which only an error explains.
  GitLabUndeclared,
}

impl Source {
  #[must_use]
  pub const fn provider(&self) -> &'static str {
    match self {
      Self::Given(_) => "the environment",
      Self::GitHub { .. } => "GitHub Actions",
      Self::Buildkite => "Buildkite",
      Self::GitLabUndeclared => "GitLab CI",
    }
  }
}

/// The id token source `var` describes, if the job runs in a CI that has
/// one.
pub fn detect(var: impl Fn(&str) -> Option<String>) -> Option<Source> {
  let get = |name: &str| {
    var(name)
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };
  if let Some(token) = get(ID_TOKEN_VAR) {
    return Some(Source::Given(token));
  }
  if let (Some(url), Some(token)) = (
    get("ACTIONS_ID_TOKEN_REQUEST_URL"),
    get("ACTIONS_ID_TOKEN_REQUEST_TOKEN"),
  ) {
    return Some(Source::GitHub { url, token });
  }
  if get("BUILDKITE").as_deref() == Some("true") && get("BUILDKITE_JOB_ID").is_some() {
    return Some(Source::Buildkite);
  }
  if get("GITLAB_CI").as_deref() == Some("true") {
    return Some(Source::GitLabUndeclared);
  }
  None
}

/// GitHub's request URL already carries a query; the audience is one more
/// parameter on it.
pub fn github_url(base: &str, audience: &str) -> anyhow::Result<url::Url> {
  let mut url = url::Url::parse(base).context("ACTIONS_ID_TOKEN_REQUEST_URL is not a URL")?;
  url.query_pairs_mut().append_pair("audience", audience);
  Ok(url)
}

#[derive(Deserialize)]
struct GitHubToken {
  value: String,
}

/// The id token, requested for `audience` where the provider takes one.
pub async fn id_token(source: &Source, client: &reqwest::Client, audience: &str) -> anyhow::Result<String> {
  match source {
    Source::Given(token) => Ok(token.clone()),
    Source::GitHub { url, token } => {
      let response = client
        .get(github_url(url, audience)?)
        .bearer_auth(token)
        .send()
        .await
        .context("requesting the GitHub Actions id token")?;
      if !response.status().is_success() {
        bail!(
          "GitHub Actions refused an id token ({}); give the job `permissions: id-token: write`",
          response.status()
        );
      }
      Ok(
        response
          .json::<GitHubToken>()
          .await
          .context("reading the GitHub Actions id token")?
          .value,
      )
    },
    Source::Buildkite => {
      let output = tokio::process::Command::new("buildkite-agent")
        .args(["oidc", "request-token", "--audience", audience])
        .output()
        .await
        .context("running buildkite-agent oidc request-token")?;
      if !output.status.success() {
        bail!(
          "buildkite-agent could not issue an id token for audience {audience}: {}",
          String::from_utf8_lossy(&output.stderr).trim()
        );
      }
      Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    },
    Source::GitLabUndeclared => bail!(
      "no API key and no id token: declare one in the job with `id_tokens: {ID_TOKEN_VAR}: aud: {audience}`, \
       or set FERRICHECK_API_KEY"
    ),
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;

  use super::*;

  fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| map.get(name).cloned()
  }

  #[test]
  fn each_provider_is_detected() {
    assert_eq!(
      detect(env(&[
        ("GITHUB_ACTIONS", "true"),
        (
          "ACTIONS_ID_TOKEN_REQUEST_URL",
          "https://token.example.com/x?api-version=2.0"
        ),
        ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "request-token"),
      ])),
      Some(Source::GitHub {
        url: "https://token.example.com/x?api-version=2.0".to_owned(),
        token: "request-token".to_owned(),
      })
    );
    assert_eq!(
      detect(env(&[("GITLAB_CI", "true"), (ID_TOKEN_VAR, "eyJ.a.b")])),
      Some(Source::Given("eyJ.a.b".to_owned()))
    );
    assert_eq!(detect(env(&[("GITLAB_CI", "true")])), Some(Source::GitLabUndeclared));
    assert_eq!(
      detect(env(&[("BUILDKITE", "true"), ("BUILDKITE_JOB_ID", "0190-job")])),
      Some(Source::Buildkite)
    );
    assert_eq!(detect(env(&[("BUILDKITE", "true")])), None);
    assert_eq!(
      detect(env(&[
        ("GITHUB_ACTIONS", "true"),
        ("ACTIONS_ID_TOKEN_REQUEST_URL", "https://token.example.com/x")
      ])),
      None,
      "a job without id-token permission has no request token"
    );
    assert_eq!(detect(env(&[])), None);
  }

  #[test]
  fn the_audience_joins_githubs_query() {
    let url = github_url(
      "https://token.example.com/x?api-version=2.0",
      "https://ferricheck.example.com",
    )
    .unwrap();
    assert_eq!(
      url.as_str(),
      "https://token.example.com/x?api-version=2.0&audience=https%3A%2F%2Fferricheck.example.com"
    );
  }

  #[tokio::test]
  async fn gitlab_without_the_variable_says_what_to_declare() {
    let error = id_token(
      &Source::GitLabUndeclared,
      &reqwest::Client::new(),
      "https://ferricheck.example.com",
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("id_tokens: FERRICHECK_ID_TOKEN"), "{error}");
  }
}
