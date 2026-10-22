//! Where a suite run comes from: the CI build running `ferricheck run`,
//! read from the variables GitHub Actions, GitLab CI and Buildkite set, or
//! the local checkout when there is no CI.
//!
//! The build id names one CI job's step, so a retried step finds the run it
//! started; the attempt tells a re-run of the whole build apart.

use serde_json::{Value, json};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
  pub provider: Option<String>,
  pub repository: Option<String>,
  pub branch: Option<String>,
  pub commit: Option<String>,
  pub build_id: Option<String>,
  pub attempt: Option<i32>,
  pub url: Option<String>,
}

impl Identity {
  #[must_use]
  pub fn to_json(&self) -> Value {
    json!({
      "provider": self.provider,
      "repository": self.repository,
      "branch": self.branch,
      "commit": self.commit,
      "buildId": self.build_id,
      "attempt": self.attempt,
      "url": self.url,
    })
  }
}

/// The CI build `var` describes, if any.
pub fn detect(var: impl Fn(&str) -> Option<String>) -> Option<Identity> {
  let get = |name: &str| {
    var(name)
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };
  let attempt = |name: &str| get(name).and_then(|value| value.parse::<i32>().ok());
  if get("GITHUB_ACTIONS").as_deref() == Some("true") {
    let repository = get("GITHUB_REPOSITORY");
    let run = get("GITHUB_RUN_ID");
    let url = match (get("GITHUB_SERVER_URL"), &repository, &run) {
      (Some(server), Some(repository), Some(run)) => Some(format!("{server}/{repository}/actions/runs/{run}")),
      _ => None,
    };
    return Some(Identity {
      provider: Some("github".to_owned()),
      repository,
      // A pull request's own branch, not the merge ref it runs on.
      branch: get("GITHUB_HEAD_REF").or_else(|| get("GITHUB_REF_NAME")),
      commit: get("GITHUB_SHA"),
      build_id: run.map(|run| match get("GITHUB_JOB") {
        Some(job) => format!("{run}/{job}"),
        None => run,
      }),
      attempt: attempt("GITHUB_RUN_ATTEMPT"),
      url,
    });
  }
  if get("GITLAB_CI").as_deref() == Some("true") {
    return Some(Identity {
      provider: Some("gitlab".to_owned()),
      repository: get("CI_PROJECT_PATH"),
      branch: get("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME").or_else(|| get("CI_COMMIT_REF_NAME")),
      commit: get("CI_COMMIT_SHA"),
      // A retried GitLab job is a new job with its own id.
      build_id: get("CI_JOB_ID"),
      attempt: Some(1),
      url: get("CI_JOB_URL"),
    });
  }
  if get("BUILDKITE").as_deref() == Some("true") {
    let job = get("BUILDKITE_JOB_ID");
    return Some(Identity {
      provider: Some("buildkite".to_owned()),
      repository: get("BUILDKITE_REPO").map(|repo| repository_name(&repo)),
      branch: get("BUILDKITE_BRANCH"),
      commit: get("BUILDKITE_COMMIT"),
      url: get("BUILDKITE_BUILD_URL").map(|url| match &job {
        Some(job) => format!("{url}#{job}"),
        None => url,
      }),
      build_id: job,
      attempt: attempt("BUILDKITE_RETRY_COUNT").map(|retries| retries + 1),
    });
  }
  None
}

/// `org/repo` from a remote URL in any of the usual forms; anything else
/// as given.
#[must_use]
pub fn repository_name(remote: &str) -> String {
  let trimmed = remote.trim().trim_end_matches('/').trim_end_matches(".git");
  let path = if let Some((_, rest)) = trimmed.split_once("://") {
    rest.split_once('/').map_or(rest, |(_, path)| path)
  } else if let Some((host, path)) = trimmed.split_once(':')
    && host.contains('@')
  {
    path
  } else {
    trimmed
  };
  path.trim_start_matches('/').to_owned()
}

/// The local checkout's repository, branch and commit, for a run started
/// outside CI. Anything git cannot say is left out.
#[must_use]
pub fn local(dir: &std::path::Path) -> Identity {
  let git = |args: &[&str]| {
    std::process::Command::new("git")
      .arg("-C")
      .arg(dir)
      .args(args)
      .output()
      .ok()
      .filter(|output| output.status.success())
      .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
      .filter(|text| !text.is_empty())
  };
  Identity {
    provider: None,
    repository: git(&["remote", "get-url", "origin"]).map(|remote| repository_name(&remote)),
    branch: git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|branch| branch != "HEAD"),
    commit: git(&["rev-parse", "HEAD"]),
    build_id: None,
    attempt: None,
    url: None,
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;

  use super::{detect, repository_name};

  fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| map.get(name).cloned()
  }

  #[test]
  fn github_actions_names_the_job_and_its_attempt() {
    let identity = detect(env(&[
      ("GITHUB_ACTIONS", "true"),
      ("GITHUB_REPOSITORY", "acme/web"),
      ("GITHUB_REF_NAME", "42/merge"),
      ("GITHUB_HEAD_REF", "feature/login"),
      ("GITHUB_SHA", "abc123"),
      ("GITHUB_RUN_ID", "9001"),
      ("GITHUB_JOB", "e2e"),
      ("GITHUB_RUN_ATTEMPT", "2"),
      ("GITHUB_SERVER_URL", "https://github.com"),
    ]))
    .unwrap();
    assert_eq!(identity.provider.as_deref(), Some("github"));
    assert_eq!(identity.branch.as_deref(), Some("feature/login"));
    assert_eq!(identity.build_id.as_deref(), Some("9001/e2e"));
    assert_eq!(identity.attempt, Some(2));
    assert_eq!(
      identity.url.as_deref(),
      Some("https://github.com/acme/web/actions/runs/9001")
    );
  }

  #[test]
  fn gitlab_and_buildkite_are_recognised() {
    let gitlab = detect(env(&[
      ("GITLAB_CI", "true"),
      ("CI_PROJECT_PATH", "acme/web"),
      ("CI_COMMIT_REF_NAME", "main"),
      ("CI_JOB_ID", "77"),
    ]))
    .unwrap();
    assert_eq!(gitlab.build_id.as_deref(), Some("77"));
    assert_eq!(gitlab.branch.as_deref(), Some("main"));
    let buildkite = detect(env(&[
      ("BUILDKITE", "true"),
      ("BUILDKITE_REPO", "git@github.com:acme/web.git"),
      ("BUILDKITE_JOB_ID", "0190-job"),
      ("BUILDKITE_RETRY_COUNT", "1"),
      ("BUILDKITE_BUILD_URL", "https://buildkite.com/acme/web/builds/5"),
    ]))
    .unwrap();
    assert_eq!(buildkite.repository.as_deref(), Some("acme/web"));
    assert_eq!(buildkite.attempt, Some(2));
    assert_eq!(
      buildkite.url.as_deref(),
      Some("https://buildkite.com/acme/web/builds/5#0190-job")
    );
    assert!(detect(env(&[])).is_none());
  }

  #[test]
  fn remotes_read_as_org_and_repo() {
    assert_eq!(repository_name("https://github.com/acme/web.git"), "acme/web");
    assert_eq!(
      repository_name("git@gitlab.example.com:acme/tools/web.git"),
      "acme/tools/web"
    );
    assert_eq!(repository_name("ssh://git@example.com/acme/web"), "acme/web");
    assert_eq!(repository_name("acme/web"), "acme/web");
  }
}
