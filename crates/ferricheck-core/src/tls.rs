//! TLS material for services behind a private certificate authority or
//! behind mutual TLS, as a check or a private location configures it.

use serde::{Deserialize, Serialize};

use crate::check::ConfigError;

/// The most PEM one field may hold; a bundle of a few hundred certificates.
pub const MAX_PEM_BYTES: usize = 256 * 1024;

/// Each field is PEM text or, usually, a secret reference such as
/// `{{CORP_CA}}`, so the material reaches a runner only inside the job that
/// uses it. The private key must be a secret reference.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TlsOptions {
  /// Certificates trusted in addition to the public roots.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ca_bundle: Option<String>,
  /// The certificate chain presented when the server asks for a client
  /// certificate, leaf first.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_cert: Option<String>,
  /// The client certificate's private key, as `{{SECRET_NAME}}`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_key: Option<String>,
}

impl TlsOptions {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }

  /// These options, with what they leave unset taken from `fallback`: a
  /// check's own CA bundle or client certificate wins over its location's.
  #[must_use]
  pub fn over(&self, fallback: &Self) -> Self {
    let (client_cert, client_key) = if self.client_cert.is_some() {
      (self.client_cert.clone(), self.client_key.clone())
    } else {
      (fallback.client_cert.clone(), fallback.client_key.clone())
    };
    Self {
      ca_bundle: self.ca_bundle.clone().or_else(|| fallback.ca_bundle.clone()),
      client_cert,
      client_key,
    }
  }

  /// The secret names the options reference as `{{NAME}}`.
  #[must_use]
  pub fn secret_names(&self) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    for value in [&self.ca_bundle, &self.client_cert, &self.client_key]
      .into_iter()
      .flatten()
    {
      let mut rest = value.as_str();
      while let Some(start) = rest.find("{{") {
        let after = &rest[start..];
        let Some(end) = after.find("}}") else { break };
        if let Some(name) = secret_reference(&after[..end + 2]) {
          names.insert(name.to_owned());
        }
        rest = &after[end + 2..];
      }
    }
    names
  }

  /// Normalizes blank fields away and checks the shape, naming fields under
  /// `prefix` (`config.tls`).
  pub fn validate(&mut self, prefix: &str) -> Result<(), ConfigError> {
    let invalid = |field: &str, message: String| ConfigError::Invalid {
      field: format!("{prefix}.{field}"),
      message,
    };
    for value in [&mut self.ca_bundle, &mut self.client_cert, &mut self.client_key] {
      if let Some(text) = value {
        let trimmed = text.trim();
        if trimmed.is_empty() {
          *value = None;
        } else {
          *text = trimmed.to_owned();
        }
      }
    }
    for (field, value) in [("caBundle", &self.ca_bundle), ("clientCert", &self.client_cert)] {
      if let Some(text) = value {
        if text.len() > MAX_PEM_BYTES {
          return Err(invalid(field, format!("larger than {} KiB", MAX_PEM_BYTES / 1024)));
        }
        if !text.contains("{{") && !text.contains("-----BEGIN CERTIFICATE-----") {
          return Err(invalid(
            field,
            "paste PEM certificates (-----BEGIN CERTIFICATE-----) or reference a secret as {{NAME}}".to_owned(),
          ));
        }
      }
    }
    match (&self.client_cert, &self.client_key) {
      (Some(_), None) => Err(invalid(
        "clientKey",
        "a client certificate needs its private key".to_owned(),
      )),
      (None, Some(_)) => Err(invalid(
        "clientCert",
        "a private key needs its client certificate".to_owned(),
      )),
      (_, Some(key)) if secret_reference(key).is_none() => Err(invalid(
        "clientKey",
        "store the private key as a secret and reference it as {{NAME}}".to_owned(),
      )),
      _ => Ok(()),
    }
  }
}

/// The name in a value that is exactly one `{{NAME}}` reference.
#[must_use]
pub fn secret_reference(value: &str) -> Option<&str> {
  let name = value.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
  let mut chars = name.chars();
  let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
  valid.then_some(name)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn validates_the_shape() {
    let mut ok = TlsOptions {
      ca_bundle: Some(" {{CORP_CA}} ".into()),
      client_cert: Some("{{CLIENT_CERT}}".into()),
      client_key: Some("{{ CLIENT_KEY }}".into()),
    };
    ok.validate("config.tls").unwrap();
    assert_eq!(ok.ca_bundle.as_deref(), Some("{{CORP_CA}}"));
    assert_eq!(
      ok.secret_names().into_iter().collect::<Vec<_>>(),
      ["CLIENT_CERT", "CLIENT_KEY", "CORP_CA"]
    );

    let mut blank = TlsOptions {
      ca_bundle: Some("  ".into()),
      ..TlsOptions::default()
    };
    blank.validate("config.tls").unwrap();
    assert!(blank.is_empty());

    let cases = [
      (
        TlsOptions {
          client_cert: Some("{{CERT}}".into()),
          ..TlsOptions::default()
        },
        "config.tls.clientKey",
      ),
      (
        TlsOptions {
          client_cert: Some("{{CERT}}".into()),
          client_key: Some("-----BEGIN PRIVATE KEY-----\nabc".into()),
          ..TlsOptions::default()
        },
        "config.tls.clientKey",
      ),
      (
        TlsOptions {
          ca_bundle: Some("not a certificate".into()),
          ..TlsOptions::default()
        },
        "config.tls.caBundle",
      ),
    ];
    for (mut options, field) in cases {
      assert_eq!(
        options.validate("config.tls").unwrap_err().field().as_deref(),
        Some(field)
      );
    }
  }

  #[test]
  fn a_checks_own_material_wins_field_by_field() {
    let location = TlsOptions {
      ca_bundle: Some("{{CORP_CA}}".into()),
      client_cert: Some("{{LOC_CERT}}".into()),
      client_key: Some("{{LOC_KEY}}".into()),
    };
    let check = TlsOptions {
      ca_bundle: None,
      client_cert: Some("{{CHECK_CERT}}".into()),
      client_key: Some("{{CHECK_KEY}}".into()),
    };
    let merged = check.over(&location);
    assert_eq!(merged.ca_bundle.as_deref(), Some("{{CORP_CA}}"));
    assert_eq!(merged.client_key.as_deref(), Some("{{CHECK_KEY}}"));
    assert_eq!(TlsOptions::default().over(&location), location);
  }
}
