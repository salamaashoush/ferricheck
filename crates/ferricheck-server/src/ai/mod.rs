//! The model writes checks and explains failures; it never runs in a
//! scheduled run. Every call is metered against the organization's plan:
//! refused once the month's allowance is spent or the hour's calls are
//! made, and recorded with what it cost.

pub mod messages;
pub mod pricing;

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDate, Utc};
use ferricheck_core::text::prefix_bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::ApiError;
use crate::limiter::{self, Quota};
use messages::{CacheControl, Client, Content, Effort, Fallbacks, Format, Message, OutputConfig, Request, Role, Turn};

/// Room for a whole script, which a repair returns in full, and the
/// thinking before it.
const MAX_TOKENS: u32 = 16_000;

#[derive(Clone)]
pub struct Ai {
  client: Client,
  db: PgPool,
  model: String,
  draft_effort: Effort,
  diagnosis_effort: Effort,
}

impl std::fmt::Debug for Ai {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Ai({})", self.model)
  }
}

/// What a call is for, as usage is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
  Draft,
  Diagnosis,
}

impl Feature {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Draft => "draft",
      Self::Diagnosis => "diagnosis",
    }
  }
}

/// Who a call is made for: the organization it is metered against, and the
/// draft or run it is about.
#[derive(Debug, Clone, Copy)]
pub struct Caller {
  pub org: Uuid,
  pub project: Uuid,
  pub feature: Feature,
  pub subject: Uuid,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
  #[error("AI is not part of this organization's plan")]
  NotInPlan,
  #[error(
    "this organization has used its AI allowance for the month ({} of {}); it renews on {renews}",
    dollars(*spent_micros / 10_000),
    dollars(i64::from(*allowance_cents))
  )]
  AllowanceSpent {
    spent_micros: i64,
    allowance_cents: u32,
    renews: NaiveDate,
  },
  #[error("this organization made its {limit} AI calls for the hour; try again in {retry_after} s")]
  RateLimited { limit: u32, retry_after: u64 },
  #[error(transparent)]
  Api(#[from] messages::Error),
  #[error(transparent)]
  Stopped(#[from] messages::Stopped),
  /// The reply was whole but not what was asked for.
  #[error("{0}")]
  Malformed(String),
  #[error(transparent)]
  Database(#[from] sqlx::Error),
}

fn dollars(cents: i64) -> String {
  format!("${}.{:02}", cents / 100, cents % 100)
}

impl From<Error> for ApiError {
  fn from(error: Error) -> Self {
    match error {
      Error::NotInPlan => Self::Denied(error.to_string()),
      Error::AllowanceSpent { renews, .. } => {
        let seconds = (renews.and_time(chrono::NaiveTime::MIN).and_utc() - Utc::now()).num_seconds();
        Self::Busy {
          code: "ai_allowance_spent",
          message: error.to_string(),
          retry_after: u64::try_from(seconds).unwrap_or(0).max(1),
        }
      },
      Error::RateLimited { retry_after, .. } => Self::Busy {
        code: "ai_rate_limited",
        message: error.to_string(),
        retry_after,
      },
      Error::Api(_) => Self::Unavailable(error.to_string()),
      Error::Stopped(_) | Error::Malformed(_) => Self::Unprocessable(error.to_string()),
      Error::Database(error) => error.into(),
    }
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

/// What a draft's script is written from.
#[derive(Debug)]
pub struct DraftContext<'a> {
  pub goal: &'a str,
  pub url: &'a str,
  pub snapshot: &'a str,
  /// The variables the script can read, by name.
  pub names: &'a [String],
  /// The scripts tried so far and how each failed, oldest first.
  pub attempts: &'a [Attempt],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
  pub script: String,
  pub summary: String,
  pub failure: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
  Script {
    script: String,
    summary: String,
  },
  /// The model judged the goal cannot be checked on the site, and why.
  Impossible(String),
}

#[derive(Deserialize)]
struct Reply {
  script: Option<String>,
  summary: String,
}

static DRAFT_SYSTEM: std::sync::LazyLock<String> =
  std::sync::LazyLock::new(|| format!("{DRAFT_GUIDE}\n\n{SCRIPT_RULES}"));
static DIAGNOSIS_SYSTEM: std::sync::LazyLock<String> =
  std::sync::LazyLock::new(|| format!("{TRIAGE_GUIDE}\n\n{SCRIPT_RULES}"));

const DRAFT_GUIDE: &str = r"You write browser checks for ferricheck, a synthetic monitoring service: a check runs on a schedule and alerts the team when the journey it describes stops working for users.

You get a goal, the start URL, an accessibility snapshot of the start page, and the names of the variables the check can read. The snapshot shows the start page only. For pages further into the journey, choose locators from what users would see there (link and button text, headings, field labels), as the goal and the start page suggest them.

Your script is run as soon as you answer. If it fails, you get the error and write the whole script again. Read the error closely: which step failed, what its locator matched or did not, and what the page showed. Change what the error points at and keep what worked.

Answer with JSON. script is the complete script. summary is one sentence for the person reviewing it, saying what the check does. If the start page or a failed run shows the site cannot do what the goal asks (the feature is not there, or the journey needs something a check cannot have, such as a real card payment), set script to null and say why in summary rather than guessing.";

const SCRIPT_RULES: &str = r"A ferricheck browser check is a Playwright script that ferridriver runs natively. By default it is a plain script, the journey as top-level code with no import and no test():
  await page.goto('https://shop.example.com/');
  await page.getByRole('link', { name: 'Sign in' }).click();
  await expect(page.getByRole('heading', { name: 'Your account' })).toBeVisible();
page, context, browser, request, expect and test are in scope. Each call is a step of the run, and test.step('name', async () => { ... }) groups steps under a name. A check whose config has style test is a test file instead: import { test, expect } from '@ferridriver/test' and test() blocks of async ({ page }) => { ... }. Keep a script in the style it was written in.

Rules:
- Find elements as a user does: page.getByRole('button', { name: 'Sign in' }), getByLabel, getByPlaceholder, getByText. Never generated CSS classes, nth-child chains or XPath.
- Assert what the user should see with web-first assertions (toBeVisible, toHaveText, toHaveURL, toHaveTitle), which retry until their timeout. Never wait a fixed time.
- An assertion waits 5 seconds by default. Where the page shows work in progress (a spinner, Searching..., Loading...) or a result comes from a slow request, give that assertion a longer timeout: { timeout: 15000 }.
- When several elements could match, narrow by role and exact name, or by the region they sit in (page.getByRole('navigation').getByRole('link', { name: 'Settings' })), rather than taking the first.
- Credentials and per-environment values are variables, read as process.env.NAME. Use only the names you are given, and never write a credential into the script.
- A sign-in that asks for an authenticator code: import { totp } from '@ferridriver/test' and fill totp(process.env.MFA_SECRET!), the secret being the base32 key or otpauth:// link the account was set up with.
- check.metric('name', number) and check.note('name', text) record what the journey measured.
- Keep it fast and quiet: no screenshots (the runner records a trace) and no console.log.";

const TRIAGE_GUIDE: &str = r"You triage a failed synthetic check for the engineer on call. You get the check's definition, the failed run's error and evidence (its steps, console, network and, when there is one, a screenshot of the page at the failing step), the last passing run for contrast, and the latest statuses, newest first.

Choose one category:
- app_regression: the application is broken for its users. The page shows an error, a request the page depends on failed with a 5xx or an error body, content that belongs there is missing, or the journey no longer completes for anyone.
- check_drift: the application works but the check no longer matches it. A button or label was renamed, an element moved, or the flow gained a step, and the page itself shows nothing wrong.
- network: the runner could not reach the target or lost the connection: DNS failure, connection refused or reset, a TLS handshake error, or a timeout before any response.
- flaky: the failure depends on timing. Recent statuses alternate between passed and failed with no change to the check, and the failing run waited for something that arrived after its timeout.
- unknown: the evidence supports none of these.

Answer with JSON. summary is one or two sentences the engineer can act on: what failed, at which step, and the evidence that decides the category, quoting the error or what the page shows. confidence is 0 to 1, how firmly the evidence decides it; below 0.5 when two categories fit. repairedScript, for check_drift on a browser check only, is the whole script with the fix: the same style and steps, with only what drifted changed. Otherwise it is null.";

impl Ai {
  #[must_use]
  pub fn new(http: reqwest::Client, db: PgPool, key: String, config: &crate::config::ServerConfig) -> Self {
    Self {
      client: Client::new(http, &config.ai_url, key),
      db,
      model: config.ai_model.clone(),
      draft_effort: config.ai_draft_effort,
      diagnosis_effort: config.ai_diagnosis_effort,
    }
  }

  /// Refuses an organization whose plan has no AI or whose allowance for
  /// the month is spent.
  ///
  /// # Errors
  /// [`Error::NotInPlan`] or [`Error::AllowanceSpent`].
  pub async fn allowance(&self, org: Uuid) -> Result<crate::plans::Limits, Error> {
    let row = sqlx::query!(
      r#"SELECT o.plan,
                (SELECT coalesce(sum(a.cost_micros), 0) FROM ai_calls a
                 WHERE a.org_id = o.id AND a.at >= date_trunc('month', now(), 'UTC'))::bigint AS "spent!"
         FROM organizations o WHERE o.id = $1"#,
      org
    )
    .fetch_one(&self.db)
    .await?;
    let limits = crate::plans::limits(&row.plan);
    if limits.ai_monthly_cents == 0 {
      return Err(Error::NotInPlan);
    }
    if row.spent >= i64::from(limits.ai_monthly_cents) * 10_000 {
      let today = Utc::now().date_naive();
      let renews = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .and_then(|first| first.checked_add_months(chrono::Months::new(1)))
        .unwrap_or(today);
      return Err(Error::AllowanceSpent {
        spent_micros: row.spent,
        allowance_cents: limits.ai_monthly_cents,
        renews,
      });
    }
    Ok(limits)
  }

  /// One call: the allowance and the hour's calls checked first, the
  /// usage recorded after, whatever the reply says.
  async fn complete(&self, caller: &Caller, request: &Request<'_>) -> Result<Message, Error> {
    let limits = self.allowance(caller.org).await?;
    let quota = Quota {
      name: "ai",
      limit: limits.ai_calls_per_hour,
      window: Duration::from_hours(1),
    };
    let decision = limiter::take(&self.db, &[(format!("ai:{}", caller.org), quota)]).await?;
    if !decision.allowed {
      return Err(Error::RateLimited {
        limit: quota.limit,
        retry_after: decision.retry_after,
      });
    }
    let started = Instant::now();
    let reply = self.client.create(request).await.map_err(|error| {
      tracing::warn!(
        feature = caller.feature.as_str(),
        org = %caller.org,
        request_id = error.request_id(),
        %error,
        "model call failed"
      );
      error
    })?;
    self.record(caller, &reply, started.elapsed()).await;
    if let Some(model) = reply.fell_back_to() {
      tracing::info!(
        feature = caller.feature.as_str(),
        request_id = reply.request_id.as_deref(),
        model,
        "a refusal fell back"
      );
    }
    Ok(reply)
  }

  /// A row per model that ran. A failure to record is logged, not raised:
  /// the answer was paid for either way.
  async fn record(&self, caller: &Caller, reply: &Message, took: Duration) {
    let latency = i32::try_from(took.as_millis()).unwrap_or(i32::MAX);
    let attempts = reply.attempts(&self.model);
    let last = attempts.len().saturating_sub(1);
    for (index, (model, tokens)) in attempts.into_iter().enumerate() {
      // Every model before the last declined; only the last one's stop
      // reason is the reply's.
      let stop = if index < last {
        Some("refusal")
      } else {
        reply.stop_reason.as_ref().map(messages::StopReason::as_str)
      };
      let cost = pricing::price(&model).micros(&tokens);
      let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
      let recorded = sqlx::query!(
        "INSERT INTO ai_calls (org_id, project_id, feature, subject_id, model, input_tokens, output_tokens,
                               cache_read_tokens, cache_write_tokens, cost_micros, stop_reason, request_id, latency_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        caller.org,
        caller.project,
        caller.feature.as_str(),
        caller.subject,
        model,
        count(tokens.input),
        count(tokens.output),
        count(tokens.cache_read),
        count(tokens.cache_write),
        cost,
        stop,
        reply.request_id,
        latency,
      )
      .execute(&self.db)
      .await;
      if let Err(error) = recorded {
        tracing::warn!(%error, org = %caller.org, "could not record a model call's usage");
      }
    }
  }

  /// The system prompt is the same for every call of a feature, so it is
  /// cached on its own: drafts and diagnoses of different pages and runs
  /// share it.
  fn request<'a>(&'a self, system: &'a str, effort: Effort, schema: Value, messages: Vec<Turn<'a>>) -> Request<'a> {
    Request {
      model: &self.model,
      max_tokens: MAX_TOKENS,
      system: vec![Content::cached(system)],
      messages,
      output_config: OutputConfig {
        effort,
        format: Some(Format::JsonSchema { schema }),
      },
      cache_control: None,
      fallbacks: fallbacks(&self.model),
    }
  }

  /// Writes a browser check for `goal` from the start page's accessibility
  /// snapshot or, given the tries so far and how each failed, writes it
  /// again. The tries go back as the conversation they were, so each round
  /// reads the ones before it from the cache.
  ///
  /// # Errors
  /// When the call is refused or fails, or the reply is not what was asked.
  pub async fn write_check(&self, caller: &Caller, draft: &DraftContext<'_>) -> Result<Written, Error> {
    let schema = json!({
      "type": "object",
      "properties": {
        "script": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
        "summary": { "type": "string" }
      },
      "required": ["script", "summary"],
      "additionalProperties": false
    });
    let mut page = format!(
      "Goal: {}\nStart URL: {}\n\nAccessibility snapshot of the start page:\n{}\n",
      draft.goal,
      draft.url,
      prefix_bytes(draft.snapshot, 60_000)
    );
    // Names only: the values never leave the server except inside a run.
    if draft.names.is_empty() {
      page.push_str("\nThe project defines no variables.\n");
    } else {
      let _ = write!(
        page,
        "\nVariables the script can read as process.env.NAME: {}.\n",
        draft.names.join(", ")
      );
    }
    let mut turns = vec![Turn {
      role: Role::User,
      content: vec![Content::text(page)],
    }];
    for attempt in draft.attempts {
      turns.push(Turn {
        role: Role::Assistant,
        content: vec![Content::text(
          json!({ "script": attempt.script, "summary": attempt.summary }).to_string(),
        )],
      });
      turns.push(Turn {
        role: Role::User,
        content: vec![Content::text(format!(
          "The script failed when run:\n{}\n\nWrite the whole script again with the fix, or set script to null if this shows the site cannot do what the goal asks.",
          prefix_bytes(&attempt.failure, 8_000)
        ))],
      });
    }
    let mut request = self.request(&DRAFT_SYSTEM, self.draft_effort, schema, turns);
    request.cache_control = Some(CacheControl::Ephemeral);
    let reply = self.complete(caller, &request).await?;
    let text = reply.text(MAX_TOKENS)?;
    let written: Reply = serde_json::from_str(&text)
      .map_err(|e| Error::Malformed(format!("the model's answer was not the JSON asked for: {e}")))?;
    Ok(match written.script.map(|script| script.trim().to_owned()) {
      Some(script) if !script.is_empty() => Written::Script {
        script: format!("{script}\n"),
        summary: written.summary,
      },
      _ => Written::Impossible(written.summary),
    })
  }

  /// `screenshot`: the page as the failing step left it, a JPEG.
  ///
  /// # Errors
  /// When the call is refused or fails, or the reply is not a diagnosis.
  pub async fn diagnose(
    &self,
    caller: &Caller,
    input: &DiagnosisInput<'_>,
    screenshot: Option<&[u8]>,
  ) -> Result<Diagnosis, Error> {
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
    let mut evidence = serde_json::to_value(input).map_err(|e| Error::Malformed(e.to_string()))?;
    scrub(&mut evidence);
    let mut content = Vec::new();
    if let Some(jpeg) = screenshot {
      content.push(Content::text("The page when the failing step ended:"));
      content.push(Content::jpeg(jpeg));
    }
    content.push(Content::text(
      serde_json::to_string_pretty(&evidence).map_err(|e| Error::Malformed(e.to_string()))?,
    ));
    let request = self.request(
      &DIAGNOSIS_SYSTEM,
      self.diagnosis_effort,
      schema,
      vec![Turn {
        role: Role::User,
        content,
      }],
    );
    let reply = self.complete(caller, &request).await?;
    let text = reply.text(MAX_TOKENS)?;
    let mut diagnosis: Diagnosis = serde_json::from_str(&text)
      .map_err(|e| Error::Malformed(format!("the model's diagnosis was not the JSON asked for: {e}")))?;
    diagnosis.confidence = diagnosis.confidence.clamp(0.0, 1.0);
    diagnosis.model.clone_from(&reply.model);
    Ok(diagnosis)
  }
}

/// Server-side fallback where the model offers it: a refusal is answered
/// by the model Anthropic recommends for its category, in the same call.
fn fallbacks(model: &str) -> Option<Fallbacks> {
  matches!(
    model,
    "claude-sonnet-5-5" | "claude-opus-5-5" | "claude-opus-5" | "claude-fable-5-1" | "claude-fable-5-2"
  )
  .then_some(Fallbacks::Default)
}

/// Blanks credentials a check's configuration or a run's evidence may hold
/// literally: a header such as `Authorization` or `Set-Cookie`, a basic-auth
/// password, a client key. A value that only names variables
/// (`Bearer {{TOKEN}}`) is kept: the runner already redacted what they hold.
fn scrub(value: &mut Value) {
  match value {
    Value::Object(map) => {
      let header = map.get("name").and_then(Value::as_str).is_some_and(sensitive) && map.contains_key("value");
      for (key, field) in map.iter_mut() {
        if (sensitive(key) || (header && key == "value")) && field.is_string() {
          redact(field);
        } else {
          scrub(field);
        }
      }
    },
    Value::Array(items) => {
      if let [Value::String(name), field @ Value::String(_)] = items.as_mut_slice()
        && sensitive(name)
      {
        redact(field);
        return;
      }
      items.iter_mut().for_each(scrub);
    },
    _ => {},
  }
}

fn sensitive(name: &str) -> bool {
  let name: String = name
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_lowercase())
    .collect();
  [
    "auth",
    "cookie",
    "token",
    "secret",
    "password",
    "apikey",
    "session",
    "privatekey",
    "clientkey",
    "signature",
  ]
  .iter()
  .any(|word| name.contains(word))
}

