//! Multistep API checks: HTTP requests in order, each judged like an HTTP
//! check, with values taken from one response filled into later requests as
//! `{{NAME}}`. The run stops at the first step that fails.

use std::time::{Duration, Instant};

use ferricheck_core::RunStatus;
use ferricheck_core::assertion::Observed;
use ferricheck_core::detail::ApiStepResult;
use ferricheck_core::protocol::{EnvVar, RunDetail};
use ferricheck_core::{HttpConfig, MultistepConfig, TraceContext};

use crate::exec::http::{self, elapsed_ms};
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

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
      && !step.extract.is_empty()
    {
      // Decode UTF-8 and parse JSON at most once across all extractions for this step.
      let body = String::from_utf8_lossy(&response.body);
      let observed = Observed::new(
        response.status,
        u64::from(response.elapsed_ms),
        &response.headers,
        &body,
        None,
      )
      .with_timings(&response.timings);
      for extract in &step.extract {
        let Some(value) = observed.value(extract.source, extract.property.as_deref()) else {
          status = RunStatus::Failed;
          error = Some(format!(
            "Could not take {} from the response's {}{}",
            extract.name,
            extract.source,
            extract.property.as_deref().map_or_default(|p| format!(" {p}"))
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

  #[tokio::test]
  async fn multistep_signs_allowlisted_steps_and_strips_non_allowlisted_steps() {
    use chrono::Utc;
    use ferricheck_core::bot_auth::{
      BotAuthSignerConfig, HEADER_SIGNATURE, HEADER_SIGNATURE_AGENT, HEADER_SIGNATURE_INPUT, verify_request_signature,
    };
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    async fn capture_server() -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
      let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
      let port = listener.local_addr().unwrap().port();
      let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
      tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
          let mut buf = Vec::new();
          let mut chunk = [0u8; 1024];
          while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
              break;
            }
            buf.extend_from_slice(&chunk[..n]);
          }
          let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
          let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
            .await;
        }
      });
      (port, rx)
    }

    fn header_value(head: &str, name: &str) -> Option<String> {
      head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
      })
    }

    let (allowed_port, mut allowed_rx) = capture_server().await;
    let (other_port, mut other_rx) = capture_server().await;

    let (bot_auth, jwk) = BotAuthSignerConfig::generate(
      "https://monitor.ferricheck.example/.well-known/http-message-signatures-directory",
      vec![format!("http://127.0.0.1:{allowed_port}")],
    );
    let ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none()).with_bot_auth(Some(bot_auth));

    let config: MultistepConfig = serde_json::from_value(serde_json::json!({
      "steps": [
        { "name": "auth", "url": format!("http://127.0.0.1:{allowed_port}/step1") },
        { "name": "external", "url": format!("http://127.0.0.1:{other_port}/step2") }
      ]
    }))
    .unwrap();

    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx, None).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert_eq!(outcome.detail.api_steps.len(), 2);

    let step1_head = allowed_rx.recv().await.unwrap();
    let agent = header_value(&step1_head, HEADER_SIGNATURE_AGENT).expect("step1 Signature-Agent");
    let input = header_value(&step1_head, HEADER_SIGNATURE_INPUT).expect("step1 Signature-Input");
    let sig = header_value(&step1_head, HEADER_SIGNATURE).expect("step1 Signature");
    verify_request_signature(
      &url::Url::parse(&format!("http://127.0.0.1:{allowed_port}/step1")).unwrap(),
      &agent,
      &input,
      &sig,
      &[jwk],
      Utc::now().timestamp(),
    )
    .expect("step 1 signature verifies");

    let step2_head = other_rx.recv().await.unwrap();
    assert!(
      header_value(&step2_head, HEADER_SIGNATURE_AGENT).is_none(),
      "{step2_head}"
    );
    assert!(
      header_value(&step2_head, HEADER_SIGNATURE_INPUT).is_none(),
      "{step2_head}"
    );
    assert!(header_value(&step2_head, HEADER_SIGNATURE).is_none(), "{step2_head}");
  }

  #[tokio::test]
  async fn multistep_evaluates_timing_and_json_schema_assertions() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
          let n = stream.read(&mut chunk).await.unwrap_or(0);
          if n == 0 {
            break;
          }
          buf.extend_from_slice(&chunk[..n]);
        }
        let body = r#"{"token":"tok_123","ok":true}"#;
        let resp = format!(
          "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
      }
    });

    let ctx = crate::exec::testing::ctx(true, crate::exec::net::Proxies::none());
    let config: MultistepConfig = serde_json::from_value(serde_json::json!({
      "steps": [
        {
          "name": "login",
          "url": format!("http://127.0.0.1:{port}/login"),
          "assertions": [
            { "source": "timing_ttfb", "comparison": "less_than", "target": "5000" },
            { "source": "body", "comparison": "matches_schema", "target": r#"{"type":"object","required":["token","ok"],"properties":{"token":{"type":"string"},"ok":{"const":true}}}"# }
          ],
          "extract": [
            { "name": "TOKEN", "source": "json_body", "property": "$.token" }
          ]
        }
      ]
    }))
    .unwrap();

    let outcome = run(&config, &Secrets::default(), Duration::from_secs(5), &ctx, None).await;
    assert_eq!(outcome.status, RunStatus::Passed, "{:?}", outcome.error);
    assert_eq!(outcome.detail.api_steps.len(), 1);
    assert_eq!(outcome.detail.api_steps[0].assertions.len(), 2);
    assert!(outcome.detail.api_steps[0].assertions.iter().all(|a| a.passed));
  }
}
