//! A suite run's verdict on GitHub, posted with the CI job's own
//! `GITHUB_TOKEN`: a commit status on the commit it tested and one comment
//! per pull request and suite, edited on each run. The server holds no
//! repository credential.
//!
//! A job's token allows 1,000 requests an hour per repository. A run makes
//! two to four, sequentially, and reads `x-ratelimit-remaining` from every
//! answer: at zero it stops, says when the window resets, and posts
//! nothing more. Nothing here fails the run.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};

/// How many comments a page holds, GitHub's most.
const PAGE: u32 = 100;
/// GitHub caps a status description at 140 characters.
const DESCRIPTION: usize = 140;
/// GitHub Checks API allows at most 50 annotations per request.
pub const MAX_ANNOTATIONS_PER_REQUEST: usize = 50;
/// Safe cap on each annotation message body (GitHub limit is 64 KiB).
const MAX_ANNOTATION_MESSAGE: usize = 4_000;
/// Safe byte cap on a Check Run `output.summary` (GitHub limit is 65,535 chars).
pub const MAX_CHECK_RUN_SUMMARY_BYTES: usize = 60_000;

/// RFC 3986 path-segment percent-encoding (encodes `%`, `/`, `?`, `#`, spaces, etc.).
pub(crate) fn percent_encode_segment(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for byte in input.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      out.push(char::from(byte));
    } else {
      let _ = write!(out, "%{byte:02X}");
    }
  }
  out
}

/// Truncates a Check Run summary on a valid UTF-8 boundary so its byte length
/// stays at or below `max_bytes`.
#[must_use]
pub fn truncate_summary(summary: &str, max_bytes: usize) -> String {
  const SUFFIX: &str = "\n\n… (summary truncated)";
  if summary.len() <= max_bytes {
    return summary.to_owned();
  }
  if max_bytes <= SUFFIX.len() {
    let mut end = max_bytes;
    while end > 0 && !summary.is_char_boundary(end) {
      end -= 1;
    }
    return summary[..end].to_owned();
  }
  let mut end = max_bytes - SUFFIX.len();
  while end > 0 && !summary.is_char_boundary(end) {
    end -= 1;
  }
  format!("{}{SUFFIX}", &summary[..end])
}

/// One inline Check Run annotation pinned to a failed test's `file:line`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckAnnotation {
  pub path: String,
  pub start_line: u64,
  pub end_line: u64,
  pub annotation_level: &'static str,
  pub title: String,
  pub message: String,
}

pub struct GitHub {
  client: reqwest::Client,
  api: String,
  token: String,
  repository: String,
}

impl GitHub {
  /// From `GITHUB_TOKEN`, `GITHUB_REPOSITORY` and `GITHUB_API_URL` (GitHub
  /// Enterprise sets the last).
  pub fn from_env() -> anyhow::Result<Self> {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
    let token = var("GITHUB_TOKEN")
      .context("GITHUB_TOKEN is not set; pass the job's token, as in `env: GITHUB_TOKEN: ${{ github.token }}`")?;
    let repository = var("GITHUB_REPOSITORY").context("GITHUB_REPOSITORY is not set; run this on GitHub Actions")?;
    let api = var("GITHUB_API_URL").unwrap_or_else(|| "https://api.github.com".to_owned());
    Ok(Self {
      client: reqwest::Client::builder()
        .user_agent(concat!("ferricheck/", env!("CARGO_PKG_VERSION")))
        .build()?,
      api: api.trim_end_matches('/').to_owned(),
      token,
      repository,
    })
  }

