//! A suite run's verdict on GitLab CI: commit statuses
//! (`POST /api/v4/projects/{id}/statuses/{sha}`) and idempotent Merge Request
//! notes (`CI_MERGE_REQUEST_IID`), authenticated with `GITLAB_TOKEN`
//! (`PRIVATE-TOKEN`) or `CI_JOB_TOKEN` (`JOB-TOKEN`). Nothing here fails the run.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::{Value, json};

/// How many Merge Request notes a page holds, GitLab's maximum.
const PAGE: u32 = 100;
/// GitLab caps commit status descriptions cleanly at 255 characters.
const DESCRIPTION_MAX: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitLabAuth {
  PrivateToken,
  JobToken,
}

impl GitLabAuth {
  #[must_use]
  pub const fn header_name(self) -> &'static str {
    match self {
      Self::PrivateToken => "PRIVATE-TOKEN",
      Self::JobToken => "JOB-TOKEN",
    }
  }
}

pub struct GitLab {
  client: reqwest::Client,
  api_v4: String,
  project_id: String,
  token: String,
  auth: GitLabAuth,
}

impl GitLab {
  /// Builds a GitLab API client from standard GitLab CI environment variables:
  /// `GITLAB_TOKEN` (preferred) or `CI_JOB_TOKEN`, `CI_PROJECT_ID`, and
  /// `CI_API_V4_URL` (defaults to `https://gitlab.com/api/v4`).
  pub fn from_env() -> anyhow::Result<Self> {
    Self::from_lookup(|name| std::env::var(name).ok())
  }

  pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
    let get = |name: &str| {
      var(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    };
    let (token, auth) = match get("GITLAB_TOKEN") {
      Some(token) => (token, GitLabAuth::PrivateToken),
      None => match get("CI_JOB_TOKEN") {
        Some(token) => (token, GitLabAuth::JobToken),
        None => bail!("neither GITLAB_TOKEN nor CI_JOB_TOKEN is set; provide a GitLab token in CI variables"),
      },
    };
    let project_id = get("CI_PROJECT_ID").context("CI_PROJECT_ID is not set; run this inside GitLab CI")?;
    let api_v4 = get("CI_API_V4_URL").unwrap_or_else(|| "https://gitlab.com/api/v4".to_owned());
    Ok(Self {
      client: reqwest::Client::builder()
        .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
        .build()?,
      api_v4: api_v4.trim_end_matches('/').to_owned(),
      project_id: encode_project_id(&project_id),
      token,
      auth,
    })
  }

  async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let mut request = self
      .client
      .request(method, format!("{}{path}", self.api_v4))
      .header(self.auth.header_name(), &self.token);
    if let Some(body) = body {
      request = request.json(body);
    }
    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
      let message = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|body| {
          body["message"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .map(str::to_owned)
        })
        .unwrap_or(text);
      bail!("GitLab answered {status}: {message}");
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
  }

  /// Posts a commit status (`pending`, `running`, `success`, `failed`, `canceled`)
  /// on `sha` at `POST /api/v4/projects/{id}/statuses/{sha}`.
  pub async fn commit_status(
    &self,
    sha: &str,
    name: &str,
    state: &str,
    description: &str,
    target_url: &str,
  ) -> anyhow::Result<()> {
    let payload = commit_status_payload(name, state, description, target_url);
    self
      .send(Method::POST, &commit_status_path(&self.project_id, sha), Some(&payload))
      .await
      .map(|_| ())
  }

  /// Idempotently creates or updates the Merge Request note starting with `marker`.
  pub async fn upsert_mr_note(&self, merge_request_iid: i32, marker: &str, body: &str) -> anyhow::Result<()> {
    let text = format!("{marker}\n{body}");
    let mut page = 1u32;
    let existing = loop {
      let notes = self
        .send(
          Method::GET,
          &format!(
            "/projects/{}/merge_requests/{merge_request_iid}/notes?per_page={PAGE}&page={page}",
            self.project_id
          ),
          None,
        )
        .await?;
      let notes = notes.as_array().cloned().unwrap_or_default();
      if let Some(id) = find_marked_note_id(&notes, marker) {
        break Some(id);
      }
      if notes.len() < PAGE as usize {
        break None;
      }
      page += 1;
    };
    match existing {
      Some(note_id) => self
        .send(
          Method::PUT,
          &format!(
            "/projects/{}/merge_requests/{merge_request_iid}/notes/{note_id}",
            self.project_id
          ),
          Some(&json!({ "body": text })),
        )
        .await
        .map(|_| ()),
      None => self
        .send(
          Method::POST,
          &format!("/projects/{}/merge_requests/{merge_request_iid}/notes", self.project_id),
          Some(&json!({ "body": text })),
        )
        .await
        .map(|_| ()),
    }
  }
}

/// Maps a ferricheck suite run status onto a GitLab commit status state.
#[must_use]
pub fn gitlab_state(status: &str) -> &'static str {
  match status {
    "running" => "running",
    "passed" => "success",
    "cancelled" => "canceled",
    _ => "failed",
  }
}

