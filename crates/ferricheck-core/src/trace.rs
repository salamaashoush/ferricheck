//! W3C Trace Context for check traffic, so a run can be found in the
//! customer's own tracing backend. <https://www.w3.org/TR/trace-context/>

use serde::{Deserialize, Serialize};

/// The trace a run's requests belong to. The control plane picks fresh ids
/// for every job; `span_id` stands for the run itself, so the target's own
/// spans become its children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TraceContext {
  /// 32 lowercase hex digits.
  pub trace_id: String,
  /// 16 lowercase hex digits.
  pub span_id: String,
  /// Sent as `tracestate` when set.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub state: Option<String>,
}

impl TraceContext {
  /// The `traceparent` header: version 00, sampled.
  #[must_use]
  pub fn traceparent(&self) -> String {
    format!("00-{}-{}-01", self.trace_id, self.span_id)
  }

  /// Both ids have the length and digits the header needs and are not all
  /// zeros, which the specification reserves as invalid.
  #[must_use]
  pub fn is_valid(&self) -> bool {
    let hex = |id: &str, len: usize| {
      id.len() == len && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && id.bytes().any(|b| b != b'0')
    };
    hex(&self.trace_id, 32) && hex(&self.span_id, 16) && self.state.as_deref().is_none_or(|s| valid_state(s).is_ok())
  }
}

/// A `tracestate` value: up to 32 comma-separated `key=value` members, 512
/// characters at most.
pub fn valid_state(state: &str) -> Result<(), String> {
  if state.len() > 512 {
    return Err("tracestate is at most 512 characters".to_owned());
  }
  let members: Vec<&str> = state.split(',').map(str::trim).filter(|m| !m.is_empty()).collect();
  if members.is_empty() || members.len() > 32 {
    return Err("tracestate holds between 1 and 32 key=value members".to_owned());
  }
  for member in members {
    let Some((key, value)) = member.split_once('=') else {
      return Err(format!("`{member}` is not key=value"));
    };
    let key_ok = !key.is_empty()
      && key.len() <= 256
      && key.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
      && key
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-*/@".contains(&b));
    let value_ok = !value.is_empty()
      && value.len() <= 256
      && value
        .bytes()
        .all(|b| (0x20..=0x7e).contains(&b) && b != b',' && b != b'=')
      && !value.ends_with(' ');
    if !key_ok || !value_ok {
      return Err(format!(
        "`{member}` is not a tracestate member: keys are lowercase letters, digits and _-*/@, values printable without , or ="
      ));
    }
  }
  Ok(())
}

/// The link a trace URL template makes for a trace: `{traceId}` replaced.
#[must_use]
pub fn trace_url(template: &str, trace_id: &str) -> String {
  template.replace("{traceId}", trace_id)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn formats_and_checks_the_header() {
    let context = TraceContext {
      trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
      span_id: "00f067aa0ba902b7".into(),
      state: Some("ferricheck=run".into()),
    };
    assert!(context.is_valid());
    assert_eq!(
      context.traceparent(),
      "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    );
    let zeros = TraceContext {
      trace_id: "0".repeat(32),
      ..context.clone()
    };
    assert!(!zeros.is_valid());
    let upper = TraceContext {
      span_id: "00F067AA0BA902B7".into(),
      ..context
    };
    assert!(!upper.is_valid());
  }

  #[test]
  fn validates_tracestate() {
    assert!(valid_state("ferricheck=1,vendor@acme=abc").is_ok());
    assert!(valid_state("Upper=1").is_err());
    assert!(valid_state("novalue").is_err());
    assert!(valid_state("a=b,c").is_err());
    assert_eq!(
      trace_url("https://tracing.example.com/trace/{traceId}", "abc"),
      "https://tracing.example.com/trace/abc"
    );
  }
}
