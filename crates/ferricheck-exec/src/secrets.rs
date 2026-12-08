//! Secrets and variables arrive with the job. Both are substituted into
//! HTTP definitions and their assertions as `{{NAME}}` and passed to browser
//! checks as environment variables; only secrets are scrubbed from
//! everything the runner reports back.

use std::borrow::Cow;
use std::fmt::Write as _;

use ferricheck_core::protocol::EnvVar;
use ferricheck_core::text::prefix_bytes;
use ferricheck_core::{Assertion, AssertionResult};
use ferridriver_trace::redact::Redactor;

/// The most of an assertion's actual value a run reports.
pub const MAX_REPORTED_ACTUAL: usize = 4096;

#[derive(Debug, Default, Clone)]
pub struct Secrets {
  vars: Vec<EnvVar>,
  /// Values redacted without being handed to the child, by name.
  redacted: Vec<(String, String)>,
  redactor: Redactor,
  /// Whether anything at all is redacted.
  hiding: bool,
  /// Upper bound on the byte length of any single secret's encoded form
  /// (percent-encoding expands at most 3x), used to bound prefix redaction
  /// without scanning multi-megabyte bodies.
  max_secret_bytes: usize,
}

fn max_encoded_secret_bytes<'a>(values: impl Iterator<Item = &'a str>) -> usize {
  values.map(|value| value.len().saturating_mul(3)).max().unwrap_or(0)
}

impl Secrets {
  #[must_use]
  pub fn new(vars: Vec<EnvVar>) -> Self {
    let redactor = Redactor::new(
      vars
        .iter()
        .filter(|var| var.secret)
        .map(|var| (var.name.clone(), var.value.clone())),
    );
    let hiding = vars.iter().any(|var| var.secret);
    let max_secret_bytes = max_encoded_secret_bytes(vars.iter().filter(|var| var.secret).map(|var| var.value.as_str()));
    Self {
      vars,
      redacted: Vec::new(),
      redactor,
      hiding,
      max_secret_bytes,
    }
  }

  /// Whether any value is redacted, so a report with none need not be
  /// read for them.
  #[must_use]
  pub const fn hides_anything(&self) -> bool {
    self.hiding
  }

  /// The same values, and `values` redacted as `name` too without being
  /// handed to the child: what a storage state signs the page in with, or
  /// a secret typed while recording.
  #[must_use]
  pub fn redacting(self, name: &str, values: Vec<String>) -> Self {
    if values.is_empty() {
      return self;
    }
    let added_max = max_encoded_secret_bytes(values.iter().map(String::as_str));
    let mut redacted = self.redacted;
    redacted.extend(values.into_iter().map(|value| (name.to_owned(), value)));
    let redactor = Redactor::new(
      self
        .vars
        .iter()
        .filter(|var| var.secret)
        .map(|var| (var.name.clone(), var.value.clone()))
        .chain(redacted.iter().cloned()),
    );
    Self {
      vars: self.vars,
      redacted,
      redactor,
      hiding: true,
      max_secret_bytes: self.max_secret_bytes.max(added_max),
    }
  }

  /// The redactor ferridriver's own `[secrets]` uses, so a trace the runner
  /// rewrites and one ferridriver wrote carry the same marker.
  #[must_use]
  pub fn redactor(&self) -> &Redactor {
    &self.redactor
  }

  #[must_use]
  pub fn vars(&self) -> &[EnvVar] {
    &self.vars
  }

