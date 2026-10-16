//! Secrets arrive with the job. They are substituted into HTTP definitions
//! as `{{NAME}}`, passed to browser checks as environment variables, and
//! scrubbed from everything the runner reports back.

use ferricheck_core::protocol::EnvVar;

#[derive(Debug, Default, Clone)]
pub struct Secrets {
  vars: Vec<EnvVar>,
}

impl Secrets {
  #[must_use]
  pub fn new(vars: Vec<EnvVar>) -> Self {
    Self { vars }
  }

  #[must_use]
  pub fn vars(&self) -> &[EnvVar] {
    &self.vars
  }

  /// Replaces `{{NAME}}` with the secret's value. Unknown names are left as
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

  /// Masks every secret value in `text`. Values shorter than four characters
  /// are left alone: masking `1` would garble every number in a report.
  #[must_use]
  pub fn redact(&self, text: &str) -> String {
    let mut out = text.to_owned();
    for var in &self.vars {
      if var.value.len() >= 4 && out.contains(&var.value) {
        out = out.replace(&var.value, &format!("[{}]", var.name));
      }
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn secrets() -> Secrets {
    Secrets::new(vec![EnvVar {
      name: "TOKEN".into(),
      value: "s3cr3t-value".into(),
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
  fn redacts_values() {
    assert_eq!(secrets().redact("got 401 for s3cr3t-value"), "got 401 for [TOKEN]");
  }
}