  async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let mut request = self
      .client
      .request(method, format!("{}{path}", self.api))
      .bearer_auth(&self.token)
      .header("accept", "application/vnd.github+json")
      .header("x-github-api-version", "2022-11-28");
    if let Some(body) = body {
      request = request.json(body);
    }
    let response = request.send().await?;
    let status = response.status();
    let header = |name: &str| {
      response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
    };
    let remaining = header("x-ratelimit-remaining").and_then(|value| value.parse::<u64>().ok());
    let reset = header("x-ratelimit-reset").and_then(|value| value.parse::<i64>().ok());
    let retry_after = header("retry-after");
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS)
      && (remaining == Some(0) || retry_after.is_some())
    {
      let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
      let until = match reset {
        Some(reset) => format!("in {} minutes", ((reset - now).max(0) + 59) / 60),
        None => format!("after {}", retry_after.as_deref().unwrap_or("a while")),
      };
      bail!("GitHub's rate limit for this token is spent; it resets {until}");
    }
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
      let message = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|body| body["message"].as_str().map(str::to_owned))
        .unwrap_or(text);
      bail!("GitHub answered {status}: {message}");
    }
    if remaining == Some(0) {
      bail!("GitHub's rate limit for this token is spent");
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
  }

  /// Sets the commit status `context` on `sha`: `pending`, `success`,
  /// `failure` or `error`.
  pub async fn status(
    &self,
    sha: &str,
    context: &str,
    state: &str,
    description: &str,
    url: &str,
  ) -> anyhow::Result<()> {
    let description: String = description.chars().take(DESCRIPTION).collect();
    let encoded_sha = percent_encode_segment(sha.trim());
    self
      .send(
        Method::POST,
        &format!("/repos/{}/statuses/{encoded_sha}", self.repository),
        Some(&json!({ "state": state, "context": context, "description": description, "target_url": url })),
      )
      .await
      .map(|_| ())
  }

  /// Writes `body` as the pull request's comment carrying `marker`, editing
  /// the one an earlier run wrote rather than adding another.
  pub async fn comment(&self, pull_request: i32, marker: &str, body: &str) -> anyhow::Result<()> {
    let text = format!("{marker}\n{body}");
    let mut page = 1;
    let existing = loop {
      let comments = self
        .send(
          Method::GET,
          &format!(
            "/repos/{}/issues/{pull_request}/comments?per_page={PAGE}&page={page}",
            self.repository
          ),
          None,
        )
        .await?;
      let comments = comments.as_array().cloned().unwrap_or_default();
      if let Some(found) = comments
        .iter()
        .find(|comment| comment["body"].as_str().is_some_and(|body| body.starts_with(marker)))
      {
        break found["id"].as_i64();
      }
      if comments.len() < PAGE as usize {
        break None;
      }
      page += 1;
    };
    match existing {
      Some(id) => self
        .send(
          Method::PATCH,
          &format!("/repos/{}/issues/comments/{id}", self.repository),
          Some(&json!({ "body": text })),
        )
        .await
        .map(|_| ()),
      None => self
        .send(
          Method::POST,
          &format!("/repos/{}/issues/{pull_request}/comments", self.repository),
          Some(&json!({ "body": text })),
        )
        .await
        .map(|_| ()),
    }
  }

  /// Creates a GitHub Check Run (`POST /repos/{repo}/check-runs`) with inline
  /// failure annotations pinned to each failed test's `file:line` and visual
  /// diff summary counts, chunking extra annotations via `PATCH` to respect
  /// GitHub's 50-annotation-per-request limit. Returns the created Check Run ID
  /// so completion can `PATCH` the same check run instead of creating a second one.
  pub async fn create_check_run(
    &self,
    sha: &str,
    name: &str,
    run: &Value,
    tests: &[Value],
  ) -> anyhow::Result<Option<u64>> {
    let annotations = failure_annotations(tests);
    let mut chunks = annotations.chunks(MAX_ANNOTATIONS_PER_REQUEST);
    let first = chunks.next().unwrap_or(&[]);
    let payload = check_run_payload(sha, name, run, tests, first);
    let created = self
      .send(
        Method::POST,
        &format!("/repos/{}/check-runs", self.repository),
        Some(&payload),
      )
      .await?;
    let check_run_id = created["id"].as_u64();
    if let Some(check_run_id) = check_run_id {
      let (title, summary) = check_run_summary(run, tests);
      for chunk in chunks {
        let patch = check_run_annotation_patch(&title, &summary, chunk);
        self
          .send(
            Method::PATCH,
            &format!("/repos/{}/check-runs/{check_run_id}", self.repository),
            Some(&patch),
          )
          .await?;
      }
    }
    Ok(check_run_id)
  }

  /// Updates an existing GitHub Check Run (`PATCH /repos/{repo}/check-runs/{id}`)
  /// with its final status, conclusion, summary, and inline failure annotations.
  pub async fn update_check_run(&self, check_run_id: u64, run: &Value, tests: &[Value]) -> anyhow::Result<()> {
    let annotations = failure_annotations(tests);
    let mut chunks = annotations.chunks(MAX_ANNOTATIONS_PER_REQUEST);
    let first = chunks.next().unwrap_or(&[]);
    let payload = check_run_update_payload(run, tests, first);
    let path = format!("/repos/{}/check-runs/{check_run_id}", self.repository);
    self.send(Method::PATCH, &path, Some(&payload)).await?;
    let (title, summary) = check_run_summary(run, tests);
    for chunk in chunks {
      let body = check_run_annotation_patch(&title, &summary, chunk);
      self.send(Method::PATCH, &path, Some(&body)).await?;
    }
    Ok(())
  }
}

