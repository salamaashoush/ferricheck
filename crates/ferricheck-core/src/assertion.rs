use std::cell::OnceCell;
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json_path::JsonPath;

use crate::protocol::Timings;

/// Maximum compiled regexes, `JSONPath` queries, or JSON Schemas kept in process-wide caches.
const PATTERN_CACHE_CAP: usize = 512;
/// Maximum byte length allowed for a JSON Schema assertion target (64 KiB).
const MAX_SCHEMA_BYTES: usize = 64 * 1024;
/// Maximum compiled regex size (in bytes) inside JSON Schema `pattern` / `patternProperties`.
const MAX_SCHEMA_REGEX_SIZE: usize = 256 * 1024;

static REGEX_CACHE: LazyLock<Mutex<FxHashMap<String, regex::Regex>>> = LazyLock::new(Mutex::default);
static JSON_PATH_CACHE: LazyLock<Mutex<FxHashMap<String, JsonPath>>> = LazyLock::new(Mutex::default);
static SCHEMA_CACHE: LazyLock<Mutex<FxHashMap<String, Arc<jsonschema::Validator>>>> = LazyLock::new(Mutex::default);

fn compile_schema(schema_text: &str) -> Result<jsonschema::Validator, String> {
  if schema_text.len() > MAX_SCHEMA_BYTES {
    return Err(format!("schema exceeds maximum size of {MAX_SCHEMA_BYTES} bytes"));
  }
  let schema: serde_json::Value = serde_json::from_str(schema_text).map_err(|e| e.to_string())?;
  jsonschema::options()
    .with_pattern_options(
      jsonschema::PatternOptions::regex()
        .size_limit(MAX_SCHEMA_REGEX_SIZE)
        .dfa_size_limit(MAX_SCHEMA_REGEX_SIZE),
    )
    .build(&schema)
    .map_err(|e| e.to_string())
}