  /// Replaces `{{NAME}}` with the secret's or variable's value. Unknown names are left as
  /// written, so a typo shows up in the request rather than as an empty string.
  #[must_use]
  pub fn render(&self, template: &str) -> String {
    if self.vars.is_empty() || !template.contains("{{") {
      return template.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
      out.push_str(&rest[..start]);
      let after = &rest[start + 2..];
      let Some(end) = after.find("}}") else {
        out.push_str(&rest[start..]);
        return out;
      };
      let name = after[..end].trim();
      match self.vars.iter().find(|var| var.name == name) {
        Some(var) => out.push_str(&var.value),
        None => out.push_str(&rest[start..start + 2 + end + 2]),
      }
      rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
  }

  /// The assertions as they are judged: `{{NAME}}` in a target or property
  /// filled in, so a target can come from a variable an environment sets.
  #[must_use]
  pub fn render_assertions(&self, assertions: &[Assertion]) -> Vec<Assertion> {
    assertions
      .iter()
      .map(|assertion| Assertion {
        target: self.render(&assertion.target),
        property: assertion.property.as_deref().map(|property| self.render(property)),
        ..assertion.clone()
      })
      .collect()
  }

  /// A judged assertion as the run reports it, a secret filled into its
  /// target or property, or read back as its actual value, redacted. An
  /// actual value read from a whole body is cut to its first
  /// [`MAX_REPORTED_ACTUAL`] bytes, redacted first so the cut cannot leave
  /// part of a secret in clear: the body is in the response's preview, and
  /// each body assertion would otherwise store it again on every run.
  #[must_use]
  pub fn reported(&self, mut result: AssertionResult) -> AssertionResult {
    if self.hiding {
      self.redact_in_place(&mut result.assertion.target);
      if let Some(property) = &mut result.assertion.property {
        self.redact_in_place(property);
      }
    }
    if let Some(actual) = &mut result.actual {
      if self.hiding {
        self.redact_in_place(actual);
      }
      if actual.len() > MAX_REPORTED_ACTUAL {
        let mut end = MAX_REPORTED_ACTUAL;
        while !actual.is_char_boundary(end) {
          end -= 1;
        }
        let left = actual.len() - end;
        actual.truncate(end);
        let _ = write!(actual, "… ({left} more bytes)");
      }
    }
    result
  }

  /// Replaces every secret value in `text`, and its percent-encoded and
  /// base64 forms, with `<secret>NAME</secret>`. Values shorter than four
  /// characters are left alone: masking `1` would garble every number in a
  /// report.
  #[must_use]
  pub fn redact(&self, text: &str) -> String {
    self.redact_cow(text).into_owned()
  }

  /// Borrowed view when nothing is redacted or no secret appears in `text`.
  #[must_use]
  pub fn redact_cow<'a>(&self, text: &'a str) -> Cow<'a, str> {
    if !self.hiding {
      return Cow::Borrowed(text);
    }
    self.redactor.redact(text)
  }

  /// Redacts `text` without reallocating when no secret matches.
  pub fn redact_in_place(&self, text: &mut String) {
    if !self.hiding {
      return;
    }
    if let Cow::Owned(clean) = self.redactor.redact(text) {
      *text = clean;
    }
  }

  /// Redacts and returns the first `max_bytes` of `text` without copying a
  /// multi-megabyte tail. A secret straddling `max_bytes` is still caught
  /// because the redaction window extends past the cut by the longest
  /// encoded secret.
  #[must_use]
  pub fn redact_prefix(&self, text: &str, max_bytes: usize) -> String {
    if !self.hiding {
      return prefix_bytes(text, max_bytes).to_owned();
    }
    let window = prefix_bytes(text, max_bytes.saturating_add(self.max_secret_bytes));
    let redacted = self.redactor.redact(window);
    prefix_bytes(&redacted, max_bytes).to_owned()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A body assertion reports what it read cut short, after redaction, so
  /// neither a large body is stored again nor a secret is cut in two.
  #[test]
  fn a_whole_body_read_by_an_assertion_is_reported_cut_short() {
    use ferricheck_core::assertion::Observed;
    use ferricheck_core::{Comparison, Source};
    let secrets = Secrets::new(vec![EnvVar {
      name: "TOKEN".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }]);
    let body = format!(
      "{}s3cr3t-value{}",
      "a".repeat(MAX_REPORTED_ACTUAL - 4),
      "b".repeat(10_000)
    );
    let observed = Observed::new(200, 1, &[], &body, None);
    let assertion = Assertion {
      source: Source::Body,
      property: None,
      comparison: Comparison::Contains,
      target: "bbb".to_owned(),
    };
    let result = secrets.reported(assertion.evaluate(&observed));
    assert!(result.passed);
    let actual = result.actual.unwrap();
    assert!(actual.starts_with(&"a".repeat(MAX_REPORTED_ACTUAL - 4)), "{actual}");
    assert!(!actual.contains("s3cr3t") && actual.contains("<sec"), "{actual}");
    assert!(actual.ends_with("more bytes)"), "{actual}");
    assert!(actual.len() < MAX_REPORTED_ACTUAL + 32, "{}", actual.len());
  }

  /// A target or property may name a variable, as a URL may, so an
  /// environment can set what a check expects; a secret filled into one is
  /// judged in clear and reported redacted.
  #[test]
  fn assertions_are_judged_with_their_variables_and_reported_redacted() {
    use ferricheck_core::assertion::Observed;
    use ferricheck_core::{Comparison, Source};
    let secrets = Secrets::new(vec![
      EnvVar {
        name: "ORG".into(),
        value: "acme".into(),
        secret: false,
      },
      EnvVar {
        name: "BUDGET_MS".into(),
        value: "1500".into(),
        secret: false,
      },
      EnvVar {
        name: "TOKEN".into(),
        value: "s3cr3t-value".into(),
        secret: true,
      },
    ]);
    let assertion = |source, property: Option<&str>, comparison, target: &str| Assertion {
      source,
      property: property.map(str::to_owned),
      comparison,
      target: target.to_owned(),
    };
    let rendered = secrets.render_assertions(&[
      assertion(Source::JsonBody, Some("$.org"), Comparison::Equals, "{{ORG}}"),
      assertion(Source::ResponseTime, None, Comparison::LessThan, "{{BUDGET_MS}}"),
      assertion(Source::Body, None, Comparison::Contains, "{{TOKEN}}"),
      assertion(Source::Header, Some("{{MISSING}}"), Comparison::NotEmpty, ""),
    ]);
    let body = r#"{"org":"acme","echo":"s3cr3t-value"}"#;
    let observed = Observed::new(200, 900, &[], body, None);
    let results: Vec<_> = rendered
      .iter()
      .map(|assertion| secrets.reported(assertion.evaluate(&observed)))
      .collect();
    assert!(results[0].passed, "{:?}", results[0]);
    assert_eq!(results[0].assertion.target, "acme");
    assert!(results[1].passed, "{:?}", results[1]);
    assert_eq!(results[1].assertion.target, "1500");
    assert!(results[2].passed, "{:?}", results[2]);
    assert_eq!(results[2].assertion.target, "<secret>TOKEN</secret>");
    assert!(!results[2].actual.as_deref().unwrap().contains("s3cr3t-value"));
    assert_eq!(
      results[3].assertion.property.as_deref(),
      Some("{{MISSING}}"),
      "an unknown name stays as written"
    );
  }

  #[test]
  fn values_redacted_one_after_another_all_stay_redacted() {
    let secrets = Secrets::default()
      .redacting("STORAGE_STATE", vec!["cookie-value-123".into()])
      .redacting("PASSWORD", vec!["hunter2-typed".into()]);
    assert_eq!(
      secrets.redact("sid=cookie-value-123&pw=hunter2-typed"),
      "sid=<secret>STORAGE_STATE</secret>&pw=<secret>PASSWORD</secret>"
    );
  }

  fn secrets() -> Secrets {
    Secrets::new(vec![EnvVar {
      name: "TOKEN".into(),
      value: "s3cr3t-value".into(),
      secret: true,
    }])
  }

  #[test]
  fn renders_known_names_only() {
    let s = secrets();
    assert_eq!(s.render("Bearer {{TOKEN}}"), "Bearer s3cr3t-value");
    assert_eq!(s.render("{{ TOKEN }}/{{OTHER}}"), "s3cr3t-value/{{OTHER}}");
    assert_eq!(s.render("open {{ brace"), "open {{ brace");
    assert_eq!(s.render("plain"), "plain");
  }

  #[test]
  fn a_storage_states_values_are_redacted_but_never_handed_to_the_child() {
    let s = secrets().redacting("STORAGE_STATE", vec!["session-cookie-123".into()]);
    assert_eq!(
      s.redact("Cookie: sid=session-cookie-123; t=s3cr3t-value"),
      "Cookie: sid=<secret>STORAGE_STATE</secret>; t=<secret>TOKEN</secret>"
    );
    assert_eq!(
      s.vars().len(),
      1,
      "only the job's own values reach the child's environment"
    );
  }

  #[test]
  fn shows_variables_as_they_are() {
    let s = Secrets::new(vec![
      EnvVar {
        name: "BASE_URL".into(),
        value: "https://staging.example.com".into(),
        secret: false,
      },
      EnvVar {
        name: "TOKEN".into(),
        value: "s3cr3t-value".into(),
        secret: true,
      },
    ]);
    let url = s.render("{{BASE_URL}}/me?t={{TOKEN}}");
    assert_eq!(url, "https://staging.example.com/me?t=s3cr3t-value");
    assert_eq!(
      s.redact(&url),
      "https://staging.example.com/me?t=<secret>TOKEN</secret>"
    );
  }

  #[test]
  fn redacts_values() {
    assert_eq!(
      secrets().redact("got 401 for s3cr3t-value"),
      "got 401 for <secret>TOKEN</secret>"
    );
    assert_eq!(
      secrets().redact("GET /?t=czNjcjN0LXZhbHVl"),
      "GET /?t=<secret>TOKEN</secret>"
    );
  }
}
