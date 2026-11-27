use std::cell::OnceCell;
use std::sync::LazyLock;

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json_path::JsonPath;

/// Maximum compiled regexes or `JSONPath` queries kept in process-wide caches.
const PATTERN_CACHE_CAP: usize = 512;

static REGEX_CACHE: LazyLock<Mutex<FxHashMap<String, regex::Regex>>> = LazyLock::new(Mutex::default);
static JSON_PATH_CACHE: LazyLock<Mutex<FxHashMap<String, JsonPath>>> = LazyLock::new(Mutex::default);

fn cached_regex(pattern: &str) -> Option<regex::Regex> {
  if let Some(compiled) = REGEX_CACHE.lock().get(pattern) {
    return Some(compiled.clone());
  }
  let compiled = regex::Regex::new(pattern).ok()?;
  let mut cache = REGEX_CACHE.lock();
  if cache.len() >= PATTERN_CACHE_CAP {
    cache.clear();
  }
  cache.insert(pattern.to_owned(), compiled.clone());
  Some(compiled)
}

fn cached_json_path(path: &str) -> Option<JsonPath> {
  if let Some(compiled) = JSON_PATH_CACHE.lock().get(path) {
    return Some(compiled.clone());
  }
  let compiled = JsonPath::parse(path).ok()?;
  let mut cache = JSON_PATH_CACHE.lock();
  if cache.len() >= PATTERN_CACHE_CAP {
    cache.clear();
  }
  cache.insert(path.to_owned(), compiled.clone());
  Some(compiled)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Source {
  StatusCode,
  ResponseTime,
  Header,
  Body,
  JsonBody,
  CertExpiryDays,
  /// DNS: every answer's value, one per line.
  Records,
  /// DNS: how many answers came back.
  RecordCount,
  /// SSL: the certificate's issuer, as `CN=..., O=...`.
  CertIssuer,
  /// SSL: the certificate's subject.
  CertSubject,
  /// SSL: the names the certificate covers, one per line.
  CertNames,
  /// SSL: the negotiated protocol, such as `TLS 1.3`.
  TlsProtocol,
  /// TCP: what the server sent, as text.
  Response,
  /// TCP: what the server sent, as lowercase hex: `2b504f4e470d0a`.
  ResponseBytes,
  /// TCP: milliseconds to open the connection, after the name resolved.
  ConnectTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
  Equals,
  NotEquals,
  Contains,
  NotContains,
  LessThan,
  GreaterThan,
  Matches,
  IsEmpty,
  NotEmpty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Assertion {
  pub source: Source,
  /// Header name for `header`, `JSONPath` for `json_body`; unused otherwise.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub property: Option<String>,
  pub comparison: Comparison,
  #[serde(default)]
  pub target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssertionResult {
  #[serde(flatten)]
  pub assertion: Assertion,
  pub actual: Option<String>,
  pub passed: bool,
}

/// What an HTTP response offers to assertions.
#[derive(Debug, Default)]
pub struct Observed<'a> {
  pub status: u16,
  pub elapsed_ms: u64,
  /// Lowercased names.
  pub headers: &'a [(String, String)],
  pub body: &'a str,
  pub cert_expiry_days: Option<i64>,
  /// Lazily parsed JSON document so multiple `JsonBody` assertions parse the
  /// response body at most once.
  parsed_json: OnceCell<Option<serde_json::Value>>,
}

impl<'a> Observed<'a> {
  #[must_use]
  pub const fn new(
    status: u16,
    elapsed_ms: u64,
    headers: &'a [(String, String)],
    body: &'a str,
    cert_expiry_days: Option<i64>,
  ) -> Self {
    Self {
      status,
      elapsed_ms,
      headers,
      body,
      cert_expiry_days,
      parsed_json: OnceCell::new(),
    }
  }
}

#[derive(Debug, thiserror::Error)]
pub enum AssertionError {
  #[error("{0} needs a property")]
  MissingProperty(&'static str),
  #[error("invalid JSONPath {path}: {reason}")]
  JsonPath { path: String, reason: String },
  #[error("invalid regular expression {pattern}: {reason}")]
  Regex { pattern: String, reason: String },
}

impl std::fmt::Display for Source {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::StatusCode => "status code",
      Self::ResponseTime => "response time",
      Self::Header => "header",
      Self::Body => "body",
      Self::JsonBody => "JSON body",
      Self::CertExpiryDays => "days until the certificate expires",
      Self::Records => "records",
      Self::RecordCount => "record count",
      Self::CertIssuer => "certificate issuer",
      Self::CertSubject => "certificate subject",
      Self::CertNames => "certificate names",
      Self::TlsProtocol => "TLS protocol",
      Self::Response => "response",
      Self::ResponseBytes => "response bytes",
      Self::ConnectTime => "connect time",
    })
  }
}