fn redact(field: &mut Value) {
  let Some(text) = field.as_str() else { return };
  let mut literal = String::new();
  let mut rest = text;
  while let Some(start) = rest.find("{{") {
    literal.push_str(&rest[..start]);
    rest = rest[start..].find("}}").map_or("", |end| &rest[start + end + 2..]);
  }
  literal.push_str(rest);
  let names_only = literal
    .split(|c: char| !c.is_ascii_alphanumeric())
    .filter(|word| !word.is_empty())
    .all(|word| ["bearer", "basic", "token", "digest"].contains(&word.to_ascii_lowercase().as_str()));
  if !names_only {
    *field = Value::String("[redacted]".to_owned());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn refusals_say_why_and_when_to_come_back() {
    let spent = ApiError::from(Error::AllowanceSpent {
      spent_micros: 1_040_000,
      allowance_cents: 100,
      renews: NaiveDate::from_ymd_opt(2099, 1, 1).unwrap(),
    });
    let ApiError::Busy {
      code,
      message,
      retry_after,
    } = spent
    else {
      panic!("a spent allowance is a 429");
    };
    assert_eq!(code, "ai_allowance_spent");
    assert_eq!(
      message,
      "this organization has used its AI allowance for the month ($1.04 of $1.00); it renews on 2099-01-01"
    );
    assert!(retry_after > 86_400);
    let limited = ApiError::from(Error::RateLimited {
      limit: 20,
      retry_after: 42,
    });
    assert!(matches!(
      limited,
      ApiError::Busy {
        code: "ai_rate_limited",
        retry_after: 42,
        ..
      }
    ));
    let refused = ApiError::from(Error::Stopped(messages::Stopped::Refused(messages::StopDetails {
      category: Some("cyber".to_owned()),
      explanation: None,
    })));
    assert!(matches!(refused, ApiError::Unprocessable(why) if why == "the model declined to answer (cyber)"));
    assert!(matches!(ApiError::from(Error::NotInPlan), ApiError::Denied(_)));
  }

  #[test]
  fn credentials_never_reach_the_model() {
    let mut evidence = json!({
      "config": {
        "url": "https://shop.example.com/api",
        "headers": [
          { "name": "Authorization", "value": "Bearer sk_live_0123456789abcdef" },
          { "name": "X-Upstream-Token", "value": "Bearer {{API_TOKEN}}" },
          { "name": "Accept", "value": "application/json" }
        ],
        "basicAuth": { "username": "salama", "password": "correct horse battery" },
        "tls": { "clientKey": "-----BEGIN PRIVATE KEY-----MIIEvQIBADANBg" }
      },
      "detail": { "exchange": {
        "request": { "headers": [["cookie", "session=4f9a8b7c6d5e4f3a"], ["accept", "*/*"]] },
        "hops": [{ "url": "https://shop.example.com/api", "headers": [["Set-Cookie", "sid=0a1b2c3d4e5f6a7b; HttpOnly"]] }]
      } }
    });
    scrub(&mut evidence);
    let text = evidence.to_string();
    for secret in [
      "sk_live",
      "correct horse",
      "PRIVATE KEY",
      "4f9a8b7c6d5e4f3a",
      "0a1b2c3d4e5f6a7b",
    ] {
      assert!(!text.contains(secret), "{secret} reached the model: {text}");
    }
    assert_eq!(
      evidence["config"]["headers"][1]["value"], "Bearer {{API_TOKEN}}",
      "names are kept"
    );
    assert_eq!(evidence["config"]["headers"][2]["value"], "application/json");
    assert_eq!(evidence["config"]["basicAuth"]["username"], "salama");
    assert_eq!(evidence["detail"]["exchange"]["request"]["headers"][1][1], "*/*");
  }
}
