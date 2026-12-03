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
use serde_json::{Value, json};

/// How many comments a page holds, GitHub's most.
const PAGE: u32 = 100;
/// GitHub caps a status description at 140 characters.
const DESCRIPTION: usize = 140;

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
    self
      .send(
        Method::POST,
        &format!("/repos/{}/statuses/{sha}", self.repository),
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

  use super::{MatrixLeg, comment_body, matrix_comment_body};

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
}
