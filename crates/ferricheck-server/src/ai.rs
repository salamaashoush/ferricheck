//! The model writes checks and explains failures; it never runs in a
//! scheduled run. Calls go to the Anthropic Messages API.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::json;

const VERSION: &str = "2023-06-01";
/// Room for a whole script, which a repair returns in full; 16k keeps a
/// non-streaming call inside its timeout.
const MAX_TOKENS: u32 = 16_000;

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

const SCRIPT_GUIDE: &str = r"You write browser checks for ferricheck: Playwright's API, run natively by ferridriver.
A check you write is a plain script, the user's journey as top-level code with no import and no test():
  await page.goto('https://shop.example.com/');
  await page.getByRole('link', { name: 'Sign in' }).click();
  await expect(page.getByRole('heading', { name: 'Your account' })).toBeVisible();
page, context, browser, request, expect and test are in scope; every call is a step of the run, and
test.step('name', async () => { ... }) names a group of them. A check whose config has style test (or no
style) is a test file instead: import { test, expect } from '@ferridriver/test' and test() blocks of
async ({ page }) => { ... }. Repair a script in the style it is written in. Rules:
- Locate by role, label, placeholder or visible text (page.getByRole('button', { name: 'Sign in' }),
  page.getByLabel('Email')), never by generated CSS classes or deep XPath.
- Assert outcomes users care about with web-first assertions: await expect(locator).toBeVisible(),
  toHaveText, toHaveURL, toHaveTitle. No fixed sleeps; assertions retry.
- Secrets are environment variables: process.env.APP_PASSWORD. Never inline credentials.
- A sign-in that asks for an authenticator code: import { totp } from '@ferridriver/test' and fill
  totp(process.env.MFA_SECRET!), the secret being the base32 key or otpauth:// link the account was set up with.
- check.metric('name', number) and check.note('name', text) record what the journey measured on the run.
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
      .timeout(std::time::Duration::from_secs(300))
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
    match value["stop_reason"].as_str() {
      Some("refusal") => bail!(
        "the model declined ({})",
        value["stop_details"]["category"].as_str().unwrap_or("no category")
      ),
      Some("max_tokens") => bail!("the model's reply was cut off at {MAX_TOKENS} tokens"),
      _ => Ok(value),
    }
  }

  /// Writes (or rewrites, given the previous attempt and how it failed) a
  /// browser check for `goal` on `url`, from the page's accessibility snapshot.
  pub async fn write_check(
    &self,
    goal: &str,
    url: &str,
    snapshot: &str,
    names: &[String],
    previous: Option<(&str, &str)>,
  ) -> anyhow::Result<String> {
    let mut prompt = format!(
      "Goal: {goal}\nStart URL: {url}\n\nAccessibility snapshot of the start page:\n{}\n",
      truncate(snapshot, 60_000)
    );
    // Names only: the values never leave the server except inside a run.
    if !names.is_empty() {
      let _ = write!(
        prompt,
        "\nSecrets and variables the script can read as process.env.NAME: {}. Use them for any credentials or addresses the journey needs.\n",
        names.join(", ")
      );
    }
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
        "max_tokens": MAX_TOKENS,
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

  /// `screenshot`: the page as the failing step left it, a JPEG.
  pub async fn diagnose(&self, input: &DiagnosisInput<'_>, screenshot: Option<&[u8]>) -> anyhow::Result<Diagnosis> {
    // Structured output rather than a forced tool call, which current models
    // reject; every property is required, so an absent repair is `null`.
    let schema = json!({
      "type": "object",
      "properties": {
        "category": { "type": "string", "enum": ["app_regression", "check_drift", "network", "flaky", "unknown"] },
        "summary": { "type": "string" },
        "confidence": { "type": "number" },
        "repairedScript": { "anyOf": [{ "type": "string" }, { "type": "null" }] }
      },
      "required": ["category", "summary", "confidence", "repairedScript"],
      "additionalProperties": false
    });
    let mut content = Vec::new();
    if let Some(jpeg) = screenshot {
      content.push(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": "image/jpeg", "data": BASE64.encode(jpeg) },
      }));
      content.push(json!({ "type": "text", "text": "The page when the failing step ended:" }));
    }
    content.push(json!({ "type": "text", "text": serde_json::to_string_pretty(input)? }));
    let reply = self
      .call(json!({
        "model": self.model,
        "max_tokens": MAX_TOKENS,
        "system": format!(
          "You triage failed synthetic checks for the engineer on call. Decide whether users are affected \
           (app_regression), only the check is out of date (check_drift), the network between runner and target \
           failed (network), or it is timing-dependent (flaky). Be specific about what broke, citing the evidence. \
           For check_drift on a browser check, include the full repaired script.\n\n{SCRIPT_GUIDE}"
        ),
        "output_config": { "format": { "type": "json_schema", "schema": schema } },
        "messages": [{ "role": "user", "content": content }],
      }))
      .await?;
    let text = reply["content"]
      .as_array()
      .into_iter()
      .flatten()
      .filter(|block| block["type"] == "text")
      .filter_map(|block| block["text"].as_str())
      .collect::<String>();
    let mut diagnosis: Diagnosis =
      serde_json::from_str(&text).context("the model's diagnosis was not the JSON asked for")?;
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

  /// A stand-in Messages API that checks the diagnosis request's shape and
  /// answers as structured output does: the JSON as the text block.
  async fn model() -> url::Url {
    let app = axum::Router::new().route(
      "/v1/messages",
      axum::routing::post(|axum::Json(request): axum::Json<serde_json::Value>| async move {
        assert!(request.get("tool_choice").is_none(), "current models reject forced tool use");
        assert_eq!(request["output_config"]["format"]["type"], "json_schema");
        assert_eq!(request["messages"][0]["content"][0]["type"], "image");
        assert_eq!(request["messages"][0]["content"][0]["source"]["media_type"], "image/jpeg");
        axum::Json(json!({
          "stop_reason": "end_turn",
          "content": [{ "type": "text", "text": r#"{"category":"check_drift","summary":"The button was renamed.","confidence":1.4,"repairedScript":null}"# }]
        }))
      }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}").parse().unwrap()
  }

  #[tokio::test]
  async fn diagnoses_with_structured_output_and_the_failing_frame() {
    let ai = Ai::new(
      reqwest::Client::new(),
      &model().await,
      "key".into(),
      "claude-sonnet-5-5".into(),
    );
    let detail = ferricheck_core::protocol::RunDetail::default();
    let config = json!({});
    let diagnosis = ai
      .diagnose(
        &DiagnosisInput {
          check_name: "Checkout",
          kind: "browser",
          config: &config,
          error: Some("locator not found"),
          detail: &detail,
          last_pass: None,
          recent_statuses: &[],
        },
        Some(b"\xff\xd8jpeg"),
      )
      .await
      .unwrap();
    assert_eq!(diagnosis.category, FailureCategory::CheckDrift);
    assert!(
      (diagnosis.confidence - 1.0).abs() < f32::EPSILON,
      "confidence is clamped"
    );
    assert!(diagnosis.repaired_script.is_none());
  }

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
