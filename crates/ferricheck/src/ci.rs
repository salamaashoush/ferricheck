//! Where a suite run comes from: the CI build running `ferricheck run`,
//! read from the variables GitHub Actions, GitLab CI and Buildkite set, or
//! the local checkout when there is no CI.
//!
//! The build id names one CI job's step, so a retried step finds the run it
//! started; the attempt tells a re-attempt of the whole build apart, which
//! reruns only what failed in the attempt before.

use serde_json::{Value, json};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
  pub provider: Option<String>,
  pub repository: Option<String>,
  pub branch: Option<String>,
  /// On a pull request, its head commit: the one its author pushed, not the
  /// merge commit CI checked out.
  pub commit: Option<String>,
  /// The commit's subject, or a pull request's title.
  pub message: Option<String>,
  pub pull_request: Option<i32>,
  /// `push`, `pull_request`, `schedule`, `manual` or `local`.
  pub trigger: Option<String>,
  pub default_branch: Option<String>,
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
      "message": self.message,
      "pullRequest": self.pull_request,
      "trigger": self.trigger,
      "defaultBranch": self.default_branch,
      "buildId": self.build_id,
      "attempt": self.attempt,
      "url": self.url,
    })
  }
}

/// The CI build the environment describes, if any, reading GitHub's event
/// file from disk.
pub fn detect(var: impl Fn(&str) -> Option<String>) -> Option<Identity> {
  detect_with(var, |path| std::fs::read_to_string(path).ok())
}

/// A commit message's first line.
fn subject(message: &str) -> Option<String> {
  message
    .lines()
    .next()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(str::to_owned)
}

