//! The Stripe API as ferricheck calls it: form-encoded requests under one
//! pinned API version, and failures sorted by what to do about them.

use std::time::Duration;

use reqwest::header::HeaderMap;
use serde_json::Value;

/// Pinned so that responses keep one shape whatever the account's default
/// is: the current period is read from the subscription's items, and
/// subscriptions Checkout makes bill in flexible mode, which rates usage
/// recorded before a plan change at the price it was used under.
pub const API_VERSION: &str = "2025-09-30.clover";

#[derive(Clone)]
pub struct Stripe {
  http: reqwest::Client,
  base: String,
  key: String,
}

impl std::fmt::Debug for Stripe {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Stripe")
      .field("base", &self.base)
      .finish_non_exhaustive()
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
  /// Answered 429. `reason` is `Stripe-Rate-Limited-Reason`, absent for a
  /// lock timeout; `retry_after` is `Retry-After` when Stripe sent one.
  Limited {
    reason: Option<String>,
    retry_after: Option<Duration>,
  },
  /// The outcome is unknown or will differ next time: the connection
  /// failed, Stripe answered 5xx or 409, or said `Stripe-Should-Retry: true`.
  Transient {
    message: String,
    /// Stripe answered from what it kept for this idempotency key, so the
    /// same key will get the same answer again.
    replayed: bool,
  },
  /// Stripe refused the request and would refuse it again.
  Refused {
    status: u16,
    code: Option<String>,
    message: String,
  },
}

impl std::fmt::Display for Failure {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Limited { reason, .. } => write!(
        f,
        "Stripe is limiting requests ({})",
        reason.as_deref().unwrap_or("lock timeout")
      ),
      Self::Transient { message, .. } | Self::Refused { message, .. } => f.write_str(message),
    }
  }
}

impl From<Failure> for crate::error::ApiError {
  fn from(failure: Failure) -> Self {
    Self::Unavailable(format!("billing: {failure}"))
  }
}

impl Stripe {
  #[must_use]
  pub fn new(http: reqwest::Client, base: &url::Url, key: String) -> Self {
    Self {
      http,
      base: base.as_str().trim_end_matches('/').to_owned(),
      key,
    }
  }

  /// `path` carries its own query, already encoded.
  pub async fn get(&self, path: &str) -> Result<Value, Failure> {
    self.send(self.http.get(format!("{}/v1/{path}", self.base))).await
  }

  pub async fn delete(&self, path: &str) -> Result<Value, Failure> {
    self.send(self.http.delete(format!("{}/v1/{path}", self.base))).await
  }

  /// `idempotency_key` makes a retry of the same request answer what the
  /// first did rather than act twice.
  pub async fn post(
    &self,
    path: &str,
    form: &[(&str, String)],
    idempotency_key: Option<&str>,
  ) -> Result<Value, Failure> {
    let mut request = self.http.post(format!("{}/v1/{path}", self.base)).form(form);
    if let Some(key) = idempotency_key {
      request = request.header("Idempotency-Key", key);
    }
    self.send(request).await
  }

  async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, Failure> {
    let response = request
      .bearer_auth(&self.key)
      .header("Stripe-Version", API_VERSION)
      .send()
      .await
      .map_err(|error| Failure::Transient {
        message: format!("Stripe could not be reached: {error}"),
        replayed: false,
      })?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.json::<Value>().await;
    if status.is_success() {
      return body.map_err(|error| Failure::Transient {
        message: format!("Stripe's answer could not be read: {error}"),
        replayed: false,
      });
    }
    Err(classify(status.as_u16(), &headers, body.ok().as_ref()))
  }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
  headers.get(name).and_then(|value| value.to_str().ok())
}

/// Sorts a failed response by Stripe's own guidance: the status, the
/// `Stripe-Should-Retry` header where it is sent, and for 429 the reason
/// and delay it names.
#[must_use]
pub fn classify(status: u16, headers: &HeaderMap, body: Option<&Value>) -> Failure {
  let error = body.map(|body| &body["error"]);
  let message = error
    .and_then(|error| error["message"].as_str())
    .map_or_else(|| format!("Stripe answered {status}"), str::to_owned);
  if status == 429 {
    return Failure::Limited {
      reason: header(headers, "stripe-rate-limited-reason").map(str::to_owned),
      retry_after: header(headers, "retry-after")
        .and_then(|seconds| seconds.trim().parse::<u64>().ok())
        .map(Duration::from_secs),
    };
  }
  let retry = match header(headers, "stripe-should-retry") {
    Some("true") => true,
    Some("false") => false,
    _ => status >= 500 || status == 409,
  };
  if retry {
    Failure::Transient {
      message,
      replayed: header(headers, "idempotent-replayed") == Some("true"),
    }
  } else {
    Failure::Refused {
      status,
      code: error.and_then(|error| error["code"].as_str()).map(str::to_owned),
      message,
    }
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    pairs
      .iter()
      .map(|(name, value)| {
        (
          reqwest::header::HeaderName::from_static(name),
          reqwest::header::HeaderValue::from_static(value),
        )
      })
      .collect()
  }

  #[test]
  fn failures_follow_stripes_guidance() {
    assert_eq!(
      classify(
        429,
        &headers(&[("stripe-rate-limited-reason", "global-rate"), ("retry-after", "7")]),
        None
      ),
      Failure::Limited {
        reason: Some("global-rate".to_owned()),
        retry_after: Some(Duration::from_secs(7)),
      }
    );
    assert_eq!(
      classify(429, &HeaderMap::new(), None),
      Failure::Limited {
        reason: None,
        retry_after: None,
      },
      "a lock timeout names no reason"
    );
    assert!(matches!(
      classify(500, &headers(&[("idempotent-replayed", "true")]), None),
      Failure::Transient { replayed: true, .. }
    ));
    assert!(matches!(
      classify(409, &HeaderMap::new(), None),
      Failure::Transient { replayed: false, .. }
    ));
    assert!(matches!(
      classify(400, &headers(&[("stripe-should-retry", "true")]), None),
      Failure::Transient { .. }
    ));
    assert!(
      matches!(
        classify(500, &headers(&[("stripe-should-retry", "false")]), None),
        Failure::Refused { status: 500, .. }
      ),
      "Stripe's own word outranks the status"
    );
    let body = json!({ "error": { "code": "resource_missing", "message": "No such customer: 'cus_1'" } });
    assert_eq!(
      classify(400, &HeaderMap::new(), Some(&body)),
      Failure::Refused {
        status: 400,
        code: Some("resource_missing".to_owned()),
        message: "No such customer: 'cus_1'".to_owned(),
      }
    );
  }
}