impl std::fmt::Display for Comparison {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      Self::Equals => "equals",
      Self::NotEquals => "does not equal",
      Self::Contains => "contains",
      Self::NotContains => "does not contain",
      Self::LessThan => "is less than",
      Self::GreaterThan => "is greater than",
      Self::Matches => "matches",
      Self::IsEmpty => "is empty",
      Self::NotEmpty => "is not empty",
    })
  }
}

/// "status code is less than 400", "header content-type contains json".
impl std::fmt::Display for Assertion {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}", self.source)?;
    if let Some(property) = &self.property {
      write!(f, " {property}")?;
    }
    write!(f, " {}", self.comparison)?;
    if !matches!(self.comparison, Comparison::IsEmpty | Comparison::NotEmpty) {
      write!(f, " {}", self.target)?;
    }
    Ok(())
  }
}

impl Assertion {
  /// Rejects what can be rejected before anything runs.
  pub fn validate(&self) -> Result<(), AssertionError> {
    match self.source {
      Source::Header if self.property.as_deref().is_none_or(str::is_empty) => {
        return Err(AssertionError::MissingProperty("header"));
      },
      Source::JsonBody => {
        let path = self.property.as_deref().unwrap_or("$");
        JsonPath::parse(path).map_err(|e| AssertionError::JsonPath {
          path: path.to_owned(),
          reason: e.to_string(),
        })?;
      },
      _ => {},
    }
    // A target naming a variable is a pattern only once the run fills it in.
    if self.comparison == Comparison::Matches && !self.target.contains("{{") {
      regex::Regex::new(&self.target).map_err(|e| AssertionError::Regex {
        pattern: self.target.clone(),
        reason: e.to_string(),
      })?;
    }
    Ok(())
  }

  #[must_use]
  pub fn evaluate(&self, observed: &Observed<'_>) -> AssertionResult {
    self.evaluate_with(|source, property| observed.value(source, property))
  }

  /// Judges the assertion against whatever `lookup` reads for a source and
  /// property; each kind of check supplies its own.
  #[must_use]
  pub fn evaluate_with(&self, lookup: impl Fn(Source, Option<&str>) -> Option<String>) -> AssertionResult {
    let actual = lookup(self.source, self.property.as_deref());
    // Plain HTTP has no certificate to expire, so there is nothing to fail.
    if self.source == Source::CertExpiryDays && actual.is_none() {
      return AssertionResult {
        assertion: self.clone(),
        actual,
        passed: true,
      };
    }
    let passed = compare(self.comparison, actual.as_deref(), &self.target);
    AssertionResult {
      assertion: self.clone(),
      actual,
      passed,
    }
  }
}

impl Observed<'_> {
  /// What an HTTP response holds for `source`; `None` for what it cannot say.
  #[must_use]
  pub fn value(&self, source: Source, property: Option<&str>) -> Option<String> {
    match source {
      Source::StatusCode => Some(self.status.to_string()),
      Source::ResponseTime => Some(self.elapsed_ms.to_string()),
      Source::CertExpiryDays => self.cert_expiry_days.map(|days| days.to_string()),
      Source::Body => Some(self.body.to_owned()),
      Source::Header => {
        let name = property?;
        self
          .headers
          .iter()
          .find(|(key, _)| key.eq_ignore_ascii_case(name))
          .map(|(_, value)| value.clone())
      },
      Source::JsonBody => {
        let path = cached_json_path(property.unwrap_or("$"))?;
        let document = self
          .parsed_json
          .get_or_init(|| serde_json::from_str(self.body).ok())
          .as_ref()?;
        query_json(document, &path)
      },
      Source::Records
      | Source::RecordCount
      | Source::CertIssuer
      | Source::CertSubject
      | Source::CertNames
      | Source::TlsProtocol
      | Source::Response
      | Source::ResponseBytes
      | Source::ConnectTime => None,
    }
  }
}