/// The CI build `var` describes, with `read` for the files it names.
pub fn detect_with(var: impl Fn(&str) -> Option<String>, read: impl Fn(&str) -> Option<String>) -> Option<Identity> {
  let get = |name: &str| {
    var(name)
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };
  let attempt = |name: &str| get(name).and_then(|value| value.parse::<i32>().ok());
  if get("GITHUB_ACTIONS").as_deref() == Some("true") {
    return Some(github(&get, &read));
  }
  if get("GITLAB_CI").as_deref() == Some("true") {
    let merge_request = get("CI_MERGE_REQUEST_IID").and_then(|iid| iid.parse().ok());
    let trigger = match get("CI_PIPELINE_SOURCE").as_deref() {
      Some("merge_request_event") => "pull_request",
      Some("schedule") => "schedule",
      Some("web" | "api" | "trigger" | "chat") => "manual",
      _ if merge_request.is_some() => "pull_request",
      _ => "push",
    };
    return Some(Identity {
      provider: Some("gitlab".to_owned()),
      repository: get("CI_PROJECT_PATH"),
      branch: get("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME").or_else(|| get("CI_COMMIT_REF_NAME")),
      commit: get("CI_COMMIT_SHA"),
      message: get("CI_COMMIT_TITLE"),
      pull_request: merge_request,
      trigger: Some(trigger.to_owned()),
      default_branch: get("CI_DEFAULT_BRANCH"),
      // A retried GitLab job is a new job with its own id.
      build_id: get("CI_JOB_ID"),
      attempt: Some(1),
      url: get("CI_JOB_URL"),
    });
  }
  if get("BUILDKITE").as_deref() == Some("true") {
    let job = get("BUILDKITE_JOB_ID");
    let pull_request = get("BUILDKITE_PULL_REQUEST").and_then(|number| number.parse().ok());
    let trigger = match get("BUILDKITE_SOURCE").as_deref() {
      Some("schedule") => "schedule",
      Some("ui" | "api" | "trigger_job") => "manual",
      _ if pull_request.is_some() => "pull_request",
      _ => "push",
    };
    return Some(Identity {
      provider: Some("buildkite".to_owned()),
      repository: get("BUILDKITE_REPO").map(|repo| repository_name(&repo)),
      branch: get("BUILDKITE_BRANCH"),
      commit: get("BUILDKITE_COMMIT"),
      message: get("BUILDKITE_MESSAGE").as_deref().and_then(subject),
      pull_request,
      trigger: Some(trigger.to_owned()),
      default_branch: get("BUILDKITE_PIPELINE_DEFAULT_BRANCH"),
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

/// GitHub Actions, with the commit subject, pull request and default branch
/// from the event that started the workflow.
fn github(get: &impl Fn(&str) -> Option<String>, read: &impl Fn(&str) -> Option<String>) -> Identity {
  let event: Value = get("GITHUB_EVENT_PATH")
    .and_then(|path| read(&path))
    .and_then(|text| serde_json::from_str(&text).ok())
    .unwrap_or(Value::Null);
  let repository = get("GITHUB_REPOSITORY");
  let run = get("GITHUB_RUN_ID");
  let url = match (get("GITHUB_SERVER_URL"), &repository, &run) {
    (Some(server), Some(repository), Some(run)) => Some(format!("{server}/{repository}/actions/runs/{run}")),
    _ => None,
  };
  let pull_request = &event["pull_request"];
  let trigger = match get("GITHUB_EVENT_NAME").as_deref() {
    Some("pull_request" | "pull_request_target") => "pull_request",
    Some("schedule") => "schedule",
    Some("workflow_dispatch" | "repository_dispatch") => "manual",
    _ => "push",
  };
  let text = |value: &Value| value.as_str().and_then(subject);
  Identity {
    provider: Some("github".to_owned()),
    repository,
    // A pull request's own branch, not the merge ref it runs on.
    branch: get("GITHUB_HEAD_REF").or_else(|| get("GITHUB_REF_NAME")),
    commit: pull_request["head"]["sha"]
      .as_str()
      .map(str::to_owned)
      .or_else(|| get("GITHUB_SHA")),
    message: text(&event["head_commit"]["message"]).or_else(|| text(&pull_request["title"])),
    pull_request: pull_request["number"].as_i64().and_then(|n| i32::try_from(n).ok()),
    trigger: Some(trigger.to_owned()),
    default_branch: event["repository"]["default_branch"].as_str().map(str::to_owned),
    build_id: run.map(|run| match get("GITHUB_JOB") {
      Some(job) => format!("{run}/{job}"),
      None => run,
    }),
    attempt: get("GITHUB_RUN_ATTEMPT").and_then(|value| value.parse::<i32>().ok()),
    url,
  }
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
    message: git(&["log", "-1", "--format=%s"]),
    pull_request: None,
    trigger: Some("local".to_owned()),
    default_branch: git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
      .map(|head| head.strip_prefix("origin/").map_or_else(|| head.clone(), str::to_owned)),
    build_id: None,
    attempt: None,
    url: None,
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;

  use super::{detect, detect_with, repository_name};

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
  fn a_pull_request_reports_its_head_commit_title_and_default_branch() {
    let event = r#"{ "pull_request": { "number": 812, "title": "Fix coupon rounding\n\nlonger",
                                      "head": { "sha": "4f2c1aa" } },
                     "repository": { "default_branch": "main" } }"#;
    let identity = detect_with(
      env(&[
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_EVENT_NAME", "pull_request"),
        ("GITHUB_EVENT_PATH", "/event.json"),
        ("GITHUB_SHA", "merge-commit"),
        ("GITHUB_HEAD_REF", "fix/coupon"),
      ]),
      |path| (path == "/event.json").then(|| event.to_owned()),
    )
    .unwrap();
    assert_eq!(identity.commit.as_deref(), Some("4f2c1aa"), "not the merge commit");
    assert_eq!(identity.message.as_deref(), Some("Fix coupon rounding"));
    assert_eq!(identity.pull_request, Some(812));
    assert_eq!(identity.trigger.as_deref(), Some("pull_request"));
    assert_eq!(identity.default_branch.as_deref(), Some("main"));
    let push = detect_with(
      env(&[
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_EVENT_NAME", "push"),
        ("GITHUB_EVENT_PATH", "/e"),
      ]),
      |_| Some(r#"{ "head_commit": { "message": "Bump ferridriver" } }"#.to_owned()),
    )
    .unwrap();
    assert_eq!(push.message.as_deref(), Some("Bump ferridriver"));
    assert_eq!(push.trigger.as_deref(), Some("push"));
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
