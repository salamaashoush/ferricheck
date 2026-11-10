//! Multistep API checks: HTTP requests in order, each judged like an HTTP
//! check, with values taken from one response filled into later requests as
//! `{{NAME}}`. The run stops at the first step that fails.

use std::time::{Duration, Instant};

use ferricheck_core::assertion::Observed;
use ferricheck_core::detail::ApiStepResult;
use ferricheck_core::protocol::{EnvVar, RunDetail};
use ferricheck_core::{HttpConfig, MultistepConfig, TraceContext};
use ferricheck_core::{RunStatus, Source};

use crate::exec::http::{self, Response, elapsed_ms};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

fn take(response: &Response, source: Source, property: Option<&str>) -> Option<String> {
  let body = String::from_utf8_lossy(&response.body);
  Observed {
    status: response.status,
    elapsed_ms: u64::from(response.elapsed_ms),
    headers: &response.headers,
    body: &body,
    cert_expiry_days: None,
  }
  .value(source, property)
}

pub async fn run(
  config: &MultistepConfig,
  secrets: &Secrets,
  timeout: Duration,
  ctx: &Context,
  trace: Option<&TraceContext>,
) -> Outcome {
  let started = Instant::now();
  let mut vars: Vec<EnvVar> = secrets.vars().to_vec();
  let mut steps = Vec::with_capacity(config.steps.len());
  let mut failure: Option<(RunStatus, String)> = None;
  for (index, step) in config.steps.iter().enumerate() {
    let label = format!("Step {}, {}", index + 1, step.name);
    let Some(remaining) = timeout.checked_sub(started.elapsed()).filter(|left| !left.is_zero()) else {
      failure = Some((
        RunStatus::Failed,
        format!("{label}: the check ran out of time before it started"),
      ));
      break;
    };
    // Values earlier steps took are filled in, and redacted when secret.
    let scope = Secrets::new(vars.clone());
    let request = HttpConfig {
      tls: step.request.tls.over(&config.tls),
      ..step.request.clone()
    };
    let (outcome, response) = http::run_raw(&request, &scope, remaining, ctx, trace).await;
    let mut status = outcome.status;
    let mut error = outcome.error;
    let mut extracted = Vec::new();
    if !status.is_failure()
      && let Some(response) = &response
    {
      for extract in &step.extract {
        let Some(value) = take(response, extract.source, extract.property.as_deref()) else {
          status = RunStatus::Failed;
          error = Some(format!(
            "Could not take {} from the response's {}{}",
            extract.name,
            extract.source,
            extract.property.as_deref().map(|p| format!(" {p}")).unwrap_or_default()
          ));
          break;
        };
        vars.push(EnvVar {
          name: extract.name.clone(),
          value,
          secret: extract.secret,
        });
        extracted.push(extract.name.clone());
      }
    }
    if status.is_failure() {
      failure = Some((
        status,
        format!("{label}: {}", error.clone().unwrap_or_else(|| "failed".to_owned())),
      ));
    }
    steps.push(ApiStepResult {
      name: step.name.clone(),
      status,
      duration_ms: outcome.duration_ms,
      error,
      assertions: outcome.detail.assertions,
      exchange: outcome.detail.exchange,
      response: outcome.detail.response,
      extracted,
    });
    if failure.is_some() {
      break;
    }
  }
  let elapsed = elapsed_ms(started);
  // A step's response can hold the value it hands on, written before that
  // value was known to be secret; redact every step with all of them.
  let all = Secrets::new(vars);
  let steps = redact_steps(&steps, &all);
  let detail = RunDetail {
    api_steps: steps,
    ..RunDetail::default()
  };
  match failure {
    Some((status, message)) => Outcome {
      status,
      duration_ms: elapsed,
      error: Some(all.redact(&message)),
      cause: None,
      detail,
      files: Vec::new(),
      results: None,
    },
    None => Outcome::passed(elapsed, detail),
  }
}

/// Every string in the steps' results redacted where it sits, so a secret
/// that also matches inside a number or the JSON around it changes nothing
/// but the strings. Results that will not round-trip are not reported.
fn redact_steps(steps: &[ApiStepResult], secrets: &Secrets) -> Vec<ApiStepResult> {
  let Ok(mut value) = serde_json::to_value(steps) else {
    return Vec::new();
  };
  secrets.redactor().redact_json(&mut value);
  serde_json::from_value(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_secret_inside_a_number_leaves_the_results_whole_and_redacted() {
    let secrets = Secrets::new(vec![ferricheck_core::protocol::EnvVar {
      name: "PIN".into(),
      value: "1234".into(),
      secret: true,
    }]);
    let steps: Vec<ApiStepResult> = serde_json::from_value(serde_json::json!([{
      "name": "login", "status": "failed", "durationMs": 12345, "error": "pin 1234 refused",
    }]))
    .unwrap();
    let redacted = redact_steps(&steps, &secrets);
    assert_eq!(redacted.len(), 1);
    assert_eq!(redacted[0].duration_ms, 12345);
    assert_eq!(redacted[0].error.as_deref(), Some("pin <secret>PIN</secret> refused"));
  }
}
