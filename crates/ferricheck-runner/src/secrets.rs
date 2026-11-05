//! Secrets and variables arrive with the job. Both are substituted into
//! HTTP definitions as `{{NAME}}` and passed to browser checks as
//! environment variables; only secrets are scrubbed from everything the
//! runner reports back.

use ferricheck_core::protocol::EnvVar;
use ferridriver_trace::redact::Redactor;

#[derive(Debug, Default, Clone)]
pub struct Secrets {
  vars: Vec<EnvVar>,
  /// Values redacted without being handed to the child, by name.
  redacted: Vec<(String, String)>,
  redactor: Redactor,
  /// Whether anything at all is redacted.
  hiding: bool,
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
    Self {
      vars,
      redacted: Vec::new(),
      redactor,
      hiding,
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
    if !template.contains("{{") {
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

  /// Replaces every secret value in `text`, and its percent-encoded and
  /// base64 forms, with `<secret>NAME</secret>`. Values shorter than four
  /// characters are left alone: masking `1` would garble every number in a
  /// report.
  #[must_use]
  pub fn redact(&self, text: &str) -> String {
    self.redactor.redact(text).into_owned()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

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
