//! The model writes checks and explains failures; it never runs in a
//! scheduled run. Calls go to the Anthropic Messages API.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

const VERSION: &str = "2023-06-01";

#[derive(Clone)]
pub struct Ai {
  http: reqwest::Client,
  messages: String,
  key: String,
  model: String,
}

impl std::fmt::Debug for Ai {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Ai({})", self.model)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
  /// The application is broken for users.
  AppRegression,
  /// The application works; the check's selectors or flow no longer match it.
  CheckDrift,
  /// DNS, TLS, timeouts, upstream outages between runner and target.
  Network,
  /// Timing-dependent; the same check passes on retry.
  Flaky,
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Diagnosis {
  pub category: FailureCategory,
  /// One or two sentences a person on call can act on.
  pub summary: String,
  /// 0 to 1.
  pub confidence: f32,
  /// For check drift: the script with the fix applied.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub repaired_script: Option<String>,
  #[serde(default)]
  pub model: String,
}

#[derive(Debug, Serialize)]
pub struct DiagnosisInput<'a> {
  pub check_name: &'a str,
  pub kind: &'a str,
  pub config: &'a serde_json::Value,
  pub error: Option<&'a str>,
  pub detail: &'a ferricheck_core::protocol::RunDetail,
  /// The last passing run, if any, for contrast.
  pub last_pass: Option<&'a serde_json::Value>,
  pub recent_statuses: &'a [String],
}

const SCRIPT_GUIDE: &str = r"You write browser checks for ferricheck. A check is a ferridriver test file: Playwright's
API, run natively. Rules:
- Start with: import { test, expect } from '@ferridriver/test';
- One or a few test() blocks, each a user journey; async ({ page }) => { ... }.
- Locate by role, label, placeholder or visible text (page.getByRole('button', { name: 'Sign in' }),
  page.getByLabel('Email')), never by generated CSS classes or deep XPath.
- Assert outcomes users care about with web-first assertions: await expect(locator).toBeVisible(),
  toHaveText, toHaveURL, toHaveTitle. No fixed sleeps; assertions retry.
- Secrets are environment variables: process.env.APP_PASSWORD. Never inline credentials.
- Keep it fast: no screenshots in the script (the runner records traces), no console.log noise.
Reply with the complete file in one ```ts block and nothing else.";

impl Ai {
  #[must_use]
  pub fn new(http: reqwest::Client, base: &url::Url, key: String, model: String) -> Self {
    let messages = format!("{}/v1/messages", base.as_str().trim_end_matches('/'));
    Self {
      http,
      messages,
      key,
      model,
    }
  }

  #[must_use]
  pub fn model(&self) -> &str {
    &self.model
  }

  async fn call(&self, body: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    let response = self
      .http
      .post(&self.messages)
      .header("x-api-key", &self.key)
      .header("anthropic-version", VERSION)
      .timeout(std::time::Duration::from_secs(120))
      .json(&body)
      .send()
      .await
      .context("calling the model")?;
    let status = response.status();
    let value: serde_json::Value = response.json().await.context("reading the model's reply")?;
    if !status.is_success() {
      bail!(
        "model call failed ({status}): {}",
        value["error"]["message"].as_str().unwrap_or("no message")
      );
    }
    Ok(value)
  }

  /// Writes (or rewrites, given the previous attempt and how it failed) a
  /// browser check for `goal` on `url`, from the page's accessibility snapshot.
  pub async fn write_check(
    &self,
    goal: &str,
    url: &str,
    snapshot: &str,
    previous: Option<(&str, &str)>,
  ) -> anyhow::Result<String> {
    let mut prompt = format!(
      "Goal: {goal}\nStart URL: {url}\n\nAccessibility snapshot of the start page:\n{}\n",
      truncate(snapshot, 60_000)
    );
    if let Some((script, error)) = previous {
      let _ = write!(
        prompt,
        "\nYour previous script:\n```ts\n{script}\n```\nIt failed when run:\n{}\nFix it.",
        truncate(error, 8_000)
      );
    }
    let reply = self
      .call(json!({
        "model": self.model,
        "max_tokens": 4096,
        "system": SCRIPT_GUIDE,
        "messages": [{ "role": "user", "content": prompt }],
      }))
      .await?;
    let text = reply["content"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|block| block["text"].as_str())
      .collect::<String>();
    extract_code(&text).context("the model's reply had no code block")
  }

  pub async fn diagnose(&self, input: &DiagnosisInput<'_>) -> anyhow::Result<Diagnosis> {
    let schema = json!({
      "type": "object",
      "properties": {
        "category": { "type": "string", "enum": ["app_regression", "check_drift", "network", "flaky", "unknown"] },
        "summary": { "type": "string" },
        "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
        "repairedScript": { "type": "string" }
      },
      "required": ["category", "summary", "confidence"]
    });
    let reply = self
      .call(json!({
        "model": self.model,
        "max_tokens": 4096,
        "system": format!(
          "You triage failed synthetic checks for the engineer on call. Decide whether users are affected \
           (app_regression), only the check is out of date (check_drift), the network between runner and target \
           failed (network), or it is timing-dependent (flaky). Be specific about what broke, citing the evidence. \
           For check_drift on a browser check, include the full repaired script.\n\n{SCRIPT_GUIDE}"
        ),
        "tools": [{ "name": "report", "description": "Report the diagnosis.", "input_schema": schema }],
        "tool_choice": { "type": "tool", "name": "report" },
        "messages": [{ "role": "user", "content": serde_json::to_string_pretty(input)? }],
      }))
      .await?;
    let input = reply["content"]
      .as_array()
      .into_iter()
      .flatten()
      .find(|block| block["type"] == "tool_use")
      .map(|block| block["input"].clone())
      .context("the model did not report a diagnosis")?;
    let mut diagnosis: Diagnosis = serde_json::from_value(input)?;
    diagnosis.confidence = diagnosis.confidence.clamp(0.0, 1.0);
    diagnosis.model.clone_from(&self.model);
    Ok(diagnosis)
  }
}

fn truncate(text: &str, max: usize) -> &str {
  if text.len() <= max {
    return text;
  }
  let mut end = max;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  &text[..end]
}

/// The body of the first fenced code block.
fn extract_code(text: &str) -> Option<String> {
  let start = text.find("```")?;
  let after_fence = &text[start + 3..];
  let body_start = after_fence.find('\n')? + 1;
  let body = &after_fence[body_start..];
  let end = body.find("```")?;
  let code = body[..end].trim();
  (!code.is_empty()).then(|| format!("{code}\n"))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn extracts_the_first_code_block() {
    let reply = "Here:\n```ts\nimport { test } from '@ferridriver/test';\n```\nDone.";
    assert_eq!(
      extract_code(reply).unwrap(),
      "import { test } from '@ferridriver/test';\n"
    );
    assert!(extract_code("no code").is_none());
  }

  #[test]
  fn truncates_on_char_boundaries() {
    assert_eq!(truncate("héllo", 2), "h");
    assert_eq!(truncate("hi", 10), "hi");
  }
}