fn query_json(document: &serde_json::Value, path: &JsonPath) -> Option<String> {
  let found = path.query(document).first()?;
  Some(match found {
    serde_json::Value::String(text) => text.clone(),
    other => other.to_string(),
  })
}

/// The first match of a `JSONPath` in a JSON document, strings unquoted.
#[must_use]
pub fn json_value(body: &str, path: Option<&str>) -> Option<String> {
  let path = cached_json_path(path.unwrap_or("$"))?;
  let document: serde_json::Value = serde_json::from_str(body).ok()?;
  query_json(&document, &path)
}

fn compare(comparison: Comparison, actual: Option<&str>, target: &str) -> bool {
  let numeric = || Some((actual?.trim().parse::<f64>().ok()?, target.trim().parse::<f64>().ok()?));
  match comparison {
    Comparison::IsEmpty => actual.is_none_or(str::is_empty),
    Comparison::NotEmpty => actual.is_some_and(|value| !value.is_empty()),
    Comparison::Equals => match numeric() {
      Some((a, b)) => (a - b).abs() < f64::EPSILON,
      None => actual == Some(target),
    },
    Comparison::NotEquals => !compare(Comparison::Equals, actual, target),
    Comparison::Contains => actual.is_some_and(|value| value.contains(target)),
    Comparison::NotContains => !actual.is_some_and(|value| value.contains(target)),
    Comparison::LessThan => numeric().is_some_and(|(a, b)| a < b),
    Comparison::GreaterThan => numeric().is_some_and(|(a, b)| a > b),
    Comparison::Matches => {
      actual.is_some_and(|value| cached_regex(target).is_some_and(|pattern| pattern.is_match(value)))
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn assertion(source: Source, property: Option<&str>, comparison: Comparison, target: &str) -> Assertion {
    Assertion {
      source,
      property: property.map(str::to_owned),
      comparison,
      target: target.to_owned(),
    }
  }

  #[test]
  fn judges_each_source() {
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let observed = Observed::new(
      200,
      120,
      &headers,
      r#"{"user":{"name":"acme","roles":["admin"]},"count":3}"#,
      Some(40),
    );
    let cases = [
      (assertion(Source::StatusCode, None, Comparison::Equals, "200"), true),
      (
        assertion(Source::ResponseTime, None, Comparison::LessThan, "100"),
        false,
      ),
      (
        assertion(Source::Header, Some("Content-Type"), Comparison::Contains, "json"),
        true,
      ),
      (
        assertion(Source::JsonBody, Some("$.user.name"), Comparison::Equals, "acme"),
        true,
      ),
      (
        assertion(Source::JsonBody, Some("$.count"), Comparison::GreaterThan, "2"),
        true,
      ),
      (
        assertion(Source::JsonBody, Some("$.missing"), Comparison::IsEmpty, ""),
        true,
      ),
      (
        assertion(Source::Body, None, Comparison::Matches, r#""roles":\["\w+"\]"#),
        true,
      ),
      (
        assertion(Source::CertExpiryDays, None, Comparison::GreaterThan, "14"),
        true,
      ),
    ];
    for (assertion, expected) in cases {
      assertion.validate().unwrap();
      assert_eq!(assertion.evaluate(&observed).passed, expected, "{assertion:?}");
    }
  }

  #[test]
  fn describes_itself_in_words() {
    let a = assertion(Source::Header, Some("content-type"), Comparison::Contains, "json");
    assert_eq!(a.to_string(), "header content-type contains json");
    let b = assertion(Source::Body, None, Comparison::NotEmpty, "");
    assert_eq!(b.to_string(), "body is not empty");
  }

  #[test]
  fn certificate_checks_skip_plain_http() {
    let a = assertion(Source::CertExpiryDays, None, Comparison::GreaterThan, "14");
    assert!(a.evaluate(&Observed::default()).passed);
  }

  #[test]
  fn rejects_bad_definitions() {
    assert!(
      assertion(Source::Header, None, Comparison::Equals, "x")
        .validate()
        .is_err()
    );
    assert!(
      assertion(Source::JsonBody, Some("$[?"), Comparison::Equals, "x")
        .validate()
        .is_err()
    );
    assert!(
      assertion(Source::Body, None, Comparison::Matches, "(")
        .validate()
        .is_err()
    );
  }
}