fn cached_schema(schema_text: &str) -> Option<Arc<jsonschema::Validator>> {
  if schema_text.len() > MAX_SCHEMA_BYTES {
    return None;
  }
  if let Some(compiled) = SCHEMA_CACHE.lock().get(schema_text) {
    return Some(Arc::clone(compiled));
  }
  let compiled = Arc::new(compile_schema(schema_text).ok()?);
  let mut cache = SCHEMA_CACHE.lock();
  if cache.len() >= PATTERN_CACHE_CAP {
    cache.clear();
  }
  cache.insert(schema_text.to_owned(), Arc::clone(&compiled));
  Some(compiled)
}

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
  /// HTTP: milliseconds spent resolving DNS.
  #[serde(alias = "timingDns")]
  TimingDns,
  /// HTTP: milliseconds spent opening the TCP connection.
  #[serde(alias = "timingConnect")]
  TimingConnect,
  /// HTTP: milliseconds spent completing the TLS handshake.
  #[serde(alias = "timingTls")]
  TimingTls,
  /// HTTP: milliseconds until the first response byte arrived (TTFB).
  #[serde(alias = "timingTtfb")]
  TimingTtfb,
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
  #[serde(alias = "matchesSchema")]
  MatchesSchema,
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
  /// Optional per-phase HTTP timings (DNS, TCP connect, TLS handshake, TTFB).
  pub timings: Option<&'a Timings>,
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
      timings: None,
      parsed_json: OnceCell::new(),
    }
  }

  /// Attaches per-phase HTTP timings so `timing_dns`, `timing_connect`,
  /// `timing_tls`, and `timing_ttfb` assertions can read them.
  #[must_use]
  pub const fn with_timings(mut self, timings: &'a Timings) -> Self {
    self.timings = Some(timings);
    self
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
  #[error("invalid JSON Schema: {reason}")]
  JsonSchema { reason: String },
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
      Self::TimingDns => "DNS timing",
      Self::TimingConnect => "connect timing",
      Self::TimingTls => "TLS timing",
      Self::TimingTtfb => "TTFB timing",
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
      Self::MatchesSchema => "matches schema",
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
    if self.comparison == Comparison::MatchesSchema {
      if self.target.len() > MAX_SCHEMA_BYTES {
        return Err(AssertionError::JsonSchema {
          reason: format!("schema exceeds maximum size of {MAX_SCHEMA_BYTES} bytes"),
        });
      }
      if !self.target.contains("{{") {
        compile_schema(&self.target).map_err(|reason| AssertionError::JsonSchema { reason })?;
      }
    }
    Ok(())
  }

  #[must_use]
  pub fn evaluate(&self, observed: &Observed<'_>) -> AssertionResult {
    if self.comparison == Comparison::MatchesSchema && matches!(self.source, Source::Body | Source::JsonBody) {
      let actual = observed.value(self.source, self.property.as_deref());
      let node = match self.source {
        Source::Body => observed.parsed_document(),
        Source::JsonBody => observed.json_node(self.property.as_deref()),
        _ => None,
      };
      let passed = node.is_some_and(|value| validate_json_value(value, &self.target));
      return AssertionResult {
        assertion: self.clone(),
        actual,
        passed,
      };
    }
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
  fn parsed_document(&self) -> Option<&serde_json::Value> {
    self
      .parsed_json
      .get_or_init(|| serde_json::from_str(self.body).ok())
      .as_ref()
  }

  fn json_node(&self, property: Option<&str>) -> Option<&serde_json::Value> {
    let path = cached_json_path(property.unwrap_or("$"))?;
    let document = self.parsed_document()?;
    path.query(document).first()
  }

  /// What an HTTP response holds for `source`; `None` for what it cannot say.
  #[must_use]
  pub fn value(&self, source: Source, property: Option<&str>) -> Option<String> {
    match source {
      Source::StatusCode => Some(self.status.to_string()),
      Source::ResponseTime => Some(self.elapsed_ms.to_string()),
      Source::TimingDns => self.timings.and_then(|t| t.dns).map(|ms| ms.to_string()),
      Source::TimingConnect => self.timings.and_then(|t| t.connect).map(|ms| ms.to_string()),
      Source::TimingTls => self.timings.and_then(|t| t.tls).map(|ms| ms.to_string()),
      Source::TimingTtfb => self.timings.and_then(|t| t.first_byte).map(|ms| ms.to_string()),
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
        let found = self.json_node(property)?;
        Some(match found {
          serde_json::Value::String(text) => text.clone(),
          other => other.to_string(),
        })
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

fn validate_json_value(value: &serde_json::Value, schema_text: &str) -> bool {
  cached_schema(schema_text).is_some_and(|validator| validator.is_valid(value))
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
    Comparison::MatchesSchema => actual.is_some_and(|value| {
      serde_json::from_str::<serde_json::Value>(value).is_ok_and(|parsed| validate_json_value(&parsed, target))
    }),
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
    assert!(
      assertion(Source::Body, None, Comparison::MatchesSchema, "{not json")
        .validate()
        .is_err()
    );
    assert!(
      assertion(Source::Body, None, Comparison::MatchesSchema, r#"{"type": 123}"#)
        .validate()
        .is_err()
    );
  }

  #[test]
  fn evaluates_http_timing_phase_assertions() {
    let timings = Timings {
      dns: Some(12),
      connect: Some(25),
      tls: Some(40),
      first_byte: Some(85),
      download: Some(10),
      total: 172,
    };
    let observed = Observed::new(200, 172, &[], "ok", None).with_timings(&timings);

    let cases = [
      (
        assertion(Source::TimingDns, None, Comparison::LessThan, "20"),
        true,
        Some("12"),
      ),
      (
        assertion(Source::TimingDns, None, Comparison::GreaterThan, "20"),
        false,
        Some("12"),
      ),
      (
        assertion(Source::TimingConnect, None, Comparison::LessThan, "50"),
        true,
        Some("25"),
      ),
      (
        assertion(Source::TimingTls, None, Comparison::LessThan, "45"),
        true,
        Some("40"),
      ),
      (
        assertion(Source::TimingTls, None, Comparison::LessThan, "30"),
        false,
        Some("40"),
      ),
      (
        assertion(Source::TimingTtfb, None, Comparison::LessThan, "100"),
        true,
        Some("85"),
      ),
      (
        assertion(Source::TimingTtfb, None, Comparison::Equals, "85"),
        true,
        Some("85"),
      ),
    ];
    for (a, expected_pass, expected_actual) in cases {
      a.validate().unwrap();
      let result = a.evaluate(&observed);
      assert_eq!(result.passed, expected_pass, "{a:?}");
      assert_eq!(result.actual.as_deref(), expected_actual, "{a:?}");
    }

    // Missing TLS timing (plain HTTP) yields None and fails LessThan cleanly.
    let plain_timings = Timings {
      dns: Some(5),
      connect: Some(10),
      tls: None,
      first_byte: Some(30),
      download: Some(2),
      total: 47,
    };
    let plain = Observed::new(200, 47, &[], "ok", None).with_timings(&plain_timings);
    let tls_check = assertion(Source::TimingTls, None, Comparison::LessThan, "100").evaluate(&plain);
    assert!(!tls_check.passed);
    assert_eq!(tls_check.actual, None);

    // CamelCase aliases deserialize cleanly alongside canonical snake_case.
    for (raw, expected) in [
      ("\"timingDns\"", Source::TimingDns),
      ("\"timing_dns\"", Source::TimingDns),
      ("\"timingConnect\"", Source::TimingConnect),
      ("\"timing_connect\"", Source::TimingConnect),
      ("\"timingTls\"", Source::TimingTls),
      ("\"timing_tls\"", Source::TimingTls),
      ("\"timingTtfb\"", Source::TimingTtfb),
      ("\"timing_ttfb\"", Source::TimingTtfb),
    ] {
      assert_eq!(serde_json::from_str::<Source>(raw).unwrap(), expected);
    }
  }

  #[test]
  fn evaluates_json_schema_assertions_cleanly() {
    let schema = r#"{
      "type": "object",
      "required": ["user", "count"],
      "properties": {
        "user": {
          "type": "object",
          "required": ["name"],
          "properties": {
            "name": { "type": "string", "minLength": 2 }
          }
        },
        "count": { "type": "integer", "minimum": 1 }
      }
    }"#;
    let body = r#"{"user":{"name":"acme"},"count":3}"#;
    let observed = Observed::new(200, 50, &[], body, None);

    // Valid body against schema.
    let valid_body = assertion(Source::Body, None, Comparison::MatchesSchema, schema);
    valid_body.validate().unwrap();
    assert!(valid_body.evaluate(&observed).passed);

    // Invalid body against schema (count is 0 < minimum 1).
    let bad_body = Observed::new(200, 50, &[], r#"{"user":{"name":"acme"},"count":0}"#, None);
    assert!(!valid_body.evaluate(&bad_body).passed);

    // Non-JSON body fails cleanly without panicking.
    let non_json = Observed::new(200, 50, &[], "<html>error</html>", None);
    assert!(!valid_body.evaluate(&non_json).passed);

    // JsonBody sub-document & primitive string validation.
    let sub_schema = r#"{"type":"string","minLength":3}"#;
    let json_body_ok = assertion(
      Source::JsonBody,
      Some("$.user.name"),
      Comparison::MatchesSchema,
      sub_schema,
    );
    json_body_ok.validate().unwrap();
    assert!(json_body_ok.evaluate(&observed).passed);

    let json_body_missing = assertion(
      Source::JsonBody,
      Some("$.missing"),
      Comparison::MatchesSchema,
      sub_schema,
    );
    assert!(!json_body_missing.evaluate(&observed).passed);

    // Invalid schema string at evaluation time fails cleanly without panicking.
    let invalid_json_schema = assertion(Source::Body, None, Comparison::MatchesSchema, "{broken");
    assert!(!invalid_json_schema.evaluate(&observed).passed);

    let invalid_draft_schema = assertion(Source::Body, None, Comparison::MatchesSchema, r#"{"type": 42}"#);
    assert!(!invalid_draft_schema.evaluate(&observed).passed);

    // CamelCase alias deserializes cleanly alongside canonical snake_case.
    assert_eq!(
      serde_json::from_str::<Comparison>("\"matchesSchema\"").unwrap(),
      Comparison::MatchesSchema
    );
    assert_eq!(
      serde_json::from_str::<Comparison>("\"matches_schema\"").unwrap(),
      Comparison::MatchesSchema
    );
  }

  #[test]
  fn rejects_oversized_and_backtracking_json_schemas() {
    // >64 KiB schema is rejected by both validate() and cached_schema() / evaluate().
    let padding = "a".repeat(MAX_SCHEMA_BYTES + 128);
    let oversized = format!(r#"{{"type":"string","description":"{padding}"}}"#);
    assert!(oversized.len() > MAX_SCHEMA_BYTES);
    let oversized_assertion = assertion(Source::Body, None, Comparison::MatchesSchema, &oversized);
    assert!(oversized_assertion.validate().is_err());
    assert!(cached_schema(&oversized).is_none());
    let observed = Observed::new(200, 10, &[], r#""hello""#, None);
    assert!(!oversized_assertion.evaluate(&observed).passed);

    // Backreference and lookahead patterns (which require a backtracking FancyRegex
    // engine) are rejected cleanly by the linear-time regex engine.
    let backref_schema = r#"{"type":"string","pattern":"^(a+)\\1$"}"#;
    let lookahead_schema = r#"{"type":"string","pattern":"^(?=a)a+$"}"#;
    for schema in [backref_schema, lookahead_schema] {
      let a = assertion(Source::Body, None, Comparison::MatchesSchema, schema);
      assert!(
        a.validate().is_err(),
        "backtracking pattern must be rejected by validate(): {schema}"
      );
      assert!(
        cached_schema(schema).is_none(),
        "backtracking pattern must be rejected by cached_schema(): {schema}"
      );
    }

    // Standard linear-time regex patterns in JSON Schema still validate and match.
    let linear_schema = r#"{"type":"string","pattern":"^[a-z0-9-]+$"}"#;
    let linear = assertion(Source::Body, None, Comparison::MatchesSchema, linear_schema);
    linear.validate().unwrap();
    assert!(linear.evaluate(&observed).passed);
  }
}