/// Builds inline GitHub Check Run annotations for each failed test with a file path.
#[must_use]
pub fn failure_annotations(tests: &[Value]) -> Vec<CheckAnnotation> {
  tests
    .iter()
    .filter(|test| test["outcome"] == "failed")
    .filter_map(|test| {
      let path = test["file"]
        .as_str()
        .map(str::trim)
        .filter(|path| !path.is_empty())?
        .trim_start_matches("./")
        .to_owned();
      let line = test["line"].as_u64().filter(|&n| n >= 1).unwrap_or(1);
      let title = test_title(test);
      let title = if title.is_empty() {
        format!("Failed test in {path}")
      } else {
        title
      };
      let raw_message = test["error"]
        .as_str()
        .map(str::trim)
        .filter(|msg| !msg.is_empty())
        .unwrap_or("Test failed");
      let message: String = raw_message.chars().take(MAX_ANNOTATION_MESSAGE).collect();
      Some(CheckAnnotation {
        path,
        start_line: line,
        end_line: line,
        annotation_level: "failure",
        title,
        message,
      })
    })
    .collect()
}

/// Builds the Check Run output `(title, summary)` including pass/fail/flaky
/// counts and any visual diff summary counts.
#[must_use]
pub fn check_run_summary(run: &Value, tests: &[Value]) -> (String, String) {
  let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
  let status = run["status"].as_str().unwrap_or("running");
  let title = match status {
    "running" => format!("Running {} tests", count("total")),
    "passed" => format!("{} passed, {} flaky", count("passed"), count("flaky")),
    "failed" => format!("{} failed, {} passed", count("failed"), count("passed")),
    "cancelled" => "Cancelled".to_owned(),
    _ => "Not judged".to_owned(),
  };
  let mut summary = comment_body(run, tests);
  if let Some(visual) = run["visual"].as_object() {
    let v = |field: &str| visual.get(field).and_then(Value::as_u64).unwrap_or(0);
    let total = v("total");
    let changed = v("changed");
    let new = v("new");
    let unreviewed = v("unreviewed");
    let rejected = v("rejected");
    let visual_url = run["visualUrl"].as_str().unwrap_or_default();
    let _ = write!(
      summary,
      "\n\n### Visual diffs\n- Compared: {total}\n- Changed: {changed}\n- New: {new}\n- Unreviewed: {unreviewed}\n- Rejected: {rejected}"
    );
    if !visual_url.is_empty() {
      let _ = write!(summary, "\n- [Review screenshots]({visual_url})");
    }
  }
  (title, truncate_summary(&summary, MAX_CHECK_RUN_SUMMARY_BYTES))
}

/// Builds the `PATCH /repos/{repo}/check-runs/{id}` completion payload,
/// updating status, conclusion, summary, and the first 50 inline annotations.
#[must_use]
pub fn check_run_update_payload(run: &Value, tests: &[Value], annotations: &[CheckAnnotation]) -> Value {
  let status = run["status"].as_str().unwrap_or("running");
  let (check_status, conclusion) = match status {
    "running" => ("in_progress", None),
    "passed" => ("completed", Some("success")),
    "failed" => ("completed", Some("failure")),
    "cancelled" => ("completed", Some("cancelled")),
    _ => ("completed", Some("neutral")),
  };
  let (title, summary) = check_run_summary(run, tests);
  let capped = &annotations[..annotations.len().min(MAX_ANNOTATIONS_PER_REQUEST)];
  let mut output = json!({
    "title": title,
    "summary": summary,
  });
  if !capped.is_empty() {
    output["annotations"] = json!(capped);
  }
  let mut body = json!({
    "status": check_status,
    "output": output,
  });
  if let Some(url) = run["url"].as_str().filter(|url| !url.is_empty()) {
    body["details_url"] = json!(url);
  }
  if let Some(conclusion) = conclusion {
    body["conclusion"] = json!(conclusion);
  }
  body
}