/// RFC 3986 path-segment percent-encoding (encodes `%`, `/`, `?`, `#`, spaces, etc.).
fn percent_encode_segment(raw: &str) -> String {
  let mut out = String::with_capacity(raw.len());
  for byte in raw.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      out.push(char::from(byte));
    } else {
      let _ = write!(out, "%{byte:02X}");
    }
  }
  out
}

/// URL-encodes a GitLab project path (`group/project` -> `group%2Fproject`)
/// while leaving numeric project IDs untouched.
#[must_use]
pub fn encode_project_id(raw: &str) -> String {
  percent_encode_segment(raw.trim())
}

#[must_use]
pub fn commit_status_path(encoded_project_id: &str, sha: &str) -> String {
  format!(
    "/projects/{encoded_project_id}/statuses/{}",
    percent_encode_segment(sha.trim())
  )
}

#[must_use]
pub fn commit_status_payload(name: &str, state: &str, description: &str, target_url: &str) -> Value {
  let description: String = description.chars().take(DESCRIPTION_MAX).collect();
  json!({
    "state": state,
    "name": name,
    "description": description,
    "target_url": target_url,
  })
}

/// Finds the existing Merge Request note ID whose body starts with `marker`.
#[must_use]
pub fn find_marked_note_id(notes: &[Value], marker: &str) -> Option<i64> {
  notes
    .iter()
    .find(|note| note["body"].as_str().is_some_and(|body| body.starts_with(marker)))
    .and_then(|note| note["id"].as_i64())
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;

  use serde_json::json;

  use super::*;

  fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| map.get(name).cloned()
  }

  #[test]
  fn prefers_gitlab_token_over_job_token_and_uses_default_api_url() {
    let client = GitLab::from_lookup(env_map(&[
      ("GITLAB_TOKEN", "glpat-secret"),
      ("CI_JOB_TOKEN", "job-tok"),
      ("CI_PROJECT_ID", "42"),
    ]))
    .unwrap();
    assert_eq!(client.auth, GitLabAuth::PrivateToken);
    assert_eq!(client.auth.header_name(), "PRIVATE-TOKEN");
    assert_eq!(client.api_v4, "https://gitlab.com/api/v4");
    assert_eq!(client.project_id, "42");

    let job_only = GitLab::from_lookup(env_map(&[
      ("CI_JOB_TOKEN", "job-tok"),
      ("CI_PROJECT_ID", "acme/web"),
      ("CI_API_V4_URL", "https://gitlab.example.com/api/v4/"),
    ]))
    .unwrap();
    assert_eq!(job_only.auth, GitLabAuth::JobToken);
    assert_eq!(job_only.auth.header_name(), "JOB-TOKEN");
    assert_eq!(job_only.api_v4, "https://gitlab.example.com/api/v4");
    assert_eq!(job_only.project_id, "acme%2Fweb");

    assert!(GitLab::from_lookup(env_map(&[("CI_PROJECT_ID", "42")])).is_err());
    assert!(GitLab::from_lookup(env_map(&[("GITLAB_TOKEN", "glpat")])).is_err());
  }

  #[test]
  fn maps_statuses_and_builds_commit_status_payload() {
    assert_eq!(gitlab_state("running"), "running");
    assert_eq!(gitlab_state("passed"), "success");
    assert_eq!(gitlab_state("failed"), "failed");
    assert_eq!(gitlab_state("cancelled"), "canceled");
    assert_eq!(gitlab_state("not_judged"), "failed");

    let path = commit_status_path("42", "abc1234");
    assert_eq!(path, "/projects/42/statuses/abc1234");
    assert_eq!(
      encode_project_id("group/sub group%20?x#y"),
      "group%2Fsub%20group%2520%3Fx%23y"
    );
    assert_eq!(
      commit_status_path("42", "sha/with?query#frag"),
      "/projects/42/statuses/sha%2Fwith%3Fquery%23frag"
    );

    let long_desc = "x".repeat(400);
    let payload = commit_status_payload("ferricheck/e2e", "failed", &long_desc, "https://app.example.com/r/1");
    assert_eq!(payload["state"], "failed");
    assert_eq!(payload["name"], "ferricheck/e2e");
    assert_eq!(payload["description"].as_str().unwrap().len(), DESCRIPTION_MAX);
    assert_eq!(payload["target_url"], "https://app.example.com/r/1");
  }

  #[test]
  fn finds_existing_marked_mr_note_for_idempotent_upsert() {
    let marker = "<!-- ferricheck suite s1 -->";
    let notes = vec![
      json!({ "id": 10, "body": "LGTM!" }),
      json!({ "id": 25, "body": format!("{marker}\n**e2e** passed") }),
    ];
    assert_eq!(find_marked_note_id(&notes, marker), Some(25));
    assert_eq!(find_marked_note_id(&notes, "<!-- ferricheck suite other -->"), None);
  }
}