/// Builds the `POST /repos/{repo}/check-runs` request payload, capping inline
/// annotations at GitHub's 50-per-request limit.
#[must_use]
pub fn check_run_payload(
  sha: &str,
  name: &str,
  run: &Value,
  tests: &[Value],
  annotations: &[CheckAnnotation],
) -> Value {
  let status = run["status"].as_str().unwrap_or("running");
  let (check_status, conclusion) = match status {
    "running" => ("in_progress", None),
    "passed" => ("completed", Some("success")),
    "failed" => ("completed", Some("failure")),
    "cancelled" => ("completed", Some("cancelled")),
    _ => ("completed", Some("neutral")),
  };
  let (title, summary) = check_run_summary(run, tests);
  let capped = &annotations[..annotations.len().min(MAX_ANNOTATIONS_PER_REQUEST)];
  let mut output = json!({
    "title": title,
    "summary": summary,
  });
  if !capped.is_empty() {
    output["annotations"] = json!(capped);
  }
  let mut body = json!({
    "name": name,
    "head_sha": sha,
    "status": check_status,
    "output": output,
  });
  if let Some(url) = run["url"].as_str().filter(|url| !url.is_empty()) {
    body["details_url"] = json!(url);
  }
  if let Some(conclusion) = conclusion {
    body["conclusion"] = json!(conclusion);
  }
  body
}

/// Builds a follow-up `PATCH /repos/{repo}/check-runs/{id}` payload for
/// additional annotation chunks beyond the first 50.
#[must_use]
pub fn check_run_annotation_patch(title: &str, summary: &str, annotations: &[CheckAnnotation]) -> Value {
  let capped = &annotations[..annotations.len().min(MAX_ANNOTATIONS_PER_REQUEST)];
  json!({
    "output": {
      "title": title,
      "summary": summary,
      "annotations": capped,
    }
  })
}

/// The comment's first line, which finds it again: one per suite.
#[must_use]
pub fn marker(suite: &str) -> String {
  format!("<!-- ferricheck suite {suite} -->")
}

/// One browser leg's finished run and its failed/flaky tests, for a unified
/// cross-browser pull request comment.
pub struct MatrixLeg<'a> {
  pub browser: &'a str,
  pub run: &'a Value,
  pub tests: &'a [Value],
}

fn test_title(test: &Value) -> String {
  test["titlePath"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect::<Vec<_>>()
    .join(" › ")
}

/// The pull request comment for a finished run: its verdict, then each
/// failed and flaky test, a failure marked new when it passed on the
/// suite's default branch.
#[must_use]
pub fn comment_body(run: &Value, tests: &[Value]) -> String {
  let count = |field: &str| run["counts"][field].as_u64().unwrap_or(0);
  let failed: Vec<&Value> = tests.iter().filter(|test| test["outcome"] == "failed").collect();
  let flaky: Vec<&Value> = tests.iter().filter(|test| test["outcome"] == "flaky").collect();
  let new = failed.iter().filter(|test| test["onBaseline"] != "failed").count();
  let verdict = match run["status"].as_str() {
    Some("passed") => "passed",
    Some("failed") => "failed",
    Some("cancelled") => "was cancelled",
    _ => "was not judged",
  };
  let mut parts = Vec::new();
  if count("failed") > 0 {
    let old = failed.len() - new;
    parts.push(if run["baseline"].is_object() && !failed.is_empty() {
      format!(
        "{} failed ({new} new, {old} failing on the default branch too)",
        count("failed")
      )
    } else {
      format!("{} failed", count("failed"))
    });
  }
  if count("flaky") > 0 {
    parts.push(format!("{} flaky", count("flaky")));
  }
  if count("muted") > 0 {
    parts.push(format!("{} muted failed", count("muted")));
  }
  parts.push(format!("{} passed", count("passed")));
  let name = run["suite"]["name"].as_str().unwrap_or("suite");
  let url = run["url"].as_str().unwrap_or_default();
  let mut body = format!("**{name}** {verdict}: {}. [Open the run]({url})\n", parts.join(", "));
  for test in &failed {
    let tag = if test["onBaseline"] == "failed" {
      "failing on the default branch too"
    } else {
      "new"
    };
    let _ = write!(body, "\n- Failed: {} ({tag})", test_title(test));
  }
  for test in &flaky {
    let _ = write!(body, "\n- Flaky: {}", test_title(test));
  }
  body
}

/// One unified pull request comment for a cross-browser matrix: a per-browser
/// summary table, a link to the matrix view, and failed/flaky tests grouped by
/// browser.
#[must_use]
pub fn matrix_comment_body(legs: &[MatrixLeg<'_>], matrix_url: &str) -> String {
  let name = legs
    .first()
    .and_then(|leg| leg.run["suite"]["name"].as_str())
    .unwrap_or("suite");
  let overall = if legs.iter().any(|leg| leg.run["status"].as_str() == Some("failed")) {
    "failed"
  } else if legs.iter().all(|leg| leg.run["status"].as_str() == Some("passed")) {
    "passed"
  } else if legs.iter().any(|leg| leg.run["status"].as_str() == Some("cancelled")) {
    "was cancelled"
  } else {
    "was not judged"
  };

  let mut body = if matrix_url.is_empty() {
    format!("**{name}** (cross-browser matrix) {overall}.\n\n")
  } else {
    format!("**{name}** (cross-browser matrix) {overall}. [Open matrix]({matrix_url})\n\n")
  };

  body.push_str("| Browser | Status | Passed | Failed | Flaky | Skipped | Run |\n");
  body.push_str("| --- | --- | ---: | ---: | ---: | ---: | --- |\n");
  for leg in legs {
    let count = |field: &str| leg.run["counts"][field].as_u64().unwrap_or(0);
    let status = leg.run["status"].as_str().unwrap_or("not_judged");
    let run_link = leg.run["url"]
      .as_str()
      .filter(|url| !url.is_empty())
      .map_or_else(|| "-".to_owned(), |url| format!("[Open]({url})"));
    let _ = writeln!(
      body,
      "| {} | {} | {} | {} | {} | {} | {} |",
      leg.browser,
      status,
      count("passed"),
      count("failed"),
      count("flaky"),
      count("skipped"),
      run_link,
    );
  }

  for leg in legs {
    let failed: Vec<&Value> = leg.tests.iter().filter(|test| test["outcome"] == "failed").collect();
    let flaky: Vec<&Value> = leg.tests.iter().filter(|test| test["outcome"] == "flaky").collect();
    if failed.is_empty() && flaky.is_empty() {
      continue;
    }
    let _ = write!(body, "\n### {}\n", leg.browser);
    for test in &failed {
      let tag = if test["onBaseline"] == "failed" {
        "failing on the default branch too"
      } else {
        "new"
      };
      let _ = writeln!(body, "- Failed: {} ({tag})", test_title(test));
    }
    for test in &flaky {
      let _ = writeln!(body, "- Flaky: {}", test_title(test));
    }
  }

  body
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::{
    MAX_ANNOTATIONS_PER_REQUEST, MAX_CHECK_RUN_SUMMARY_BYTES, MatrixLeg, check_run_annotation_patch, check_run_payload,
    check_run_update_payload, comment_body, failure_annotations, matrix_comment_body, percent_encode_segment,
    truncate_summary,
  };

  #[test]
  fn a_comment_tells_new_failures_from_old() {
    let run = json!({ "status": "failed", "suite": { "name": "Checkout e2e" }, "url": "https://example.com/r",
                      "baseline": { "id": "b" },
                      "counts": { "passed": 409, "failed": 2, "flaky": 1, "muted": 0 } });
    let tests = vec![
      json!({ "outcome": "failed", "onBaseline": "passed", "titlePath": ["checkout", "applies coupon"] }),
      json!({ "outcome": "failed", "onBaseline": "failed", "titlePath": ["cart", "totals"] }),
      json!({ "outcome": "flaky", "titlePath": ["cart", "empties"] }),
    ];
    let body = comment_body(&run, &tests);
    assert!(
      body.starts_with(
        "**Checkout e2e** failed: 2 failed (1 new, 1 failing on the default branch too), 1 flaky, 409 passed."
      ),
      "{body}"
    );
    assert!(body.contains("- Failed: checkout › applies coupon (new)"), "{body}");
    assert!(
      body.contains("- Failed: cart › totals (failing on the default branch too)"),
      "{body}"
    );
    assert!(body.contains("- Flaky: cart › empties"), "{body}");
  }

  #[test]
  fn matrix_comment_body_renders_unified_table_and_per_browser_failures() {
    let chrome_run = json!({
      "status": "passed",
      "suite": { "name": "Checkout e2e" },
      "url": "https://example.com/r/chrome",
      "counts": { "passed": 10, "failed": 0, "flaky": 0, "skipped": 1 }
    });
    let firefox_run = json!({
      "status": "failed",
      "suite": { "name": "Checkout e2e" },
      "url": "https://example.com/r/firefox",
      "counts": { "passed": 8, "failed": 1, "flaky": 1, "skipped": 1 }
    });
    let firefox_tests = vec![
      json!({ "outcome": "failed", "onBaseline": "passed", "titlePath": ["checkout", "pays"] }),
      json!({ "outcome": "flaky", "titlePath": ["cart", "updates"] }),
    ];
    let legs = [
      MatrixLeg {
        browser: "chromium",
        run: &chrome_run,
        tests: &[],
      },
      MatrixLeg {
        browser: "firefox",
        run: &firefox_run,
        tests: &firefox_tests,
      },
    ];
    let body = matrix_comment_body(&legs, "https://example.com/r/chrome?matrix=1");
    assert!(
      body.starts_with(
        "**Checkout e2e** (cross-browser matrix) failed. [Open matrix](https://example.com/r/chrome?matrix=1)"
      ),
      "{body}"
    );
    assert!(
      body.contains("| chromium | passed | 10 | 0 | 0 | 1 | [Open](https://example.com/r/chrome) |"),
      "{body}"
    );
    assert!(
      body.contains("| firefox | failed | 8 | 1 | 1 | 1 | [Open](https://example.com/r/firefox) |"),
      "{body}"
    );
    assert!(!body.contains("### chromium"), "{body}");
    assert!(
      body.contains("### firefox\n- Failed: checkout › pays (new)\n- Flaky: cart › updates\n"),
      "{body}"
    );
  }

  #[test]
  fn check_run_payload_includes_inline_annotations_and_visual_summary() {
    let run = json!({
      "status": "failed",
      "suite": { "name": "Checkout e2e" },
      "url": "https://example.com/runs/1",
      "visualUrl": "https://example.com/runs/1/visual",
      "counts": { "total": 12, "passed": 10, "failed": 2, "flaky": 0, "muted": 0 },
      "visual": { "total": 5, "changed": 2, "new": 1, "unreviewed": 3, "rejected": 0 }
    });
    let tests = vec![
      json!({
        "outcome": "failed",
        "file": "./tests/checkout.spec.ts",
        "line": 42,
        "titlePath": ["checkout", "applies coupon"],
        "error": "Expected 200, received 500"
      }),
      json!({
        "outcome": "failed",
        "file": "tests/cart.spec.ts",
        "titlePath": ["cart", "totals"],
        "error": "Timeout waiting for selector"
      }),
      json!({
        "outcome": "passed",
        "file": "tests/home.spec.ts",
        "line": 10,
        "titlePath": ["home", "loads"]
      }),
    ];

    let annotations = failure_annotations(&tests);
    assert_eq!(annotations.len(), 2);
    assert_eq!(annotations[0].path, "tests/checkout.spec.ts");
    assert_eq!(annotations[0].start_line, 42);
    assert_eq!(annotations[0].end_line, 42);
    assert_eq!(annotations[0].annotation_level, "failure");
    assert_eq!(annotations[0].title, "checkout › applies coupon");
    assert_eq!(annotations[0].message, "Expected 200, received 500");
    // Missing line defaults to 1.
    assert_eq!(annotations[1].start_line, 1);

    let payload = check_run_payload("deadbeef", "ferricheck/Checkout e2e", &run, &tests, &annotations);
    assert_eq!(payload["head_sha"], "deadbeef");
    assert_eq!(payload["status"], "completed");
    assert_eq!(payload["conclusion"], "failure");
    assert_eq!(payload["details_url"], "https://example.com/runs/1");
    assert_eq!(payload["output"]["annotations"].as_array().unwrap().len(), 2);
    let summary = payload["output"]["summary"].as_str().unwrap();
    assert!(summary.contains("### Visual diffs"), "{summary}");
    assert!(summary.contains("- Changed: 2"), "{summary}");
    assert!(summary.contains("- Unreviewed: 3"), "{summary}");
    assert!(
      summary.contains("[Review screenshots](https://example.com/runs/1/visual)"),
      "{summary}"
    );
  }

  #[test]
  fn check_run_annotations_respect_github_fifty_per_request_cap() {
    let run = json!({
      "status": "failed",
      "suite": { "name": "Large suite" },
      "url": "https://example.com/runs/2",
      "counts": { "total": 75, "passed": 0, "failed": 75, "flaky": 0, "muted": 0 }
    });
    let tests: Vec<_> = (1..=75)
      .map(|i| {
        json!({
          "outcome": "failed",
          "file": format!("tests/spec_{i}.spec.ts"),
          "line": i,
          "titlePath": ["suite", format!("case {i}")],
          "error": format!("boom {i}")
        })
      })
      .collect();
    let annotations = failure_annotations(&tests);
    assert_eq!(annotations.len(), 75);

    let payload = check_run_payload("abc123", "ferricheck/Large suite", &run, &tests, &annotations);
    assert_eq!(
      payload["output"]["annotations"].as_array().unwrap().len(),
      MAX_ANNOTATIONS_PER_REQUEST
    );

    let remaining = &annotations[MAX_ANNOTATIONS_PER_REQUEST..];
    assert_eq!(remaining.len(), 25);
    let patch = check_run_annotation_patch("75 failed", "summary", remaining);
    assert_eq!(patch["output"]["annotations"].as_array().unwrap().len(), 25);
  }

  #[test]
  fn check_run_update_payload_patches_existing_run_and_truncates_large_summary() {
    let run = json!({
      "status": "failed",
      "suite": { "name": "Huge suite" },
      "url": "https://example.com/runs/3",
      "counts": { "total": 500, "passed": 0, "failed": 500, "flaky": 0, "muted": 0 }
    });
    // Multi-byte UTF-8 characters (`é`, `🔥`) across the truncation boundary.
    let long_title = format!("café-{}", "🔥".repeat(80));
    let tests: Vec<_> = (0..500)
      .map(|i| {
        json!({
          "outcome": "failed",
          "file": format!("tests/spec_{i}.spec.ts"),
          "line": 10,
          "titlePath": ["suite", format!("{long_title}-{i}")],
          "error": "boom"
        })
      })
      .collect();
    let annotations = failure_annotations(&tests);
    let patch = check_run_update_payload(&run, &tests, &annotations);
    assert!(patch.get("head_sha").is_none());
    assert!(patch.get("name").is_none());
    assert_eq!(patch["status"], "completed");
    assert_eq!(patch["conclusion"], "failure");
    assert_eq!(patch["details_url"], "https://example.com/runs/3");
    assert_eq!(
      patch["output"]["annotations"].as_array().unwrap().len(),
      MAX_ANNOTATIONS_PER_REQUEST
    );
    let summary = patch["output"]["summary"].as_str().unwrap();
    assert!(
      summary.len() <= MAX_CHECK_RUN_SUMMARY_BYTES,
      "summary exceeded cap: {} bytes",
      summary.len()
    );
    assert!(summary.ends_with("… (summary truncated)"), "{summary}");

    // Direct truncation boundary test with multi-byte characters.
    let multi = "é".repeat(100);
    let cut = truncate_summary(&multi, 40);
    assert!(cut.len() <= 40);
    assert!(cut.ends_with("… (summary truncated)"));

    // Path segment encoding protects SHA path parameters.
    assert_eq!(
      percent_encode_segment("abc/123?x=1#frag%20"),
      "abc%2F123%3Fx%3D1%23frag%2520"
    );
  }
}
